#![allow(clippy::type_complexity)]
//! Port of runtime/decomp/check_pure.py: prove every entry of pure.def from the lifted C.
//!   check_pure [--work A:/AI/Recomps/smrpg-work]     (env SMRPG_WORK also works; extra: --def-dir DIR)
use decompglue::{decomp_dir, read_text};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const SAFE_OPS: &[&str] = &[
    "ld", "ldp", "ldv", "ldpv", "ld_wb", "ldp_wb", "ldv_wb", "ldpv_wb", "log_reg", "log_imm", "addsub_imm", "addsub_reg", "addsub_ext", "addsubs_imm",
    "addsubs_reg", "addsubs_ext", "movi", "movk", "csel", "bfm", "dp1", "dp2", "dp3", "fp1", "fp2", "fcmp", "fcsel", "fmov_fx", "fmov_tx", "fmovi",
    "fcvti", "cvtf", "cvtf_v", "f3same", "felem", "fccmp", "fpair", "ccmp_imm", "ccmp_reg", "extr", "ands_imm", "ands_reg", "adc", "nop", "crc32",
    "dup_s", "addp_s", "nv_3fp", "nv_mov", "nv_elemf", "nv_logic", "nv_dupe", "nv_inse", "nv_ext", "nv_movi", "nv_2fp", "nv_3int", "nv_dupg", "nv_2misc",
    "nv_perm", "nv_umov", "nv_shll", "nv_insg", "nv_tbl", "nv_bici", "nv_3diff", "nv_across", "nv_shn", "nv_fixcvt", "nv_elem", "nv_shift", "nv_ldl",
    "nv_ldr", "nv_ldm",
];
// operation: (index of the base register, index of the immediate, size pair, writeback)
const STACK_STORES: &[(&str, usize, usize, i64, bool)] = &[
    ("st", 2, 3, 1, false), ("stv", 2, 3, 1, false), ("stp", 3, 4, 2, false), ("stpv", 3, 4, 2, false),
    ("st_wb", 3, 4, 1, true), ("stv_wb", 3, 4, 1, true), ("stp_wb", 4, 5, 2, true), ("stpv_wb", 4, 5, 2, true),
];
const FORBIDDEN_CALLS: &[&str] = &["rt_icall", "rt_dispatch", "rt_svc", "rt_brk", "rt_fatal", "eh_land", "eh_no_site"];

fn parse_def(path: &Path, kind: &str) -> Vec<u64> {
    let re = Regex::new(&format!(r"^{}\(([0-9a-f]+)\)", kind)).unwrap();
    let mut rows = Vec::new();
    for line in read_text(path).split_inclusive('\n') {
        if let Some(m) = re.captures(line) {
            rows.push(u64::from_str_radix(&m[1], 16).unwrap());
        }
    }
    rows
}

fn load_rows(def_dir: &Path, work: &Path) -> HashSet<u64> {
    let mut loads = HashSet::new();
    let re = Regex::new(r"^([SCGNVDPEQO]?LEAF)\((\w+), ([0-9a-f]+)((?:, \w+)*)\)").unwrap();
    for path in [def_dir.join("leaves.def"), work.join("decompgen").join("gen.def")] {
        if !path.exists() {
            continue;
        }
        for line in read_text(&path).split_inclusive('\n') {
            let Some(m) = re.captures(line) else { continue };
            let kind = &m[1];
            let address = u64::from_str_radix(&m[3], 16).unwrap();
            let rest: Vec<String> = m[4].split(',').skip(1).map(|x| x.trim().to_string()).collect();
            if matches!(kind, "LEAF" | "GLEAF" | "NLEAF" | "DLEAF") || (kind == "VLEAF" && rest[1] != "2") {
                loads.insert(address);
            }
        }
    }
    loads
}

fn parse_int(s: &str) -> i64 {
    let s = s.trim();
    let (neg, t) = match s.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, s),
    };
    let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) { i64::from_str_radix(h, 16) } else { t.parse::<i64>() };
    let v = v.unwrap_or_else(|_| panic!("ValueError: invalid literal for int(): {:?}", s));
    if neg { -v } else { v }
}

fn word_in(body: &str, name: &str) -> bool {
    Regex::new(&format!(r"\b{}\b", name)).unwrap().is_match(body)
}

fn find_functions(work: &Path, wanted: &HashSet<u64>) -> HashMap<u64, (String, String)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(work.join("build").join("c"))
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.retain(|p| {
        let n = p.file_name().unwrap().to_string_lossy();
        n.starts_with("main_") && n.ends_with(".c")
    });
    paths.sort();
    let pattern = Regex::new(r"(?m)^void f_([0-9a-f]+)\(Ctx \*restrict c\) \{$").unwrap();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<(usize, Vec<(u64, String, String)>)>> = std::sync::Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if k >= paths.len() {
                    break;
                }
                let text = read_text(&paths[k]);
                let mut hits = Vec::new();
                for m in pattern.captures_iter(&text) {
                    let address = u64::from_str_radix(&m[1], 16).unwrap();
                    if wanted.contains(&address) {
                        let start = m.get(0).unwrap().end();
                        let end = text[start..].find("
}
").map(|e| e + start).unwrap_or(text.len() - 1);
                        hits.push((address, paths[k].file_name().unwrap().to_string_lossy().into_owned(), text[start..end].to_string()));
                    }
                }
                results.lock().unwrap().push((k, hits));
            });
        }
    });
    let mut all = results.into_inner().unwrap();
    all.sort_by_key(|r| r.0);
    let mut found = HashMap::new();
    for (_k, hits) in all {
        for (a, f, b) in hits {
            found.insert(a, (f, b));
        }
    }
    found
}

fn check_body(body: &str, allowed: &HashSet<u64>) -> Vec<String> {
    let mut problems: BTreeSet<String> = BTreeSet::new();
    for name in FORBIDDEN_CALLS {
        if word_in(body, name) {
            problems.insert(format!("uses {}", name));
        }
    }
    let ops_re = Regex::new(r"(?m)^\s*(?:\{ \w+ _t = \w+; \w+ = [^;]*;)?\s*OP_(\w+)\(([^)]*)\)").unwrap();
    let mut frame: i64 = 0;
    let mut stores: Vec<(&str, usize, usize, i64, bool, Vec<String>)> = Vec::new();
    for c in ops_re.captures_iter(body) {
        let name = &c[1];
        let args: Vec<String> = c[2].split(',').map(|a| a.trim().to_string()).collect();
        if let Some(s) = STACK_STORES.iter().find(|s| s.0 == name) {
            stores.push((s.0, s.1, s.2, s.3, s.4, args));
        } else if !SAFE_OPS.contains(&name) {
            problems.insert(format!("operation OP_{} is not in the safe set", name));
        }
    }
    let sub_re = Regex::new(r"OP_addsub_imm\(1, 1, 31, 31, (0x[0-9a-f]+|\d+)\)").unwrap();
    for m in sub_re.captures_iter(body) {
        frame += parse_int(&m[1]);
    }
    for (name, bi, ii, _pair, wb, args) in &stores {
        if args[*bi] != "31" {
            problems.insert(format!("OP_{} stores through x{}, not sp", name, args[*bi]));
            continue;
        }
        let imm = parse_int(args[*ii].trim_end_matches('l'));
        if *wb {
            if args[1] != "2" || imm >= 0 {
                problems.insert(format!("OP_{} is not a pre-index push", name));
            } else {
                frame += -imm;
            }
        }
    }
    for (name, bi, ii, pair, wb, args) in &stores {
        if *wb || args[*bi] != "31" {
            continue;
        }
        let imm = parse_int(args[*ii].trim_end_matches('l'));
        let width = parse_int(&args[0]) * pair;
        if imm < 0 || imm + width > frame {
            problems.insert(format!("OP_{} at sp+{} width {} is outside the {}-byte frame", name, imm, width, frame));
        }
    }
    let call_re = Regex::new(r"\bf_([0-9a-f]+)\(c\)").unwrap();
    for c in call_re.captures_iter(body) {
        if !allowed.contains(&u64::from_str_radix(&c[1], 16).unwrap()) {
            problems.insert(format!("calls 0x{}, which is neither a pure.def entry nor a ported load row", &c[1]));
        }
    }
    problems.into_iter().collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut work = std::env::var("SMRPG_WORK").unwrap_or_else(|_| "A:/AI/Recomps/smrpg-work".to_string());
    let mut def_dir = decomp_dir();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--work" => {
                i += 1;
                work = args[i].clone();
            }
            "--def-dir" => {
                i += 1;
                def_dir = PathBuf::from(&args[i]);
            }
            _ => {}
        }
        i += 1;
    }
    let work = PathBuf::from(work);
    let entries = parse_def(&def_dir.join("pure.def"), "PURE_FN");
    if entries.is_empty() {
        println!("pure.def has no entries");
        std::process::exit(1);
    }
    let mut allowed: HashSet<u64> = entries.iter().copied().collect();
    allowed.extend(load_rows(&def_dir, &work));
    let wanted: HashSet<u64> = entries.iter().copied().collect();
    let found = find_functions(&work, &wanted);
    let mut failed = 0;
    for address in &entries {
        let Some((chunk, body)) = found.get(address) else {
            println!("0x{:x} FAIL: no lifted function found", address);
            failed += 1;
            continue;
        };
        let problems = check_body(body, &allowed);
        println!("0x{:x} {} ({})", address, if problems.is_empty() { "PASS".to_string() } else { format!("FAIL {}", problems.join("; ")) }, chunk);
        failed += (!problems.is_empty()) as i32;
    }
    std::process::exit(if failed != 0 { 1 } else { 0 });
}
