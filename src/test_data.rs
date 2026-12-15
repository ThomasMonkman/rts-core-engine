//! Finds the data tests and benchmarks need from outside the repository: the
//! Forged Alliance install, the pinned FAF Lua and the vault's maps and mods.
//! docs/guides/testing.md ("Game data") lists where each is looked for, when
//! it's downloaded and the variables that change that.
//!
//! Game installs and checkouts are only ever read: files in `gamedata/*.scd`
//! are read from the archives without extracting them, and downloads go in
//! [`crate::install::cache_dir`]. Missing data fails the test rather than
//! passing it silently.

use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::engine::vfs::{MountPoint, Vfs};
use crate::install::{FAF_COMMIT, FAF_TAG, FaCheckout, Given, cache_dir, cached_fa_dir, env_given, fa_checkout_init, find_fa_checkout, sibling_candidates};
use crate::net::vault;

/// Environment variable that turns a missing-data failure into a skip (and
/// suppresses on-demand downloads when data isn't already present locally).
const SKIP_ENV: &str = "RTS_SKIP_DATA_TESTS";

/// Environment variable that disables on-demand downloads of pinned FAF Lua and
/// test vault items (tests still fail loudly if data isn't present locally).
const OFFLINE_ENV: &str = "RTS_OFFLINE";

/// Environment variable that lets the tests run on FAF's Lua at another version
/// than the pinned one.
const ANY_FA_VERSION_ENV: &str = "RTS_ANY_FA_VERSION";

/// SHA-256 of GitHub's archive of [`FAF_TAG`] ([`fetch_pinned_fa`]).
const FAF_ARCHIVE_SHA256: &str = "54133031f437a1dfea11131a1e926b63532fdcf5ab258dd63494eb120d1cd069";

/// The FAF vault maps the tests load, by folder (`<name>.v<version>`): a v56
/// TTerrainXP map, then a Terrain200 one.
pub const VAULT_MAPS: [&str; 2] = ["adaptive_monument_valley.v0005", "texture_test_map.v0003"];

/// Our own 63-army map, on the first of [`VAULT_MAPS`]' terrain.
pub const MONUMENT_VALLEY_63: &str = "maps/monument_valley_63";
const MONUMENT_VALLEY: &str = "maps/adaptive_monument_valley.v0005";

/// The AI-Uveso mod (v116).
pub const AI_UVESO: &str = "mods/AI-Uveso";

/// Something the tests need in a vault, and where the cache's copy comes from.
struct VaultItem {
    /// Its folder in the vault.
    path: &'static str,
    source: Source,
}

enum Source {
    /// A zip holding one folder, checked against its SHA-256.
    Zip { url: &'static str, sha256: &'static str },
    /// Files of ours, kept in the repo's `tests/vault/` at the same path.
    Repo(&'static [&'static str]),
}

const VAULT_ITEMS: &[VaultItem] = &[
    VaultItem {
        path: MONUMENT_VALLEY,
        source: Source::Zip { url: "https://content.faforever.com/maps/adaptive_monument_valley.v0005.zip", sha256: "d097346aba99e7e2971179480f7b23a3eaf6631c34d81ddf8a129820ccc0f283" },
    },
    VaultItem {
        path: "maps/texture_test_map.v0003",
        source: Source::Zip { url: "https://content.faforever.com/maps/texture_test_map.v0003.zip", sha256: "d7070713ebf307173ac43ed96d1b0852b87444fd7262762207c18d2859326882" },
    },
    VaultItem { path: MONUMENT_VALLEY_63, source: Source::Repo(&["monument_valley_63_scenario.lua", "monument_valley_63_script.lua"]) },
    // Its author's repository at the "Update v116" commit: the same files as
    // the vault's v0116, without using FAF's bandwidth.
    VaultItem {
        path: AI_UVESO,
        source: Source::Zip { url: "https://github.com/Uveso/AI-Uveso/archive/d9507cc717ea0eaeb25be695a042c6b79fc9583d.zip", sha256: "e5181c574ad9b8bfe3b66a0c943eb3b427bd0b8128e54cc0ca1c67fefb4874be" },
    },
];

/// The path in a vault of a [`VAULT_MAPS`] folder's `<name><suffix>` file
/// (`.scmap`, `_scenario.lua`).
pub fn vault_map_file(folder: &str, suffix: &str) -> String {
    let (name, _) = folder.split_once('.').expect("<name>.v<version>");
    format!("maps/{folder}/{name}{suffix}")
}

/// Resolved init file and Forged Alliance install folder for tests and
/// benchmarks.
#[derive(Debug, Clone)]
pub struct GameData {
    init: String,
    game: String,
}

impl GameData {
    pub fn new(init: &Path, game: &Path) -> Self {
        Self { init: init.to_string_lossy().into_owned(), game: game.to_string_lossy().into_owned() }
    }

    pub fn init_str(&self) -> &str {
        &self.init
    }

    pub fn game_str(&self) -> &str {
        &self.game
    }

    pub fn engine(&self) -> crate::engine::Engine {
        self.engine_with_vault(None)
    }

    pub fn engine_with_vault(&self, vault: Option<&Path>) -> crate::engine::Engine {
        crate::engine::Engine::new(&self.init, &self.game, Arc::new(Mutex::new(crate::debug_ui::DebugUiState::new())), vault).expect("engine")
    }
}

/// The data `found`, or `None` for a test to skip. Missing data (`Err`, what
/// was looked for) panics unless `RTS_SKIP_DATA_TESTS` is set.
fn or_skip<T>(found: Result<T, String>, what: &str) -> Option<T> {
    // A sim stage error ends a test's run rather than being passed over.
    crate::engine::sim::tick::set_strict_stage_errors(true);
    match found {
        Ok(data) => Some(data),
        Err(missing) if skip_requested() => {
            eprintln!("skipping {what}: {missing}");
            None
        }
        Err(missing) => panic!("{what}: {missing}\nSet {SKIP_ENV}=1 to skip the tests whose data is missing."),
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Whether skipping data tests was asked for (`RTS_SKIP_DATA_TESTS` set to
/// anything but empty or `0`).
fn skip_requested() -> bool {
    env_flag(SKIP_ENV)
}

/// Whether on-demand downloads are disabled (`RTS_OFFLINE` set to anything but
/// empty or `0`).
fn offline_requested() -> bool {
    env_flag(OFFLINE_ENV)
}

/// Why data that isn't on disk mustn't be downloaded: the variable that says so.
fn downloads_off() -> Option<&'static str> {
    if skip_requested() { Some(SKIP_ENV) } else { offline_requested().then_some(OFFLINE_ENV) }
}

/// Where a vault is looked for on this machine: only `RTS_VAULT` when it's
/// set, else sibling `../faf-vault` (including worktree main parent).
fn vault_candidates() -> (Option<Given>, Vec<PathBuf>) {
    (env_given("RTS_VAULT"), sibling_candidates("faf-vault"))
}

/// Discovers the Forged Alliance install via [`crate::install::locate_game`],
/// cached per process. Returns `None` only when `RTS_SKIP_DATA_TESTS=1`;
/// otherwise panics with an actionable message.
pub fn require_game_dir(what: &str) -> Option<PathBuf> {
    static GAME: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    let game = GAME.get_or_init(|| crate::install::locate_game().map_err(|missing| missing.to_string()));
    or_skip(game.clone(), what)
}

/// A file or folder of the Forged Alliance install, by its path in it
/// (`maps/SCMP_009/SCMP_009.scmap`).
pub fn require_game_path(what: &str, relative: &str) -> Option<PathBuf> {
    let path = require_game_dir(what)?.join(relative);
    or_skip(if path.exists() { Ok(path) } else { Err(format!("the game install has no {}", path.display())) }, what)
}

/// The file `entry` in the install's `gamedata/<archive>`, read from the
/// archive as the engine does, without extracting anything to disk.
pub fn require_scd(what: &str, archive: &str, entry: &str) -> Option<Vec<u8>> {
    let source = require_game_path(what, &format!("gamedata/{archive}"))?;
    let mount = MountPoint { source, mountpoint: "/".into() };
    let bytes = Vfs::new(vec![mount], vec![]).and_then(|vfs| vfs.read(entry));
    or_skip(bytes.map_err(|e| format!("couldn't read {entry} in {archive}: {e}")), what)
}

/// Resolves the Forged Alliance install and its built-in retail init script
/// (`bin/SupComDataPath.lua`) without requiring FAF.
pub fn require_retail(what: &str) -> Option<GameData> {
    let init = require_game_path(what, "bin/SupComDataPath.lua")?;
    Some(GameData::new(&init, &require_game_dir(what)?))
}

/// Resolves the pinned FAF Lua root directory (for tests/benches reading loose
/// FAF source files like `effects/mesh.fx`, `effects/emitters/`, `lua/sim/Unit.lua`),
/// downloading it if it isn't on disk.
pub fn require_fa_dir(what: &str) -> Option<PathBuf> {
    let root = resolve_fa_cached(what)?.root;
    or_skip(root.ok_or_else(|| format!("needs FAF's loose files: set RTS_FA to a FAForever/fa checkout, or unset it to use the cached tag {FAF_TAG}")), what)
}

/// A loose file of FAF's Lua, by its path in the checkout
/// (`effects/mesh.fx`): [`require_scd`]'s counterpart in [`require_fa_dir`].
pub fn require_fa_file(what: &str, relative: &str) -> Option<Vec<u8>> {
    let path = require_fa_dir(what)?.join(relative);
    or_skip(std::fs::read(&path).map_err(|e| format!("couldn't read {}: {e}", path.display())), what)
}

/// Resolves both the Forged Alliance install and pinned FAF Lua init file,
/// what every FAF engine session needs.
///
/// Checks the Forged Alliance install first so a missing game install skips
/// (under `RTS_SKIP_DATA_TESTS=1`) or fails loudly without downloading FAF.
pub fn require_game(what: &str) -> Option<GameData> {
    let game = require_game_dir(what)?;
    let fa = resolve_fa_cached(what)?;
    Some(GameData::new(&fa.init, &game))
}

const NO_CACHE_DIR: &str = "no cache folder to download into (LOCALAPPDATA, or HOME outside Windows, isn't set)";

fn lock_cache_entry(dir: &Path, folder: &str) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    let lock_path = dir.join(format!(".{folder}.lock"));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("couldn't open lock {}: {e}", lock_path.display()))?;
    lock.lock().map_err(|e| format!("couldn't lock {}: {e}", lock_path.display()))?;
    Ok(lock)
}

/// Resolves a vault folder containing the [`VAULT_MAPS`]
/// (`<vault>/maps/<folder>`), as [`require_vault`] does.
pub fn require_vault_maps(what: &str) -> Option<PathBuf> {
    let items = VAULT_MAPS.map(|folder| format!("maps/{folder}"));
    require_vault(what, &items.each_ref().map(String::as_str))
}

/// Resolves a vault folder with [`MONUMENT_VALLEY_63`] and the map whose
/// terrain it uses.
pub fn require_monument_valley_63(what: &str) -> Option<PathBuf> {
    require_vault(what, &[MONUMENT_VALLEY, MONUMENT_VALLEY_63])
}

/// Resolves a vault folder containing `items` (paths in [`VAULT_ITEMS`]),
/// putting the missing ones into the cache's own vault when none on disk has
/// them all.
pub fn require_vault(what: &str, items: &[&str]) -> Option<PathBuf> {
    let (explicit, siblings) = vault_candidates();
    let cache_vault = cache_dir().map(|d| d.join("test-vault"));
    or_skip(resolve_vault_from(items, explicit, &siblings, cache_vault.as_deref(), downloads_off(), fetch_vault_item), what)
}

fn missing_vault_items<'a>(vault: &Path, items: &[&'a str]) -> Vec<&'a str> {
    items.iter().copied().filter(|i| !vault.join(i).is_dir()).collect()
}

fn resolve_vault_from(
    items: &[&str],
    explicit: Option<Given>,
    siblings: &[PathBuf],
    cache_vault: Option<&Path>,
    downloads_off: Option<&str>,
    mut fetch: impl FnMut(&Path, &str) -> Result<(), String>,
) -> Result<PathBuf, String> {
    if let Some(Given { path: dir, by }) = explicit {
        let missing = missing_vault_items(&dir, items);
        if missing.is_empty() {
            return Ok(dir);
        }
        return Err(format!("{} missing in the vault {} (given with {by}). Unset {by} to auto-cache them", missing.join(", "), dir.display()));
    }
    if let Some(dir) = siblings.iter().find(|d| missing_vault_items(d, items).is_empty()) {
        return Ok(dir.clone());
    }
    let cache_vault = cache_vault.ok_or(NO_CACHE_DIR)?;
    let missing = missing_vault_items(cache_vault, items);
    if let (Some(by), false) = (downloads_off, missing.is_empty()) {
        return Err(format!("{} not in a vault on disk, and {by} is set. Unset {by} to auto-cache them, or set RTS_VAULT", missing.join(", ")));
    }
    for item in missing {
        fetch(cache_vault, item).map_err(|e| format!("couldn't fetch {item}: {e}. Try again, or set RTS_VAULT to a vault that has it"))?;
    }
    Ok(cache_vault.to_path_buf())
}

/// Tells of a download on the real stderr: `cargo test` hides a passing
/// test's `eprintln!`, so a long one would look like a hang.
fn announce(message: &str) {
    let _ = writeln!(std::io::stderr(), "test_data: {message}");
}

/// Downloads `url` (from `server`, for errors) and checks its SHA-256.
fn fetch_checked(url: &str, server: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let bytes = vault::fetch(url, server, |_, _| {}).map_err(|e| match e {
        vault::FetchError::NotFound => format!("{url} returned 404"),
        vault::FetchError::Failed(reason) => reason,
    })?;
    check_sha256(&bytes, sha256).map_err(|e| format!("{url}: {e}"))?;
    Ok(bytes)
}

fn check_sha256(bytes: &[u8], expected: &str) -> Result<(), String> {
    let got: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if got == expected { Ok(()) } else { Err(format!("the download's SHA-256 is {got}, expected {expected}: nothing unpacked")) }
}

/// Puts the [`VAULT_ITEMS`] entry at `path` into the cache's vault.
fn fetch_vault_item(vault_dir: &Path, path: &str) -> Result<(), String> {
    let item = VAULT_ITEMS.iter().find(|i| i.path == path).ok_or("the tests' vault items don't have it")?;
    let dest = vault_dir.join(path);
    let (dir, folder) = cache_entry(&dest);
    let _lock = lock_cache_entry(dir, folder)?;
    // Another test process may have made it while this one waited.
    if dest.is_dir() {
        return Ok(());
    }
    let partial = match item.source {
        Source::Zip { url, sha256 } => {
            announce(&format!("fetching {path} into {}...", vault_dir.display()));
            let bytes = fetch_checked(url, "the server", sha256)?;
            vault::top_folder(&bytes).and_then(|top| vault::unpack_partial(&bytes, dir, folder, &top)).map_err(|e| format!("couldn't unpack it into {}: {e}", dir.display()))?
        }
        Source::Repo(files) => {
            let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vault").join(path);
            let partial = dir.join(format!(".{folder}.download"));
            std::fs::create_dir_all(&partial).map_err(|e| format!("couldn't create {}: {e}", partial.display()))?;
            for file in files {
                std::fs::copy(from.join(file), partial.join(file)).map_err(|e| format!("couldn't copy {}: {e}", from.join(file).display()))?;
            }
            partial
        }
    };
    std::fs::rename(&partial, &dest).map_err(|e| format!("couldn't move it to {}: {e}", dest.display()))
}

fn resolve_fa_cached(what: &str) -> Option<FaCheckout> {
    static FA: OnceLock<Result<FaCheckout, String>> = OnceLock::new();
    let found = FA.get_or_init(|| {
        let fa = resolve_fa_from(env_given("RTS_FA"), &sibling_candidates("fa"), cached_fa_dir().as_deref(), downloads_off(), fetch_pinned_fa)?;
        match fa_version_problem(&fa) {
            Some(problem) if !env_flag(ANY_FA_VERSION_ENV) => Err(problem),
            _ => Ok(fa),
        }
    });
    or_skip(found.clone(), what)
}

/// Why `fa` isn't the pinned FAF: a git checkout at another commit (FAF's
/// `lua/version.lua` only changes with a release), another version, or no
/// version to read (a FAF client's packed Lua).
fn fa_version_problem(fa: &FaCheckout) -> Option<String> {
    let at = match &fa.root {
        Some(root) => match head_commit(root) {
            Some(commit) if commit == FAF_COMMIT => return None,
            Some(commit) => format!("at commit {}", &commit[..commit.len().min(8)]),
            None => match parse_fa_version(root) {
                Some(version) if version == FAF_TAG => return None,
                Some(version) => format!("version {version}"),
                None => "of unknown version".to_owned(),
            },
        },
        None => "of unknown version".to_owned(),
    };
    let dir = fa.root.as_deref().unwrap_or(&fa.init);
    Some(format!(
        "FAF's Lua at {} is {at}, but the tests need tag {FAF_TAG} ({}). Check that tag out, set RTS_FA to a copy of it, or set {ANY_FA_VERSION_ENV}=1 to run on this one anyway (goldens may differ)",
        dir.display(),
        &FAF_COMMIT[..8]
    ))
}

/// The commit checked out in `dir`; `None` when it isn't a git checkout's
/// root (or git can't read it).
fn head_commit(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["rev-parse", "HEAD"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn parse_fa_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("lua/version.lua")).ok()?;
    crate::engine::api::core::version_lua_field(&text, "Version").filter(|v| !v.is_empty())
}

fn validate_pinned_fa(dir: &Path) -> Result<PathBuf, String> {
    let Some(init) = fa_checkout_init(dir) else {
        return Err(format!("cached FAF archive at {} is missing an init file or lua/version.lua", dir.display()));
    };
    match parse_fa_version(dir) {
        Some(ver) if ver == FAF_TAG => Ok(init),
        Some(ver) => Err(format!("cached FAF archive at {} has version {ver}, expected {FAF_TAG}", dir.display())),
        None => Err(format!("cached FAF archive at {} has no Version in lua/version.lua", dir.display())),
    }
}

fn resolve_fa_from(
    explicit: Option<Given>,
    siblings: &[PathBuf],
    cached: Option<&Path>,
    downloads_off: Option<&str>,
    fetch: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<FaCheckout, String> {
    if let Some(found) = find_fa_checkout(explicit.as_ref(), siblings, cached) {
        return Ok(found);
    }
    if let Some(Given { path, by }) = explicit {
        return Err(format!("FAF's Lua wasn't found at {} (given with {by}). Unset {by} to use ../fa or the cached tag {FAF_TAG}", path.display()));
    }
    if let Some(by) = downloads_off {
        return Err(format!("FAF Lua tag {FAF_TAG} isn't on disk, and {by} is set. Unset {by} to auto-cache it, clone FAForever/fa to ../fa, or set RTS_FA"));
    }
    let cached = cached.ok_or(NO_CACHE_DIR)?;
    let init = fetch(cached)
        .and_then(|()| validate_pinned_fa(cached))
        .map_err(|e| format!("couldn't fetch FAF Lua tag {FAF_TAG}: {e}. Try again, clone FAForever/fa at tag {FAF_TAG} to ../fa, or set RTS_FA"))?;
    Ok(FaCheckout { init, root: Some(cached.to_path_buf()) })
}

/// The folder a cache entry is in, and its name there.
fn cache_entry(dest: &Path) -> (&Path, &str) {
    (dest.parent().expect("in the cache folder"), dest.file_name().and_then(|n| n.to_str()).expect("a named cache entry"))
}

fn install_fa_archive(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let (dir, folder) = cache_entry(dest);
    // GitHub's archive holds everything in one `fa-<tag>/` folder.
    let partial = vault::top_folder(bytes)
        .and_then(|top| vault::unpack_partial(bytes, dir, folder, &top))
        .map_err(|e| format!("couldn't unpack FAF archive into {}: {e}", dest.display()))?;
    let installed = validate_pinned_fa(&partial)
        .and_then(|_| std::fs::rename(&partial, dest).map_err(|e| format!("couldn't move FAF archive into {}: {e}", dest.display())));
    if installed.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    installed
}

fn fetch_pinned_fa(dest: &Path) -> Result<(), String> {
    let (dir, folder) = cache_entry(dest);
    let _lock = lock_cache_entry(dir, folder)?;
    // Another test process may have fetched it while this one waited.
    if validate_pinned_fa(dest).is_ok() {
        return Ok(());
    }
    if dest.exists() {
        let _ = std::fs::remove_dir_all(dest);
    }
    let url = format!("https://github.com/FAForever/fa/archive/refs/tags/{FAF_TAG}.zip");
    announce(&format!("fetching FAF Lua tag {FAF_TAG} ({FAF_COMMIT}) into {}...", dest.display()));
    let bytes = fetch_checked(&url, "GitHub (FAForever/fa)", FAF_ARCHIVE_SHA256)?;
    install_fa_archive(&bytes, dest)?;
    announce(&format!("cached FAF Lua tag {FAF_TAG} at {}", dest.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::vault::tests::{temp_dir, zip_of};

    #[test]
    fn fa_resolution_respects_overrides_cache_and_skip_policy() {
        let dir = temp_dir("fa_resolution");
        let make_fa = |root: &Path, version: &str| {
            std::fs::create_dir_all(root.join("setup/bin")).unwrap();
            std::fs::create_dir_all(root.join("lua")).unwrap();
            std::fs::write(root.join("setup/bin/init_local_development.lua"), "path = {}\n").unwrap();
            std::fs::write(root.join("lua/version.lua"), format!("local Version = \"{version}\"\n")).unwrap();
        };
        let cached = dir.join("cache/fa/pinned");
        let sibling = dir.join("sibling/fa");
        let bad = dir.join("not_a_fa_dir");
        std::fs::create_dir_all(&bad).unwrap();

        // 1. RTS_SKIP_DATA_TESTS=1 never calls fetch when nothing is local.
        let out = resolve_fa_from(None, std::slice::from_ref(&sibling), Some(&cached), Some(SKIP_ENV), |_| {
            unreachable!("skip must never fetch")
        });
        assert!(matches!(out, Err(ref m) if m.contains(SKIP_ENV)), "{out:?}");

        // 2. RTS_OFFLINE=1 fails loudly without fetching.
        let out = resolve_fa_from(None, std::slice::from_ref(&sibling), Some(&cached), Some(OFFLINE_ENV), |_| {
            unreachable!("offline must never fetch")
        });
        assert!(matches!(out, Err(ref m) if m.contains(OFFLINE_ENV)), "{out:?}");

        // 3. Explicit bad RTS_FA never falls back to a valid sibling or cache and never fetches.
        make_fa(&sibling, FAF_TAG);
        let out = resolve_fa_from(Some(Given { path: bad, by: "RTS_FA" }), std::slice::from_ref(&sibling), Some(&cached), None, |_| {
            unreachable!("explicit override must never fetch")
        });
        assert!(matches!(out, Err(ref m) if m.contains("RTS_FA")), "{out:?}");

        // 4. Valid sibling wins over cache and never fetches.
        let out = resolve_fa_from(None, std::slice::from_ref(&sibling), Some(&cached), None, |_| {
            unreachable!("sibling hit must never fetch")
        });
        assert_eq!(out, Ok(FaCheckout { init: sibling.join("setup/bin/init_local_development.lua"), root: Some(sibling) }));

        // 5. Existing cached archive is reused without fetching, even offline.
        make_fa(&cached, FAF_TAG);
        let out = resolve_fa_from(None, &[dir.join("absent")], Some(&cached), Some(OFFLINE_ENV), |_| {
            unreachable!("cache hit must never fetch")
        });
        assert_eq!(out, Ok(FaCheckout { init: cached.join("setup/bin/init_local_development.lua"), root: Some(cached) }));

        // 6. When absent locally and online, fetch populates the cache.
        let empty = dir.join("cache2/fa/pinned");
        let mut called = 0;
        let out = resolve_fa_from(None, &[dir.join("absent")], Some(&empty), None, |dest| {
            called += 1;
            make_fa(dest, FAF_TAG);
            Ok(())
        });
        assert_eq!(called, 1);
        assert_eq!(out, Ok(FaCheckout { init: empty.join("setup/bin/init_local_development.lua"), root: Some(empty) }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vault_resolution_respects_overrides_cache_and_skip_policy() {
        let dir = temp_dir("vault_resolution");
        let bad = dir.join("empty_vault");
        std::fs::create_dir_all(&bad).unwrap();
        let vault_cache = dir.join("cache/test-vault");
        let absent = [dir.join("no-vault")];

        let out = resolve_vault_from(&["maps/m.v0001"], None, &absent, Some(&vault_cache), Some(SKIP_ENV), |_, _| {
            unreachable!("skip must never fetch vault maps")
        });
        assert!(matches!(out, Err(ref m) if m.contains(SKIP_ENV)), "{out:?}");

        let out = resolve_vault_from(&["maps/m.v0001"], None, &absent, Some(&vault_cache), Some(OFFLINE_ENV), |_, _| {
            unreachable!("offline must never fetch vault maps")
        });
        assert!(matches!(out, Err(ref m) if m.contains(OFFLINE_ENV)), "{out:?}");

        let out = resolve_vault_from(&["maps/m.v0001"], Some(Given { path: bad, by: "RTS_VAULT" }), &absent, Some(&vault_cache), None, |_, _| {
            unreachable!("explicit RTS_VAULT must never fetch")
        });
        assert!(matches!(out, Err(ref m) if m.contains("RTS_VAULT")), "{out:?}");

        let mut fetched = Vec::new();
        let out = resolve_vault_from(&["maps/m.v0001"], None, &absent, Some(&vault_cache), None, |vault, item| {
            fetched.push(item.to_owned());
            std::fs::create_dir_all(vault.join(item)).unwrap();
            Ok(())
        });
        assert_eq!(fetched, ["maps/m.v0001"]);
        assert_eq!(out, Ok(vault_cache.clone()));

        // Reused offline once cached.
        let out = resolve_vault_from(&["maps/m.v0001"], None, &absent, Some(&vault_cache), Some(OFFLINE_ENV), |_, _| {
            unreachable!("cached vault map must never re-fetch")
        });
        assert_eq!(out, Ok(vault_cache));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Our own map goes into the cache from the repo, nothing downloaded.
    #[test]
    fn repo_vault_item_is_copied_into_the_cache() {
        let vault = temp_dir("repo_vault_item");
        fetch_vault_item(&vault, MONUMENT_VALLEY_63).unwrap();
        assert!(vault.join(MONUMENT_VALLEY_63).join("monument_valley_63_scenario.lua").is_file());
        assert!(vault.join(MONUMENT_VALLEY_63).join("monument_valley_63_script.lua").is_file());
        let _ = std::fs::remove_dir_all(&vault);
    }

    #[test]
    fn required_vault_items_have_a_source() {
        let maps = VAULT_MAPS.map(|folder| format!("maps/{folder}"));
        for path in maps.iter().map(String::as_str).chain([MONUMENT_VALLEY, MONUMENT_VALLEY_63, AI_UVESO]) {
            assert!(VAULT_ITEMS.iter().any(|i| i.path == path), "{path}");
        }
    }

    #[test]
    fn a_changed_download_is_refused() {
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(check_sha256(b"abc", abc), Ok(()));
        assert!(check_sha256(b"abd", abc).is_err());
    }

    #[test]
    fn only_the_pinned_fa_version_passes() {
        let dir = temp_dir("fa_version");
        let init = dir.join("setup/bin/init_local_development.lua");
        std::fs::create_dir_all(dir.join("lua")).unwrap();
        let fa = FaCheckout { init: init.clone(), root: Some(dir.clone()) };
        let version = |v: &str| std::fs::write(dir.join("lua/version.lua"), format!("local Version = \"{v}\"\n")).unwrap();
        version(FAF_TAG);
        assert_eq!(fa_version_problem(&fa), None);
        version("3800");
        assert!(fa_version_problem(&fa).is_some_and(|p| p.contains("version 3800") && p.contains(ANY_FA_VERSION_ENV)));
        // A FAF client's packed Lua: no version to read.
        assert!(fa_version_problem(&FaCheckout { init, root: None }).is_some_and(|p| p.contains("unknown version")));

        // A git checkout at another commit fails even with the pinned
        // `lua/version.lua`.
        version(FAF_TAG);
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&dir).args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(git(&["init", "-q"]).status.success());
        assert!(git(&["commit", "-q", "--allow-empty", "-m", "t"]).status.success());
        assert!(fa_version_problem(&fa).is_some_and(|p| p.contains("at commit")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_version_archive_does_not_poison_cache() {
        let dir = temp_dir("fa_poison");
        let cached = dir.join("cache/fa/pinned");
        let staging = dir.join("cache/fa/.pinned.download");
        let absent = [dir.join("absent")];

        let wrong_version = zip_of(&[
            ("fa-deadbeef/setup/bin/init_local_development.lua", b"path = {}\n"),
            ("fa-deadbeef/lua/version.lua", b"local Version = \"9999\"\n"),
        ]);
        let out = resolve_fa_from(None, &absent, Some(&cached), None, |dest| install_fa_archive(&wrong_version, dest));
        assert!(matches!(out, Err(ref m) if m.contains("9999")), "expected version error, got {out:?}");
        assert!(!cached.exists(), "wrong-version archive must not land in final cache folder");
        assert!(!staging.exists(), "staging folder must be cleaned up");

        // A subsequent offline lookup must NOT silently accept the rejected archive.
        let again = resolve_fa_from(None, &absent, Some(&cached), Some(OFFLINE_ENV), |_| unreachable!("offline must never fetch"));
        assert!(matches!(again, Err(ref m) if m.contains(OFFLINE_ENV)), "expected offline failure, got {again:?}");

        // Same when lua/version.lua is missing altogether.
        let missing_version = zip_of(&[("fa-deadbeef/setup/bin/init_local_development.lua", b"path = {}\n")]);
        let out = resolve_fa_from(None, &absent, Some(&cached), None, |dest| install_fa_archive(&missing_version, dest));
        assert!(out.is_err(), "expected failure for missing version.lua, got {out:?}");
        assert!(!cached.exists(), "incomplete archive must not land in final cache folder");
        assert!(!staging.exists(), "staging folder must be cleaned up");

        // A valid pinned archive stages, validates, renames, and is reused offline.
        let version_lua = format!("local Version = \"{FAF_TAG}\"\n");
        let valid = zip_of(&[
            ("fa-f643861f/setup/bin/init_local_development.lua", b"path = {}\n"),
            ("fa-f643861f/lua/version.lua", version_lua.as_bytes()),
        ]);
        let out = resolve_fa_from(None, &absent, Some(&cached), None, |dest| install_fa_archive(&valid, dest));
        assert_eq!(out, Ok(FaCheckout { init: cached.join("setup/bin/init_local_development.lua"), root: Some(cached) }));
        assert!(!staging.exists(), "staging folder must be renamed away");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
