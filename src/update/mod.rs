//! The updater: finds a newer release, downloads and checks it, puts it in
//! place of this one, restarts into it, and goes back when it doesn't work.
//! docs/guides/updating.md has the whole flow; the main menu's dialogs are
//! `/lua/ui/menus/updater.lua`, on the natives in `ui/updater.rs`.
//!
//! Only a player's copy updates itself: an unpacked download, running under
//! its own name ([`Place`]). A build from source, or the program standing
//! in for the game's own exe under the FAF client or LOUD, is left alone.
//!
//! Every step goes to `update.log` beside `game.log` ([`note`]), which a new
//! start doesn't empty.
//!
//! Nothing here reaches the sim.

mod apply;
mod restart;
pub mod release;

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::install;
use crate::net::vault::{self, FetchError};
use apply::{NotInstalled, Point};
use release::{Download, Policy, Release};
pub use restart::{Relaunch, hand_over, startup};

/// This version, as the releases write it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How many earlier versions are kept to go back to. Each is about as big
/// as the program: 250 MB on Windows, most of it the symbols.
const KEEP: usize = 2;

/// How far an update is.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    /// Nothing asked yet.
    Idle,
    Checking,
    /// This is the newest version.
    Current,
    /// [`Shared::release`] is newer.
    Available,
    Downloading { received: u64, total: u64 },
    Working(Step),
    /// The new version is in place: a restart runs it.
    Installed,
    Failed { step: Step, reason: String },
}

/// The steps that aren't the download itself; also what failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Check,
    Download,
    /// The download is the file the release says.
    Verify,
    Unpack,
    /// The new version starts on this computer.
    Test,
    /// The restore point is made.
    BackUp,
    Install,
    /// The old version is to be put back after a failed install: if that
    /// fails too, the next start tries again.
    Undo,
    RollBack,
}

impl Step {
    /// Its name in the interface's Lua.
    pub fn name(self) -> &'static str {
        match self {
            Step::Check => "check",
            Step::Download => "download",
            Step::Verify => "verify",
            Step::Unpack => "unpack",
            Step::Test => "test",
            Step::BackUp => "backup",
            Step::Install => "install",
            Step::Undo => "undo",
            Step::RollBack => "rollback",
        }
    }
}

/// What the main menu tells the player once after a start.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// Updated from this version.
    Updated(String),
    /// Went back from this version.
    RolledBack(String),
    /// An update to this version was cut short and undone.
    Undone(String),
}

/// The updater's state, for the interface.
#[derive(Debug, Clone)]
pub struct Shared {
    pub phase: Phase,
    pub release: Option<Release>,
    pub policy: Option<Policy>,
    /// Why this copy can't update itself, once checked.
    pub cannot: Option<String>,
    pub notice: Option<Notice>,
    /// The player has been asked about [`Shared::release`] this run: "not
    /// now" holds until the next.
    pub asked: bool,
    /// When a check last succeeded.
    checked: Option<Instant>,
    relaunch: Option<Relaunch>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { phase: Phase::Idle, release: None, policy: None, cannot: None, notice: None, asked: false, checked: None, relaunch: None });
static CANCEL: AtomicBool = AtomicBool::new(false);
static HANDING_OVER: AtomicBool = AtomicBool::new(false);

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The state now.
pub fn state() -> Shared {
    shared().clone()
}

fn set_phase(phase: Phase) {
    shared().phase = phase;
}

/// Where the program is and where updates work.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// The folder the download was unpacked to (on a Mac, the one holding
    /// the app).
    root: PathBuf,
    /// The program, from `root`.
    exe: PathBuf,
    /// Downloads, restore points and [`Saved`]: `updates/` in `root`, so a
    /// file moves there without being copied; on a Mac in the settings
    /// folder, as `root` is usually Applications.
    work: PathBuf,
    /// The player's settings a restore point copies.
    settings: Vec<PathBuf>,
}

impl Place {
    fn saved_path(&self) -> PathBuf {
        self.work.join("state.json")
    }

    fn saved(&self) -> Saved {
        std::fs::read(self.saved_path()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }

    fn save(&self, saved: &Saved) -> io::Result<()> {
        apply::write_whole(&self.saved_path(), &serde_json::to_vec_pretty(saved).map_err(io::Error::other)?)
    }

    fn new_version(&self) -> PathBuf {
        self.work.join("new")
    }

    fn trash(&self) -> PathBuf {
        self.work.join("trash")
    }

    fn point_dir(&self, version: &str) -> PathBuf {
        self.work.join("restore").join(version)
    }

    /// Keeps other copies of the program from updating the folder while the
    /// answer is held.
    fn lock(&self) -> Result<std::fs::File, String> {
        let lock = std::fs::File::create(self.work.join("lock")).map_err(|e| format!("couldn't make the lock file: {e}"))?;
        lock.try_lock().map_err(|_| "another copy of the program is updating it".to_owned())?;
        Ok(lock)
    }

    /// The restore points, newest first.
    fn points(&self) -> Vec<(PathBuf, Point)> {
        let dirs = std::fs::read_dir(self.work.join("restore")).into_iter().flatten().flatten().map(|e| e.path());
        let mut points: Vec<(PathBuf, Point)> = dirs.filter_map(|d| Point::read(&d).map(|p| (d, p))).collect();
        points.sort_by_key(|(_, p)| std::cmp::Reverse(p.made));
        points
    }

    /// The restore point of what `version` replaced, if there is one.
    fn previous(&self, version: &str) -> Option<(PathBuf, Point)> {
        self.points().into_iter().find(|(_, p)| p.replaced_by == version)
    }
}

/// What is remembered between starts (`updates/state.json`). An older
/// version may read what a newer one wrote: fields are only ever added.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The version the player doesn't want to be asked about again.
    skip: Option<String>,
    /// The update last installed.
    update: Option<Installed>,
    /// Just went back from this version.
    rolled_back: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Installed {
    from: String,
    to: String,
    stage: Stage,
    /// How often it was started without reaching the main menu.
    #[serde(default)]
    starts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    /// Files are being moved: found at a start, it was cut short.
    Installing,
    /// In place, not yet seen to work.
    Installed,
    /// It reached the main menu.
    Confirmed,
}

/// This copy's place, or why it can't update itself. Worked out once, at
/// the start: on Linux the running program's path follows it into the
/// restore point.
pub fn place() -> Result<&'static Place, String> {
    static PLACE: OnceLock<Result<Place, String>> = OnceLock::new();
    PLACE.get_or_init(find_place).as_ref().map_err(Clone::clone)
}

fn find_place() -> Result<Place, String> {
    let exe = std::env::current_exe().map_err(|e| format!("the program's own path isn't known: {e}"))?;
    let root = install::exe_dirs().pop().ok_or("the program's own folder isn't known")?;
    let program = format!("rts-core-engine{}", std::env::consts::EXE_SUFFIX);
    if exe.file_name().is_none_or(|n| *n != *program) {
        return Err(format!("it runs as {}, put there by another program", exe.display()));
    }
    // Every download has the licence notices; a build from source doesn't.
    let dir = exe.parent().unwrap_or(&root);
    if ![dir.join("THIRD-PARTY-LICENSES.txt"), dir.join("../Resources/THIRD-PARTY-LICENSES.txt")].iter().any(|f| f.is_file()) {
        return Err("it was built from source".into());
    }
    let work = if cfg!(target_os = "macos") { install::config_dir().ok_or("there's no settings folder")? } else { root.clone() }.join("updates");
    let exe = exe.strip_prefix(&root).map_err(|e| e.to_string())?.to_path_buf();
    let settings = [install::prefs_path(), install::settings_path()].into_iter().flatten().collect();
    Ok(Place { root, exe, work, settings })
}

/// Whether files can be replaced in the program's folder.
fn writable(place: &Place) -> Result<(), String> {
    let probe = place.root.join(".update-check");
    let tried = std::fs::write(&probe, b"").and_then(|()| std::fs::remove_file(&probe)).and_then(|()| std::fs::create_dir_all(&place.work));
    tried.map_err(|e| format!("its folder can't be written ({}: {e})", place.root.display()))
}

static LOG: OnceLock<PathBuf> = OnceLock::new();

/// Starts `update.log`, beside the engine's own log.
fn open_log() {
    LOG.get_or_init(|| install::default_log().with_file_name("update.log"));
}

/// Where `update.log` is, once something was written.
pub fn log_path() -> Option<&'static Path> {
    LOG.get().map(PathBuf::as_path).filter(|p| p.is_file())
}

/// Writes a line to `update.log` and the engine's log.
fn note(text: &str) {
    use std::io::Write;
    use tracing_subscriber::fmt::{format::Writer, time::FormatTime};
    tracing::info!(target: "update", "{text}");
    let Some(path) = LOG.get() else { return };
    let mut time = String::new();
    let _ = tracing_subscriber::fmt::time::SystemTime.format_time(&mut Writer::new(&mut time));
    if let Ok(mut log) = std::fs::OpenOptions::new().append(true).create(true).open(path) {
        let _ = writeln!(log, "{time} {VERSION}: {text}");
    }
}

/// Where releases are asked for and where their files must come from:
/// GitHub, or `RTS_UPDATE_URL` for both (a local server in tests).
fn addresses() -> (String, String) {
    const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
    let api = REPOSITORY.replace("https://github.com/", "https://api.github.com/repos/") + "/releases/";
    let base = vault::base_url(&api, "RTS_UPDATE_URL");
    let origin = if base == api { format!("{REPOSITORY}/releases/download/") } else { base.clone() };
    (format!("{base}latest"), origin)
}

/// Whether to look for a newer version without being asked: a player's
/// copy, not a build from source (unless it's given a test server).
pub fn checks_by_itself() -> bool {
    place().is_ok() || std::env::var_os("RTS_UPDATE_URL").is_some()
}

/// How long an answer is good for when nobody asked: the main menu opens
/// after every game, and GitHub answers 60 questions an hour from one address.
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);

/// Looks for a newer version on a thread; the answer is in [`state`]. Not
/// while a check or an update is under way, nor again within
/// [`CHECK_EVERY`] unless the player `asked`.
pub fn check(asked: bool) {
    {
        let mut s = shared();
        if !matches!(s.phase, Phase::Idle | Phase::Current | Phase::Available | Phase::Failed { .. }) {
            return;
        }
        if !asked && matches!(s.phase, Phase::Current | Phase::Available) && s.checked.is_some_and(|at| at.elapsed() < CHECK_EVERY) {
            return;
        }
        s.phase = Phase::Checking;
    }
    let failed = |reason: String| {
        note(&format!("checking for updates failed: {reason}"));
        set_phase(Phase::Failed { step: Step::Check, reason });
    };
    let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
        if let Err(reason) = look() {
            failed(reason);
        }
    });
    if let Err(e) = spawned {
        failed(format!("couldn't start a thread: {e}"));
    }
}

fn look() -> Result<(), String> {
    let (url, origin) = addresses();
    let json = vault::fetch(&url, "GitHub", |_, _| {}).map_err(|e| match e {
        FetchError::NotFound => "there are no releases yet".to_owned(),
        FetchError::Failed(reason) => reason,
    })?;
    let release = release::parse(&json, release::platform_suffix(), &origin)?;
    // Without its policy nobody is kept from playing: GitHub being down
    // mustn't stop a game.
    let policy = release.policy_url.as_deref().and_then(|url| {
        let file = vault::fetch(url, "GitHub", |_, _| {}).map_err(|e| format!("{e:?}"));
        file.and_then(|json| release::parse_policy(&json)).inspect_err(|e| note(&format!("the release's update policy couldn't be read: {e}"))).ok()
    });
    let newer = release.version > release::current();
    note(&format!(
        "the newest release is {}{}{}",
        release.version,
        if newer && release.download.is_none() { " (no download for this system yet)" } else { "" },
        policy.as_ref().filter(|p| p.minimum_online > release::current()).map(|p| format!("; online games need {} or newer", p.minimum_online)).unwrap_or_default(),
    ));
    let cannot = place().and_then(writable).err();
    let mut s = shared();
    s.phase = if newer { Phase::Available } else { Phase::Current };
    s.asked &= s.release.as_ref().is_some_and(|r| r.version == release.version);
    (s.release, s.policy, s.cannot, s.checked) = (Some(release), policy, cannot, Some(Instant::now()));
    Ok(())
}

/// The oldest version allowed online, when this one is older: the newest
/// release's policy, if it could be read this run.
pub fn online_blocked() -> Option<Policy> {
    shared().policy.clone().filter(|p| p.minimum_online > release::current())
}

/// The version the player chose not to be asked about.
pub fn skipped() -> Option<String> {
    place().ok()?.saved().skip
}

/// The player is being asked about the newest version.
pub fn asked() {
    shared().asked = true;
}

/// Don't ask about the newest version again.
pub fn skip() {
    let version = shared().release.as_ref().map(|r| r.version.to_string());
    if let (Ok(place), Some(version)) = (place(), version) {
        note(&format!("skipping {version}, as asked"));
        let saved = Saved { skip: Some(version), ..place.saved() };
        if let Err(e) = place.save(&saved) {
            note(&format!("couldn't remember that: {e}"));
        }
    }
}

/// The version [`roll_back`] would go back to.
pub fn previous() -> Option<String> {
    Some(place().ok()?.previous(VERSION)?.1.version)
}

/// Downloads and installs the newest version on a thread, up to
/// [`Phase::Installed`].
pub fn install() {
    let release = {
        let mut s = shared();
        if !matches!(s.phase, Phase::Available | Phase::Failed { .. }) {
            return;
        }
        let Some(release) = s.release.clone() else { return };
        s.phase = Phase::Downloading { received: 0, total: release.download.as_ref().map_or(0, |d| d.size) };
        release
    };
    CANCEL.store(false, Ordering::SeqCst);
    let spawned = std::thread::Builder::new().name("update".into()).spawn(move || {
        let done = place().map_err(|e| (Step::Install, e)).and_then(|place| install_into(place, VERSION, &release, &set_phase, &CANCEL));
        set_phase(match done {
            Ok(()) => Phase::Installed,
            // As the player asked: back to the offer.
            Err((Step::Download, _)) if CANCEL.load(Ordering::SeqCst) => Phase::Available,
            Err((step, reason)) => Phase::Failed { step, reason },
        });
    });
    if let Err(e) = spawned {
        set_phase(Phase::Failed { step: Step::Download, reason: format!("couldn't start a thread: {e}") });
    }
}

/// Gives up on a download. Past the download it's a matter of seconds, so
/// nothing is interrupted there.
pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Goes back to the version this one replaced; a restart then runs it.
pub fn roll_back() {
    let result = place().and_then(|place| go_back(place, VERSION, false));
    match result {
        Ok(_) => set_phase(Phase::Installed),
        Err(reason) => set_phase(Phase::Failed { step: Step::RollBack, reason }),
    }
}

/// Restarts into the version now in place once the window has closed
/// ([`take_relaunch`]).
pub fn restart() {
    let updated = place().is_ok_and(|p| p.saved().update.is_some_and(|u| u.stage == Stage::Installed));
    shared().relaunch = Some(if updated { Relaunch::Updated } else { Relaunch::RolledBack });
}

/// The restart asked for, once the window has closed: whoever takes it
/// does it, with [`hand_over`].
pub fn take_relaunch() -> Option<Relaunch> {
    let next = shared().relaunch.take();
    HANDING_OVER.fetch_or(next.is_some(), Ordering::SeqCst);
    next
}

/// Whether a restart was taken: the process has yet to see it through.
pub fn handing_over() -> bool {
    HANDING_OVER.load(Ordering::SeqCst)
}

/// The main menu is up: this version works. Says once what the player
/// should hear about it ([`Shared::notice`]).
pub fn confirm() {
    let Ok(place) = place() else { return };
    let notice = confirm_in(place, VERSION);
    if notice.is_some() {
        shared().notice = notice;
    }
}

/// The player has seen the notice.
pub fn clear_notice() {
    shared().notice = None;
}

fn confirm_in(place: &Place, version: &str) -> Option<Notice> {
    let mut saved = place.saved();
    if let Some(from) = saved.rolled_back.take() {
        let _ = place.save(&saved);
        return Some(Notice::RolledBack(from));
    }
    let update = saved.update.as_mut().filter(|u| u.to == version && u.stage == Stage::Installed)?;
    (update.stage, update.starts) = (Stage::Confirmed, 0);
    let from = update.from.clone();
    if let Err(e) = place.save(&saved) {
        note(&format!("couldn't remember that {version} works: {e}"));
    }
    note(&format!("{version} reached the main menu: the update from {from} is done"));
    for (dir, point) in place.points().into_iter().skip(KEEP) {
        note(&format!("deleting the restore point of {}", point.version));
        let _ = std::fs::remove_dir_all(dir);
    }
    Some(Notice::Updated(from))
}

type Failure = (Step, String);

/// Downloads `release` and puts it in place of `current` in `place`,
/// telling `report` how far it is.
fn install_into(place: &Place, current: &str, release: &Release, report: &dyn Fn(Phase), cancel: &AtomicBool) -> Result<(), Failure> {
    let version = release.version.to_string();
    note(&format!("updating {current} to {version} in {}", place.root.display()));
    install_steps(place, current, &version, release, report, cancel).inspect_err(|(step, reason)| {
        note(&format!("the update to {version} failed ({}): {reason}", step.name()));
        // Nothing of it is needed any more.
        let _ = std::fs::remove_dir_all(place.new_version());
    })
}

fn install_steps(place: &Place, current: &str, version: &str, release: &Release, report: &dyn Fn(Phase), cancel: &AtomicBool) -> Result<(), Failure> {
    writable(place).map_err(|e| (Step::Install, e))?;
    let _lock = place.lock().map_err(|e| (Step::Install, e))?;

    let file = release.download.as_ref().ok_or_else(|| (Step::Download, format!("{version} has no download for this system yet")))?;
    let bytes = download(file, report, cancel).map_err(|e| (Step::Download, e))?;

    report(Phase::Working(Step::Verify));
    verify(&bytes, file).map_err(|e| (Step::Verify, e))?;
    note(&format!("downloaded {} ({} bytes), SHA-256 as released", file.name, file.size));

    report(Phase::Working(Step::Unpack));
    let new = place.new_version();
    apply::unpack(&bytes, &file.name, &new).map_err(|e| (Step::Unpack, format!("couldn't unpack it: {e}")))?;
    drop(bytes);

    report(Phase::Working(Step::Test));
    test_run(&new.join(&place.exe), version).map_err(|e| (Step::Test, e))?;

    report(Phase::Working(Step::BackUp));
    let point = back_up(place, current, version, &new).map_err(|e| (Step::BackUp, format!("couldn't make a restore point: {e}")))?;

    report(Phase::Working(Step::Install));
    put_in_place(place, &new, &point)?;
    note(&format!("{version} is in place; {current} is kept in {}", place.point_dir(current).display()));
    Ok(())
}

fn download(file: &Download, report: &dyn Fn(Phase), cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    note(&format!("downloading {}", file.url));
    vault::fetch_while(&file.url, "GitHub", |received, _| {
        report(Phase::Downloading { received, total: file.size });
        !cancel.load(Ordering::SeqCst)
    })
    .map_err(|e| match e {
        FetchError::NotFound => format!("{} isn't there any more", file.url),
        FetchError::Failed(reason) => reason,
    })
}

fn verify(bytes: &[u8], file: &Download) -> Result<(), String> {
    if bytes.len() as u64 != file.size {
        return Err(format!("the download is damaged: {} bytes instead of {}", bytes.len(), file.size));
    }
    let got: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if got != file.sha256 {
        return Err(format!("the download isn't the released file: its SHA-256 is {got}, not {}", file.sha256));
    }
    Ok(())
}

/// Starts the new version just far enough to say its version, before
/// anything is replaced: a system too old for it, or a virus scanner that
/// won't have it, shows here.
fn test_run(exe: &Path, version: &str) -> Result<(), String> {
    let failed = |why: String| format!("{version} doesn't run on this computer: {why}");
    let mut command = Command::new(exe);
    command.arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = command.spawn().map_err(|e| failed(e.to_string()))?;
    let started = Instant::now();
    while child.try_wait().map_err(|e| failed(e.to_string()))?.is_none() {
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            return Err(failed("it didn't answer within a minute".into()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().map_err(|e| failed(e.to_string()))?;
    let said = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return Err(failed(format!("{}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim())));
    }
    // `rts-core-engine 0.5.8+0a05b33f`
    let says = said.split_whitespace().nth(1).map(|v| v.split('+').next().unwrap_or(v));
    if says != Some(version) {
        return Err(format!("the download says it is {:?}, not {version}", said.trim()));
    }
    Ok(())
}

/// Plans the update and copies the player's settings into the restore
/// point (the program's files move there as they're replaced).
fn back_up(place: &Place, current: &str, version: &str, new: &Path) -> io::Result<Point> {
    let dir = place.point_dir(current);
    if dir.exists() {
        // From an update since undone by hand.
        std::fs::remove_dir_all(&dir)?;
    }
    let units = apply::units(new, &place.root, &place.exe, cfg!(target_os = "macos"))?;
    for file in &place.settings {
        if let (true, Some(name)) = (file.is_file(), file.file_name()) {
            std::fs::create_dir_all(dir.join("settings"))?;
            std::fs::copy(file, dir.join("settings").join(name))?;
        }
    }
    let made = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Ok(Point { version: current.into(), replaced_by: version.into(), made, units })
}

fn put_in_place(place: &Place, new: &Path, point: &Point) -> Result<(), Failure> {
    let update = |stage| Some(Installed { from: point.version.clone(), to: point.replaced_by.clone(), stage, starts: 0 });
    let before = place.saved();
    place.save(&Saved { update: update(Stage::Installing), ..before.clone() }).map_err(|e| (Step::Install, format!("couldn't write down the update: {e}")))?;
    match apply::install(new, &place.root, &place.point_dir(&point.version), point, &place.trash()) {
        Ok(()) => {
            // Not being able to say so isn't a failure: the next start sees
            // that every file is in place.
            if let Err(e) = place.save(&Saved { update: update(Stage::Installed), skip: None, rolled_back: None }) {
                note(&format!("couldn't write down that the update is done: {e}"));
            }
            Ok(())
        }
        Err(NotInstalled::AsBefore(e)) => {
            let _ = place.save(&before);
            let _ = std::fs::remove_dir_all(place.point_dir(&point.version));
            Err((Step::Install, e))
        }
        // `Stage::Installing` stays, for the next start.
        Err(NotInstalled::Halfway(e)) => Err((Step::Undo, e)),
    }
}

/// Puts back the version `current` replaced, which isn't offered again
/// until there's a newer one. `settings_too` for a version that never
/// worked: whatever it did to the player's settings is undone as well. (Later,
/// they've been changed since: they stay.) Returns the version it's now.
fn go_back(place: &Place, current: &str, settings_too: bool) -> Result<String, String> {
    let (dir, point) = place.previous(current).ok_or("there's no earlier version to go back to")?;
    let back = || -> io::Result<()> {
        apply::restore(&place.root, &dir, &point, &place.trash())?;
        if settings_too {
            for file in &place.settings {
                let kept = file.file_name().map(|n| dir.join("settings").join(n)).filter(|k| k.is_file());
                if let Some(kept) = kept {
                    std::fs::copy(kept, file)?;
                }
            }
        }
        place.save(&Saved { skip: Some(current.into()), update: None, rolled_back: Some(current.into()) })
    };
    if let Err(e) = back() {
        note(&format!("going back from {current} to {} failed: {e}", point.version));
        return Err(e.to_string());
    }
    note(&format!("went back from {current} to {}", point.version));
    let _ = std::fs::remove_dir_all(dir);
    Ok(point.version)
}

/// `--update`: the newest version, without the interface.
pub fn run_update() -> Result<String, String> {
    open_log();
    let place = place().map_err(|e| format!("this copy can't update itself: {e}"))?;
    look()?;
    let release = shared().release.clone().ok_or("no release")?;
    if release.version <= release::current() {
        return Ok(format!("{VERSION} is the newest version"));
    }
    println!("updating {VERSION} to {}", release.version);
    let shown = std::cell::Cell::new(None);
    let report = |phase: Phase| {
        let line = match phase {
            Phase::Downloading { received, total } => format!("download: {}%", (received * 10).checked_div(total).unwrap_or(0) * 10),
            Phase::Working(step) => step.name().to_owned(),
            _ => return,
        };
        if shown.replace(Some(line.clone())).as_ref() != Some(&line) {
            println!("  {line}");
        }
    };
    install_into(place, VERSION, &release, &report, &AtomicBool::new(false)).map_err(|(step, reason)| format!("{}: {reason}", step.name()))?;
    Ok(format!("{} is installed (--rollback goes back to {VERSION})", release.version))
}

/// `--rollback`: the version before, without the interface.
pub fn run_rollback() -> Result<String, String> {
    open_log();
    let place = place().map_err(|e| format!("this copy can't update itself: {e}"))?;
    go_back(place, VERSION, false).map(|v| format!("{v} is back"))
}

#[cfg(test)]
mod tests;
