//! Save games: a game's session and one keyframe of its sim.
//!
//! A save loads the way a replay seek does: the engine starts the saved
//! session to its base (`keyframe::mark_base`), loads the keyframe, then
//! runs the game code's `OnPostLoad` (moho's order: `SimSync.lua`'s
//! `SyncPlayableRect` with the playable area, then `OnPostLoad()`), and the
//! game plays on live from there.
//!
//! ```text
//! # rts-core-engine save 1
//! # build 0.1.0+1a2b3c4d, FAF 3839, Lua 5e6f7a8b
//! # session <hex: the session config, as a replay header's>
//! # name <the name the player gave it>
//! # tick <the tick it was saved at>
//! # keyframe <bytes>
//! <the keyframe: postcard, zstd>
//! ```
//!
//! Only the build that saved a game loads it (`WrongVersion` otherwise): a
//! keyframe holds the heap of that build's start-up. Files are written under
//! a temporary name and renamed, so a save never leaves half a file.
//!
//! The interface asks for a save (`InternalSaveGame`) through [`request`];
//! the engine thread takes it at the end of the tick (collecting the heap
//! first off a collection tick, so it holds only live objects), or at once
//! while the game is paused, and the interface hears the outcome through
//! [`take_results`].

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::engine::keyframe::{Keyframe, store};
use crate::engine::session::SessionConfig;

const MAGIC: &str = "# rts-core-engine save 1";

/// A skirmish's save (moho's special file type `SaveGame`; moho's own are
/// `.SCFASaveGame`, which this engine can't load).
pub const EXTENSION: &str = "rtssave";

/// A campaign operation's save (`CampaignSave`; moho's `.SCFACampaignSave`):
/// the same format, listed apart by the campaign's Load dialog.
pub const CAMPAIGN_EXTENSION: &str = "rtscampaignsave";

/// A saved game.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveGame {
    /// The build that saved it (`net::core::build_id`).
    pub build: String,
    pub session: SessionConfig,
    /// What the player called it (`InternalSaveGame`'s friendly name).
    pub name: String,
    pub keyframe: Keyframe,
}

/// Why a save doesn't load: moho's `LoadSavedGame` error names, which the
/// load dialog turns into words (`saveload.lua` `SaveErrors`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The file can't be read.
    CantOpen(String),
    /// Not a save game, or a damaged one.
    InvalidFormat(String),
    /// Saved by another build.
    WrongVersion(String),
}

impl LoadError {
    /// moho's name for it.
    pub fn code(&self) -> &'static str {
        match self {
            LoadError::CantOpen(_) => "CantOpen",
            LoadError::InvalidFormat(_) => "InvalidFormat",
            LoadError::WrongVersion(_) => "WrongVersion",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            LoadError::CantOpen(d) | LoadError::InvalidFormat(d) | LoadError::WrongVersion(d) => d,
        }
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.detail())
    }
}

impl SaveGame {
    /// The file's bytes.
    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        let body = store::compress(&store::encode(&self.keyframe)?)?;
        let name: String = self.name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let mut out = format!(
            "{MAGIC}\n# build {}\n# session {}\n# name {name}\n# tick {}\n# keyframe {}\n",
            self.build,
            crate::engine::replay::session_hex(&self.session),
            self.keyframe.tick,
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Reads a save from its bytes; a save of another build is
    /// `WrongVersion` (checked before the keyframe is decoded).
    pub fn decode(bytes: &[u8], build: &str) -> Result<Self, LoadError> {
        let bad = |what: &str| LoadError::InvalidFormat(what.to_string());
        let mut rest = bytes;
        let mut line = || -> Result<&str, LoadError> {
            let end = rest.iter().position(|&b| b == b'\n').ok_or_else(|| bad("the header is cut short"))?;
            let l = std::str::from_utf8(&rest[..end]).map_err(|_| bad("the header isn't text"))?;
            rest = &rest[end + 1..];
            Ok(l)
        };
        if line()? != MAGIC {
            return Err(bad("not a save game of this engine's"));
        }
        let mut field = |key: &str| -> Result<String, LoadError> {
            let l = line()?;
            l.strip_prefix("# ").and_then(|l| l.strip_prefix(key)).and_then(|l| l.strip_prefix(' ')).map(str::to_string).ok_or_else(|| bad(&format!("no `{key}` line")))
        };
        let saved_by = field("build")?;
        let session = field("session")?;
        let name = field("name")?;
        let tick: u64 = field("tick")?.trim().parse().map_err(|_| bad("a bad tick"))?;
        let len: usize = field("keyframe")?.trim().parse().map_err(|_| bad("a bad keyframe length"))?;
        if saved_by.trim() != build {
            return Err(LoadError::WrongVersion(format!("saved by {}, this is {build}", saved_by.trim())));
        }
        let session = crate::engine::replay::parse_session_hex(session.trim()).map_err(|e| bad(&e))?;
        if rest.len() != len {
            return Err(bad("the keyframe is cut short"));
        }
        let keyframe = store::decompress(rest).and_then(|raw| store::decode(&raw)).map_err(|e| bad(&format!("the keyframe: {e}")))?;
        if keyframe.tick != tick {
            return Err(bad("the keyframe isn't of the saved tick"));
        }
        Ok(Self { build: saved_by.trim().to_string(), session, name, keyframe })
    }

    /// Writes the save to `path` (its folder made if need be), under a
    /// temporary name renamed into place.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let bytes = self.encode()?;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let written = std::fs::File::create(&tmp).and_then(|mut f| {
            f.write_all(&bytes)?;
            f.sync_all()
        });
        match written.and_then(|_| std::fs::rename(&tmp, path)) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    /// Reads the save at `path`, made by this build.
    pub fn read(path: &Path) -> Result<Self, LoadError> {
        let bytes = std::fs::read(path).map_err(|e| LoadError::CantOpen(format!("{}: {e}", path.display())))?;
        Self::decode(&bytes, &crate::net::core::build_id())
    }
}

// ---------------------------------------------------------------------------
// Requests from the interface

/// A save the interface asked for (`InternalSaveGame`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
}

/// How a save went: `Err` holds the message the interface shows.
pub type Outcome = Result<(), String>;

struct Queue {
    next: u64,
    requests: Vec<Request>,
    results: Vec<(u64, Outcome)>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { next: 1, requests: Vec::new(), results: Vec::new() });

fn queue() -> std::sync::MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks the engine thread to save the game to `path`; the outcome comes
/// back under the returned id ([`take_results`]).
pub fn request(path: PathBuf, name: String) -> u64 {
    let mut q = queue();
    let id = q.next;
    q.next += 1;
    q.requests.push(Request { id, path, name });
    id
}

/// A save refused before it reached the engine: its outcome is `why`.
pub fn refuse(why: &str) -> u64 {
    let mut q = queue();
    let id = q.next;
    q.next += 1;
    q.results.push((id, Err(why.to_string())));
    id
}

/// Whether a save is waiting for the engine thread.
pub fn pending() -> bool {
    !queue().requests.is_empty()
}

/// The saves waiting for the engine thread, taken.
pub fn take_requests() -> Vec<Request> {
    std::mem::take(&mut queue().requests)
}

/// The engine thread is done with save `id`.
pub fn finish(id: u64, outcome: Outcome) {
    queue().results.push((id, outcome));
}

/// The outcomes of the saves `ours` says are the caller's, taken.
pub fn take_results(ours: impl Fn(u64) -> bool) -> Vec<(u64, Outcome)> {
    let mut q = queue();
    let (mine, others) = std::mem::take(&mut q.results).into_iter().partition(|(id, _)| ours(*id));
    q.results = others;
    mine
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> SaveGame {
        SaveGame {
            build: "b1".into(),
            session: SessionConfig { scenario: "/maps/X1CA_001/X1CA_001_scenario.lua".into(), seed: 7, ..Default::default() },
            name: "Quick\nSave".into(),
            keyframe: Keyframe { tick: 199, base: Some((1, 2, 3)), heap: vec![1, 2, 3], userdata: vec![4], state: [("rng".to_string(), vec![5, 6])].into() },
        }
    }

    #[test]
    fn a_save_round_trips_and_names_its_errors() {
        let g = game();
        let bytes = g.encode().unwrap();
        let back = SaveGame::decode(&bytes, "b1").unwrap();
        assert_eq!(back.keyframe, g.keyframe);
        assert_eq!(back.session, g.session);
        assert_eq!(back.name, "Quick Save", "no line breaks in the header");
        assert_eq!(SaveGame::decode(&bytes, "b2").unwrap_err().code(), "WrongVersion");
        assert_eq!(SaveGame::decode(b"hello\n", "b1").unwrap_err().code(), "InvalidFormat");
        assert_eq!(SaveGame::decode(&bytes[..bytes.len() - 3], "b1").unwrap_err().code(), "InvalidFormat");
        assert_eq!(SaveGame::read(Path::new("no/such/save")).unwrap_err().code(), "CantOpen");
    }

    #[test]
    fn a_save_is_written_whole() {
        let dir = std::env::temp_dir().join(format!("rts-save-test-{}", std::process::id()));
        let path = dir.join("Player/Quick.rtssave");
        game().write(&path).unwrap();
        assert!(path.exists());
        assert!(!dir.join("Player/Quick.rtssave.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outcomes_go_to_whoever_asked() {
        let a = refuse("no");
        let b = request("x".into(), "x".into());
        assert!(take_requests().iter().any(|r| r.id == b));
        finish(b, Ok(()));
        let mine = take_results(|id| id == a || id == b);
        assert_eq!(mine.len(), 2);
        assert!(take_results(|id| id == a || id == b).is_empty());
    }
}
