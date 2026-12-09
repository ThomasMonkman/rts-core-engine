//! The live replay stream to the FAF client (`/savereplay
//! gpgnet://host:port/<game id>/<player>.SCFAreplay`): the game connects to
//! the client's replay server over TCP and sends the recording as it is
//! written. The client keeps it as the game's replay (and passes it on to
//! FAF's replay server).
//!
//! The first bytes are moho's request line, `P/<game id>/<player>.SCFAreplay`
//! and a zero byte ("put"; the client's `ReplayServer.java` drops everything
//! up to the zero), then the replay. The replay is ours (`engine::replay`),
//! not moho's `.SCFAreplay`.
//!
//! The socket has its own thread: writing never waits on the network, and
//! neither does dropping the stream (on the sim thread): its thread sends
//! what's queued and closes the connection, which tells the client the
//! replay is complete. A process about to exit gives those threads a
//! moment first ([`finish`]).

use std::io::Write;
use std::net::TcpStream;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long to keep trying to reach the client's replay server.
const CONNECT_FOR: Duration = Duration::from_secs(30);
/// A write that takes longer than this (a replay server that never reads)
/// ends the stream.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Streams dropped whose thread is still sending.
static SENDING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Waits up to `within` for every stream dropped so far to finish sending
/// (the process is about to exit, which would cut them off). One still
/// open isn't waited for: nothing more is coming to it.
pub fn finish(within: Duration) {
    let (count, done) = &SENDING;
    let Ok(n) = count.lock() else { return };
    match done.wait_timeout_while(n, within, |n| *n > 0) {
        Ok((n, t)) if t.timed_out() => tracing::warn!(streams = *n, "replay stream: not finished sending at exit"),
        _ => {}
    }
}

/// A stream's (dropped, thread ended): it counts in [`SENDING`] between
/// the two.
type Phase = std::sync::Arc<Mutex<(bool, bool)>>;

fn dropped(phase: &Phase) {
    if let Ok(mut p) = phase.lock() {
        p.0 = true;
        if !p.1 && let Ok(mut n) = SENDING.0.lock() {
            *n += 1;
        }
    }
}

fn ended(phase: &Phase) {
    if let Ok(mut p) = phase.lock() {
        p.1 = true;
        if p.0 && let Ok(mut n) = SENDING.0.lock() {
            *n -= 1;
        }
    }
    SENDING.1.notify_all();
}

/// `gpgnet://host:port/rest` as (`host:port`, `/rest`).
pub fn parse(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("gpgnet://")?;
    let (addr, path) = rest.split_once('/')?;
    if addr.is_empty() {
        return None;
    }
    Some((addr.to_owned(), format!("/{path}")))
}

/// moho's first bytes: `P`, the path, a zero.
pub fn request(path: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(path.len() + 2);
    out.push(b'P');
    out.extend_from_slice(path.as_bytes());
    out.push(0);
    out
}

pub struct ReplayStream {
    tx: Option<Sender<Vec<u8>>>,
    phase: Phase,
}

impl ReplayStream {
    /// Starts streaming to `url` (connecting in the background).
    pub fn open(url: &str) -> Result<Self, String> {
        let (addr, path) = parse(url).ok_or_else(|| format!("not a gpgnet:// replay address: {url}"))?;
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let phase = Phase::default();
        let theirs = phase.clone();
        std::thread::Builder::new()
            .name("replay-stream".into())
            .spawn(move || {
                send_all(&addr, &path, rx);
                ended(&theirs);
            })
            .map_err(|e| e.to_string())?;
        Ok(ReplayStream { tx: Some(tx), phase })
    }
}

fn send_all(addr: &str, path: &str, rx: Receiver<Vec<u8>>) {
    let started = Instant::now();
    let mut stream = loop {
        match TcpStream::connect(addr) {
            Ok(s) => break s,
            Err(e) if started.elapsed() < CONNECT_FOR => {
                tracing::debug!(addr, "replay stream: connecting: {e}");
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => {
                tracing::warn!(addr, "replay stream: can't reach the FAF client: {e}");
                return;
            }
        }
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    tracing::info!(addr, path, "replay stream: connected");
    // The request line goes with the first data (the client looks for it
    // in the first read).
    let mut pending = request(path);
    let mut sent = 0u64;
    for bytes in rx {
        pending.extend_from_slice(&bytes);
        if let Err(e) = stream.write_all(&pending) {
            tracing::warn!("replay stream: {e}");
            return;
        }
        sent += pending.len() as u64;
        pending.clear();
    }
    if !pending.is_empty() {
        let _ = stream.write_all(&pending);
        sent += pending.len() as u64;
    }
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
    tracing::info!(bytes = sent, "replay stream: done");
}

impl Write for ReplayStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // A stream that has failed just stops taking data.
        if let Some(tx) = &self.tx {
            let _ = tx.send(buf.to_vec());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for ReplayStream {
    /// Ends the stream without waiting: its thread sends the rest.
    fn drop(&mut self) {
        self.tx = None;
        dropped(&self.phase);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn parses_the_clients_address() {
        assert_eq!(parse("gpgnet://127.0.0.1:5000/123/Ann.SCFAreplay"), Some(("127.0.0.1:5000".into(), "/123/Ann.SCFAreplay".into())));
        assert_eq!(parse("http://x/y"), None);
        assert_eq!(request("/1/a.SCFAreplay"), b"P/1/a.SCFAreplay\0");
    }

    /// The request line, then everything written, then the connection closes
    /// when the stream is dropped.
    #[test]
    fn streams_then_closes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("gpgnet://{}/7/Ann.SCFAreplay", listener.local_addr().unwrap());
        let mut s = ReplayStream::open(&url).unwrap();
        s.write_all(b"# rts-core-engine replay 1\n").unwrap();
        s.write_all(b"1 2 3\n").unwrap();
        let reader = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut all = Vec::new();
            c.read_to_end(&mut all).unwrap();
            all
        });
        drop(s);
        assert_eq!(reader.join().unwrap(), b"P/7/Ann.SCFAreplay\0# rts-core-engine replay 1\n1 2 3\n");
    }

    /// Dropping a stream the client's replay server hasn't taken (still
    /// connecting, here: nothing listens) doesn't wait on it; `finish` waits
    /// only as long as it's given.
    #[test]
    fn dropping_never_waits_on_the_network() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut s = ReplayStream::open(&format!("gpgnet://127.0.0.1:{port}/7/Ann.SCFAreplay")).unwrap();
        s.write_all(b"1 2 3\n").unwrap();
        let start = Instant::now();
        drop(s);
        finish(Duration::from_millis(200));
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    }
}
