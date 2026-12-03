//! tests/upscale/run_upscale_tests.py: upscale pass and present hook tests (needs a built game; hidden, muted, one at a time).
use crate::common::*;
use regex::Regex;
use rtprep::util::*;
use std::path::PathBuf;
use std::process::Command;

const CAP: &str = r"A:\AI\Recomps\smrpg-work\captures\task23\test";
const LAYERS: &str = r"A:\AI\Recomps\new-pokemon-snap\tools\vulkan_sdk\Bin";

struct R {
    results: Vec<(String, bool, String)>,
}

impl R {
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        self.results.push((name.to_string(), ok, detail.to_string()));
        println!("{}{}{}", if ok { "PASS " } else { "FAIL " }, name, if detail.is_empty() { String::new() } else { format!(" : {}", detail) });
    }
}

fn busy() -> Vec<&'static str> {
    let out = rtprep::util::run(&mut Command::new("tasklist"), 0).map(|o| o.stdout.to_lowercase()).unwrap_or_default();
    ["smrpg", "nvn_", "vkdiff"].into_iter().filter(|n| out.contains(n)).collect()
}

fn run_game(tag: &str, seconds: i64, env: &[(&str, String)]) -> String {
    let rg = std::env::current_exe().unwrap().with_file_name("run_game.exe");
    let mut c = Command::new(rg);
    c.args(["--seconds", &seconds.to_string(), "--log", &format!("t23test_{}", tag), "--grep", "FATAL|EXIT"]);
    for (k, v) in env {
        c.arg("--env").arg(format!("{}={}", k, v));
    }
    let _ = rtprep::util::run(&mut c, 0);
    read_lossy(&PathBuf::from(format!(r"{}\logs\t23test_{}.log.err", BUILD, tag))).unwrap_or_default()
}

fn png_size(p: &str) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut d = [0u8; 24];
    std::fs::File::open(p).ok()?.read_exact(&mut d).ok()?;
    if d[..8] == *b"\x89PNG\r\n\x1a\n" {
        Some((u32::from_be_bytes(d[16..20].try_into().unwrap()), u32::from_be_bytes(d[20..24].try_into().unwrap())))
    } else {
        None
    }
}

fn fmt_size(s: Option<(u32, u32)>) -> String {
    s.map(|(w, h)| format!("({}, {})", w, h)).unwrap_or_else(|| "None".into())
}

pub fn main(args: &[String]) -> i32 {
    let root = project_root();
    let seconds: i64 = flag_value(args, "--seconds").and_then(|v| v.parse().ok()).unwrap_or(45);
    let skip_game = has_flag(args, "--skip-game");
    let _ = std::fs::create_dir_all(CAP);
    let mut r = R { results: vec![] };
    // fetch_fsr.py is not part of this port; it is still Python until the thirdparty fetchers move.
    let py = which("python").map(|p| s(&p)).unwrap_or_else(|| "python".into());
    let mut c = Command::new(py);
    c.arg("-I").arg(root.join("tools").join("thirdparty").join("fetch_fsr.py"));
    let f = rtprep::util::run(&mut c, 0);
    let (fok, fdetail) = match f {
        Ok(o) => (o.code == Some(0) && o.stdout.contains("matching"), head_chars(if o.stdout.is_empty() { o.stderr.trim() } else { o.stdout.trim() }, 120)),
        Err(e) => (false, e.to_string()),
    };
    r.check("fetch_fsr pin: files present and matching", fok, &fdetail);
    if !skip_game {
        if !PathBuf::from(format!(r"{}\bin\smrpg.exe", BUILD)).exists() {
            println!("no game build; run tools/rtprep/build_game.py first");
            return 2;
        }
        let b = busy();
        if !b.is_empty() {
            println!("another heavy process is running: {} (one at a time machine-wide); try again later", rtprep::pyjson::repr_list(&b));
            return 3;
        }
        let log = run_game("off", seconds, &[("SMRPG_UPSCALE", "off".into()), ("SMRPG_PRESENT_HASH", "every:300".into())]);
        let eq = Regex::new(r"present-hash: .*mode off .*ref-blit=equal").unwrap().find_iter(&log).count();
        let df = log.matches("ref-blit=DIFFERENT").count();
        r.check("AC1 off: presented image equals today's blit at every hashed frame", eq >= 5 && df == 0, &format!("{} equal, {} different", eq, df));
        let env: Vec<(&str, String)> = vec![
            ("SMRPG_UPSCALE", "fsr1".into()),
            ("SMRPG_UPSCALE_TARGET", "3840x2160".into()),
            ("NVN_VALIDATION", "1".into()),
            ("NVN_LAYER_PATH", LAYERS.into()),
            ("VK_LAYER_PATH", LAYERS.into()),
            ("SMRPG_UPSCALE_CAPTURE_DIR", CAP.into()),
            ("SMRPG_UPSCALE_CAPTURE_FRAMES", "900".into()),
        ];
        if let Ok(rd) = std::fs::read_dir(CAP) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("upscale_000900") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let log = run_game("fsr1", seconds, &env);
        let bad = Regex::new(r"VALIDATION ERROR|validation warning").unwrap().find_iter(&log).count();
        r.check("AC2 fsr1 4K: validation layer on, no errors or warnings", log.contains("validation=1") && bad == 0, &format!("{} messages", bad));
        r.check("AC2 fsr1 4K: pass ran at 1920x1080 -> 3840x2160", log.contains("game image 1920x1080") && log.contains("target 3840x2160"), "");
        let (pin, pout) = (format!(r"{}\upscale_000900_in.png", CAP), format!(r"{}\upscale_000900_out.png", CAP));
        let sizes = (png_size(&pin), png_size(&pout));
        r.check("AC2 fsr1 4K: PNG pair on A:", sizes == (Some((1920, 1080)), Some((3840, 2160))), &format!("{} ({}, {})", pin, fmt_size(sizes.0), fmt_size(sizes.1)));
        let rx = Regex::new(r"gpu time over \d+ frames, (\S+) -> (\S+): easu ([\d.]+) ms, rcas ([\d.]+) ms, copy/blit ([\d.]+) ms, total ([\d.]+) ms \(worst ([\d.]+) ms\)").unwrap();
        let last = rx.captures_iter(&log).last();
        let detail = match &last {
            Some(m) => format!("easu {}, rcas {}, copy/blit {}, total {} ms (worst {})", &m[3], &m[4], &m[5], &m[6], &m[7]),
            None => "none".into(),
        };
        r.check("AC3 fsr1 4K: GPU time logged", last.is_some(), &detail);
        let log = run_game("fsr2", 12, &[("SMRPG_UPSCALE", "fsr2".into())]);
        r.check("fsr2 requested: falls back to the plain blit with a reason", log.contains("fsr2 needs per-pixel motion vectors"), "");
    }
    let ok = r.results.iter().all(|x| x.1);
    let stamp = rtprep::heavy::local_ymd_hm();
    let mut rep = vec![
        "# Upscale test report (task-23)".to_string(),
        "".into(),
        format!("Run {}. Result: {}.", stamp, if ok { "PASS" } else { "FAIL" }),
        "".into(),
        "| Check | Result | Detail |".into(),
        "|---|---|---|".into(),
    ];
    for (n, k, d) in &r.results {
        rep.push(format!("| {} | {} | {} |", n, if *k { "PASS" } else { "FAIL" }, d.replace('|', "/")));
    }
    let dir = root.join("tests").join("upscale").join("reports");
    let _ = std::fs::create_dir_all(&dir);
    let _ = write_text_crlf(&dir.join("UPSCALE_TEST_REPORT.md"), &format!("{}\n", rep.join("\n")));
    println!("{} checks, {} failed", r.results.len(), r.results.iter().filter(|x| !x.1).count());
    if ok {
        0
    } else {
        1
    }
}
