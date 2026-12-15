//! Guard and finder for tests and benches that need data outside the repo:
//! the FAF checkout, the game install, the FAF vault maps.
//!
//! Each folder is found in this order, first match wins:
//!
//! 1. its environment variable: `RTS_FA` (the FAF checkout), `RTS_GAME_DIR`
//!    (the game install), `RTS_VAULT_DIR` (the FAF vault). `RTS_FA` and `RTS_GAME_DIR` are the
//!    names the program itself reads ([`crate::install`]);
//! 2. the sibling folder (`fa`, `Supreme Commander Forged Alliance`,
//!    `faf-vault`) beside the main
//!    checkout, so a git worktree finds the data without symlinks;
//! 3. the sibling beside the crate root (the same, outside a worktree);
//! 4. for the game folder only, [`crate::install::locate`]'s search (Steam,
//!    GOG, the FAF client);
//! 5. for the FAF checkout and the vault, what `cargo xtask download-game-data`
//!    downloaded ([`fetched_dir`]).
//!
//! Missing data fails the test, naming where it looked: a test that quietly
//! returns reports `ok` without having run. Set `RTS_SKIP_DATA_TESTS=1` to
//! skip such tests instead (CI without the data).
//!
//! The FAF checkout must be at the tag the engine is developed against
//! ([`FA_TAG`]); anything else fails, unless `RTS_ANY_FA_VERSION=1`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The FAF release the engine is developed and tested against; the golden
/// tests assume it (CONTRIBUTING.md).
pub const FA_TAG: &str = "3841";

/// Set to anything but empty or `0` to accept a FAF checkout at another tag.
pub const ANY_FA_VERSION_ENV: &str = "RTS_ANY_FA_VERSION";

/// Environment variable that turns a missing-data failure into a skip.
pub const SKIP_ENV: &str = "RTS_SKIP_DATA_TESTS";

const FA_FOLDER: &str = "fa";
const GAME_FOLDER: &str = "Supreme Commander Forged Alliance";
const VAULT_FOLDER: &str = "faf-vault";

/// Where `cargo xtask download-game-data` puts its downloads
/// ([`crate::install::game_data_dir`]).
pub fn fetched_dir() -> Option<PathBuf> {
    crate::install::game_data_dir()
}

/// `siblings`, then `fetched` (a path under [`fetched_dir`]) as the last resort.
fn with_fetched(mut candidates: Vec<PathBuf>, fetched: &str) -> Vec<PathBuf> {
    candidates.extend(fetched_dir().map(|d| d.join(fetched)));
    candidates
}

/// The folder holding the main checkout, found without running git: a
/// worktree's `.git` is a file naming its git dir, whose `commondir` leads
/// to the main checkout's `.git`. `None` when `root` isn't in a git checkout.
fn main_checkout(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(root.to_path_buf());
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let git_dir = root.join(text.trim().strip_prefix("gitdir:")?.trim());
    let common = git_dir.join(std::fs::read_to_string(git_dir.join("commondir")).ok()?.trim());
    Some(common.canonicalize().ok()?.parent()?.to_path_buf())
}

/// Candidate folders called `name`, in order: beside the main checkout of
/// the repo at `root`, then beside `root`.
fn siblings(root: &Path, name: &str) -> Vec<PathBuf> {
    let beside = |dir: &Path| dir.parent().map(|p| p.join(name));
    main_checkout(root).and_then(|m| beside(&m)).into_iter().chain(beside(root)).collect()
}

/// The first of `env` (when set, even if wrong: a given path is not second
/// guessed) or `candidates` that `is_ok`; else the first candidate, so a
/// message has somewhere to point.
fn resolve(env: Option<PathBuf>, candidates: Vec<PathBuf>, is_ok: impl Fn(&Path) -> bool) -> PathBuf {
    if let Some(e) = env {
        return e;
    }
    candidates.iter().find(|c| is_ok(c)).or(candidates.first()).cloned().unwrap_or_default()
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn is_dir(p: &Path) -> bool {
    p.is_dir()
}

/// The FAF checkout (`RTS_FA`, else the `fa` sibling).
pub fn fa_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| resolve(env_dir("RTS_FA"), with_fetched(siblings(root(), FA_FOLDER), &format!("fa-{FA_TAG}")), |p| crate::install::init_file(p).is_some())).clone()
}

/// The init file that mounts FAF's Lua, in [`fa_dir`].
pub fn init_lua() -> PathBuf {
    let dir = fa_dir();
    crate::install::init_file(&dir).unwrap_or_else(|| dir.join("setup/bin/init_local_development.lua"))
}

/// The Forged Alliance install (`RTS_GAME_DIR`, the sibling, then
/// [`crate::install::locate`]'s search).
pub fn game_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let mut candidates = siblings(root(), GAME_FOLDER);
        let found = candidates.iter().any(|c| crate::install::is_game_dir(c));
        if !found && let Ok(install) = crate::install::locate(&Default::default()) {
            candidates.push(install.game);
        }
        resolve(env_dir("RTS_GAME_DIR"), candidates, crate::install::is_game_dir)
    })
    .clone()
}

/// The install's own `gamedata/*.scd` archives (units, effects, lua, ...),
/// each in a [`Vfs`](crate::engine::vfs::Vfs) of its own, sorted by name.
/// Nothing is written to the install.
fn game_archives() -> &'static [(String, crate::engine::vfs::Vfs)] {
    static VFS: OnceLock<Vec<(String, crate::engine::vfs::Vfs)>> = OnceLock::new();
    VFS.get_or_init(|| {
        let mut scds: Vec<PathBuf> = std::fs::read_dir(game_dir().join("gamedata")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("scd"))).collect();
        scds.sort();
        scds.into_iter()
            .filter_map(|source| {
                let name = source.file_name()?.to_string_lossy().into_owned();
                let vfs = crate::engine::vfs::Vfs::new(vec![crate::engine::vfs::MountPoint { source, mountpoint: "/".into() }], Vec::new()).ok()?;
                Some((name, vfs))
            })
            .collect()
    })
}

/// One file from the install's `gamedata/*.scd` archives, by its path inside
/// them (`effects/mesh.fx`, `units/URL0106/URL0106_LOD0.scm`). `None` when
/// the archives or the file aren't there.
pub fn game_file(path: &str) -> Option<Vec<u8>> {
    let path = format!("/{}", path.trim_start_matches('/'));
    game_archives().iter().find_map(|(_, vfs)| vfs.read(&path).ok())
}

/// Every file in the install's `gamedata/*.scd` archives ending in `.ext`
/// (any case), as (`archive.scd:path`, contents), in archive then path order.
/// A path two archives both hold comes twice.
pub fn game_files(ext: &str) -> Vec<(String, Vec<u8>)> {
    let dot = format!(".{}", ext.to_ascii_lowercase());
    let mut out = Vec::new();
    for (name, vfs) in game_archives() {
        let mut paths: Vec<&str> = vfs.paths().filter(|p| p.ends_with(&dot)).collect();
        paths.sort_unstable();
        out.extend(paths.into_iter().filter_map(|p| Some((format!("{name}:{}", p.trim_start_matches('/')), vfs.read(p).ok()?))));
    }
    out
}

/// An archive of the install, for [`require`] (`units.scd`, `effects.scd`).
pub fn game_archive(name: &str) -> PathBuf {
    game_dir().join("gamedata").join(name)
}

/// The FAF vault (`RTS_VAULT_DIR`, else the sibling).
pub fn vault_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| resolve(env_dir("RTS_VAULT_DIR"), with_fetched(siblings(root(), VAULT_FOLDER), "vault"), is_dir)).clone()
}

/// The LOUD mod's init file, inside the game install.
pub fn loud_init() -> PathBuf {
    game_dir().join("Git-LOUD/bin/SupComDataPath.lua")
}

/// The tags the checkout at `dir` is at (space separated, empty for none);
/// `None` when it isn't a git checkout (an archive download is accepted).
fn checkout_tag(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["tag", "--points-at", "HEAD"]).output().ok()?;
    Some(if out.status.success() { String::from_utf8_lossy(&out.stdout).split_whitespace().collect::<Vec<_>>().join(" ") } else { String::new() })
}

/// An error naming the expected tag when the FAF checkout at `dir` is a git
/// checkout at another one.
fn fa_version_problem(dir: &Path) -> Option<String> {
    let at = checkout_tag(dir).filter(|tags| !tags.split(' ').any(|t| t == FA_TAG))?;
    let at = if at.is_empty() { "no tag".to_string() } else { format!("tag {at}") };
    Some(format!("the FAF checkout {} is at {at}, but the tests need tag {FA_TAG} (`git -C <dir> checkout {FA_TAG}`; or set {ANY_FA_VERSION_ENV}=1 to run on it anyway)", dir.display()))
}

fn any_fa_version() -> bool {
    std::env::var(ANY_FA_VERSION_ENV).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Checks the FAF checkout's tag, once per process. `Some(message)` when wrong.
fn fa_version_error() -> Option<&'static str> {
    static ERR: OnceLock<Option<String>> = OnceLock::new();
    ERR.get_or_init(|| if any_fa_version() { None } else { fa_version_problem(&fa_dir()) }).as_deref()
}

/// Whether skipping data tests was asked for (`RTS_SKIP_DATA_TESTS` set to
/// anything but empty or `0`).
pub fn skip_requested() -> bool {
    std::env::var(SKIP_ENV).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// `true` when every path in `paths` exists. Otherwise panics naming the
/// missing ones (as given and as resolved from the working directory), or,
/// with `RTS_SKIP_DATA_TESTS` set, prints that `what` is skipped and
/// returns `false`.
pub fn require<P: AsRef<std::path::Path>>(what: &str, paths: &[P]) -> bool {
    // A sim stage error ends a test's run rather than being passed over.
    crate::engine::sim::tick::set_strict_stage_errors(true);
    let missing: Vec<&Path> = paths.iter().map(AsRef::as_ref).filter(|p| !p.exists()).collect();
    if missing.is_empty() {
        // Only when the FAF checkout is one of the data needed, and there.
        if paths.iter().any(|p| p.as_ref().starts_with(fa_dir()))
            && let Some(problem) = fa_version_error()
        {
            if skip_requested() {
                eprintln!("skipping {what}: {problem}");
                return false;
            }
            panic!("{what}: {problem}");
        }
        return true;
    }
    let list = missing.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
    if skip_requested() {
        eprintln!("skipping {what}: not found: {list}");
        return false;
    }
    panic!("{what} needs data that isn't there: {list}. Each folder is looked for in its environment variable (RTS_FA, RTS_GAME_DIR, RTS_VAULT_DIR), then beside the main checkout, then beside this crate (docs/guides/testing.md). Set {SKIP_ENV}=1 to skip");
}

/// [`require`] for the FAF checkout and the game install, what every engine
/// session needs.
pub fn require_game(what: &str) -> bool {
    require(what, &[init_lua(), game_dir()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_paths_pass() {
        assert!(require("this test", &["Cargo.toml", "src"]));
    }

    #[test]
    #[should_panic(expected = "definitely/not/here")]
    fn missing_path_fails_naming_it() {
        // Only meaningful without the opt-out; with it, fail the same way.
        if skip_requested() {
            panic!("definitely/not/here");
        }
        require("this test", &["Cargo.toml", "definitely/not/here"]);
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rts-test-data-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A worktree finds the data beside the main checkout, not beside itself.
    #[test]
    fn worktree_resolves_beside_main_checkout() {
        let base = temp("layout");
        let main = base.join("repo");
        let wt = main.join(".claude/worktrees/w");
        std::fs::create_dir_all(main.join(".git/worktrees/w")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(main.join(".git/worktrees/w/commondir"), "../..\n").unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/w").display())).unwrap();
        std::fs::create_dir_all(base.join("fa/setup/bin")).unwrap();
        std::fs::write(base.join("fa/setup/bin/init_local_development.lua"), "").unwrap();
        let main_canon = main.canonicalize().unwrap();
        assert_eq!(main_checkout(&wt).unwrap(), main_canon);
        assert_eq!(main_checkout(&main).unwrap(), main);
        let c = siblings(&wt, "fa");
        assert_eq!(c[0], main_canon.parent().unwrap().join("fa"));
        assert_eq!(c[1], main.join(".claude/worktrees/fa"));
        let found = resolve(None, c, |p| crate::install::init_file(p).is_some());
        assert_eq!(found, main_canon.parent().unwrap().join("fa"));
        // An env override wins even over a good candidate; nothing found points at the first candidate.
        assert_eq!(resolve(Some("/x".into()), siblings(&wt, "fa"), is_dir), PathBuf::from("/x"));
        assert_eq!(resolve(None, siblings(&wt, "nope"), is_dir), main_canon.parent().unwrap().join("nope"));
        let _ = std::fs::remove_dir_all(base);
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"]).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn fa_tag_is_enforced() {
        let d = temp("tag");
        // Not a git checkout (an archive download): accepted.
        assert!(fa_version_problem(&d).is_none());
        git(&d, &["init", "-q"]);
        git(&d, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let problem = fa_version_problem(&d).expect("untagged checkout");
        assert!(problem.contains(FA_TAG) && problem.contains("no tag"), "{problem}");
        git(&d, &["tag", "1"]);
        assert!(fa_version_problem(&d).unwrap().contains("tag 1"));
        git(&d, &["tag", FA_TAG]);
        assert!(fa_version_problem(&d).is_none());
        let _ = std::fs::remove_dir_all(d);
    }
}
