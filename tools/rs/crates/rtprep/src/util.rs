//! Shared helpers: process launching at BelowNormal/hidden, PATH lookup, text slicing the way the Python tools did it, hashing.
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const BELOW_NORMAL: u32 = 0x4000;
pub const NO_WINDOW: u32 = 0x0800_0000;
pub const NEW_PROCESS_GROUP: u32 = 0x200;

pub const WORK: &str = r"A:\AI\Recomps\smrpg-work";
pub const BUILD: &str = r"A:\AI\Recomps\smrpg-work\build";
pub const CMAKE: &str = r"A:\AI\Recomps\tools-ext\cmake-4.5.1-windows-x86_64\bin\cmake.exe";

/// Project root: SMRPG_ROOT, else the nearest ancestor of the current directory that looks like the repo, else the checkout this was built from.
pub fn root() -> PathBuf {
    if let Ok(r) = std::env::var("SMRPG_ROOT") {
        if !r.is_empty() {
            return PathBuf::from(r);
        }
    }
    if let Ok(mut d) = std::env::current_dir() {
        loop {
            if d.join("AGENTS.md").is_file() && d.join("runtime").join("decomp").is_dir() {
                return d;
            }
            if !d.pop() {
                break;
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("..").join("..")
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

pub fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// First `n` characters.
pub fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Last `n` characters (Python s[-n:]).
pub fn tail_chars(s: &str, n: usize) -> String {
    let c = s.chars().count();
    s.chars().skip(c.saturating_sub(n)).collect()
}

/// Lines the way a Python text-mode file iterates them (\n, \r\n and \r end a line; the terminator is dropped).
pub fn py_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' => out.push(std::mem::take(&mut cur)),
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn read_lossy(p: &Path) -> std::io::Result<String> {
    Ok(String::from_utf8_lossy(&std::fs::read(p)?).into_owned())
}

/// shutil.which for programs: searches PATH with the PATHEXT extensions.
pub fn which(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 || p.is_absolute() {
        return if p.is_file() { Some(p.to_path_buf()) } else { None };
    }
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .map(|s| s.to_string())
        .collect();
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let direct = dir.join(name);
        let has_ext = Path::new(name).extension().is_some();
        if has_ext && direct.is_file() {
            return Some(direct);
        }
        for e in &exts {
            let c = dir.join(format!("{}{}", name, e));
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

pub struct Out {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl Out {
    pub fn combined(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// Run to completion capturing both pipes (subprocess.run(capture_output=True, text=True)).
pub fn run(cmd: &mut Command, flags: u32) -> std::io::Result<Out> {
    run_timeout(cmd, flags, None, false)
}

/// Like `run` with an optional limit. On expiry the child is killed (its tree too when `tree`) and `timed_out` is set.
pub fn run_timeout(cmd: &mut Command, flags: u32, limit: Option<Duration>, tree: bool) -> std::io::Result<Out> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if flags != 0 {
        cmd.creation_flags(flags);
    }
    let mut child = cmd.spawn()?;
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let mut timed_out = false;
    let code;
    loop {
        match child.try_wait()? {
            Some(st) => {
                code = st.code();
                break;
            }
            None => {
                if let Some(l) = limit {
                    if start.elapsed() > l {
                        timed_out = true;
                        if tree {
                            taskkill_tree(child.id());
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        code = None;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    }
    let so = t1.join().unwrap_or_default();
    let se = t2.join().unwrap_or_default();
    Ok(Out { code, stdout: String::from_utf8_lossy(&so).into_owned(), stderr: String::from_utf8_lossy(&se).into_owned(), timed_out })
}

/// taskkill /PID <pid> /T /F (only ever for a process this tool started).
pub fn taskkill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// A kill-on-close job object for a game run (2026-12-03: an orphaned smrpg.exe outlived its runner, got stuck and held 4.4 million
/// handles for 44 hours). Every process in the job dies when the job's last handle closes, so the game cannot outlive the runner even if
/// the runner itself is killed or crashes.
pub struct GameJob(windows_sys::Win32::Foundation::HANDLE);

impl GameJob {
    pub fn new() -> Option<GameJob> {
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut li: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            li.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &li as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                windows_sys::Win32::Foundation::CloseHandle(h);
                return None;
            }
            Some(GameJob(h))
        }
    }

    /// Put a running child in the job; false when Windows refuses (the caller still has taskkill as a fallback).
    pub fn assign(&self, child: &std::process::Child) -> bool {
        use std::os::windows::io::AsRawHandle;
        unsafe { windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(self.0, child.as_raw_handle() as _) != 0 }
    }

    /// Kill every process still in the job.
    pub fn kill_all(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for GameJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Write bytes, creating parent directories.
pub fn write_file(p: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::File::create(p)?;
    f.write_all(data)
}

/// Text file as Python's write_text / open(..., "w") leaves it on Windows (CRLF).
pub fn write_text_crlf(p: &Path, s: &str) -> std::io::Result<()> {
    write_file(p, crate::pyjson::crlf(s).as_bytes())
}

/// pathlib-style normalisation of a path string: "/" becomes "\\" and repeated separators collapse (a leading "\\\\" is kept).
pub fn win_norm(s: &str) -> String {
    let t = s.replace('/', "\\");
    let (lead, rest) = match t.strip_prefix("\\\\") {
        Some(r) => ("\\\\", r),
        None => ("", &t[..]),
    };
    let mut out = String::from(lead);
    let mut prev_sep = false;
    for c in rest.chars() {
        if c == '\\' {
            if !prev_sep {
                out.push(c);
            }
            prev_sep = true;
        } else {
            out.push(c);
            prev_sep = false;
        }
    }
    if out.len() > 3 && out.ends_with('\\') {
        out.pop();
    }
    out
}

/// Path.resolve() on Windows: absolute, symlinks followed, no \\?\ prefix; a missing tail is appended unresolved.
pub fn resolve(p: &Path) -> PathBuf {
    let mut abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) };
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(&abs) {
            let mut s = c.to_string_lossy().into_owned();
            if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
                s = format!(r"\\{}", r);
            } else if let Some(r) = s.strip_prefix(r"\\?\") {
                s = r.to_string();
            }
            let mut out = PathBuf::from(s);
            for t in tail.iter().rev() {
                out.push(t);
            }
            return PathBuf::from(win_norm(&out.to_string_lossy()));
        }
        match (abs.file_name().map(|f| f.to_os_string()), abs.parent().map(|x| x.to_path_buf())) {
            (Some(f), Some(par)) if par != abs => {
                tail.push(f);
                abs = par;
            }
            _ => return PathBuf::from(win_norm(&abs.to_string_lossy())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_style_lines() {
        assert_eq!(py_lines("a\r\nb\rc\n\nd"), vec!["a", "b", "c", "", "d"]);
        assert_eq!(py_lines("a\n"), vec!["a"]);
    }

    #[test]
    fn slicing_is_by_character() {
        assert_eq!(tail_chars("h\u{e9}llo", 3), "llo");
        assert_eq!(head_chars("h\u{e9}llo", 2), "h\u{e9}");
        assert_eq!(tail_chars("ab", 10), "ab");
    }

    #[test]
    fn pathlib_normalisation() {
        assert_eq!(win_norm(r"F:/a//b\c/"), r"F:\a\b\c");
        assert_eq!(win_norm(r"\\srv\share/x"), r"\\srv\share\x");
    }
}
