//! Downloads with a pinned SHA-256 (using `curl`).
//!
//! Downloads are cached: [`fetch`] reuses a file whose checksum matches, so a
//! pinned archive is only transferred once (see `cache_dir` in `main.rs`).

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;

use sha2::{Digest, Sha256};

/// Makes sure `dest` holds the file from `url` with the given SHA-256.
/// A cached file with the right checksum is reused; otherwise the file is
/// downloaded again. A download with a wrong checksum is deleted.
pub fn fetch(url: &str, sha256: &str, dest: &Path) -> Result<(), String> {
    if dest.exists() {
        if sha256_hex(dest)? == sha256 {
            println!("using cached {}", dest.display());
            return Ok(());
        }
        eprintln!(
            "cached {} has a wrong checksum, downloading again",
            dest.display()
        );
        fs::remove_file(dest).map_err(|e| format!("cannot remove {}: {e}", dest.display()))?;
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }

    let mut partial = dest.as_os_str().to_owned();
    partial.push(".part");
    let partial = Path::new(&partial);
    println!("downloading {url}");
    let status = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--retry",
            "3",
            "--retry-delay",
            "5",
            // A short connect timeout and overall limit: an unreachable host
            // must fail the job quickly instead of hanging for minutes.
            "--connect-timeout",
            "20",
            "--max-time",
            "300",
        ])
        .arg("--output")
        .arg(partial)
        .arg(url)
        .status()
        .map_err(|e| {
            format!(
                "cannot run curl ({e}). Install curl, or download {url} to {} by hand",
                dest.display()
            )
        })?;
    if !status.success() {
        let _ = fs::remove_file(partial);
        return Err(format!(
            "curl failed to download {url} ({status}).\n\
             Download the file by hand to {} if the network is unavailable \
             (its SHA-256 must be {sha256})",
            dest.display()
        ));
    }

    let actual = sha256_hex(partial)?;
    if actual != sha256 {
        let _ = fs::remove_file(partial);
        return Err(format!(
            "checksum mismatch for {url}: expected {sha256}, got {actual}"
        ));
    }
    fs::rename(partial, dest).map_err(|e| format!("cannot move download into place: {e}"))
}

/// The SHA-256 of a file, in lowercase hex.
pub fn sha256_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// A directory of its own per test, so the tests can run in parallel.
    fn test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hashes_files() {
        let dir = test_dir("sha");
        let path = dir.join("abc");
        fs::write(&path, "abc").unwrap();
        let hash = sha256_hex(&path).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(hash, SHA_ABC);
    }

    #[test]
    fn reuses_a_cached_file_without_downloading() {
        let dir = test_dir("cached");
        let path = dir.join("archive");
        fs::write(&path, "abc").unwrap();
        // Unreachable, but `fetch` must not even try: the cache already matches.
        fetch("file:///nonexistent/xtask-test", SHA_ABC, &path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "abc");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drops_a_cached_file_with_a_wrong_checksum() {
        let dir = test_dir("stale");
        let path = dir.join("archive");
        fs::write(&path, "not the pinned file").unwrap();
        // The stale file is removed before the download, and a failed download
        // leaves no `.part` file behind.
        assert!(fetch("file:///nonexistent/xtask-test", SHA_ABC, &path).is_err());
        assert!(!path.exists());
        assert!(!dir.join("archive.part").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
