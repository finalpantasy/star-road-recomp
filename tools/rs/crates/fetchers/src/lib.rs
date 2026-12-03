//! Shared helpers for the fetchers: sha256, download through the system curl, safe zip extraction.
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn sha256_bytes(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{:02x}", x)).collect()
}

pub fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|x| format!("{:02x}", x)).collect())
}

/// Download `url` to `dst` with the Windows system `curl.exe` (follows redirects, fails on HTTP errors).
pub fn download(url: &str, dst: &Path) -> Result<(), String> {
    let st = Command::new("curl")
        .args(["--location", "--fail", "--silent", "--show-error", "--connect-timeout", "120", "--max-time", "1800", "--output"])
        .arg(dst)
        .arg(url)
        .status()
        .map_err(|e| format!("cannot run curl: {}", e))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("download failed: {}", url))
    }
}

/// Extract a zip into `dest`; any entry that would leave `dest` is an error.
pub fn unzip(archive: &Path, dest: &Path) -> Result<(), String> {
    let f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| e.to_string())?;
        let rel: PathBuf = e.enclosed_name().ok_or_else(|| format!("unsafe path in archive: {}", e.name()))?;
        let out = dest.join(rel);
        if e.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut o = std::fs::File::create(&out).map_err(|e| e.to_string())?;
            std::io::copy(&mut e, &mut o).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
