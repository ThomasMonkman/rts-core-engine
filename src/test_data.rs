//! Finds the data tests and benchmarks need from outside the repository: the
//! Forged Alliance install, the pinned FAF Lua and the FAF vault maps.
//! docs/guides/testing.md ("Game data") lists where each is looked for, when
//! it's downloaded and the variables that change that.
//!
//! Game installs and checkouts are only ever read: files in `gamedata/*.scd`
//! are read from the archives without extracting them, and downloads go in
//! [`crate::install::cache_dir`]. Missing data fails the test rather than
//! passing it silently.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::engine::vfs::{MountPoint, Vfs};
use crate::install::{FAF_COMMIT, FAF_TAG, FaCheckout, Given, cache_dir, cached_fa_dir, env_given, fa_checkout_init, find_fa_checkout, sibling_candidates};
use crate::net::vault;

/// Environment variable that turns a missing-data failure into a skip (and
/// suppresses on-demand downloads when data isn't already present locally).
pub const SKIP_ENV: &str = "RTS_SKIP_DATA_TESTS";

/// Legacy development-layout paths kept until session tests and benches migrate
/// to [`GameData`].
pub const INIT_LUA_PATH: &str = "../fa/setup/bin/init_local_development.lua";
pub const FA_PATH: &str = "../Supreme Commander Forged Alliance";

/// Environment variable that disables on-demand downloads of pinned FAF Lua and
/// test vault maps (tests still fail loudly if data isn't present locally).
const OFFLINE_ENV: &str = "RTS_OFFLINE";

/// The FAF vault maps the tests load, by folder (`<name>.v<version>`): a v56
/// TTerrainXP map, then a Terrain200 one.
pub const VAULT_MAPS: [&str; 2] = ["adaptive_monument_valley.v0005", "texture_test_map.v0003"];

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
        crate::engine::Engine::new_with_vault(&self.init, &self.game, Arc::new(Mutex::new(crate::debug_ui::DebugUiState::new())), vault).expect("engine")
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
pub fn skip_requested() -> bool {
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

/// Non-panicking, non-fetching vault folder lookup ([`vault_candidates`]).
pub fn try_vault_dir() -> Option<PathBuf> {
    let (explicit, siblings) = vault_candidates();
    explicit.map_or(siblings, |g| vec![g.path]).into_iter().find(|d| d.is_dir())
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

/// Legacy path check kept until callers migrate to the `require_*` helpers.
pub fn require<P: AsRef<Path>>(what: &str, paths: &[P]) -> bool {
    // A sim stage error ends a test's run rather than being passed over.
    crate::engine::sim::tick::set_strict_stage_errors(true);
    let missing: Vec<&Path> = paths.iter().map(AsRef::as_ref).filter(|p| !p.exists()).collect();
    if missing.is_empty() {
        return true;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let list = missing.iter().map(|p| format!("{} (looked at {})", p.display(), cwd.join(p).display())).collect::<Vec<_>>().join(", ");
    if skip_requested() {
        eprintln!("skipping {what}: not found: {list}");
        return false;
    }
    panic!("{what} needs data that isn't there: {list}. Put it there (in a git worktree, symlink it beside the worktree) or set {SKIP_ENV}=1 to skip");
}

/// Legacy game check kept until session tests and benches migrate to [`GameData`].
pub fn require_game(what: &str) -> bool {
    require(what, &[INIT_LUA_PATH, FA_PATH])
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
/// (`<vault>/maps/<folder>`), downloading the missing ones into the cache's
/// own vault when none on disk has them all.
pub fn require_vault_maps(what: &str) -> Option<PathBuf> {
    let (explicit, siblings) = vault_candidates();
    let cache_vault = cache_dir().map(|d| d.join("test-vault"));
    or_skip(resolve_vault_maps_from(&VAULT_MAPS, explicit, &siblings, cache_vault.as_deref(), downloads_off(), fetch_vault_map), what)
}

fn missing_vault_maps<'a>(vault: &Path, folders: &[&'a str]) -> Vec<&'a str> {
    folders.iter().copied().filter(|f| !vault.join("maps").join(f).is_dir()).collect()
}

fn resolve_vault_maps_from(
    folders: &[&str],
    explicit: Option<Given>,
    siblings: &[PathBuf],
    cache_vault: Option<&Path>,
    downloads_off: Option<&str>,
    mut fetch_map: impl FnMut(&Path, &str) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    if let Some(Given { path: dir, by }) = explicit {
        let missing = missing_vault_maps(&dir, folders);
        if missing.is_empty() {
            return Ok(dir);
        }
        return Err(format!("vault maps {} missing in {} (given with {by}). Unset {by} to auto-cache them", missing.join(", "), dir.display()));
    }
    if let Some(dir) = siblings.iter().find(|d| missing_vault_maps(d, folders).is_empty()) {
        return Ok(dir.clone());
    }
    let cache_vault = cache_vault.ok_or(NO_CACHE_DIR)?;
    let missing = missing_vault_maps(cache_vault, folders);
    if let (Some(by), false) = (downloads_off, missing.is_empty()) {
        return Err(format!("vault maps {} aren't on disk, and {by} is set. Unset {by} to auto-cache them, or set RTS_VAULT", missing.join(", ")));
    }
    let maps_dir = cache_vault.join("maps");
    for folder in missing {
        fetch_map(&maps_dir, folder).map_err(|e| format!("couldn't fetch vault map {folder}: {e}. Try again, or set RTS_VAULT to a vault that has it"))?;
    }
    Ok(cache_vault.to_path_buf())
}

/// Tells of a download on the real stderr: `cargo test` hides a passing
/// test's `eprintln!`, so a long one would look like a hang.
fn announce(message: &str) {
    let _ = writeln!(std::io::stderr(), "test_data: {message}");
}

fn fetch_vault_map(maps_dir: &Path, folder: &str) -> Result<PathBuf, String> {
    announce(&format!("fetching vault map {folder} into {}...", maps_dir.display()));
    // `download` returns a copy another test process made while this one waited.
    let _lock = lock_cache_entry(maps_dir, folder)?;
    crate::net::map_download::download(folder, maps_dir, |_, _| {})
}

fn resolve_fa_cached(what: &str) -> Option<FaCheckout> {
    static FA: OnceLock<Result<FaCheckout, String>> = OnceLock::new();
    let found = FA.get_or_init(|| resolve_fa_from(env_given("RTS_FA"),&sibling_candidates("fa"), cached_fa_dir().as_deref(), downloads_off(), fetch_pinned_fa));
    let fa = or_skip(found.clone(), what)?;
    if let Some(root) = &fa.root
        && let Some(version) = parse_fa_version(root).filter(|v| v != FAF_TAG)
    {
        eprintln!("note: {} is FAF version {version}, not the pinned tag {FAF_TAG}; golden tests may differ", root.display());
    }
    Some(fa)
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
    // GitHub's archive holds everything in one `fa-<commit>/` folder.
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
    let url = format!("https://github.com/FAForever/fa/archive/{FAF_COMMIT}.zip");
    announce(&format!("fetching FAF Lua tag {FAF_TAG} ({FAF_COMMIT}) into {}...", dest.display()));
    let bytes = vault::fetch(&url, "GitHub (FAForever/fa)", |_, _| {}).map_err(|e| match e {
        vault::FetchError::NotFound => format!("{url} returned 404"),
        vault::FetchError::Failed(reason) => reason,
    })?;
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
    fn vault_map_resolution_respects_overrides_cache_and_skip_policy() {
        let dir = temp_dir("vault_resolution");
        let bad = dir.join("empty_vault");
        std::fs::create_dir_all(&bad).unwrap();
        let vault_cache = dir.join("cache/test-vault");
        let absent = [dir.join("no-vault")];

        let out = resolve_vault_maps_from(&["m.v0001"], None, &absent, Some(&vault_cache), Some(SKIP_ENV), |_, _| {
            unreachable!("skip must never fetch vault maps")
        });
        assert!(matches!(out, Err(ref m) if m.contains(SKIP_ENV)), "{out:?}");

        let out = resolve_vault_maps_from(&["m.v0001"], None, &absent, Some(&vault_cache), Some(OFFLINE_ENV), |_, _| {
            unreachable!("offline must never fetch vault maps")
        });
        assert!(matches!(out, Err(ref m) if m.contains(OFFLINE_ENV)), "{out:?}");

        let out = resolve_vault_maps_from(&["m.v0001"], Some(Given { path: bad, by: "RTS_VAULT" }), &absent, Some(&vault_cache), None, |_, _| {
            unreachable!("explicit RTS_VAULT must never fetch")
        });
        assert!(matches!(out, Err(ref m) if m.contains("RTS_VAULT")), "{out:?}");

        let mut fetched_maps = Vec::new();
        let out = resolve_vault_maps_from(&["m.v0001"], None, &absent, Some(&vault_cache), None, |maps_dir, folder| {
            fetched_maps.push(folder.to_owned());
            let dest = maps_dir.join(folder);
            std::fs::create_dir_all(&dest).unwrap();
            Ok(dest)
        });
        assert_eq!(fetched_maps, ["m.v0001"]);
        assert_eq!(out, Ok(vault_cache.clone()));

        // Reused offline once cached.
        let out = resolve_vault_maps_from(&["m.v0001"], None, &absent, Some(&vault_cache), Some(OFFLINE_ENV), |_, _| {
            unreachable!("cached vault map must never re-fetch")
        });
        assert_eq!(out, Ok(vault_cache));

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
