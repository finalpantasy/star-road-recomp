//! tests/rtprep/test_heavy_lock.py, plus --interop: the same lock exercised against the Python heavy_lock.py in both directions.
use crate::common::*;
use rtprep::heavy::{self, How};
use rtprep::util::*;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn now_secs() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Child process body: `heavy-lock-child MODE HOLD TAG`.
pub fn child(args: &[String]) -> i32 {
    let (mode, hold, tag) = (args.first().cloned().unwrap_or_default(), args.get(1).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0), args.get(2).cloned().unwrap_or_default());
    if mode == "probe" {
        // CLI wrapper probe: print the lock record and exit 7
        let text = std::fs::read_to_string(std::env::var("SMRPG_HEAVY_LOCK_FILE").unwrap_or_default()).unwrap_or_default();
        println!("REC {}", text);
        return 7;
    }
    let mut log = |s: &str| println!("{}", s);
    match heavy::heavy_slot(&tag, Duration::from_secs(60), Duration::from_millis(200), None, &mut log) {
        Ok(slot) => {
            if mode == "leak" {
                // die holding the lock (no Drop): leaves a stale record behind
                println!("ACQUIRED {} {} {:.3}", tag, slot.how.word(), now_secs());
                std::mem::forget(slot);
                std::process::exit(0);
            }
            println!("ACQUIRED {} {} {:.3}", tag, slot.how.word(), now_secs());
            std::thread::sleep(Duration::from_secs_f64(hold));
            println!("RELEASING {} {:.3}", tag, now_secs());
            0
        }
        Err(e) => {
            println!("TIMEOUT {}", e);
            1
        }
    }
}

struct Ctx {
    results: Vec<Value>,
}

impl Ctx {
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        self.results.push(test(name, ok, detail));
        println!("{}{}{}", if ok { "PASS " } else { "FAIL " }, name, if detail.is_empty() { String::new() } else { format!(" : {}", detail) });
    }
}

fn self_exe() -> PathBuf {
    std::env::current_exe().unwrap()
}

fn spawn_child(env: &[(&str, String)], hold: f64, tag: &str) -> std::process::Child {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(self_exe());
    c.args(["heavy-lock-child", "x", &hold.to_string(), tag]);
    for (k, v) in env {
        c.env(k, v);
    }
    c.env_remove("SMRPG_HEAVY_HELD");
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW);
    c.spawn().unwrap()
}

fn finish(c: std::process::Child) -> String {
    let o = c.wait_with_output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn stamp(text: &str, word: &str, tag: &str) -> Option<f64> {
    for ln in text.lines() {
        let p: Vec<&str> = ln.split_whitespace().collect();
        if p.len() >= 3 && p[0] == word && p[1] == tag {
            return p.last().and_then(|x| x.parse().ok());
        }
    }
    None
}

fn wait_for(path: &str, secs: f64) {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while !std::path::Path::new(path).exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn rec(path: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap_or_default()).unwrap_or(Value::Null)
}

pub fn main(args: &[String]) -> i32 {
    let report = flag_value(args, "--report");
    let tmp = std::env::temp_dir().join(format!("heavylock_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let lock = s(&tmp.join("heavy.lock"));
    let env: Vec<(&str, String)> = vec![("SMRPG_HEAVY_LOCK_FILE", lock.clone())];
    std::env::set_var("SMRPG_HEAVY_LOCK_FILE", &lock);
    std::env::remove_var("SMRPG_HEAVY_HELD");
    std::env::remove_var("SMRPG_HEAVY_LOCK");
    let mut c = Ctx { results: vec![] };
    let mut logs: Vec<String> = Vec::new();
    let long = Duration::from_secs(30);
    let fast = Duration::from_millis(200);

    // mutual exclusion across two processes
    let p1 = spawn_child(&env, 2.0, "first");
    let p1_pid = p1.id();
    wait_for(&lock, 15.0);
    c.check("first process created the lock file", std::path::Path::new(&lock).exists(), "");
    let r = rec(&lock);
    c.check(
        "lock record has holder, pid, script, started",
        ["holder", "pid", "script", "started"].iter().all(|k| r.get(k).is_some()) && r["pid"] == p1_pid && r["script"] == "first",
        &r.to_string(),
    );
    let p2 = spawn_child(&env, 0.2, "second");
    let (o1, o2) = (finish(p1), finish(p2));
    let (acq1, rel1, acq2) = (stamp(&o1, "ACQUIRED", "first"), stamp(&o1, "RELEASING", "first"), stamp(&o2, "ACQUIRED", "second"));
    c.check(
        "second process got the slot only after the first released it",
        matches!((acq1, rel1, acq2), (Some(_), Some(r1), Some(a2)) if a2 >= r1 - 0.01),
        &format!("first {:?}..{:?} second {:?}", acq1, rel1, acq2),
    );
    c.check(
        "second process printed a waiting line",
        o2.contains("[heavy-lock] second waiting for the heavy slot, held by") && o2.contains(&format!("(first, pid {}", p1_pid)),
        o2.trim().lines().next().unwrap_or(""),
    );
    c.check("lock file removed after both finished", !std::path::Path::new(&lock).exists(), "");

    // stale pid
    let mut dead = Command::new("cmd.exe");
    {
        use std::os::windows::process::CommandExt;
        dead.args(["/c", "exit 0"]).creation_flags(NO_WINDOW);
    }
    let mut d = dead.spawn().unwrap();
    d.wait().unwrap();
    std::fs::write(&lock, r#"{"holder": "ghost", "pid": PID, "script": "ghost.py", "started": "2020-01-01T00:00:00"}"#.replace("PID", &d.id().to_string())).unwrap();
    c.check("a dead pid is not alive", !heavy::pid_alive(d.id()), "");
    let t0 = Instant::now();
    {
        let mut log = |s: &str| logs.push(s.to_string());
        let slot = heavy::heavy_slot("stale-test", long, fast, None, &mut log).unwrap();
        let now = rec(&lock);
        c.check("stale lock replaced by ours", matches!(slot.how, How::Held) && now["pid"] == std::process::id() && now["script"] == "stale-test", &now.to_string());
        drop(slot);
    }
    c.check("stale replacement was immediate and announced", t0.elapsed().as_secs_f64() < 5.0 && logs.iter().any(|s| s.contains("stale lock from ghost")), &logs.join("; "));
    c.check("lock released after the body", !std::path::Path::new(&lock).exists(), "");

    // pid reuse: our own pid (alive) with a wrong creation time
    std::fs::write(&lock, format!(r#"{{"holder": "old", "pid": {}, "script": "old.py", "started": "x", "pid_create": 12345}}"#, std::process::id())).unwrap();
    logs.clear();
    {
        let mut log = |s: &str| logs.push(s.to_string());
        let slot = heavy::heavy_slot("reuse-test", long, fast, None, &mut log).unwrap();
        c.check("live pid with a different creation time is stale", matches!(slot.how, How::Held) && logs.iter().any(|s| s.contains("stale lock")), &logs.join("; "));
    }

    // timeout against a live holder
    let p3 = spawn_child(&env, 6.0, "holder");
    wait_for(&lock, 15.0);
    logs.clear();
    let t0 = Instant::now();
    {
        let mut log = |s: &str| logs.push(s.to_string());
        match heavy::heavy_slot("impatient", Duration::from_secs(1), Duration::from_millis(300), None, &mut log) {
            Ok(_) => c.check("timeout raised", false, "got the slot while a live holder had it"),
            Err(e) => c.check("timeout raised against a live holder", t0.elapsed().as_secs_f64() < 4.0 && e.0.contains("holder"), &e.0),
        }
    }
    c.check("timeout printed waiting lines", logs.len() >= 2, &format!("{} lines", logs.len()));
    finish(p3);

    // nested: parent holds, child inherits SMRPG_HEAVY_HELD and must not wait
    {
        let mut log = |s: &str| logs.push(s.to_string());
        let parent = heavy::heavy_slot("parent", long, fast, None, &mut log).unwrap();
        let t0 = Instant::now();
        let pc = {
            use std::os::windows::process::CommandExt;
            let mut cmd = Command::new(self_exe());
            cmd.args(["heavy-lock-child", "x", "0", "child"]).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW);
            cmd.spawn().unwrap()
        };
        let oc = finish(pc);
        c.check("child of the holder runs nested without waiting", oc.contains("ACQUIRED child nested") && t0.elapsed().as_secs_f64() < 10.0, &head_chars(oc.trim(), 120));
        c.check("nested call leaves the parent's lock in place", rec(&lock)["script"] == "parent", "");
        drop(parent);
    }
    c.check("parent released", !std::path::Path::new(&lock).exists(), "");

    // SMRPG_HEAVY_LOCK=0 skip: even with a live foreign lock
    let p4 = spawn_child(&env, 3.0, "other");
    wait_for(&lock, 15.0);
    let mut senv = env.clone();
    senv.push(("SMRPG_HEAVY_LOCK", "0".into()));
    let ps = spawn_child(&senv, 0.0, "skipper");
    let os_ = finish(ps);
    c.check("SMRPG_HEAVY_LOCK=0 skips the lock", os_.contains("ACQUIRED skipper skipped"), &head_chars(os_.trim(), 120));
    finish(p4);

    // release on early exit (the Python test raised inside the body; here the guard drops on a panic unwind)
    let r = std::panic::catch_unwind(|| {
        let mut log = |_: &str| {};
        let _slot = heavy::heavy_slot("boom", Duration::from_secs(30), Duration::from_millis(200), None, &mut log).unwrap();
        panic!("x");
    });
    c.check("lock released after an exception", r.is_err() && !std::path::Path::new(&lock).exists(), "");

    // CLI wrapper
    let cli = self_exe().with_file_name("heavy_lock.exe");
    let mut cmd = Command::new(&cli);
    cmd.arg("--").arg(self_exe()).args(["heavy-lock-child", "probe", "0", "x"]).env("SMRPG_HEAVY_LOCK_FILE", &lock);
    cmd.env_remove("SMRPG_HEAVY_HELD");
    let pc = rtprep::util::run(&mut cmd, NO_WINDOW);
    match pc {
        Ok(pc) => {
            let mut recd = Value::Null;
            for line in pc.stdout.lines() {
                if let Some(t) = line.strip_prefix("REC ") {
                    recd = serde_json::from_str(t).unwrap_or(Value::Null);
                }
            }
            c.check(
                "CLI wrapper holds the slot while the command runs",
                !recd["pid"].is_null() && recd["pid"] != std::process::id() && recd["script"].as_str().map(|s| !s.is_empty()).unwrap_or(false),
                &head_chars(pc.stdout.trim(), 160),
            );
            c.check("CLI wrapper returns the command's exit code", pc.code == Some(7), &format!("rc {}", pc.code.unwrap_or(-1)));
        }
        Err(e) => {
            c.check("CLI wrapper holds the slot while the command runs", false, &e.to_string());
            c.check("CLI wrapper returns the command's exit code", false, "");
        }
    }
    c.check("CLI wrapper released the slot", !std::path::Path::new(&lock).exists(), "");
    let name = heavy::auto_name(&["python.exe".into(), "-I".into(), "tests/test_sync.py".into(), "--report".into(), "x".into()]);
    c.check("CLI name comes from the script, not the interpreter", name == "test_sync.py", &name);

    if has_flag(args, "--interop") {
        interop(&mut c, &tmp);
    }

    let failed = c.results.iter().filter(|r| r["status"] != "passed").count();
    println!("heavy_lock: {} checks, {} failed", c.results.len(), failed);
    if let Some(r) = report {
        let _ = write_tests_report(&r, c.results.clone(), 1);
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if failed > 0 {
        1
    } else {
        0
    }
}

// ---- interop with tools/rtprep/heavy_lock.py ----

const BODY: &str = "import time,sys;t=sys.argv[1];print('ACQ',t,'%.3f'%time.time(),flush=True);time.sleep(float(sys.argv[2]));print('REL',t,'%.3f'%time.time(),flush=True)";

fn python() -> String {
    which("python").map(|p| s(&p)).unwrap_or_else(|| "python".into())
}

/// A CLI wrapper holding the slot while a Python body sleeps. `rust` picks which heavy_lock implementation wraps it.
fn wrapper(rust: bool, lock: &str, tag: &str, hold: f64) -> std::process::Child {
    use std::os::windows::process::CommandExt;
    let root = project_root();
    let mut c = if rust {
        let mut c = Command::new(self_exe().with_file_name("heavy_lock.exe"));
        c.args(["run", tag, "--"]);
        c
    } else {
        let mut c = Command::new(python());
        c.arg("-I").arg(root.join("tools").join("rtprep").join("heavy_lock.py")).args(["run", tag, "--"]);
        c
    };
    c.arg(python()).args(["-I", "-c", BODY, tag, &hold.to_string()]);
    c.env("SMRPG_HEAVY_LOCK_FILE", lock).env_remove("SMRPG_HEAVY_HELD").env_remove("SMRPG_HEAVY_LOCK");
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW);
    c.spawn().unwrap()
}

fn interop(c: &mut Ctx, tmp: &std::path::Path) {
    let lock = s(&tmp.join("interop.lock"));
    for (holder_rust, label) in [(true, "rust holds, python waits"), (false, "python holds, rust waits")] {
        let _ = std::fs::remove_file(&lock);
        let h = wrapper(holder_rust, &lock, "holder", 3.0);
        wait_for(&lock, 20.0);
        let r = rec(&lock);
        c.check(&format!("interop {}: record has the shared fields", label), ["holder", "pid", "script", "started", "pid_create"].iter().all(|k| r.get(k).is_some()), &r.to_string());
        let w = wrapper(!holder_rust, &lock, "waiter", 0.2);
        let (oh, ow) = (finish(h), finish(w));
        let (rel, acq) = (stamp(&oh, "REL", "holder"), stamp(&ow, "ACQ", "waiter"));
        c.check(
            &format!("interop {}: the waiter got the slot only after the holder released it", label),
            matches!((rel, acq), (Some(r), Some(a)) if a >= r - 0.01),
            &format!("holder released {:?}, waiter acquired {:?}", rel, acq),
        );
        c.check(&format!("interop {}: the waiter printed a waiting line naming the holder", label), ow.contains("waiting for the heavy slot, held by") && ow.contains("holder"), &head_chars(ow.trim(), 160));
        c.check(&format!("interop {}: lock file removed afterwards", label), !std::path::Path::new(&lock).exists(), "");
    }
    // a lock left behind by a dead process of the other implementation is stale
    let root = project_root();
    let rtprep = s(&root.join("tools").join("rtprep"));
    let _ = std::fs::remove_file(&lock);
    // Python leaves a lock and dies; Rust replaces it
    let leak = format!("import sys,os;sys.path.insert(0,r'{}');import heavy_lock as h;assert h._try_create(r'{}','leaked-py');os._exit(0)", rtprep, lock);
    let mut pc = Command::new(python());
    pc.args(["-I", "-c", &leak]);
    let _ = rtprep::util::run(&mut pc, NO_WINDOW);
    c.check("interop: python left a lock behind", std::path::Path::new(&lock).exists(), "");
    let mut logs = Vec::new();
    std::env::set_var("SMRPG_HEAVY_LOCK_FILE", &lock);
    {
        let mut log = |s: &str| logs.push(s.to_string());
        let slot = heavy::heavy_slot("rust-after-python", Duration::from_secs(20), Duration::from_millis(200), None, &mut log);
        c.check("interop: rust replaces a dead python holder", slot.is_ok() && logs.iter().any(|s| s.contains("stale lock from")), &logs.join("; "));
    }
    // Rust leaves a lock and dies; Python replaces it
    let _ = std::fs::remove_file(&lock);
    let mut rc = Command::new(self_exe());
    rc.args(["heavy-lock-child", "leak", "0", "leaked-rs"]).env("SMRPG_HEAVY_LOCK_FILE", &lock).env_remove("SMRPG_HEAVY_HELD");
    let _ = rtprep::util::run(&mut rc, NO_WINDOW);
    c.check("interop: rust left a lock behind", std::path::Path::new(&lock).exists(), "");
    let take = format!(
        "import sys;sys.path.insert(0,r'{}');import heavy_lock as h\nwith h.heavy_slot('python-after-rust',wait=20,poll=0.2) as how: print('GOT',how)",
        rtprep
    );
    let mut pc = Command::new(python());
    pc.args(["-I", "-c", &take]).env("SMRPG_HEAVY_LOCK_FILE", &lock).env_remove("SMRPG_HEAVY_HELD");
    let o = rtprep::util::run(&mut pc, NO_WINDOW).map(|o| o.combined()).unwrap_or_default();
    c.check("interop: python replaces a dead rust holder", o.contains("stale lock from") && o.contains("GOT held"), &head_chars(o.trim(), 160));
    c.check("interop: lock file removed afterwards", !std::path::Path::new(&lock).exists(), "");
}
