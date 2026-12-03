//! Networked games without the interface, for tests and soak runs:
//! `--net-host N` hosts and launches once N players (itself included) are
//! connected to each other; `--net-join ADDR` joins and waits for the
//! launch. Both end with the same launch a lobby's `LaunchGame` gives
//! (`{Config, LocalID, Seed, Delay}`), so the session starts exactly as one
//! launched from FAF's lobby would.

use std::time::{Duration, Instant};

use super::core::{Event, NetCore};
use super::wire::Msg;
use crate::engine::session::SessionConfig;
use crate::engine::sim::lua_data::LuaData;

/// How long to wait for players to join (or for the host to launch).
const LOBBY_TIMEOUT: Duration = Duration::from_secs(300);

fn s(v: &str) -> LuaData {
    LuaData::string(v)
}

fn n(v: f64) -> LuaData {
    LuaData::number(v)
}

/// A table from fields (put in canonical order by a round trip through
/// the encoder's ordering: `LuaData` keeps fields sorted when built from
/// Lua, so sort the same way here).
fn table(mut fields: Vec<(LuaData, LuaData)>) -> LuaData {
    fields.sort_by(|a, b| crate::engine::sim::lua_data::key_order(&a.0, &b.0));
    LuaData::Table(fields)
}

fn launch_table(config: LuaData, local: u32, seed: u64, delay: u32) -> LuaData {
    table(vec![(s("Config"), config), (s("LocalID"), s(&local.to_string())), (s("Seed"), s(&seed.to_string())), (s("Delay"), n(delay as f64))])
}

/// Hosts until `players` clients (this one included) are all connected to
/// each other, then launches `session`'s map with them in the first start
/// spots and AI in the rest (`session.ai_armies` armies in all).
pub fn host(players: u32, port: u16, name: &str, session: &SessionConfig) -> Result<LuaData, String> {
    let net = NetCore::create(port, name, "")?;
    net.host();
    tracing::info!(players, port = net.port(), code = net.join_code().as_deref().unwrap_or("-"), "net harness: hosting, waiting for players (--net-join 127.0.0.1:<port> or <code>)");
    let started = Instant::now();
    let mut said = Instant::now();
    loop {
        net.wait(Duration::from_millis(100));
        let peers = net.peers();
        // Everyone connected to everyone (each says so).
        if meshed(&net, players) {
            break;
        }
        if started.elapsed() > LOBBY_TIMEOUT {
            return Err(format!("only {} of {players} players joined", peers.len() + 1));
        }
        if said.elapsed() > Duration::from_secs(5) {
            said = Instant::now();
            tracing::info!(joined = peers.len() + 1, players, "net harness: waiting for players");
        }
    }
    let config = game_config(&net, name, players, session);
    Ok(launch_game(&net, config, players, session.seed))
}

/// The players in a game the harness launches: the host first, then the
/// others by id.
fn owners(net: &NetCore, name: &str) -> Vec<(u32, String)> {
    let mut peers = net.peers();
    peers.sort_by_key(|p| p.id);
    let mut owners: Vec<(u32, String)> = vec![(net.local_id().unwrap_or(1), name.to_owned())];
    owners.extend(peers.iter().map(|p| (p.id, p.name.clone())));
    owners
}

/// One army of a harness game.
struct Slot {
    spot: u32,
    team: u32,
    faction: u32,
    owner: u32,
    name: String,
    human: bool,
}

/// The players in the first start spots, AI in the rest
/// (`session.ai_armies` armies in all).
fn slots(owners: &[(u32, String)], players: u32, session: &SessionConfig) -> Vec<Slot> {
    let armies = session.ai_armies.max(players);
    let teams = session.teams;
    let host = owners.first().map_or(1, |o| o.0);
    (1..=armies)
        .map(|i| {
            let (owner, name, human) = match owners.get(i as usize - 1) {
                Some((id, nm)) => (*id, nm.clone(), true),
                None => (host, format!("AI {i}"), false),
            };
            let team = if teams > 1 { (i - 1) % teams + 2 } else { 1 };
            let k = if teams > 1 { (i - 1) / teams } else { i - 1 };
            Slot { spot: i, team, faction: k % 4 + 1, owner, name, human }
        })
        .collect()
}

/// The launch configuration FAF's lobby would make for these players.
fn game_config(net: &NetCore, name: &str, players: u32, session: &SessionConfig) -> LuaData {
    let mut slots_out = Vec::new();
    for slot in slots(&owners(net, name), players, session) {
        let Slot { spot: i, team, faction, owner, name: player_name, human } = slot;
        slots_out.push((
            n(i as f64),
            table(vec![
                (s("StartSpot"), n(i as f64)),
                (s("Team"), n(team as f64)),
                (s("Faction"), n(faction as f64)),
                (s("PlayerName"), s(&player_name)),
                (s("OwnerID"), s(&owner.to_string())),
                (s("Human"), LuaData::Bool(human)),
                (s("AIPersonality"), s(if human { "" } else { "adaptive" })),
                (s("ArmyColor"), n(i as f64)),
                (s("PlayerColor"), n(i as f64)),
                (s("Civilian"), LuaData::Bool(false)),
                (s("Ready"), LuaData::Bool(true)),
            ]),
        ));
    }
    // Dev: `RTS_NET_GAME_SPEED=adjustable|fast` (the lobby's Game Speed).
    let game_speed = std::env::var("RTS_NET_GAME_SPEED").unwrap_or_else(|_| "normal".into());
    let options = table(vec![
        (s("ScenarioFile"), s(&session.scenario)),
        (s("FogOfWar"), s("explored")),
        (s("NoRushOption"), s("Off")),
        (s("PrebuiltUnits"), s(if session.prebuilt { "On" } else { "Off" })),
        (s("Difficulty"), n(2.0)),
        (s("DoNotShareUnitCap"), LuaData::Bool(true)),
        (s("Timeouts"), s("-1")),
        (s("GameSpeed"), s(&game_speed)),
        (s("UnitCap"), s("1000")),
        (s("Victory"), s("sandbox")),
        (s("CheatsEnabled"), s("false")),
        (s("CivilianAlliance"), s("enemy")),
        (s("TeamShareOverflow"), s("enabled")),
    ]);
    table(vec![(s("GameOptions"), options), (s("PlayerOptions"), table(slots_out)), (s("Observers"), LuaData::Table(Vec::new()))])
}

/// The host launches `config` for everyone: the launch table for this
/// client's session.
fn launch_game(net: &NetCore, config: LuaData, players: u32, seed: u64) -> LuaData {
    let peers = net.peers();
    let rtt = peers.iter().map(|p| p.ping_ms).fold(0.0, f64::max);
    let delay = super::lockstep::delay_for(super::lockstep::one_way_ms(&peers), 100, super::lockstep::margin_ms()) as u32;
    net.mark_launched();
    net.broadcast(&Msg::Launch { config: config.clone(), seed, delay });
    tracing::info!(players, seed, delay, rtt_ms = rtt, "net harness: launched");
    launch_table(config, net.local_id().unwrap_or(1), seed, delay)
}

/// Everyone in the lobby is connected to everyone (each says so), and
/// there are `players` of us.
fn meshed(net: &NetCore, players: u32) -> bool {
    let Some(me) = net.local_id() else { return false };
    let peers = net.peers();
    let ids: Vec<u32> = peers.iter().map(|p| p.id).collect();
    peers.len() as u32 + 1 == players && peers.iter().all(|p| ids.iter().all(|&o| o == p.id || p.established.contains(&o)) && p.established.contains(&me))
}

/// Launched by the FAF client without a window (`--headless --gpgnet`):
/// the lobby is this harness, played as the FAF client drives moho's. It
/// answers the client's commands (`CreateLobby`, `HostGame`, `JoinGame`,
/// `ConnectToPeer`, `DisconnectFromPeer`) on the mesh with the players'
/// FAF ids and tells the client what FAF's lobby would (`GameState Lobby`;
/// the host: each player's `PlayerOption`s, the map's `GameOption`,
/// `GameState Launching`). The host launches once `players` are all
/// connected to each other, on the map `HostGame` named; a joiner waits
/// for the host's launch.
pub fn gpgnet(players: u32, session: &SessionConfig) -> Result<LuaData, String> {
    use super::gpgnet::{self, Value};
    let gpg = gpgnet::current().ok_or("no --gpgnet connection")?;
    let started = Instant::now();
    let mut net: Option<std::sync::Arc<NetCore>> = None;
    let mut name = String::new();
    let mut scenario: Option<String> = None;
    loop {
        if gpg.lost() {
            return Err("the FAF client closed the connection".into());
        }
        for m in gpg.poll() {
            let int = |i: usize| m.arg(i).and_then(Value::as_int);
            let text = |i: usize| m.arg(i).map(Value::as_str).unwrap_or_default();
            let peer = |i: usize| int(i).and_then(|id| u32::try_from(id).ok());
            match (m.command.as_str(), net.as_ref()) {
                ("CreateLobby", _) => {
                    let (port, id) = (int(1).unwrap_or(0), peer(3).ok_or("CreateLobby without a player id")?);
                    name = text(2);
                    let created = NetCore::create_with_id(u16::try_from(port).unwrap_or(0), &name, id)?;
                    tracing::info!(id, name, port = created.port(), "gpgnet harness: lobby created");
                    net = Some(created);
                    gpg.send("GameState", vec!["Lobby".into()]);
                }
                ("HostGame", Some(n)) => {
                    scenario = Some(gpgnet::scenario_path(&text(0)));
                    n.host();
                }
                ("JoinGame", Some(n)) => n.join_peer(&text(0), &text(1), peer(2).ok_or("JoinGame without a player id")?),
                ("ConnectToPeer", Some(n)) => n.connect_peer(&text(0), &text(1), peer(2).ok_or("ConnectToPeer without a player id")?),
                ("DisconnectFromPeer", Some(n)) => {
                    if let Some(id) = peer(0) {
                        n.disconnect(id, None);
                    }
                }
                (other, _) => tracing::warn!(command = other, "gpgnet harness: not handled here"),
            }
        }
        let Some(n) = net.as_ref() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        let mut events = n.wait(Duration::from_millis(20));
        while !events.is_empty() {
            match events.remove(0) {
                Event::JoinFailed { reason } => return Err(reason),
                Event::Welcomed { local_id, host_id } => tracing::info!(local_id, host_id, "gpgnet harness: joined, waiting for the launch"),
                Event::Message { msg: Msg::Launch { config, seed, delay }, .. } => {
                    n.mark_launched();
                    n.unpoll(events);
                    let local = n.local_id().ok_or("launched without an id")?;
                    tracing::info!(local, seed, delay, "gpgnet harness: launched by the host");
                    return Ok(launch_table(config, local, seed, delay));
                }
                _ => {}
            }
        }
        if let Some(map) = &scenario
            && meshed(n, players) {
            let session = SessionConfig { scenario: map.clone(), ..session.clone() };
            // What FAF's lobby tells the client as the host sets the game up.
            gpg.send("GameOption", vec!["ScenarioFile".into(), Value::Str(map.clone())]);
            for slot in slots(&owners(n, &name), players, &session).iter().filter(|s| s.human) {
                let owner = Value::Int(slot.owner as i32);
                for (key, value) in [("Faction", slot.faction as i32), ("Team", slot.team as i32), ("StartSpot", slot.spot as i32), ("Army", slot.spot as i32), ("Color", slot.spot as i32)] {
                    gpg.send("PlayerOption", vec![owner.clone(), key.into(), Value::Int(value)]);
                }
            }
            gpg.send("GameState", vec!["Launching".into()]);
            let config = game_config(n, &name, players, &session);
            return Ok(launch_game(n, config, players, session.seed));
        }
        if started.elapsed() > LOBBY_TIMEOUT {
            return Err("the game never launched".into());
        }
    }
}

/// Joins `addr` and waits for the host's launch.
pub fn join(addr: &str, port: u16, name: &str) -> Result<LuaData, String> {
    let net = NetCore::create(port, name, "")?;
    net.join(addr);
    tracing::info!(addr, port = net.port(), "net harness: joining");
    let started = Instant::now();
    loop {
        let mut events = net.wait(Duration::from_millis(100));
        while !events.is_empty() {
            match events.remove(0) {
                Event::JoinFailed { reason } => return Err(reason),
                Event::Welcomed { local_id, .. } => tracing::info!(local_id, "net harness: joined, waiting for the launch"),
                Event::Message { msg: Msg::Launch { config, seed, delay }, .. } => {
                    net.mark_launched();
                    // The first turns may have come with it: they're the game's.
                    net.unpoll(events);
                    let local = net.local_id().ok_or("launched before being welcomed")?;
                    tracing::info!(local, seed, delay, "net harness: launched by the host");
                    return Ok(launch_table(config, local, seed, delay));
                }
                Event::Message { msg: Msg::Eject { reason }, .. } => return Err(format!("ejected: {reason}")),
                _ => {}
            }
        }
        if started.elapsed() > LOBBY_TIMEOUT {
            return Err("the host never launched".into());
        }
    }
}
