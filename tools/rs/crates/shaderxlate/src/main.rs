//! shaderxlate CLI: `batch` (cache builder) and `translate` (one program).

use shaderxlate::{container, lift::Compat, translate};

fn usage() -> i32 {
    eprintln!(
        "usage:\n  shaderxlate batch [--shaders DIR] [--out DIR] [--jobs N] [--limit N] [--no-val] [--keys FILE] [--extra DIR]...\n  shaderxlate translate <corpus_dir> <key> [--stage vs|fs|gs|tcs|tes|cs] [--out DIR] [--mode structured|dispatcher]
  shaderxlate cmpdirs <dirA> <dirB>"
    );
    2
}

fn translate_one(args: &[String]) -> i32 {
    if args.len() < 2 {
        return usage();
    }
    let (corpus, key) = (&args[0], &args[1]);
    let mut stage: Option<String> = None;
    let mut out = ".".to_string();
    let mut mode = "structured".to_string();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--stage" => {
                stage = args.get(i + 1).cloned();
                i += 1;
            }
            "--out" => {
                out = args.get(i + 1).cloned().unwrap_or(out);
                i += 1;
            }
            "--mode" => {
                mode = args.get(i + 1).cloned().unwrap_or(mode);
                i += 1;
            }
            "--dump" => {
                eprintln!("--dump (IR text dump) is not ported; use the Python translator for it");
                return 2;
            }
            _ => return usage(),
        }
        i += 1;
    }
    let data = match std::fs::read(format!("{}/{}.data", corpus, key)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    let ctrl = match std::fs::read(format!("{}/{}.ctrl", corpus, key)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    let st: &'static str = match stage.as_deref().and_then(container::stage_name) {
        Some(s) => s,
        None => container::nvn_stage(&ctrl).unwrap_or("fs"),
    };
    let mode: &'static str = if mode == "dispatcher" { "dispatcher" } else { "structured" };
    let compat = match Compat::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}", e);
            return 1;
        }
    };
    match translate::translate(st, &ctrl, &data, mode, &compat) {
        Ok((spv, man)) => {
            let path = std::path::Path::new(&out).join(format!("{}.spv", key));
            if let Err(e) = std::fs::write(&path, &spv) {
                eprintln!("{}", e);
                return 1;
            }
            let cf = match man.get("cf_mode") {
                Some(shaderxlate::json::Value::Str(s)) => s.clone(),
                _ => "None".into(),
            };
            match translate::validate(&path) {
                Ok((ok, msg)) => {
                    println!("{} spirv-val {} {}", cf, if ok { "OK" } else { "FAIL" }, msg.chars().take(2000).collect::<String>());
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    1
                }
            }
        }
        Err(translate::TErr::Failed(s)) => {
            eprintln!("failed: {}", s);
            1
        }
        Err(translate::TErr::Internal(s)) => {
            eprintln!("internal error: {}", s);
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(|s| s.as_str()) {
        Some("batch") => shaderxlate::batch::main(&args[1..]),
        Some("translate") => translate_one(&args[1..]),
        Some("cmpdirs") if args.len() >= 3 => {
            let (na, nb, d) = cmpdirs(std::path::Path::new(&args[1]), std::path::Path::new(&args[2]));
            for x in d.iter().take(20) {
                println!("{}", x);
            }
            println!("files A={} B={} differences={}", na, nb, d.len());
            if d.is_empty() { 0 } else { 1 }
        }
        _ => usage(),
    };
    std::process::exit(code);
}

/// `shaderxlate cmpdirs A B`: byte-compare two output trees (parity checks against the Python tool).
pub fn cmpdirs(a: &std::path::Path, b: &std::path::Path) -> (usize, usize, Vec<String>) {
    fn walk(d: &std::path::Path, base: &std::path::Path, out: &mut Vec<String>) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, base, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let (mut fa, mut fb) = (Vec::new(), Vec::new());
    walk(a, a, &mut fa);
    walk(b, b, &mut fb);
    fa.sort();
    fb.sort();
    let mut diffs = Vec::new();
    let sb: std::collections::HashSet<&String> = fb.iter().collect();
    let sa: std::collections::HashSet<&String> = fa.iter().collect();
    for f in &fa {
        if !sb.contains(f) {
            diffs.push(format!("only in A: {}", f));
        } else if std::fs::read(a.join(f)).ok() != std::fs::read(b.join(f)).ok() {
            diffs.push(format!("differs: {}", f));
        }
    }
    for f in &fb {
        if !sa.contains(f) {
            diffs.push(format!("only in B: {}", f));
        }
    }
    (fa.len(), fb.len(), diffs)
}
