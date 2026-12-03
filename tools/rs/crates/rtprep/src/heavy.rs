//! Machine-wide heavy-slot lock: the Rust twin of tools/rtprep/heavy_lock.py. Same lock file, same JSON record
//! {holder, pid, script, started, pid_create}, same stale rules, same nesting and skip variables, so a Python holder and a
//! Rust holder exclude each other. See the Python module's docstring for the protocol.
use crate::util::win_norm;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

pub const DEFAULT_LOCK_FILE: &str = r"A:\AI\Recomps\smrpg-work\heavy.lock";
pub const WAIT: Duration = Duration::from_secs(15 * 60);
pub const POLL: Duration = Duration::from_secs(5);
pub const HELD_ENV: &str = "SMRPG_HEAVY_HELD";
pub const SKIP_ENV: &str = "SMRPG_HEAVY_LOCK";
pub const EX_TEMPFAIL: i32 = 75;
const STILL_ACTIVE: u32 = 259;

#[derive(Debug)]
pub struct Timeout(pub String);
impl std::fmt::Display for Timeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Timeout {}

/// Process creation time as a FILETIME integer, None when the process is gone (guards against pid reuse).
pub fn create_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut code = 0u32;
        let r = if GetExitCodeProcess(h, &mut code) == 0 || code != STILL_ACTIVE {
            None
        } else {
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut c, mut e, mut k, mut u) = (z, z, z, z);
            if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) == 0 {
                Some(0)
            } else {
                Some(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
            }
        };
        CloseHandle(h);
        r
    }
}

pub fn pid_alive(pid: u32) -> bool {
    create_time(pid).is_some()
}

/// Lock record: None when absent, Some(empty) when unreadable (being written or corrupt).
fn read(path: &str) -> Option<serde_json::Map<String, Value>> {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(Default::default()),
        Ok(b) => match serde_json::from_slice::<Value>(strip_bom(&b)) {
            Ok(Value::Object(m)) => Some(m),
            _ => Some(Default::default()),
        },
    }
}

fn strip_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(b)
}

fn mtime_age(path: &str) -> Option<f64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(m).map(|d| d.as_secs_f64()).unwrap_or(0.0))
}

fn is_stale(path: &str, d: &Option<serde_json::Map<String, Value>>) -> bool {
    let d = match d {
        None => return false,
        Some(d) => d,
    };
    if d.is_empty() {
        return mtime_age(path).map(|a| a > 30.0).unwrap_or(false);
    }
    let pid = match d.get("pid").and_then(|v| v.as_i64()) {
        Some(p) if p >= 0 => p as u32,
        _ => return true,
    };
    let ct = match create_time(pid) {
        None => return true,
        Some(c) => c,
    };
    let want = d.get("pid_create").and_then(|v| v.as_u64()).unwrap_or(0);
    want != 0 && ct != 0 && want != ct
}

fn local_stamp() -> String {
    unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
}

/// time.strftime("%Y-%m-%d %H:%M") in local time.
pub fn local_ymd_hm() -> String {
    local_stamp()[..16].replace('T', " ")
}

fn try_create(path: &str, script: &str) -> std::io::Result<bool> {
    let mut f = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && Path::new(path).exists() => return Ok(false),
        Err(e) => return Err(e),
    };
    let me = std::process::id();
    let rec = json!({
        "holder": std::env::var("SMRPG_HEAVY_HOLDER").unwrap_or_else(|_| "unspecified".into()),
        "pid": me, "script": script, "started": local_stamp(), "pid_create": create_time(me).unwrap_or(0)
    });
    let text = crate::pyjson::dumps(&rec, None, false);
    if let Err(e) = f.write_all(text.as_bytes()) {
        drop(f);
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(true)
}

/// Replace a stale lock; a guard file serialises two waiters that both found it stale.
fn steal_stale(path: &str, seen: &Option<serde_json::Map<String, Value>>) -> bool {
    let guard = format!("{}.guard", path);
    match OpenOptions::new().write(true).create_new(true).open(&guard) {
        Ok(g) => drop(g),
        Err(_) => {
            if mtime_age(&guard).map(|a| a > 30.0).unwrap_or(false) {
                let _ = std::fs::remove_file(&guard);
            }
            return false;
        }
    }
    let now = read(path);
    if now.is_some() && is_stale(path, &now) && &now == seen {
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(&guard);
    true
}

fn pystr(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(o) => o.to_string(),
    }
}

pub fn describe(d: &Option<serde_json::Map<String, Value>>) -> String {
    match d {
        Some(d) if !d.is_empty() => format!("{} ({}, pid {}, since {})", pystr(d.get("holder")), pystr(d.get("script")), pystr(d.get("pid")), pystr(d.get("started"))),
        _ => "an unreadable lock file".into(),
    }
}

pub enum How {
    Held,
    Nested,
    Skipped,
}

impl How {
    pub fn word(&self) -> &'static str {
        match self {
            How::Held => "held",
            How::Nested => "nested",
            How::Skipped => "skipped",
        }
    }
}

pub struct Slot {
    pub how: How,
    path: String,
    owned: bool,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        std::env::remove_var(HELD_ENV);
        if let Some(cur) = read(&self.path) {
            if cur.get("pid").and_then(|v| v.as_u64()) == Some(std::process::id() as u64) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

pub fn lock_path() -> String {
    std::env::var("SMRPG_HEAVY_LOCK_FILE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_LOCK_FILE.to_string())
}

/// Hold the machine-wide heavy slot until the returned guard drops. `log` receives the "[heavy-lock] ..." lines.
pub fn heavy_slot(script: &str, wait: Duration, poll: Duration, path: Option<&str>, log: &mut dyn FnMut(&str)) -> Result<Slot, Timeout> {
    let path = path.map(|s| s.to_string()).unwrap_or_else(lock_path);
    if std::env::var(SKIP_ENV).as_deref() == Ok("0") {
        return Ok(Slot { how: How::Skipped, path, owned: false });
    }
    if let Ok(held) = std::env::var(HELD_ENV) {
        if !held.is_empty() && held.bytes().all(|b| b.is_ascii_digit()) {
            let held: u64 = held.parse().unwrap_or(0);
            if held != std::process::id() as u64 {
                if let Some(cur) = read(&path) {
                    if cur.get("pid").and_then(|v| v.as_u64()) == Some(held) && pid_alive(held as u32) {
                        return Ok(Slot { how: How::Nested, path, owned: false });
                    }
                }
            }
        }
    }
    if let Some(d) = Path::new(&path).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let deadline = Instant::now() + wait;
    let mut announced = 0;
    loop {
        match try_create(&path, script) {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => return Err(Timeout(format!("cannot create {}: {}", win_norm(&path), e))),
        }
        let d = read(&path);
        if d.is_none() {
            continue;
        }
        if is_stale(&path, &d) {
            log(&format!("[heavy-lock] stale lock from {}, replacing it", describe(&d)));
            steal_stale(&path, &d);
            continue;
        }
        if Instant::now() >= deadline {
            return Err(Timeout(format!("heavy slot still held by {} after {} s", describe(&d), wait.as_secs())));
        }
        log(&format!("[heavy-lock] {} waiting for the heavy slot, held by {}", script, describe(&d)));
        announced += 1;
        std::thread::sleep(poll);
    }
    if announced > 0 {
        log(&format!("[heavy-lock] {} got the heavy slot", script));
    }
    std::env::set_var(HELD_ENV, std::process::id().to_string());
    Ok(Slot { how: How::Held, path, owned: true })
}

/// The slot with the default timing and printing to stdout.
pub fn take(script: &str) -> Result<Slot, Timeout> {
    heavy_slot(script, WAIT, POLL, None, &mut |s| println!("{}", s))
}

/// Name for the lock record: the first argument that looks like a script or program, else the first word.
pub fn auto_name(cmd: &[String]) -> String {
    for a in cmd {
        let base = a.replace('\\', "/").rsplit('/').next().unwrap_or("").to_string();
        let l = base.to_lowercase();
        if [".py", ".exe", ".bat", ".cmd", ".ps1"].iter().any(|e| l.ends_with(e)) && !l.starts_with("python") && !l.starts_with("py.") {
            return base;
        }
    }
    match cmd.first() {
        Some(c) => c.replace('\\', "/").rsplit('/').next().unwrap_or("command").to_string(),
        None => "command".into(),
    }
}

/// CLI: `heavy_lock -- cmd...` or `heavy_lock run NAME -- cmd...`; the exit code is the command's.
pub fn cli(argv: &[String]) -> i32 {
    let (name, cmd): (String, Vec<String>) = if argv.len() >= 4 && argv[0] == "run" && argv[2] == "--" {
        (argv[1].clone(), argv[3..].to_vec())
    } else if argv.len() >= 2 && argv[0] == "--" {
        (auto_name(&argv[1..]), argv[1..].to_vec())
    } else {
        println!("Machine-wide heavy-slot lock (see tools/rtprep/heavy_lock.py).\n    heavy_lock -- <command...>\n    heavy_lock run <name> -- <command...>");
        return 2;
    };
    match take(&name) {
        Err(e) => {
            println!("[heavy-lock] {}", e);
            EX_TEMPFAIL
        }
        Ok(_slot) => {
            match std::process::Command::new(&cmd[0]).args(&cmd[1..]).status() {
                Ok(s) => s.code().unwrap_or(1),
                Err(e) => {
                    eprintln!("{}", e);
                    1
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_name_skips_interpreters() {
        let cmd: Vec<String> = ["python.exe", "-I", "tests/test_sync.py", "--report", "x"].iter().map(|s| s.to_string()).collect();
        assert_eq!(auto_name(&cmd), "test_sync.py");
        assert_eq!(auto_name(&[r"C:\x\tool".to_string()]), "tool");
    }

    #[test]
    fn take_release_and_stale_replacement() {
        let dir = std::env::temp_dir().join(format!("hl_unit_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("heavy.lock").to_string_lossy().into_owned();
        std::env::remove_var(HELD_ENV);
        std::env::remove_var(SKIP_ENV);
        {
            let slot = heavy_slot("unit", Duration::from_secs(5), Duration::from_millis(50), Some(&lock), &mut |_| {}).unwrap();
            assert!(matches!(slot.how, How::Held));
            let rec: Value = serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
            assert_eq!(rec["pid"], std::process::id());
            assert_eq!(rec["script"], "unit");
            assert!(rec["pid_create"].as_u64().unwrap() > 0);
        }
        assert!(!Path::new(&lock).exists());
        // a record naming a dead pid is stale
        std::fs::write(&lock, r#"{"holder": "ghost", "pid": 4000000, "script": "g", "started": "x"}"#).unwrap();
        let mut seen = Vec::new();
        {
            let _slot = heavy_slot("unit2", Duration::from_secs(5), Duration::from_millis(50), Some(&lock), &mut |s| seen.push(s.to_string())).unwrap();
        }
        assert!(seen.iter().any(|s| s.contains("stale lock from ghost")));
        // a live pid with the wrong creation time is stale as well
        std::fs::write(&lock, format!(r#"{{"holder": "old", "pid": {}, "script": "o", "started": "x", "pid_create": 12345}}"#, std::process::id())).unwrap();
        assert!(is_stale(&lock, &read(&lock)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
