//! Batch driver (port of batch.py): translate every stage program in the scanned corpus into the v1
//! cache layout (index.jsonl, spv/, meta/, variants.jsonl, report.json, failures.jsonl).

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::container;
use crate::json::{self, Value};
use crate::lift::Compat;
use crate::translate::{self, TErr, TRANSLATOR};
use crate::jobj;

#[cfg(windows)]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn SetPriorityClass(h: isize, c: u32) -> i32;
}

/// Drop this process (and the tools it starts, which inherit the class) to BelowNormal.
pub fn below_normal() {
    #[cfg(windows)]
    unsafe {
        SetPriorityClass(GetCurrentProcess(), 0x0000_4000);
    }
}

/// Text-mode newline of the platform the Python tool wrote with ("\r\n" on Windows).
fn nl(s: &str) -> String {
    if cfg!(windows) {
        s.replace('\n', "\r\n")
    } else {
        s.to_string()
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, data).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {}", path.display(), e))
}

fn trunc_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub struct Item {
    key: String,
    stage: &'static str,
    corpus: Option<PathBuf>,
}

struct Ctx {
    corpus: PathBuf,
    out: PathBuf,
    val: bool,
    tmp: PathBuf,
    compat: Compat,
}

fn panic_msg(p: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

fn work_inner(ctx: &Ctx, item: &Item, rec: &mut Value) -> Result<(), TErr> {
    let corpus = item.corpus.as_ref().unwrap_or(&ctx.corpus);
    let key = &item.key;
    let data = std::fs::read(corpus.join(format!("{}.data", key))).map_err(|e| TErr::Internal(format!("OSError: {}", e)))?;
    let ctrl = std::fs::read(corpus.join(format!("{}.ctrl", key))).map_err(|e| TErr::Internal(format!("OSError: {}", e)))?;
    let mut last: Option<(Vec<u8>, Value, bool, String)> = None;
    for mode in ["structured", "dispatcher"] {
        let (spv, man) = translate::translate(item.stage, &ctrl, &data, mode, &ctx.compat)?;
        if !ctx.val {
            last = Some((spv, man, true, String::new()));
            break;
        }
        let tmp = ctx.tmp.join(format!("{}.spv", key));
        std::fs::write(&tmp, &spv).map_err(|e| TErr::Internal(format!("OSError: {}", e)))?;
        let (ok, msg) = translate::validate(&tmp).map_err(TErr::Internal)?;
        let _ = std::fs::remove_file(&tmp);
        let cf = man.get("cf_mode").cloned();
        last = Some((spv, man, ok, msg));
        if ok || cf == Some(Value::s("dispatcher")) {
            break;
        }
    }
    let (spv, mut man, ok, msg) = last.unwrap();
    let insns = man.get("insns").cloned().unwrap_or(Value::Null);
    rec.set("insns", insns);
    rec.set("cf_mode", man.get("cf_mode").cloned().unwrap_or(Value::Null));
    rec.set("spirv_val", Value::s(if ok { "ok" } else { "fail" }));
    if !ok {
        rec.set("status", Value::s("failed"));
        let reason = if msg.is_empty() {
            "spirv-val failed".to_string()
        } else {
            format!("spirv-val: {}", trunc_chars(msg.lines().next().unwrap_or(""), 300))
        };
        rec.set("reason", Value::Str(reason));
        rec.set("val_msg", Value::Str(trunc_chars(&msg, 2000)));
    } else {
        let rel_spv = format!("spv/{}/{}.spv", &key[..2], key);
        let rel_meta = format!("meta/{}/{}.json", &key[..2], key);
        write_atomic(&ctx.out.join(&rel_spv), &spv).map_err(|e| TErr::Internal(format!("OSError: {}", e)))?;
        man.set("status", Value::s("ok"));
        man.set("spv", Value::Str(rel_spv.clone()));
        man.set("meta", Value::Str(rel_meta.clone()));
        write_atomic(&ctx.out.join(&rel_meta), nl(&json::to_string_indent1(&man)).as_bytes())
            .map_err(|e| TErr::Internal(format!("OSError: {}", e)))?;
        rec.set("status", Value::s("ok"));
        rec.set("spv", Value::Str(rel_spv));
        rec.set("meta", Value::Str(rel_meta));
    }
    Ok(())
}

fn work(ctx: &Ctx, item: &Item) -> Value {
    let t0 = Instant::now();
    let mut rec = jobj! {"key" => Value::s(&item.key), "stage" => Value::s(item.stage), "translator" => Value::s(TRANSLATOR)};
    let r = catch_unwind(AssertUnwindSafe(|| work_inner(ctx, item, &mut rec)));
    match r {
        Ok(Ok(())) => {}
        Ok(Err(TErr::Failed(s))) => {
            rec.set("status", Value::s("failed"));
            rec.set("reason", Value::Str(s));
        }
        Ok(Err(TErr::Internal(s))) => {
            rec.set("status", Value::s("failed"));
            rec.set("reason", Value::Str(format!("internal error: {}", s)));
        }
        Err(p) => {
            rec.set("status", Value::s("failed"));
            rec.set("reason", Value::Str(format!("internal error: panic: {}", panic_msg(p))));
        }
    }
    let ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
    rec.set("ms", Value::Float(ms));
    rec
}

fn is_hex_lower(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

/// `re.sub(r'0x[0-9a-f]+', 'ADDR', r)`, then digit runs to N for internal errors, cut at 160 chars.
pub fn reason_class(r: &str) -> String {
    let b = r.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'0' && b.get(i + 1) == Some(&b'x') && b.get(i + 2).map(|&c| is_hex_lower(c)).unwrap_or(false) {
            let mut j = i + 2;
            while j < b.len() && is_hex_lower(b[j]) {
                j += 1;
            }
            out.push_str("ADDR");
            i = j;
        } else {
            let ch = r[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    if out.starts_with("internal") {
        let mut o2 = String::new();
        let mut in_digits = false;
        for ch in out.chars() {
            if ch.is_ascii_digit() {
                if !in_digits {
                    o2.push('N');
                    in_digits = true;
                }
            } else {
                in_digits = false;
                o2.push(ch);
            }
        }
        out = o2;
    }
    trunc_chars(&out, 160)
}

struct Args {
    shaders: PathBuf,
    out: Option<PathBuf>,
    jobs: usize,
    limit: usize,
    no_val: bool,
    keys: Option<PathBuf>,
    extra: Option<Vec<PathBuf>>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        shaders: PathBuf::from(r"A:\AI\Recomps\smrpg-work\shaders"),
        out: None,
        jobs: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16),
        limit: 0,
        no_val: false,
        keys: None,
        extra: None,
    };
    let mut i = 0;
    let need = |i: usize| -> Result<&String, String> { args.get(i + 1).ok_or_else(|| format!("{} needs a value", args[i])) };
    while i < args.len() {
        match args[i].as_str() {
            "--shaders" => {
                a.shaders = PathBuf::from(need(i)?);
                i += 1;
            }
            "--out" => {
                a.out = Some(PathBuf::from(need(i)?));
                i += 1;
            }
            "--jobs" => {
                a.jobs = need(i)?.parse().map_err(|_| "bad --jobs".to_string())?;
                i += 1;
            }
            "--limit" => {
                a.limit = need(i)?.parse().map_err(|_| "bad --limit".to_string())?;
                i += 1;
            }
            "--no-val" => a.no_val = true,
            "--keys" => {
                a.keys = Some(PathBuf::from(need(i)?));
                i += 1;
            }
            "--extra" => {
                a.extra.get_or_insert_with(Vec::new).push(PathBuf::from(need(i)?));
                i += 1;
            }
            x => return Err(format!("unknown argument {}", x)),
        }
        i += 1;
    }
    Ok(a)
}

fn jstr(v: &serde_json::Value) -> Option<&str> {
    v.as_str()
}

/// Entry point of `shaderxlate batch`. Returns the process exit code.
pub fn main(args: &[String]) -> i32 {
    below_normal();
    if std::env::var("SXL_COMPAT").map(|v| !v.is_empty()).unwrap_or(false) {
        eprintln!("SXL_COMPAT is set: oracle-compat switches never go into the cache. Unset it.");
        return 1;
    }
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{}", e);
            return 2;
        }
    };
    match run(a) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}

fn run(a: Args) -> Result<(), String> {
    let corpus = a.shaders.join("corpus");
    let out = a.out.clone().unwrap_or_else(|| a.shaders.join("cache").join("v1"));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {}", out.display(), e))?;
    let mut stages: HashMap<String, &'static str> = HashMap::new();
    let var_path = a.shaders.join("variants.jsonl");
    let var_text = std::fs::read_to_string(&var_path).map_err(|e| format!("{}: {}", var_path.display(), e))?;
    let mut variants: Vec<serde_json::Value> = Vec::new();
    for line in var_text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(line).map_err(|e| format!("variants.jsonl: {}", e))?;
        if let Some(m) = v.get("stages").and_then(|s| s.as_object()) {
            for (st, k) in m {
                if let (Some(k), Some(st)) = (jstr(k), container::stage_name(st)) {
                    stages.insert(k.to_string(), st);
                }
            }
        }
        variants.push(v);
    }
    let mut src: HashMap<String, PathBuf> = HashMap::new();
    let extra: Vec<PathBuf> = match &a.extra {
        Some(e) => e.clone(),
        None => {
            let d = a.shaders.join("missing");
            if d.is_dir() {
                vec![d]
            } else {
                vec![]
            }
        }
    };
    for d in &extra {
        let mut names: Vec<String> = std::fs::read_dir(d)
            .map_err(|e| format!("{}: {}", d.display(), e))?
            .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
            .collect();
        names.sort();
        for f in names {
            if let Some(k) = f.strip_suffix(".data") {
                let ctrl = std::fs::read(d.join(format!("{}.ctrl", k))).map_err(|e| format!("{}: {}", k, e))?;
                if let Some(st) = container::nvn_stage(&ctrl) {
                    if !stages.contains_key(k) {
                        stages.insert(k.to_string(), st);
                        src.insert(k.to_string(), d.clone());
                    }
                }
            }
        }
    }
    let mut keys: Vec<String> = {
        let mut k: Vec<String> = stages.keys().cloned().collect();
        k.sort();
        k
    };
    if let Some(kf) = &a.keys {
        let t = std::fs::read_to_string(kf).map_err(|e| format!("{}: {}", kf.display(), e))?;
        keys = t.lines().map(|x| x.trim().to_string()).filter(|x| !x.is_empty() && stages.contains_key(x)).collect();
    }
    if a.limit > 0 {
        keys.truncate(a.limit);
    }
    let t0 = Instant::now();
    let compat = Compat::from_env()?;
    let tmp = out.join(".sxl_tmp");
    if !a.no_val {
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    }
    let ctx = Arc::new(Ctx { corpus, out: out.clone(), val: !a.no_val, tmp: tmp.clone(), compat });
    let items: Arc<Vec<Item>> = Arc::new(
        keys.iter().map(|k| Item { key: k.clone(), stage: stages[k], corpus: src.get(k).cloned() }).collect(),
    );
    let next = Arc::new(AtomicUsize::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    let results: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::with_capacity(items.len())));
    std::panic::set_hook(Box::new(|_| {}));
    let total = items.len();
    let mut handles = Vec::new();
    for _ in 0..a.jobs.max(1) {
        let (ctx, items, next, done, results) = (ctx.clone(), items.clone(), next.clone(), done.clone(), results.clone());
        let h = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || {
                below_normal();
                let mut local: Vec<Value> = Vec::new();
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= items.len() {
                        break;
                    }
                    local.push(work(&ctx, &items[i]));
                    let d = done.fetch_add(1, Ordering::SeqCst) + 1;
                    if d % 2000 == 0 {
                        println!("{}/{} {:.0}s", d, items.len(), t0.elapsed().as_secs_f64());
                    }
                }
                results.lock().unwrap().extend(local);
            })
            .map_err(|e| e.to_string())?;
        handles.push(h);
    }
    for h in handles {
        h.join().map_err(|_| "worker thread died".to_string())?;
    }
    let _ = total;
    let mut recs: Vec<Value> = std::mem::take(&mut *results.lock().unwrap());
    let rkey = |r: &Value| -> String {
        match r.get("key") {
            Some(Value::Str(s)) => s.clone(),
            _ => String::new(),
        }
    };
    recs.sort_by_key(rkey);
    if !a.no_val {
        let _ = std::fs::remove_dir(&tmp);
    }
    let full = a.limit == 0 && a.keys.is_none();
    let idx_name = if full { "index.jsonl" } else { "index.partial.jsonl" };
    let mut idx = String::new();
    for r in &recs {
        let mut line = Value::obj();
        for k in ["key", "stage", "status", "reason", "spv", "meta", "insns", "translator"] {
            line.set(k, r.get(k).cloned().unwrap_or(Value::Null));
        }
        if src.contains_key(&rkey(r)) {
            line.set("source", Value::s("nvn_dump"));
        }
        idx.push_str(&json::to_string(&line));
        idx.push('\n');
    }
    std::fs::write(out.join(idx_name), nl(&idx)).map_err(|e| e.to_string())?;
    if full {
        std::fs::copy(&var_path, out.join("variants.jsonl")).map_err(|e| e.to_string())?;
    }
    let status_of = |r: &Value| -> String {
        match r.get("status") {
            Some(Value::Str(s)) => s.clone(),
            _ => String::new(),
        }
    };
    let str_of = |r: &Value, k: &str| -> String {
        match r.get(k) {
            Some(Value::Str(s)) => s.clone(),
            _ => String::new(),
        }
    };
    // by_stage: Counter keyed (stage, status), sorted by the tuple
    let mut by_stage: Vec<((String, String), i64)> = Vec::new();
    for r in &recs {
        let k = (str_of(r, "stage"), status_of(r));
        match by_stage.iter_mut().find(|(x, _)| *x == k) {
            Some(e) => e.1 += 1,
            None => by_stage.push((k, 1)),
        }
    }
    by_stage.sort_by(|x, y| x.0.cmp(&y.0));
    // failure reasons: Counter.most_common (stable on first appearance)
    let mut reasons: Vec<(String, i64)> = Vec::new();
    let mut examples: HashMap<String, String> = HashMap::new();
    for r in &recs {
        if status_of(r) == "failed" {
            let c = reason_class(&str_of(r, "reason"));
            match reasons.iter_mut().find(|(x, _)| *x == c) {
                Some(e) => e.1 += 1,
                None => reasons.push((c.clone(), 1)),
            }
            examples.entry(c).or_insert_with(|| rkey(r));
        }
    }
    let mut reasons_sorted = reasons.clone();
    reasons_sorted.sort_by(|x, y| y.1.cmp(&x.1)); // stable
    let mut cf: Vec<(String, i64)> = Vec::new();
    for r in &recs {
        if status_of(r) == "ok" {
            let c = match r.get("cf_mode") {
                Some(Value::Str(s)) => s.clone(),
                _ => "null".to_string(),
            };
            match cf.iter_mut().find(|(x, _)| *x == c) {
                Some(e) => e.1 += 1,
                None => cf.push((c, 1)),
            }
        }
    }
    let okset: HashSet<String> = recs.iter().filter(|r| status_of(r) == "ok").map(rkey).collect();
    let keyset: HashSet<&String> = keys.iter().collect();
    let (mut vtot, mut vok) = (0i64, 0i64);
    for v in &variants {
        let st: Vec<&str> = match v.get("stages").and_then(|s| s.as_object()) {
            Some(m) if !m.is_empty() => m.values().filter_map(jstr).collect(),
            _ => continue,
        };
        if !full && !st.iter().all(|k| stages.contains_key(*k) && keyset.contains(&k.to_string())) {
            continue;
        }
        vtot += 1;
        if st.iter().all(|k| okset.contains(*k)) {
            vok += 1;
        }
    }
    let n_ok = recs.iter().filter(|r| status_of(r) == "ok").count() as i64;
    let n_failed = recs.iter().filter(|r| status_of(r) == "failed").count() as i64;
    let validated = if a.no_val { 0 } else { recs.iter().filter(|r| r.get("spirv_val").is_some()).count() as i64 };
    let vpass = recs.iter().filter(|r| str_of(r, "spirv_val") == "ok").count() as i64;
    let vfail = recs.iter().filter(|r| str_of(r, "spirv_val") == "fail").count() as i64;
    let nd_total = recs.iter().filter(|r| src.contains_key(&rkey(r))).count() as i64;
    let nd_ok = recs.iter().filter(|r| src.contains_key(&rkey(r)) && status_of(r) == "ok").count() as i64;
    let seconds = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let report = jobj! {
        "translator" => Value::s(TRANSLATOR), "programs" => Value::Int(recs.len() as i64),
        "ok" => Value::Int(n_ok), "failed" => Value::Int(n_failed),
        "by_stage" => Value::Obj(by_stage.iter().map(|((s, st), n)| (format!("{}_{}", s, st), Value::Int(*n))).collect()),
        "cf_mode" => Value::Obj(cf.iter().map(|(k, n)| (k.clone(), Value::Int(*n))).collect()),
        "spirv_val" => jobj!{"validated" => Value::Int(validated), "pass" => Value::Int(vpass), "fail" => Value::Int(vfail),
                             "tool" => Value::Str(translate::spirv_val_path()), "target_env" => Value::s("vulkan1.3")},
        "variants" => jobj!{"total" => Value::Int(vtot), "all_stages_ok" => Value::Int(vok)},
        "nvn_dump_programs" => jobj!{"total" => Value::Int(nd_total), "ok" => Value::Int(nd_ok)},
        "failure_reasons" => Value::Arr(reasons_sorted.iter().map(|(k, n)| jobj!{"reason" => Value::Str(k.clone()), "count" => Value::Int(*n),
                                 "example_key" => Value::Str(examples[k].clone())}).collect()),
        "seconds" => Value::Float(seconds), "jobs" => Value::Int(a.jobs as i64), "full_run" => Value::Bool(full)};
    let rep_name = if full { "report.json" } else { "report.partial.json" };
    std::fs::write(out.join(rep_name), nl(&json::to_string_indent1(&report))).map_err(|e| e.to_string())?;
    let mut fails = String::new();
    for r in &recs {
        if status_of(r) == "failed" {
            fails.push_str(&json::to_string(r));
            fails.push('\n');
        }
    }
    std::fs::write(out.join(if full { "failures.jsonl" } else { "failures.partial.jsonl" }), nl(&fails)).map_err(|e| e.to_string())?;
    let summary = jobj! {
        "programs" => report.get("programs").cloned().unwrap(), "ok" => report.get("ok").cloned().unwrap(),
        "failed" => report.get("failed").cloned().unwrap(), "cf_mode" => report.get("cf_mode").cloned().unwrap(),
        "spirv_val" => report.get("spirv_val").cloned().unwrap(), "variants" => report.get("variants").cloned().unwrap(),
        "nvn_dump_programs" => report.get("nvn_dump_programs").cloned().unwrap(), "seconds" => report.get("seconds").cloned().unwrap()};
    println!("{}", json::to_string(&summary));
    for x in reasons_sorted.iter().take(25) {
        println!("{:6}  {}  {}", x.1, x.0, trunc_chars(&examples[&x.0], 16));
    }
    Ok(())
}
