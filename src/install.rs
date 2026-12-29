//! Where the files the engine runs on live: FAF's Lua (an init file that
//! mounts it) and the Forged Alliance install (the game's data). Neither
//! ships with the engine, so each is found at startup, first match wins.
//! docs/guides/packaging.md ("Finding the game's files") lists where it
//! looks, in order; `fa_candidates` and `game_candidates` are that list.
//!
//! `--fa` takes a FAF repository checkout (its `init_local_development.lua`),
//! a FAF client data folder (its `bin/init_faf.lua`) or an init file.

use std::path::{Path, PathBuf};

/// The game's folder name under Steam (and the dev layout's sibling).
const GAME_FOLDER: &str = "Supreme Commander Forged Alliance";

/// Pinned `FAForever/fa` release tag and immutable commit SHA that golden tests
/// and development run against.
pub const FAF_TAG: &str = "3841";
pub const FAF_COMMIT: &str = "f643861f1a37c4f7d72d66582d7cd495c442a515";

/// [`Install::init_from`] for the pinned FAF archive the tests cached.
const CACHED_FAF: &str = "the cached FAF archive";

/// Resolved locations: the init file run to build the VFS mounts, and the
/// Forged Alliance install folder (`fa_path` in FAF's init files), each
/// with how it was found (for the log).
#[derive(Debug, Clone, PartialEq)]
pub struct Install {
    pub init: PathBuf,
    pub game: PathBuf,
    pub init_from: &'static str,
    pub game_from: &'static str,
}

/// Locations given explicitly (command line), ahead of the search.
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub fa: Option<PathBuf>,
    pub game: Option<PathBuf>,
    /// `--game-type`: whose Lua to run. `fa` wins over it.
    pub game_type: Option<GameType>,
}

/// Whose Lua the game runs on (`--game-type`): FAF's (found as usual), FAF's
/// co-op (the FAF client's `bin/init_coop.lua`, beside its `init_faf.lua`),
/// or an init file inside the Forged Alliance install, the base game's own
/// (`bin/SupComDataPath.lua`, with the campaign) or LOUD's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameType {
    Faf,
    Base,
    Loud,
    FafCoop,
}

impl GameType {
    pub const NAMES: [&'static str; 4] = ["faf", "base", "loud", "faf-coop-campaigns"];

    /// Init files inside the game folder, first found wins (`Faf`: none,
    /// it's searched for as `--fa` is; `FafCoop`: none, it's beside FAF's).
    fn init_files(self) -> &'static [&'static str] {
        match self {
            GameType::Faf | GameType::FafCoop => &[],
            GameType::Base => &["bin/SupComDataPath.lua"],
            // A LOUD release, then a Git-LOUD checkout (its README's layout).
            GameType::Loud => &["LOUD/bin/LoudDataPath.lua", "Git-LOUD/bin/SupComDataPath.lua"],
        }
    }

    /// [`Install::init_from`] for an init file this found.
    fn found_by(self) -> &'static str {
        match self {
            GameType::Faf => "--game-type faf",
            GameType::Base => "--game-type base",
            GameType::Loud => "--game-type loud",
            GameType::FafCoop => "--game-type faf-coop-campaigns",
        }
    }
}

impl std::str::FromStr for GameType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "faf" => Ok(GameType::Faf),
            "base" => Ok(GameType::Base),
            "loud" => Ok(GameType::Loud),
            "faf-coop-campaigns" => Ok(GameType::FafCoop),
            _ => Err(format!("unknown game type {s:?} (one of {})", GameType::NAMES.join(", "))),
        }
    }
}

/// A folder the player gave, and what gave it (`--fa`, `RTS_FA`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct Given {
    pub path: PathBuf,
    pub by: &'static str,
}

/// What [`locate`] couldn't find (either may be missing). A `*_given`
/// folder was named by the player and isn't the right one: nothing else
/// was searched for it.
#[derive(Debug, Default)]
pub struct Missing {
    pub fa: bool,
    /// `--game-type` and the game folder it looked in, when its init file
    /// is what's missing.
    pub game_type: Option<(GameType, PathBuf)>,
    pub game: bool,
    pub fa_given: Option<Given>,
    pub game_given: Option<Given>,
}

/// Where an init file is looked for in a folder given as FAF's: a FAF
/// repository checkout's (at the root before FAF 3839, in `setup/bin/`
/// since), then a FAF client data folder's.
const INIT_FILES: [&str; 3] = ["init_local_development.lua", "setup/bin/init_local_development.lua", "bin/init_faf.lua"];

/// The FAF client's co-op init file (`--game-type faf-coop-campaigns`), written into
/// its `bin/` beside `init_faf.lua`.
const COOP_INIT_FILE: &str = "init_coop.lua";

/// The file that makes a folder a Forged Alliance install.
const GAME_FILE: &str = "gamedata/units.scd";

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.game {
            match &self.game_given {
                Some(g) if !g.path.exists() => writeln!(f, "Supreme Commander: Forged Alliance wasn't found: {} (given with {}) doesn't exist.", g.path.display(), g.by)?,
                Some(g) => writeln!(f, "Supreme Commander: Forged Alliance wasn't found in {} (given with {}): it has no {GAME_FILE}.", g.path.display(), g.by)?,
                None => writeln!(f, "Supreme Commander: Forged Alliance wasn't found (a folder with {GAME_FILE}).")?,
            }
            writeln!(f, "  Give its install folder with --game-dir <DIR> (or RTS_GAME_DIR).")?;
        }
        if let Some((t, dir)) = &self.game_type
            && *t == GameType::FafCoop
        {
            writeln!(f, "--game-type faf-coop-campaigns: FAF's co-op code wasn't found: there's no {COOP_INIT_FILE} in\n  {}\n", dir.display())?;
            writeln!(f, "The FAF client writes it into its bin/ folder (beside init_faf.lua) the first time it starts a Co-op game:")?;
            writeln!(f, "host a Co-op game in the FAF client once, or give the init file with --init <FILE>.")?;
            return Ok(());
        }
        if let Some((t, game)) = &self.game_type {
            let name = GameType::NAMES[*t as usize];
            writeln!(f, "--game-type {name}: its game code wasn't found in the Forged Alliance folder\n  {}\n", game.display())?;
            writeln!(f, "Looked for {}.", t.init_files().join(", or "))?;
            if *t == GameType::Loud {
                writeln!(f, "Install LOUD into that folder (github.com/LOUD-Project), or give its init file with --init <FILE>.")?;
            } else {
                writeln!(f, "Give the init file with --init <FILE>, or the Forged Alliance folder with --game-dir <DIR>.")?;
            }
            return Ok(());
        }
        if self.fa {
            match &self.fa_given {
                Some(g) if !g.path.exists() => writeln!(f, "FAF's Lua wasn't found: {} (given with {}) doesn't exist.", g.path.display(), g.by)?,
                Some(g) => {
                    writeln!(f, "FAF's Lua wasn't found in {} (given with {}): it has none of {}.", g.path.display(), g.by, INIT_FILES.join(", "))?;
                    if is_vault_dir(&g.path) {
                        writeln!(f, "  That folder has maps/ or mods/ in it, so it looks like a vault: --vault <DIR> takes it, not {}.", g.by)?;
                    }
                }
                None => writeln!(f, "FAF's Lua wasn't found.")?,
            }
            writeln!(f, "  Give the FAF client's data folder, a checkout of github.com/FAForever/fa or an init file with --fa <DIR> (or RTS_FA).")?;
        }
        if self.fa_given.is_some() || self.game_given.is_some() {
            writeln!(f, "  A folder given this way is the only one tried: leave the option out to search for it (and use a saved pick).")?;
        }
        if let Some(p) = settings_path() {
            write!(f, "Both can also be set in {}", p.display())?;
        }
        Ok(())
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The folder the environment variable `var` names, if it's set.
pub(crate) fn env_given(var: &'static str) -> Option<Given> {
    env_path(var).map(|path| Given { path, by: var })
}

fn given_path(flag: Option<&Path>, by: &'static str, var: &'static str) -> Option<Given> {
    flag.map(|p| Given { path: p.to_path_buf(), by }).or_else(|| env_given(var))
}

/// Finds both locations.
pub fn locate(overrides: &Overrides) -> Result<Install, Box<Missing>> {
    let game = given_path(overrides.game.as_deref(), "--game-dir", "RTS_GAME_DIR");
    match overrides.game_type {
        // (The command line refuses `--game-type` with `--fa`.)
        Some(GameType::FafCoop) if overrides.fa.is_none() => locate_coop(env_given("RTS_FA"), game, read_settings()),
        Some(t) if t != GameType::Faf && overrides.fa.is_none() => locate_in_game(t, game, read_settings()),
        // `faf` is the usual search (RTS_FA included).
        _ => locate_from(given_path(overrides.fa.as_deref(), "--fa", "RTS_FA"), game, read_settings()),
    }
}

/// `--game-type base|loud`: the game folder first, then its init file.
fn locate_in_game(game_type: GameType, explicit_game: Option<Given>, settings: Settings) -> Result<Install, Box<Missing>> {
    let Some((game_from, game)) = locate_game_from(explicit_game.as_ref(), settings.game, None) else {
        return Err(Box::new(Missing { game: true, game_given: explicit_game, ..Default::default() }));
    };
    match game_type.init_files().iter().map(|f| game.join(f)).find(|f| f.is_file()) {
        Some(init) => Ok(Install { init, game, init_from: game_type.found_by(), game_from }),
        None => Err(Box::new(Missing { fa: true, game_type: Some((game_type, game)), ..Default::default() })),
    }
}

/// `--game-type faf-coop-campaigns`: FAF found as usual, then the co-op init file
/// beside its init file (the FAF client's `bin/`).
fn locate_coop(explicit_fa: Option<Given>, explicit_game: Option<Given>, settings: Settings) -> Result<Install, Box<Missing>> {
    let found = locate_from(explicit_fa, explicit_game, settings)?;
    let dir = found.init.parent().map(Path::to_path_buf).unwrap_or_default();
    let init = dir.join(COOP_INIT_FILE);
    if !init.is_file() {
        return Err(Box::new(Missing { fa: true, game_type: Some((GameType::FafCoop, dir)), ..Default::default() }));
    }
    Ok(Install { init, init_from: GameType::FafCoop.found_by(), ..found })
}

/// Finds the Forged Alliance install folder alone, where [`locate`] would
/// without command-line overrides.
pub fn locate_game() -> Result<PathBuf, Box<Missing>> {
    let given = env_given("RTS_GAME_DIR");
    let settings = read_settings();
    let init = locate_init_from(env_given("RTS_FA").as_ref(), settings.fa);
    match locate_game_from(given.as_ref(), settings.game, init.as_ref().map(|(_, i)| i.as_path())) {
        Some((_, path)) => Ok(path),
        None => Err(Box::new(Missing { game: true, game_given: given, ..Default::default() })),
    }
}

fn locate_init_from(explicit_fa: Option<&Given>, saved: Option<PathBuf>) -> Option<(&'static str, PathBuf)> {
    match explicit_fa {
        // Given but wrong: say so rather than quietly using something else.
        Some(g) => init_file(&g.path).map(|i| (g.by, i)),
        None => fa_candidates(saved).into_iter().find_map(|(from, p)| Some((from, init_file(&p)?))),
    }
}

fn locate_game_from(explicit_game: Option<&Given>, saved: Option<PathBuf>, init: Option<&Path>) -> Option<(&'static str, PathBuf)> {
    match explicit_game {
        Some(g) => is_game_dir(&g.path).then(|| (g.by, g.path.clone())),
        None => game_candidates(saved, init).into_iter().find(|(_, p)| is_game_dir(p)),
    }
}

fn locate_from(explicit_fa: Option<Given>, explicit_game: Option<Given>, settings: Settings) -> Result<Install, Box<Missing>> {
    let init = locate_init_from(explicit_fa.as_ref(), settings.fa);
    let game = locate_game_from(explicit_game.as_ref(), settings.game, init.as_ref().map(|(_, i)| i.as_path()));
    match (init, game) {
        (Some((init_from, init)), Some((game_from, game))) => Ok(Install { init, game, init_from, game_from }),
        (init, game) => Err(Box::new(Missing { game_type: None, fa_given: explicit_fa.filter(|_| init.is_none()), game_given: explicit_game.filter(|_| game.is_none()), fa: init.is_none(), game: game.is_none() })),
    }
}

/// The init file for `path`: the file itself, a FAF repository checkout's
/// `init_local_development.lua` (at the root before FAF 3839, in
/// `setup/bin/` since), or a FAF client data folder's `bin/init_faf.lua`.
pub fn init_file(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    INIT_FILES.iter().map(|f| path.join(f)).find(|f| f.is_file())
}

/// The init file of a loose FAF repository checkout (`lua/version.lua` plus
/// an init file), or `None` if `dir` isn't one.
pub(crate) fn fa_checkout_init(dir: &Path) -> Option<PathBuf> {
    dir.join("lua/version.lua").is_file().then(|| init_file(dir)).flatten()
}

/// Where the pinned FAF Lua is cached: `fa/<tag>-<commit>` in [`cache_dir`].
/// Only the tests download it (`test_data`); it may not be there.
pub(crate) fn cached_fa_dir() -> Option<PathBuf> {
    Some(cache_dir()?.join("fa").join(format!("{FAF_TAG}-{}", &FAF_COMMIT[..8])))
}

/// FAF's Lua for development (tests, benches, `--faf-compare`): its init
/// file, and the checkout's root when it's one with loose files.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FaCheckout {
    pub init: PathBuf,
    pub root: Option<PathBuf>,
}

/// FAF's Lua on this machine, downloading nothing: only `explicit` when
/// there is one, else the first checkout among `siblings` then `cached`.
pub(crate) fn find_fa_checkout(explicit: Option<&Given>, siblings: &[PathBuf], cached: Option<&Path>) -> Option<FaCheckout> {
    if let Some(given) = explicit {
        let init = init_file(&given.path)?;
        let root = crate::engine::repository_root(&init).filter(|d| d.join("lua/version.lua").is_file());
        return Some(FaCheckout { init, root });
    }
    siblings.iter().map(PathBuf::as_path).chain(cached).find_map(|dir| Some(FaCheckout { init: fa_checkout_init(dir)?, root: Some(dir.to_path_buf()) }))
}

/// The FAF checkout `--faf-compare` reads by default: [`find_fa_checkout`]'s,
/// else the folder it should have been in, for the error to name.
pub fn fa_checkout_dir() -> PathBuf {
    let given = env_given("RTS_FA");
    find_fa_checkout(given.as_ref(), &sibling_candidates("fa"), cached_fa_dir().as_deref())
        .and_then(|found| found.root)
        .or(given.map(|g| g.path))
        .unwrap_or_else(|| PathBuf::from("../fa"))
}

/// A vault-shaped folder (what `--vault` takes): has `maps/` or `mods/`.
fn is_vault_dir(path: &Path) -> bool {
    path.join("maps").is_dir() || path.join("mods").is_dir()
}

/// A Forged Alliance install: has the game's unit archive.
pub fn is_game_dir(path: &Path) -> bool {
    path.join(GAME_FILE).is_file()
}

/// Collapses the `..` components of an absolute path lexically, without the
/// Windows `\\?\` prefix `canonicalize` adds (which Lua init scripts and
/// `io.dir` don't expect).
fn collapse_parents(absolute: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in absolute.components() {
        if c == std::path::Component::ParentDir {
            out.pop();
        } else {
            out.push(c);
        }
    }
    out
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// If `dir` is a linked git worktree (its `.git` is a file naming its gitdir
/// with a `commondir` pointing at the shared git dir), returns the parent
/// directory of the main checkout (so sibling folders like `../fa` and
/// `../Supreme Commander Forged Alliance` are found without symlinking them
/// into each worktree).
fn main_checkout_parent(dir: &Path) -> Option<PathBuf> {
    // (`join` takes an absolute path as it is.)
    let dot_git = std::fs::read_to_string(dir.join(".git")).ok()?;
    let gitdir = dir.join(dot_git.strip_prefix("gitdir:")?.trim());
    let common = gitdir.join(std::fs::read_to_string(gitdir.join("commondir")).ok()?.trim());
    let common = collapse_parents(&std::path::absolute(common).ok()?);
    // A bare repository's shared git dir is the repository itself.
    let repo = if common.ends_with(".git") { common.parent()? } else { &common };
    repo.parent().map(Path::to_path_buf)
}

/// Candidate sibling paths for `folder`: beside the working directory (the
/// crate root under `cargo test` and `cargo bench`), then beside a linked git
/// worktree's main checkout.
pub(crate) fn sibling_candidates(folder: &str) -> Vec<PathBuf> {
    std::iter::once(PathBuf::from("..")).chain(main_checkout_parent(Path::new("."))).map(|parent| parent.join(folder)).collect()
}

/// Where FAF's Lua is looked for, in order, each with what it is.
fn fa_candidates(saved: Option<PathBuf>) -> Vec<(&'static str, PathBuf)> {
    let mut c: Vec<(&'static str, PathBuf)> = sibling_candidates("fa").into_iter().map(|p| ("the development layout", p)).collect();
    c.extend(saved.map(|p| ("settings.ini", p)));
    for dir in exe_dirs() {
        c.push(("beside the program", dir.join("fa")));
        c.push(("beside the program", dir.join("FAForever")));
    }
    // Ahead of the FAF client, whose Lua follows FAF's releases, so a source
    // checkout plays the version its tests run. Players' builds never use it.
    if is_dev_checkout() {
        c.extend(cached_fa_dir().map(|p| (CACHED_FAF, p)));
    }
    c.extend(faf_client_dir().map(|p| ("the FAF client's folder", p)));
    c
}

/// Where the game is looked for, in order, each with what it is.
fn game_candidates(saved: Option<PathBuf>, init: Option<&Path>) -> Vec<(&'static str, PathBuf)> {
    // Standing in for the game's own `bin/SupremeCommander.exe` (as LOUD
    // runs it): the install the program is in, ahead of everything else,
    // as an absolute path (the dev layout's `../` is read from the working
    // directory, which a launcher can set to anything).
    let mut c: Vec<(&'static str, PathBuf)> = exe_dirs().first().and_then(|d| d.parent()).map(|p| ("the folder above the program's", p.to_path_buf())).into_iter().collect();
    c.extend(sibling_candidates(GAME_FOLDER).into_iter().map(|p| ("the development layout", p)));
    c.extend(saved.map(|p| ("settings.ini", p)));
    c.extend(exe_dirs().into_iter().map(|d| ("beside the program", d.join(GAME_FOLDER))));
    // The FAF client records the install it plays with in `fa_path.lua`,
    // beside its `bin/` (the chosen FAF data folder first).
    let faf_dirs = init.and_then(|i| i.parent()?.parent().map(Path::to_path_buf)).into_iter().chain(faf_client_dir());
    c.extend(faf_dirs.filter_map(|d| std::fs::read_to_string(d.join("fa_path.lua")).ok()).filter_map(|t| lua_string(&t, "fa_path")).map(|p| ("the FAF client's fa_path.lua", PathBuf::from(p))));
    for lib in steam_libraries() {
        c.push(("a Steam library", lib.join("steamapps/common").join(GAME_FOLDER)));
    }
    c.extend(gog_dirs().into_iter().map(|p| ("GOG's folder", p)));
    c
}

/// The folders the executable sits in: its own, and on macOS the folder
/// holding its `.app` bundle.
pub(crate) fn exe_dirs() -> Vec<PathBuf> {
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) else { return vec![] };
    let app = dir.ancestors().nth(2).filter(|a| a.extension().is_some_and(|e| e == "app")).and_then(|a| a.parent()).map(Path::to_path_buf);
    std::iter::once(dir).chain(app).collect()
}

/// The FAF client's data folder: `%ProgramData%\FAForever` on Windows,
/// `~/.faforever` elsewhere (the Linux client's, faf-linux's
/// `~/.faforever/bin/ForgedAlliance.exe`).
fn faf_client_dir() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        env_path("ProgramData")?.join("FAForever")
    } else {
        home_dir()?.join(".faforever")
    };
    Some(dir).filter(|d| d.is_dir())
}

/// Reads a Windows `REG_SZ` string value as a path, or `None` if absent.
#[cfg(windows)]
fn reg_path(root: windows_sys::Win32::System::Registry::HKEY, subkey: &str, value: &str) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let subkey = wide(subkey);
    let value = wide(value);
    let mut bytes: u32 = 0;
    let status = unsafe { RegGetValueW(root, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes) };
    if status != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    let status = unsafe { RegGetValueW(root, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut bytes) };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]);
    (!text.is_empty()).then(|| PathBuf::from(text))
}

/// Every Steam library folder (each listed in the Steam install's
/// `config/libraryfolders.vdf` or `steamapps/libraryfolders.vdf`), the Steam
/// install's own first.
fn steam_libraries() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        for (hkey, subkey, value) in [
            (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
        ] {
            if let Some(p) = reg_path(hkey, subkey, value) {
                roots.push(p);
            }
        }
        roots.extend(["ProgramFiles(x86)", "ProgramFiles"].into_iter().filter_map(env_path).map(|p| p.join("Steam")));
    }
    #[cfg(not(windows))]
    if let Some(home) = home_dir() {
        roots.extend(unix_steam_roots(&home, env_path("XDG_DATA_HOME")));
    }
    let mut libs = Vec::new();
    for root in roots.into_iter().filter(|r| r.is_dir()) {
        push_unique(&mut libs, root.clone());
        for vdf in ["config/libraryfolders.vdf", "steamapps/libraryfolders.vdf"] {
            if let Ok(text) = std::fs::read_to_string(root.join(vdf)) {
                for lib in vdf_paths(&text) {
                    push_unique(&mut libs, lib);
                }
            }
        }
    }
    libs
}

/// Where Steam installs itself outside Windows: macOS's, then Linux's
/// native (`$XDG_DATA_HOME`, `~/.local/share`; `~/.steam/steam` and
/// `~/.steam/debian-installation` on Debian/Ubuntu), Flatpak and Snap ones.
#[cfg(any(not(windows), test))]
fn unix_steam_roots(home: &Path, xdg_data: Option<PathBuf>) -> Vec<PathBuf> {
    let mut roots = vec![home.join("Library/Application Support/Steam")];
    roots.extend(xdg_data.map(|d| d.join("Steam")));
    roots.extend([
        home.join(".local/share/Steam"),
        home.join(".steam/steam"),
        home.join(".steam/debian-installation"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        home.join("snap/steam/common/.local/share/Steam"),
    ]);
    roots
}

/// The `"path"` values in a Steam `libraryfolders.vdf`.
fn vdf_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("\"path\"")?.trim();
            Some(PathBuf::from(rest.strip_prefix('"')?.strip_suffix('"')?.replace("\\\\", "\\")))
        })
        .collect()
}

/// GOG / Heroic installs: the Windows Registry's entries, then any "... Forged
/// Alliance" folder in the default GOG Galaxy / offline installer folders on
/// Windows, or in `~/GOG Games`, `~/Games/Heroic` and `~/Games` on macOS and
/// Linux.
fn gog_dirs() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    let parents = {
        use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
        // GOG's id for Supreme Commander - Forged Alliance.
        for key in [r"SOFTWARE\WOW6432Node\GOG.com\Games\1444785261", r"SOFTWARE\GOG.com\Games\1444785261"] {
            found.extend(reg_path(HKEY_LOCAL_MACHINE, key, "path"));
        }
        let sys_drive = std::env::var("SystemDrive").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "C:".to_owned());
        let mut parents = vec![PathBuf::from(format!(r"{}\GOG Games", sys_drive.trim_end_matches(['\\', '/'])))];
        parents.extend(["ProgramFiles(x86)", "ProgramFiles"].into_iter().filter_map(env_path).map(|p| p.join(r"GOG Galaxy\Games")));
        parents
    };
    #[cfg(not(windows))]
    let parents = home_dir()
        .map(|h| vec![h.join("GOG Games"), h.join("Games/Heroic"), h.join("Games")])
        .unwrap_or_default();
    let mut scanned: Vec<PathBuf> = parents
        .iter()
        .filter_map(|p| std::fs::read_dir(p).ok())
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("forged alliance")))
        .collect();
    scanned.sort();
    found.extend(scanned);
    found
}

/// `name = "value"` from a Lua file (FAF's `fa_path.lua`).
fn lua_string(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == name).then(|| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
    })
}

fn home_dir() -> Option<PathBuf> {
    env_path(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

/// The engine's folder name in the OS's settings and cache folders. Every
/// local folder the engine writes goes through [`config_dir`] or
/// [`cache_dir`], which add it: don't spell it out elsewhere.
pub const APP_DIR: &str = "rts-core-engine";

/// The settings folder's earlier name, moved to [`APP_DIR`] on first use.
const OLD_APP_DIR: &str = "rts-engine";

/// `base`'s [`APP_DIR`], moving an [`OLD_APP_DIR`] there first if only
/// that exists (players' settings, prefs and replays from before the
/// rename). A failed move leaves the old folder, logged.
fn app_dir_in(base: &Path) -> PathBuf {
    let dir = base.join(APP_DIR);
    let old = base.join(OLD_APP_DIR);
    if !dir.exists() && old.is_dir() {
        match std::fs::rename(&old, &dir) {
            Ok(()) => tracing::info!("moved {} to {}", old.display(), dir.display()),
            Err(e) => tracing::warn!("couldn't move {} to {}: {e}", old.display(), dir.display()),
        }
    }
    dir
}

/// The engine's own folder for settings and logs: `%APPDATA%\rts-core-engine`,
/// `~/Library/Application Support/rts-core-engine`, or
/// `~/.config/rts-core-engine` (`$XDG_CONFIG_HOME`).
pub fn config_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = if cfg!(windows) {
            env_path("APPDATA")
        } else if cfg!(target_os = "macos") {
            home_dir().map(|h| h.join("Library/Application Support"))
        } else {
            env_path("XDG_CONFIG_HOME").or_else(|| home_dir().map(|h| h.join(".config")))
        };
        base.map(|b| app_dir_in(&b))
    })
    .clone()
}

/// The engine's folder for caches it can rebuild (generated mip levels):
/// `%LOCALAPPDATA%\rts-core-engine\cache`, `~/Library/Caches/rts-core-engine`,
/// or `~/.cache/rts-core-engine` (`$XDG_CACHE_HOME`). Safe to delete.
pub fn cache_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        env_path("LOCALAPPDATA").map(|b| b.join(APP_DIR).join("cache"))
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library/Caches").join(APP_DIR))
    } else {
        env_path("XDG_CACHE_HOME").or_else(|| home_dir().map(|h| h.join(".cache"))).map(|b| b.join(APP_DIR))
    }
}

/// A folder of files the engine makes for the player: `dev` in a source
/// checkout's working directory (beside `game.log`), else `installed` in
/// [`config_dir`].
fn player_files(dev: &str, installed: &str) -> Option<PathBuf> {
    if is_dev_checkout() {
        return Some(PathBuf::from(dev));
    }
    config_dir().map(|d| d.join(installed))
}

/// Where games are recorded by default: `replays/`.
pub fn replays_dir() -> Option<PathBuf> {
    player_files("replays", "replays")
}

/// Where save games go (a folder per profile, as replays; see
/// `engine::save`): `savegames/` in a source checkout's working directory,
/// else in [`config_dir`]. Not the real game's folder: our saves aren't
/// moho's.
pub fn saves_dir() -> Option<PathBuf> {
    if is_dev_checkout() {
        return Some(PathBuf::from("savegames"));
    }
    config_dir().map(|d| d.join("savegames"))
}

/// Where replays' keyframes are kept (a folder per replay; see
/// `engine::keyframe::recorder`).
pub fn keyframes_dir() -> Option<PathBuf> {
    player_files("replays/.keyframes", "keyframes")
}

/// Where `Dump_Frame` (Ctrl-F) saves screenshots: `screenshots/`.
pub fn screenshots_dir() -> Option<PathBuf> {
    player_files("screenshots", "screenshots")
}

/// The engine's own `Game.prefs` (the interface's options and key
/// bindings), in [`config_dir`].
pub fn prefs_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("Game.prefs"))
}

/// Forged Alliance's `Game.prefs`, which the FAF client and the retail game
/// share (`%LOCALAPPDATA%\Gas Powered Games\Supreme Commander Forged
/// Alliance`). Windows only: neither runs natively elsewhere.
pub fn faf_prefs_path() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let local = env_path("LOCALAPPDATA")?;
    Some(local.join("Gas Powered Games").join(GAME_FOLDER).join("Game.prefs"))
}

/// Which `Game.prefs` the interface loads and which it saves to.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Prefs {
    pub load: Option<PathBuf>,
    pub save: Option<PathBuf>,
    /// Forged Alliance's `Game.prefs`, when the engine's own is loaded:
    /// what ours lacks of it (key bindings, interface options, UI mods) is
    /// brought over before the interface starts
    /// (`ui::prefs::import_faf_file`).
    pub import: Option<PathBuf>,
}

/// Picks the preference files: an explicit `--prefs` file is both read and
/// written. Otherwise the first that exists of `dev/Game.prefs` (a source
/// checkout's), the engine's own ([`prefs_path`]) and Forged Alliance's
/// ([`faf_prefs_path`]: imported, never written) is read, and the engine's
/// own is written. When the engine's own is read, Forged Alliance's is
/// [`Prefs::import`]ed from. `fixed` (a `--screenshot` run) reads and
/// writes no saved file, so it looks the same on every machine.
pub fn choose_prefs(explicit: Option<PathBuf>, fixed: bool) -> Prefs {
    let dev = is_dev_checkout().then(|| PathBuf::from("dev/Game.prefs"));
    choose_prefs_from(explicit, fixed, dev, prefs_path(), faf_prefs_path())
}

fn choose_prefs_from(explicit: Option<PathBuf>, fixed: bool, dev: Option<PathBuf>, own: Option<PathBuf>, faf: Option<PathBuf>) -> Prefs {
    if let Some(p) = explicit {
        return Prefs { load: Some(p.clone()).filter(|p| p.is_file()), save: Some(p), import: None };
    }
    if fixed {
        return Prefs::default();
    }
    if let Some(dev) = dev.filter(|p| p.is_file()) {
        return Prefs { load: Some(dev.clone()), save: Some(dev), import: None };
    }
    let faf = faf.filter(|p| p.is_file());
    match own.clone().filter(|p| p.is_file()) {
        Some(own) => Prefs { load: Some(own.clone()), save: Some(own), import: faf },
        None => Prefs { load: faf, save: own, import: None },
    }
}

/// The settings file the found locations can be saved to.
pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.ini"))
}

/// Running from a source checkout (`cargo run` in the repo): logs and
/// debugging dumps go in the working directory, as they always have.
pub fn is_dev_checkout() -> bool {
    Path::new("Cargo.toml").is_file() && Path::new("src/main.rs").is_file()
}

/// Where the log goes unless `--log` says: `game.log` in a source checkout's
/// working directory, else beside the program (beside the `.app` on macOS:
/// files written inside a signed bundle break its signature), else in
/// [`config_dir`] when that can't be written (Program Files, or a macOS app
/// run from its download location, which is read-only).
pub fn default_log() -> PathBuf {
    if is_dev_checkout() {
        return PathBuf::from("game.log");
    }
    let beside = exe_dirs().pop();
    beside
        .into_iter()
        .chain(config_dir())
        .map(|dir| dir.join("game.log"))
        .find(|log| log.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::OpenOptions::new().append(true).create(true).open(log).is_ok())
        .unwrap_or_else(|| PathBuf::from("game.log"))
}

#[derive(Debug, Default, PartialEq)]
struct Settings {
    fa: Option<PathBuf>,
    game: Option<PathBuf>,
}

fn read_settings() -> Settings {
    settings_path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse_settings(&t)).unwrap_or_default()
}

/// `key = value` lines; `#` starts a comment line.
fn parse_settings(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().trim_matches('"');
        if v.is_empty() {
            continue;
        }
        match k.trim() {
            "fa" => s.fa = Some(PathBuf::from(v)),
            "game" => s.game = Some(PathBuf::from(v)),
            _ => {}
        }
    }
    s
}

/// Saves `install` to the settings file, so the next start finds it. The
/// tests' cached FAF archive isn't saved: a saved folder comes first, so it
/// would hide a FAF client installed later and a newer [`FAF_TAG`].
pub fn save(install: &Install) -> std::io::Result<PathBuf> {
    let path = settings_path().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    // The FAF folder rather than its init file when it's the usual one.
    let fa = match install.init.file_name().and_then(|n| n.to_str()) {
        Some("init_local_development.lua") => crate::engine::repository_root(&install.init).unwrap_or_else(|| install.init.parent().unwrap().to_path_buf()),
        Some("init_faf.lua") => install.init.parent().and_then(Path::parent).unwrap().to_path_buf(),
        _ => install.init.clone(),
    };
    // A `--game-type` init isn't FAF's: keep the FAF folder saved before.
    let fa = if install.init_from.starts_with("--game-type") { read_settings().fa } else { (install.init_from != CACHED_FAF).then_some(fa) };
    let fa = fa.map(|fa| format!("fa = {}\n", fa.display())).unwrap_or_default();
    let text = format!(
        "# Where rts-core-engine finds FAF's Lua (fa) and Supreme Commander: Forged Alliance (game).\n\
         # Delete a line to search for it again at the next start.\n\
         {fa}game = {}\n",
        install.game.display()
    );
    std::fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_settings_folder_moves_to_the_new_name() {
        let base = std::env::temp_dir().join(format!("rts-app-dir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(OLD_APP_DIR)).unwrap();
        std::fs::write(base.join(OLD_APP_DIR).join("settings.ini"), "fa = x\n").unwrap();
        let dir = app_dir_in(&base);
        assert_eq!(dir, base.join(APP_DIR));
        assert_eq!(std::fs::read_to_string(dir.join("settings.ini")).unwrap(), "fa = x\n");
        assert!(!base.join(OLD_APP_DIR).exists());
        // Both there: the new one is kept as it is, the old left alone.
        std::fs::create_dir_all(base.join(OLD_APP_DIR)).unwrap();
        assert_eq!(app_dir_in(&base), base.join(APP_DIR));
        assert!(base.join(OLD_APP_DIR).exists() && dir.join("settings.ini").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `--prefs` is read (when it exists) and written; a screenshot run
    /// touches no saved file; FAF's own file is never written.
    #[test]
    fn chooses_preference_files() {
        let given = PathBuf::from("no/such/Game.prefs");
        assert_eq!(choose_prefs(Some(given.clone()), true), Prefs { load: None, save: Some(given), import: None });
        assert_eq!(choose_prefs(None, true), Prefs::default());
        let chosen = choose_prefs(None, false);
        assert!(chosen.save.is_some());
        assert_ne!(chosen.save, faf_prefs_path());
    }

    /// The engine's own file, once there, is read and written, and Forged
    /// Alliance's imported from; before that FAF's is read and ours
    /// written; a source checkout's `dev/Game.prefs` and `--prefs` import
    /// nothing.
    #[test]
    fn imports_from_faf_prefs_once_ours_exists() {
        let dir = std::env::temp_dir().join(format!("rts-prefs-choice-{}", std::process::id()));
        let (own, faf, dev) = (dir.join("own/Game.prefs"), dir.join("faf/Game.prefs"), dir.join("dev/Game.prefs"));
        let pick = || choose_prefs_from(None, false, Some(dev.clone()), Some(own.clone()), Some(faf.clone()));
        assert_eq!(pick(), Prefs { load: None, save: Some(own.clone()), import: None }, "neither there");
        std::fs::create_dir_all(faf.parent().unwrap()).unwrap();
        std::fs::write(&faf, "profile = {}\n").unwrap();
        assert_eq!(pick(), Prefs { load: Some(faf.clone()), save: Some(own.clone()), import: None }, "FAF's read whole");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, "profile = {}\n").unwrap();
        assert_eq!(pick(), Prefs { load: Some(own.clone()), save: Some(own.clone()), import: Some(faf.clone()) }, "ours, FAF's imported");
        assert_eq!(choose_prefs_from(Some(own.clone()), false, None, Some(own.clone()), Some(faf.clone())).import, None, "--prefs");
        std::fs::create_dir_all(dev.parent().unwrap()).unwrap();
        std::fs::write(&dev, "profile = {}\n").unwrap();
        assert_eq!(pick(), Prefs { load: Some(dev.clone()), save: Some(dev.clone()), import: None }, "a checkout's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn looks_for_flatpak_and_snap_steam() {
        let roots = unix_steam_roots(Path::new("/home/p"), Some(PathBuf::from("/data")));
        for want in ["/data/Steam", "/home/p/.local/share/Steam", "/home/p/.var/app/com.valvesoftware.Steam/.local/share/Steam", "/home/p/snap/steam/common/.local/share/Steam"] {
            assert!(roots.contains(&PathBuf::from(want)), "{want} not in {roots:?}");
        }
    }

    #[test]
    fn reads_steam_library_paths() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(vdf_paths(vdf), [PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
    }

    #[test]
    fn reads_faf_clients_game_path() {
        let t = "fa_path = \"C:/Program Files (x86)/Steam/steamapps/common/Supreme Commander Forged Alliance\"\ncustom_vault_path = \"C:/x\"\nGameType = \"faf\"\n";
        assert_eq!(lua_string(t, "fa_path").as_deref(), Some("C:/Program Files (x86)/Steam/steamapps/common/Supreme Commander Forged Alliance"));
        assert_eq!(lua_string(t, "fa"), None);
    }

    #[test]
    fn settings_round_trip_lines() {
        let s = parse_settings("# comment\nfa = C:/x/fa\ngame = \"D:/Games/FA\"\nother = 1\n");
        assert_eq!(s, Settings { fa: Some("C:/x/fa".into()), game: Some("D:/Games/FA".into()) });
        assert_eq!(parse_settings("fa =\n"), Settings::default());
    }

    /// A repository checkout and a FAF client data folder each lead to
    /// their init file; a game folder needs its unit archive.
    #[test]
    fn recognises_fa_and_game_folders() {
        let dir = std::env::temp_dir().join(format!("install_test_{}", std::process::id()));
        let (repo, client, game) = (dir.join("fa"), dir.join("FAForever"), dir.join("game"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(client.join("bin")).unwrap();
        std::fs::create_dir_all(game.join("gamedata")).unwrap();
        std::fs::write(client.join("bin/init_faf.lua"), "").unwrap();
        // FAF 3839 on: the development init file is in setup/bin.
        std::fs::create_dir_all(repo.join("setup/bin")).unwrap();
        std::fs::write(repo.join("setup/bin/init_local_development.lua"), "").unwrap();
        assert_eq!(init_file(&repo), Some(repo.join("setup/bin/init_local_development.lua")));
        std::fs::write(repo.join("init_local_development.lua"), "").unwrap();
        assert_eq!(init_file(&repo), Some(repo.join("init_local_development.lua")));
        assert_eq!(init_file(&client), Some(client.join("bin/init_faf.lua")));
        assert_eq!(init_file(&dir), None);
        assert!(!is_game_dir(&game));
        std::fs::write(game.join("gamedata/units.scd"), "").unwrap();
        assert!(is_game_dir(&game));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A folder given with `--fa` / `--game-dir` that isn't the right one
    /// is named in the message, with what was expected in it, what gave it,
    /// and (a vault given as FAF's) which option takes it instead.
    #[test]
    fn a_wrong_given_folder_is_named() {
        let dir = std::env::temp_dir().join(format!("install_given_test_{}", std::process::id()));
        let (vault, fa, game) = (dir.join("my vault"), dir.join("fa"), dir.join("game"));
        std::fs::create_dir_all(vault.join("maps")).unwrap();
        std::fs::create_dir_all(fa.join("setup/bin")).unwrap();
        std::fs::write(fa.join("setup/bin/init_local_development.lua"), "").unwrap();
        std::fs::create_dir_all(game.join("gamedata")).unwrap();
        std::fs::write(game.join(GAME_FILE), "").unwrap();
        let given = |path: &Path, by| Some(Given { path: path.to_path_buf(), by });

        // A vault as --fa: the saved pick isn't used in its place.
        let saved = Settings { fa: Some(fa.clone()), game: None };
        let missing = locate_from(given(&vault, "--fa"), given(&game, "--game-dir"), saved).unwrap_err();
        assert!(missing.fa && !missing.game && missing.game_given.is_none());
        let text = missing.to_string();
        for want in [vault.display().to_string().as_str(), "given with --fa", "setup/bin/init_local_development.lua", "bin/init_faf.lua", "--vault <DIR>", "leave the option out"] {
            assert!(text.contains(want), "{want:?} not in:\n{text}");
        }

        // A folder that isn't the game, and one that isn't there.
        let text = locate_from(given(&fa, "RTS_FA"), given(&vault, "RTS_GAME_DIR"), Settings::default()).unwrap_err().to_string();
        assert!(text.contains("given with RTS_GAME_DIR") && text.contains("it has no gamedata/units.scd") && !text.contains("FAF's Lua"), "{text}");
        let text = locate_from(given(&dir.join("nope"), "--fa"), given(&game, "--game-dir"), Settings::default()).unwrap_err().to_string();
        assert!(text.contains("doesn't exist") && !text.contains("--vault"), "{text}");

        // Both right (a space in the path is fine): found, with what gave each.
        let found = locate_from(given(&fa, "--fa"), given(&game, "RTS_GAME_DIR"), Settings::default()).unwrap();
        assert_eq!(found, Install { init: fa.join("setup/bin/init_local_development.lua"), game, init_from: "--fa", game_from: "RTS_GAME_DIR" });
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn worktree_main_checkout_parent_resolves_relative_and_absolute_gitdir() {
        let dir = crate::net::vault::tests::temp_dir("worktree");
        let main_repo = dir.join("repos/rts-core-engine");
        let git_common = main_repo.join(".git");
        let wt_meta_rel = git_common.join("worktrees/wt-rel");
        let wt_meta_abs = git_common.join("worktrees/wt-abs");
        let wt_rel = main_repo.join(".claude/worktrees/wt-rel");
        let wt_abs = dir.join("elsewhere/wt-abs");
        for d in [&wt_meta_rel, &wt_meta_abs, &wt_rel, &wt_abs] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(wt_meta_rel.join("commondir"), "../..\n").unwrap();
        std::fs::write(wt_meta_abs.join("commondir"), format!("{}\n", git_common.display())).unwrap();
        std::fs::write(wt_rel.join(".git"), "gitdir: ../../../.git/worktrees/wt-rel\n").unwrap();
        std::fs::write(wt_abs.join(".git"), format!("gitdir: {}\n", wt_meta_abs.display())).unwrap();

        let expected = std::fs::canonicalize(dir.join("repos")).unwrap();
        assert_eq!(main_checkout_parent(&main_repo), None, "normal repo has a .git directory, not a worktree file");
        assert_eq!(main_checkout_parent(&wt_rel).and_then(|p| std::fs::canonicalize(p).ok()), Some(expected.clone()));
        assert_eq!(main_checkout_parent(&wt_abs).and_then(|p| std::fs::canonicalize(p).ok()), Some(expected));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn game_type_finds_its_init_file_in_the_game_folder() {
        let game = std::env::temp_dir().join(format!("rts-game-type-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&game);
        for f in [GAME_FILE, "bin/SupComDataPath.lua", "Git-LOUD/bin/SupComDataPath.lua"] {
            std::fs::create_dir_all(game.join(f).parent().unwrap()).unwrap();
            std::fs::write(game.join(f), "").unwrap();
        }
        let given = || Some(Given { path: game.clone(), by: "--game-dir" });
        let base = locate_in_game(GameType::Base, given(), Settings::default()).unwrap();
        assert_eq!((base.init, base.init_from), (game.join("bin/SupComDataPath.lua"), "--game-type base"));
        // A Git-LOUD checkout when there's no release.
        assert_eq!(locate_in_game(GameType::Loud, given(), Settings::default()).unwrap().init, game.join("Git-LOUD/bin/SupComDataPath.lua"));
        std::fs::create_dir_all(game.join("LOUD/bin")).unwrap();
        std::fs::write(game.join("LOUD/bin/LoudDataPath.lua"), "").unwrap();
        assert_eq!(locate_in_game(GameType::Loud, given(), Settings::default()).unwrap().init, game.join("LOUD/bin/LoudDataPath.lua"));
        std::fs::remove_file(game.join("bin/SupComDataPath.lua")).unwrap();
        let missing = locate_in_game(GameType::Base, given(), Settings::default()).unwrap_err();
        assert!(missing.fa && !missing.game && matches!(missing.game_type, Some((GameType::Base, _))));
        assert!(missing.to_string().contains("bin/SupComDataPath.lua"), "{missing}");
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn faf_coop_finds_init_coop_beside_init_faf() {
        let dir = std::env::temp_dir().join(format!("rts-faf-coop-campaigns-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (client, game) = (dir.join("FAForever"), dir.join("game"));
        for f in [client.join("bin/init_faf.lua"), game.join(GAME_FILE)] {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "").unwrap();
        }
        let fa = || Some(Given { path: client.clone(), by: "RTS_FA" });
        let game_given = || Some(Given { path: game.clone(), by: "--game-dir" });
        let missing = locate_coop(fa(), game_given(), Settings::default()).unwrap_err();
        assert!(missing.fa && matches!(missing.game_type, Some((GameType::FafCoop, _))));
        assert!(missing.to_string().contains("init_coop.lua"), "{missing}");
        std::fs::write(client.join("bin/init_coop.lua"), "").unwrap();
        let found = locate_coop(fa(), game_given(), Settings::default()).unwrap();
        assert_eq!((found.init, found.init_from, found.game), (client.join("bin/init_coop.lua"), "--game-type faf-coop-campaigns", game));
        assert_eq!("faf-coop-campaigns".parse::<GameType>(), Ok(GameType::FafCoop));
        let _ = std::fs::remove_dir_all(&dir);
    }

}
