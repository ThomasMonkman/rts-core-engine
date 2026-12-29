//! Restarting into another version, and finding out whether it works.
//!
//! The old program stays, without a window, until the new one reaches the
//! main menu ([`hand_over`]). If the new one ends before that, the old one
//! is still there to say so and to go back: the new one's own interface
//! can't, if it doesn't start. A failure nobody watched (the computer went
//! off) is asked about at the start after ([`startup`]).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::{Notice, Place, Stage, VERSION, go_back, note, open_log, place, shared};

/// Set for a program started by [`hand_over`]: someone is watching it.
const WATCHED: &str = "RTS_UPDATE_WATCHED";

/// How long the new version has to reach the main menu: a cold first start
/// reads the game's files and may ask for the game's folder. After that it
/// is left to itself.
const PATIENCE: Duration = Duration::from_secs(180);

/// What the next program is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relaunch {
    /// An update, still to show it works.
    Updated,
    /// The version from before, which did.
    RolledBack,
}

/// What a dialog wants of the player.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wants {
    YesOrNo,
    /// Only to be read.
    Ok,
}

/// Shows the player a dialog (its title and text): true for yes.
type Ask<'a> = &'a dyn Fn(&str, &str, Wants) -> bool;

fn ask_in_a_dialog(title: &str, text: &str, wants: Wants) -> bool {
    let buttons = match wants {
        Wants::YesOrNo => rfd::MessageButtons::YesNo,
        Wants::Ok => rfd::MessageButtons::Ok,
    };
    let answer = rfd::MessageDialog::new().set_level(rfd::MessageLevel::Warning).set_title(title).set_description(text).set_buttons(buttons).show();
    answer == rfd::MessageDialogResult::Yes
}

/// The engine's log, once [`startup`] knows it.
static GAME_LOG: OnceLock<PathBuf> = OnceLock::new();

/// Starts the version now in place with this program's own arguments, and
/// watches an update until it works. The last thing this process does.
/// False if nothing could be started.
pub fn hand_over(relaunch: Relaunch) -> bool {
    let Ok(place) = place() else { return false };
    let log = GAME_LOG.get_or_init(crate::install::default_log);
    // This program still writes to it, and the next one empties it.
    let _ = std::fs::rename(log, log.with_file_name("game-before-update.log"));
    let mut child = match start(place, relaunch == Relaunch::Updated) {
        Ok(child) => child,
        Err(e) => {
            note(&format!("couldn't start the program again: {e}"));
            if relaunch == Relaunch::Updated && offer_to_go_back(place, &format!("it couldn't be started: {e}"), log, &ask_in_a_dialog) {
                return started(start(place, false));
            }
            return false;
        }
    };
    if relaunch == Relaunch::RolledBack {
        return true;
    }
    match watch(place, &mut child, PATIENCE) {
        Outcome::Works | Outcome::LeftAlone => true,
        Outcome::Failed(status) => {
            if offer_to_go_back(place, &format!("it stopped before the main menu ({status})"), log, &ask_in_a_dialog) {
                return started(start(place, false));
            }
            false
        }
    }
}

fn started(child: std::io::Result<Child>) -> bool {
    child.inspect_err(|e| note(&format!("couldn't start the program again: {e}"))).is_ok()
}

fn start(place: &Place, watched: bool) -> std::io::Result<Child> {
    let exe = place.root.join(&place.exe);
    note(&format!("starting {}", exe.display()));
    let mut command = Command::new(exe);
    command.args(std::env::args_os().skip(1)).env_remove(WATCHED);
    if watched {
        command.env(WATCHED, "1");
    }
    command.spawn()
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// It reached the main menu.
    Works,
    /// It ended by itself without a failure (the player closed it), or it's
    /// still running with nothing to say.
    LeftAlone,
    Failed(ExitStatus),
}

fn watch(place: &Place, child: &mut Child, patience: Duration) -> Outcome {
    let started = Instant::now();
    loop {
        // Asked first: it may have worked and ended since the last look.
        let ended = child.try_wait().ok().flatten();
        if place.saved().update.is_none_or(|u| u.stage == Stage::Confirmed) {
            return Outcome::Works;
        }
        match ended {
            Some(status) if status.success() => return Outcome::LeftAlone,
            Some(status) => return Outcome::Failed(status),
            None if started.elapsed() > patience => {
                note("the new version is running but hasn't reached the main menu: leaving it to it");
                return Outcome::LeftAlone;
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// The new version doesn't work: says so and goes back if the player wants
/// it. True once the old version is in place again.
fn offer_to_go_back(place: &Place, why: &str, log: &Path, ask: Ask) -> bool {
    let Some(update) = place.saved().update else { return false };
    note(&format!("{} didn't start: {why}", update.to));
    // Kept for a bug report: the next start empties the log.
    let kept = log.with_file_name(format!("game-failed-{}.log", update.to));
    let last_error = std::fs::read_to_string(log).ok().and_then(|text| {
        let _ = std::fs::write(&kept, &text);
        text.lines().rfind(|l| l.contains("ERROR")).map(str::to_owned)
    });
    if let Some(line) = &last_error {
        note(&format!("its last error: {line}"));
    }
    let text = format!(
        "RTS Core Engine {} didn't start: {why}.\n\n{}Go back to {}? Your settings from before the update come back too.\n\nThe details are in update.log and {} in\n{}",
        update.to,
        last_error.map(|l| format!("{}\n\n", l.chars().take(300).collect::<String>())).unwrap_or_default(),
        update.from,
        kept.file_name().unwrap_or_default().to_string_lossy(),
        kept.parent().unwrap_or(Path::new("")).display(),
    );
    if !ask("The update didn't work", &text, Wants::YesOrNo) {
        note("staying on it, as asked (--rollback goes back later)");
        return false;
    }
    match go_back(place, &update.to, true) {
        Ok(_) => true,
        Err(e) => {
            ask("Going back failed", &format!("{e}\n\nDownload {} again from the releases page and unpack it over this folder:\n{}", update.from, place.root.display()), Wants::Ok);
            false
        }
    }
}

/// At the start of a windowed run: finishes or undoes an update that was
/// cut short, and asks about one that never reached the main menu. `log` is
/// the engine's. Only a start into the main menu (`front_end`) counts as a
/// try: a skirmish from the command line never gets there. True: this
/// program is to end, as the version from before was started in its place.
pub fn startup(log: &Path, front_end: bool) -> bool {
    let Ok(place) = place() else { return false };
    let _ = GAME_LOG.set(log.to_path_buf());
    open_log();
    if !place.work.is_dir() {
        return false;
    }
    // Another copy is updating the folder this moment: that's no update cut
    // short, and its files aren't leftovers.
    let Ok(_lock) = place.lock() else { return false };
    let how = match front_end {
        true if std::env::var_os(WATCHED).is_some() => Start::Watched,
        true => Start::Alone,
        false => Start::NoMenu,
    };
    startup_in(place, VERSION, how, log, &ask_in_a_dialog) && started(start(place, false))
}

/// How this program was started.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Start {
    /// Into the main menu, by [`hand_over`].
    Watched,
    /// Into the main menu, by the player.
    Alone,
    /// Into something else.
    NoMenu,
}

/// [`startup`]'s decision: true once the old version is back in place.
fn startup_in(place: &Place, version: &str, how: Start, log: &Path, ask: Ask) -> bool {
    let mut saved = place.saved();
    let mut went_back = false;
    if let Some(update) = saved.update.as_mut()
        && update.stage == Stage::Installing
    {
        let dir = place.point_dir(&update.from);
        let point = super::Point::read(&dir);
        if point.as_ref().is_some_and(|p| super::apply::finished(&place.root, &place.new_version(), p)) {
            note(&format!("the update to {} was complete but for the note of it", update.to));
            update.stage = Stage::Installed;
        } else {
            // The files before anything else: this may be the last start
            // that works.
            let undone = point.map_or(Ok(()), |p| super::apply::restore(&place.root, &dir, &p, &place.trash()));
            if let Err(e) = undone {
                note(&format!("the update to {} was cut short, and undoing it failed: {e}", update.to));
                ask("An update was cut short", &format!("The update to {} was cut short, and {} couldn't be put back:\n{e}\n\nClose other programs using this folder and start again, or download {} from the releases page and unpack it over the folder.", update.to, update.from, update.from), Wants::Ok);
                return false;
            }
            note(&format!("the update to {} was cut short: {} is back", update.to, update.from));
            shared().notice = Some(Notice::Undone(update.to.clone()));
            saved.update = None;
            let _ = std::fs::remove_dir_all(dir);
        }
        let _ = place.save(&saved);
    }
    if let Some(update) = saved.update.as_mut() {
        if update.to != version {
            // Another version was unpacked over it by hand.
            saved.update = None;
            let _ = place.save(&saved);
        } else if update.stage == Stage::Installed && how != Start::NoMenu {
            update.starts += 1;
            let starts = update.starts;
            let _ = place.save(&saved);
            went_back = starts > 1 && how == Start::Alone && offer_to_go_back(place, "it didn't reach the main menu last time", log, ask);
        }
    }
    // Leftovers, which a program still running may have kept from going.
    for dir in [place.trash(), place.new_version()] {
        let _ = std::fs::remove_dir_all(dir);
    }
    went_back
}

#[cfg(test)]
mod tests {
    use super::super::apply::tests::{temp_dir, tree};
    use super::super::tests::{PROGRAM, installed, place_in};
    use super::*;
    use std::cell::RefCell;

    /// The version and stage the saved state gives.
    fn stage(place: &Place) -> Option<(String, Stage, u32)> {
        place.saved().update.map(|u| (u.to, u.stage, u.starts))
    }

    #[test]
    fn asks_after_a_start_that_never_reached_the_menu() {
        let dir = temp_dir("second_start");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        let log = place.root.join("game.log");
        std::fs::write(&log, "INFO fine\nERROR no such texture\nINFO bye\n").unwrap();
        let asked = RefCell::new(Vec::new());
        let yes = |_: &str, text: &str, _: Wants| {
            asked.borrow_mut().push(text.to_owned());
            true
        };
        // The first start after an update is nobody's business.
        assert!(!startup_in(&place, "1.1.0", Start::Alone, &log, &yes));
        assert_eq!(stage(&place), Some(("1.1.0".into(), Stage::Installed, 1)));
        assert!(asked.borrow().is_empty());
        // The second one says it didn't work.
        assert!(startup_in(&place, "1.1.0", Start::Alone, &log, &yes));
        let asked = asked.into_inner();
        assert!(asked[0].contains("Go back to 1.0.0") && asked[0].contains("no such texture"), "{asked:?}");
        assert_eq!(std::fs::read_to_string(place.root.join(PROGRAM)).unwrap(), "1.0.0");
        assert!(std::fs::read_to_string(place.root.join("game-failed-1.1.0.log")).unwrap().contains("no such texture"));
        assert_eq!(place.saved().skip.as_deref(), Some("1.1.0"), "not offered again");
    }

    /// `--session` and the like never see the main menu: nothing is wrong.
    #[test]
    fn starts_past_the_menu_dont_count() {
        let dir = temp_dir("no_menu");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        for _ in 0..3 {
            assert!(!startup_in(&place, "1.1.0", Start::NoMenu, Path::new("none"), &|_, _, _| panic!("nothing to ask")));
        }
        assert_eq!(stage(&place), Some(("1.1.0".into(), Stage::Installed, 0)));
    }

    #[test]
    fn staying_on_a_version_that_failed_keeps_it() {
        let dir = temp_dir("stay");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        let log = place.root.join("game.log");
        for _ in 0..3 {
            assert!(!startup_in(&place, "1.1.0", Start::Alone, &log, &|_, _, _| false));
        }
        assert_eq!(std::fs::read_to_string(place.root.join(PROGRAM)).unwrap(), "1.1.0");
        assert!(place.previous("1.1.0").is_some(), "it can still go back");
    }

    #[test]
    fn a_version_unpacked_by_hand_ends_the_update() {
        let dir = temp_dir("by_hand");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        for _ in 0..2 {
            assert!(!startup_in(&place, "1.2.0", Start::Alone, Path::new("none"), &|_, _, _| panic!("nothing to ask")));
        }
        assert_eq!(stage(&place), None);
        assert!(place.previous("1.2.0").is_none(), "1.0.0 isn't what 1.2.0 replaced");
    }

    #[test]
    fn an_update_cut_short_is_undone_at_the_next_start() {
        let dir = temp_dir("cut_short");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        // As if the power went after the first file: the program is still
        // the old one, a file beside it is already the new one.
        let kept = place.point_dir("1.0.0").join("files").join(PROGRAM);
        super::super::apply::move_path(&place.root.join(PROGRAM), &place.new_version().join(PROGRAM)).unwrap();
        super::super::apply::move_path(&kept, &place.root.join(PROGRAM)).unwrap();
        let mut saved = place.saved();
        saved.update.as_mut().unwrap().stage = Stage::Installing;
        place.save(&saved).unwrap();
        assert_eq!(std::fs::read_to_string(place.root.join("README.txt")).unwrap(), "1.1.0");

        assert!(!startup_in(&place, "1.0.0", Start::Alone, Path::new("none"), &|_, _, _| panic!("nothing to ask")));
        assert_eq!(stage(&place), None);
        let files = tree(&place.root);
        assert!(files.iter().filter(|(p, _)| !p.starts_with("updates/")).all(|(_, t)| t == "1.0.0"), "{files:?}");
        assert!(!place.new_version().exists() && !place.trash().exists());
        assert_eq!(shared().notice.take(), Some(Notice::Undone("1.1.0".into())));
    }

    /// Cut short after the last file, only the note is missing: it's kept.
    #[test]
    fn a_complete_update_is_finished_at_the_next_start() {
        let dir = temp_dir("complete");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        let mut saved = place.saved();
        saved.update.as_mut().unwrap().stage = Stage::Installing;
        place.save(&saved).unwrap();
        assert!(!startup_in(&place, "1.1.0", Start::Watched, Path::new("none"), &|_, _, _| panic!("nothing to ask")));
        assert_eq!(stage(&place), Some(("1.1.0".into(), Stage::Installed, 1)));
        assert_eq!(std::fs::read_to_string(place.root.join(PROGRAM)).unwrap(), "1.1.0");
    }

    /// The new program as a shell script: how it ends decides.
    #[cfg(unix)]
    #[test]
    fn watches_the_new_version() {
        let dir = temp_dir("watch");
        let place = place_in(&dir);
        installed(&place, "1.0.0", "1.1.0");
        let run = |script: &str| Command::new("sh").arg("-c").arg(script).spawn().unwrap();
        let soon = Duration::from_millis(300);
        assert_eq!(watch(&place, &mut run("exit 0"), soon), Outcome::LeftAlone);
        assert!(matches!(watch(&place, &mut run("exit 101"), soon), Outcome::Failed(s) if s.code() == Some(101)));
        assert!(matches!(watch(&place, &mut run("kill -SEGV $$"), soon), Outcome::Failed(_)));
        let mut slow = run("sleep 5");
        assert_eq!(watch(&place, &mut slow, soon), Outcome::LeftAlone);
        let _ = slow.kill();
        // It reached the menu, and crashed later: that's not the update's.
        assert_eq!(super::super::confirm_in(&place, "1.1.0"), Some(Notice::Updated("1.0.0".into())));
        assert_eq!(watch(&place, &mut run("exit 101"), soon), Outcome::Works);
    }
}
