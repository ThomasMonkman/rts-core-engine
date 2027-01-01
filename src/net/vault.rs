//! Downloads from FAF's content server (`content.faforever.com`), shared by
//! the lobby's map and mod downloads ([`super::map_download`],
//! [`super::mod_download`]): the HTTP fetch with its size limit, the safe
//! unpacking of a zip into the vault, and each run's download table.
//!
//! The content server needs no login, unlike FAF's API. A zip is unpacked
//! into a hidden folder beside its destination first, then renamed, so a
//! broken download never leaves half a map or mod for FAF's init file to
//! mount next run; paths that would leave the folder are refused.
//!
//! Nothing here reaches the sim: what's downloaded is read like any other
//! file, before a launch.

use std::collections::BTreeMap;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The largest download accepted (the vault's biggest maps are ~300 MB).
const MAX_DOWNLOAD: u64 = 1 << 30;
/// The most a download may unpack to.
const MAX_UNPACKED: u64 = 4 << 30;

/// How a download is going.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Downloading { received: u64, total: Option<u64> },
    Done,
    Failed(String),
}

/// Why a fetch failed.
#[derive(Clone, Debug, PartialEq)]
pub enum FetchError {
    /// The server has no such file (404): another name may be tried.
    NotFound,
    Failed(String),
}

/// Where a kind of download comes from: `default` (the content server's
/// folder, ending in `/`), or the environment variable `env` (a mirror, or
/// a local server in tests).
pub fn base_url(default: &str, env: &str) -> String {
    std::env::var(env).ok().filter(|u| !u.is_empty()).map_or_else(|| default.to_owned(), |u| format!("{}/", u.trim_end_matches('/')))
}

/// One kind of download's runs this process, by key (a map's folder, a
/// mod's uid), and the vault folder they go in. A failed one isn't retried
/// unless it is forgotten first ([`Self::forget_failed`]).
pub struct Downloads {
    dir: Mutex<Option<PathBuf>>,
    runs: Mutex<BTreeMap<String, Status>>,
}

impl Downloads {
    pub const fn new() -> Self {
        Self { dir: Mutex::new(None), runs: Mutex::new(BTreeMap::new()) }
    }

    /// Sets the vault folder downloads go in.
    pub fn set_dir(&self, dir: PathBuf) {
        *self.dir.lock().unwrap() = Some(dir);
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.dir.lock().unwrap().clone()
    }

    /// How `key`'s download is going; `None` if it hasn't started.
    pub fn status(&self, key: &str) -> Option<Status> {
        self.runs.lock().unwrap().get(key).cloned()
    }

    pub fn set(&self, key: &str, status: Status) {
        self.runs.lock().unwrap().insert(key.to_owned(), status);
    }

    /// Forgets `key`'s download if it failed, so [`Self::start`] tries again.
    pub fn forget_failed(&self, key: &str) {
        let mut runs = self.runs.lock().unwrap();
        if matches!(runs.get(key), Some(Status::Failed(_))) {
            runs.remove(key);
        }
    }

    /// Runs `job` on a thread named `thread` as `key`'s download, unless
    /// one has started already this run; returns how it is going. `job`
    /// reports progress through [`Self::set`]; its result is the final
    /// status.
    pub fn start(&'static self, key: &str, thread: &str, job: impl FnOnce() -> Result<(), String> + Send + 'static) -> Status {
        let mut runs = self.runs.lock().unwrap();
        if let Some(status) = runs.get(key) {
            return status.clone();
        }
        let status = Status::Downloading { received: 0, total: None };
        runs.insert(key.to_owned(), status.clone());
        drop(runs);
        let thread_key = key.to_owned();
        let spawned = std::thread::Builder::new().name(thread.into()).spawn(move || {
            let status = match job() {
                Ok(()) => Status::Done,
                Err(reason) => Status::Failed(reason),
            };
            self.set(&thread_key, status);
        });
        if let Err(e) = spawned {
            let status = Status::Failed(format!("couldn't start the download: {e}"));
            self.set(key, status.clone());
            return status;
        }
        status
    }
}

/// An error with its whole `source()` chain: reqwest's own message alone
/// ("builder error") says nothing.
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// The HTTP client. A failure to build it (reqwest's bare "builder error")
/// is logged with its whole cause chain.
fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("rts-core-engine/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| {
            let chain = error_chain(&e);
            tracing::error!(error = %chain, "vault download: couldn't build the HTTP client");
            format!("couldn't build the HTTP client: {chain}")
        })
}

/// Fetches `url` whole, calling `progress(received, total)` as it comes.
/// `vault` names the server in errors ("FAF's map vault").
pub fn fetch(url: &str, vault: &str, mut progress: impl FnMut(u64, Option<u64>)) -> Result<Vec<u8>, FetchError> {
    let failed = |text: String| FetchError::Failed(text);
    // reqwest is built (for iroh) without a TLS crypto provider of its own:
    // use ring's, as iroh does. rustls deprecates it only for lacking a
    // post-quantum key exchange, which a public download doesn't need.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| failed(e.to_string()))?;
    runtime.block_on(async {
        let client = http_client().map_err(failed)?;
        let mut response = client.get(url).send().await.map_err(|e| failed(format!("couldn't reach {vault}: {}", error_chain(&e))))?;
        match response.status() {
            s if s.is_success() => {}
            reqwest::StatusCode::NOT_FOUND => return Err(FetchError::NotFound),
            s => return Err(failed(format!("{vault} answered {s}"))),
        }
        let total = response.content_length();
        if total.is_some_and(|t| t > MAX_DOWNLOAD) {
            return Err(failed(format!("it's too big ({} MB)", total.unwrap_or(0) >> 20)));
        }
        let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(format!("the download broke off: {}", error_chain(&e))))? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > MAX_DOWNLOAD {
                return Err(failed("it's too big".to_owned()));
            }
            progress(bytes.len() as u64, total);
        }
        Ok(bytes)
    })
}

/// Whether `url` is there, without fetching it (a `HEAD` request). `vault`
/// names the server in errors, as for [`fetch`].
pub fn exists(url: &str, vault: &str) -> Result<bool, String> {
    // As in `fetch`.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let response = http_client()?.head(url).send().await.map_err(|e| format!("couldn't reach {vault}: {}", error_chain(&e)))?;
        match response.status() {
            s if s.is_success() => Ok(true),
            reqwest::StatusCode::NOT_FOUND => Ok(false),
            s => Err(format!("{vault} answered {s}")),
        }
    })
}

/// The one folder every entry of a zip is in (a vault mod's zip holds its
/// folder, `InstantAssist/...`), as the zip spells it.
pub fn top_folder(zip: &[u8]) -> io::Result<String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(io::Error::other)?;
    let mut top: Option<String> = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(io::Error::other)?;
        let Some(path) = entry.enclosed_name() else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsafe path in the zip: {}", String::from_utf8_lossy(entry.name_raw()))));
        };
        let mut parts = path.components();
        let first = parts.next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        // A file at the top isn't in a folder.
        if first.is_empty() || (parts.next().is_none() && !entry.is_dir()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the zip's files aren't in one folder"));
        }
        match &top {
            Some(t) if !t.eq_ignore_ascii_case(&first) => return Err(io::Error::new(io::ErrorKind::InvalidData, "the zip's files aren't in one folder")),
            Some(_) => {}
            None => top = Some(first),
        }
    }
    top.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the zip is empty"))
}

/// Unpacks a vault zip (its files in a `<folder>/` folder) into
/// `dir/<folder>`: first into a hidden folder beside it, then renamed, so a
/// broken download never leaves half a map or mod that FAF's init file
/// would mount next time.
pub fn unpack(zip: &[u8], dir: &Path, folder: &str) -> io::Result<PathBuf> {
    let partial = unpack_partial(zip, dir, folder, folder)?;
    let dest = dir.join(folder);
    if let Err(e) = std::fs::rename(&partial, &dest) {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(e);
    }
    Ok(dest)
}

/// [`unpack`]'s first half: unpacks into the hidden `dir/.<folder>.download`,
/// without the zip's own top folder `strip`, and returns it, for the caller
/// to check and move into place (after moving an older copy out of the way:
/// `net::mod_download`). Nothing is left on failure.
pub fn unpack_partial(zip: &[u8], dir: &Path, folder: &str, strip: &str) -> io::Result<PathBuf> {
    let partial = dir.join(format!(".{folder}.download"));
    fill(zip, &partial, strip).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&partial);
    })?;
    Ok(partial)
}

/// Unpacks `zip` into the folder `partial` (made afresh), stripping a leading
/// `strip/` component when present.
fn fill(zip: &[u8], partial: &Path, strip: &str) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(io::Error::other)?;
    if partial.exists() {
        std::fs::remove_dir_all(partial)?;
    }
    std::fs::create_dir_all(partial)?;
    let mut unpacked = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(io::Error::other)?;
        let Some(path) = entry.enclosed_name() else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsafe path in the zip: {}", String::from_utf8_lossy(entry.name_raw()))));
        };
        // The zip's own folder is `dest` itself.
        let mut parts = path.components();
        let inside = match parts.next() {
            Some(first) if first.as_os_str().to_string_lossy().eq_ignore_ascii_case(strip) => parts.as_path().to_path_buf(),
            _ => path.clone(),
        };
        if inside.as_os_str().is_empty() {
            continue;
        }
        let out = partial.join(&inside);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(&out)?;
        let copied = io::copy(&mut (&mut entry).take(MAX_UNPACKED - unpacked + 1), &mut file)?;
        unpacked += copied;
        if unpacked > MAX_UNPACKED {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "it unpacks to more than 4 GB"));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    #[derive(Debug)]
    struct Layer(&'static str, Option<Box<dyn std::error::Error>>);
    impl std::fmt::Display for Layer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for Layer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref()
        }
    }

    #[test]
    fn error_chain_names_every_cause() {
        let e = Layer("builder error", Some(Box::new(Layer("middle", Some(Box::new(Layer("root cause", None)))))));
        assert_eq!(error_chain(&e), "builder error: middle: root cause");
        assert_eq!(error_chain(&Layer("alone", None)), "alone");
        // A cause the message already repeats is not said twice.
        let e = Layer("failed: refused", Some(Box::new(Layer("refused", None))));
        assert_eq!(error_chain(&e), "failed: refused");
    }

    pub(crate) fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in files {
            out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            out.write_all(bytes).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vault_download_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A one-thread HTTP server on localhost for `requests` requests:
    /// `files` by path (`/mods/x.zip`), 404 for anything else. Returns its
    /// address (`http://127.0.0.1:port`).
    pub(crate) fn serve(files: Vec<(String, Vec<u8>)>, requests: usize) -> String {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(requests) {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    continue;
                }
                // The rest of the head.
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let path = request.split_whitespace().nth(1).unwrap_or("");
                match files.iter().find(|(p, _)| p == path) {
                    Some((_, body)) => {
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(body);
                    }
                    None => {
                        let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn fetches_from_a_server_and_tells_a_missing_file() {
        let zip = zip_of(&[("m/a.lua", b"x")]);
        let url = serve(vec![("/maps/m.zip".into(), zip.clone())], 2);
        let mut seen = 0;
        assert_eq!(fetch(&format!("{url}/maps/m.zip"), "FAF's map vault", |r, t| {
            seen = r;
            assert_eq!(t, Some(zip.len() as u64));
        }), Ok(zip.clone()));
        assert_eq!(seen, zip.len() as u64);
        assert_eq!(fetch(&format!("{url}/maps/none.zip"), "FAF's map vault", |_, _| {}), Err(FetchError::NotFound));
    }

    #[test]
    fn asks_whether_a_file_is_there() {
        let url = serve(vec![("/maps/m.zip".into(), b"zip".to_vec())], 2);
        assert_eq!(exists(&format!("{url}/maps/m.zip"), "FAF's map vault"), Ok(true));
        assert_eq!(exists(&format!("{url}/maps/none.zip"), "FAF's map vault"), Ok(false));
        assert!(exists("http://127.0.0.1:1/m.zip", "FAF's map vault").unwrap_err().starts_with("couldn't reach FAF's map vault"));
    }

    /// Only a failed download is forgotten.
    #[test]
    fn a_failed_download_can_be_tried_again() {
        static RUNS: Downloads = Downloads::new();
        RUNS.set("done", Status::Done);
        RUNS.set("failed", Status::Failed("no".into()));
        RUNS.forget_failed("done");
        RUNS.forget_failed("failed");
        RUNS.forget_failed("never");
        assert_eq!((RUNS.status("done"), RUNS.status("failed")), (Some(Status::Done), None));
    }

    #[test]
    fn top_folder_is_the_one_folder() {
        assert_eq!(top_folder(&zip_of(&[("InstantAssist/mod_info.lua", b"x"), ("InstantAssist/a/b.lua", b"y")])).unwrap(), "InstantAssist");
        assert!(top_folder(&zip_of(&[("a/mod_info.lua", b"x"), ("b/c.lua", b"y")])).is_err());
        assert!(top_folder(&zip_of(&[("mod_info.lua", b"x")])).is_err());
        assert!(top_folder(&zip_of(&[("../evil/x.lua", b"x")])).is_err());
        assert!(top_folder(&zip_of(&[])).is_err());
    }
}
