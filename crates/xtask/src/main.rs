//! `cargo xtask download-game-data`: downloads the data the tests need beside the
//! engine's cache folder, so a fresh checkout (or CI) can run them without
//! hand-made clones.
//!
//! Everything goes under `<cache>/game-data/` (the engine's cache folder,
//! `install::cache_dir`; `RTS_GAME_DATA_DIR` names another), never into a
//! game or FAF folder:
//!
//! - `fa-<tag>/`: FAF's Lua at the pinned tag (GitHub's archive of it);
//! - `vault/maps/`, `vault/mods/`: the vault items the tests read (from
//!   the mod's GitHub repository, and the two maps from FAF's content
//!   server, which needs no login).
//!
//! Each download is checked against the SHA-256 written below before
//! anything is unpacked; a mismatch is an error and nothing is written.
//! Each item is unpacked into a temp folder beside its destination and
//! renamed into place, with a marker file holding the hash, so a second
//! run skips what's already there and an interrupted one leaves nothing
//! half-written. The tests only look in this folder (`src/test_data.rs`);
//! they never download.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// FAF's tag the engine is developed against: `test_data::FA_TAG` in the
/// engine (a test there checks the two agree).
const FA_TAG: &str = "3841";

/// The marker file inside each unpacked item: its archive's hash.
const MARKER: &str = ".archive-sha256";

struct Item {
    /// Shown in messages.
    what: &'static str,
    url: &'static str,
    /// SHA-256 of the archive, hex.
    sha256: &'static str,
    /// Where it unpacks, under the game-data folder. The archive holds one
    /// top folder (whatever its name: GitHub's carry the commit), which
    /// becomes this.
    dest: &'static str,
}

const ITEMS: &[Item] = &[
    Item { what: "FAF's Lua (tag 3841)", url: "https://github.com/FAForever/fa/archive/refs/tags/3841.zip", sha256: "54133031f437a1dfea11131a1e926b63532fdcf5ab258dd63494eb120d1cd069", dest: "fa-3841" },
    // tests/ui.rs (AI-Uveso's interface hook).
    // Its author's repository at the "Update v116" commit: the same files as
    // the vault's v0116, without using FAF's bandwidth.
    Item { what: "the AI-Uveso mod (v116)", url: "https://github.com/Uveso/AI-Uveso/archive/d9507cc717ea0eaeb25be695a042c6b79fc9583d.zip", sha256: "e5181c574ad9b8bfe3b66a0c943eb3b427bd0b8128e54cc0ca1c67fefb4874be", dest: "vault/mods/AI-Uveso" },
    // src/engine/assets/scmap.rs (map parsing), and the terrain the
    // keyframes test's own 63-player map is built on (`OWN_MAPS`).
    Item { what: "the Adaptive Monument Valley map", url: "https://content.faforever.com/maps/adaptive_monument_valley.v0005.zip", sha256: "d097346aba99e7e2971179480f7b23a3eaf6631c34d81ddf8a129820ccc0f283", dest: "vault/maps/adaptive_monument_valley.v0005" },
    Item { what: "the texture test map", url: "https://content.faforever.com/maps/texture_test_map.v0003.zip", sha256: "d7070713ebf307173ac43ed96d1b0852b87444fd7262762207c18d2859326882", dest: "vault/maps/texture_test_map.v0003" },
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("download-game-data") if args.len() == 1 => {}
        _ => {
            eprintln!("usage: cargo xtask download-game-data");
            std::process::exit(2);
        }
    }
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let base = data_dir()?;
    println!("test data folder: {}", base.display());
    for item in ITEMS {
        fetch(&base, item).map_err(|e| format!("{}: {e}", item.what))?;
    }
    write_own_maps(&base)?;
    println!("done (FAF tag {FA_TAG}); the tests find this folder by themselves");
    Ok(())
}

/// `RTS_GAME_DATA_DIR`, else `game-data` in the engine's cache folder
/// (the same rule as `install::cache_dir`).
fn data_dir() -> Result<PathBuf, String> {
    if let Some(d) = env("RTS_GAME_DATA_DIR") {
        return Ok(d);
    }
    cache_dir().map(|c| c.join("game-data")).ok_or("no cache folder: set RTS_GAME_DATA_DIR".into())
}

fn env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

const APP_DIR: &str = "rts-core-engine";

fn cache_dir() -> Option<PathBuf> {
    let home = || env(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|b| b.join(APP_DIR).join("cache"))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Caches").join(APP_DIR))
    } else {
        env("XDG_CACHE_HOME").or_else(|| home().map(|h| h.join(".cache"))).map(|b| b.join(APP_DIR))
    }
}

/// Maps of our own kept in the repo (`tests/vault/maps/`) that use a
/// downloaded map's terrain, so they go in the same vault. Written on every
/// run: they're small and follow the repo.
const OWN_MAPS: &[(&str, &str)] = &[
    ("vault/maps/monument_valley_63/monument_valley_63_scenario.lua", include_str!("../../../tests/vault/maps/monument_valley_63/monument_valley_63_scenario.lua")),
    ("vault/maps/monument_valley_63/monument_valley_63_script.lua", include_str!("../../../tests/vault/maps/monument_valley_63/monument_valley_63_script.lua")),
];

fn write_own_maps(base: &Path) -> Result<(), String> {
    for (path, text) in OWN_MAPS {
        let path = base.join(path);
        let dir = path.parent().ok_or("bad destination")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("wrote the repo's own maps (monument_valley_63)");
    Ok(())
}

fn fetch(base: &Path, item: &Item) -> Result<(), String> {
    let dest = base.join(item.dest);
    let marker = dest.join(MARKER);
    if std::fs::read_to_string(&marker).is_ok_and(|m| m.trim() == item.sha256) {
        println!("have {} ({})", item.what, dest.display());
        return Ok(());
    }
    let parent = dest.parent().ok_or("bad destination")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    // Beside the destination so the final rename stays on one volume.
    let tmp = parent.join(format!(".fetch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = download_and_place(item, &tmp, &dest);
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn download_and_place(item: &Item, tmp: &Path, dest: &Path) -> Result<(), String> {
    let zip_path = tmp.join("archive.zip");
    println!("downloading {} from {}", item.what, item.url);
    let got = download(item.url, &zip_path)?;
    if got != item.sha256 {
        return Err(format!("the download's SHA-256 is {got}, expected {}: nothing written", item.sha256));
    }
    let out = tmp.join("out");
    let file = std::fs::File::open(&zip_path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).and_then(|mut z| z.extract(&out)).map_err(|e| format!("unpacking: {e}"))?;
    let mut tops = std::fs::read_dir(&out).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    let unpacked = match (tops.pop(), tops.is_empty()) {
        (Some(top), true) if top.path().is_dir() => top.path(),
        _ => return Err("the archive doesn't hold exactly one top folder".into()),
    };
    std::fs::write(unpacked.join(MARKER), item.sha256).map_err(|e| e.to_string())?;
    // Replacing a stale copy (an older hash): remove just that item.
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(|e| format!("replacing {}: {e}", dest.display()))?;
    }
    std::fs::rename(&unpacked, dest).map_err(|e| format!("moving into {}: {e}", dest.display()))?;
    println!("  -> {}", dest.display());
    Ok(())
}

/// Saves `url` to `path`, returning its SHA-256 (hex).
fn download(url: &str, path: &Path) -> Result<String, String> {
    let response = ureq::get(url).call().map_err(|e| format!("{url}: {e}"))?;
    let mut body = response.into_body().into_reader();
    let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = body.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_well_formed() {
        for i in ITEMS {
            assert_eq!(i.sha256.len(), 64, "{}", i.what);
            assert!(i.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "{}", i.what);
            assert!(i.url.starts_with("https://"), "{}", i.what);
        }
        assert!(ITEMS[0].dest.ends_with(FA_TAG) && ITEMS[0].url.contains(&format!("/{FA_TAG}.zip")));
    }

    /// The engine's pinned tag and this one agree.
    #[test]
    fn fa_tag_matches_the_engines() {
        let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/test_data.rs")).unwrap();
        assert!(src.contains(&format!("pub const FA_TAG: &str = \"{FA_TAG}\";")));
    }
}
