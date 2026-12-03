//! tests/texture/test_texture.py and tests/mods/*.py.
use crate::common::*;
use regex::Regex;
use rtprep::pyjson::{dumps, repr_str};
use rtprep::util::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const FLAGS: u32 = BELOW_NORMAL | NO_WINDOW;

fn cmake_path() -> String {
    std::env::var("SMRPG_CMAKE").ok().filter(|s| !s.is_empty()).or_else(|| which("cmake").map(|p| s(&p))).unwrap_or_else(|| CMAKE.to_string())
}

pub fn texture(args: &[String]) -> i32 {
    let root = project_root();
    let src = root.join("runtime").join("gfx").join("texture");
    let build = PathBuf::from(env_or("SMRPG_TEST_DIR", &format!(r"{}\test_tex", BUILD)));
    let cmake = cmake_path();
    let report = flag_value(args, "--report");
    let _ = std::fs::create_dir_all(&build);
    let mut c = Command::new(&cmake);
    c.arg("-S").arg(&src).arg("-B").arg(&build).args(["-G", "MinGW Makefiles", "-DCMAKE_C_COMPILER=clang", "-DCMAKE_BUILD_TYPE=Release"]);
    let r = rtprep::util::run(&mut c, 0).unwrap_or_else(|e| rtprep::util::Out { code: Some(1), stdout: String::new(), stderr: e.to_string(), timed_out: false });
    if r.code != Some(0) {
        println!("{} {}", tail_chars(&r.stdout, 2000), tail_chars(&r.stderr, 2000));
        return 2;
    }
    let mut c = Command::new(&cmake);
    c.arg("--build").arg(&build).args(["--target", "texture_unit", "texture_check", "-j", "4"]);
    let r = rtprep::util::run(&mut c, 0).unwrap_or_else(|e| rtprep::util::Out { code: Some(1), stdout: String::new(), stderr: e.to_string(), timed_out: false });
    if r.code != Some(0) {
        println!("{} {}", tail_chars(&r.stdout, 3000), tail_chars(&r.stderr, 3000));
        return 2;
    }
    let exe = {
        let e = build.join("texture_unit.exe");
        if e.exists() {
            e
        } else {
            std::fs::read_dir(&build).ok().and_then(|d| d.flatten().map(|e| e.path()).find(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("texture_unit")).unwrap_or(false))).unwrap_or(e)
        }
    };
    let r = match rtprep::util::run_timeout(&mut Command::new(&exe), 0, Some(Duration::from_secs(600)), false) {
        Ok(r) if !r.timed_out => r,
        _ => {
            eprintln!("TimeoutExpired: texture_unit");
            return 1;
        }
    };
    println!("{}", r.stdout);
    let out = &r.stdout;
    let passed = Regex::new(r"(?m)^PASS ").unwrap().find_iter(out).count();
    let failed = Regex::new(r"(?m)^FAIL [a-z_0-9]+\r?$").unwrap().find_iter(out).count();
    let m = Regex::new(r"SUMMARY passed (\d+) failed (\d+)").unwrap().is_match(out);
    let ok = r.code == Some(0) && m && failed == 0;
    println!("texture tests: {} ({} passed, {} failed)", if ok { "PASS" } else { "FAIL" }, passed, failed);
    if let Some(rep) = report {
        let v = json!({"passed": passed, "failed": failed, "ok": ok, "exit": r.code.unwrap_or(-1)});
        let _ = write_text_crlf(Path::new(&rep), &dumps(&v, Some(1), false));
    }
    if ok {
        0
    } else {
        1
    }
}

pub fn difficulty_plus(args: &[String]) -> i32 {
    let root = project_root();
    let out = PathBuf::from(format!(r"{}\datatbl_tests", BUILD));
    let data = match args.first() {
        Some(a) => resolve(Path::new(a)),
        None => PathBuf::from(r"A:\AI\Recomps\smrpg-work\v101\romfs\Data\StreamingAssets\data_tbl"),
    };
    let has_tbl = std::fs::read_dir(&data).map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().to_lowercase().ends_with(".tbl"))).unwrap_or(false);
    if !data.is_dir() || !has_tbl {
        println!("NOT_RUN: A: data_tbl fixtures are unavailable");
        return 3;
    }
    if !root.join("tools").join("datatbl").join("nrbf.c").is_file() {
        println!("RED: tools/datatbl/nrbf.c is not implemented");
        return 1;
    }
    let clang = match which("clang") {
        Some(c) => c,
        None => {
            println!("NOT_RUN: clang is unavailable");
            return 3;
        }
    };
    let _ = std::fs::create_dir_all(&out);
    let exe = out.join("test_difficulty_plus.exe");
    let mut cmd = Command::new(clang);
    cmd.args(["-O1", "-g", "-Wall", "-Wextra", "-std=gnu11"])
        .arg(root.join("tests").join("mods").join("test_difficulty_plus.c"))
        .arg(root.join("tools").join("datatbl").join("nrbf.c"))
        .arg(root.join("runtime").join("mods").join("datatbl_overlay.c"))
        .arg(root.join("runtime").join("platform").join("overlay").join("options.c"))
        .arg("-o")
        .arg(&exe);
    let (rc, text, _) = match run_merged(&mut cmd, 0, None) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    if rc != Some(0) {
        println!("BUILD FAILED (difficulty_plus tests)\n{}", tail_chars(&text, 4000));
        return 1;
    }
    let mut c = Command::new(&exe);
    c.arg(&data).arg(&out);
    match run_merged(&mut c, 0, None) {
        Ok((code, text, _)) => {
            print!("{}", text);
            code.unwrap_or(1)
        }
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

pub fn postgame(_args: &[String]) -> i32 {
    let root = project_root();
    let out = PathBuf::from(format!(r"{}\postgame_tests", BUILD));
    let saves = PathBuf::from(r"A:\AI\Recomps\smrpg-work\save\test_postgame");
    let clang = match which("clang") {
        Some(c) => c,
        None => {
            println!("NOT_RUN: clang not found");
            return 3;
        }
    };
    let _ = std::fs::create_dir_all(&out);
    let _ = std::fs::create_dir_all(&saves);
    let exe = out.join("test_postgame.exe");
    let mut cmd = Command::new(clang);
    cmd.args(["-O1", "-g", "-Wall", "-Wextra", "-std=gnu11"])
        .arg(root.join("tests").join("mods").join("test_postgame.c"))
        .arg(root.join("runtime").join("mods").join("postgame.c"))
        .arg("-o")
        .arg(&exe);
    let p = match rtprep::util::run(&mut cmd, FLAGS) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    if p.code != Some(0) {
        println!("{}{}", p.stdout, p.stderr);
        println!("FAIL: build");
        return 1;
    }
    if !p.stderr.trim().is_empty() {
        println!("{}", p.stderr.trim());
    }
    let mut c = Command::new(&exe);
    c.arg(&saves);
    match rtprep::util::run_timeout(&mut c, FLAGS, Some(Duration::from_secs(120)), false) {
        Ok(r) if !r.timed_out => {
            println!("{}", r.stdout.trim());
            if r.code == Some(0) {
                0
            } else {
                1
            }
        }
        _ => {
            eprintln!("TimeoutExpired: test_postgame");
            1
        }
    }
}

// ---- postgame real-save round trip ----

fn load(p: &Path) -> Result<Value, String> {
    let mut b = std::fs::read(p).map_err(|e| e.to_string())?;
    if b.starts_with(&[0xff, 0xfe]) {
        b.drain(..2);
    }
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    serde_json::from_str(&String::from_utf16(&units).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn walk(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => walk(p, q, &format!("{}/{}", path, k), out),
                    _ => out.push(format!("{}/{} (key added or removed)", path, k)),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                out.push(format!("{}[len] {} -> {}", path, x.len(), y.len()));
            }
            for i in 0..x.len().min(y.len()) {
                walk(&x[i], &y[i], &format!("{}[{}]", path, i), out);
            }
        }
        _ => {
            if a != b {
                out.push(path.to_string());
            }
        }
    }
}

pub fn postgame_realsave(argv: &[String]) -> i32 {
    let root = project_root();
    let args: Vec<&String> = argv.iter().filter(|x| !x.starts_with("--")).collect();
    if args.is_empty() {
        println!("usage: testrun postgame-realsave SAVE_FILE [--work DIR]  (see tests/mods/run_postgame_realsave.py)");
        return 1;
    }
    let src = args[0];
    let work_arg = flag_value(argv, "--work");
    let work = match &work_arg {
        Some(w) => PathBuf::from(w),
        None => std::env::temp_dir().join(format!("pg_real_{}", std::process::id())),
    };
    let _ = std::fs::create_dir_all(&work);
    let clang = match which("clang") {
        Some(c) => c,
        None => {
            println!("NOT_RUN: clang not found");
            return 3;
        }
    };
    let exe = work.join("postgame_save_tool.exe");
    let mut cmd = Command::new(clang);
    cmd.args(["-O1", "-Wall", "-std=gnu11"])
        .arg(root.join("tests").join("mods").join("postgame_save_tool.c"))
        .arg(root.join("runtime").join("mods").join("postgame.c"))
        .arg("-o")
        .arg(&exe);
    let p = rtprep::util::run(&mut cmd, FLAGS).unwrap();
    if p.code != Some(0) {
        println!("{}{}\nFAIL: build", p.stdout, p.stderr);
        return 1;
    }
    let orig = work.join("orig.save");
    let _ = std::fs::copy(src, &orig);
    let (on1, on2) = (work.join("on1.save"), work.join("on2.save"));
    let mut fails: Vec<String> = Vec::new();
    let run = |a: &Path, b: &Path, x: &[&str]| rtprep::util::run(Command::new(&exe).arg(a).arg(b).args(x), FLAGS).unwrap();
    let r = run(&orig, &work.join("off.save"), &["off"]);
    if r.code != Some(3) || work.join("off.save").exists() {
        fails.push(format!("off: gate did not return NULL (rc {})", r.code.unwrap_or(-1)));
    }
    let r = run(&orig, &on1, &[]);
    if r.code != Some(0) {
        println!("{}", r.stdout);
        println!("FAIL: option on did not recognize the save (rc {})", r.code.unwrap_or(-1));
        return 1;
    }
    println!("{}", r.stdout.trim());
    let (a, b) = match (load(&orig), load(&on1)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    let mut diffs = Vec::new();
    walk(&a, &b, "", &mut diffs);
    const FLAGS_KEY: &str = "_global_flag_save";
    let gate: [(usize, bool); 5] = [(2312, true), (2025, true), (2026, true), (2027, true), (2311, false)];
    let flags = |v: &Value| -> Vec<bool> { v[FLAGS_KEY].as_array().map(|x| x.iter().map(|b| b.as_bool().unwrap_or(false)).collect()).unwrap_or_default() };
    let (fl_a, fl_b) = (flags(&a), flags(&b));
    let mut allowed: Vec<usize> = Vec::new();
    for i in 0..fl_a.len().max(fl_b.len()).max(2313) {
        let va = fl_a.get(i).copied().unwrap_or(false);
        let vb = fl_b.get(i).copied().unwrap_or(false);
        if va != vb {
            match gate.iter().find(|g| g.0 == i) {
                Some(g) if g.1 == vb => {}
                _ => fails.push(format!("flag {} changed to {}, not a gate flag", i, if vb { "True" } else { "False" })),
            }
            allowed.push(i);
        }
    }
    let prefix = format!("/{}", FLAGS_KEY);
    let others: Vec<&String> = diffs.iter().filter(|d| !d.starts_with(&prefix)).collect();
    if !others.is_empty() {
        let first: Vec<String> = others.iter().take(5).map(|s| repr_str(s)).collect();
        fails.push(format!("{} non-flag fields differ: [{}]", others.len(), first.join(", ")));
    }
    if fl_b.len() < fl_a.len() {
        fails.push("flag array shrank".into());
    }
    if fl_b.len() > fl_a.len() && fl_b[fl_a.len()..].iter().any(|x| *x) && !(fl_a.len()..fl_b.len()).any(|i| gate.iter().any(|g| g.0 == i)) {
        fails.push("padding is not false".into());
    }
    let second = run(&on1, &on2, &[]);
    if second.code != Some(0) || std::fs::read(&on1).ok() != std::fs::read(&on2).ok() {
        fails.push("second pass changed the bytes".into());
    }
    allowed.sort();
    let py = |v: &Value| if v.is_null() { "None".to_string() } else { v.to_string() };
    println!(
        "gate flags changed: [{}]; other fields differing: {}; array length {} -> {}; chapter {} -> {}",
        allowed.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "),
        others.len(),
        fl_a.len(),
        fl_b.len(),
        py(&a["_chapter_number"]),
        py(&b["_chapter_number"])
    );
    if args.len() <= 1 && work_arg.is_none() {
        let _ = std::fs::remove_dir_all(&work);
    }
    println!("{}", if fails.is_empty() { "PASS".to_string() } else { format!("FAIL: {}", fails.join("; ")) });
    if fails.is_empty() {
        0
    } else {
        1
    }
}
