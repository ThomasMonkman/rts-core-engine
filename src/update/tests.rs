use super::apply::tests::{tar_gz, temp_dir, tree, write};
use super::*;
use std::cell::RefCell;

/// The program's name in these tests.
pub const PROGRAM: &str = "rts-core-engine";

pub fn place_in(dir: &Path) -> Place {
    let root = dir.join("game");
    std::fs::create_dir_all(&root).unwrap();
    Place { exe: PROGRAM.into(), work: root.join("updates"), root, settings: vec![dir.join("settings/Game.prefs"), dir.join("settings/settings.ini")] }
}

/// `place` as an update from `from` to `to` leaves it (every file's text is
/// its version).
pub fn installed(place: &Place, from: &str, to: &str) {
    if !place.root.join(PROGRAM).exists() {
        write(&place.root, &[(PROGRAM, from), ("README.txt", from)]);
    }
    let new = place.new_version();
    write(&new, &[(PROGRAM, to), ("README.txt", to)]);
    let mut point = back_up(place, from, to, &new).unwrap();
    // Several in a second, in these tests.
    static NTH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    point.made += NTH.fetch_add(1, Ordering::SeqCst);
    put_in_place(place, &new, &point).unwrap();
}

fn text(place: &Place, file: &str) -> String {
    std::fs::read_to_string(place.root.join(file)).unwrap()
}

#[test]
fn goes_back_one_version_at_a_time() {
    let place = place_in(&temp_dir("chain"));
    installed(&place, "1.0.0", "1.1.0");
    assert_eq!(confirm_in(&place, "1.1.0"), Some(Notice::Updated("1.0.0".into())));
    assert_eq!(confirm_in(&place, "1.1.0"), None, "said once");
    installed(&place, "1.1.0", "1.2.0");
    assert_eq!(text(&place, PROGRAM), "1.2.0");
    assert_eq!(go_back(&place, "1.2.0", false).unwrap(), "1.1.0");
    assert_eq!((text(&place, PROGRAM), text(&place, "README.txt")), ("1.1.0".into(), "1.1.0".into()));
    assert_eq!(confirm_in(&place, "1.1.0"), Some(Notice::RolledBack("1.2.0".into())));
    assert_eq!(confirm_in(&place, "1.1.0"), None, "said once");
    assert_eq!(place.saved().skip.as_deref(), Some("1.2.0"));
    assert_eq!(go_back(&place, "1.1.0", false).unwrap(), "1.0.0");
    assert!(go_back(&place, "1.0.0", false).unwrap_err().contains("no earlier version"));
}

/// The settings come back with a version that never worked, and stay as the
/// player has them since when going back later.
#[test]
fn settings_come_back_with_a_failed_update_only() {
    for (failed, want) in [(true, "before"), (false, "since")] {
        let dir = temp_dir(&format!("settings_{failed}"));
        let place = place_in(&dir);
        write(&dir, &[("settings/Game.prefs", "before")]);
        installed(&place, "1.0.0", "1.1.0");
        write(&dir, &[("settings/Game.prefs", "since")]);
        go_back(&place, "1.1.0", failed).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("settings/Game.prefs")).unwrap(), want);
        assert!(!dir.join("settings/settings.ini").exists(), "there was none");
    }
}

#[test]
fn keeps_two_earlier_versions() {
    let place = place_in(&temp_dir("prune"));
    for n in 0..4 {
        installed(&place, &format!("1.{n}.0"), &format!("1.{}.0", n + 1));
        confirm_in(&place, &format!("1.{}.0", n + 1));
    }
    let kept: Vec<String> = place.points().into_iter().map(|(_, p)| p.version).collect();
    assert_eq!(kept, ["1.3.0", "1.2.0"]);
}

/// A state file from a later version, with more in it, is still read.
#[test]
fn reads_a_later_versions_state() {
    let place = place_in(&temp_dir("later_state"));
    write(&place.work, &[("state.json", r#"{"skip":"2.0.0","channel":"beta","update":{"from":"1.0.0","to":"2.0.0","stage":"confirmed","size":5}}"#)]);
    assert_eq!(place.saved().skip.as_deref(), Some("2.0.0"));
    assert_eq!(place.saved().update.unwrap().stage, Stage::Confirmed);
    write(&place.work, &[("state.json", "not json")]);
    assert_eq!(place.saved(), Saved::default());
}

/// A release whose program is a shell script saying `says`.
fn release_of(says: &str, serve_as: impl Fn(Vec<u8>) -> Vec<u8>) -> Release {
    let script = format!("#!/bin/sh\necho \"rts-core-engine {says}\"\n");
    let archive = tar_gz(&[("rts-1.1.0/rts-core-engine", &script, 0o755), ("rts-1.1.0/README.txt", "1.1.0", 0o644)]);
    let sha256 = Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
    let (name, size) = ("rts-core-engine-1.1.0-linux-x64.tar.gz".to_owned(), archive.len() as u64);
    let url = crate::net::vault::tests::serve(vec![(format!("/{name}"), serve_as(archive))], 4);
    Release { version: semver::Version::new(1, 1, 0), page: String::new(), notes: vec![], download: Some(Download { url: format!("{url}/{name}"), name, size, sha256 }), policy_url: None }
}

fn update(place: &Place, release: &Release) -> (Result<(), Failure>, Vec<Phase>) {
    let phases = RefCell::new(Vec::new());
    let done = install_into(place, "1.0.0", release, &|p| phases.borrow_mut().push(p), &AtomicBool::new(false));
    (done, phases.into_inner())
}

/// The whole way from a server to the new version in place.
#[cfg(unix)]
#[test]
fn updates_from_a_server() {
    let place = place_in(&temp_dir("whole"));
    write(&place.root, &[(PROGRAM, "1.0.0"), ("README.txt", "1.0.0"), ("game.log", "mine")]);
    let release = release_of("1.1.0+0a05b33f", |a| a);
    let (done, phases) = update(&place, &release);
    done.unwrap();
    let steps: Vec<Step> = phases.iter().filter_map(|p| if let Phase::Working(s) = p { Some(*s) } else { None }).collect();
    assert_eq!(steps, [Step::Verify, Step::Unpack, Step::Test, Step::BackUp, Step::Install]);
    let size = release.download.unwrap().size;
    assert!(phases.contains(&Phase::Downloading { received: size, total: size }));
    assert_eq!((text(&place, "README.txt"), text(&place, "game.log")), ("1.1.0".into(), "mine".into()));
    test_run(&place.root.join(PROGRAM), "1.1.0").unwrap();
    assert_eq!(place.previous("1.1.0").unwrap().1.version, "1.0.0");
}

/// Whatever is wrong with a download, the installed version stays as it is.
#[cfg(unix)]
#[test]
fn a_bad_download_changes_nothing() {
    let damaged = |mut a: Vec<u8>| {
        let middle = a.len() / 2;
        a[middle] ^= 1;
        a
    };
    let gone = |mut r: Release| {
        r.download.as_mut().unwrap().url.push('x');
        r
    };
    let cases = [
        ("damaged", release_of("1.1.0", damaged), Step::Verify, "SHA-256"),
        ("short", release_of("1.1.0", |a| a[..a.len() - 9].to_vec()), Step::Verify, "damaged"),
        ("gone", gone(release_of("1.1.0", |a| a)), Step::Download, "isn't there"),
        ("other_version", release_of("1.0.9", |a| a), Step::Test, "not 1.1.0"),
        ("crashes", release_of("\"; exit 3; echo \"", |a| a), Step::Test, "doesn't run on this computer"),
        ("none", Release { download: None, ..release_of("1.1.0", |a| a) }, Step::Download, "no download for this system"),
    ];
    for (name, release, step, says) in cases {
        let place = place_in(&temp_dir(&format!("bad_{name}")));
        write(&place.root, &[(PROGRAM, "1.0.0"), ("README.txt", "1.0.0")]);
        let (failed, reason) = update(&place, &release).0.unwrap_err();
        assert_eq!(failed, step, "{name}: {reason}");
        assert!(reason.contains(says), "{name}: {reason}");
        assert_eq!((text(&place, PROGRAM), text(&place, "README.txt")), ("1.0.0".into(), "1.0.0".into()), "{name}");
        assert_eq!(place.saved(), Saved::default(), "{name}");
        assert!(place.points().is_empty() && !place.new_version().exists(), "{name}");
    }
}

#[test]
fn a_cancelled_download_changes_nothing() {
    let place = place_in(&temp_dir("cancelled"));
    write(&place.root, &[(PROGRAM, "1.0.0")]);
    let (step, reason) = install_into(&place, "1.0.0", &release_of("1.1.0", |a| a), &|_| {}, &AtomicBool::new(true)).unwrap_err();
    assert_eq!((step, reason.as_str()), (Step::Download, "the download was cancelled"));
    assert_eq!(text(&place, PROGRAM), "1.0.0");
}

/// Two copies of the program: the second one leaves the folder alone.
#[test]
fn one_update_at_a_time() {
    let place = place_in(&temp_dir("lock"));
    write(&place.root, &[(PROGRAM, "1.0.0")]);
    std::fs::create_dir_all(&place.work).unwrap();
    let lock = place.lock().unwrap();
    let (_, reason) = update(&place, &release_of("1.1.0", |a| a)).0.unwrap_err();
    assert!(reason.contains("another copy"), "{reason}");
    assert_eq!(tree(&place.root).len(), 2);
    drop(lock);
    assert!(place.lock().is_ok());
}

/// Tests run as a program with another name, from a source checkout.
#[test]
fn a_build_from_source_leaves_itself_alone() {
    assert!(place().is_err());
    assert_eq!(previous(), None);
}
