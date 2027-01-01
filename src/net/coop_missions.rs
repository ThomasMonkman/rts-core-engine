//! FAF's co-op missions, downloaded by name for the campaign screen
//! (`/lua/ui/campaign/coopcampaigns.lua`).
//!
//! A mission is a map in FAF's vault like any other
//! ([`super::map_download`]): `<mission>.vNNNN.zip`. Only FAF's API says
//! which version is the current one, and that needs a FAF login. The content
//! server needs none, and FAF's deployment gives a changed mission the next
//! number and leaves the old zips up (`CoopMapDeployer.kt` in
//! FAForever/gitops-stack). So the campaign list names a version known to be
//! there, and a download first asks for the ones after it: an update to a
//! mission is found without anyone changing the list. In a multiplayer lobby
//! the host's version counts, as for every map: its folder is in the scenario
//! path the host sends.
//!
//! Nothing here reaches the sim: a mission is read like any other map.

use std::sync::{Arc, RwLock};

use super::map_download;
use super::vault::{Downloads, Status};
use crate::engine::vfs::Vfs;

/// The most versions past the known one a download asks for, one request
/// each. Missions change a few times a year.
const MAX_AHEAD: u32 = 50;

/// Every mission download this run, by mission.
static DOWNLOADS: Downloads = Downloads::new();

/// `mission` (a map folder without its version, `SCCA_Coop_E01`) as the
/// vault spells it; `None` for a name that can't be one.
fn vault_name(mission: &str) -> Option<String> {
    let valid = !mission.is_empty() && mission.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    valid.then(|| mission.to_ascii_lowercase())
}

/// Starts downloading `mission`'s newest version, looking from version
/// `known` up, and mounts it at `/maps/<mission>.vNNNN`. A no-op if it has
/// started this run and hasn't failed. Returns how it is going; `None` when it
/// can't be downloaded (a bad name, or no vault folder).
pub fn start(mission: &str, known: u32, vfs: Arc<RwLock<Vfs>>) -> Option<Status> {
    let mission = vault_name(mission)?;
    let maps_dir = map_download::maps_dir()?;
    DOWNLOADS.forget_failed(&mission);
    let job_mission = mission.clone();
    Some(DOWNLOADS.start(&mission, "mission-download", move || {
        let mission = job_mission;
        let version = newest_in_vault(&mission, known)?.ok_or(map_download::NOT_IN_VAULT)?;
        tracing::info!(%mission, known, version, "mission download: newest version");
        map_download::fetch_and_mount(&folder(&mission, version), &maps_dir, &vfs, |received, total| DOWNLOADS.set(&mission, Status::Downloading { received, total }))
    }))
}

/// How the download of `mission` is going; `None` if it hasn't started.
pub fn status(mission: &str) -> Option<Status> {
    DOWNLOADS.status(&vault_name(mission)?)
}

/// The vault folder of a mission's version.
fn folder(mission: &str, version: u32) -> String {
    format!("{mission}.v{version:04}")
}

/// The newest version of `mission` in FAF's vault, asking it for `known` and
/// up; `None` when it hasn't even `known`.
pub fn newest_in_vault(mission: &str, known: u32) -> Result<Option<u32>, String> {
    let mission = vault_name(mission).ok_or_else(|| format!("{mission:?} isn't a mission's name"))?;
    newest(known, |version| map_download::in_vault(&folder(&mission, version)))
}

/// The newest version there is, looking from `known` up; `None` when not
/// even `known` is there. Once one is found, a failing request only ends the
/// search: the version found is good.
fn newest(known: u32, exists: impl Fn(u32) -> Result<bool, String>) -> Result<Option<u32>, String> {
    if !exists(known)? {
        return Ok(None);
    }
    let ahead = (known + 1..=known.saturating_add(MAX_AHEAD)).take_while(|&v| exists(v) == Ok(true)).last();
    Ok(Some(ahead.unwrap_or(known)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_newest_version_from_the_known_one() {
        let up_to = |last: u32| move |v: u32| Ok(v <= last);
        assert_eq!(newest(24, up_to(24)), Ok(Some(24)));
        assert_eq!(newest(24, up_to(27)), Ok(Some(27)));
        // The list names a version that was never there.
        assert_eq!(newest(24, up_to(23)), Ok(None));
        // A vault that says yes to everything doesn't keep it asking.
        assert_eq!(newest(1, |_| Ok(true)), Ok(Some(1 + MAX_AHEAD)));
        // The vault can't be reached; or stops answering after the first.
        assert_eq!(newest(1, |_| Err("no network".into())), Err("no network".into()));
        assert_eq!(newest(3, |v| if v < 5 { Ok(true) } else { Err("no network".into()) }), Ok(Some(4)));
    }

    #[test]
    fn mission_names_stay_inside_the_vault() {
        assert_eq!(vault_name("SCCA_Coop_E01").as_deref(), Some("scca_coop_e01"));
        for bad in ["", "../x", "a/b", "x.v0001", "a b"] {
            assert_eq!(vault_name(bad), None, "{bad:?}");
        }
    }
}
