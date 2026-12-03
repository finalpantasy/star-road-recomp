//! tests/nvn/run_nvn_tests.py: build, run the unit and GPU tests, write the reports.
//! Extension: NVN_REPORTS_DIR overrides tests/nvn/reports (for trial runs that must not touch the repo).
use crate::common::*;
use rtprep::util::*;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LIMIT_S: u64 = 240;

fn run(cmd: &mut Command, log_path: &Path, cwd: &Path, env: Option<&[(String, String)]>, limit: u64) -> (i32, f64) {
    let start = Instant::now();
    let log = match std::fs::File::create(log_path) {
        Ok(l) => l,
        Err(_) => return (1, 0.0),
    };
    let err = log.try_clone().unwrap();
    cmd.current_dir(cwd).stdout(Stdio::from(log)).stderr(Stdio::from(err)).creation_flags(BELOW_NORMAL);
    if let Some(env) = env {
        for (k, v) in env {
            cmd.env(k, v);
        }
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return (1, start.elapsed().as_secs_f64()),
    };
    let rc = loop {
        if let Ok(Some(st)) = child.try_wait() {
            break st.code().unwrap_or(-1);
        }
        if start.elapsed() > Duration::from_secs(limit) {
            taskkill_tree(child.id());
            break 124;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    (rc, start.elapsed().as_secs_f64())
}

/// Last n lines of a text file as readlines() keeps them (universal newlines, each ending in "\n" except a final bare line), long lines cut.
fn tail(path: &Path, n: usize) -> String {
    let text = read_lossy(path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' => {
                cur.push('\n');
                lines.push(std::mem::take(&mut cur));
            }
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                cur.push('\n');
                lines.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    let start = lines.len().saturating_sub(n);
    lines[start..].iter().map(|l| if l.chars().count() <= 260 { l.clone() } else { format!("{}...\n", head_chars(l, 257)) }).collect()
}

pub fn main(args: &[String]) -> i32 {
    let root = project_root();
    let build = PathBuf::from(env_or("NVN_BUILD_DIR", &format!(r"{}\nvn", BUILD)));
    let cmake = env_or("NVN_CMAKE", CMAKE);
    let sdk_bin = PathBuf::from(std::env::var("VULKAN_SDK").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| r"A:\msys64\ucrt64".into())).join("bin");
    let out = PathBuf::from(env_or("NVN_OUT_DIR", &format!(r"{}\nvn\gpu_out", WORK)));
    let reports = match std::env::var("NVN_REPORTS_DIR") {
        Ok(r) if !r.is_empty() => PathBuf::from(r),
        _ => root.join("tests").join("nvn").join("reports"),
    };
    let _ = std::fs::create_dir_all(&reports);
    let _ = std::fs::create_dir_all(&out);
    if !has_flag(args, "--no-build") {
        if !build.join("CMakeCache.txt").exists() {
            let mut c = Command::new(&cmake);
            c.arg("-S").arg(root.join("runtime").join("nvn")).arg("-B").arg(&build).args(["-G", "MinGW Makefiles", "-DCMAKE_C_COMPILER=clang", "-DCMAKE_CXX_COMPILER=clang++"]);
            let (rc, _) = run(&mut c, &reports.join("configure.log"), &root, None, LIMIT_S);
            if rc != 0 {
                println!("NOT_RUN: cmake configure failed, see tests/nvn/reports/configure.log");
                return 3;
            }
        }
        let mut c = Command::new(&cmake);
        c.arg("--build").arg(&build).args(["--target", "nvn_unit", "nvn_gpu", "nvn_cache", "--", "-j6"]);
        let (rc, _) = run(&mut c, &reports.join("build.log"), &root, None, 600);
        if rc != 0 {
            println!("FAIL: build failed, see tests/nvn/reports/build.log");
            return 1;
        }
    }
    let env: Vec<(String, String)> = vec![
        ("NVN_LAYER_PATH".into(), std::env::var("NVN_LAYER_PATH").unwrap_or_else(|_| s(&sdk_bin))),
        ("NVN_GLSLC".into(), std::env::var("NVN_GLSLC").unwrap_or_else(|_| s(&sdk_bin.join("glslc.exe")))),
        ("SDL_AUDIO_DRIVER".into(), "dummy".into()),
        ("SDL_AUDIODRIVER".into(), "dummy".into()),
        ("NVN_TEST_DIR".into(), s(&root.join("tests").join("nvn"))),
    ];
    let test_dir = root.join("tests").join("nvn");
    let mut results: Vec<(&str, i32, f64, PathBuf)> = Vec::new();
    let unit_log = reports.join("nvn_unit.txt");
    let (rc, secs) = run(&mut Command::new(build.join("nvn_unit.exe")), &unit_log, &test_dir, Some(&env), LIMIT_S);
    results.push(("nvn_unit (sizes, proc table, thunk ABI, formats)", rc, secs, unit_log));
    let gpu_log = reports.join("nvn_gpu.txt");
    let mut g = Command::new(build.join("nvn_gpu.exe"));
    g.arg("--out").arg(&out);
    if has_flag(args, "--no-present") {
        g.arg("--no-present");
    }
    let (rc, secs) = run(&mut g, &gpu_log, &test_dir, Some(&env), LIMIT_S);
    results.push(("nvn_gpu (clear, textured quad, RGBA4, depth range, sync, copies, hidden window, validation)", rc, secs, gpu_log));
    if !has_flag(args, "--no-cache") {
        let pipe_log = reports.join("nvn_cache_pipelines.txt");
        let mut c = Command::new(build.join("nvn_cache.exe"));
        c.args(["--no-sweep", "--out"]).arg(&out);
        let (rc, secs) = run(&mut c, &pipe_log, &test_dir, Some(&env), LIMIT_S);
        results.push(("nvn_cache pipelines (support buffer and c[1] pixel check, 600 real variants built and drawn, validation on)", rc, secs, pipe_log));
        let sweep_log = reports.join("nvn_cache_sweep.txt");
        let mut c = Command::new(build.join("nvn_cache.exe"));
        c.args(["--sweep-only", "--no-validation", "--out"]).arg(&out);
        let (rc, secs) = run(&mut c, &sweep_log, &test_dir, Some(&env), LIMIT_S);
        results.push(("nvn_cache sweep (every stage program: capability check, shader module, descriptor set layout; vs/fs pairing)", rc, secs, sweep_log));
    }
    let mut worst = 0;
    let mut lines: Vec<String> = vec!["# NVN test report (task-12)".into(), "".into(), "Generated by tests/nvn/run_nvn_tests.py. Exit codes: 0 pass, 1 fail, 3 not run.".into(), "".into()];
    for (name, rc, secs, log) in &results {
        let status = match rc {
            0 => "PASS",
            3 => "NOT_RUN",
            _ => "FAIL",
        };
        worst = std::cmp::max(worst, if status == "FAIL" { 1 } else if status == "NOT_RUN" && worst == 0 { 3 } else { 0 });
        let n = if log.to_string_lossy().contains("nvn_cache") { 24 } else { 14 };
        lines.extend([format!("## {}", name), format!("Result: {} (exit {}, {:.1} s)", status, rc, secs), "".into(), "```".into(), tail(log, n).trim_end().to_string(), "```".into(), "".into()]);
    }
    let path = reports.join("NVN_TEST_REPORT.md");
    let _ = std::fs::write(&path, lines.join("\n"));
    println!("{}", lines[4..].join("\n"));
    println!("report: {}", path.display());
    worst
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tail_keeps_last_lines_and_cuts_long_ones() {
        let d = std::env::temp_dir().join("nvn_tail_test.txt");
        std::fs::write(&d, format!("a\r\nb\n{}\nlast", "x".repeat(300))).unwrap();
        let t = tail(&d, 2);
        assert_eq!(t, format!("{}...\nlast", "x".repeat(257)));
        let _ = std::fs::remove_file(&d);
    }
}
