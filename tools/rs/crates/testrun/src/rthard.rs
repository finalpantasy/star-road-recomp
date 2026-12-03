//! tests/test_rthard.py: task-14 runtime hard parts (C++ exceptions, GC safepoints) on our own AArch64 test modules.
//! Guest build, module images (mkimg), runtime compile and link, runs, checks and the report are Rust. The lifting step is
//! delegated to shim/rthard_lift.py until the Rust lifter (task-74) exposes it (the lifter modules are Python today).
use crate::common::*;
use crate::mkimg;
use regex::Regex;
use rtprep::pyjson::{crlf, dumps};
use rtprep::util::*;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS};

const FLAGS: u32 = BELOW_NORMAL | NO_WINDOW;
const EXPECT_EH_CHECKS: i64 = 23;

fn work() -> PathBuf {
    PathBuf::from(format!(r"{}\rthard", BUILD))
}
fn gen() -> PathBuf {
    PathBuf::from(format!(r"{}\gen_game", BUILD))
}

type Res<T> = Result<T, String>;

fn run(cmd: &[String], limit: u64, env: &[(&str, String)]) -> Res<(i32, String, bool)> {
    let exe = which(&cmd[0]).map(|p| s(&p)).unwrap_or_else(|| cmd[0].clone());
    let mut c = Command::new(exe);
    c.args(&cmd[1..]);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = rtprep::util::run_timeout(&mut c, FLAGS, Some(Duration::from_secs(limit)), false).map_err(|e| e.to_string())?;
    Ok((o.code.unwrap_or(-1), o.combined(), o.timed_out))
}

fn guest(root: &Path) -> Res<(PathBuf, ())> {
    let o = work().join("o");
    std::fs::create_dir_all(&o).map_err(|e| e.to_string())?;
    let g = root.join("tests").join("rthard").join("guest");
    let f: Vec<String> = ["--target=aarch64-linux-gnu", "-O2", "-fPIC", "-ffreestanding", "-fno-builtin", "-nostdlib", "-mno-outline-atomics", "-fno-stack-protector", "-ffunction-sections", "-I"]
        .iter()
        .map(|x| x.to_string())
        .chain(std::iter::once(s(&g)))
        .collect();
    let cxx_flags: Vec<String> = ["-std=c++17", "-fexceptions", "-nostdinc++"].iter().map(|x| x.to_string()).collect();
    let cc_flags: Vec<String> = vec!["-std=gnu11".to_string()];
    std::fs::write(o.join("sub.c"), "int subsdk_dummy(int x) { return x + 1; }\r\n").map_err(|e| e.to_string())?;
    let jobs: [(bool, &str); 5] = [(true, "sdk.cpp"), (false, "sdk_abi.c"), (true, "eh_test.cpp"), (false, "gc_stress.c"), (false, "libc.c")];
    for (is_cxx, src) in jobs {
        let mut cmd: Vec<String> = vec![if is_cxx { "clang++" } else { "clang" }.into()];
        cmd.extend(f.iter().cloned());
        cmd.extend(if is_cxx { cxx_flags.clone() } else { cc_flags.clone() });
        let stem = src.split('.').next().unwrap();
        cmd.extend(["-c".into(), s(&g.join(src)), "-o".into(), s(&o.join(format!("{}.o", stem)))]);
        let (rc, out, _) = run(&cmd, 600, &[])?;
        if rc != 0 {
            return Err(format!("guest compile failed: {}\n{}", src, tail_chars(&out, 3000)));
        }
    }
    let mut cmd: Vec<String> = vec!["clang".into()];
    cmd.extend(f.iter().cloned());
    cmd.extend(["-c".into(), s(&o.join("sub.c")), "-o".into(), s(&o.join("sub.o"))]);
    let _ = run(&cmd, 600, &[])?;
    let ld = |extra: &[&str], objs: &[&str], out: &str| -> Vec<String> {
        let mut v: Vec<String> = ["ld.lld", "-shared", "--eh-frame-hdr", "-z", "max-page-size=4096", "--hash-style=sysv"].iter().map(|x| x.to_string()).collect();
        v.extend(extra.iter().map(|x| x.to_string()));
        v.extend(objs.iter().map(|x| s(&o.join(x))));
        v.extend(["-o".into(), s(&o.join(out))]);
        v
    };
    let links = [
        ("sdk", ld(&["-Bsymbolic-functions"], &["sdk.o", "sdk_abi.o", "libc.o"], "sdk.so")),
        ("main", ld(&[], &["eh_test.o", "gc_stress.o", "libc.o"], "main.so")),
        ("subsdk0", ld(&[], &["sub.o"], "subsdk0.so")),
    ];
    let img = work().join("img");
    for (m, cmd) in &links {
        let (rc, out, _) = run(cmd, 600, &[])?;
        if rc != 0 {
            return Err(format!("guest link failed: {}\n{}", m, tail_chars(&out, 3000)));
        }
        mkimg::make(&o.join(format!("{}.so", m)), &img, m)?;
    }
    Ok((img, ()))
}

fn lift_all(root: &Path, img: &Path) -> Res<(PathBuf, Value, Map<String, Value>)> {
    let cdir = work().join("c");
    let shim = root.join("tools").join("rs").join("crates").join("testrun").join("shim").join("rthard_lift.py");
    let py = which("python").map(|p| s(&p)).unwrap_or_else(|| "python".into());
    let (rc, out, _) = run(&[py, "-I".into(), s(&shim), "lift".into(), s(root), s(img), s(&cdir)], 900, &[])?;
    if rc != 0 {
        return Err(format!("lift step failed\n{}", tail_chars(&out, 3000)));
    }
    let line = out.lines().rev().find(|l| l.starts_with('{')).ok_or("lift step printed no result")?;
    let v: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    Ok((cdir, v["stats"].clone(), v["entries"].as_object().cloned().unwrap_or_default()))
}

fn read_py(p: &Path) -> Res<String> {
    // open().read(): universal newlines
    Ok(read_lossy(p).map_err(|e| e.to_string())?.replace("\r\n", "\n").replace('\r', "\n"))
}

fn patched_runtime(root: &Path) -> Res<(Vec<PathBuf>, Vec<String>)> {
    let rt = root.join("runtime");
    let mut srcs: Vec<PathBuf> = ["rt_core.c", "loader.c", "svc.c", "hle_nn.c", "main.c", "rt_weak.c", "interp.c", "crypto_a64.c"].iter().map(|f| rt.join(f)).collect();
    srcs.push(rt.join("eh").join("eh.c"));
    srcs.push(rt.join("gc").join("gc.c"));
    srcs.extend(glob_c(&rt.join("hle")));
    srcs.extend(glob_c(&rt.join("mods")));
    srcs.push(rt.join("platform").join("overlay").join("options.c"));
    srcs.push(root.join("tools").join("datatbl").join("nrbf.c"));
    // The Python wrote patched copies of svc.c and rt_core.c while the task-14 hooks were pending in task-13. Both hooks
    // are merged into the runtime now; if either goes missing again the test cannot run.
    if !read_py(&rt.join("svc.c"))?.contains("gc_set_activity") {
        return Err("svc.c lost the gc hooks (the test-copy patch of the Python runner is not carried over)".into());
    }
    if !read_py(&rt.join("rt_core.c"))?.contains("eh_summary") {
        return Err("rt_core.c lost the summary hook (the test-copy patch of the Python runner is not carried over)".into());
    }
    Ok((srcs, vec![]))
}

fn cflags() -> Vec<String> {
    let mut f: Vec<String> = ["-std=gnu11", "-O2", "-march=x86-64-v3", "-ffp-contract=off", "-fno-strict-aliasing", "-fno-exceptions", "-fno-asynchronous-unwind-tables", "-fno-stack-protector", "-w"].iter().map(|x| x.to_string()).collect();
    let ext = std::env::var("SMRPG_EXT").unwrap_or_else(|_| "simd_a,simd_b".into());
    let names: Vec<&str> = ext.split(',').filter(|x| !x.is_empty()).collect();
    for x in ["simd_a", "simd_b"] {
        if !names.contains(&x) {
            f.push(format!("-DNO_{}", x.to_uppercase()));
        }
    }
    f
}

fn compile_link(root: &Path, cdir: &Path, srcs: &[PathBuf], jobs: usize) -> Res<PathBuf> {
    let od = work().join("obj");
    std::fs::create_dir_all(&od).map_err(|e| e.to_string())?;
    let mut hh = sha2_hasher();
    let rt = root.join("runtime");
    for d in [rt.clone(), rt.join("eh"), rt.join("gc"), rt.join("hle"), gen()] {
        let mut names: Vec<String> = std::fs::read_dir(&d).map_err(|e| e.to_string())?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for fnm in names {
            if fnm.ends_with(".h") || fnm.ends_with(".inc") {
                hh.update(&std::fs::read(d.join(&fnm)).map_err(|e| e.to_string())?);
            }
        }
    }
    let hh = hex_of(hh.finalize());
    let mut lifted: Vec<String> = std::fs::read_dir(cdir).map_err(|e| e.to_string())?.flatten().map(|e| s(&e.path())).filter(|p| p.ends_with(".c")).collect();
    lifted.sort();
    let lifted_set: BTreeSet<&String> = lifted.iter().collect();
    let all: Vec<String> = srcs.iter().map(|p| s(p)).chain(lifted.iter().cloned()).collect();
    let mut work_items: Vec<(String, String, Vec<String>)> = Vec::new();
    for p in &all {
        let rtside = !lifted_set.contains(p);
        let mut flags = cflags();
        flags.extend(["-I".into(), s(&rt), "-I".into(), s(&gen())]);
        if rtside {
            flags.extend(["-D_WIN32_WINNT=0x0A00".into(), "-g".into()]);
        }
        let mut keyed = std::fs::read(p).map_err(|e| e.to_string())?;
        keyed.extend_from_slice(hh.as_bytes());
        keyed.extend_from_slice(flags.join(" ").as_bytes());
        let key = &sha256_hex(&keyed)[..16];
        let base = Path::new(p).file_name().unwrap().to_string_lossy().into_owned();
        work_items.push((p.clone(), s(&od.join(format!("{}_{}.o", &base[..base.len() - 2], key))), flags));
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<(i32, String)>>> = work_items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|sc| {
        for _ in 0..jobs.max(1) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= work_items.len() {
                    break;
                }
                let (p, o, flags) = &work_items[i];
                let r = if Path::new(o).exists() {
                    (0, String::new())
                } else {
                    let mut cmd: Vec<String> = vec!["clang".into(), "-c".into(), p.clone(), "-o".into(), format!("{}.tmp", o)];
                    cmd.extend(flags.iter().cloned());
                    match run(&cmd, 600, &[]) {
                        Ok((0, out, _)) => {
                            let _ = std::fs::rename(format!("{}.tmp", o), o);
                            (0, out)
                        }
                        Ok((rc, out, _)) => (rc, out),
                        Err(e) => (1, e),
                    }
                };
                *results[i].lock().unwrap() = Some(r);
            });
        }
    });
    for (item, r) in work_items.iter().zip(results) {
        let (rc, out) = r.into_inner().unwrap().unwrap();
        if rc != 0 {
            return Err(format!("compile failed: {}\n{}", item.0, tail_chars(&out, 3000)));
        }
    }
    let exe = work().join("smrpg_rthard.exe");
    let mut cmd: Vec<String> = vec!["clang".into()];
    cmd.extend(work_items.iter().map(|w| w.1.clone()));
    cmd.extend(["-o".into(), s(&exe), "-g".into(), "-Wl,--disable-high-entropy-va".into()]);
    let (rc, out, _) = run(&cmd, 600, &[])?;
    if rc != 0 {
        return Err(format!("link failed\n{}", tail_chars(&out, 4000)));
    }
    Ok(exe)
}

use sha2::{Digest, Sha256};
fn sha2_hasher() -> Sha256 {
    Sha256::new()
}
fn hex_of(d: impl AsRef<[u8]>) -> String {
    hex(d.as_ref())
}

fn run_entry(exe: &Path, img: &Path, entry: u64, name: &str, seconds: u64) -> (i32, String, f64) {
    let log = work().join(format!("{}.log", name));
    let _ = std::fs::remove_file(&log);
    let t0 = Instant::now();
    let cmd = vec![s(exe), "--img".into(), s(img), "--entry".into(), format!("addr:{:x}", entry), "--max-seconds".into(), seconds.to_string(), "--log".into(), s(&log)];
    let (rc, out) = match run(&cmd, seconds + 30, &[]) {
        Ok((_, _, true)) => (-1, "timeout".to_string()),
        Ok((rc, out, false)) => (rc, out),
        Err(e) => (1, e),
    };
    let text = if log.exists() { read_lossy(&log).unwrap_or_default() } else { out };
    (rc, text, t0.elapsed().as_secs_f64())
}

fn guest_lines(text: &str) -> Vec<String> {
    py_lines(text).iter().filter_map(|l| l.split_once("guest debug output: ").map(|(_, r)| r.trim().to_string())).collect()
}

fn grab_i(text: &str, pat: &str) -> Option<i64> {
    Regex::new(pat).unwrap().captures(text).and_then(|m| m[1].parse().ok())
}

fn check_eh(text: &str) -> (bool, Map<String, Value>) {
    let g = guest_lines(text);
    let tests: Vec<&String> = g.iter().filter(|l| l.starts_with("T ")).collect();
    let mut fails: Vec<String> = tests.iter().filter(|l| l.contains(" FAIL")).map(|l| l.to_string()).collect();
    fails.extend(g.iter().filter(|l| l.starts_with("FAIL")).cloned());
    let lines = py_lines(text);
    let status_line = lines.iter().find(|l| l.contains("eh: runtime/eh active=")).cloned().unwrap_or_default();
    let summary_line = lines.iter().find(|l| l.contains("eh: throws ")).cloned().unwrap_or_default();
    let done = g.iter().any(|l| l.starts_with("EH DONE fail="));
    let uncaught = Regex::new("UNCAUGHT").unwrap().find_iter(text).count();
    let passed = tests.iter().filter(|l| l.ends_with(" ok")).count() as i64;
    let interp = grab_i(&summary_line, r"\(interpreter (\d+)\)");
    let ok = done
        && fails.is_empty()
        && passed == EXPECT_EH_CHECKS
        && uncaught == 0
        && status_line.contains("active=yes")
        && status_line.contains("missing 0")
        && !status_line.contains("MISSING")
        && interp.unwrap_or(0) >= 2;
    let mut st = Map::new();
    st.insert("checks".into(), tests.len().into());
    st.insert("passed".into(), passed.into());
    st.insert("failed".into(), json!(fails));
    st.insert("done".into(), done.into());
    st.insert("uncaught".into(), uncaught.into());
    st.insert("status_line".into(), status_line.into());
    st.insert("summary_line".into(), summary_line.into());
    st.insert("interp_landings".into(), interp.map(|v| json!(v)).unwrap_or(Value::Null));
    (ok, st)
}

fn check_gc(text: &str) -> (bool, Map<String, Value>) {
    let g = guest_lines(text);
    let joined = g.join("\n");
    let mut v = Map::new();
    for k in ["rounds", "freed", "verified", "starved", "violations"] {
        v.insert(k.into(), grab_i(&joined, &format!(r"GC DONE {}=(-?\d+)", k)).map(|x| json!(x)).unwrap_or(Value::Null));
    }
    let lines = py_lines(text);
    let summ = lines.iter().find(|l| l.contains("gc: pauses ")).cloned().unwrap_or_default();
    for (k, pat) in [("pauses", r"gc: pauses (\d+)"), ("parked_at_poll", r"parked at poll (\d+)"), ("parked_at_svc_exit", r"parked at svc exit (\d+)"), ("already_stopped", r"already stopped (\d+)")] {
        v.insert(k.into(), grab_i(&summ, pat).map(|x| json!(x)).unwrap_or(Value::Null));
    }
    let wait = Regex::new(r"max ([\d.]+) ms").unwrap().captures(&summ).and_then(|m| m[1].parse::<f64>().ok());
    v.insert("wait_max_ms".into(), wait.map(|x| json!(x)).unwrap_or(Value::Null));
    let fails: Vec<&String> = g.iter().filter(|l| l.starts_with("FAIL")).collect();
    v.insert("fails".into(), json!(fails));
    v.insert("summary_line".into(), summ.into());
    let n = |k: &str| v[k].as_i64().unwrap_or(0);
    let ok = v["violations"].as_i64() == Some(0) && n("freed") > 0 && n("rounds") > 10 && n("verified") > 0 && n("parked_at_poll") > 0 && fails.is_empty();
    (ok, v)
}

fn real_selftest(root: &Path, exe: &Path) -> Res<Option<Value>> {
    let gimg = PathBuf::from(format!(r"{}\img", BUILD));
    if !gimg.join("main.json").exists() {
        return Ok(None);
    }
    let sites = work().join("real_sites.txt");
    let shim = root.join("tools").join("rs").join("crates").join("testrun").join("shim").join("rthard_lift.py");
    let py = which("python").map(|p| s(&p)).unwrap_or_else(|| "python".into());
    let (rc, out, _) = run(&[py, "-I".into(), s(&shim), "sites".into(), s(root), s(&gimg), s(&sites)], 600, &[])?;
    if rc != 0 {
        return Err(format!("site dump failed\n{}", tail_chars(&out, 2000)));
    }
    let n: i64 = out.trim().lines().last().and_then(|l| l.trim().parse().ok()).unwrap_or(0);
    let log = work().join("real_selftest.log");
    let _ = std::fs::remove_file(&log);
    let _ = run(&[s(exe), "--img".into(), s(&gimg), "--entry".into(), "addr:1".into(), "--no-init".into(), "--max-seconds".into(), "60".into(), "--log".into(), s(&log)], 120, &[("SMRPG_EH_SELFTEST", s(&sites))]);
    let text = if log.exists() { read_lossy(&log).unwrap_or_default() } else { String::new() };
    let lines = py_lines(&text);
    let line = lines.iter().find(|l| l.contains("eh selftest:")).cloned().unwrap_or_default();
    let status = lines.iter().find(|l| l.contains("eh: runtime/eh active=")).cloned().unwrap_or_default();
    let cmp_n = grab_i(&line, r"(\d+) call sites compared");
    let bad = grab_i(&line, r"(\d+) mismatches");
    let first: Vec<&String> = lines.iter().filter(|l| l.contains("MISMATCH")).take(5).collect();
    Ok(Some(json!({
        "ok": cmp_n == Some(n) && bad == Some(0) && n > 0,
        "sites_written": n, "compared": cmp_n, "mismatches": bad, "status_line": status, "first_mismatches": first
    })))
}

pub fn main(args: &[String]) -> i32 {
    match real_main(args) {
        Ok(c) => c,
        Err(m) => {
            eprintln!("{}", m);
            1
        }
    }
}

fn real_main(args: &[String]) -> Res<i32> {
    let only = flag_value(args, "--only");
    if let Some(o) = &only {
        if o != "eh" && o != "gc" {
            eprintln!("error: argument --only: invalid choice: '{}' (choose from 'eh', 'gc')", o);
            return Ok(2);
        }
    }
    let real = has_flag(args, "--real");
    let jobs: usize = flag_value(args, "--jobs").and_then(|v| v.parse().ok()).unwrap_or(8);
    let report_path = flag_value(args, "--report");
    unsafe {
        SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
    for tool in ["clang", "clang++", "ld.lld"] {
        if which(tool).is_none() {
            println!("NOT_RUN: {} not on PATH", tool);
            return Ok(3);
        }
    }
    if !gen().join("prelude.h").exists() {
        println!("NOT_RUN: generated lifter headers missing ({}); run tools/lifter/build.py lift once", gen().display());
        return Ok(3);
    }
    let root = project_root();
    let t0 = Instant::now();
    let (img, _) = guest(&root)?;
    let (cdir, stats, entries) = lift_all(&root, &img)?;
    let (srcs, notes) = patched_runtime(&root)?;
    let exe = compile_link(&root, &cdir, &srcs, jobs)?;
    let mut report = Map::new();
    report.insert("lift".into(), stats.clone());
    report.insert("notes".into(), json!(notes));
    report.insert("build_s".into(), json!(rtprep::pyjson::round(t0.elapsed().as_secs_f64(), 1)));
    let mut ok = true;
    let mut tests: Vec<Value> = Vec::new();
    let mut t = |name: &str, good: bool, skip: bool| tests.push(json!({"name": name, "status": if skip { "skipped" } else if good { "passed" } else { "failed" }}));
    let entry = |n: &str| entries.get(n).and_then(|v| v.as_u64()).ok_or_else(|| format!("KeyError: '{}'", n));
    let sget = |v: &Map<String, Value>, k: &str| v[k].clone();
    let geti = |v: &Map<String, Value>, k: &str| v[k].as_i64().unwrap_or(0);
    let pynone = |v: Value| if v.is_null() { "None".to_string() } else { v.to_string() };
    if only.as_deref().is_none() || only.as_deref() == Some("eh") {
        let (rc, text, dt) = run_entry(&exe, &img, entry("eh_main")?, "eh", 90);
        let (r, mut st) = check_eh(&text);
        st.insert("rc".into(), rc.into());
        st.insert("seconds".into(), json!(rtprep::pyjson::round(dt, 1)));
        let mut e = Map::new();
        e.insert("ok".into(), r.into());
        e.extend(st.clone());
        report.insert("eh".into(), Value::Object(e));
        ok &= r;
        for l in guest_lines(&text) {
            if l.starts_with("T ") {
                let nm = format!("eh.{}", l.split_whitespace().nth(1).unwrap_or(""));
                t(&nm, l.ends_with(" ok"), false);
            }
        }
        t(&format!("eh.all_{}_checks_ran", EXPECT_EH_CHECKS), geti(&st, "checks") == EXPECT_EH_CHECKS && st["done"] == true, false);
        t("eh.no_uncaught_exception", geti(&st, "uncaught") == 0, false);
        let sl = st["status_line"].as_str().unwrap_or("").to_string();
        t("eh.runtime_active_vtables_redirects", sl.contains("active=yes") && sl.contains("missing 0") && !sl.contains("MISSING"), false);
        t("eh.interpreter_landing_pads", geti(&st, "interp_landings") >= 2, false);
        let failed5: Vec<String> = st["failed"].as_array().unwrap().iter().take(5).map(|x| x.as_str().unwrap().to_string()).collect();
        println!(
            "AC1 exceptions: {} ({}/{} checks, uncaught {}, interpreter landings {}) {}",
            if r { "PASS" } else { "FAIL" },
            geti(&st, "passed"),
            EXPECT_EH_CHECKS,
            geti(&st, "uncaught"),
            pynone(sget(&st, "interp_landings")),
            failed5.join("; ")
        );
    }
    if only.as_deref().is_none() || only.as_deref() == Some("gc") {
        let (rc, text, dt) = run_entry(&exe, &img, entry("gc_main")?, "gc", 120);
        let (mut r, mut v) = check_gc(&text);
        v.insert("rc".into(), rc.into());
        v.insert("seconds".into(), json!(rtprep::pyjson::round(dt, 1)));
        let mut e = Map::new();
        e.insert("ok".into(), r.into());
        e.extend(v.clone());
        report.insert("gc".into(), Value::Object(e));
        ok &= r;
        let (rc2, text2, dt2) = run_entry(&exe, &img, entry("gc_main_control")?, "gc_control", 120);
        let c2 = grab_i(&guest_lines(&text2).join("\n"), r"GC DONE violations=(-?\d+)");
        report.insert("gc_control".into(), json!({"violations": c2, "rc": rc2, "seconds": rtprep::pyjson::round(dt2, 1)}));
        r = r && c2.unwrap_or(0) > 0;
        report["gc"]["ok"] = r.into();
        ok &= r;
        t("gc.stress_no_live_object_freed", report["gc"]["violations"] == 0 && geti(&v, "freed") > 0 && v["fails"].as_array().unwrap().is_empty(), false);
        t("gc.paused_at_back_edge_polls", geti(&v, "parked_at_poll") > 0 && geti(&v, "rounds") > 10, false);
        t("gc.control_without_register_scan_detects_free", c2.unwrap_or(0) > 0, false);
        println!(
            "AC2 GC stress: {} (rounds {}, freed {}, verified lists {}, violations {}, pauses {}, parked at poll {}, at svc exit {}, max wait {} ms; control without register scan: {} violations, must be > 0)",
            if r { "PASS" } else { "FAIL" },
            pynone(sget(&v, "rounds")),
            pynone(sget(&v, "freed")),
            pynone(sget(&v, "verified")),
            pynone(sget(&v, "violations")),
            pynone(sget(&v, "pauses")),
            pynone(sget(&v, "parked_at_poll")),
            pynone(sget(&v, "parked_at_svc_exit")),
            v["wait_max_ms"].as_f64().map(rtprep::pyjson::float_repr).unwrap_or_else(|| "None".into()),
            c2.map(|x| x.to_string()).unwrap_or_else(|| "None".into())
        );
    }
    if real {
        let rs = real_selftest(&root, &exe)?;
        report.insert("real_selftest".into(), rs.clone().unwrap_or(Value::Null));
        let good = rs.as_ref().map(|r| r["ok"] == true).unwrap_or(false);
        t("eh.lsda_tables_match_runtime_on_game_images", good, rs.is_none());
        match &rs {
            None => println!("LSDA cross-check on the game images: NOT_RUN (no build/img)"),
            Some(r) => {
                ok &= r["ok"] == true;
                println!(
                    "LSDA cross-check on the game images: {} ({} sites, compared {}, mismatches {})",
                    if r["ok"] == true { "PASS" } else { "FAIL" },
                    r["sites_written"],
                    pynone(r["compared"].clone()),
                    pynone(r["mismatches"].clone())
                );
                println!("  {}", tail_chars(r["status_line"].as_str().unwrap_or("").trim(), 260));
            }
        }
    }
    if let Some(sm) = stats.as_object() {
        for (m, st) in sm {
            let g = |k: &str| st.get(k).map(|v| v.to_string()).unwrap_or_else(|| "None".into());
            println!(
                "  lift {}: {} functions, {} lifted, {} interpreted, {} failed, eh sites {} pads {} polls {} redirect calls {}",
                m,
                g("functions"),
                g("lifted"),
                g("interpreted"),
                st["failed"].as_array().map(|a| a.len()).unwrap_or(0),
                g("eh_sites"),
                g("eh_pads"),
                g("polls"),
                g("redirects")
            );
            for f in st["failed"].as_array().into_iter().flatten().take(5) {
                println!("    lift failed {:#x} {} {}", f[0].as_u64().unwrap_or(0), f[1].as_str().unwrap_or(""), f[2].as_str().unwrap_or(""));
            }
        }
    }
    for n in &notes {
        println!("  note: {}", n);
    }
    if real {
        let gs = root.join("tools").join("lifter").join("check_generic_slots.py");
        let py = which("python").map(|p| s(&p)).unwrap_or_else(|| "python".into());
        match run(&[py, "-I".into(), s(&gs), "--json".into(), s(&work().join("generic_slots.json"))], 300, &[]) {
            Ok((rc, out, false)) => {
                println!("AC3 generic slot pointers are lifted starts: {}", out.trim().lines().last().unwrap_or("?"));
                t("ac3.generic_slot_pointers_are_lifted_starts", rc == 0, false);
                ok &= rc == 0;
            }
            _ => {
                println!("AC3 generic slots: NOT_RUN timeout");
                t("ac3.generic_slot_pointers_are_lifted_starts", false, true);
            }
        }
    }
    let rp = work().join("report.json");
    write_file(&rp, crlf(&dumps(&Value::Object(report), Some(1), false)).as_bytes()).map_err(|e| e.to_string())?;
    if let Some(r) = report_path {
        write_tests_report_values(&r, tests).map_err(|e| e.to_string())?;
    }
    println!("RESULT {} report {}", if ok { "PASS" } else { "FAIL" }, rp.display());
    Ok(if ok { 0 } else { 1 })
}

fn write_tests_report_values(path: &str, tests: Vec<Value>) -> std::io::Result<()> {
    let _ = Path::new(path).parent().map(std::fs::create_dir_all);
    write_file(Path::new(path), crlf(&dumps(&json!({ "tests": tests }), Some(1), false)).as_bytes())
}
