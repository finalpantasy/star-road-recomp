//! Runners for the compiled C checks (port of tests/test_crypto_a64.py).
use crate::build::Cfg;
use crate::json::{self, Value};
use std::process::Command;

fn tail(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

pub fn crypto_a64(cfg: &Cfg, report: &str) -> Result<i32, String> {
    let work = std::env::var("SMRPG_TEST_DIR").unwrap_or_else(|_| "A:/AI/Recomps/smrpg-work/build/test_crypto".to_string());
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let exe = format!("{}/test_crypto_a64.exe", work);
    let r = Command::new("clang")
        .args(["-O1", "-w"])
        .arg(cfg.root.join("tests").join("runtime").join("test_crypto_a64.c"))
        .arg(cfg.root.join("runtime").join("crypto_a64.c"))
        .arg("-o")
        .arg(&exe)
        .output()
        .map_err(|e| format!("clang not on PATH: {}", e))?;
    let (name, status, detail);
    if !r.status.success() {
        let s = if r.stderr.is_empty() { String::from_utf8_lossy(&r.stdout).to_string() } else { String::from_utf8_lossy(&r.stderr).to_string() };
        name = "build test_crypto_a64";
        status = "failed";
        detail = tail(&s, 1500);
    } else {
        let mut c = Command::new(&exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x4000);
        }
        let p = c.output().map_err(|e| e.to_string())?;
        let out = String::from_utf8_lossy(&p.stdout).to_string();
        let ok = p.status.success() && out.contains("TEST crypto_a64 passed");
        name = "crypto_a64 vectors";
        status = if ok { "passed" } else { "failed" };
        detail = tail(out.trim(), 400);
    }
    let rep = Value::Obj(vec![(
        "tests".into(),
        Value::Arr(vec![Value::Obj(vec![
            ("name".into(), Value::Str(name.into())),
            ("status".into(), Value::Str(status.into())),
            ("detail".into(), Value::Str(detail.clone())),
        ])]),
    )]);
    if let Some(d) = std::path::Path::new(report).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    crate::inventory::write_text(std::path::Path::new(report), &json::to_string_indent1(&rep)).map_err(|e| e.to_string())?;
    println!("{:<8} {}: {}", status, name, detail.chars().take(120).collect::<String>());
    Ok(if status == "passed" { 0 } else { 1 })
}

use std::time::{Duration, Instant};

/// Run a command at BelowNormal priority with a timeout; returns (exit code, stdout then stderr). A command that runs out of time is
/// killed by its own PID and counts as exit code -1.
fn run_cmd(argv: &[String], timeout: u64, cwd: &std::path::Path) -> (i32, String) {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]).current_dir(cwd).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x4000 | 0x08000000);
    }
    let mut ch = match c.spawn() {
        Ok(c) => c,
        Err(e) => return (-1, e.to_string()),
    };
    let out = ch.stdout.take();
    let err = ch.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut o) = out {
            let mut b = Vec::new();
            let _ = std::io::Read::read_to_end(&mut o, &mut b);
            s = String::from_utf8_lossy(&b).to_string();
        }
        s
    });
    let t_err = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut o) = err {
            let mut b = Vec::new();
            let _ = std::io::Read::read_to_end(&mut o, &mut b);
            s = String::from_utf8_lossy(&b).to_string();
        }
        s
    });
    let t0 = Instant::now();
    let code = loop {
        match ch.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {
                if t0.elapsed() > Duration::from_secs(timeout) {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    break -1;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break -1,
        }
    };
    (code, format!("{}{}", t_out.join().unwrap_or_default(), t_err.join().unwrap_or_default()))
}

/// Port of tests/test_lifter.py: the lifter unit tests (cargo), the runtime boot test, the Unicorn oracle and the lift smoke.
pub fn lifter_check(cfg: &Cfg, report: &str, per_op: u32, states: u32, skip: &str) -> Result<i32, String> {
    let skipped = |n: &str| skip.split(',').any(|x| x == n);
    let root = cfg.root.clone();
    let mut tests: Vec<(String, String, String)> = Vec::new();
    let mut record = |name: &str, status: &str, detail: &str| {
        tests.push((name.to_string(), status.to_string(), tail(detail, 400)));
    };
    let s = |x: &str| x.to_string();
    let cargo = vec![s("cargo"), s("test"), s("--release"), s("--manifest-path"), root.join("tools/rs/Cargo.toml").to_string_lossy().to_string(), s("-p"), s("smrpg-lifter")];
    let (rc, out) = if skipped("cargo") { (0, String::new()) } else { run_cmd(&cargo, 600, &root) };
    record("emitted crypto and CRC vectors, bounded jump-table recovery (cargo test)", if skipped("cargo") { "skipped" } else if rc == 0 { "passed" } else { "failed" }, &out);

    let py = "python".to_string();
    let mut rc = 1;
    let mut out = String::new();
    for _ in 0..(if skipped("boot") { 0 } else { 2 }) {
        let r = run_cmd(&[py.clone(), s("-I"), root.join("tests/test_runtime_boot.py").to_string_lossy().to_string()], 300, &root);
        rc = r.0;
        out = r.1;
        if rc == 0 {
            break;
        }
    }
    record("runtime boot test (mock game)", if skipped("boot") { "skipped" } else if rc == 0 { "passed" } else { "failed" }, &out);

    let venv = std::path::Path::new(r"A:\AI\Recomps\tools-ext\venv-unicorn\Scripts\python.exe");
    if skipped("oracle") {
        record("instruction oracle vs Unicorn", "skipped", "skipped by option");
        record("lift and compile smoke", "skipped", "skipped by option");
    } else if !venv.exists() || !cfg.img.join("main.text.bin").exists() {
        record("instruction oracle vs Unicorn", "skipped", "Unicorn venv or prepared images missing");
        record("lift and compile smoke", "skipped", "prepared images missing");
    } else {
        let (rc, out) = run_cmd(
            &[venv.to_string_lossy().to_string(), root.join("tests/oracle/oracle.py").to_string_lossy().to_string(), s("--per-op"), per_op.to_string(), s("--states"), states.to_string(), s("--tag"), s("check")],
            540,
            &root,
        );
        let rep = cfg.build.join("tests").join("report_check.json");
        let mut detail = out;
        let mut status = "failed".to_string();
        if rc == 0 && rep.exists() {
            if let Ok(j) = json::parse(&std::fs::read_to_string(&rep).map_err(|e| e.to_string())?) {
                let g = |k: &str| j.get(k).and_then(|v| v.as_i128()).unwrap_or(0);
                detail = format!("compared {} mismatches {} skipped by unicorn {}", g("compared"), g("mismatches"), g("skipped_by_unicorn"));
                if g("mismatches") == 0 && g("compared") > 1000 {
                    status = "passed".into();
                }
            }
        }
        record("instruction oracle vs Unicorn", &status, &detail);

        match crate::build::smoke_chunk(cfg, "sdk", 0) {
            Ok((lifted, nfailed, path)) => {
                let line = format!("{} {} {}", lifted, nfailed, path.display());
                let (rc, out2) = run_cmd(
                    &[s("clang"), s("-fsyntax-only"), s("-w"), s("-std=gnu11"), s("-march=x86-64-v3"), s("-I"), root.join("runtime").to_string_lossy().to_string(), s("-I"), cfg.gen.to_string_lossy().to_string(), path.to_string_lossy().to_string()],
                    300,
                    &root,
                );
                record("lift and compile smoke", if rc == 0 { "passed" } else { "failed" }, &format!("{} | {}", line, out2));
            }
            Err(e) => record("lift and compile smoke", "failed", &e),
        }
    }
    let arr = Value::Arr(
        tests
            .iter()
            .map(|(n, st, d)| Value::Obj(vec![("name".into(), Value::Str(n.clone())), ("status".into(), Value::Str(st.clone())), ("detail".into(), Value::Str(d.clone()))]))
            .collect(),
    );
    if let Some(d) = std::path::Path::new(report).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    crate::inventory::write_text(std::path::Path::new(report), &json::to_string_indent1(&Value::Obj(vec![("tests".into(), arr)]))).map_err(|e| e.to_string())?;
    let mut bad = false;
    for (n, st, d) in &tests {
        println!("{} {} - {}", st.to_uppercase(), n, d.chars().take(120).collect::<String>().replace('\n', " "));
        bad |= st == "failed";
    }
    Ok(if bad { 1 } else { 0 })
}
