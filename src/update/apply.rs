//! Putting a downloaded version in place, and taking it out again.
//!
//! The program's folder is never half one version and half another for
//! longer than a crash: every file the new version replaces is *moved* into
//! a restore point first, and what was planned is written down
//! ([`Point`]) before anything moves, so an update cut short (a crash, the
//! power) is undone at the next start ([`restore`] works from any state).
//!
//! Moving rather than copying is also what makes it possible while the
//! program runs: Windows refuses to overwrite or delete a running program,
//! but lets it be renamed.

use std::io::{self, Cursor, Read};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The most a download may unpack to.
const MAX_UNPACKED: u64 = 4 << 30;

/// What an update replaces and what it needs to be undone: `point.json` in
/// the restore point's folder, beside `files/` (what was replaced) and
/// `settings/` (copies of the player's settings).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// The version kept here.
    pub version: String,
    /// The version that replaced it.
    pub replaced_by: String,
    /// When it was made (seconds since 1970), to tell the newest.
    pub made: u64,
    /// In the order they are replaced: the program itself last.
    pub units: Vec<Unit>,
}

/// One thing that is replaced whole: a file, or a macOS `.app` (a stray
/// file in one breaks its signature).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    /// From the program's folder, with `/`.
    pub path: String,
    /// Whether the old version had it: if not, undoing takes it away.
    pub existed: bool,
}

const POINT_FILE: &str = "point.json";

impl Point {
    pub fn read(dir: &Path) -> Option<Point> {
        serde_json::from_slice(&std::fs::read(dir.join(POINT_FILE)).ok()?).ok()
    }

    fn write(&self, dir: &Path) -> io::Result<()> {
        write_whole(&dir.join(POINT_FILE), &serde_json::to_vec_pretty(self).map_err(io::Error::other)?)
    }
}

/// Writes a file so that it is either the old one or the new one, never
/// part of it.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = path.with_extension("part");
    let mut file = std::fs::File::create(&part)?;
    io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    rename(&part, path)
}

/// Unpacks a download (`.zip` or `.tar.gz` by `name`) into `dest`, made
/// afresh, without the one folder the package scripts put everything in.
pub fn unpack(bytes: &[u8], name: &str, dest: &Path) -> io::Result<()> {
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    std::fs::create_dir_all(dest)?;
    let mut left = MAX_UNPACKED;
    if name.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(io::Error::other)?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(io::Error::other)?;
            let path = entry.enclosed_name().ok_or_else(|| unsafe_path(&String::from_utf8_lossy(entry.name_raw())))?;
            let (is_dir, mode) = (entry.is_dir(), entry.unix_mode());
            write_entry(&mut entry, &path, is_dir, mode, dest, &mut left)?;
        }
    } else if name.ends_with(".tar.gz") {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        for entry in archive.entries()? {
            let mut entry = entry?;
            let kind = entry.header().entry_type();
            // Notes about the next entry, not files.
            if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
                continue;
            }
            let path = entry.path()?.into_owned();
            if !(kind.is_file() || kind.is_dir()) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("the download holds a link or a device: {}", path.display())));
            }
            let mode = entry.header().mode().ok();
            write_entry(&mut entry, &path, kind.is_dir(), mode, dest, &mut left)?;
        }
    } else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{name} is neither a .zip nor a .tar.gz")));
    }
    Ok(())
}

fn unsafe_path(path: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("unsafe path in the download: {path}"))
}

fn write_entry(from: &mut impl Read, path: &Path, is_dir: bool, mode: Option<u32>, dest: &Path, left: &mut u64) -> io::Result<()> {
    // `./` at the front is only how some archivers write it.
    let parts: Vec<Component> = path.components().filter(|c| *c != Component::CurDir).collect();
    if parts.iter().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(unsafe_path(&path.display().to_string()));
    }
    let inside: PathBuf = parts.iter().skip(1).collect();
    if inside.as_os_str().is_empty() {
        // The top folder itself is `dest`; a file beside it isn't ours.
        return if is_dir || parts.is_empty() { Ok(()) } else { Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} isn't in the download's folder", path.display()))) };
    }
    let out = dest.join(inside);
    if is_dir {
        return std::fs::create_dir_all(out);
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::File::create(&out)?;
    let copied = io::copy(&mut from.by_ref().take(*left + 1), &mut file)?;
    *left = left.checked_sub(copied).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "it unpacks to more than 4 GB"))?;
    // The program has to stay runnable.
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777 | 0o600))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

/// What an unpacked version replaces in `root`, the program `exe` (from
/// `root`) last. On a Mac, where the app is often dragged to Applications
/// on its own, only what is there already (`only_present`).
pub fn units(new: &Path, root: &Path, exe: &Path, only_present: bool) -> io::Result<Vec<Unit>> {
    let mut found = Vec::new();
    list(new, new, &mut found)?;
    found.sort();
    let last = found.iter().position(|p| exe.starts_with(p)).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("the download has no {}", exe.display())))?;
    let program = found.remove(last);
    if only_present {
        found.retain(|p| root.join(p).exists());
    }
    found.push(program);
    Ok(found.into_iter().map(|p| Unit { existed: root.join(&p).exists(), path: slashed(&p) }).collect())
}

fn list(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() && path.extension().is_none_or(|e| e != "app") {
            list(&path, base, out)?;
        } else {
            out.push(path.strip_prefix(base).expect("under base").to_path_buf());
        }
    }
    Ok(())
}

fn slashed(path: &Path) -> String {
    path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// Replaces `point.units` in `root` with those in `new`, keeping the old
/// ones in `dir` (the restore point). A failure on the way undoes what was
/// done: after [`NotInstalled::AsBefore`] nothing has changed.
pub fn install(new: &Path, root: &Path, dir: &Path, point: &Point, trash: &Path) -> Result<(), NotInstalled> {
    let files = dir.join("files");
    std::fs::create_dir_all(&files).and_then(|()| point.write(dir)).map_err(|e| NotInstalled::AsBefore(e.to_string()))?;
    let swap = || -> io::Result<()> {
        for unit in &point.units {
            let place = root.join(&unit.path);
            let named = |e: io::Error, what: &str| io::Error::new(e.kind(), format!("couldn't {what} {}: {e}", place.display()));
            if unit.existed {
                move_path(&place, &files.join(&unit.path)).map_err(|e| named(e, "set aside"))?;
            }
            move_path(&new.join(&unit.path), &place).map_err(|e| named(e, "write"))?;
        }
        Ok(())
    };
    swap().map_err(|e| match restore(root, dir, point, trash) {
        Ok(()) => NotInstalled::AsBefore(e.to_string()),
        Err(undo) => NotInstalled::Halfway(format!("{e}; then {undo}")),
    })
}

/// Why [`install`] didn't, and what it left.
#[derive(Debug)]
pub enum NotInstalled {
    AsBefore(String),
    /// Putting the old files back failed too: the restore point still has
    /// them, for the next start to try again.
    Halfway(String),
}

/// Puts the version kept in `dir` back in `root`, from whatever state an
/// update left it in: a file that was never set aside stays. What it takes
/// out goes to `trash` (a running program can't be deleted on Windows).
pub fn restore(root: &Path, dir: &Path, point: &Point, trash: &Path) -> io::Result<()> {
    let files = dir.join("files");
    let mut failed = None;
    for unit in point.units.iter().rev() {
        let (place, kept) = (root.join(&unit.path), files.join(&unit.path));
        // Not reached before the update was cut short: still the old one.
        if unit.existed && !kept.exists() {
            continue;
        }
        let back = || -> io::Result<()> {
            if place.exists() {
                move_path(&place, &unused(trash, &unit.path))?;
            }
            if unit.existed { move_path(&kept, &place) } else { Ok(()) }
        };
        // Carry on past one that fails: the more is back, the better.
        if let Err(e) = back() {
            failed.get_or_insert(io::Error::new(e.kind(), format!("couldn't put back {}: {e}", place.display())));
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Whether every file of the update got into place: only the note that it
/// did is missing.
pub fn finished(root: &Path, new: &Path, point: &Point) -> bool {
    point.units.iter().all(|u| root.join(&u.path).exists() && !new.join(&u.path).exists())
}

/// A path under `trash` for `path` that nothing has yet.
fn unused(trash: &Path, path: &str) -> PathBuf {
    (0..).map(|n: u32| trash.join(n.to_string()).join(path)).find(|p| !p.exists()).expect("a free name")
}

/// Moves a file or folder, making the folder it goes in. Between disks (the
/// Mac's restore points are in the settings folder) it copies, then removes.
pub fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_path(from, to)?;
            if from.is_dir() { std::fs::remove_dir_all(from) } else { std::fs::remove_file(from) }
        }
        done => done,
    }
}

fn copy_path(from: &Path, to: &Path) -> io::Result<()> {
    if !from.is_dir() {
        return std::fs::copy(from, to).map(drop);
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_path(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Renames; on Windows, where a virus scanner holds a file it has just seen
/// for a moment, tries for two seconds.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = if cfg!(windows) { 20 } else { 0 };
    loop {
        match std::fs::rename(from, to) {
            Err(e) if tries > 0 && e.kind() == io::ErrorKind::PermissionDenied => {
                tries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rts_update_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn write(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    /// Every file under `root` with its text, sorted.
    pub fn tree(root: &Path) -> Vec<(String, String)> {
        let mut files = Vec::new();
        fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { walk(&path, root, out) } else { out.push((slashed(path.strip_prefix(root).unwrap()), std::fs::read_to_string(&path).unwrap())) }
            }
        }
        walk(root, root, &mut files);
        files.sort();
        files
    }

    fn owned(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    const OLD: &[(&str, &str)] = &[("README.txt", "old"), ("game.exe", "old"), ("mine.txt", "the player's"), ("tests/a.lua", "old")];
    const NEW: &[(&str, &str)] = &[("Play LOUD.bat", "new"), ("README.txt", "new"), ("game.exe", "new"), ("tests/a.lua", "new"), ("tests/b.lua", "new")];
    const UPDATED: &[(&str, &str)] = &[("Play LOUD.bat", "new"), ("README.txt", "new"), ("game.exe", "new"), ("mine.txt", "the player's"), ("tests/a.lua", "new"), ("tests/b.lua", "new")];

    /// An install, an unpacked update, and the point an update would make.
    fn set_up(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, Point) {
        let dir = temp_dir(name);
        let (root, new, keep, trash) = (dir.join("root"), dir.join("new"), dir.join("keep"), dir.join("trash"));
        write(&root, OLD);
        write(&new, NEW);
        let units = units(&new, &root, Path::new("game.exe"), false).unwrap();
        (root, new, keep, trash, Point { version: "1.0.0".into(), replaced_by: "1.1.0".into(), made: 1, units })
    }

    #[test]
    fn installs_and_goes_back() {
        let (root, new, keep, trash, point) = set_up("roundtrip");
        assert_eq!(point.units.last().unwrap().path, "game.exe", "the program goes last");
        assert!(!finished(&root, &new, &point));
        install(&new, &root, &keep, &point, &trash).unwrap();
        assert_eq!(tree(&root), owned(UPDATED));
        assert!(finished(&root, &new, &point));
        assert_eq!(Point::read(&keep).unwrap(), point);
        restore(&root, &keep, &point, &trash).unwrap();
        assert_eq!(tree(&root), owned(OLD));
        // Again changes nothing.
        restore(&root, &keep, &point, &trash).unwrap();
        assert_eq!(tree(&root), owned(OLD));
    }

    /// Cut short after any number of moves, the old version comes back whole.
    #[test]
    fn undoes_an_update_cut_short_anywhere() {
        let moves = 2 * NEW.len();
        for stop in 0..=moves {
            let (root, new, keep, trash, point) = set_up(&format!("cut_{stop}"));
            std::fs::create_dir_all(&keep).unwrap();
            point.write(&keep).unwrap();
            let steps = point.units.iter().flat_map(|u| {
                let aside = u.existed.then(|| (root.join(&u.path), keep.join("files").join(&u.path)));
                [aside, Some((new.join(&u.path), root.join(&u.path)))]
            });
            for (from, to) in steps.take(stop).flatten() {
                move_path(&from, &to).unwrap();
            }
            assert_eq!(finished(&root, &new, &point), stop == moves, "after {stop} moves");
            restore(&root, &keep, &Point::read(&keep).unwrap(), &trash).unwrap();
            assert_eq!(tree(&root), owned(OLD), "after {stop} moves");
        }
    }

    /// A file of the new version that can't be put in place: nothing changes.
    #[test]
    fn a_failed_install_changes_nothing() {
        let (root, new, keep, trash, point) = set_up("failed");
        std::fs::remove_file(new.join("game.exe")).unwrap();
        let Err(NotInstalled::AsBefore(e)) = install(&new, &root, &keep, &point, &trash) else { panic!("it can't be installed") };
        assert!(e.contains("couldn't write") && e.contains("game.exe"), "{e}");
        assert_eq!(tree(&root), owned(OLD));
    }

    /// The old file can't be put back either (something took its place):
    /// said, and it's still in the restore point for another try.
    #[test]
    fn a_failed_undo_is_said_and_can_be_tried_again() {
        let (root, new, keep, trash, point) = set_up("halfway");
        std::fs::remove_file(new.join("game.exe")).unwrap();
        // Where what is taken out would go: a file, so nothing can.
        std::fs::write(&trash, "in the way").unwrap();
        assert!(matches!(install(&new, &root, &keep, &point, &trash), Err(NotInstalled::Halfway(_))));
        assert_ne!(tree(&root), owned(OLD));
        std::fs::remove_file(&trash).unwrap();
        restore(&root, &keep, &Point::read(&keep).unwrap(), &trash).unwrap();
        assert_eq!(tree(&root), owned(OLD));
    }

    /// Replaced and put back while it runs, as an update from the main menu
    /// is: Windows allows that only by renaming.
    #[test]
    fn replaces_a_running_program() {
        let dir = temp_dir("running");
        let (root, new, keep, trash) = (dir.join("root"), dir.join("new"), dir.join("keep"), dir.join("trash"));
        let name = format!("program{}", std::env::consts::EXE_SUFFIX);
        write(&new, &[(&name, "new")]);
        std::fs::create_dir_all(&root).unwrap();
        // This test program itself, told to do nothing for a while.
        std::fs::copy(std::env::current_exe().unwrap(), root.join(&name)).unwrap();
        let size = std::fs::metadata(root.join(&name)).unwrap().len();
        let mut running = std::process::Command::new(root.join(&name)).args(["--ignored", "--exact", "update::apply::tests::does_nothing_for_a_while"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let units = units(&new, &root, Path::new(&name), false).unwrap();
        let point = Point { version: "1.0.0".into(), replaced_by: "1.1.0".into(), made: 1, units };
        install(&new, &root, &keep, &point, &trash).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(&name)).unwrap(), "new");
        restore(&root, &keep, &point, &trash).unwrap();
        assert_eq!(std::fs::metadata(root.join(&name)).unwrap().len(), size);
        assert!(running.try_wait().unwrap().is_none(), "it ran all along");
        running.kill().unwrap();
        running.wait().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "the program replaces_a_running_program runs"]
    fn does_nothing_for_a_while() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[test]
    fn a_mac_app_is_one_unit_and_extras_stay_out_of_applications() {
        let dir = temp_dir("mac");
        let (root, new) = (dir.join("Applications"), dir.join("new"));
        write(&root, &[("RTS Core Engine.app/Contents/MacOS/rts-core-engine", "old"), ("RTS Core Engine.app/Contents/old", "old")]);
        write(&new, &[("RTS Core Engine.app/Contents/MacOS/rts-core-engine", "new"), ("README.txt", "new")]);
        let exe = Path::new("RTS Core Engine.app/Contents/MacOS/rts-core-engine");
        let units = units(&new, &root, exe, true).unwrap();
        assert_eq!(units, [Unit { path: "RTS Core Engine.app".into(), existed: true }]);
        let point = Point { version: "1.0.0".into(), replaced_by: "1.1.0".into(), made: 1, units };
        install(&new, &root, &dir.join("keep"), &point, &dir.join("trash")).unwrap();
        assert_eq!(tree(&root), owned(&[("RTS Core Engine.app/Contents/MacOS/rts-core-engine", "new")]));
    }

    #[test]
    fn a_download_without_the_program_is_refused() {
        let dir = temp_dir("no_program");
        write(&dir.join("new"), &[("README.txt", "new")]);
        assert!(units(&dir.join("new"), &dir, Path::new("game.exe"), false).unwrap_err().to_string().contains("no game.exe"));
    }

    pub fn tar_gz(files: &[(&str, &str, u32)]) -> Vec<u8> {
        let mut out = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (name, text, mode) in files {
            let mut head = tar::Header::new_gnu();
            // By hand: the builder refuses the unsafe names a test wants.
            head.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
            head.set_size(text.len() as u64);
            head.set_mode(*mode);
            head.set_cksum();
            out.append(&head, text.as_bytes()).unwrap();
        }
        out.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn unpacks_both_kinds_without_their_top_folder() {
        let dir = temp_dir("unpack");
        let zip = crate::net::vault::tests::zip_of(&[("rts-1/a.txt", b"a"), ("rts-1/sub/b.txt", b"b")]);
        let tar = tar_gz(&[("rts-1/a.txt", "a", 0o644), ("./rts-1/sub/b.txt", "b", 0o755)]);
        for (name, bytes) in [("x.zip", &zip), ("x.tar.gz", &tar)] {
            // Over the leftovers of an earlier try.
            write(&dir.join("out"), &[("stale", "x")]);
            unpack(bytes, name, &dir.join("out")).unwrap();
            assert_eq!(tree(&dir.join("out")), owned(&[("a.txt", "a"), ("sub/b.txt", "b")]), "{name}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |f: &str| std::fs::metadata(dir.join("out").join(f)).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode("a.txt"), mode("sub/b.txt")), (0o644, 0o755));
        }
        assert!(unpack(b"x", "x.rar", &dir.join("out")).is_err());
        assert!(unpack(&zip[..zip.len() / 2], "x.zip", &dir.join("out")).is_err());
        assert!(unpack(&tar[..tar.len() / 2], "x.tar.gz", &dir.join("out")).is_err());
    }

    #[test]
    fn refuses_paths_out_of_the_folder() {
        let dir = temp_dir("unsafe");
        for name in ["rts-1/../../evil.txt", "/evil.txt", "evil.txt"] {
            assert!(unpack(&tar_gz(&[(name, "x", 0o644)]), "x.tar.gz", &dir.join("out")).is_err(), "{name}");
            assert!(unpack(&crate::net::vault::tests::zip_of(&[(name, b"x")]), "x.zip", &dir.join("out")).is_err(), "{name}");
        }
        assert!(!dir.join("evil.txt").exists());
    }
}
