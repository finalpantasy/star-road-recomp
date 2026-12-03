//! Bulk generator for exact trivial-function ports, a port of tools/decompgen/generate.py (D-015).
//! Same command line; output (gen.rs, gen.def, gen.index.tsv, gen.report.txt) is byte-identical to the Python.

mod dec;
mod patterns;

use patterns::{Spec, FAMILIES};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const BASE: u64 = 0x7100000000;
const CHUNK: usize = 400;
const MAX_INSNS: usize = 5;
const WORK: &str = r"A:\AI\Recomps\smrpg-work";

struct Found {
    pc: u64,
    chunk: usize,
    spec: Spec,
}

fn load_text(img_dir: &Path) -> Vec<u32> {
    let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(img_dir.join("main.json")).expect("main.json")).expect("json");
    let ts = meta["text_size"].as_u64().expect("text_size") as usize;
    let img = std::fs::read(img_dir.join("main.img")).expect("main.img");
    img[..ts].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// inventory.load("main"): one row per start, the longest end wins, sorted by start.
fn load_inv(path: &Path) -> Vec<(u64, u64)> {
    let text = std::fs::read_to_string(path).expect("inventory");
    let mut best: HashMap<u64, u64> = HashMap::new();
    for ln in text.lines() {
        let mut p = ln.split('\t');
        let (s, e) = (p.next().unwrap(), p.next().unwrap());
        let (s, e) = (u64::from_str_radix(s, 16).unwrap(), u64::from_str_radix(e, 16).unwrap());
        let ent = best.entry(s).or_insert(e);
        if e > *ent {
            *ent = e;
        }
    }
    let mut v: Vec<(u64, u64)> = best.into_iter().collect();
    v.sort();
    v
}

fn call_sites(words: &[u32], starts: &HashSet<u64>) -> HashMap<u64, u32> {
    let mut counts: HashMap<u64, u32> = HashMap::new();
    for (i, &w) in words.iter().enumerate() {
        let top = w >> 26;
        if top == 0x25 || top == 0x05 {
            let mut off = (w & 0x3FF_FFFF) as i64;
            if off & 0x200_0000 != 0 {
                off -= 0x400_0000;
            }
            let t = BASE.wrapping_add((((i as i64) + off) << 2) as u64);
            if starts.contains(&t) && t != BASE + ((i as u64) << 2) {
                *counts.entry(t).or_insert(0) += 1;
            }
        }
    }
    counts
}

fn method_names(path: &Path) -> HashMap<u64, String> {
    let mut names: HashMap<u64, String> = HashMap::new();
    let mut shared: HashMap<u64, u32> = HashMap::new();
    let Ok(bytes) = std::fs::read(path) else { return names };
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split('\n');
    let header: Vec<&str> = lines.next().unwrap_or("").trim_end_matches('\r').split('\t').collect();
    let col = |n: &str| header.iter().position(|h| *h == n).expect("column");
    let (c_rva, c_type, c_name) = (col("rva"), col("type"), col("name"));
    for line in lines {
        let line = line.trim_end_matches('\r');
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() <= c_rva || p[c_rva].is_empty() {
            continue;
        }
        let r = p[c_rva].trim_start_matches("0x");
        let addr = BASE + u64::from_str_radix(r, 16).unwrap();
        *shared.entry(addr).or_insert(0) += 1;
        names.entry(addr).or_insert_with(|| format!("{}.{}", p[c_type], p[c_name]));
    }
    names
        .into_iter()
        .map(|(a, n)| {
            let k = shared[&a];
            if k == 1 { (a, n) } else { (a, format!("{} (+{} shared)", n, k - 1)) }
        })
        .collect()
}

fn scan(img_dir: &Path, inv_path: &Path) -> (Vec<u32>, Vec<Found>, HashSet<u64>) {
    let words = load_text(img_dir);
    let rows = load_inv(inv_path);
    let mut found = Vec::new();
    for (index, &(s, e)) in rows.iter().enumerate() {
        let len = e.wrapping_sub(s);
        let count = (len / 4) as usize;
        if e < s || !(1..=MAX_INSNS).contains(&count) || len % 4 != 0 {
            continue;
        }
        let pc = BASE + s;
        let mut insns = Vec::with_capacity(count);
        for k in 0..count {
            match dec::decode(words[(s / 4) as usize + k], pc + 4 * k as u64) {
                Ok(i) => insns.push(i),
                Err(()) => break,
            }
        }
        if insns.len() != count {
            continue;
        }
        if let Some(spec) = patterns::matches(&insns, pc) {
            found.push(Found { pc, chunk: index / CHUNK, spec });
        }
    }
    let starts = rows.iter().map(|&(s, _)| BASE + s).collect();
    (words, found, starts)
}

/// Chunks keep their `most_common` order: count descending, ties by first insertion (Counter.most_common).
fn pick<'a>(found: Vec<&'a Found>, sites: &HashMap<u64, u32>, limit: usize, max_chunks: usize) -> Vec<&'a Found> {
    let site = |f: &Found| *sites.get(&f.pc).unwrap_or(&0);
    let mut found = found;
    if max_chunks > 0 {
        let mut by: Vec<&Found> = found.clone();
        by.sort_by_key(|f| std::cmp::Reverse(site(f)));
        let mut order: Vec<usize> = Vec::new();
        let mut weight: HashMap<usize, u64> = HashMap::new();
        for f in by.into_iter().take(limit) {
            let e = weight.entry(f.chunk).or_insert_with(|| {
                order.push(f.chunk);
                0
            });
            *e += site(f) as u64 + 1;
        }
        let mut ranked: Vec<usize> = order.clone();
        ranked.sort_by_key(|c| std::cmp::Reverse(weight[c]));
        let keep: HashSet<usize> = ranked.into_iter().take(max_chunks).collect();
        found.retain(|f| keep.contains(&f.chunk));
    }
    found.sort_by_key(|f| (std::cmp::Reverse(site(f)), f.pc));
    found.truncate(limit);
    found
}

fn used(body: &str, name: &str) -> bool {
    let b = body.as_bytes();
    let n = name.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    while i + n.len() <= b.len() {
        if &b[i..i + n.len()] == n && (i == 0 || !word(b[i - 1])) && (i + n.len() == b.len() || !word(b[i + n.len()])) {
            return true;
        }
        i += 1;
    }
    false
}

fn symbol(pc: u64, spec: &Spec) -> String {
    format!("smrpg_g_{}_{:x}", spec.pattern, pc)
}

fn rust_function(pc: u64, spec: &Spec, name: Option<&String>) -> String {
    let sym = symbol(pc, spec);
    let mut params: Vec<String> =
        ["a", "b", "c"].iter().map(|c| if used(&spec.rust_body, c) { format!("{}: u64", c) } else { "_: u64".to_string() }).collect();
    let mut p = params.join(", ");
    if spec.kind == "SLEAF" {
        p.push_str(", delta: u64");
    }
    if spec.kind == "VLEAF" {
        let vlo = if used(&spec.rust_body, "vlo") { "vlo" } else { "_" };
        let delta = if used(&spec.rust_body, "delta") { "delta" } else { "_" };
        write!(p, ", {}: u64, {}: u64", vlo, delta).unwrap();
    }
    params.clear();
    let uns = matches!(spec.kind, "GLEAF" | "NLEAF" | "SLEAF" | "DLEAF") || (spec.kind == "VLEAF" && spec.vkind != 3);
    let note = format!("{} ({} {})", name.map(|s| s.as_str()).unwrap_or("unnamed"), spec.pattern, spec.variant);
    let body = if spec.rust_body.contains('\n') { spec.rust_body.split('\n').collect::<Vec<_>>().join("\n    ") } else { spec.rust_body.clone() };
    format!(
        "/// 0x{:x}: {}\n#[unsafe(no_mangle)]\npub {}extern \"C\" fn {}({}) -> u64 {{\n    {}\n}}\n",
        pc,
        note,
        if uns { "unsafe " } else { "" },
        sym,
        p,
        body
    )
}

fn manifest_row(pc: u64, chunk: usize, spec: &Spec) -> String {
    let sym = symbol(pc, spec);
    let mut head = format!("{}(main_{:04}, {:x}, {}", spec.kind, chunk, pc, sym);
    match spec.kind {
        "GLEAF" | "NLEAF" | "SLEAF" => write!(head, ", {}, {}, {}", spec.base_reg, spec.offset, spec.nbytes).unwrap(),
        "DLEAF" => write!(head, ", {}, {}, {}, {}", spec.base_reg, spec.offset, spec.nbytes, spec.offset2).unwrap(),
        "VLEAF" => write!(head, ", {}, {}, {}, {}, {}, {}", spec.vkind, spec.vreg, spec.base_reg, spec.offset, spec.nbytes, spec.offset2).unwrap(),
        _ => {}
    }
    head.push(')');
    head
}

fn hand_written(path: &Path) -> HashSet<u64> {
    let text = std::fs::read(path).unwrap_or_default();
    let mut out = HashSet::new();
    let pat = b"LEAF(";
    let mut i = 0;
    while let Some(p) = memchr::memmem::find(&text[i..], pat) {
        let mut j = i + p + pat.len();
        let st = j;
        while j < text.len() && (text[j].is_ascii_alphanumeric() || text[j] == b'_') {
            j += 1;
        }
        if j > st && text[j..].starts_with(b", ") {
            let hs = j + 2;
            let mut k = hs;
            while k < text.len() && matches!(text[k], b'0'..=b'9' | b'a'..=b'f') {
                k += 1;
            }
            if k > hs && k < text.len() && text[k] == b',' {
                if let Ok(v) = u64::from_str_radix(std::str::from_utf8(&text[hs..k]).unwrap(), 16) {
                    out.insert(v);
                }
                i = k;
                continue;
            }
        }
        i = i + p + pat.len();
    }
    out
}

/// {chunk: {address: definition count}} for the chunk files that exist.
fn chunk_defs(cdir: &Path, chunks: &HashSet<usize>) -> HashMap<usize, Option<HashMap<u64, u32>>> {
    let list: Vec<usize> = chunks.iter().copied().collect();
    let results = std::sync::Mutex::new(HashMap::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if k >= list.len() {
                    break;
                }
                let c = list[k];
                let path = cdir.join(format!("main_{:04}.c", c));
                let val = std::fs::read(&path).ok().map(|text| {
                    let mut m: HashMap<u64, u32> = HashMap::new();
                    let head = b"void f_";
                    let tail = b"(Ctx *restrict c) {";
                    let mut i = 0;
                    while let Some(p) = memchr::memmem::find(&text[i..], head) {
                        let s = i + p + head.len();
                        let mut e = s;
                        while e < text.len() && matches!(text[e], b'0'..=b'9' | b'a'..=b'f') {
                            e += 1;
                        }
                        if e > s && text[e..].starts_with(tail) {
                            if let Ok(v) = u64::from_str_radix(std::str::from_utf8(&text[s..e]).unwrap(), 16) {
                                *m.entry(v).or_insert(0) += 1;
                            }
                        }
                        i = s;
                    }
                    m
                });
                results.lock().unwrap().insert(c, val);
            });
        }
    });
    results.into_inner().unwrap()
}

fn repo_root() -> PathBuf {
    let mut p = std::env::current_dir().unwrap_or_default();
    loop {
        if p.join("runtime").join("decomp").join("leaves.def").exists() {
            return p;
        }
        if !p.pop() {
            break;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let work = PathBuf::from(WORK);
    let mut out = work.join("decompgen");
    let mut limit: usize = 300;
    let mut max_chunks: usize = 12;
    let mut chunks_range = String::new();
    let mut exclude = String::new();
    let mut stats_only = false;
    let mut leaves = repo_root().join("runtime").join("decomp").join("leaves.def");
    let mut work_dir = work.clone();
    let mut i = 0;
    let val = |i: &mut usize| -> String {
        *i += 1;
        args.get(*i).cloned().unwrap_or_else(|| {
            eprintln!("missing value for {}", args[*i - 1]);
            std::process::exit(2)
        })
    };
    while i < args.len() {
        match args[i].as_str() {
            "--out" => out = PathBuf::from(val(&mut i)),
            "--limit" => limit = val(&mut i).parse().expect("--limit"),
            "--max-chunks" => max_chunks = val(&mut i).parse().expect("--max-chunks"),
            "--chunks" => chunks_range = val(&mut i),
            "--exclude-chunks" => exclude = val(&mut i),
            "--stats-only" => stats_only = true,
            "--leaves" => leaves = PathBuf::from(val(&mut i)),
            "--work" => work_dir = PathBuf::from(val(&mut i)),
            a => {
                eprintln!("unknown argument {}", a);
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let img = work_dir.join("build").join("img");
    let inv = work_dir.join("build").join("inv").join("main.tsv");
    let methods = work_dir.join("analysis").join("il2cpp").join("methods.tsv");
    let cdir = work_dir.join("build").join("c");

    let (words, found, starts) = scan(&img, &inv);
    let sites = call_sites(&words, &starts);
    let names = method_names(&methods);
    let mut totals: HashMap<&str, usize> = HashMap::new();
    let mut variants: HashMap<(&str, &str), usize> = HashMap::new();
    for f in &found {
        *totals.entry(f.spec.pattern).or_insert(0) += 1;
        *variants.entry((f.spec.pattern, f.spec.variant.as_str())).or_insert(0) += 1;
    }
    let manual = hand_written(&leaves);
    let candidate_chunks: HashSet<usize> = found.iter().filter(|f| !manual.contains(&f.pc)).map(|f| f.chunk).collect();
    let defs = chunk_defs(&cdir, &candidate_chunks);
    let mut ok: Vec<&Found> = found
        .iter()
        .filter(|f| {
            if manual.contains(&f.pc) {
                return false;
            }
            match defs.get(&f.chunk) {
                Some(Some(m)) => m.get(&f.pc).copied().unwrap_or(0) == 1,
                _ => true,
            }
        })
        .collect();
    if !chunks_range.is_empty() {
        let (lo, hi) = chunks_range.split_once(':').expect("--chunks LO:HI");
        let (lo, hi): (usize, usize) = (lo.parse().unwrap(), hi.parse().unwrap());
        ok.retain(|f| lo <= f.chunk && f.chunk < hi);
    }
    if !exclude.is_empty() {
        let skip: HashSet<usize> = exclude.split(',').map(|x| x.parse().unwrap()).collect();
        ok.retain(|f| !skip.contains(&f.chunk));
    }
    let chosen = pick(ok, &sites, limit, max_chunks);
    let mut chosen_counts: HashMap<&str, usize> = HashMap::new();
    for f in &chosen {
        *chosen_counts.entry(f.spec.pattern).or_insert(0) += 1;
    }
    let mut chunks: Vec<usize> = chosen.iter().map(|f| f.chunk).collect::<HashSet<_>>().into_iter().collect();
    chunks.sort();

    let mut report: Vec<String> = Vec::new();
    report.push(format!(
        "main module: {} functions of at most {} instructions matched a pattern ({} already hand-written)",
        found.len(),
        MAX_INSNS,
        found.iter().filter(|f| manual.contains(&f.pc)).count()
    ));
    report.push(format!("with a direct call site: {}", found.iter().filter(|f| sites.get(&f.pc).copied().unwrap_or(0) > 0).count()));
    report.push(format!("{:<14} {:>8} {:>10} {:>9}", "pattern", "matches", "with sites", "generated"));
    for fam in FAMILIES {
        let withs = found.iter().filter(|f| f.spec.pattern == fam && sites.get(&f.pc).copied().unwrap_or(0) > 0).count();
        report.push(format!(
            "{:<14} {:>8} {:>10} {:>9}",
            fam,
            totals.get(fam).copied().unwrap_or(0),
            withs,
            chosen_counts.get(fam).copied().unwrap_or(0)
        ));
    }
    report.push("variants:".to_string());
    let mut vs: Vec<_> = variants.into_iter().collect();
    vs.sort();
    for ((fam, var), n) in vs {
        report.push(format!("  {:<14} {:<10} {}", fam, var, n));
    }
    report.push(format!(
        "generated {} functions in {} lifted chunks: {}",
        chosen.len(),
        chunks.len(),
        chunks.iter().map(|c| format!("main_{:04}", c)).collect::<Vec<_>>().join(" ")
    ));
    std::fs::create_dir_all(&out).expect("create out dir");
    let text = report.join("\n") + "\n";
    std::fs::write(out.join("gen.report.txt"), &text).unwrap();
    print!("{}", text);
    if stats_only {
        return;
    }
    let mut chosen = chosen;
    chosen.sort_by_key(|f| f.pc);
    let mut rs: Vec<String> = vec![
        "// @generated by tools/decompgen/generate.py. Do not edit; it is rebuilt from the owner's own dump.".into(),
        "// Derived from the game binary, so it lives outside Git (see docs/DECOMP.md).".into(),
        "use super::*;".into(),
        String::new(),
    ];
    let mut rows = Vec::new();
    let mut index = Vec::new();
    for f in &chosen {
        rs.push(rust_function(f.pc, &f.spec, names.get(&f.pc)));
        rows.push(manifest_row(f.pc, f.chunk, &f.spec));
        index.push(format!(
            "0x{:x}\t{}\t{}\t{}\tmain_{:04}\t{}\t{}",
            f.pc,
            f.spec.pattern,
            f.spec.variant,
            symbol(f.pc, &f.spec),
            f.chunk,
            sites.get(&f.pc).copied().unwrap_or(0),
            names.get(&f.pc).map(|s| s.as_str()).unwrap_or("")
        ));
    }
    std::fs::write(out.join("gen.rs"), rs.join("\n")).unwrap();
    std::fs::write(out.join("gen.def"), rows.join("\n") + "\n").unwrap();
    std::fs::write(out.join("gen.index.tsv"), index.join("\n") + "\n").unwrap();
    println!("wrote {} {} functions", out.join("gen.rs").display(), chosen.len());
}

#[cfg(test)]
mod tests;
