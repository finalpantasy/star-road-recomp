//! Reproducible extraction of the owner's Super Mario RPG dump: a port of tools/extract.py (D-015).
//!
//!   extract --dumps DIR --keys prod.keys --hactool hactool.exe --out DIR [--inputs FILE] [--verify-dumps] [--keep-work]
//!
//! Turns an XCI (base game) plus an NSP (v1.0.1 update) into base/exefs, v101/exefs, v101/romfs and manifest.json,
//! and checks the result against tools/inputs.json. Key and titlekey values are never printed.

use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const BELOW_NORMAL: u32 = 0x0000_4000;
const TIK_TITLEKEY_OFFSET: u64 = 0x180;
const TIK_TITLEKEY_LEN: usize = 16;

static KEYDIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn die(msg: &str) -> ! {
    eprintln!("{}", msg);
    if let Some(k) = KEYDIR.get() {
        let _ = std::fs::remove_dir_all(k);
    }
    std::process::exit(1)
}

fn redact(text: &str) -> String {
    Regex::new(r"[0-9a-fA-F]{32,}").unwrap().replace_all(text, "<redacted>").into_owned()
}

fn log(msg: &str) {
    println!("{}", redact(msg));
    let _ = std::io::stdout().flush();
}

fn filter_keys(src: &Path, dst: &Path) -> (usize, usize) {
    let bytes = std::fs::read(src).unwrap_or_else(|e| die(&format!("cannot read keys: {}", e)));
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n");
    let hex = Regex::new(r"^[0-9a-fA-F]+$").unwrap();
    let (mut kept, mut skipped) = (0, 0);
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let raw = line.trim();
        if raw.is_empty() || raw.starts_with(';') || raw.starts_with('#') {
            continue;
        }
        let Some((name, val)) = raw.split_once('=') else {
            skipped += 1;
            continue;
        };
        let val = val.trim();
        if !val.is_empty() && hex.is_match(val) && val.len() % 32 == 0 {
            out.push_str(&format!("{} = {}\n", name.trim(), val));
            kept += 1;
        } else {
            skipped += 1;
        }
    }
    std::fs::write(dst, out).unwrap();
    (kept, skipped)
}

fn run_hactool(hactool: &str, args: &[String], what: &str) -> String {
    let t0 = Instant::now();
    let child = Command::new(hactool)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(BELOW_NORMAL)
        .spawn()
        .unwrap_or_else(|e| die(&format!("cannot start hactool: {}", e)));
    let o = child.wait_with_output().unwrap();
    let mut out = String::from_utf8_lossy(&o.stdout).into_owned();
    out.push_str(&String::from_utf8_lossy(&o.stderr));
    let code = o.status.code().unwrap_or(-1);
    log(&format!("hactool {}: exit {} in {:.1}s", what, code, t0.elapsed().as_secs_f64()));
    if code != 0 {
        let lines: Vec<&str> = out.lines().collect();
        log(&lines[lines.len().saturating_sub(15)..].join("\n"));
        die(&format!("hactool failed: {}", what));
    }
    out
}

fn s(x: &str) -> String {
    x.to_string()
}

fn nca_info(hactool: &str, keys: &Path, nca: &Path) -> Option<String> {
    let out = run_hactool(
        hactool,
        &[s("-k"), keys.to_string_lossy().into_owned(), s("--suppresskeys"), s("--disablekeywarns"), s("-i"), nca.to_string_lossy().into_owned()],
        &format!("info {}", nca.file_name().unwrap().to_string_lossy()),
    );
    Regex::new(r"Content Type:\s+(\w+)").unwrap().captures(&out).map(|m| m[1].to_string())
}

fn find_program_nca(hactool: &str, keys: &Path, folder: &Path) -> PathBuf {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".nca") && !f.ends_with(".cnmt.nca"))
        .collect();
    names.sort();
    names.sort_by_key(|f| std::cmp::Reverse(std::fs::metadata(folder.join(f)).map(|m| m.len()).unwrap_or(0)));
    for f in names {
        let p = folder.join(&f);
        if nca_info(hactool, keys, &p).as_deref() == Some("Program") {
            return p;
        }
    }
    die(&format!("no Program NCA in {}", folder.display()))
}

fn read_titlekey(tik: &Path) -> String {
    let mut f = std::fs::File::open(tik).unwrap();
    f.seek(SeekFrom::Start(TIK_TITLEKEY_OFFSET)).unwrap();
    let mut k = Vec::new();
    f.take(TIK_TITLEKEY_LEN as u64).read_to_end(&mut k).unwrap();
    if k.len() != TIK_TITLEKEY_LEN {
        die(&format!("ticket too short: {}", tik.display()));
    }
    k.iter().map(|b| format!("{:02x}", b)).collect()
}

fn sha256_file(p: &Path) -> String {
    let mut f = std::fs::File::open(p).unwrap_or_else(|e| die(&format!("cannot open {}: {}", p.display(), e)));
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

fn tree_stats(root: &Path) -> (u64, u64) {
    let (mut count, mut total) = (0, 0);
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let m = e.metadata().unwrap();
                if m.is_dir() {
                    stack.push(e.path());
                } else {
                    count += 1;
                    total += m.len();
                }
            }
        }
    }
    (count, total)
}

fn clear(p: &Path) {
    if p.is_dir() {
        std::fs::remove_dir_all(p).unwrap();
    }
    std::fs::create_dir_all(p).unwrap();
}

fn rel_path(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/') {
        p.push(part);
    }
    p
}

fn repo_inputs() -> PathBuf {
    let mut p = std::env::current_dir().unwrap_or_default();
    loop {
        if p.join("tools").join("inputs.json").exists() {
            return p.join("tools").join("inputs.json");
        }
        if !p.pop() {
            break;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../inputs.json")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut dumps, mut keys_arg, mut hactool, mut out_arg) = (None, None, None, None);
    let mut inputs = repo_inputs();
    let (mut verify, mut keep) = (false, false);
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].clone();
        let mut next = || {
            i += 1;
            args.get(i).cloned().unwrap_or_else(|| die("missing option value"))
        };
        match flag.as_str() {
            "--dumps" => dumps = Some(next()),
            "--keys" => keys_arg = Some(next()),
            "--hactool" => hactool = Some(next()),
            "--out" => out_arg = Some(next()),
            "--inputs" => inputs = PathBuf::from(next()),
            "--verify-dumps" => verify = true,
            "--keep-work" => keep = true,
            a => die(&format!("unknown argument {}", a)),
        }
        i += 1;
    }
    let (Some(dumps), Some(keys_arg), Some(hactool), Some(out_arg)) = (dumps, keys_arg, hactool, out_arg) else {
        die("usage: extract --dumps DIR --keys prod.keys --hactool hactool.exe --out DIR [--inputs FILE] [--verify-dumps] [--keep-work]")
    };
    let spec: Value = serde_json::from_slice(&std::fs::read(&inputs).unwrap_or_else(|e| die(&format!("cannot read inputs: {}", e)))).unwrap();
    let xci = Path::new(&dumps).join(spec["dumps"]["base_xci"]["path"].as_str().unwrap());
    let nsp = Path::new(&dumps).join(spec["dumps"]["update_nsp"]["path"].as_str().unwrap());
    for p in [xci.as_path(), nsp.as_path(), Path::new(&keys_arg), Path::new(&hactool)] {
        if !p.is_file() {
            die(&format!("missing file: {}", p.display()));
        }
    }
    std::fs::create_dir_all(&out_arg).unwrap();
    let out = std::fs::canonicalize(&out_arg).unwrap();
    let out = PathBuf::from(out.to_string_lossy().trim_start_matches(r"\\?\"));
    let work = out.join("_work");
    let t_all = Instant::now();
    let mut problems: Vec<String> = Vec::new();

    if verify {
        for (k, p) in [("base_xci", &xci), ("update_nsp", &nsp)] {
            let got = sha256_file(p);
            let want = spec["dumps"][k]["sha256"].as_str().unwrap();
            log(&format!("dump {} sha256 {}", k, if got == want { "OK" } else { "MISMATCH" }));
            if got != want {
                problems.push(format!("dump {}", k));
            }
        }
    }

    let keydir = std::env::temp_dir().join(format!("smrpg-keys-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&keydir).unwrap();
    let _ = KEYDIR.set(keydir.clone());
    let keys = keydir.join("prod.keys");
    let (kept, skipped) = filter_keys(Path::new(&keys_arg), &keys);
    log(&format!("keys: kept {} lines, skipped {} malformed lines", kept, skipped));
    let ks = keys.to_string_lossy().into_owned();
    let base = |extra: &[String]| -> Vec<String> {
        let mut v = vec![s("-k"), ks.clone(), s("--suppresskeys"), s("--disablekeywarns")];
        v.extend_from_slice(extra);
        v
    };
    let xci_dir = work.join("xci_secure");
    clear(&xci_dir);
    run_hactool(&hactool, &base(&[s("-t"), s("xci"), format!("--securedir={}", xci_dir.display()), xci.to_string_lossy().into_owned()]), "xci secure");
    let base_nca = find_program_nca(&hactool, &keys, &xci_dir);

    let nsp_dir = work.join("nsp");
    clear(&nsp_dir);
    run_hactool(&hactool, &base(&[s("-t"), s("pfs0"), format!("--pfs0dir={}", nsp_dir.display()), nsp.to_string_lossy().into_owned()]), "nsp");
    let upd_nca = find_program_nca(&hactool, &keys, &nsp_dir);
    let tiks: Vec<String> = std::fs::read_dir(&nsp_dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|f| f.ends_with(".tik")).collect();
    if tiks.len() != 1 {
        die(&format!("expected one .tik in the NSP, found {}", tiks.len()));
    }
    let titlekey = read_titlekey(&nsp_dir.join(&tiks[0]));

    let base_exefs = out.join("base").join("exefs");
    clear(&base_exefs);
    run_hactool(&hactool, &base(&[format!("--exefsdir={}", base_exefs.display()), base_nca.to_string_lossy().into_owned()]), "base exefs");

    let v_exefs = out.join("v101").join("exefs");
    let v_romfs = out.join("v101").join("romfs");
    clear(&v_exefs);
    clear(&v_romfs);
    run_hactool(
        &hactool,
        &base(&[
            format!("--titlekey={}", titlekey),
            format!("--basenca={}", base_nca.display()),
            format!("--exefsdir={}", v_exefs.display()),
            format!("--romfsdir={}", v_romfs.display()),
            upd_nca.to_string_lossy().into_owned(),
        ]),
        "v101 exefs+romfs",
    );
    let _ = std::fs::remove_dir_all(&keydir);

    let mut extracted: BTreeMap<String, String> = BTreeMap::new();
    let pinned = spec["extracted"].as_object().unwrap();
    for (rel, want) in pinned {
        let p = rel_path(&out, rel);
        if !p.is_file() {
            log(&format!("FAIL {} missing", rel));
            problems.push(rel.clone());
            continue;
        }
        let got = sha256_file(&p);
        extracted.insert(rel.clone(), got.clone());
        let ok = Some(got.as_str()) == want.as_str();
        log(&format!("{} {}", if ok { "PASS" } else { "FAIL" }, rel));
        if !ok {
            problems.push(rel.clone());
        }
    }
    for sub in ["base/exefs", "v101/exefs"] {
        let mut names: Vec<String> = std::fs::read_dir(rel_path(&out, sub)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for n in names {
            let rel = format!("{}/{}", sub, n);
            if !pinned.contains_key(&rel) {
                extracted.insert(rel.clone(), sha256_file(&rel_path(&out, &rel)));
                log(&format!("NOTE unpinned {}", rel));
            }
        }
    }

    let (cnt, tot) = tree_stats(&v_romfs);
    let want_cnt = spec["romfs"]["file_count"].as_u64().unwrap();
    let want_tot = spec["romfs"]["total_bytes"].as_u64().unwrap();
    let rok = cnt == want_cnt && tot == want_tot;
    log(&format!("{} romfs: {} files, {} bytes (want {}, {})", if rok { "PASS" } else { "FAIL" }, cnt, tot, want_cnt, want_tot));
    if !rok {
        problems.push(s("romfs"));
    }

    let ext: BTreeMap<&String, &String> = extracted.iter().collect();
    let manifest = json!({ "extracted": ext, "romfs": { "dir": "v101/romfs", "file_count": cnt, "total_bytes": tot } });
    let mut text = pretty_sorted(&manifest);
    text.push('\n');
    std::fs::write(out.join("manifest.json"), text).unwrap();

    if !keep {
        let _ = std::fs::remove_dir_all(&work);
    }
    log(&format!(
        "total {:.1}s, {}",
        t_all.elapsed().as_secs_f64(),
        if problems.is_empty() { s("ALL MATCH") } else { format!("MISMATCH: {}", problems.join(", ")) }
    ));
    std::process::exit(if problems.is_empty() { 0 } else { 1 });
}

/// json.dump(indent=2, sort_keys=True): serde_json pretty printing with every object's keys sorted.
fn pretty_sorted(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                let mut out = serde_json::Map::new();
                for k in keys {
                    out.insert(k.clone(), sort(&m[k]));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            o => o.clone(),
        }
    }
    // serde_json keeps sorted order only without `preserve_order`; with it, insertion order, which `sort` made sorted.
    serde_json::to_string_pretty(&sort(v)).unwrap()
}
