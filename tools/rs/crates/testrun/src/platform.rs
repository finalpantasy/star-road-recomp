//! tests/platform/run_platform_tests.py: platform layer unit tests, options store test, optional hidden muted game run.
use crate::common::*;
use regex::Regex;
use rtprep::util::*;
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible};

const FLAGS: u32 = BELOW_NORMAL | NO_WINDOW;

fn sdl_dir() -> String {
    env_or("SMRPG_SDL3_DIR", r"A:\msys64\ucrt64")
}

fn out_dir() -> PathBuf {
    PathBuf::from(format!(r"{}\platform_tests", BUILD))
}

fn muted(cmd: &mut Command) {
    cmd.env("SDL_AUDIO_DRIVER", "dummy").env("SDL_AUDIODRIVER", "dummy");
}

/// Ok(None) = not run, Ok(Some(exe)) built, Err = build failed.
fn build_unit(root: &Path) -> Result<Option<PathBuf>, ()> {
    let sdl = PathBuf::from(sdl_dir());
    let clang = which("clang");
    if clang.is_none() || !sdl.join("include").join("SDL3").join("SDL.h").exists() {
        println!("NOT_RUN: clang or SDL3 headers missing (SMRPG_SDL3_DIR={})", sdl.display());
        return Ok(None);
    }
    let out = out_dir();
    let _ = std::fs::create_dir_all(&out);
    let exe = out.join("test_platform.exe");
    let plat = root.join("runtime").join("platform");
    let mut cmd = Command::new(clang.unwrap());
    cmd.args(["-O1", "-g", "-Wall", "-Wextra", "-Wno-unused-parameter", "-std=gnu11", "-idirafter"])
        .arg(sdl.join("include"))
        .arg(root.join("tests").join("platform").join("test_platform.c"))
        .arg(plat.join("pad.c"))
        .arg(plat.join("plat_audio.c"))
        .arg(plat.join("hidshm.c"))
        .arg(sdl.join("lib").join("libSDL3.dll.a"))
        .arg("-o")
        .arg(&exe);
    let p = rtprep::util::run(&mut cmd, FLAGS).map_err(|_| ())?;
    if p.code != Some(0) {
        println!("BUILD FAILED\n{}", tail_chars(&p.combined(), 3000));
        return Err(());
    }
    for dll in ["SDL3.dll", "libiconv-2.dll"] {
        let _ = std::fs::copy(sdl.join("bin").join(dll), out.join(dll));
    }
    Ok(Some(exe))
}

fn build_options_test(root: &Path) -> Result<Option<PathBuf>, ()> {
    let clang = match which("clang") {
        Some(c) => c,
        None => return Ok(None),
    };
    let out = out_dir();
    let _ = std::fs::create_dir_all(&out);
    let exe = out.join("test_options.exe");
    let mut cmd = Command::new(clang);
    cmd.args(["-O1", "-g", "-Wall", "-Wextra", "-std=gnu11"])
        .arg(root.join("tests").join("platform").join("test_options.c"))
        .arg(root.join("runtime").join("platform").join("overlay").join("options.c"))
        .arg("-o")
        .arg(&exe);
    let p = rtprep::util::run(&mut cmd, FLAGS).map_err(|_| ())?;
    if p.code != Some(0) {
        println!("BUILD FAILED (test_options)\n{}", tail_chars(&p.combined(), 3000));
        return Err(());
    }
    Ok(Some(exe))
}

fn run_unit(exe: &Path, root: &Path) -> (i32, String) {
    let mut cmd = Command::new(exe);
    cmd.arg(out_dir()).arg(root).current_dir(out_dir());
    muted(&mut cmd);
    match run_merged(&mut cmd, FLAGS, Some(Duration::from_secs(60))) {
        Ok((_, out, true)) => (124, format!("{}\n(killed after 60 s)", out)),
        Ok((code, out, false)) => (code.unwrap_or(-1), out),
        Err(e) => (1, e.to_string()),
    }
}

static mut FOUND: Vec<(isize, bool, String)> = Vec::new();
static mut TARGET: u32 = 0;

unsafe extern "system" fn enum_cb(h: HWND, _: LPARAM) -> BOOL {
    let mut owner = 0u32;
    GetWindowThreadProcessId(h, &mut owner);
    if owner == TARGET {
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), 256);
        let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        #[allow(static_mut_refs)]
        FOUND.push((h as isize, IsWindowVisible(h) != 0, title));
    }
    1
}

/// Every top-level window owned by pid: (hwnd, visible, title).
fn windows_of(pid: u32) -> Vec<(isize, bool, String)> {
    unsafe {
        TARGET = pid;
        #[allow(static_mut_refs)]
        FOUND.clear();
        EnumWindows(Some(enum_cb), 0);
        #[allow(static_mut_refs)]
        FOUND.clone()
    }
}

struct GameRun {
    polls: u32,
    windows: BTreeMap<isize, String>,
    ever_visible: bool,
    log: String,
    path: String,
    pid: u32,
}

fn run_game(seconds: i64) -> Option<GameRun> {
    let exe = format!(r"{}\bin\smrpg.exe", BUILD);
    if !Path::new(&exe).exists() {
        println!("NOT_RUN: no {} (python -I tools/rtprep/build_game.py)", exe);
        return None;
    }
    let log = format!(r"{}\logs\platform_hidden.log", BUILD);
    let mut cmd = Command::new(&exe);
    muted(&mut cmd);
    cmd.env("SMRPG_NVDEC_OK", "1");
    cmd.args(["--max-seconds", &seconds.to_string(), "--log", &log, "--img", &format!(r"{}\img", BUILD)]);
    let errf = std::fs::File::create(format!("{}.err", log)).ok()?;
    cmd.stdout(Stdio::null()).stderr(errf).creation_flags(FLAGS);
    let mut child = cmd.spawn().ok()?;
    let mut seen = BTreeMap::new();
    let (mut ever_visible, mut polls) = (false, 0);
    let t0 = Instant::now();
    while child.try_wait().ok().flatten().is_none() && t0.elapsed().as_secs_f64() < (seconds + 30) as f64 {
        for (h, vis, title) in windows_of(child.id()) {
            seen.insert(h, title);
            ever_visible = ever_visible || vis;
        }
        polls += 1;
        std::thread::sleep(Duration::from_millis(250));
    }
    if child.try_wait().ok().flatten().is_none() {
        taskkill_tree(child.id());
    }
    let text = read_lossy(Path::new(&log)).unwrap_or_default();
    Some(GameRun { polls, windows: seen, ever_visible, log: text, path: log, pid: child.id() })
}

pub fn main(args: &[String]) -> i32 {
    let root = project_root();
    let game = has_flag(args, "--game");
    let game_seconds: i64 = flag_value(args, "--game-seconds").and_then(|v| v.parse().ok()).unwrap_or(30);
    let mut lines: Vec<String> = vec!["# Platform test report (task-22)".into(), "".into(), "Generated by tests/platform/run_platform_tests.py.".into(), "".into()];
    let mut code = 0;
    let exe = match build_unit(&root) {
        Ok(Some(e)) => e,
        Ok(None) => return 3,
        Err(()) => return 1,
    };
    let (rc, out) = run_unit(&exe, &root);
    println!("{}", out);
    lines.extend(["## Unit test (test_platform.c)".into(), "".into(), "```".into(), tail_chars(out.trim(), 3500), "```".into(), "".into(), format!("Exit code {}.", rc), "".into()]);
    if rc != 0 {
        code = 1;
    }
    match build_options_test(&root) {
        Err(()) => code = 1,
        Ok(Some(oexe)) => {
            let (rc2, out2) = run_unit(&oexe, &root);
            println!("{}", out2);
            lines.extend(["## Options store (test_options.c, task-16)".into(), "".into(), "```".into(), tail_chars(out2.trim(), 2000), "```".into(), "".into(), format!("Exit code {}.", rc2), "".into()]);
            if rc2 != 0 {
                code = 1;
            }
        }
        Ok(None) => {}
    }
    if game {
        let r = match run_game(game_seconds) {
            Some(r) => r,
            None => return 3,
        };
        let txt = &r.log;
        let re1 = Regex::new(r"window state \(created\).*IsWindowVisible=0.*sdl_hidden=1").unwrap();
        let checks: Vec<(String, bool)> = vec![
            ("the SDL window exists (Windows reports it for the process)".into(), !r.windows.is_empty()),
            (format!("no window of the process was ever visible ({} polls of EnumWindows)", r.polls), !r.ever_visible),
            ("log: window created hidden (IsWindowVisible=0, sdl_hidden=1)".into(), re1.is_match(txt)),
            ("log: audio off, null sink".into(), txt.contains("platform: audio off: null sink, no device")),
            ("log: no audio device opened".into(), !txt.contains("audio device open")),
            ("log: Vulkan surface came from the hidden SDL window".into(), txt.contains("Vulkan surface created from the SDL window (hidden)")),
            ("log: pad samples are being published".into(), txt.contains("pad samples published")),
        ];
        let wins = if r.windows.is_empty() {
            "none".to_string()
        } else {
            format!("{{{}}}", r.windows.iter().map(|(h, t)| format!("{}: {}", h, rtprep::pyjson::repr_str(t))).collect::<Vec<_>>().join(", "))
        };
        lines.extend([format!("## Hidden run ({} s, muted, pid {})", game_seconds, r.pid), "".into(), format!("Windows seen: {}", wins), "".into()]);
        for (name, ok) in checks {
            println!("{}{}", if ok { "PASS " } else { "FAIL " }, name);
            lines.push(format!("- {} {}", if ok { "PASS" } else { "FAIL" }, name));
            if !ok {
                code = 1;
            }
        }
        lines.extend(["".into(), format!("Log: {}", r.path), "".into()]);
    }
    let report = root.join("tests").join("platform").join("reports").join("PLATFORM_TEST_REPORT.md");
    let _ = std::fs::create_dir_all(report.parent().unwrap());
    let _ = std::fs::write(&report, format!("{}\n", lines.join("\n")));
    println!("report {} exit {}", report.display(), code);
    code
}
