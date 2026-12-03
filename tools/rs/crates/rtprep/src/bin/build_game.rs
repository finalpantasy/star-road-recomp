//! Configure, build and install the game executable with CMake (port of tools/rtprep/build_game.py).
//!   build_game [--jobs N] [--clean]
use rtprep::heavy;
use rtprep::util::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(cmd: &[String]) -> (i32, String) {
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    match rtprep::util::run(&mut c, BELOW_NORMAL | NO_WINDOW) {
        Ok(o) => (o.code.unwrap_or(-1), o.combined()),
        Err(e) => (1, e.to_string()),
    }
}

fn build() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut jobs = 8i64;
    let mut clean = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--jobs" => {
                i += 1;
                jobs = args.get(i).and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("build_game: error: argument --jobs: expected an integer");
                    std::process::exit(2)
                });
            }
            s if s.starts_with("--jobs=") => jobs = s[7..].parse().unwrap_or(8),
            "--clean" => clean = true,
            o => {
                eprintln!("build_game: error: unrecognized arguments: {}", o);
                return 2;
            }
        }
        i += 1;
    }
    let root = root();
    let build_dir = PathBuf::from(BUILD);
    let out = build_dir.join("rt-game");
    let rsp = build_dir.join("bin").join("link.rsp");
    if !rsp.exists() {
        println!("missing {} (run tools/lifter/build.py link once)", rsp.display());
        return 2;
    }
    if clean && out.is_dir() {
        let _ = std::fs::remove_dir_all(&out);
    }
    let _ = std::fs::create_dir_all(&out);
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let (rc, o) = run(&[
        CMAKE.into(), "-S".into(), s(&root.join("runtime")), "-B".into(), s(&out), "-G".into(), "MinGW Makefiles".into(),
        "-DCMAKE_C_COMPILER=clang".into(), "-DCMAKE_CXX_COMPILER=clang++".into(), "-DCMAKE_BUILD_TYPE=Release".into(),
        format!("-DSMRPG_GAME_OBJECTS={}", s(&rsp).replace('\\', "/")),
    ]);
    println!("{}", tail_chars(&o, 1500));
    if rc != 0 {
        return rc;
    }
    let (rc, o) = run(&[CMAKE.into(), "--build".into(), s(&out), "--".into(), "-j".into(), jobs.to_string()]);
    println!("{}", tail_chars(&o, 4000));
    if rc != 0 {
        return rc;
    }
    let dst = build_dir.join("bin").join("smrpg.exe");
    if let Err(e) = std::fs::copy(out.join("smrpg.exe"), &dst) {
        eprintln!("{}", e);
        return 1;
    }
    println!("installed {} {}", dst.display(), std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0));
    let sdl = PathBuf::from(std::env::var("SMRPG_SDL3_DIR").unwrap_or_else(|_| r"A:\msys64\ucrt64".into())).join("bin");
    for dll in ["SDL3.dll", "libiconv-2.dll", "libopus-0.dll"] {
        let src = sdl.join(dll);
        if src.exists() {
            let d = build_dir.join("bin").join(dll);
            let _ = std::fs::copy(&src, &d);
            println!("installed {}", d.display());
        } else {
            println!("note: no {} (a build without the platform layer does not need it)", src.display());
        }
    }
    for f in ["input.default.ini", "options.default.ini"] {
        if let Err(e) = std::fs::copy(root.join("config").join(f), build_dir.join("bin").join(f)) {
            eprintln!("{}", e);
            return 1;
        }
    }
    0
}

fn main() {
    let code = match heavy::take("build_game.py") {
        Ok(_slot) => build(),
        Err(e) => {
            println!("[heavy-lock] {}", e);
            heavy::EX_TEMPFAIL
        }
    };
    std::process::exit(code);
}
