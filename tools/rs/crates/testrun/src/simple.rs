//! tests/test_inputs.py, test_no_reuse.py, test_sync.py, test_runtime_boot.py.
use crate::common::*;
use regex::Regex;
use rtprep::pyjson::repr_list;
use rtprep::util::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn walk_files(dir: &Path, f: &mut dyn FnMut(&Path, u64)) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if let Ok(m) = e.metadata() {
                if m.is_dir() {
                    walk_files(&p, f);
                } else if m.is_file() {
                    f(&p, m.len());
                }
            }
        }
    }
}

pub fn inputs(args: &[String]) -> i32 {
    let report = match flag_value(args, "--report") {
        Some(r) => r,
        None => {
            eprintln!("error: the following arguments are required: --report");
            return 2;
        }
    };
    let full = has_flag(args, "--full-dumps");
    let root = project_root();
    let spec: Value = match std::fs::read(root.join("tools").join("inputs.json")).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("tools/inputs.json: {}", e);
            return 1;
        }
    };
    let work = PathBuf::from(env_or("SMRPG_WORK", spec["work_root_default"].as_str().unwrap_or("")));
    let mut tests: Vec<Value> = Vec::new();
    if let Some(d) = spec["dumps"].as_object() {
        for (key, d) in d {
            let p = root.join(d["path"].as_str().unwrap_or(""));
            if !p.is_file() {
                tests.push(test(&format!("dump {} present", key), false, "missing"));
                continue;
            }
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            tests.push(test(&format!("dump {} size", key), Some(size) == d["size"].as_u64(), &size.to_string()));
            if full {
                let ok = sha256_file(&p).ok().as_deref() == d["sha256"].as_str();
                tests.push(test(&format!("dump {} sha256", key), ok, ""));
            }
        }
    }
    if let Some(ex) = spec["extracted"].as_object() {
        for (rel, want) in ex {
            let p = work.join(rel);
            if !p.is_file() {
                tests.push(test(&format!("extracted {}", rel), false, "missing; run extraction (task-1)"));
                continue;
            }
            let got = sha256_file(&p).unwrap_or_default();
            tests.push(test(&format!("extracted {}", rel), Some(got.as_str()) == want.as_str(), &head_chars(&got, 16)));
        }
    }
    let romfs = work.join(spec["romfs"]["dir"].as_str().unwrap_or(""));
    let (mut count, mut total) = (0u64, 0u64);
    if romfs.is_dir() {
        walk_files(&romfs, &mut |_, n| {
            count += 1;
            total += n;
        });
    }
    tests.push(test("romfs file count", Some(count) == spec["romfs"]["file_count"].as_u64(), &count.to_string()));
    tests.push(test("romfs total bytes", Some(total) == spec["romfs"]["total_bytes"].as_u64(), &total.to_string()));
    let meta = romfs.join("Data").join("Managed").join("Metadata").join("global-metadata.dat");
    let mut ok = false;
    if meta.is_file() {
        use std::io::Read;
        let mut head = [0u8; 8];
        if std::fs::File::open(&meta).and_then(|mut f| f.read_exact(&mut head)).is_ok() {
            ok = head[..4] == [0xaf, 0x1b, 0xb1, 0xfa] && Some(u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64) == spec["title"]["il2cpp_metadata_version"].as_u64();
        }
    }
    tests.push(test("il2cpp metadata magic and version", ok, ""));
    let failed: Vec<String> = tests.iter().filter(|t| t["status"] != "passed").map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let n = tests.len();
    if let Err(e) = write_tests_report(&report, tests, 1) {
        eprintln!("{}", e);
        return 1;
    }
    println!("{}/{} passed{}", n - failed.len(), n, if failed.is_empty() { String::new() } else { format!("; failed: {}", repr_list(&failed)) });
    if failed.is_empty() {
        0
    } else {
        1
    }
}

pub fn no_reuse(args: &[String]) -> i32 {
    let report = match flag_value(args, "--report") {
        Some(r) => r,
        None => {
            eprintln!("error: the following arguments are required: --report");
            return 2;
        }
    };
    let root = project_root();
    let mut c = Command::new("git");
    c.arg("ls-files").arg("-z").current_dir(&root);
    let o = match rtprep::util::run(&mut c, 0) {
        Ok(o) if o.code == Some(0) => o,
        Ok(o) => {
            eprintln!("git ls-files failed: {}", o.stderr);
            return 1;
        }
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    let files: Vec<&str> = o.stdout.split('\0').filter(|f| !f.is_empty()).collect();
    // The marker is assembled at run time so this source never contains it (the Python guard skipped its own file by name).
    let marker = format!("{}{}", "STAR-ROAD-", "REUSED");
    let under: Vec<&str> = files.iter().copied().filter(|f| f.starts_with("reuse/")).collect();
    let mut marked: Vec<&str> = Vec::new();
    for f in &files {
        let p = root.join(f);
        let m = match std::fs::metadata(&p) {
            Ok(m) if m.is_file() => m,
            _ => continue,
        };
        if *f == "tests/test_no_reuse.py" || m.len() > 4_000_000 {
            continue;
        }
        if let Ok(b) = std::fs::read(&p) {
            if b.windows(marker.len()).any(|w| w == marker.as_bytes()) {
                marked.push(f);
            }
        }
    }
    let join10 = |v: &[&str]| v.iter().take(10).copied().collect::<Vec<_>>().join(", ");
    let tests = vec![
        serde_json::json!({"name": "no tracked files under reuse/", "status": if under.is_empty() { "passed" } else { "failed" }, "detail": join10(&under)}),
        serde_json::json!({"name": format!("no tracked file carries {}", marker), "status": if marked.is_empty() { "passed" } else { "failed" }, "detail": join10(&marked)}),
    ];
    let bad: Vec<String> = tests.iter().filter(|t| t["status"] != "passed").map(|t| t["name"].as_str().unwrap().to_string()).collect();
    if let Err(e) = write_tests_report(&report, tests, 1) {
        eprintln!("{}", e);
        return 1;
    }
    println!("no-reuse guard: {}", if bad.is_empty() { "PASS".to_string() } else { format!("FAIL {}", bad.join("; ")) });
    if bad.is_empty() {
        0
    } else {
        1
    }
}

const TEST_FLAGS: u32 = BELOW_NORMAL | NO_WINDOW;

fn runtime_sources(root: &Path, with_main: bool) -> Vec<PathBuf> {
    let src = root.join("runtime");
    let mut v: Vec<PathBuf> = ["rt_core.c", "loader.c", "svc.c", "hle_nn.c"].iter().map(|f| src.join(f)).collect();
    if with_main {
        v.push(src.join("main.c"));
    }
    v.push(src.join("rt_weak.c"));
    for d in ["hle", "eh", "gc", "mods"] {
        v.extend(glob_c(&src.join(d)));
    }
    v.push(src.join("platform").join("overlay").join("options.c"));
    v.push(root.join("tools").join("datatbl").join("nrbf.c"));
    v
}

pub fn sync(args: &[String]) -> i32 {
    let report = match flag_value(args, "--report") {
        Some(r) => r,
        None => {
            eprintln!("error: the following arguments are required: --report");
            return 2;
        }
    };
    let root = project_root();
    let work = PathBuf::from(env_or("SMRPG_TEST_DIR", &format!(r"{}\test_sync", BUILD)));
    let gen = PathBuf::from(env_or("SMRPG_GEN_DIR", &format!(r"{}\gen_game", BUILD)));
    let _ = std::fs::create_dir_all(&work);
    let clang = match which("clang") {
        Some(c) => c,
        None => {
            eprintln!("clang not on PATH");
            return 1;
        }
    };
    let exe = work.join("test_sync.exe");
    let mut cmd = Command::new(clang);
    cmd.args(["-std=gnu11", "-O2", "-g", "-march=x86-64-v3", "-ffp-contract=off", "-fno-strict-aliasing", "-w", "-D_WIN32_WINNT=0x0A00", "-I"])
        .arg(root.join("runtime"))
        .arg("-I")
        .arg(&gen)
        .args(runtime_sources(&root, false))
        .arg(root.join("tests").join("runtime").join("test_sync.c"))
        .arg("-o")
        .arg(&exe);
    let r = match rtprep::util::run(&mut cmd, TEST_FLAGS) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    let mut tests: Vec<Value> = Vec::new();
    let line = |name: &str, status: &str, detail: &str| serde_json::json!({"name": name, "status": status, "detail": detail});
    if r.code != Some(0) {
        let t = if r.stderr.is_empty() { &r.stdout } else { &r.stderr };
        tests.push(line("build test_sync", "failed", &tail_chars(t, 1500)));
    } else {
        let mut c = Command::new(&exe);
        let o = rtprep::util::run_timeout(&mut c, TEST_FLAGS, Some(Duration::from_secs(400)), false);
        let out = match o {
            Ok(o) if o.timed_out => {
                tests.push(line("test_sync process", "failed", "timed out after 400 s"));
                o.stdout
            }
            Ok(o) => {
                if !matches!(o.code, Some(0) | Some(1)) {
                    tests.push(line("test_sync process", "failed", &format!("exit {}\n{}", o.code.unwrap_or(-1), tail_chars(&format!("{}{}", o.stdout, o.stderr), 800))));
                }
                o.stdout
            }
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        let rx = Regex::new(r"^TEST (.+) (passed|failed|skipped) (.*)$").unwrap();
        for l in py_lines(&out) {
            if let Some(m) = rx.captures(&l) {
                tests.push(line(&m[1], &m[2], &m[3]));
            }
        }
        if !tests.iter().any(|t| t["status"] == "passed") {
            tests.push(line("test_sync produced results", "failed", &tail_chars(&out, 500)));
        }
    }
    let bad: Vec<String> = tests.iter().filter(|t| t["status"] == "failed").map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let printed: Vec<String> = tests
        .iter()
        .map(|t| format!("{:<8} {}: {}", t["status"].as_str().unwrap(), t["name"].as_str().unwrap(), head_chars(t["detail"].as_str().unwrap(), 120)))
        .collect();
    if let Err(e) = write_tests_report(&report, tests, 1) {
        eprintln!("{}", e);
        return 1;
    }
    for p in printed {
        println!("{}", p);
    }
    println!("sync tests: {}", if bad.is_empty() { "PASS".to_string() } else { format!("FAIL {}", bad.join("; ")) });
    if bad.is_empty() {
        0
    } else {
        1
    }
}

// ---- runtime boot ----

struct Sym(&'static str, u8, u8, u8, u64);
struct Rel(u64, u32, u32, i64);

#[allow(clippy::too_many_arguments)]
fn write_module(d: &Path, name: &str, size: usize, text: u64, rod: u64, dat: u64, syms: &[Sym], rels: &[Rel], init: Option<(u64, u64)>) -> std::io::Result<()> {
    std::fs::write(d.join(format!("{}.img", name)), vec![0u8; size])?;
    let mut all: Vec<&Sym> = Vec::new();
    let null = Sym("", 0, 0, 0, 0);
    all.push(&null);
    all.extend(syms.iter());
    let mut strtab = vec![0u8];
    let mut recs = Vec::new();
    for s in &all {
        let mut off = 0u32;
        if !s.0.is_empty() {
            off = strtab.len() as u32;
            strtab.extend_from_slice(s.0.as_bytes());
            strtab.push(0);
        }
        recs.extend_from_slice(&off.to_le_bytes());
        recs.extend_from_slice(&[s.1, s.2, s.3, 0]);
        recs.extend_from_slice(&s.4.to_le_bytes());
        recs.extend_from_slice(&0u64.to_le_bytes());
    }
    let mut sym = b"SYM0".to_vec();
    for v in [all.len() as u32, strtab.len() as u32, 0] {
        sym.extend_from_slice(&v.to_le_bytes());
    }
    sym.extend(recs);
    sym.extend(strtab);
    std::fs::write(d.join(format!("{}.sym", name)), sym)?;
    let mut rel = b"REL0".to_vec();
    for v in [rels.len() as u32, 0, 0] {
        rel.extend_from_slice(&v.to_le_bytes());
    }
    for r in rels {
        rel.extend_from_slice(&r.0.to_le_bytes());
        rel.extend_from_slice(&r.1.to_le_bytes());
        rel.extend_from_slice(&r.2.to_le_bytes());
        rel.extend_from_slice(&r.3.to_le_bytes());
    }
    std::fs::write(d.join(format!("{}.rel", name)), rel)?;
    let ia = init.unwrap_or((0, 0));
    let json = format!(
        "{{\n \"image_size\": {},\n \"text_size\": {},\n \"rodata_off\": {},\n \"rodata_size\": {},\n \"data_off\": {},\n \"data_size\": {},\n \"init_array\": {{\n  \"off\": {},\n  \"size\": {}\n }},\n \"fini_array\": {{\n  \"off\": 0,\n  \"size\": 0\n }}\n}}\n",
        size,
        text,
        rod,
        0x1000,
        dat,
        size as u64 - dat,
        ia.0,
        ia.1
    );
    // Python wrote this with write_text: CRLF on Windows.
    write_text_crlf(&d.join(format!("{}.json", name)), &json)
}

pub fn make_images(d: &Path) -> std::io::Result<()> {
    let syms = [
        Sym("_ZN2nn3hid10InitializeEv", 0, 1, 0, 0),
        Sym("memcpy", 0, 1, 0, 0),
        Sym("nninitStartup", 1, 1, 2, 0x200),
        Sym("__cxa_allocate_exception", 0, 1, 0, 0),
        Sym("__cxa_throw", 0, 1, 0, 0),
        Sym("__cxa_begin_catch", 0, 1, 0, 0),
        Sym("__cxa_end_catch", 0, 1, 0, 0),
        Sym("_ZN2nn2os14SomethingOtherEv", 0, 1, 0, 0),
    ];
    let rels = [
        Rel(0x2010, 1025, 1, 0),
        Rel(0x2008, 1026, 2, 0),
        Rel(0x2018, 1027, 0, 0x200),
        Rel(0x2020, 1026, 4, 0),
        Rel(0x2028, 1026, 5, 0),
        Rel(0x2030, 1026, 6, 0),
        Rel(0x2038, 1026, 7, 0),
        Rel(0x2040, 1026, 8, 0),
        Rel(0x3000, 1027, 0, 0x100),
    ];
    write_module(d, "main", 0x4000, 0x1000, 0x1000, 0x2000, &syms, &rels, Some((0x3000, 8)))?;
    write_module(d, "sdk", 0x2000, 0x1000, 0x1000, 0x1800, &[Sym("_ZN2nn4init5StartEmmPFvvES2_S2_", 1, 1, 2, 0x80)], &[], None)?;
    write_module(d, "subsdk0", 0x2000, 0x1000, 0x1000, 0x1800, &[], &[], None)
}

pub fn runtime_boot(_args: &[String]) -> i32 {
    match boot_inner() {
        Ok(()) => 0,
        Err(m) => {
            eprintln!("{}", m);
            1
        }
    }
}

fn boot_inner() -> Result<(), String> {
    let root = project_root();
    let work = PathBuf::from(env_or("SMRPG_TEST_DIR", &format!(r"{}\test_rt", BUILD)));
    let img = work.join("img");
    std::fs::create_dir_all(&img).map_err(|e| e.to_string())?;
    make_images(&img).map_err(|e| e.to_string())?;
    let exe = work.join("smrpg_boot_mock.exe");
    let clang = which("clang").ok_or("clang not on PATH")?;
    let mut cmd = Command::new(clang);
    cmd.args(["-std=c11", "-O1", "-g", "-Wall", "-Wno-comment", "-D_WIN32_WINNT=0x0A00", "-I"])
        .arg(root.join("runtime"))
        .args(runtime_sources(&root, true))
        .arg(root.join("tests").join("runtime").join("mock_game.c"))
        .arg("-o")
        .arg(&exe);
    let r = rtprep::util::run(&mut cmd, 0).map_err(|e| e.to_string())?;
    if r.code != Some(0) {
        println!("{}\n{}", r.stdout, r.stderr);
        return Err("build failed".into());
    }
    let mut c = Command::new(&exe);
    c.arg("--img").arg(&img).arg("--log").arg(work.join("boot_mock.log")).args(["--max-seconds", "30", "--entry", "start"]);
    let (rc, out, timed_out) = run_merged(&mut c, BELOW_NORMAL, Some(Duration::from_secs(45))).map_err(|e| e.to_string())?;
    if timed_out {
        return Err(format!("boot test timed out\n{}", out));
    }
    let rc = rc.unwrap_or(-1);
    let check = |cond: bool, msg: String| if cond { Ok(()) } else { Err(msg) };
    for need in [
        "module main    mapped at 0x7100000000",
        "relocated main",
        "STUB first call: _ZN2nn3hid10InitializeEv",
        "rtld: running init_array of main (1 entries)",
        "ctor main[0/1]",
        "svc 0x29 GetInfo",
        "svc 0x01 SetHeapSize",
        "svc 0x08 CreateThread",
        "guest thread",
        "svc 0x18 WaitSynchronization",
        "UNIMPLEMENTED svc 0x7f",
        "C++ throw:",
        "HLE first call: memcpy",
        "STUB first call: _ZN2nn2os14SomethingOtherEv",
    ] {
        check(out.contains(need), format!("missing in log: {}\n{}", need, tail_chars(&out, 3000)))?;
    }
    check(out.contains("mock: NOT REACHED"), format!("guest did not continue past the unresolved nn import\n{}", tail_chars(&out, 2000)))?;
    check(out.contains("STUB first call: _ZN2nn3hid10InitializeEv"), "unresolved nn import was not stubbed".into())?;
    check(!out.contains("FATAL"), format!("fatal in log\n{}", tail_chars(&out, 3000)))?;
    check(rc == 1, format!("exit code {}\n{}", rc, tail_chars(&out, 3000)))?;
    println!("runtime boot test: PASS ({} log lines)", out.matches('\n').count());
    Ok(())
}
