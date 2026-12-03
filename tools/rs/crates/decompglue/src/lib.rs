//! Shared helpers for the decomp glue tools.
use std::path::{Path, PathBuf};

/// Python text mode read: `\r\n` and lone `\r` become `\n`; invalid UTF-8 becomes U+FFFD.
pub fn read_text(p: &Path) -> String {
    let b = std::fs::read(p).unwrap_or_else(|e| fail(&format!("cannot read {}: {}", p.display(), e)));
    String::from_utf8_lossy(&b).replace("\r\n", "\n").replace('\r', "\n")
}

pub fn fail(msg: &str) -> ! {
    eprintln!("{}", msg);
    std::process::exit(1)
}

/// runtime/decomp of the repository: found from the working directory upward, else from this crate's location.
pub fn decomp_dir() -> PathBuf {
    let mut p = std::env::current_dir().unwrap_or_default();
    loop {
        let d = p.join("runtime").join("decomp");
        if d.join("leaves.def").exists() {
            return d;
        }
        if !p.pop() {
            break;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../runtime/decomp")
}

/// Addresses of every `[SCGNVD]?LEAF(owner, <hex>,` row of a manifest text, in order. Python pattern
/// `(?<!O)[SCGNVD]?LEAF\(\w+, ([0-9a-f]+),`: the lookbehind refuses a match that would start right after an `O`.
pub fn leaf_addresses(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let pat = b"LEAF(";
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = b[from..].windows(pat.len()).position(|w| w == pat) {
        let i = from + p;
        let mut next = i + pat.len();
        if i == 0 || b[i - 1] != b'O' {
            let mut j = i + pat.len();
            let st = j;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if j > st && b[j..].starts_with(b", ") {
                let hs = j + 2;
                let mut k = hs;
                while k < b.len() && matches!(b[k], b'0'..=b'9' | b'a'..=b'f') {
                    k += 1;
                }
                if k > hs && k < b.len() && b[k] == b',' {
                    out.push(text[hs..k].to_string());
                    next = k;
                }
            }
        }
        from = next;
    }
    out
}
