//! tests/audio/run_audio_tests.py, run_audio_capture.py, analyze_pcm.py.
use crate::common::*;
use regex::Regex;
use rtprep::pyjson::{crlf, dumps, round};
use rtprep::util::*;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const FLAGS: u32 = BELOW_NORMAL | NO_WINDOW;
const FLOOR_RMS: f64 = 8.0;

pub fn tests(_args: &[String]) -> i32 {
    let root = project_root();
    let clang = match which("clang") {
        Some(c) => c,
        None => {
            println!("NOT_RUN: clang not found");
            return 3;
        }
    };
    let out = PathBuf::from(format!(r"{}\audio_tests", BUILD));
    let _ = std::fs::create_dir_all(&out);
    let mut rc = 0;
    for name in ["test_hwopus", "test_audren_mix"] {
        let src = root.join("tests").join("audio").join(format!("{}.c", name));
        if !src.exists() {
            continue;
        }
        let exe = out.join(format!("{}.exe", name));
        let mut cmd = Command::new(&clang);
        cmd.args(["-O1", "-g", "-Wall", "-Wextra", "-std=gnu11"]).arg(&src).arg("-o").arg(&exe);
        let p = match rtprep::util::run(&mut cmd, FLAGS) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{}", e);
                return 1;
            }
        };
        if p.code != Some(0) {
            println!("{}", p.combined());
            println!("FAIL: build {}", name);
            rc = 1;
            continue;
        }
        if !p.stderr.trim().is_empty() {
            println!("{}", p.stderr.trim());
        }
        let mut run = Command::new(&exe);
        match rtprep::util::run_timeout(&mut run, FLAGS, Some(Duration::from_secs(120)), false) {
            Ok(r) if !r.timed_out => {
                println!("{}", r.stdout.trim());
                if r.code != Some(0) {
                    println!("FAIL: {} exit {}", name, r.code.unwrap_or(-1));
                    rc = 1;
                }
            }
            _ => {
                eprintln!("TimeoutExpired: {} after 120 seconds", name);
                return 1;
            }
        }
    }
    rc
}

pub fn capture(args: &[String]) -> i32 {
    let work = Path::new(WORK);
    let seconds: i64 = flag_value(args, "--seconds").and_then(|v| v.parse().ok()).unwrap_or(150);
    let name = flag_value(args, "--name").unwrap_or_else(|| "t27_open".into());
    let audio_device = has_flag(args, "--audio-device");
    let input = flag_value(args, "--input").unwrap_or_else(|| s(&work.join("captures").join("codex_t26_02").join("input.txt")));
    let min_active: i64 = flag_value(args, "--min-active-seconds").and_then(|v| v.parse().ok()).unwrap_or(10);
    let exe = work.join("build").join("bin").join("smrpg.exe");
    if !exe.exists() {
        println!("NOT_RUN: no {} (python -I tools/rtprep/build_game.py)", exe.display());
        return 2;
    }
    let cap = work.join("captures").join(&name);
    let save = work.join("save").join(&name);
    for d in [&cap, &save] {
        if d.is_dir() {
            let _ = std::fs::remove_dir_all(d);
        }
        let _ = std::fs::create_dir_all(d);
    }
    let wav = cap.join("audout.wav");
    let rg = std::env::current_exe().unwrap().with_file_name("run_game.exe");
    let mut a: Vec<String> = vec![
        "--seconds".into(), seconds.to_string(), "--log".into(), name.clone(), "--grep".into(), r"hwopus|audout|audren|EXIT|FATAL|UNKNOWN".into(),
        "--env".into(), "SDL_AUDIO_DRIVER=dummy".into(), "--env".into(), "SDL_AUDIODRIVER=dummy".into(),
        "--env".into(), format!("SMRPG_AUDIO_DUMP={}", wav.display()), "--env".into(), format!("SMRPG_SAVE={}", save.display()),
        "--env".into(), format!("SMRPG_INPUT_FILE={}", input),
    ];
    if audio_device {
        a.extend(["--".into(), "--audio".into()]);
    }
    println!("running: {} {}", rg.display(), a.join(" "));
    let mut cmd = Command::new(&rg);
    cmd.args(&a).env("SMRPG_HEAVY_HOLDER", env_or("SMRPG_HEAVY_HOLDER", "claude-smrpg-audio"));
    let r = match rtprep::util::run(&mut cmd, 0) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}", e);
            return 2;
        }
    };
    let out: Vec<&str> = r.stdout.lines().collect();
    println!("{}", out.iter().take(40).copied().collect::<Vec<_>>().join("\n"));
    if out.len() > 40 {
        println!("... ({} more lines)", out.len() - 40);
    }
    let log = work.join("build").join("logs").join(format!("{}.log", name));
    if !wav.exists() {
        println!("NOT_RUN: no capture written; see {}", log.display());
        return 2;
    }
    let an = vec![s(&wav), "--log".into(), s(&log), "--json".into(), s(&cap.join("analysis.json")), "--min-active-seconds".into(), min_active.to_string()];
    analyze_cli(&an)
}

// ---- analyze_pcm ----

fn read_wav(path: &str) -> Result<(usize, usize, Vec<i16>), String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    if b.len() < 44 || &b[..4] != b"RIFF" || &b[8..16] != b"WAVEfmt " || &b[36..40] != b"data" {
        return Err("not a 16 bit PCM wav written by pcm_dump.h".into());
    }
    let ch = u16::from_le_bytes([b[22], b[23]]) as usize;
    let rate = u32::from_le_bytes([b[24], b[25], b[26], b[27]]) as usize;
    let bits = u16::from_le_bytes([b[34], b[35]]);
    if bits != 16 {
        return Err("only 16 bit PCM".into());
    }
    let raw = &b[44..];
    let n = raw.len() / (2 * ch) * (2 * ch);
    Ok((ch, rate, raw[..n].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()))
}

#[derive(Clone, Copy)]
struct C(f64, f64);
impl C {
    fn mul(self, o: C) -> C {
        C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}

fn fft_peak(samples: &[f64], rate: usize) -> Option<f64> {
    let n = 4096usize;
    if samples.len() < n {
        return None;
    }
    let (mut best, mut start) = (-1.0f64, 0usize);
    let mut s = 0;
    while s + n <= samples.len() {
        let e: f64 = samples[s..s + n].iter().map(|v| v * v).sum();
        if e > best {
            best = e;
            start = s;
        }
        s += n;
    }
    let pi = std::f64::consts::PI;
    let mut x: Vec<C> = (0..n).map(|i| C(samples[start + i] * (0.5 - 0.5 * (2.0 * pi * i as f64 / n as f64).cos()), 0.0)).collect();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            x.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        let w = C((2.0 * pi / size as f64).cos(), -(2.0 * pi / size as f64).sin());
        let mut s = 0;
        while s < n {
            let mut wk = C(1.0, 0.0);
            for k in 0..size / 2 {
                let (u, v) = (x[s + k], x[s + k + size / 2].mul(wk));
                x[s + k] = C(u.0 + v.0, u.1 + v.1);
                x[s + k + size / 2] = C(u.0 - v.0, u.1 - v.1);
                wk = wk.mul(w);
            }
            s += size;
        }
        size <<= 1;
    }
    let mags: Vec<f64> = x[..n / 2].iter().map(|c| c.0.hypot(c.1)).collect();
    let mut k = 1;
    for i in 2..n / 2 {
        if mags[i] > mags[k] {
            k = i;
        }
    }
    Some((k * rate) as f64 / n as f64)
}

fn isqrt_div(sum: i128, n: usize) -> f64 {
    ((sum as f64) / (n as f64)).sqrt()
}

fn analyze(path: &str, log: Option<&str>) -> Result<Map<String, Value>, String> {
    let (ch, rate, a) = read_wav(path)?;
    let frames = a.len() / ch;
    let mut res = Map::new();
    res.insert("file".into(), path.into());
    res.insert("channels".into(), ch.into());
    res.insert("rate".into(), rate.into());
    res.insert("frames".into(), frames.into());
    res.insert("seconds".into(), json!(frames as f64 / rate as f64));
    let mut per_sec: Vec<(usize, i64, f64, f64)> = Vec::new();
    let nsec = frames / rate + if frames % rate != 0 { 1 } else { 0 };
    for s in 0..nsec {
        let lo = (s * rate * ch).min(a.len());
        let hi = ((s + 1) * rate * ch).min(a.len());
        let seg = &a[lo..hi];
        if seg.is_empty() {
            break;
        }
        let peak = seg.iter().map(|v| (*v as i64).abs()).max().unwrap().max(-(seg.iter().map(|v| *v as i64).min().unwrap()));
        let sum: i128 = seg.iter().map(|v| (*v as i128) * (*v as i128)).sum();
        let rms = isqrt_div(sum, seg.len());
        let nzc = (0..seg.len()).step_by(ch).filter(|i| seg[*i..(*i + ch).min(seg.len())].iter().any(|v| *v != 0)).count();
        let nz = nzc as f64 / (seg.len() / ch).max(1) as f64;
        per_sec.push((s, peak, round(rms, 1), round(nz, 3)));
    }
    res.insert(
        "per_second".into(),
        Value::Array(per_sec.iter().map(|(s, p, r, nz)| json!({"s": s, "peak": p, "rms": r, "nonzero": nz})).collect()),
    );
    let active: Vec<&(usize, i64, f64, f64)> = per_sec.iter().filter(|p| p.2 > FLOOR_RMS).collect();
    res.insert("active_seconds".into(), active.len().into());
    res.insert("first_active_second".into(), active.first().map(|p| json!(p.0)).unwrap_or(Value::Null));
    let (mut longest, mut run) = (0usize, 0usize);
    for p in &per_sec {
        run = if p.2 <= FLOOR_RMS { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    res.insert("longest_silent_run_seconds".into(), longest.into());
    res.insert("peak".into(), per_sec.iter().map(|p| p.1).max().unwrap_or(0).into());
    let tot: i128 = a.iter().map(|v| (*v as i128) * (*v as i128)).sum();
    res.insert("rms".into(), json!(if a.is_empty() { 0.0 } else { round(isqrt_div(tot, a.len()), 1) }));
    res.insert("clipped_samples".into(), a.iter().filter(|v| **v == 32767 || **v == -32768).count().into());
    let mut chans = Vec::new();
    for c in 0..ch {
        let col: Vec<i64> = a.iter().skip(c).step_by(ch).map(|v| *v as i64).collect();
        let peak = if col.is_empty() { 0 } else { (*col.iter().max().unwrap()).max(-*col.iter().min().unwrap()) };
        let rms = if col.is_empty() { 0.0 } else { round(isqrt_div(col.iter().map(|v| (*v as i128) * (*v as i128)).sum(), col.len()), 1) };
        chans.push(json!({"ch": c, "peak": peak, "rms": rms}));
    }
    res.insert("per_channel".into(), Value::Array(chans));
    if !active.is_empty() {
        let mut loud = active[0];
        for p in &active {
            if p.2 > loud.2 {
                loud = p;
            }
        }
        let lo = (loud.0 * rate * ch).min(a.len());
        let hi = ((loud.0 + 1) * rate * ch).min(a.len());
        let seg = &a[lo..hi];
        let mut mix = Vec::new();
        let mut i = 0;
        while i + 1 < seg.len() {
            mix.push((seg[i] as i64 + seg[i + 1] as i64) as f64 / 2.0);
            i += ch;
        }
        res.insert("loudest_second".into(), loud.0.into());
        res.insert("loudest_second_peak_hz".into(), fft_peak(&mix, rate).map(|v| json!(v)).unwrap_or(Value::Null));
    }
    if let Some(l) = log {
        res.insert("log".into(), log_facts(l, rate)?);
    }
    Ok(res)
}

fn log_facts(path: &str, rate: usize) -> Result<Value, String> {
    let rx = Regex::new(r"^\[\s*([0-9.]+) T\d+\] \[hle\] audout: (\d+) frames \(([0-9.]+) s\) appended, last 5 s: peak=(\d+) rms=([0-9.]+)").unwrap();
    let text = read_lossy(Path::new(path)).map_err(|e| e.to_string())?;
    let mut pts: Vec<(f64, i64)> = Vec::new();
    let (mut opens, mut errs, mut silent) = (0, 0, 0);
    let mut opens_line: Vec<String> = Vec::new();
    for line in py_lines(&text) {
        if let Some(m) = rx.captures(&line) {
            pts.push((m[1].parse().unwrap(), m[2].parse().unwrap()));
        }
        if line.contains("[hle] hwopus: open") {
            opens += 1;
            if line.contains("SILENT") {
                silent += 1;
            }
            if opens_line.len() < 3 {
                opens_line.push(head_chars(line.trim(), 160));
            }
        }
        if line.contains("[hle] hwopus: decode error") {
            errs += 1;
        }
    }
    let mut out = Map::new();
    out.insert("measurements".into(), pts.len().into());
    out.insert("hwopus_opens".into(), opens.into());
    out.insert("hwopus_silent_opens".into(), silent.into());
    out.insert("hwopus_error_lines".into(), errs.into());
    out.insert("hwopus_open_samples".into(), json!(opens_line));
    if pts.len() >= 2 {
        let dt = pts[pts.len() - 1].0 - pts[0].0;
        let df = pts[pts.len() - 1].1 - pts[0].1;
        out.insert("wall_seconds".into(), json!(round(dt, 2)));
        out.insert("audio_seconds".into(), json!(round(df as f64 / rate as f64, 2)));
        out.insert("audio_per_wall".into(), if dt > 0.0 { json!(round(df as f64 / rate as f64 / dt, 3)) } else { Value::Null });
    }
    Ok(Value::Object(out))
}

pub fn analyze_cli(args: &[String]) -> i32 {
    let wav = match args.iter().find(|a| !a.starts_with("--")) {
        Some(w) => w.clone(),
        None => {
            eprintln!("error: the following arguments are required: wav");
            return 2;
        }
    };
    // positional is the first token that is not a flag value
    let wav = {
        let mut i = 0;
        let mut found = None;
        while i < args.len() {
            if args[i].starts_with("--") {
                i += 2;
                continue;
            }
            found = Some(args[i].clone());
            break;
        }
        found.unwrap_or(wav)
    };
    let log = flag_value(args, "--log");
    let json_out = flag_value(args, "--json");
    let min_active: i64 = flag_value(args, "--min-active-seconds").and_then(|v| v.parse().ok()).unwrap_or(10);
    let min_peak: i64 = flag_value(args, "--min-peak").and_then(|v| v.parse().ok()).unwrap_or(2000);
    let mut r = match analyze(&wav, log.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            println!("bad input: {}", e);
            return 2;
        }
    };
    let g = |k: &str| r[k].clone();
    println!(
        "capture {}: {} ch, {} Hz, {:.1} s ({} frames)",
        wav,
        g("channels"),
        g("rate"),
        g("seconds").as_f64().unwrap(),
        g("frames")
    );
    println!("peak {}, rms {:.1}, clipped samples {}", g("peak"), g("rms").as_f64().unwrap(), g("clipped_samples"));
    let first = if g("first_active_second").is_null() { "None".to_string() } else { g("first_active_second").to_string() };
    println!(
        "active seconds (rms > {:.0}): {} of {}, first at {}, longest silent run {} s",
        FLOOR_RMS,
        g("active_seconds"),
        g("per_second").as_array().unwrap().len(),
        first,
        g("longest_silent_run_seconds")
    );
    let chs: Vec<String> = g("per_channel").as_array().unwrap().iter().map(|c| format!("{}: peak {} rms {:.0}", c["ch"], c["peak"], c["rms"].as_f64().unwrap())).collect();
    println!("channels: {}", chs.join(", "));
    if r.contains_key("loudest_second") {
        println!("loudest second {}: strongest bin {:.0} Hz", g("loudest_second"), g("loudest_second_peak_hz").as_f64().unwrap_or(0.0));
    }
    if r.contains_key("log") {
        println!("log: {}", dumps(&g("log"), None, false));
    }
    let ok = g("active_seconds").as_i64().unwrap() >= min_active && g("peak").as_i64().unwrap() >= min_peak;
    r.insert("pass".into(), ok.into());
    if let Some(j) = json_out {
        let _ = write_file(Path::new(&j), crlf(&dumps(&Value::Object(r), Some(1), false)).as_bytes());
    }
    if ok {
        println!("PASS");
        0
    } else {
        println!("FAIL: not enough audible signal (min {} active seconds, peak {})", min_active, min_peak);
        1
    }
}
