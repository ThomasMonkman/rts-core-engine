//! GPGNet: the FAF client's control connection to the game (`/gpgnet
//! host:port`). The FAF client starts its ICE adapter, which listens on that
//! TCP port; the game connects and the two exchange commands for the game's
//! life. The adapter tells the game which lobby to make and who to connect
//! to (`CreateLobby`, `HostGame`, `JoinGame`, `ConnectToPeer`,
//! `DisconnectFromPeer`); the game tells it its state and the lobby's
//! settings (`GameState`, `GameOption`, `PlayerOption`, `GameResult`, ...:
//! FAF's `GpgNetSend`). Players' packets don't go through it: the adapter
//! gives each peer a loopback UDP address and relays the game's lobby
//! socket over ICE.
//!
//! The wire format is the ICE adapter's (`java-ice-adapter`,
//! `gpgnet/FaDataInputStream.java` and `FaDataOutputStream.java`), all
//! little-endian: a message is a string (the command), a `u32` count of
//! arguments, then each argument as a type byte and a value: `0` an `i32`,
//! anything else a string. A string is a `u32` byte length and the bytes
//! (UTF-8). The adapter reads `/t` and `/n` in the game's strings as a tab
//! and a newline, so tabs and newlines are written that way.
//!
//! Threads: the connection has its own thread (connect, then read), and a
//! second one writes, so nothing the sim or the interface does waits on
//! the socket: [`GpgNet::send`] queues, [`GpgNet::poll`] takes what has
//! arrived.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Type byte of an `i32` argument.
const INT: u8 = 0;
/// Type byte of a string argument as the adapter writes it.
const STRING: u8 = 1;
/// Most arguments the adapter's reader takes in one message.
pub const MAX_ARGS: usize = 10;
/// Largest string accepted (the adapter's longest is a JSON stats blob).
const MAX_STRING: usize = 16 << 20;
/// How long to keep trying to reach the adapter (it is started before the
/// game, but may still be binding its port).
const CONNECT_FOR: Duration = Duration::from_secs(30);

/// One argument of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i32),
    Str(String),
}

impl Value {
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Value::Int(i) => Some(*i),
            Value::Str(s) => s.trim().parse().ok(),
        }
    }

    pub fn as_str(&self) -> String {
        match self {
            Value::Int(i) => i.to_string(),
            Value::Str(s) => s.clone(),
        }
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Value::Int(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Str(v.to_owned())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::Str(v)
    }
}

/// A command and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub command: String,
    pub args: Vec<Value>,
}

impl Message {
    pub fn new(command: &str, args: Vec<Value>) -> Self {
        Message { command: command.to_owned(), args }
    }

    pub fn arg(&self, i: usize) -> Option<&Value> {
        self.args.get(i)
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// A message as the game sends it. Strings in arguments have tabs and
/// newlines written `/t` and `/n` (the adapter turns them back).
pub fn encode(msg: &Message) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + msg.command.len());
    put_str(&mut out, &msg.command);
    out.extend_from_slice(&(msg.args.len() as u32).to_le_bytes());
    for a in &msg.args {
        match a {
            Value::Int(i) => {
                out.push(INT);
                out.extend_from_slice(&i.to_le_bytes());
            }
            Value::Str(s) => {
                out.push(STRING);
                put_str(&mut out, &s.replace('\t', "/t").replace('\n', "/n"));
            }
        }
    }
    out
}

/// Reads one message from the front of `buf`: the message and the bytes it
/// took, `Ok(None)` when it isn't all there yet, an error when the bytes
/// can't be a message (the connection is then out of step).
pub fn decode(buf: &[u8]) -> Result<Option<(Message, usize)>, String> {
    let mut at = 0usize;
    macro_rules! need {
        ($n:expr) => {
            if buf.len() < at + $n {
                return Ok(None);
            }
        };
    }
    let u32_at = |at: &mut usize| -> Option<u32> {
        let b = buf.get(*at..*at + 4)?;
        *at += 4;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    // The adapter's `FaDataOutputStream.writeString` writes the length in
    // Java chars (UTF-16 units), not bytes: right for ASCII, which is all it
    // sends in practice (commands, addresses, logins); a non-ASCII string
    // from it would be misframed.
    let string = |at: &mut usize| -> Result<Option<String>, String> {
        let Some(len) = u32_at(at) else { return Ok(None) };
        let len = len as usize;
        if len > MAX_STRING {
            return Err(format!("string of {len} bytes"));
        }
        let Some(bytes) = buf.get(*at..*at + len) else { return Ok(None) };
        *at += len;
        Ok(Some(String::from_utf8_lossy(bytes).into_owned()))
    };
    let Some(command) = string(&mut at)? else { return Ok(None) };
    need!(4);
    let count = u32::from_le_bytes(buf[at..at + 4].try_into().expect("4 bytes")) as usize;
    at += 4;
    if count > MAX_ARGS {
        return Err(format!("{command}: {count} arguments"));
    }
    let mut args = Vec::with_capacity(count);
    for _ in 0..count {
        need!(1);
        let kind = buf[at];
        at += 1;
        if kind == INT {
            need!(4);
            args.push(Value::Int(i32::from_le_bytes(buf[at..at + 4].try_into().expect("4 bytes"))));
            at += 4;
        } else {
            let Some(s) = string(&mut at)? else { return Ok(None) };
            args.push(Value::Str(s));
        }
    }
    Ok(Some((Message { command, args }, at)))
}

/// The connection to the FAF client's adapter.
pub struct GpgNet {
    addr: String,
    out: Mutex<Option<Sender<Vec<u8>>>>,
    inbox: Mutex<VecDeque<Message>>,
    connected: AtomicBool,
    /// The connection is over (it failed, or the far end closed it).
    lost: AtomicBool,
}

static CURRENT: OnceLock<Arc<GpgNet>> = OnceLock::new();

/// The process's GPGNet connection (`/gpgnet`), if it has one.
pub fn current() -> Option<Arc<GpgNet>> {
    CURRENT.get().cloned()
}

/// Whether the game was started by the FAF client (`GpgNetActive`).
pub fn active() -> bool {
    CURRENT.get().is_some()
}

/// Starts the process's connection to `addr` (`host:port`) and makes it
/// [`current`]. The first message is `GameState Idle`, as moho's: the
/// adapter answers with `CreateLobby`.
pub fn start(addr: &str) -> Arc<GpgNet> {
    let net = connect(addr);
    if CURRENT.set(net.clone()).is_err() {
        tracing::warn!(addr, "gpgnet: a connection is already open");
        return CURRENT.get().cloned().expect("set");
    }
    net
}

/// A connection that isn't the process's (tests).
pub fn connect(addr: &str) -> Arc<GpgNet> {
    let (tx, rx) = std::sync::mpsc::channel();
    let net = Arc::new(GpgNet { addr: addr.to_owned(), out: Mutex::new(Some(tx)), inbox: Mutex::new(VecDeque::new()), connected: AtomicBool::new(false), lost: AtomicBool::new(false) });
    net.send("GameState", vec!["Idle".into()]);
    let worker = net.clone();
    if let Err(e) = std::thread::Builder::new().name("gpgnet".into()).spawn(move || worker.run(rx)) {
        tracing::error!("gpgnet: no thread: {e}");
        net.lost.store(true, Ordering::SeqCst);
    }
    net
}

impl GpgNet {
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Queues a message for the adapter (sent in order once connected).
    pub fn send(&self, command: &str, args: Vec<Value>) {
        tracing::debug!(command, ?args, "gpgnet: send");
        let bytes = encode(&Message::new(command, args));
        if let Ok(out) = self.out.lock()
            && let Some(tx) = out.as_ref() {
            let _ = tx.send(bytes);
        }
    }

    /// The messages that have arrived since the last call.
    pub fn poll(&self) -> Vec<Message> {
        self.inbox.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default()
    }

    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// The connection failed or was closed by the adapter.
    pub fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// Sends what's queued, then `GameState Ended` (the game is closing: the
    /// FAF server takes it as the game having left) and closes the
    /// connection, waiting up to a second for it to go.
    pub fn close(&self) {
        self.send("GameState", vec!["Ended".into()]);
        let tx = self.out.lock().ok().and_then(|mut o| o.take());
        drop(tx);
        let until = Instant::now() + Duration::from_secs(1);
        while self.connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn run(self: Arc<Self>, out: Receiver<Vec<u8>>) {
        let started = Instant::now();
        let stream = loop {
            match TcpStream::connect(&self.addr) {
                Ok(s) => break s,
                Err(e) if started.elapsed() < CONNECT_FOR => {
                    tracing::debug!(addr = self.addr, "gpgnet: connecting: {e}");
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(e) => {
                    tracing::error!(addr = self.addr, "gpgnet: can't reach the FAF client: {e}");
                    self.lost.store(true, Ordering::SeqCst);
                    return;
                }
            }
        };
        let _ = stream.set_nodelay(true);
        tracing::info!(addr = self.addr, "gpgnet: connected");
        self.connected.store(true, Ordering::SeqCst);
        // The writer: everything queued, in order, until the queue closes.
        let writer = stream.try_clone().ok().map(|mut w| {
            let me = self.clone();
            std::thread::Builder::new().name("gpgnet-out".into()).spawn(move || {
                for bytes in out {
                    if let Err(e) = w.write_all(&bytes) {
                        tracing::warn!("gpgnet: send failed: {e}");
                        me.lost.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                let _ = w.flush();
                let _ = w.shutdown(std::net::Shutdown::Both);
                me.connected.store(false, Ordering::SeqCst);
            })
        });
        if !matches!(writer, Some(Ok(_))) {
            tracing::error!("gpgnet: no writer");
            self.lost.store(true, Ordering::SeqCst);
            return;
        }
        self.read(stream);
    }

    fn read(&self, mut stream: TcpStream) {
        let mut buf: Vec<u8> = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        loop {
            let n = match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if self.connected() {
                        tracing::warn!("gpgnet: connection lost: {e}");
                    }
                    break;
                }
            };
            buf.extend_from_slice(&chunk[..n]);
            loop {
                match decode(&buf) {
                    Ok(Some((msg, used))) => {
                        buf.drain(..used);
                        tracing::info!(command = msg.command, args = ?msg.args, "gpgnet: received");
                        if let Ok(mut q) = self.inbox.lock() {
                            q.push_back(msg);
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::error!("gpgnet: bad message from the FAF client ({e}); closing");
                        self.lost.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        }
        tracing::info!("gpgnet: closed by the FAF client");
        self.lost.store(true, Ordering::SeqCst);
    }
}

/// `/maps/<folder>/<folder>_scenario.lua` for the map folder name the FAF
/// server sends with `HostGame` (`scmp_009`, `name.v0003`); a value that is
/// already a path is kept. FAF's lobby then drops a `.vNNNN` from the file
/// name (`lobby.lua` `HostGame`).
pub fn scenario_path(map: &str) -> String {
    if map.is_empty() || map.contains('/') {
        return map.to_owned();
    }
    format!("/maps/{map}/{map}_scenario.lua")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `CreateLobby 0 6112 "Ann" 42 1` as the adapter's
    /// `FaDataOutputStream.writeMessage` writes it.
    fn create_lobby_bytes() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&11u32.to_le_bytes());
        b.extend_from_slice(b"CreateLobby");
        b.extend_from_slice(&5u32.to_le_bytes());
        b.push(0);
        b.extend_from_slice(&0i32.to_le_bytes());
        b.push(0);
        b.extend_from_slice(&6112i32.to_le_bytes());
        b.push(1);
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(b"Ann");
        b.push(0);
        b.extend_from_slice(&42i32.to_le_bytes());
        b.push(0);
        b.extend_from_slice(&1i32.to_le_bytes());
        b
    }

    #[test]
    fn decodes_the_adapters_bytes() {
        let bytes = create_lobby_bytes();
        let (msg, used) = decode(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(msg, Message::new("CreateLobby", vec![0.into(), 6112.into(), "Ann".into(), 42.into(), 1.into()]));
        // Every prefix is "not yet".
        for n in 0..bytes.len() {
            assert_eq!(decode(&bytes[..n]), Ok(None), "{n} bytes");
        }
        // Two back to back.
        let mut two = bytes.clone();
        two.extend_from_slice(&bytes);
        let (_, first) = decode(&two).unwrap().unwrap();
        assert_eq!(decode(&two[first..]).unwrap().unwrap().1, bytes.len());
        // Type 2 (the adapter's "following string") reads as a string too.
        let mut b = Vec::new();
        put_str(&mut b, "HostGame");
        b.extend_from_slice(&1u32.to_le_bytes());
        b.push(2);
        put_str(&mut b, "scmp_009");
        assert_eq!(decode(&b).unwrap().unwrap().0, Message::new("HostGame", vec!["scmp_009".into()]));
    }

    /// What `FaDataInputStream.readChunks` expects: `GameState "Lobby"` and a
    /// `PlayerOption` with a negative number.
    #[test]
    fn encodes_as_the_adapter_reads() {
        let bytes = encode(&Message::new("GameState", vec!["Lobby".into()]));
        let mut want = Vec::new();
        want.extend_from_slice(&9u32.to_le_bytes());
        want.extend_from_slice(b"GameState");
        want.extend_from_slice(&1u32.to_le_bytes());
        want.push(1);
        want.extend_from_slice(&5u32.to_le_bytes());
        want.extend_from_slice(b"Lobby");
        assert_eq!(bytes, want);
        let bytes = encode(&Message::new("PlayerOption", vec![42.into(), "StartSpot".into(), (-3).into()]));
        assert_eq!(&bytes[bytes.len() - 5..], &[0, 0xfd, 0xff, 0xff, 0xff]);
        assert_eq!(decode(&bytes).unwrap().unwrap().0.args[2], Value::Int(-3));
        // Tabs and newlines as the adapter unescapes them.
        let bytes = encode(&Message::new("Chat", vec!["a\tb\nc".into()]));
        assert_eq!(decode(&bytes).unwrap().unwrap().0.args[0], Value::Str("a/tb/nc".into()));
    }

    #[test]
    fn refuses_nonsense() {
        let mut b = Vec::new();
        put_str(&mut b, "X");
        b.extend_from_slice(&11u32.to_le_bytes());
        assert!(decode(&b).is_err(), "more arguments than the adapter allows");
    }

    #[test]
    fn map_folder_to_scenario() {
        assert_eq!(scenario_path("scmp_009"), "/maps/scmp_009/scmp_009_scenario.lua");
        assert_eq!(scenario_path("x.v0003"), "/maps/x.v0003/x.v0003_scenario.lua");
        assert_eq!(scenario_path("/maps/a/a_scenario.lua"), "/maps/a/a_scenario.lua");
    }

    /// Against a listening socket: `GameState Idle` first, then what the
    /// far end sends arrives in order.
    #[test]
    fn talks_to_an_adapter() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let net = connect(&addr);
        net.send("GameState", vec!["Lobby".into()]);
        let (mut s, _) = listener.accept().unwrap();
        s.write_all(&create_lobby_bytes()).unwrap();
        let mut got = Vec::new();
        let mut buf = Vec::new();
        let start = Instant::now();
        while got.len() < 2 {
            let mut c = [0u8; 256];
            let n = s.read(&mut c).unwrap();
            buf.extend_from_slice(&c[..n]);
            while let Ok(Some((m, used))) = decode(&buf) {
                buf.drain(..used);
                got.push(m);
            }
            assert!(start.elapsed() < Duration::from_secs(5));
        }
        assert_eq!(got, [Message::new("GameState", vec!["Idle".into()]), Message::new("GameState", vec!["Lobby".into()])]);
        let start = Instant::now();
        let mut inbox = Vec::new();
        while inbox.is_empty() {
            inbox = net.poll();
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(inbox[0].command, "CreateLobby");
        net.close();
    }
}
