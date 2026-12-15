//! Launched by the FAF client: two headless engines (`--headless --gpgnet`)
//! driven by a fake ICE adapter, as the FAF client and its adapter drive
//! moho. The test is the adapter: a GPGNet server per game, and the
//! client's replay server for each one's `/savereplay`. It plays the
//! commands the FAF server sends through the adapter (`CreateLobby` on
//! `GameState Idle`, `HostGame`, `JoinGame`, `ConnectToPeer`) and checks
//! what comes back: the game states in order, the host's player options,
//! and each game's replay streamed to its replay server. The peers' lobby
//! addresses are their real ports (the adapter would give relay ports).
//! Needs the FAF checkout (`../fa`) and game data; fails without them
//! (`RTS_SKIP_DATA_TESTS=1` skips).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use rts_core_engine::net::gpgnet::{Message, Value, decode, encode};
use rts_core_engine::test_data;

const WAIT: Duration = Duration::from_secs(300);

/// One game's GPGNet connection, from the adapter's side.
struct Conn {
    stream: TcpStream,
    rx: Receiver<Message>,
    seen: Vec<Message>,
}

impl Conn {
    fn accept(listener: &TcpListener) -> Conn {
        listener.set_nonblocking(false).unwrap();
        let (stream, _) = listener.accept().expect("the game connects");
        let mut reader = stream.try_clone().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                buf.extend_from_slice(&chunk[..n]);
                while let Ok(Some((m, used))) = decode(&buf) {
                    buf.drain(..used);
                    if tx.send(m).is_err() {
                        return;
                    }
                }
            }
        });
        Conn { stream, rx, seen: Vec::new() }
    }

    fn send(&mut self, command: &str, args: Vec<Value>) {
        self.stream.write_all(&encode(&Message::new(command, args))).unwrap();
    }

    /// The next message matching `want`, keeping everything seen.
    fn expect(&mut self, what: &str, want: impl Fn(&Message) -> bool) -> Message {
        let until = Instant::now() + WAIT;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let m = self.rx.recv_timeout(left).unwrap_or_else(|_| panic!("no {what}; got {:?}", self.seen));
            self.seen.push(m.clone());
            if want(&m) {
                return m;
            }
        }
    }

    /// Everything until the game closes the connection.
    fn rest(&mut self) -> &[Message] {
        while let Ok(m) = self.rx.recv_timeout(WAIT) {
            self.seen.push(m);
        }
        &self.seen
    }
}

fn state(m: &Message, s: &str) -> bool {
    m.command == "GameState" && m.args == [Value::Str(s.into())]
}

/// A port nothing listens on (for a game's lobby socket).
fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Kills the games if the test fails.
struct Games(Vec<Child>);

impl Drop for Games {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
        }
    }
}

fn game(gpgnet: &TcpListener, replay: &TcpListener, game_id: u32, name: &str, log: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_rts-core-engine"))
        .args(["--headless", "--ticks", "30", "--fa"])
        .args([test_data::init_lua(), "--game-dir".into(), test_data::game_dir()])
        .arg("--log")
        .arg(log)
        // The FAF client's own switches.
        .args(["/nobugreport", "/gpgnet", &gpgnet.local_addr().unwrap().to_string(), "/savereplay"])
        .arg(format!("gpgnet://{}/{game_id}/{name}.SCFAreplay", replay.local_addr().unwrap()))
        .args(["/players", "2", "/mean", "-120.5", "/country", "GB"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the engine starts")
}

/// The replay the game streams: read on a thread until it closes.
fn replay_server(listener: TcpListener) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let (mut c, _) = listener.accept().expect("the game streams its replay");
        let mut all = Vec::new();
        let _ = c.read_to_end(&mut all);
        all
    })
}

#[test]
fn faf_client_hosts_and_joins_a_game() {
    if !rts_core_engine::test_data::require_game("gpgnet") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rts-gpgnet-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listen = || TcpListener::bind("127.0.0.1:0").unwrap();
    let (host_gpg, join_gpg, host_replay, join_replay) = (listen(), listen(), listen(), listen());
    let (host_port, join_port) = (free_udp_port(), free_udp_port());
    let (host_id, join_id) = (4242, 77);

    let mut games = Games(vec![game(&host_gpg, &host_replay, 9001, "Host", &dir.join("host.log"))]);
    let host_stream = replay_server(host_replay);
    let mut host = Conn::accept(&host_gpg);
    // moho's first word, then the adapter's CreateLobby [mode, port, login, id, 1].
    host.expect("GameState Idle", |m| state(m, "Idle"));
    host.send("CreateLobby", vec![0.into(), (host_port as i32).into(), "Host".into(), host_id.into(), 1.into()]);
    host.expect("GameState Lobby", |m| state(m, "Lobby"));
    host.send("HostGame", vec!["scmp_009".into()]);

    games.0.push(game(&join_gpg, &join_replay, 9001, "Joiner", &dir.join("join.log")));
    let join_stream = replay_server(join_replay);
    let mut join = Conn::accept(&join_gpg);
    join.expect("GameState Idle", |m| state(m, "Idle"));
    join.send("CreateLobby", vec![0.into(), (join_port as i32).into(), "Joiner".into(), join_id.into(), 1.into()]);
    join.expect("GameState Lobby", |m| state(m, "Lobby"));
    // The server: the joiner joins the host, the host connects to the joiner.
    join.send("JoinGame", vec![format!("127.0.0.1:{host_port}").into(), "Host".into(), host_id.into()]);
    host.send("ConnectToPeer", vec![format!("127.0.0.1:{join_port}").into(), "Joiner".into(), join_id.into()]);

    // The host's lobby tells the client the game's setup, then launches.
    host.expect("GameState Launching", |m| state(m, "Launching"));
    let options: Vec<(i32, String, i32)> = host
        .seen
        .iter()
        .filter(|m| m.command == "PlayerOption")
        .map(|m| (m.args[0].as_int().unwrap(), m.args[1].as_str(), m.args[2].as_int().unwrap()))
        .collect();
    for (id, spot) in [(host_id, 1), (join_id, 2)] {
        assert!(options.contains(&(id, "StartSpot".into(), spot)), "{id} at spot {spot}: {options:?}");
        assert!(options.iter().any(|(i, k, _)| *i == id && k == "Faction"), "{id}'s faction: {options:?}");
    }
    assert!(host.seen.iter().any(|m| m.command == "GameOption" && m.args == [Value::from("ScenarioFile"), Value::from("/maps/scmp_009/scmp_009_scenario.lua")]));

    // Both play the game out and close: the client hears the end.
    for (who, game) in games.0.iter_mut().enumerate() {
        let start = Instant::now();
        let status = loop {
            if let Some(s) = game.try_wait().unwrap() {
                break s;
            }
            assert!(start.elapsed() < WAIT, "game {who} still running; logs in {}", dir.display());
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(status.success(), "game {who} failed: {status}; logs in {}", dir.display());
    }
    for (who, conn) in [("host", &mut host), ("joiner", &mut join)] {
        let states: Vec<String> = conn.rest().iter().filter(|m| m.command == "GameState").map(|m| m.args[0].as_str()).collect();
        let want: &[&str] = if who == "host" { &["Idle", "Lobby", "Launching", "Ended"] } else { &["Idle", "Lobby", "Ended"] };
        assert_eq!(states, want, "{who}'s game states");
    }
    for (name, stream) in [("Host", host_stream), ("Joiner", join_stream)] {
        let bytes = stream.join().unwrap();
        let request = format!("P/9001/{name}.SCFAreplay\0");
        assert!(bytes.starts_with(request.as_bytes()), "{name}'s replay starts with moho's request: {:?}", String::from_utf8_lossy(&bytes[..bytes.len().min(80)]));
        let replay = String::from_utf8_lossy(&bytes[request.len()..]);
        assert!(replay.starts_with("# rts-core-engine replay 1\n"), "{name}'s replay: {replay:.200}");
        assert!(replay.contains("\n# end "), "{name}'s replay is complete: {replay:.400}");
    }
    // `RTS_GPGNET_KEEP_LOGS=1` keeps the games' logs.
    if std::env::var_os("RTS_GPGNET_KEEP_LOGS").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}
