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
//! A different copy is never overwritten or shadowed: a mod with the same
//! uid (another copy, maybe edited) or a folder of the same name already
//! there (often an older version: FAF mods take a new uid per version but
//! keep their folder) fails the download with a reason, and the player
//! sorts it out. Two copies of one uid would leave which one runs to path
//! order, and a renamed folder would break the mod's own imports.
//!
//! Nothing here reaches the sim: the download is before the launch, and
//! the session's `ModsHash` is hashed from the files as for any mod.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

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

/// Starts downloading the host's mod `entry` (a no-op if it already has
/// been, this run) and returns how it is going; `None` without a vault
/// folder.
pub fn start(entry: &ModEntry, vfs: Arc<RwLock<Vfs>>) -> Option<Status> {
    let mods_dir = DOWNLOADS.dir()?;
    let job_entry = entry.clone();
    Some(DOWNLOADS.start(&entry.uid, "mod-download", move || {
        let entry = job_entry;
        let result = download(&entry, &mods_dir, &vfs).map(|(uid, installed)| {
            mods::add_installed(&uid, installed);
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

/// Fails it, for a reason found before downloading (another copy here).
pub fn refuse(uid: &str, reason: String) {
    DOWNLOADS.set(uid, Status::Failed(reason));
}

/// Fetches `entry` from the vault, trying each of [`vault_names`] while the
/// vault has none, unpacks it into `mods_dir` and mounts it at
/// `/mods/<folder>`; returns its uid and hash as installed now.
pub fn download(entry: &ModEntry, mods_dir: &Path, vfs: &RwLock<Vfs>) -> Result<(String, Installed), String> {
    download_from(&vault_url(), entry, mods_dir, vfs)
}

/// [`download`] from the vault at `base` (ending in `/`).
fn download_from(base: &str, entry: &ModEntry, mods_dir: &Path, vfs: &RwLock<Vfs>) -> Result<(String, Installed), String> {
    if !entry.folder.is_empty() && clashes(vfs, mods_dir, &entry.folder) {
        return Err(clash_reason(&entry.folder));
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
    install(&bytes, entry, mods_dir, vfs)
}

/// A folder `folder` already in the VFS's `/mods` or on disk in `mods_dir`.
fn clashes(vfs: &RwLock<Vfs>, mods_dir: &Path, folder: &str) -> bool {
    let in_vfs = vfs.read().unwrap().file_info(&format!("/mods/{folder}")).is_some();
    let on_disk = std::fs::read_dir(mods_dir).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(folder))));
    in_vfs || on_disk
}

fn clash_reason(folder: &str) -> String {
    format!("there's another mod in the folder mods/{folder} (an older version?): remove it, or install the host's copy yourself")
}

/// Unpacks a downloaded mod zip into `mods_dir/<its folder>`, mounts it at
/// `/mods/<folder>` and hashes it; it must be `entry`'s uid.
pub fn install(zip: &[u8], entry: &ModEntry, mods_dir: &Path, vfs: &RwLock<Vfs>) -> Result<(String, Installed), String> {
    let folder = vault::top_folder(zip).map_err(|e| format!("the vault's zip is broken: {e}"))?;
    if clashes(vfs, mods_dir, &folder) {
        return Err(clash_reason(&folder));
    }
    std::fs::create_dir_all(mods_dir).map_err(|e| format!("couldn't make {}: {e}", mods_dir.display()))?;
    let dest = vault::unpack(zip, mods_dir, &folder).map_err(|e| format!("couldn't unpack it into {}: {e}", mods_dir.display()))?;
    let location = normalise(&format!("/mods/{folder}"));
    let mut vfs = vfs.write().unwrap();
    vfs.mount_folder(MountPoint { source: dest, mountpoint: location.clone() }).map_err(|e| format!("couldn't mount it: {e}"))?;
    let info = vfs.find_files(&location, "mod_info.lua").ok().and_then(|mut f| f.find(|p| p.rsplit_once('/').is_some_and(|(dir, _)| dir == location)).map(str::to_owned));
    let Some(info) = info else { return Err("the vault's zip has no mod_info.lua".to_owned()) };
    let m = match mods::read_mod_info(&vfs, &info) {
        Ok(Some(m)) => m,
        Ok(None) => return Err("the vault's copy is disabled".to_owned()),
        Err(e) => return Err(format!("its mod_info.lua doesn't load: {e}")),
    };
    if m.uid != entry.uid {
        return Err(format!("the vault's copy is another mod (uid {})", m.uid));
    }
    let hash = mods::hash(&vfs, std::slice::from_ref(&Arc::new(m.clone())));
    Ok((m.uid.clone(), Installed::of(&m, hash)))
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
        let (uid, installed) = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), &dir.join("mods"), &vfs).unwrap();
        assert_eq!(uid, "some-mod-v2");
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

        // Again: the folder is taken now, and nothing is overwritten.
        let again = install(&zip, &entry("some-mod-v2", "Some Mod", "2", "somemod"), &dir.join("mods"), &vfs);
        assert!(again.unwrap_err().contains("another mod in the folder mods/SomeMod"));
        for d in [dir, host] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn refuses_another_mod_and_a_zip_without_one() {
        let dir = temp_dir("mod_install_wrong");
        let vfs = empty_vfs();
        let zip = zip_of(&[("SomeMod/mod_info.lua", MOD_INFO)]);
        assert_eq!(install(&zip, &entry("other", "Other", "1", "other"), &dir.join("mods"), &vfs).unwrap_err(), "the vault's copy is another mod (uid some-mod-v2)");
        let zip = zip_of(&[("Bare/readme.txt", b"x")]);
        assert_eq!(install(&zip, &entry("u", "U", "1", "bare"), &dir.join("mods"), &vfs).unwrap_err(), "the vault's zip has no mod_info.lua");
        let zip = zip_of(&[("../evil/mod_info.lua", MOD_INFO)]);
        assert!(install(&zip, &entry("u", "U", "1", "evil"), &dir.join("mods"), &vfs).is_err());
        assert!(!dir.join("evil").exists());
        std::fs::remove_dir_all(dir).unwrap();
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
        let (uid, _) = download_from(&base, &entry("some-mod-v2", "Some Mod", "2", "somemod"), &dir.join("mods"), &vfs).unwrap();
        assert_eq!(uid, "some-mod-v2");
        assert!(dir.join("mods/SomeMod/mod_info.lua").is_file());
        assert_eq!(download_from(&base, &entry("gone", "Gone", "1", "gone"), &dir.join("mods"), &vfs).unwrap_err(), "it isn't in FAF's mod vault: install it yourself");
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
        let (got, installed) = download_from(&format!("{server}/"), &wanted, &joiner_dir.join("mods"), &vfs).unwrap();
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
        // Its uid isn't known here: the check says which it is.
        let entry = entry("", "Smart Tactical Missiles", "21", "smarttacticalmissiles");
        let err = install(&bytes, &entry, &dir.join("mods"), &vfs).unwrap_err();
        assert!(err.starts_with("the vault's copy is another mod (uid "), "{err}");
        let found = mods::discover(&vfs.read().unwrap());
        let m = found.values().next().unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str(), m.location.as_str(), m.ui_only), ("Smart Tactical Missiles", "21", "/mods/smarttacticalmissiles", false));
        assert_eq!(vault::fetch(&format!("{CONTENT_URL}no_such_mod.v0001.zip"), "FAF's mod vault", |_, _| {}), Err(FetchError::NotFound));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
