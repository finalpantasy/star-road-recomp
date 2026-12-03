//! lifter: inv, irgen, lift, compile, link, status (tools/lifter/build.py), coverage (coverage.py), gen, test-crypto-a64.
use lifter::build::{self, Cfg};
use std::path::PathBuf;

const USAGE: &str = "usage: lifter [--build DIR] [--img DIR] [--inv DIR] [--ir-out DIR] [--root DIR] [--task2 FILE] <cmd> [options] [modules]
  inv | irgen | lift | compile | link | status   [--jobs N] [--budget S] [--limit N] [--only STR] [--no-synth] [--exe]
  coverage [module] [--mask 0xFFE0FC00] [--top N] [--ext simd_a,simd_b]
  gen DIR                      write ops_gen.h and interp_gen.inc
  test-lifter --report F [--per-op N] [--states N] [--skip cargo,boot,oracle]   (tests/test_lifter.py)
  test-crypto-a64 --report F   AArch64 crypto helper vectors (tests/test_crypto_a64.py)";

fn parse_int(s: &str) -> Result<u64, String> {
    let r = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) { u64::from_str_radix(h, 16) } else { s.parse::<u64>() };
    r.map_err(|e| format!("bad number {}: {}", s, e))
}

fn run() -> Result<i32, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = Cfg::new(&build::default_build());
    let mut build_dir: Option<PathBuf> = None;
    let (mut img, mut inv, mut ir_out) = (None, None, None);
    let mut cmd: Option<String> = None;
    let mut mods: Vec<String> = Vec::new();
    let mut mask = 0xFFE0FC00u64;
    let mut top = 30usize;
    let mut report: Option<String> = None;
    let (mut per_op, mut states) = (12u32, 4u32);
    let mut skip = String::new();
    let mut ext: Option<String> = None;
    let mut it = args.into_iter();
    let mut root: Option<PathBuf> = None;
    let mut task2: Option<PathBuf> = None;
    let (mut jobs, mut budget, mut limit, mut only, mut no_synth, mut exe) = (None, None, None, None, false, false);
    while let Some(a) = it.next() {
        let mut val = |n: &str| it.next().ok_or_else(|| format!("{} needs a value", n));
        match a.as_str() {
            "--build" => build_dir = Some(PathBuf::from(val("--build")?)),
            "--img" => img = Some(PathBuf::from(val("--img")?)),
            "--inv" => inv = Some(PathBuf::from(val("--inv")?)),
            "--ir-out" => ir_out = Some(PathBuf::from(val("--ir-out")?)),
            "--root" => root = Some(PathBuf::from(val("--root")?)),
            "--task2" => task2 = Some(PathBuf::from(val("--task2")?)),
            "--jobs" => jobs = Some(parse_int(&val("--jobs")?)? as usize),
            "--budget" => budget = Some(parse_int(&val("--budget")?)?),
            "--limit" => limit = Some(parse_int(&val("--limit")?)? as usize),
            "--only" => only = Some(val("--only")?),
            "--no-synth" => no_synth = true,
            "--exe" => exe = true,
            "--mask" => mask = parse_int(&val("--mask")?)?,
            "--top" => top = parse_int(&val("--top")?)? as usize,
            "--ext" => ext = Some(val("--ext")?),
            "--report" => report = Some(val("--report")?),
            "--skip" => skip = val("--skip")?,
            "--per-op" => per_op = parse_int(&val("--per-op")?)? as u32,
            "--states" => states = parse_int(&val("--states")?)? as u32,
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(0);
            }
            s if s.starts_with("--") => return Err(format!("unknown option {}\n{}", s, USAGE)),
            _ => {
                if cmd.is_none() {
                    cmd = Some(a)
                } else {
                    mods.push(a)
                }
            }
        }
    }
    if let Some(e) = &ext {
        std::env::set_var("SMRPG_EXT", e);
    }
    if let Some(b) = build_dir {
        cfg = Cfg::new(&b);
    }
    if let Some(p) = img {
        cfg.img = p;
    }
    if let Some(p) = inv {
        cfg.inv = p;
    }
    if let Some(p) = ir_out {
        cfg.ir_out = p;
    }
    if let Some(p) = root {
        cfg.root = p;
    }
    if let Some(p) = task2 {
        cfg.task2 = p;
    }
    if let Some(j) = jobs {
        cfg.jobs = j;
    }
    if let Some(b) = budget {
        cfg.budget = b;
    }
    if let Some(l) = limit {
        cfg.limit = l;
    }
    if let Some(o) = only {
        cfg.only = o;
    }
    cfg.no_synth = no_synth;
    cfg.exe = exe;
    let cmd = cmd.ok_or_else(|| USAGE.to_string())?;
    match cmd.as_str() {
        "inv" => build::cmd_inv(&cfg, &mods),
        "irgen" => build::cmd_irgen(&cfg, &mods),
        "lift" => build::cmd_lift(&cfg, &mods),
        "compile" => build::cmd_compile(&cfg),
        "link" => build::cmd_link(&cfg),
        "status" => build::cmd_status(&cfg),
        "coverage" => build::cmd_coverage(&cfg, mods.first().map(|s| s.as_str()).unwrap_or("main"), mask as u32, top),
        "gen" => {
            let d = mods.first().ok_or("gen needs a directory")?;
            lifter::gen::write_all(std::path::Path::new(d)).map_err(|e| e.to_string())?;
            Ok(0)
        }
        "test-lifter" => lifter::tests_rt::lifter_check(&cfg, &report.ok_or("--report is required")?, per_op, states, &skip),
        "test-crypto-a64" => lifter::tests_rt::crypto_a64(&cfg, &report.ok_or("--report is required")?),
        _ => Err(format!("unknown command {}\n{}", cmd, USAGE)),
    }
}

fn main() {
    match run() {
        Ok(c) => std::process::exit(c),
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(2);
        }
    }
}
