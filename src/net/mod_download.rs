//! Sim mods a joining player doesn't have, fetched from FAF's mod vault.
//! The FAF client downloads the game's mods before joining; without it, the
//! lobby (`ui/lobby.lua`) holds a host message naming a game mod the player
//! lacks, [`start`]s its download, and passes the message on once the mod
//! is mounted, so FAF's lobby finds it as if it had always been there.
//!
//! The vault's mods are at `content.faforever.com/mods/<name>.vNNNN.zip`
//! (no login), named after `mod_info.lua`'s `name` and `version`
//! ([`vault_name`]), which every peer sends with its mods
//! ([`ModEntry`]); the host's are the ones fetched. The zip holds the mod's
//! folder (`InstantAssist/...`), which is unpacked into the vault's `mods`
//! folder (where FAF's init file mounts mods from next time) and mounted at
//! `/mods/<folder>` in the running VFS: mods import their own files by that
//! path, so it is never renamed. Then the mod is hashed from its files and
//! our mod list goes to every member again
//! ([`NetCore::mods_changed`](super::core::NetCore::mods_changed)), and the
//! host's launch check compares the new copy with its own.
//!
//! An older copy in the way is replaced as the FAF client replaces it (it
//! deletes the folder of the zip's name), except that it is kept: the
//! folder of that name in the vault's `mods` folder (often an older
//! version: FAF mods take a new uid per version but keep their folder), and
//! our own copy of the same uid with other files (edited: lockstep needs the
//! host's), are moved to `mods/.replaced/<folder>.<uid>` ([`REPLACED_DIR`],
//! which nothing loads as a mod), and the chat says so. The zip is unpacked
//! into a hidden folder first, then the old copies are moved out, then the
//! new one in; a move that fails (a file open, on Windows) puts everything
//! back and fails the download with the reason. The VFS drops the old
//! files and their translated and compiled scripts before mounting the new
//! ones. A copy from anywhere else (another mount, an archive) isn't
//! touched: the download fails, and the player sorts it out. The folder is
//! never renamed: mods import their own files by `/mods/<folder>`.
//!
//! Nothing here reaches the sim: the download is before the launch, and
//! the session's `ModsHash` is hashed from the files as for any mod.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use super::vault::{self, Downloads, FetchError};
pub use super::vault::Status;
use super::wire::ModEntry;
use crate::engine::mods::{self, Installed};
use crate::engine::vfs::{MountPoint, Vfs, normalise};

/// Where FAF's vault serves mods.
pub const CONTENT_URL: &str = "https://content.faforever.com/mods/";

/// Where mods are downloaded from: [`CONTENT_URL`], or `RTS_MOD_VAULT_URL`
/// (a mirror, or a local server in tests).
fn vault_url() -> String {
    vault::base_url(CONTENT_URL, "RTS_MOD_VAULT_URL")
}

/// Every mod download this run, by uid, and the vault's `mods` folder they
/// go in.
static DOWNLOADS: Downloads = Downloads::new();

/// Sets the folder downloaded mods go in: the vault's `mods` folder.
pub fn set_mods_dir(dir: PathBuf) {
    DOWNLOADS.set_dir(dir);
}

/// The vault's name for a mod's zip (without `.zip`): its `name`
/// lowercased with spaces as `_`, then `.v` and its integer `version` in
/// four digits ("Instant Assist", 3: `instant_assist.v0003`). `None` when
/// the version isn't an integer or the name has characters the vault's
/// names don't (they would 404 anyway).
pub fn vault_name(name: &str, version: &str) -> Option<String> {
    let version: u32 = version.trim().parse().ok()?;
    let name = name.trim().to_lowercase().replace(' ', "_");
    let valid = !name.is_empty() && !name.contains("..") && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    valid.then(|| format!("{name}.v{version:04}"))
}

/// The zips to try for `entry`, in order: [`vault_name`] of its name, then
/// of its folder, then the folder itself.
pub fn vault_names(entry: &ModEntry) -> Vec<String> {
    let folder_ok = !entry.folder.is_empty() && vault_name(&entry.folder, "0").is_some();
    let mut names: Vec<String> = [vault_name(&entry.name, &entry.version), vault_name(&entry.folder, &entry.version), folder_ok.then(|| entry.folder.clone())].into_iter().flatten().collect();
    let mut seen = std::collections::BTreeSet::new();
    names.retain(|n| seen.insert(n.clone()));
    names
}

/// Older copies each download moved aside, by uid (`mods/.replaced/...`),
/// for the lobby's chat.
static REPLACED: Mutex<BTreeMap<String, Vec<String>>> = Mutex::new(BTreeMap::new());

/// The folder older copies are moved to, inside the vault's `mods` folder.
/// Hidden, so neither FAF's init file (no `mod_info.lua` directly in it) nor
/// the engine ([`mods::discover`], `--vault`) takes it for a mod.
pub const REPLACED_DIR: &str = ".replaced";

/// Starts downloading the host's mod `entry` (a no-op if it already has
/// been, this run) and returns how it is going; `None` without a vault
/// folder. `ours` is the folder of our own copy of the same uid, if we have
/// one with other files: it is moved aside too.
pub fn start(entry: &ModEntry, ours: Option<String>, vfs: Arc<RwLock<Vfs>>) -> Option<Status> {
    let mods_dir = DOWNLOADS.dir()?;
    let job_entry = entry.clone();
    Some(DOWNLOADS.start(&entry.uid, "mod-download", move || {
        let entry = job_entry;
        let result = download(&entry, ours.as_deref(), &mods_dir, &vfs).map(|done| {
            let removed: Vec<String> = done.replaced.iter().filter_map(|r| r.uid.clone()).filter(|u| *u != done.uid).collect();
            mods::add_installed(&done.uid, done.installed, &removed);
            REPLACED.lock().unwrap().insert(done.uid.clone(), done.replaced.iter().map(|r| r.path.clone()).collect());
            // Our mod list to everyone again, for the host's check.
            if let Some(net) = super::core::current() {
                net.mods_changed();
            }
        });
        match &result {
            Ok(()) => tracing::info!(name = %entry.name, uid = %entry.uid, "mod download: mounted"),
            Err(reason) => tracing::warn!(name = %entry.name, uid = %entry.uid, "mod download failed: {reason}"),
        }
        result
    }))
}

/// How the download of the mod `uid` is going; `None` if it hasn't started.
pub fn status(uid: &str) -> Option<Status> {
    DOWNLOADS.status(uid)
}

/// Where the download of `uid` moved older copies (`mods/.replaced/<name>`).
pub fn replaced(uid: &str) -> Vec<String> {
    REPLACED.lock().unwrap().get(uid).cloned().unwrap_or_default()
}

/// An installed download.
#[derive(Debug)]
pub struct Done {
    pub uid: String,
    pub installed: Installed,
    /// The older copies moved aside.
    pub replaced: Vec<Replaced>,
}

/// An older copy moved to [`REPLACED_DIR`].
#[derive(Debug, PartialEq)]
pub struct Replaced {
    /// Its uid, when its `mod_info.lua` loaded.
    pub uid: Option<String>,
    /// Where it went, from the vault (`mods/.replaced/<folder>.<uid>`).
    pub path: String,
}

/// Fetches `entry` from the vault, trying each of [`vault_names`] while the
/// vault has none, and [`install`]s it.
pub fn download(entry: &ModEntry, ours: Option<&str>, mods_dir: &Path, vfs: &RwLock<Vfs>) -> Result<Done, String> {
    download_from(&vault_url(), entry, ours, mods_dir, vfs)
}

/// [`download`] from the vault at `base` (ending in `/`).
fn download_from(base: &str, entry: &ModEntry, ours: Option<&str>, mods_dir: &Path, vfs: &RwLock<Vfs>) -> Result<Done, String> {
    // A folder of the host's name that isn't the vault's can't be replaced:
    // no need to download.
    for folder in [Some(entry.folder.as_str()), ours].into_iter().flatten().filter(|f| !f.is_empty()) {
        backing(vfs, mods_dir, folder)?;
    }
    let names = vault_names(entry);
    let mut bytes = None;
    for name in &names {
        let url = format!("{base}{name}.zip");
        tracing::info!(%url, "mod download: fetching");
        match vault::fetch(&url, "FAF's mod vault", |received, total| DOWNLOADS.set(&entry.uid, Status::Downloading { received, total })) {
            Ok(b) => {
                bytes = Some(b);
                break;
            }
            Err(FetchError::NotFound) => continue,
            Err(FetchError::Failed(reason)) => return Err(reason),
        }
    }
    let Some(bytes) = bytes else { return Err("it isn't in FAF's mod vault: install it yourself".to_owned()) };
    install(&bytes, entry, ours, mods_dir, vfs)
}

/// The folder on disk holding `/mods/<folder>`, if anything does: one in
/// `mods_dir` (the vault's `mods` folder), which may be moved aside. An
/// error when the VFS has that folder from anywhere else (another mount, an
/// archive): that copy can't be replaced.
fn backing(vfs: &RwLock<Vfs>, mods_dir: &Path, folder: &str) -> Result<Option<PathBuf>, String> {
    let on_disk = std::fs::read_dir(mods_dir).ok().and_then(|d| {
        d.filter_map(Result::ok).find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(folder) && e.path().is_dir()).map(|e| e.path())
    });
    let files = vfs.read().unwrap().disk_files_under(&format!("/mods/{folder}"));
    if files.is_empty() {
        return Ok(on_disk);
    }
    let refuse = || format!("there's another copy of the mod in /mods/{folder}, not from your vault's mods folder: remove it, or install the host's copy yourself");
    let root = on_disk.as_ref().and_then(|d| std::fs::canonicalize(d).ok()).ok_or_else(refuse)?;
    let all_there = files.iter().all(|f| f.as_ref().and_then(|f| std::fs::canonicalize(f).ok()).is_some_and(|f| f.starts_with(&root)));
    if all_there { Ok(on_disk) } else { Err(refuse()) }
}

/// The `mod_info.lua` directly in the folder `dir` on disk, read as if the
/// folder were mounted at `/mods/<name>`.
fn read_info_at(dir: &Path, name: &str) -> Option<mods::ModInfo> {
    let location = normalise(&format!("/mods/{name}"));
    let vfs = Vfs::new(vec![MountPoint { source: dir.to_path_buf(), mountpoint: location.clone() }], Vec::new()).ok()?;
    mods::read_mod_info(&vfs, &format!("{location}/mod_info.lua")).ok().flatten()
}

/// A free name in `mods_dir/.replaced` for the older copy `old`:
/// `<folder>.<its uid, or version>`, with `.2`, `.3`... if that's taken.
fn backup_path(mods_dir: &Path, old: &Path, info: Option<&mods::ModInfo>) -> PathBuf {
    let tag = info.map(|m| if m.uid.is_empty() { m.version.clone() } else { m.uid.clone() }).filter(|t| !t.is_empty()).unwrap_or_else(|| "old".to_owned());
    let tag: String = tag.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    let name = format!("{}.{tag}", old.file_name().map_or_else(|| "mod".into(), |n| n.to_string_lossy()));
    let dir = mods_dir.join(REPLACED_DIR);
    let mut path = dir.join(&name);
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{name}.{n}"));
        n += 1;
    }
    path
}

/// Unpacks a downloaded mod zip into `mods_dir/<its folder>`, mounts it at
/// `/mods/<folder>` and hashes it; it must be `entry`'s uid. An older copy
/// in the way (the folder of that name in `mods_dir`, and `ours`, the folder
/// of our other copy of the same uid) is moved to `mods_dir/.replaced`,
/// never deleted, and the VFS drops its files. The zip is unpacked into a
/// hidden folder first, then the old copies are moved out, then the new one
/// in: a failed move puts everything back and fails the install, with the
/// reason (a file still open, on Windows).
pub fn install(zip: &[u8], entry: &ModEntry, ours: Option<&str>, mods_dir: &Path, vfs: &RwLock<Vfs>) -> Result<Done, String> {
    let folder = vault::top_folder(zip).map_err(|e| format!("the vault's zip is broken: {e}"))?;
    let mut in_the_way: Vec<String> = vec![normalise(&folder).trim_start_matches('/').to_owned()];
    if let Some(ours) = ours.map(|o| o.to_lowercase()).filter(|o| !o.is_empty() && *o != in_the_way[0]) {
        in_the_way.push(ours);
    }
    let mut olds = Vec::new();
    for f in &in_the_way {
        if let Some(dir) = backing(vfs, mods_dir, f)? {
            olds.push((f.clone(), dir));
        }
    }
    std::fs::create_dir_all(mods_dir).map_err(|e| format!("couldn't make {}: {e}", mods_dir.display()))?;
    let partial = vault::unpack_partial(zip, mods_dir, &folder, &folder).map_err(|e| format!("couldn't unpack it into {}: {e}", mods_dir.display()))?;
    let checked = match read_info_at(&partial, &folder) {
        Some(m) if m.uid == entry.uid => Ok(()),
        Some(m) => Err(format!("the vault's copy is another mod (uid {})", m.uid)),
        None => Err("the vault's zip has no mod_info.lua that loads".to_owned()),
    };
    if let Err(reason) = checked {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(reason);
    }

    // The older copies out, then the new one in; any failure undoes it all.
    let mut moved: Vec<(PathBuf, PathBuf, Option<String>)> = Vec::new();
    let undo = |moved: &[(PathBuf, PathBuf, Option<String>)], partial: &Path| {
        for (from, to, _) in moved.iter().rev() {
            if let Err(e) = std::fs::rename(to, from) {
                tracing::error!(from = %to.display(), to = %from.display(), "mod download: couldn't move an older copy back: {e}");
            }
        }
        let _ = std::fs::remove_dir_all(partial);
    };
    for (_, old) in &olds {
        let info = read_info_at(old, &old.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()));
        let backup = backup_path(mods_dir, old, info.as_ref());
        let result = std::fs::create_dir_all(mods_dir.join(REPLACED_DIR)).and_then(|()| std::fs::rename(old, &backup));
        if let Err(e) = result {
            undo(&moved, &partial);
            return Err(format!("couldn't move your other copy in {} out of the way ({e}): close what uses it, or install the host's copy yourself", old.display()));
        }
        tracing::info!(from = %old.display(), to = %backup.display(), "mod download: moved an older copy aside");
        moved.push((old.clone(), backup, info.map(|m| m.uid)));
    }
    let dest = mods_dir.join(&folder);
    if let Err(e) = std::fs::rename(&partial, &dest) {
        undo(&moved, &partial);
        return Err(format!("couldn't move it into {} ({e})", dest.display()));
    }

    let location = normalise(&format!("/mods/{folder}"));
    let mut vfs = vfs.write().unwrap();
    for f in in_the_way.iter().map(|f| format!("/mods/{f}")).chain([location.clone()]) {
        vfs.remove_folder(&f);
        crate::engine::lua::script_cache::ScriptCache::forget_folder(&f);
    }
    vfs.mount_folder(MountPoint { source: dest, mountpoint: location.clone() }).map_err(|e| format!("couldn't mount it: {e}"))?;
    let m = match mods::read_mod_info(&vfs, &format!("{location}/mod_info.lua")) {
        Ok(Some(m)) if m.uid == entry.uid => m,
        Ok(_) => return Err("its mod_info.lua changed while it was installed".to_owned()),
        Err(e) => return Err(format!("its mod_info.lua doesn't load: {e}")),
    };
    let hash = mods::hash(&vfs, std::slice::from_ref(&Arc::new(m.clone())));
    let replaced = moved
        .into_iter()
        .map(|(_, to, uid)| Replaced { uid, path: format!("mods/{REPLACED_DIR}/{}", to.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())) })
        .collect();
    Ok(Done { uid: m.uid.clone(), installed: Installed::of(&m, hash), replaced })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::vault::tests::{serve, temp_dir, zip_of};

    fn entry(uid: &str, name: &str, version: &str, folder: &str) -> ModEntry {
        ModEntry { uid: uid.into(), hash: 0, name: name.into(), version: version.into(), folder: folder.into() }
    }

    #[test]
    fn vault_name_from_name_and_version() {
        assert_eq!(vault_name("Instant Assist", "3").as_deref(), Some("instant_assist.v0003"));
        assert_eq!(vault_name("ACU Enhancements", "4").as_deref(), Some("acu_enhancements.v0004"));
        assert_eq!(vault_name("ReUI.Score", "5").as_deref(), Some("reui.score.v0005"));
        assert_eq!(vault_name("Smart Tactical Missiles", "21").as_deref(), Some("smart_tactical_missiles.v0021"));
        assert_eq!(vault_name("M28AI", "249").as_deref(), Some("m28ai.v0249"));
        assert_eq!(vault_name("Phantom-X", "12345").as_deref(), Some("phantom-x.v12345"));
        // Spaces each become `_`; mixed case is lowered.
        assert_eq!(vault_name(" Two  Spaces MiXeD ", "7").as_deref(), Some("two__spaces_mixed.v0007"));
        assert_eq!(vault_name("x", "beta"), None);
        assert_eq!(vault_name("x", "1.5"), None);
        assert_eq!(vault_name("", "1"), None);
        assert_eq!(vault_name("BlackOps FAF: ACUs", "20"), None);
        assert_eq!(vault_name("../evil", "1"), None);
        assert_eq!(vault_name("a/b", "1"), None);
    }

    #[test]
    fn vault_names_fall_back_to_the_folder() {
        assert_eq!(vault_names(&entry("u", "Smart Tactical Missiles", "21", "smarttacticalmissiles")), ["smart_tactical_missiles.v0021", "smarttacticalmissiles.v0021", "smarttacticalmissiles"]);
        assert_eq!(vault_names(&entry("u", "M28AI", "249", "m28ai")), ["m28ai.v0249", "m28ai"]);
        assert_eq!(vault_names(&entry("u", "BlackOps FAF: ACUs", "20", "blackopsfaf-acus")), ["blackopsfaf-acus.v0020", "blackopsfaf-acus"]);
        assert!(vault_names(&entry("u", "a:b", "x", "")).is_empty());
    }

    const MOD_INFO: &[u8] = b"name = \"Some Mod\"\nversion = 2\nuid = \"some-mod-v2\"\n";

    fn empty_vfs() -> RwLock<Vfs> {
        RwLock::new(Vfs::new(Vec::new(), Vec::new()).unwrap())
    }

    /// The mod's own folder in the zip becomes `/mods/<folder>`: found as a
    /// mod, and hashed as the same files mounted there by FAF's init file
    /// (the host's copy) are.
    #[test]
    fn unpacks_and_mounts_a_mod() {
        let dir = temp_dir("mod_install");
        let files: [(&str, &[u8]); 2] = [("SomeMod/mod_info.lua", MOD_INFO), ("SomeMod/hook/lua/a.lua", b"x = 1")];
        let zip = zip_of(&files);
        let vfs = empty_vfs();
        let done = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), None, &dir.join("mods"), &vfs).unwrap();
        let (uid, installed) = (done.uid, done.installed);
        assert_eq!(uid, "some-mod-v2");
        assert!(done.replaced.is_empty());
        assert_eq!((installed.name.as_str(), installed.version.as_str(), installed.folder.as_str()), ("Some Mod", "2", "somemod"));
        assert_eq!(std::fs::read(dir.join("mods/SomeMod/hook/lua/a.lua")).unwrap(), b"x = 1");
        let found = mods::discover(&vfs.read().unwrap());
        assert_eq!(found.keys().collect::<Vec<_>>(), ["some-mod-v2"]);
        assert_eq!(found["some-mod-v2"].location, "/mods/somemod");

        // The host's copy, mounted with the rest of its vault.
        let host = temp_dir("mod_install_host");
        for (path, bytes) in files {
            let p = host.join("mods").join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        let host_vfs = Vfs::new(vec![MountPoint { source: host.join("mods"), mountpoint: "/mods".into() }], Vec::new()).unwrap();
        let (host_installed, _) = mods::hash_installed(&host_vfs, None);
        assert_eq!(host_installed["some-mod-v2"], installed);

        for d in [dir, host] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn refuses_another_mod_and_a_zip_without_one() {
        let dir = temp_dir("mod_install_wrong");
        let vfs = empty_vfs();
        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO)]);
        assert_eq!(install(&zip, &entry("other", "Other", "1", "other"), None, &dir.join("mods"), &vfs).unwrap_err(), "the vault's copy is another mod (uid some-mod-v2)");
        let zip = zip_of(&[("Bare/readme.txt", b"x")]);
        assert_eq!(install(&zip, &entry("u", "U", "1", "bare"), None, &dir.join("mods"), &vfs).unwrap_err(), "the vault's zip has no mod_info.lua that loads");
        let zip = zip_of(&[("../evil/mod_info.lua", MOD_INFO)]);
        assert!(install(&zip, &entry("u", "U", "1", "evil"), None, &dir.join("mods"), &vfs).is_err());
        assert!(!dir.join("evil").exists());
        // Nothing half-unpacked is left.
        assert_eq!(std::fs::read_dir(dir.join("mods")).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A vault with an older copy in the way (FAF mods keep their folder
    /// across versions), mounted as FAF's init file does: it's moved to
    /// `mods/.replaced`, never deleted, and the VFS serves only the new
    /// files, its old translated sources dropped. `.replaced` is no mod.
    #[test]
    fn replaces_an_older_copy_keeping_it() {
        let dir = temp_dir("mod_replace");
        let mods_dir = dir.join("mods");
        write_files(&mods_dir, &[("SomeMod/mod_info.lua", b"name = 'Some Mod'\nversion = 1\nuid = 'some-mod-v1'\n"), ("SomeMod/lua/old.lua", b"old")]);
        // The name a second backup of it would take is taken already.
        std::fs::create_dir_all(mods_dir.join(".replaced/SomeMod.some-mod-v1")).unwrap();
        let vfs = RwLock::new(Vfs::new(vec![MountPoint { source: mods_dir.join("SomeMod"), mountpoint: "/mods/somemod".into() }], Vec::new()).unwrap());
        // Read (and its source cached) before the download.
        assert_eq!(mods::discover(&vfs.read().unwrap()).keys().collect::<Vec<_>>(), ["some-mod-v1"]);

        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO), ("SomeMod/lua/new.lua", b"new")]);
        let done = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), None, &mods_dir, &vfs).unwrap();
        assert_eq!(done.replaced, [Replaced { uid: Some("some-mod-v1".into()), path: "mods/.replaced/SomeMod.some-mod-v1.2".into() }]);
        assert_eq!(std::fs::read(mods_dir.join(".replaced/SomeMod.some-mod-v1.2/lua/old.lua")).unwrap(), b"old");
        let vfs = vfs.read().unwrap();
        assert_eq!(vfs.find_files("/mods/somemod", "*").unwrap().collect::<Vec<_>>(), ["/mods/somemod/lua/new.lua", "/mods/somemod/mod_info.lua"]);
        assert_eq!(mods::discover(&vfs).keys().collect::<Vec<_>>(), ["some-mod-v2"]);

        // The whole folder mounted as one (the base game's init file), and
        // `--vault`: the backups aren't mods.
        let whole = Vfs::new(vec![MountPoint { source: mods_dir.clone(), mountpoint: "/mods".into() }], Vec::new()).unwrap();
        assert!(whole.file_info("/mods/.replaced/SomeMod.some-mod-v1.2/mod_info.lua").is_some());
        assert_eq!(mods::discover(&whole).keys().collect::<Vec<_>>(), ["some-mod-v2"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Our own copy of the host's uid with other files (edited) in another
    /// folder is moved aside too: two copies of a uid can't both stay.
    #[test]
    fn replaces_our_edited_copy_of_the_same_uid() {
        let dir = temp_dir("mod_replace_edited");
        let mods_dir = dir.join("mods");
        write_files(&mods_dir, &[("Edited/mod_info.lua", MOD_INFO), ("Edited/lua/mine.lua", b"mine")]);
        let vfs = RwLock::new(Vfs::new(vec![MountPoint { source: mods_dir.join("Edited"), mountpoint: "/mods/edited".into() }], Vec::new()).unwrap());
        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO)]);
        let done = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), Some("edited"), &mods_dir, &vfs).unwrap();
        assert_eq!(done.replaced, [Replaced { uid: Some("some-mod-v2".into()), path: "mods/.replaced/Edited.some-mod-v2".into() }]);
        let vfs = vfs.read().unwrap();
        assert!(vfs.file_info("/mods/edited").is_none());
        assert_eq!(mods::discover(&vfs)["some-mod-v2"].location, "/mods/somemod");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A move that fails (a file open on Windows; here `.replaced` can't be
    /// made) refuses as before and leaves everything as it was.
    #[test]
    fn a_failed_move_refuses_and_changes_nothing() {
        let dir = temp_dir("mod_replace_fails");
        let mods_dir = dir.join("mods");
        write_files(&mods_dir, &[("SomeMod/mod_info.lua", b"name = 'Some Mod'\nversion = 1\nuid = 'some-mod-v1'\n")]);
        std::fs::write(mods_dir.join(".replaced"), b"a file, not a folder").unwrap();
        let vfs = RwLock::new(Vfs::new(vec![MountPoint { source: mods_dir.join("SomeMod"), mountpoint: "/mods/somemod".into() }], Vec::new()).unwrap());
        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO)]);
        let err = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), None, &mods_dir, &vfs).unwrap_err();
        assert!(err.starts_with("couldn't move your other copy in "), "{err}");
        assert!(mods_dir.join("SomeMod/mod_info.lua").is_file());
        assert!(!mods_dir.join(".SomeMod.download").exists());
        assert_eq!(mods::discover(&vfs.read().unwrap()).keys().collect::<Vec<_>>(), ["some-mod-v1"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A copy in `/mods/<folder>` from outside the vault's `mods` folder
    /// (another mount, an archive) isn't touched: the download is refused.
    #[test]
    fn a_copy_from_elsewhere_is_refused() {
        let dir = temp_dir("mod_replace_elsewhere");
        write_files(&dir.join("elsewhere"), &[("SomeMod/mod_info.lua", b"name = 'Some Mod'\nversion = 1\nuid = 'some-mod-v1'\n")]);
        let vfs = RwLock::new(Vfs::new(vec![MountPoint { source: dir.join("elsewhere/SomeMod"), mountpoint: "/mods/somemod".into() }], Vec::new()).unwrap());
        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO)]);
        let err = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), None, &dir.join("mods"), &vfs).unwrap_err();
        assert!(err.contains("not from your vault's mods folder"), "{err}");
        assert!(dir.join("elsewhere/SomeMod/mod_info.lua").is_file());
        assert!(!dir.join("mods/SomeMod").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn write_files(root: &Path, files: &[(&str, &[u8])]) {
        for (path, bytes) in files {
            let p = root.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
    }

    /// From a local server standing in for the vault: the derived name is
    /// missing there, so the folder's name is tried and found. One that
    /// isn't there at all fails cleanly.
    #[test]
    fn downloads_from_a_server_trying_the_folder_name() {
        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO)]);
        let url = serve(vec![("/somemod.v0002.zip".into(), zip)], 5);
        let base = format!("{url}/");
        let dir = temp_dir("mod_download_server");
        let vfs = empty_vfs();
        let done = download_from(&base, &entry("some-mod-v2", "Some Mod", "2", "somemod"), None, &dir.join("mods"), &vfs).unwrap();
        assert_eq!(done.uid, "some-mod-v2");
        assert!(dir.join("mods/SomeMod/mod_info.lua").is_file());
        assert_eq!(download_from(&base, &entry("gone", "Gone", "1", "gone"), None, &dir.join("mods"), &vfs).unwrap_err(), "it isn't in FAF's mod vault: install it yourself");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The lobby's whole flow over real connections: the host has a sim
    /// mod the joiner lacks, so the host can't launch; the joiner finds it
    /// in the host's mod list, downloads it (from a local server standing
    /// in for the vault), mounts it and sends its mods again; then the
    /// host's check passes, the downloaded copy hashing as the host's.
    #[test]
    fn joiner_downloads_the_hosts_mod_and_the_launch_unblocks() {
        use crate::net::core::NetCore;
        let wait_until = |what: &str, f: &dyn Fn() -> bool| {
            let start = std::time::Instant::now();
            while !f() {
                assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for {what}");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let files: [(&str, &[u8]); 2] = [("SomeMod/mod_info.lua", MOD_INFO), ("SomeMod/lua/sim.lua", b"x = 2")];
        // The host's copy, installed in its vault.
        let host_dir = temp_dir("mod_flow_host");
        for (path, bytes) in files {
            let p = host_dir.join("mods").join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        let host_vfs = Vfs::new(vec![MountPoint { source: host_dir.join("mods"), mountpoint: "/mods".into() }], Vec::new()).unwrap();
        let (host_installed, _) = mods::hash_installed(&host_vfs, None);
        let as_entries = |i: &std::collections::BTreeMap<String, Installed>| -> Vec<ModEntry> {
            i.iter().map(|(uid, m)| ModEntry { uid: uid.clone(), hash: m.hash, name: m.name.clone(), version: m.version.clone(), folder: m.folder.clone() }).collect()
        };
        let uid = "some-mod-v2".to_owned();

        let host = NetCore::open(0, "host", "u1").unwrap();
        host.set_local_mods(as_entries(&host_installed));
        host.host();
        let joiner = NetCore::open(0, "Ann", "u2").unwrap();
        joiner.set_local_mods(Vec::new());
        joiner.join(&format!("127.0.0.1:{}", host.port()));
        wait_until("the joiner's mods", &|| host.mod_problems(std::slice::from_ref(&uid)) == ["Ann doesn't have the mod Some Mod."]);

        let wanted = joiner.host_mods().and_then(|m| m.into_iter().find(|m| m.uid == uid));
        let wanted = wanted.expect("the host's mod list names the mod");
        assert_eq!(vault_names(&wanted)[0], "some_mod.v0002");
        let server = serve(vec![("/some_mod.v0002.zip".into(), zip_of(&files))], 1);
        let joiner_dir = temp_dir("mod_flow_joiner");
        let vfs = empty_vfs();
        let done = download_from(&format!("{server}/"), &wanted, None, &joiner_dir.join("mods"), &vfs).unwrap();
        let (got, installed) = (done.uid, done.installed);
        assert_eq!((got.as_str(), installed.hash), (uid.as_str(), wanted.hash), "the same files as the host's");
        joiner.set_local_mods(as_entries(&[(got, installed)].into_iter().collect()));
        wait_until("the launch check to pass", &|| host.mod_problems(std::slice::from_ref(&uid)).is_empty());
        for n in [&host, &joiner] {
            n.close();
        }
        for d in [host_dir, joiner_dir] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    /// The real vault (network): `cargo test mod_download -- --ignored`.
    /// Smart Tactical Missiles, version 21: a small sim mod.
    #[test]
    #[ignore]
    fn downloads_from_the_vault() {
        let url = format!("{CONTENT_URL}smart_tactical_missiles.v0021.zip");
        let bytes = vault::fetch(&url, "FAF's mod vault", |_, _| {}).unwrap();
        assert_eq!(vault::top_folder(&bytes).unwrap(), "SmartTacticalMissiles");
        let dir = temp_dir("mod_vault");
        let vfs = empty_vfs();
        // Its uid, from a look inside.
        let peek = vault::unpack(&bytes, &dir, "SmartTacticalMissiles").unwrap();
        let uid = read_info_at(&peek, "smarttacticalmissiles").unwrap().uid;
        let entry = entry(&uid, "Smart Tactical Missiles", "21", "smarttacticalmissiles");
        install(&bytes, &entry, None, &dir.join("mods"), &vfs).unwrap();
        let found = mods::discover(&vfs.read().unwrap());
        let m = found.values().next().unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str(), m.location.as_str(), m.ui_only), ("Smart Tactical Missiles", "21", "/mods/smarttacticalmissiles", false));
        assert_eq!(vault::fetch(&format!("{CONTENT_URL}no_such_mod.v0001.zip"), "FAF's mod vault", |_, _| {}), Err(FetchError::NotFound));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
