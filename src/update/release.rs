//! What the newest release is: GitHub's answer for the repository's latest
//! release, the download in it for this machine, and the release's update
//! policy (the oldest version allowed into online games).
//!
//! GitHub works out each file's SHA-256 itself (`digest`), so a download is
//! checked without the release having to carry a list of its own, and a
//! file added to a release by hand (the macOS build) is covered too.

use semver::Version;
use serde::Deserialize;

/// The policy file's name in a release (`dev/package/update-policy.json`).
pub const POLICY_FILE: &str = "update-policy.json";

/// The version running.
pub fn current() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo's own version")
}

/// The end of the name of the download for this machine, as the package
/// scripts name them (`dev/package`); `None` where none is made.
pub fn platform_suffix() -> Option<&'static str> {
    suffix_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn suffix_for(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("windows", "x86_64") => "-windows-x64.zip",
        ("windows", "aarch64") => "-windows-arm64.zip",
        ("linux", "x86_64") => "-linux-x64.tar.gz",
        ("linux", "aarch64") => "-linux-arm64.tar.gz",
        // One download for both kinds of Mac.
        ("macos", _) => "-macos.zip",
        _ => return None,
    })
}

/// A file to download, with what GitHub says it must be.
#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: Version,
    /// Its page, for people.
    pub page: String,
    /// What changed, a line each ([`notes`]).
    pub notes: Vec<String>,
    /// This machine's download; `None` while the release has none (the
    /// macOS one is added by hand, some time after the others).
    pub download: Option<Download>,
    /// Where its policy file is, if it has one.
    pub policy_url: Option<String>,
}

/// Which versions may play online, as the newest release says.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    pub minimum_online: Version,
    /// Why, for the player (may be empty).
    pub reason: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// Reads GitHub's answer. `suffix` picks the download ([`platform_suffix`]),
/// and every address must start with `origin`: the repository's releases.
pub fn parse(json: &[u8], suffix: Option<&str>, origin: &str) -> Result<Release, String> {
    let api: ApiRelease = serde_json::from_slice(json).map_err(|e| format!("GitHub's answer wasn't a release: {e}"))?;
    let version = Version::parse(api.tag_name.trim_start_matches('v')).map_err(|e| format!("the release's tag {:?} isn't a version: {e}", api.tag_name))?;
    let ours = |a: &&ApiAsset| a.browser_download_url.starts_with(origin);
    let download = match suffix {
        Some(suffix) => api.assets.iter().filter(ours).find(|a| a.name.starts_with("rts-core-engine-") && a.name.ends_with(suffix)).map(download).transpose()?,
        None => None,
    };
    let policy_url = api.assets.iter().filter(ours).find(|a| a.name == POLICY_FILE).map(|a| a.browser_download_url.clone());
    Ok(Release { version, page: api.html_url, notes: notes(api.body.as_deref().unwrap_or("")), download, policy_url })
}

fn download(asset: &ApiAsset) -> Result<Download, String> {
    let sha256 = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase);
    match sha256.filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())) {
        Some(sha256) => Ok(Download { name: asset.name.clone(), url: asset.browser_download_url.clone(), size: asset.size, sha256 }),
        None => Err(format!("GitHub gives no SHA-256 for {}, so it can't be checked", asset.name)),
    }
}

/// The changes in a release's text, a line each, for players: without
/// GitHub's "by @who in <link>", the commit prefixes as words, and without
/// the lines that say nothing to them (merges, version bumps, tests).
pub fn notes(body: &str) -> Vec<String> {
    const WORDS: [(&str, &str); 3] = [("feat: ", "New: "), ("fix: ", "Fixed: "), ("perf: ", "Faster: ")];
    const INSIDE: [&str; 7] = ["chore", "docs", "ci", "test", "tests", "build", "refactor"];
    body.lines()
        .filter_map(|l| l.trim().strip_prefix("* ").or_else(|| l.trim().strip_prefix("- ")))
        .map(|l| l.rsplit_once(" by @").map_or(l, |(text, _)| text).trim())
        .filter(|l| !l.contains("->") && !l.contains("made their first contribution"))
        .filter(|l| l.split_once(':').is_none_or(|(prefix, _)| !INSIDE.contains(&prefix)))
        .map(|l| l.rsplit_once("; bump version to").map_or(l, |(text, _)| text))
        .map(|l| WORDS.iter().find_map(|(prefix, word)| Some(format!("{word}{}", l.strip_prefix(prefix)?))).unwrap_or_else(|| l.to_owned()))
        .collect()
}

/// Reads a policy file: `{"minimum_online": "0.5.0", "reason": "..."}`.
pub fn parse_policy(json: &[u8]) -> Result<Policy, String> {
    #[derive(Deserialize)]
    struct File {
        minimum_online: String,
        #[serde(default)]
        reason: String,
    }
    let file: File = serde_json::from_slice(json).map_err(|e| format!("{POLICY_FILE}: {e}"))?;
    let minimum_online = Version::parse(&file.minimum_online).map_err(|e| format!("{POLICY_FILE}: minimum_online {:?}: {e}", file.minimum_online))?;
    Ok(Policy { minimum_online, reason: file.reason })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://github.com/o/r/";

    fn answer(assets: &str) -> String {
        format!(r#"{{"tag_name":"v0.6.0","html_url":"https://github.com/o/r/releases/tag/v0.6.0","body":"","assets":[{assets}]}}"#)
    }

    fn asset(name: &str, origin: &str, digest: &str) -> String {
        format!(r#"{{"name":"{name}","browser_download_url":"{origin}releases/download/v0.6.0/{name}","size":5,"digest":{digest}}}"#)
    }

    #[test]
    fn picks_this_machines_download() {
        let hash = format!("\"sha256:{}\"", "ab".repeat(32));
        let names = ["rts-core-engine-0.6.0-0a05b33-linux-arm64.tar.gz", "rts-core-engine-0.6.0-0a05b33-linux-x64.tar.gz", "rts-core-engine-0.6.0-0a05b33-lua-api.zip", "rts-core-engine-0.6.0-0a05b33-windows-arm64.zip", "rts-core-engine-0.6.0-0a05b33-windows-x64.zip", "rts-core-engine-0.6.0-0a05b33f-macos.zip", POLICY_FILE];
        let json = answer(&names.map(|n| asset(n, ORIGIN, &hash)).join(","));
        for (os, arch, want) in [("windows", "x86_64", names[4]), ("windows", "aarch64", names[3]), ("linux", "x86_64", names[1]), ("linux", "aarch64", names[0]), ("macos", "x86_64", names[5]), ("macos", "aarch64", names[5])] {
            let release = parse(json.as_bytes(), suffix_for(os, arch), ORIGIN).unwrap();
            assert_eq!(release.version, Version::new(0, 6, 0));
            assert_eq!(release.download.unwrap().name, want, "{os} {arch}");
            assert!(release.policy_url.unwrap().ends_with(POLICY_FILE));
        }
        assert_eq!(suffix_for("freebsd", "x86_64"), None);
    }

    #[test]
    fn a_release_without_our_build_has_no_download() {
        let hash = format!("\"sha256:{}\"", "ab".repeat(32));
        let json = answer(&asset("rts-core-engine-0.6.0-0a05b33-linux-x64.tar.gz", ORIGIN, &hash));
        assert_eq!(parse(json.as_bytes(), Some("-macos.zip"), ORIGIN).unwrap().download, None);
    }

    #[test]
    fn a_download_needs_a_hash_and_our_address() {
        let name = "rts-core-engine-0.6.0-0a05b33-linux-x64.tar.gz";
        for bad in ["null", "\"\"", "\"md5:00\"", "\"sha256:12\""] {
            assert!(parse(answer(&asset(name, ORIGIN, bad)).as_bytes(), Some("-linux-x64.tar.gz"), ORIGIN).unwrap_err().contains("SHA-256"), "{bad}");
        }
        let hash = format!("\"sha256:{}\"", "ab".repeat(32));
        let elsewhere = answer(&asset(name, "https://example.com/", &hash));
        assert_eq!(parse(elsewhere.as_bytes(), Some("-linux-x64.tar.gz"), ORIGIN).unwrap().download, None);
        assert!(parse(b"{\"message\":\"Not Found\"}", None, ORIGIN).is_err());
    }

    #[test]
    fn notes_are_what_players_care_about() {
        let body = "## What's Changed\n* fix: the opening zoom lands on the commander on high ground; bump version to 0.5.8 by @ThomasMonkman in https://github.com/x/pull/394\n* develop -> main by @ThomasMonkman in https://github.com/x/pull/395\n* chore: bump version to 0.5.7 by @a in https://x\n* feat: water by @b in https://x\n\n**Full Changelog**: https://x";
        assert_eq!(notes(body), ["Fixed: the opening zoom lands on the commander on high ground", "New: water"]);
        assert_eq!(notes("- docs: how to\n- Sonar: louder\n* perf: quicker"), ["Sonar: louder", "Faster: quicker"]);
        assert!(notes("").is_empty());
    }

    /// GitHub's real answer (network): every system's download is found in
    /// it. `cargo test reads_the_real_release -- --ignored`.
    #[test]
    #[ignore]
    fn reads_the_real_release() {
        const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
        let url = REPOSITORY.replace("https://github.com/", "https://api.github.com/repos/") + "/releases/latest";
        let json = crate::net::vault::fetch(&url, "GitHub", |_, _| {}).unwrap();
        for (os, arch) in [("windows", "x86_64"), ("windows", "aarch64"), ("linux", "x86_64"), ("linux", "aarch64")] {
            let release = parse(&json, suffix_for(os, arch), &format!("{REPOSITORY}/releases/download/")).unwrap();
            assert!(release.download.is_some_and(|d| d.size > 10_000_000), "{os} {arch}");
        }
    }

    #[test]
    fn prereleases_are_older_than_their_release() {
        assert!(Version::parse("0.6.0-rc1").unwrap() < Version::new(0, 6, 0));
        assert!(Version::new(0, 10, 0) > Version::new(0, 9, 9));
    }

    /// The policy this version ships: readable, and it doesn't shut out the
    /// version it ships with (nobody could update out of that).
    #[test]
    fn the_shipped_policy_allows_the_shipped_version() {
        let policy = parse_policy(include_bytes!("../../dev/package/update-policy.json")).unwrap();
        assert!(policy.minimum_online <= current(), "minimum_online {} is above this version, {}", policy.minimum_online, current());
        assert!(parse_policy(b"{\"minimum_online\":\"soon\"}").is_err());
        assert!(parse_policy(b"{}").is_err());
    }
}
