//! Port of runtime/decomp/wrap_chunk.py: wrap_chunk CHUNK.c MANIFEST DESTINATION.
//! Keeps direct calls and registration on the public symbol and renames only the body to `_lifted`.
//! The destination is left alone (mtime kept) when its text already equals the result. Python on Windows
//! writes CRLF (text mode); this tool writes LF, and an existing CRLF file with the same text counts as unchanged.
use decompglue::fail;
use regex::Regex;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() != 3 {
        fail("usage: wrap_chunk CHUNK.c MANIFEST DESTINATION");
    }
    let chunk_path = std::path::Path::new(&a[0]);
    let chunk = chunk_path.file_stem().unwrap().to_string_lossy().into_owned();
    let norm = |b: Vec<u8>| -> Vec<u8> {
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\r' {
                out.push(b'\n');
                if i + 1 < b.len() && b[i + 1] == b'\n' {
                    i += 1;
                }
            } else {
                out.push(b[i]);
            }
            i += 1;
        }
        out
    };
    let mut source = norm(std::fs::read(&a[0]).unwrap_or_else(|e| fail(&format!("cannot read {}: {}", a[0], e))));
    let manifest = String::from_utf8_lossy(&norm(std::fs::read(&a[1]).unwrap_or_else(|e| fail(&format!("cannot read {}: {}", a[1], e))))).into_owned();
    let row_re = Regex::new(r"^[SCGNVDPEQO]?LEAF\((main_[0-9]+), ([0-9a-f]+)(?:, \w+)*\)$").unwrap();
    for row in manifest.lines() {
        let Some(c) = row_re.captures(row) else { fail(&format!("AttributeError: manifest row does not match: {:?}", row)) };
        if &c[1] != chunk.as_str() {
            continue;
        }
        let symbol = format!("f_{}", &c[2]);
        let declaration = format!("void {}(Ctx *restrict c)", symbol);
        let definition = format!("{} {{", declaration);
        let n = count(&source, definition.as_bytes());
        if n != 1 {
            fail(&format!("ValueError: expected one definition of {} in this lifted chunk", symbol));
        }
        let renamed = definition.replace(&symbol, &format!("{}_lifted", symbol));
        source = replace(&source, definition.as_bytes(), format!("{};\n{}", declaration, renamed).as_bytes());
    }
    let dest = std::path::Path::new(&a[2]);
    if dest.exists() {
        if let Ok(old) = std::fs::read(dest) {
            if norm(old) == source {
                return;
            }
        }
    }
    std::fs::write(dest, &source).unwrap_or_else(|e| fail(&format!("cannot write {}: {}", a[2], e)));
}

fn count(h: &[u8], n: &[u8]) -> usize {
    memchr::memmem::find_iter(h, n).count()
}

fn replace(h: &[u8], n: &[u8], r: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(h.len() + r.len());
    let mut last = 0;
    for i in memchr::memmem::find_iter(h, n) {
        out.extend_from_slice(&h[last..i]);
        out.extend_from_slice(r);
        last = i + n.len();
    }
    out.extend_from_slice(&h[last..]);
    out
}
