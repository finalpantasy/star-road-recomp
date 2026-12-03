//! Run the game hidden at BelowNormal with a hard time limit and print the interesting log lines (port of tools/rtprep/run_game.py).
//!   run_game [--seconds 60] [--log NAME] [--grep REGEX] [--env K=V]... [-- extra smrpg.exe args]
//! Takes the machine-wide heavy slot first; SMRPG_HEAVY_LOCK=0 skips it for nested calls.
use regex::Regex;
use rtprep::heavy;
use rtprep::util::*;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Args {
    seconds: i64,
    log: String,
    grep: String,
    env: Vec<String>,
    rest: Vec<String>,
}

fn gpu_busy() -> Option<i64> {
    let mut c = Command::new("nvidia-smi");
    c.args(["--query-gpu=utilization.gpu", "--format=csv,noheader,nounits"]);
    let o = rtprep::util::run_timeout(&mut c, 0, Some(Duration::from_secs(10)), false).ok()?;
    if o.timed_out {
        return None;
    }
    o.stdout.split_whitespace().map(|x| x.parse::<i64>().ok()).collect::<Option<Vec<_>>>()?.into_iter().max()
}

fn opt(o: Option<i64>) -> String {
    o.map(|v| v.to_string()).unwrap_or_else(|| "None".into())
}

fn run(a: &Args) -> i32 {
    let busy = gpu_busy();
    if let Some(b) = busy {
        if b >= 30 {
            println!("WARNING: GPU already {}% busy before the run; frame rate results may be invalid (task-48)", b);
        }
    }
    let log = format!(r"{}\logs\{}.log", BUILD, a.log);
    let exe = format!(r"{}\bin\smrpg.exe", BUILD);
    let mut cmd = Command::new(&exe);
    if !a.rest.iter().any(|x| x == "--audio") {
        for k in ["SDL_AUDIO_DRIVER", "SDL_AUDIODRIVER"] {
            if std::env::var_os(k).is_none() {
                cmd.env(k, "dummy");
            }
        }
    }
    for kv in &a.env {
        match kv.split_once('=') {
            Some((k, v)) => {
                cmd.env(k, v);
            }
            None => {
                eprintln!("run_game: --env needs K=V: {}", kv);
                return 1;
            }
        }
    }
    cmd.args(["--max-seconds", &a.seconds.to_string(), "--log", &log, "--img", &format!(r"{}\img", BUILD)]).args(&a.rest);
    let _ = std::fs::create_dir_all(format!(r"{}\logs", BUILD));
    let errf = match std::fs::File::create(format!("{}.err", log)) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    cmd.creation_flags(BELOW_NORMAL | NO_WINDOW).stdout(Stdio::null()).stderr(errf).stdin(Stdio::inherit());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    // The game lives in a kill-on-close job: if this runner dies for any reason, Windows kills the game with it.
    let job = GameJob::new();
    if !job.as_ref().is_some_and(|j| j.assign(&child)) {
        println!("WARNING: could not put the game in a kill-on-close job; only the timeout kill protects this run");
    }
    let start = Instant::now();
    let limit = Duration::from_secs((a.seconds + 30).max(0) as u64);
    let mut code: Option<i32> = None;
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            code = st.code();
            break;
        }
        if start.elapsed() > limit {
            taskkill_tree(child.id());
            if let Some(j) = &job {
                j.kill_all();
            }
            // A process stuck in exit can survive taskkill for a while; say so loudly instead of leaving it behind silently.
            let gone = (0..250).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                matches!(child.try_wait(), Ok(Some(_)))
            });
            println!("(killed after timeout{})", if gone { "" } else { "; WARNING: the game process is still alive, kill it by PID" });
            break; // Python leaves returncode None here
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Anything the game started (a relaunched child) goes too.
    if let Some(j) = &job {
        j.kill_all();
    }
    let rx = match Regex::new(&a.grep) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("bad --grep regex: {}", e);
            return 1;
        }
    };
    let text = match read_lossy(std::path::Path::new(&log)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {}", log, e);
            return 1;
        }
    };
    let mut n = 0;
    for line in py_lines(&text) {
        if rx.is_match(&line) {
            println!("{}", head_chars(line.trim_end(), 300));
            n += 1;
            if n > 150 {
                println!("... (more in log)");
                break;
            }
        }
    }
    let after = gpu_busy();
    println!("gpu busy before {} after {}", opt(busy), opt(after));
    println!("exit code {} log {}", code.map(|c| c.to_string()).unwrap_or_else(|| "None".into()), log);
    0
}

fn parse() -> Args {
    let mut a = Args {
        seconds: 60,
        log: "hle_boot".into(),
        grep: r"IPC|sm:|EXIT|FATAL|svcBreak|UNIMPL|BOOT|UNKNOWN|C\+\+ throw|guest thread|crash|Exception".into(),
        env: vec![],
        rest: vec![],
    };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    let die = |m: &str| -> ! {
        eprintln!("run_game: error: {}", m);
        std::process::exit(2)
    };
    while i < argv.len() {
        let s = argv[i].clone();
        let (key, inline) = match s.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (s.clone(), None),
        };
        let val = |i: &mut usize| -> String {
            if let Some(v) = inline.clone() {
                return v;
            }
            *i += 1;
            argv.get(*i).cloned().unwrap_or_else(|| die(&format!("argument {}: expected one argument", key)))
        };
        match key.as_str() {
            "--" => {
                a.rest.extend(argv[i + 1..].iter().cloned());
                break;
            }
            "--seconds" => a.seconds = val(&mut i).parse().unwrap_or_else(|_| die("argument --seconds: invalid int value")),
            "--log" => a.log = val(&mut i),
            "--grep" => a.grep = val(&mut i),
            "--env" => a.env.push(val(&mut i)),
            _ => a.rest.push(s),
        }
        i += 1;
    }
    a
}

fn main() {
    let a = parse();
    let code = match heavy::take("run_game.py") {
        Ok(_slot) => run(&a),
        Err(e) => {
            println!("[heavy-lock] {}", e);
            heavy::EX_TEMPFAIL
        }
    };
    std::process::exit(code);
}
