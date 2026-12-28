//! Maps a joining player doesn't have, fetched from FAF's map vault. The
//! FAF client downloads the host's map before the game starts; without it,
//! the lobby (`ui/lobby.lua`) holds the host's message naming a missing map,
//! [`start`]s its download, and passes the message on once it is mounted, so
//! FAF's lobby finds the map as if it had always been there.
//!
//! The vault's maps are at `content.faforever.com/maps/<folder>.zip` (no
//! login, unlike FAF's API), where `<folder>` is the map's folder name,
//! `name.vNNNN`, which is also the folder in its scenario path. The zip is
//! unpacked into the vault's `maps` folder (where FAF's init file mounts maps
//! from next time) and mounted at `/maps/<folder>` in the running VFS. The
//! fetch, limits and unpacking are shared with mods ([`super::vault`]).
//!
//! Nothing here reaches the sim: a downloaded map is read like any other.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use super::vault::{self, Downloads, FetchError};
pub use super::vault::{Status, unpack};
use crate::engine::vfs::{MountPoint, Vfs, normalise};

/// Where FAF's vault serves maps.
pub const CONTENT_URL: &str = "https://content.faforever.com/maps/";

/// What errors call the vault.
const VAULT: &str = "FAF's map vault";

/// Why a map the vault hasn't got can't be downloaded.
pub(super) const NOT_IN_VAULT: &str = "it isn't in FAF's map vault";

/// Where maps are downloaded from: [`CONTENT_URL`], or `RTS_MAP_VAULT_URL`
/// (a mirror, or a local server in tests).
fn vault_url() -> String {
    vault::base_url(CONTENT_URL, "RTS_MAP_VAULT_URL")
}

/// Every map download this run, by vault folder, and the vault's `maps`
/// folder they go in.
static DOWNLOADS: Downloads = Downloads::new();

/// Sets the folder downloaded maps go in: the vault's `maps` folder.
pub fn set_maps_dir(dir: PathBuf) {
    DOWNLOADS.set_dir(dir);
}

/// The vault folder (`name.vNNNN`, lowercase) of a map's scenario path
/// (`/maps/<folder>/<name>_scenario.lua`); `None` for a path that isn't a
/// vault map's (the stock maps have no version, so aren't in the vault).
pub fn vault_folder(scenario: &str) -> Option<String> {
    let path = normalise(scenario);
    let folder = path.strip_prefix("/maps/")?.split('/').next()?;
    let (name, version) = folder.rsplit_once(".v")?;
    let valid_name = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) && !name.contains("..");
    let valid_version = !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit());
    (valid_name && valid_version).then(|| folder.to_owned())
}

/// Starts downloading the map of `scenario` (a no-op if it already has
/// been, this run) and returns how it is going; `None` when it can't be
/// downloaded (not a vault map, or no vault folder).
pub fn start(scenario: &str, vfs: Arc<RwLock<Vfs>>) -> Option<Status> {
    let folder = vault_folder(scenario)?;
    let maps_dir = DOWNLOADS.dir()?;
    let job_folder = folder.clone();
    Some(DOWNLOADS.start(&folder, "map-download", move || {
        let folder = job_folder;
        fetch_and_mount(&folder, &maps_dir, &vfs, |received, total| DOWNLOADS.set(&folder, Status::Downloading { received, total }))
    }))
}

/// The folder downloaded maps go in ([`set_maps_dir`]).
pub(super) fn maps_dir() -> Option<PathBuf> {
    DOWNLOADS.dir()
}

/// Whether the vault has the map `folder` (`name.vNNNN`).
pub(super) fn in_vault(folder: &str) -> Result<bool, String> {
    vault::exists(&format!("{}{folder}.zip", vault_url()), VAULT)
}

/// Downloads the map `folder` into `maps_dir` and mounts it at
/// `/maps/<folder>`, calling `progress(received, total)` as it comes.
pub(super) fn fetch_and_mount(folder: &str, maps_dir: &Path, vfs: &RwLock<Vfs>, progress: impl FnMut(u64, Option<u64>)) -> Result<(), String> {
    let result = download(folder, maps_dir, progress)
        .and_then(|dest| vfs.write().unwrap().mount_folder(MountPoint { source: dest, mountpoint: format!("/maps/{folder}") }).map_err(|e| format!("couldn't mount it: {e}")));
    match &result {
        Ok(()) => tracing::info!(map = %folder, "map download: mounted"),
        Err(reason) => tracing::warn!(map = %folder, "map download failed: {reason}"),
    }
    result
}

/// How the download of `scenario`'s map is going; `None` if it hasn't started.
pub fn status(scenario: &str) -> Option<Status> {
    DOWNLOADS.status(&vault_folder(scenario)?)
}

/// Downloads and unpacks `folder` into `maps_dir`, calling
/// `progress(received, total)` as it comes; returns where it went.
fn download(folder: &str, maps_dir: &Path, progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf, String> {
    let dest = maps_dir.join(folder);
    // Already on disk (a vault folder the init file didn't mount): mount it.
    if dest.is_dir() {
        return Ok(dest);
    }
    let url = format!("{}{folder}.zip", vault_url());
    tracing::info!(%url, "map download: fetching");
    let bytes = fetch(&url, progress)?;
    unpack(&bytes, maps_dir, folder).map_err(|e| format!("couldn't unpack it into {}: {e}", maps_dir.display()))
}

fn fetch(url: &str, progress: impl FnMut(u64, Option<u64>)) -> Result<Vec<u8>, String> {
    vault::fetch(url, VAULT, progress).map_err(|e| match e {
        FetchError::NotFound => NOT_IN_VAULT.to_owned(),
        FetchError::Failed(reason) => reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::vault::tests::{temp_dir, zip_of};

    #[test]
    fn vault_folder_is_the_versioned_map_folder() {
        assert_eq!(vault_folder("/maps/adaptive_monument_valley.v0005/adaptive_monument_valley_scenario.lua").as_deref(), Some("adaptive_monument_valley.v0005"));
        assert_eq!(vault_folder("/MAPS/Setons_Clutch.V0002/x_scenario.lua").as_deref(), Some("setons_clutch.v0002"));
        // Stock maps have no version: not in the vault.
        assert_eq!(vault_folder("/maps/SCMP_009/SCMP_009_scenario.lua"), None);
        assert_eq!(vault_folder("/maps/../x.v0001/a_scenario.lua"), None);
        assert_eq!(vault_folder("/maps/a b.v0001/a_scenario.lua"), None);
        assert_eq!(vault_folder("/mods/x.v0001/a_scenario.lua"), None);
        assert_eq!(vault_folder("/maps/x.vbeta/a_scenario.lua"), None);
    }

    #[test]
    fn unpacks_into_the_map_folder() {
        let dir = temp_dir("unpack");
        let zip = zip_of(&[("Some_Map.v0003/some_map_scenario.lua", b"version = 3"), ("Some_Map.v0003/sub/a.dds", b"dds")]);
        let dest = unpack(&zip, &dir, "some_map.v0003").unwrap();
        assert_eq!(dest, dir.join("some_map.v0003"));
        assert_eq!(std::fs::read(dest.join("some_map_scenario.lua")).unwrap(), b"version = 3");
        assert_eq!(std::fs::read(dest.join("sub/a.dds")).unwrap(), b"dds");
        assert!(!dir.join(".some_map.v0003.download").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_paths_out_of_the_folder() {
        let dir = temp_dir("unsafe");
        let zip = zip_of(&[("../evil.lua", b"x")]);
        assert!(unpack(&zip, &dir, "m.v0001").is_err());
        assert!(!dir.join("m.v0001").exists());
        assert!(!dir.parent().unwrap().join("evil.lua").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mounted_map_is_found() {
        let dir = temp_dir("mount");
        let zip = zip_of(&[("m.v0001/m_scenario.lua", b"x")]);
        let dest = unpack(&zip, &dir, "m.v0001").unwrap();
        let mut vfs = Vfs::new(Vec::new(), Vec::new()).unwrap();
        assert!(vfs.file_info("/maps/m.v0001/m_scenario.lua").is_none());
        vfs.mount_folder(MountPoint { source: dest, mountpoint: "/maps/m.v0001".into() }).unwrap();
        assert!(vfs.file_info("/maps/m.v0001/m_scenario.lua").is_some());
        assert!(vfs.file_info("/maps/m.v0001").is_some_and(|i| i.is_folder));
        assert_eq!(vfs.find_files("/maps", "*_scenario.lua").unwrap().collect::<Vec<_>>(), ["/maps/m.v0001/m_scenario.lua"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The real vault (network): `cargo test map_download -- --ignored`.
    #[test]
    #[ignore]
    fn downloads_from_the_vault() {
        let bytes = fetch(&format!("{CONTENT_URL}adaptive_monument_valley.v0005.zip"), |_, _| {}).unwrap();
        let dir = temp_dir("vault");
        let dest = unpack(&bytes, &dir, "adaptive_monument_valley.v0005").unwrap();
        assert!(dest.join("adaptive_monument_valley_scenario.lua").is_file());
        assert_eq!(fetch(&format!("{CONTENT_URL}no_such_map.v0001.zip"), |_, _| {}), Err("it isn't in FAF's map vault".to_owned()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
