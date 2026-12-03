//! Port of tools/ffmpeg/build.py: build the minimal LGPL-only FFmpeg (VP9 decoder and parser only) that the
//! movie HLE loads at run time (task-21, D-011).
//!   ffmpeg_build [--jobs N] [--clean] [--verify-only] [--configure-only]
//! `--configure-only` (new) stops after writing configure_cmd.txt and running configure. Set SMRPG_FFMPEG_DIR to move
//! the install. Everything lives on A:, nothing from FFmpeg enters Git. Downloads use the system curl.
use fetchers::{download, sha256_file, unzip};
use std::ffi::{CStr, CString, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FFMPEG_VERSION: &str = "9.0.2";
const FFMPEG_SHA256: &str = "8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e";
const NASM_VERSION: &str = "3.02";
const NASM_SHA256: &str = "161d0bfaff53c2f9e9f3e69fd0672323ebabafd1268976a5cec11be92a19aee7";
const MSYS_BASH: &str = r"A:\msys64\usr\bin\bash.exe";
const BELOW_NORMAL: u32 = 0x4000;
const NO_WINDOW: u32 = 0x0800_0000;

struct Dirs {
    dl: PathBuf,
    src: PathBuf,
    tools: PathBuf,
    build: PathBuf,
    logs: PathBuf,
    install: PathBuf,
}

fn join(a: &str, b: &str) -> String {
    if a.ends_with('\\') || a.ends_with('/') { format!("{}{}", a, b) } else { format!("{}\\{}", a, b) }
}

fn dirs() -> Dirs {
    let base = std::env::var("SMRPG_FFMPEG_DIR").unwrap_or_else(|_| r"A:\AI\Recomps\ffmpeg".to_string());
    let build = join(&base, "build");
    Dirs {
        dl: join(&base, "dl").into(),
        src: join(&base, "src").into(),
        tools: join(&base, "tools").into(),
        logs: join(&build, "logs").into(),
        build: build.into(),
        install: join(&base, "install").into(),
    }
}

fn log(msg: &str) {
    println!("[ffmpeg-build] {}", msg);
}

fn die(msg: &str) -> ! {
    eprintln!("{}", msg);
    std::process::exit(1)
}

fn fetch(d: &Dirs, url: &str, sha: &str, name: &str) -> PathBuf {
    std::fs::create_dir_all(&d.dl).unwrap();
    let dst = d.dl.join(name);
    if !dst.exists() {
        log(&format!("download {}", url));
        let part = d.dl.join(format!("{}.part", name));
        download(url, &part).unwrap_or_else(|e| die(&e));
        std::fs::rename(&part, &dst).unwrap();
    }
    let got = sha256_file(&dst).unwrap();
    if got != sha {
        die(&format!("sha256 mismatch for {}: {} (expected {})", name, got, sha));
    }
    dst
}

fn run(cmd: &[String], log_path: &Path, env: &[(String, String)]) -> i32 {
    std::fs::create_dir_all(log_path.parent().unwrap()).unwrap();
    let lf = std::fs::File::create(log_path).unwrap();
    let lf2 = lf.try_clone().unwrap();
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]).stdout(Stdio::from(lf)).stderr(Stdio::from(lf2)).creation_flags(BELOW_NORMAL | NO_WINDOW);
    for (k, v) in env {
        c.env(k, v);
    }
    c.status().map(|s| s.code().unwrap_or(-1)).unwrap_or(-1)
}

fn prepare_sources(d: &Dirs) -> (PathBuf, PathBuf) {
    let url = format!("https://ffmpeg.org/releases/ffmpeg-{}.tar.xz", FFMPEG_VERSION);
    let tar_path = fetch(d, &url, FFMPEG_SHA256, &format!("ffmpeg-{}.tar.xz", FFMPEG_VERSION));
    let src = d.src.join(format!("ffmpeg-{}", FFMPEG_VERSION));
    if !src.is_dir() {
        std::fs::create_dir_all(&d.src).unwrap();
        log(&format!("unpack {}", tar_path.display()));
        let mut input = std::io::BufReader::new(std::fs::File::open(&tar_path).unwrap());
        let mut raw = Vec::new();
        lzma_rs::xz_decompress(&mut input, &mut raw).unwrap_or_else(|e| die(&format!("xz: {:?}", e)));
        tar::Archive::new(std::io::Cursor::new(raw)).unpack(&d.src).unwrap_or_else(|e| die(&format!("tar: {}", e)));
    }
    let nurl = format!("https://www.nasm.us/pub/nasm/releasebuilds/{}/win64/nasm-{}-win64.zip", NASM_VERSION, NASM_VERSION);
    let zp = fetch(d, &nurl, NASM_SHA256, &format!("nasm-{}-win64.zip", NASM_VERSION));
    let nasm_dir = d.tools.join(format!("nasm-{}", NASM_VERSION));
    if !nasm_dir.is_dir() {
        unzip(&zp, &d.tools).unwrap_or_else(|e| die(&e));
    }
    (src, nasm_dir)
}

fn to_msys(p: &Path) -> String {
    let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap().join(p) };
    let s = abs.to_string_lossy().replace('\\', "/");
    let s = s.trim_start_matches("//?/").to_string();
    let b = s.as_bytes();
    if b.len() > 1 && b[1] == b':' { format!("/{}{}", (b[0] as char).to_ascii_lowercase(), &s[2..]) } else { s }
}

fn which(name: &str) -> Option<PathBuf> {
    let exts = ["", ".com", ".exe", ".bat", ".cmd"];
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        for e in exts {
            let p = dir.join(format!("{}{}", name, e));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn configure_args(d: &Dirs) -> Vec<String> {
    let mut v: Vec<String> = vec![format!("--prefix={}", d.install.to_string_lossy().replace('\\', "/"))];
    v.extend(
        [
            "--arch=x86_64", "--target-os=mingw32", "--cc=clang", "--cxx=clang++", "--ar=llvm-ar", "--ranlib=llvm-ranlib", "--nm=llvm-nm",
            "--strip=llvm-strip", "--windres=llvm-windres", "--enable-shared", "--disable-static", "--disable-programs", "--disable-doc",
            "--disable-debug", "--disable-autodetect", "--disable-network", "--disable-iconv", "--disable-schannel", "--disable-avdevice",
            "--disable-avformat", "--disable-avfilter", "--disable-swscale", "--disable-swresample", "--disable-everything", "--enable-avcodec",
            "--enable-avutil", "--enable-decoder=vp9", "--enable-parser=vp9", "--enable-w32threads", "--extra-cflags=-O2",
        ]
        .map(|s| s.to_string()),
    );
    v
}

fn build(d: &Dirs, jobs: u32, clean: bool, configure_only: bool) {
    let (src, nasm_dir) = prepare_sources(d);
    let clang = which("clang").unwrap_or_else(|| die("clang (llvm-mingw) not on PATH"));
    let bdir = d.build.join("obj");
    if clean {
        let _ = std::fs::remove_dir_all(&bdir);
        let _ = std::fs::remove_dir_all(&d.install);
    }
    std::fs::create_dir_all(&bdir).unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    let new_path = [clang.parent().unwrap().to_string_lossy().into_owned(), nasm_dir.to_string_lossy().into_owned(), r"A:\msys64\usr\bin".to_string(), path].join(";");
    let env = vec![("MSYSTEM".to_string(), "MSYS".to_string()), ("CHERE_INVOKING".to_string(), "1".to_string()), ("PATH".to_string(), new_path)];
    let conf = configure_args(d).iter().map(|a| if a.contains(' ') { format!("'{}'", a) } else { a.clone() }).collect::<Vec<_>>().join(" ");
    let script = format!("cd {} && {}/configure {}", to_msys(&bdir), to_msys(&src), conf);
    for bad in ["--enable-gpl", "--enable-nonfree", "--enable-version3"] {
        assert!(!script.contains(bad));
    }
    std::fs::create_dir_all(&d.logs).unwrap();
    std::fs::write(d.logs.join("configure_cmd.txt"), format!("{}\n", script)).unwrap();
    log("configure");
    if run(&[MSYS_BASH.to_string(), "-c".into(), script], &d.logs.join("configure.log"), &env) != 0 {
        die(&format!("configure failed, see {}", d.logs.join("configure.log").display()));
    }
    if configure_only {
        return;
    }
    log(&format!("make -j{}", jobs));
    let mk = format!("cd {} && make -j{} && make install", to_msys(&bdir), jobs);
    if run(&[MSYS_BASH.to_string(), "-c".into(), mk], &d.logs.join("make.log"), &env) != 0 {
        die(&format!("make failed, see {}", d.logs.join("make.log").display()));
    }
}

type FnPtr = unsafe extern "system" fn() -> isize;

fn verify(d: &Dirs) {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR};
    let bindir = d.install.join("bin");
    let mut dlls: Vec<String> = std::fs::read_dir(&bindir)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|f| f.starts_with("avcodec-") && f.ends_with(".dll")).collect())
        .unwrap_or_default();
    dlls.sort();
    if dlls.is_empty() {
        die(&format!("no avcodec DLL in {}", bindir.display()));
    }
    let wide: Vec<u16> = OsStr::new(&bindir.join(&dlls[0])).encode_wide().chain(Some(0)).collect();
    let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) };
    if h.is_null() {
        die(&format!("cannot load {}", dlls[0]));
    }
    #[allow(clippy::useless_transmute)]
    let sym = |n: &str| -> FnPtr {
        let c = CString::new(n).unwrap();
        let p = unsafe { GetProcAddress(h, c.as_ptr() as *const u8) };
        unsafe { std::mem::transmute::<_, FnPtr>(p.unwrap_or_else(|| die(&format!("missing export {}", n)))) }
    };
    let cstr = |f: FnPtr| -> String {
        let p: unsafe extern "system" fn() -> *const std::os::raw::c_char = unsafe { std::mem::transmute(f) };
        unsafe { CStr::from_ptr(p()).to_string_lossy().into_owned() }
    };
    let lic = cstr(sym("avcodec_license"));
    let cfg = cstr(sym("avcodec_configuration"));
    let ver: u32 = unsafe { std::mem::transmute::<FnPtr, unsafe extern "system" fn() -> u32>(sym("avcodec_version"))() };
    let find: unsafe extern "system" fn(*const std::os::raw::c_char) -> *const std::ffi::c_void = unsafe { std::mem::transmute(sym("avcodec_find_decoder_by_name")) };
    let has = |n: &str| -> bool {
        let c = CString::new(n).unwrap();
        !unsafe { find(c.as_ptr()) }.is_null()
    };
    let vp9 = has("vp9");
    let other: Vec<String> = ["h264", "hevc", "aac", "libx264"].iter().filter(|n| has(n)).map(|n| format!("b'{}'", n)).collect();
    let lines = [format!("dll: {}", dlls[0]),
        format!("avcodec_version: {}.{}.{}", ver >> 16, (ver >> 8) & 255, ver & 255),
        format!("avcodec_license: {}", lic),
        format!("avcodec_configuration: {}", cfg),
        format!("vp9 decoder present: {}", if vp9 { "True" } else { "False" }),
        format!("other decoders present (expected none): [{}]", other.join(", "))];
    std::fs::create_dir_all(&d.logs).unwrap();
    std::fs::write(d.logs.join("license.txt"), lines.join("\n") + "\n").unwrap();
    println!("{}", lines.join("\n"));
    let bad: Vec<String> = ["--enable-gpl", "--enable-nonfree", "--enable-version3"].iter().filter(|a| cfg.contains(*a)).map(|a| format!("'{}'", a)).collect();
    if !lic.contains("LGPL") || lic.replace("LGPL", "").contains("GPL") || !bad.is_empty() || !vp9 || !other.is_empty() {
        die(&format!("verify FAILED (license '{}', bad flags [{}])", lic, bad.join(", ")));
    }
    log("verify OK: LGPL, VP9 only");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut jobs, mut clean, mut verify_only, mut conf_only) = (8u32, false, false, false);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--jobs" => {
                i += 1;
                jobs = args[i].parse().expect("--jobs");
            }
            "--clean" => clean = true,
            "--verify-only" => verify_only = true,
            "--configure-only" => conf_only = true,
            a => die(&format!("unknown argument {}", a)),
        }
        i += 1;
    }
    let d = dirs();
    if !verify_only {
        build(&d, jobs, clean, conf_only);
        if conf_only {
            return;
        }
    }
    verify(&d);
}
