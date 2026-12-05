//! What an engine binary can do, read from the binary itself (as the launcher's runtime/caps.rs):
//! a folder copied in by hand or an older engine carries no manifest entry, but its code is there.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// The engine's --shardx-proxy-tls-floor: an engine with it checks a proxy's certificate against
/// the ShardX proxy roots; an older one (158.0.8127.36 and before) checks it against the system
/// roots and refuses ours (ERR_PROXY_CERTIFICATE_INVALID). Never change it.
pub const PROXY_TLS_MARKER: &[u8] = b"shardx-proxy-tls-floor";

/// Whether an http:// proxy may go to the engine at `bin` as https://. Unknown (no engine,
/// unreadable) counts as an older engine.
pub fn checks_proxy_roots(bin: &Path) -> bool {
    has_marker(bin, PROXY_TLS_MARKER)
}

type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;

/// `marker` in every file the engine may run its code from. One read per engine version: the
/// answer is kept against the size and mtime of every file that was read.
pub fn has_marker(bin: &Path, marker: &[u8]) -> bool {
    static SEEN: OnceLock<Mutex<HashMap<(PathBuf, Vec<u8>), (Stamp, bool)>>> = OnceLock::new();
    let files = code_files(bin);
    let stamp: Stamp = files
        .iter()
        .filter_map(|f| {
            let m = std::fs::metadata(f).ok()?;
            Some((f.clone(), m.len(), m.modified().ok()))
        })
        .collect();
    // Held through the read, so launches started together read the engine once.
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let key = (bin.to_path_buf(), marker.to_vec());
    if let Some((s, found)) = seen.get(&key) {
        if *s == stamp {
            return *found;
        }
    }
    // Every copy the stub might load must have it: a stale one without it may be the one in use.
    let found = !files.is_empty() && files.iter().all(|f| file_contains(f, marker, 8 << 20).unwrap_or(false));
    seen.insert(key, (stamp, found));
    found
}

/// Every file the engine may run its code from: each version of the macOS framework named after
/// the stub, each Windows chrome.dll beside chrome.exe or in a version folder, else `bin`.
fn code_files(bin: &Path) -> Vec<PathBuf> {
    let dir = bin.parent().unwrap_or(Path::new(""));
    if let (Some(contents), Some(stub)) = (dir.parent().filter(|_| dir.file_name().is_some_and(|n| n == "MacOS")), bin.file_name()) {
        let name = format!("{} Framework", stub.to_string_lossy());
        let fw = contents.join("Frameworks").join(format!("{name}.framework"));
        let mut out: Vec<PathBuf> = subdirs(&fw.join("Versions")).into_iter().map(|v| v.join(&name)).collect();
        if out.is_empty() {
            out.push(fw.join(&name));
        }
        out.retain(|p| p.is_file());
        if !out.is_empty() {
            return out;
        }
    }
    let mut out: Vec<PathBuf> = std::iter::once(dir.join("chrome.dll"))
        .chain(subdirs(dir).into_iter().map(|sub| sub.join("chrome.dll")))
        .filter(|p| p.is_file())
        .collect();
    if out.is_empty() && bin.is_file() {
        out.push(bin.to_path_buf());
    }
    out
}

/// Real subfolders only: a symlink such as the framework's Versions/Current is not followed.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    v.sort();
    v
}

/// Streams the file, so a 300 MB engine never sits in memory at once.
fn file_contains(path: &Path, needle: &[u8], chunk: usize) -> std::io::Result<bool> {
    if needle.is_empty() {
        return Ok(true);
    }
    let mut f = File::open(path)?;
    let keep = needle.len() - 1;
    let chunk = chunk.max(needle.len());
    let mut buf = vec![0u8; chunk + keep];
    let mut have = 0;
    loop {
        let n = f.read(&mut buf[have..have + chunk])?;
        if n == 0 {
            return Ok(false);
        }
        let end = have + n;
        if buf[..end].windows(needle.len()).any(|w| w == needle) {
            return Ok(true);
        }
        // The tail that could still start a match carries over to the next read.
        let k = keep.min(end);
        buf.copy_within(end - k..end, 0);
        have = k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> Scratch {
        let d = std::env::temp_dir().join(format!("shardx-sdk-caps-{name}-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }

    fn code(marker: bool) -> Vec<u8> {
        let mut v = vec![0x5a_u8; 4096];
        v.extend_from_slice(if marker { PROXY_TLS_MARKER } else { b"shardx-engine:load-extension-past-gates" });
        v.extend_from_slice(&[0u8; 512]);
        v
    }

    fn write(p: &Path, bytes: &[u8]) -> PathBuf {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
        p.to_path_buf()
    }

    #[test]
    fn a_single_binary_engine_is_read_whole_and_none_counts_as_older() {
        let d = scratch("linux");
        assert!(checks_proxy_roots(&write(&d.0.join("new/chrome"), &code(true))));
        assert!(!checks_proxy_roots(&write(&d.0.join("old/chrome"), &code(false))));
        assert!(!checks_proxy_roots(&d.0.join("none/chrome")));
    }

    #[test]
    fn a_mac_engine_is_read_in_its_framework_not_its_stub() {
        let d = scratch("mac");
        let app = d.0.join("ShardX.app/Contents");
        let stub = write(&app.join("MacOS/ShardX"), &code(true)); // the stub itself proves nothing
        let fw = app.join("Frameworks/ShardX Framework.framework");
        write(&fw.join("Versions/158.0.8127.36/ShardX Framework"), &code(false));
        write(&app.join("Frameworks/Other.framework/Versions/A/Other"), &code(true));
        assert!(!checks_proxy_roots(&stub));
        let mut newer = code(true);
        newer.extend_from_slice(b"tail");
        write(&fw.join("Versions/158.0.8127.36/ShardX Framework"), &newer);
        assert!(checks_proxy_roots(&stub), "a new framework over the old one is read again");
        write(&fw.join("Versions/157.0.1/ShardX Framework"), &code(false));
        assert!(!checks_proxy_roots(&stub), "a second version without it may be the one in use");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("158.0.8127.36", fw.join("Versions/Current")).unwrap();
            std::fs::remove_dir_all(fw.join("Versions/157.0.1")).unwrap();
            assert!(checks_proxy_roots(&stub), "Versions/Current is not followed");
        }
    }

    #[test]
    fn a_windows_engine_is_read_in_chrome_dll_beside_or_in_its_version_folder() {
        let d = scratch("win");
        let exe = write(&d.0.join("flat/chrome.exe"), &code(false));
        write(&d.0.join("flat/chrome.dll"), &code(true));
        assert!(checks_proxy_roots(&exe));
        let exe = write(&d.0.join("versioned/chrome.exe"), &code(true));
        write(&d.0.join("versioned/158.0.8127.36/chrome.dll"), &code(false));
        assert!(!checks_proxy_roots(&exe));
    }

    #[test]
    fn the_marker_across_a_read_boundary_is_found() {
        let d = scratch("chunks");
        for cut in 1..PROXY_TLS_MARKER.len() {
            let mut data = vec![b'x'; 64 - cut];
            data.extend_from_slice(PROXY_TLS_MARKER);
            data.extend_from_slice(&[b'y'; 10]);
            assert!(file_contains(&write(&d.0.join(format!("b{cut}")), &data), PROXY_TLS_MARKER, 64).unwrap(), "{cut}");
        }
        assert!(!file_contains(&write(&d.0.join("no"), &[b'x'; 300]), PROXY_TLS_MARKER, 64).unwrap());
    }
}
