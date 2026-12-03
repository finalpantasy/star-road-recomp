//! Helpers shared by the runners.
use rtprep::pyjson::{dumps, crlf};
use rtprep::util::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn project_root() -> PathBuf {
    root()
}

pub fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string())
}

/// Value of `--name V` or `--name=V`.
pub fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            return args.get(i + 1).cloned();
        }
        if let Some(v) = args[i].strip_prefix(&format!("{}=", name)) {
            return Some(v.to_string());
        }
        i += 1;
    }
    None
}

pub fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

pub fn test(name: &str, ok: bool, detail: &str) -> Value {
    json!({"name": name, "status": if ok { "passed" } else { "failed" }, "detail": detail})
}

/// Path.write_text(json.dumps({"tests": tests}, indent=1)) including the CRLF a Windows text write produces.
pub fn write_tests_report(path: &str, tests: Vec<Value>, indent: usize) -> std::io::Result<()> {
    let text = dumps(&json!({ "tests": tests }), Some(indent), false);
    write_file(Path::new(path), crlf(&text).as_bytes())
}

/// Run with stdout and stderr merged into one stream (stderr=STDOUT), via a scratch file so ordering is the child's own.
pub fn run_merged(cmd: &mut Command, flags: u32, limit: Option<Duration>) -> std::io::Result<(Option<i32>, String, bool)> {
    let tmp = std::env::temp_dir().join(format!("testrun_{}_{}.out", std::process::id(), rand_tag()));
    let out = std::fs::File::create(&tmp)?;
    let err = out.try_clone()?;
    use std::os::windows::process::CommandExt;
    cmd.stdin(Stdio::null()).stdout(Stdio::from(out)).stderr(Stdio::from(err));
    if flags != 0 {
        cmd.creation_flags(flags);
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    let (code, timed_out) = loop {
        if let Some(st) = child.try_wait()? {
            break (st.code(), false);
        }
        if let Some(l) = limit {
            if start.elapsed() > l {
                let _ = child.kill();
                let _ = child.wait();
                break (None, true);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    // Python text=True: universal newlines (CRLF and lone CR become LF).
    let text = String::from_utf8_lossy(&std::fs::read(&tmp).unwrap_or_default()).replace("\r\n", "\n").replace('\r', "\n");
    let _ = std::fs::remove_file(&tmp);
    Ok((code, text, timed_out))
}

fn rand_tag() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    static C: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0) ^ C.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Sorted *.c files of a directory (Path ordering on Windows ignores case).
pub fn glob_c(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().map(|e| e == "c").unwrap_or(false) && p.is_file()).collect())
        .unwrap_or_default();
    v.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    v
}

pub fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
