//! Port of runtime/decomp/check_log.py.
//!   check_log LOG                strict: every row needs selftest and live calls
//!   check_log --summary LOG      every row needs a clean selftest; live calls may be 0
//! Extra options (the Python hard-codes both): --leaves FILE (default runtime/decomp/leaves.def),
//! --gen-dir DIR (default A:\AI\Recomps\smrpg-work\decompgen).
use decompglue::{decomp_dir, fail, leaf_addresses, read_text};
use regex::Regex;
use std::collections::HashMap;
use std::path::PathBuf;

type Evidence = HashMap<String, (Vec<(i64, i64)>, Vec<(i64, i64)>)>;

fn parse_log(log: &str) -> Evidence {
    let mut m: Evidence = HashMap::new();
    let test = Regex::new(r"(?m)decomp selftest addr=0x([0-9a-f]+) random=10000 edge=(\d+) calls=(\d+) differences=0$").unwrap();
    let live = Regex::new(r"(?m)decomp live addr=0x([0-9a-f]+) calls=(\d+) differences=(\d+)$").unwrap();
    for c in test.captures_iter(log) {
        m.entry(c[1].to_string()).or_default().0.push((c[2].parse().unwrap_or(i64::MAX), c[3].parse().unwrap_or(i64::MAX)));
    }
    for c in live.captures_iter(log) {
        m.entry(c[1].to_string()).or_default().1.push((c[2].parse().unwrap_or(i64::MAX), c[3].parse().unwrap_or(i64::MAX)));
    }
    m
}

fn evidence(ev: &Evidence, address: &str) -> Result<((i64, i64), i64, i64), String> {
    let none = (Vec::new(), Vec::new());
    let (tests, hits) = ev.get(address).unwrap_or(&none);
    if tests.len() != 1 || tests[0].1 != 10000 + tests[0].0 || hits.len() != 1 {
        return Err(format!("incomplete randomized or live coverage for 0x{}", address));
    }
    Ok((tests[0], hits[0].0, hits[0].1))
}

fn check_header(log: &str) -> Result<(), String> {
    if log.contains("decomp mismatch") {
        return Err("a recorded mismatch".into());
    }
    if !Regex::new(r"EXIT code=(?:0\b|4 \(watchdog timeout\))").unwrap().is_match(log) {
        return Err("missing successful exit or timed watchdog stop".into());
    }
    Ok(())
}

fn run(summary: bool, log_path: &str, leaves: &std::path::Path, gen_dir: &std::path::Path) -> Result<(), String> {
    let log = read_text(&PathBuf::from(log_path));
    let manual = leaf_addresses(&read_text(leaves));
    let gen_def = gen_dir.join("gen.def");
    let generated = if gen_def.exists() { leaf_addresses(&read_text(&gen_def)) } else { Vec::new() };
    if manual.is_empty() {
        return Err("empty manifest".into());
    }
    check_header(&log)?;
    let ev = parse_log(&log);
    if !summary {
        for address in manual.iter().chain(generated.iter()) {
            let (tests, calls, differences) = evidence(&ev, address)?;
            if calls < 1 || differences != 0 {
                return Err(format!("incomplete randomized or live coverage for 0x{}", address));
            }
            println!("0x{} random=10000 edge={} live={} differences=0", address, tests.0, calls);
        }
        return Ok(());
    }
    let mut pattern: HashMap<String, String> = HashMap::new();
    let index = gen_dir.join("gen.index.tsv");
    if index.exists() {
        for line in read_text(&index).lines() {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() >= 2 && f[0].len() >= 2 {
                pattern.insert(f[0][2..].to_string(), f[1].to_string());
            }
        }
    }
    let mut groups: HashMap<String, [i64; 4]> = HashMap::new();
    let mut differences_total = 0;
    for (source, rows) in [("hand-written", &manual), ("generated", &generated)] {
        for address in rows {
            let (_t, calls, differences) = evidence(&ev, address)?;
            differences_total += differences;
            let mut keys = vec![source.to_string()];
            if source == "generated" {
                keys.push(format!("  {}", pattern.get(address).map(|s| s.as_str()).unwrap_or("?")));
            }
            for key in keys {
                let g = groups.entry(key).or_insert([0; 4]);
                g[0] += 1;
                g[1] += (calls > 0) as i64;
                g[2] += (calls == 0) as i64;
                g[3] += calls;
            }
        }
    }
    println!("{:<18} {:>5} {:>5} {:>14} {:>12}", "group", "rows", "live", "selftest-only", "live calls");
    let mut keys: Vec<&String> = groups.keys().collect();
    keys.sort_by_key(|k| (!k.starts_with("hand"), k.starts_with("  "), (*k).clone()));
    for key in keys {
        let r = groups[key];
        println!("{:<18} {:>5} {:>5} {:>14} {:>12}", key, r[0], r[1], r[2], r[3]);
    }
    let raced_re = Regex::new(r"decomp raced addr=0x([0-9a-f]+)").unwrap();
    let raced: Vec<String> = raced_re.captures_iter(&log).map(|c| c[1].to_string()).collect();
    let mut uniq: Vec<String> = raced.clone();
    uniq.sort();
    uniq.dedup();
    println!(
        "selftest clean for {} rows; live differences: {}; raced loads (retry agreed): {}{}",
        manual.len() + generated.len(),
        differences_total,
        raced.len(),
        if raced.is_empty() { String::new() } else { format!(" at {}", uniq.join(" ")) }
    );
    if differences_total != 0 {
        return Err("live differences".into());
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut summary = false;
    let mut log = None;
    let mut leaves = decomp_dir().join("leaves.def");
    let mut gen_dir = PathBuf::from(r"A:\AI\Recomps\smrpg-work\decompgen");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--summary" => summary = true,
            "--leaves" => {
                i += 1;
                leaves = PathBuf::from(&args[i]);
            }
            "--gen-dir" => {
                i += 1;
                gen_dir = PathBuf::from(&args[i]);
            }
            a => log = Some(a.to_string()),
        }
        i += 1;
    }
    let Some(log) = log else { fail("usage: check_log [--summary] LOG [--leaves FILE] [--gen-dir DIR]") };
    if let Err(e) = run(summary, &log, &leaves, &gen_dir) {
        eprintln!("ValueError: {}", e);
        std::process::exit(1);
    }
}
