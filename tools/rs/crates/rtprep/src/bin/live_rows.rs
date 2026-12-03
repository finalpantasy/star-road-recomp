//! Print the per-row 'decomp live' table of A/B logs (port of tools/rtprep/live_rows.py).
//!   live_rows LOG [LOG ...]    (LOG = path or a name under A:\AI\Recomps\smrpg-work\build\logs)
use regex::Regex;
use rtprep::pyjson::repr_list;
use rtprep::util::*;
use std::collections::HashMap;
use std::path::Path;

type Calls = HashMap<String, i64>;
struct Parsed {
    calls: Calls,
    diffs: Calls,
    deferred: Calls,
    mism: usize,
    extra: Vec<String>,
}

fn ljust(s: &str, n: usize) -> String {
    let c = s.chars().count();
    format!("{}{}", s, " ".repeat(n.saturating_sub(c)))
}
fn rjust(s: &str, n: usize) -> String {
    let c = s.chars().count();
    format!("{}{}", " ".repeat(n.saturating_sub(c)), s)
}

fn names(def: &Path) -> (Vec<(String, String)>, HashMap<String, String>) {
    let rx = Regex::new(r"^\s*([A-Z]*LEAF)\(\s*\w+,\s*([0-9a-fA-F]+)\s*(?:,\s*(\w+))?").unwrap();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut kind = HashMap::new();
    let text = read_lossy(def).unwrap_or_else(|e| {
        eprintln!("{}: {}", def.display(), e);
        std::process::exit(1)
    });
    for line in py_lines(&text) {
        if let Some(m) = rx.captures(&line) {
            let addr = format!("0x{}", m[2].to_lowercase());
            kind.insert(addr.clone(), m[1].to_string());
            if let Some(n) = m.get(3) {
                if !n.as_str().chars().all(|c| c.is_ascii_digit()) {
                    match out.iter_mut().find(|(a, _)| *a == addr) {
                        Some(e) => e.1 = n.as_str().to_string(),
                        None => out.push((addr, n.as_str().to_string())),
                    }
                }
            }
        }
    }
    (out, kind)
}

fn parse(path: &str) -> Parsed {
    let live = Regex::new(r"decomp live addr=(0x[0-9a-f]+) calls=(\d+) differences=(\d+)").unwrap();
    let defr = Regex::new(r"decomp live addr=(0x[0-9a-f]+) deferred=(\d+)").unwrap();
    let mut p = Parsed { calls: HashMap::new(), diffs: HashMap::new(), deferred: HashMap::new(), mism: 0, extra: vec![] };
    let text = read_lossy(Path::new(path)).unwrap_or_else(|e| {
        eprintln!("{}: {}", path, e);
        std::process::exit(1)
    });
    for line in py_lines(&text) {
        if let Some(m) = live.captures(&line) {
            p.calls.insert(m[1].to_string(), m[2].parse().unwrap());
            p.diffs.insert(m[1].to_string(), m[3].parse().unwrap());
            continue;
        }
        if let Some(m) = defr.captures(&line) {
            p.deferred.insert(m[1].to_string(), m[2].parse().unwrap());
            continue;
        }
        if line.contains("decomp mismatch") {
            p.mism += 1;
        }
        let short = || head_chars(line.trim(), 120);
        if line.contains("decomp raced total") || line.contains("raced total") {
            p.extra.push(short());
        }
        if line.contains("IPC:") && line.contains("distinct") {
            p.extra.push(short());
        }
        if line.contains("interpreter misses:") {
            p.extra.push(short());
        }
    }
    p
}

fn main() {
    let def = root().join("runtime").join("decomp").join("leaves.def");
    let (nm, kind) = names(&def);
    let logs: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| if Path::new(&a).exists() { a } else { format!(r"{}\logs\{}.log", BUILD, a) })
        .collect();
    let data: Vec<Parsed> = logs.iter().map(|p| parse(p)).collect();
    let base = |p: &str| -> String {
        let b = p.rsplit(['\\', '/']).next().unwrap_or(p);
        b.chars().take(b.chars().count().saturating_sub(4)).collect()
    };
    let mut head = vec![ljust("row", 44), ljust("addr", 14)];
    head.extend(logs.iter().map(|p| rjust(&base(p), 14)));
    println!("{}", head.join(" "));
    let mut sorted: Vec<&(String, String)> = nm.iter().collect();
    sorted.sort_by(|a, b| a.1.cmp(&b.1));
    for (addr, name) in sorted {
        let mut cells = vec![ljust(name, 44), ljust(addr, 14)];
        for d in &data {
            cells.push(match d.calls.get(addr) {
                None => rjust("-", 14),
                Some(c) => {
                    let mut s = format!("{}/{}", c, d.diffs[addr]);
                    if let Some(x) = d.deferred.get(addr) {
                        s += &format!("+{}d", x);
                    }
                    rjust(&s, 14)
                }
            });
        }
        println!("{}", cells.join(" "));
    }
    for (p, d) in logs.iter().zip(&data) {
        let probe = d.calls.iter().filter(|(a, c)| kind.get(*a).map(|k| k == "PLEAF").unwrap_or(false) && **c > 0).count();
        let with_diffs: Vec<&str> = nm.iter().filter(|(a, _)| d.diffs.get(a).copied().unwrap_or(0) != 0).map(|(a, _)| a.as_str()).collect();
        println!("{}: mismatch lines {}; probe rows called {}; named rows with diffs {}", p.rsplit(['\\', '/']).next().unwrap_or(p), d.mism, probe, repr_list(&with_diffs));
        for e in &d.extra {
            println!("    {}", e);
        }
    }
}

