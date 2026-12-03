//! game_check: project check runner (Rust port of tools/game_check.py, task-76).
//!
//! run: execute configured argv checks, collect fresh reports, fingerprint sources.
//! verify: check the receipt against current inputs, tools, logs and reports.
//! fingerprint: print the source fingerprint (extension used for the parity proof against the Python).
//! Exit 0 PASS, 1 FAIL, 3 NOT_RUN. Receipts are evidence, not a security boundary.
//!
//! Config placeholders: {python} {root} {run_dir} as before, plus {rs} (alias {bin}): the directory this binary lives in,
//! where the Rust test runners are built (A:\AI\Recomps\smrpg-work\build\rs-target\release).
use regex::Regex;
use rtprep::pyjson::dumps;
use rtprep::util::{resolve, sha256_file, sha256_hex, taskkill_tree, which, win_norm, NEW_PROCESS_GROUP};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Res<T> = Result<T, String>;

const EXCLUDED_ANYWHERE: [&str; 4] = [".git", "__pycache__", "node_modules", ".venv"];
const EXCLUDED_ROOT: [&str; 5] = [".godot", "Library", "Temp", "Logs", "evidence"];

fn excluded(parts: &[&str]) -> bool {
    !parts.is_empty() && (EXCLUDED_ROOT.contains(&parts[0]) || parts.iter().any(|p| EXCLUDED_ANYWHERE.contains(p)))
}

fn portable_component(part: &str) -> bool {
    let device = part.split('.').next().unwrap_or("").to_uppercase();
    if part.is_empty() || part == "." || part == ".." || part != part.trim_end_matches([' ', '.']) {
        return false;
    }
    if part.chars().any(|c| (c as u32) < 32 || ":<>\"|?*".contains(c)) {
        return false;
    }
    let re = Regex::new(r"^(CON|PRN|AUX|NUL|COM[1-9\x{b9}\x{b2}\x{b3}]|LPT[1-9\x{b9}\x{b2}\x{b3}]|CONIN\$|CONOUT\$)$").unwrap();
    !re.is_match(&device)
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

fn digest(p: &Path) -> Res<String> {
    sha256_file(p).map_err(io)
}

fn join(root: &Path, rel: &str) -> PathBuf {
    if Path::new(rel).is_absolute() {
        PathBuf::from(win_norm(rel))
    } else {
        PathBuf::from(win_norm(&format!("{}\\{}", root.display(), rel)))
    }
}

fn lc_components(p: &Path) -> Vec<String> {
    p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

fn is_relative_to(p: &Path, base: &Path) -> bool {
    let (a, b) = (lc_components(p), lc_components(base));
    a.len() >= b.len() && a[..b.len()] == b[..]
}

fn inside(root: &Path, value: &str) -> Res<PathBuf> {
    let p = join(root, value);
    if !is_relative_to(&resolve(&p), &resolve(root)) {
        return Err(format!("Path escapes project: {}", value));
    }
    Ok(p)
}

fn rel_str(root: &Path, p: &Path) -> String {
    let s = p.to_string_lossy();
    let prefix = format!("{}\\", root.display());
    s.strip_prefix(&prefix).map(|x| x.to_string()).unwrap_or_else(|| s.into_owned())
}

fn walk_names(dir: &Path, parent: &mut Vec<String>, names: &mut BTreeSet<String>) {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ft = match e.file_type() {
            Ok(f) => f,
            Err(_) => continue,
        };
        if ft.is_dir() {
            let mut parts: Vec<&str> = parent.iter().map(|s| s.as_str()).collect();
            parts.push(&name);
            if excluded(&parts) {
                continue;
            }
            parent.push(name.clone());
            walk_names(&e.path(), parent, names);
            parent.pop();
        } else {
            let mut rel = parent.join("/");
            if !rel.is_empty() {
                rel.push('/');
            }
            rel.push_str(&name);
            names.insert(rel);
        }
    }
}

fn str_list(config: &Value, field: &str, default: &[&str]) -> Vec<String> {
    match config.get(field) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
        _ => default.iter().map(|s| s.to_string()).collect(),
    }
}

fn fingerprint(root: &Path, config: &Value) -> Res<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let g = Command::new("git")
        .args(["-C", &root.to_string_lossy(), "ls-files", "-z", "--cached", "--others", "--exclude-standard"])
        .creation_flags(0x0800_0000)
        .output();
    let mut walked = true;
    match g {
        Ok(o) if o.status.success() => {
            for x in o.stdout.split(|b| *b == 0) {
                if !x.is_empty() {
                    names.insert(String::from_utf8_lossy(x).into_owned());
                }
            }
            walked = false;
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            if !err.to_lowercase().contains("not a git repository") {
                let last = err.lines().last().map(|s| s.to_string()).unwrap_or_else(|| format!("exit {}", o.status.code().unwrap_or(-1)));
                eprintln!("WARNING: git ls-files failed, walking the whole tree including ignored files: {}", last);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    if walked {
        walk_names(root, &mut Vec::new(), &mut names);
    }
    let extras: BTreeSet<String> = str_list(config, "extra_inputs", &[]).into_iter().collect();
    names.extend(extras.iter().cloned());
    let excludes = str_list(config, "exclude_inputs", &["docs", "backlog", "STATE.md"]);
    let mut todo: Vec<String> = Vec::new();
    for name in &names {
        let parts: Vec<&str> = name.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
        if excluded(&parts) {
            if extras.contains(name) {
                return Err(format!("Explicit input uses a reserved cache/evidence path; use a project adapter: {}", name));
            }
            continue;
        }
        if !extras.contains(name) && excludes.iter().any(|e| name == e || name.starts_with(&format!("{}/", e))) {
            continue;
        }
        todo.push(name.clone());
    }
    // Hash in parallel; results keep the sorted name order.
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Res<String>>>> = todo.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= todo.len() {
                    break;
                }
                let name = &todo[i];
                let r = (|| -> Res<String> {
                    let p = inside(root, name)?;
                    if std::fs::symlink_metadata(&p).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
                        return Err(format!("Symlink input requires a project adapter: {}", name));
                    }
                    if p.is_dir() {
                        return Err(format!("Directory/submodule input requires a project adapter: {}", name));
                    }
                    if p.exists() {
                        digest(&p)
                    } else {
                        Ok("DELETED".into())
                    }
                })();
                *results[i].lock().unwrap() = Some(r);
            });
        }
    });
    let mut hashes = Map::new();
    for (name, r) in todo.iter().zip(results) {
        hashes.insert(name.clone(), Value::String(r.into_inner().unwrap().unwrap()?));
    }
    if hashes.is_empty() {
        return Err("No source inputs fingerprinted".into());
    }
    Ok(sha256_hex(dumps(&Value::Object(hashes), None, true).as_bytes()))
}

fn python_exe() -> String {
    if let Ok(p) = std::env::var("SMRPG_PYTHON") {
        if !p.is_empty() {
            return p;
        }
    }
    which("python").map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "python".into())
}

fn rs_dir() -> String {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned())).unwrap_or_default()
}

fn render(value: &str, root: &Path, run_dir: &Path) -> String {
    let rs = rs_dir();
    value
        .replace("{python}", &python_exe())
        .replace("{rs}", &rs)
        .replace("{bin}", &rs)
        .replace("{root}", &root.to_string_lossy())
        .replace("{run_dir}", &run_dir.to_string_lossy())
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn nonempty_strings(a: &[Value]) -> bool {
    a.iter().all(|x| x.as_str().map(|s| !s.is_empty()).unwrap_or(false))
}

fn validate_config(config: &mut Value) -> Res<()> {
    if !config.is_object() {
        return Err("Configuration must be an object".into());
    }
    for (field, default) in [("extra_inputs", vec![]), ("exclude_inputs", vec!["docs", "backlog", "STATE.md"])] {
        let values = match config.get(field) {
            None => default.iter().map(|s| Value::String(s.to_string())).collect::<Vec<_>>(),
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return Err(format!("{} must be an array of project-relative paths", field)),
        };
        let mut normalized = Vec::new();
        for value in values {
            let s = match value.as_str() {
                Some(s) if !s.trim().is_empty() => s.to_string(),
                _ => return Err(format!("{} entries must be nonempty strings", field)),
            };
            let name = s.replace('\\', "/").trim_end_matches('/').to_string();
            let b = name.as_bytes();
            let drive = b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic();
            if name.is_empty() || name.starts_with('/') || drive || name.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
                return Err(format!("{} requires project-relative paths without traversal: {}", field, s));
            }
            if field == "extra_inputs" && excluded(&name.split('/').collect::<Vec<_>>()) {
                return Err(format!("Explicit input uses a reserved cache/evidence path; use a project adapter: {}", name));
            }
            normalized.push(Value::String(name));
        }
        config[field] = Value::Array(normalized);
    }
    let commands = match config.get("commands") {
        Some(Value::Array(c)) if !c.is_empty() => c.clone(),
        _ => return Err("No checks configured".into()),
    };
    let id_re = Regex::new(r"^[a-zA-Z0-9_-]+$").unwrap();
    let mut seen = BTreeSet::new();
    let mut reports = 0;
    for step in &commands {
        let step = step.as_object().ok_or("Each command must be an object")?;
        let name = step.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if !id_re.is_match(name) || seen.contains(name) {
            return Err("Command IDs must be unique safe names".into());
        }
        if !portable_component(name) {
            return Err("Command ID is a reserved Windows filename".into());
        }
        seen.insert(name.to_string());
        match step.get("argv") {
            Some(Value::Array(a)) if !a.is_empty() && nonempty_strings(a) => {}
            _ => return Err("Commands require nonempty argv arrays".into()),
        }
        if let Some(t) = step.get("timeout_seconds") {
            match number(t) {
                Some(t) if t > 0.0 && t <= 3600.0 => {}
                _ => return Err("Timeout must be between 0 and 3600 seconds".into()),
            }
        }
        if let Some(p) = step.get("fail_patterns") {
            let arr = p.as_array().filter(|a| nonempty_strings(a));
            let arr = arr.ok_or_else(|| format!("{}: fail_patterns must be an array of nonempty regex strings", name))?;
            for pat in arr {
                Regex::new(pat.as_str().unwrap()).map_err(|e| format!("{}: invalid fail pattern: {}", name, e))?;
            }
        }
        if let Some(r) = step.get("report") {
            let r = r.as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("{}: report must be a nonempty string", name))?;
            reports += 1;
            if !matches!(step.get("format").and_then(|v| v.as_str()), Some("json") | Some("junit") | Some("nunit")) {
                return Err("Unknown test report format".into());
            }
            if !r.starts_with("{run_dir}/") {
                return Err("Reports must be fresh outputs under {run_dir}/".into());
            }
            if !r["{run_dir}/".len()..].replace('\\', "/").split('/').all(portable_component) {
                return Err("Reports require portable path components without Windows aliases or streams".into());
            }
        }
    }
    if reports == 0 {
        return Err("At least one structured test report is required".into());
    }
    Ok(())
}

fn steps(config: &Value) -> Vec<&Map<String, Value>> {
    config["commands"].as_array().unwrap().iter().map(|s| s.as_object().unwrap()).collect()
}

fn sid(step: &Map<String, Value>) -> &str {
    step["id"].as_str().unwrap()
}

fn tools_identity(config: &Value, root: &Path, run_dir: &Path) -> Res<Map<String, Value>> {
    let mut ids = Map::new();
    for step in steps(config) {
        let argv0 = render(step["argv"][0].as_str().unwrap(), root, run_dir);
        let mut p = PathBuf::from(&argv0);
        if !p.is_absolute() && (argv0.contains('/') || argv0.contains('\\')) {
            p = root.join(&p);
        } else if !p.is_absolute() {
            p = which(&argv0).ok_or_else(|| format!("Executable unavailable: {}", argv0))?;
        }
        if !p.is_file() {
            return Err(format!("Executable unavailable: {}", argv0));
        }
        let rp = resolve(&p);
        ids.insert(sid(step).to_string(), json!({"path": rp.to_string_lossy(), "sha256": digest(&p)?}));
    }
    Ok(ids)
}

fn normcase(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().replace('/', "\\")
}

fn report_paths(config: &Value, root: &Path, run_dir: &Path) -> Res<Map<String, Value>> {
    let mut paths = Map::new();
    let mut seen: BTreeSet<String> = steps(config).iter().map(|s| normcase(&resolve(&join(run_dir, &format!("{}.log", sid(s)))))).collect();
    let rd = resolve(run_dir);
    for step in steps(config) {
        let Some(r) = step.get("report") else { continue };
        let report = PathBuf::from(win_norm(&render(r.as_str().unwrap(), root, run_dir)));
        let resolved = resolve(&report);
        if resolved == rd || !is_relative_to(&resolved, &rd) {
            return Err(format!("{}: report path escapes its fresh run directory", sid(step)));
        }
        if !seen.insert(normcase(&resolved)) {
            return Err(format!("{}: report path is shared or conflicts with a command log", sid(step)));
        }
        paths.insert(sid(step).to_string(), Value::String(report.to_string_lossy().into_owned()));
    }
    Ok(paths)
}

fn parse_report(path: &Path, kind: &str) -> Res<Value> {
    let raw = std::fs::read(path).map_err(io)?;
    if raw.len() > 16 * 1024 * 1024 {
        return Err("Report exceeds 16 MiB".into());
    }
    let mut results: Vec<&'static str> = Vec::new();
    if kind == "json" {
        let data: Value = serde_json::from_slice(raw.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&raw)).map_err(|e| e.to_string())?;
        let tests = data.get("tests").and_then(|t| t.as_array()).ok_or("JSON report needs a tests array")?;
        let mut names = BTreeSet::new();
        for test in tests {
            let name = test.as_object().and_then(|t| t.get("name")).and_then(|n| n.as_str()).filter(|n| !n.is_empty());
            let name = name.ok_or("Test names must be nonempty and unique")?;
            if !names.insert(name.to_string()) {
                return Err("Test names must be nonempty and unique".into());
            }
            results.push(match test.get("status").and_then(|s| s.as_str()) {
                Some("passed") => "passed",
                Some("failed") => "failed",
                Some("skipped") => "skipped",
                _ => return Err("Unknown test status".into()),
            });
        }
    } else {
        let upper = raw.to_ascii_uppercase();
        if upper.windows(9).any(|w| w == b"<!DOCTYPE") || upper.windows(8).any(|w| w == b"<!ENTITY") {
            return Err("DTD/entity reports are unsupported".into());
        }
        let text = String::from_utf8_lossy(&raw).into_owned();
        let doc = roxmltree::Document::parse(&text).map_err(|e| e.to_string())?;
        for node in doc.descendants().filter(|n| n.is_element()) {
            let tag = node.tag_name().name();
            if ["testsuites", "testsuite", "test-run", "test-suite"].contains(&tag) {
                let res = node.attribute("result").unwrap_or("").to_lowercase();
                if ["failed", "error", "cancelled"].contains(&res.as_str()) {
                    return Err("Test suite reports failure".into());
                }
                for k in ["failures", "errors", "failed"] {
                    let v = node.attribute(k).unwrap_or("0");
                    let n: i64 = v.trim().parse().map_err(|_| format!("invalid literal for int() with base 10: '{}'", v))?;
                    if n > 0 {
                        return Err("Test suite reports failures/errors".into());
                    }
                }
            }
            if kind == "nunit" && tag == "test-case" {
                results.push(match node.attribute("result").unwrap_or("").to_lowercase().as_str() {
                    "passed" => "passed",
                    "failed" | "inconclusive" => "failed",
                    "skipped" => "skipped",
                    _ => return Err("Unknown NUnit result".into()),
                });
            } else if kind == "junit" && tag == "testcase" {
                let tags: Vec<&str> = node.children().filter(|c| c.is_element()).map(|c| c.tag_name().name()).collect();
                results.push(if tags.iter().any(|t| *t == "failure" || *t == "error") {
                    "failed"
                } else if tags.contains(&"skipped") {
                    "skipped"
                } else {
                    "passed"
                });
            }
        }
    }
    if results.is_empty() || results.iter().all(|x| *x == "skipped") {
        return Err("Zero executed tests".into());
    }
    let count = |s: &str| results.iter().filter(|x| **x == s).count();
    if count("failed") > 0 {
        return Err(format!("{} tests failed", count("failed")));
    }
    Ok(json!({"passed": count("passed"), "failed": count("failed"), "skipped": count("skipped")}))
}

fn write_receipt(root: &Path, data: &Value) -> Res<()> {
    let evidence = inside(root, "evidence")?;
    std::fs::create_dir_all(&evidence).map_err(io)?;
    let tmp = evidence.join(format!("receipt-{}.tmp", rand_hex(32)));
    rtprep::util::write_text_crlf(&tmp, &dumps(data, Some(2), false)).map_err(io)?;
    std::fs::rename(&tmp, evidence.join("last-check.json")).map_err(io)?;
    let reason = data.get("reason").or_else(|| data.get("run_id")).and_then(|v| v.as_str()).unwrap_or("");
    let line = format!("{}: {}\n", data["status"].as_str().unwrap_or(""), reason);
    rtprep::util::write_text_crlf(&evidence.join("last-check.txt"), &line).map_err(io)
}

fn rand_hex(n: usize) -> String {
    static CTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let c = CTR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    sha256_hex(format!("{}-{}-{}-{:p}", nanos, std::process::id(), c, &c).as_bytes())[..n].to_string()
}

fn read_config(path: &Path) -> Res<Value> {
    let b = std::fs::read(path).map_err(io)?;
    serde_json::from_slice(b.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&b)).map_err(|e| e.to_string())
}

fn execute(root: &Path, config_path: &Path, run_id: &str, receipt: &mut Value, executing: &mut bool) -> Res<()> {
    let mut config = read_config(config_path)?;
    validate_config(&mut config)?;
    let run_dir = inside(root, &format!("evidence/runs/{}", run_id))?;
    std::fs::create_dir_all(&run_dir).map_err(io)?;
    let reports = report_paths(&config, root, &run_dir)?;
    let before = fingerprint(root, &config)?;
    let config_hash = digest(config_path)?;
    let tool_ids = tools_identity(&config, root, &run_dir)?;
    *executing = true;
    for step in steps(&config) {
        let id = sid(step);
        if let Some(r) = reports.get(id) {
            if Path::new(r.as_str().unwrap()).exists() {
                return Err(format!("{}: report already exists before this command", id));
            }
        }
        let mut argv: Vec<String> = step["argv"].as_array().unwrap().iter().map(|x| render(x.as_str().unwrap(), root, &run_dir)).collect();
        argv[0] = tool_ids[id]["path"].as_str().unwrap().to_string();
        let log = run_dir.join(format!("{}.log", id));
        let out = std::fs::File::create(&log).map_err(io)?;
        let err = out.try_clone().map_err(io)?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(root)
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .creation_flags(NEW_PROCESS_GROUP)
            .spawn()
            .map_err(io)?;
        let limit = step.get("timeout_seconds").and_then(number).unwrap_or(120.0);
        let start = Instant::now();
        let code = loop {
            if let Some(st) = child.try_wait().map_err(io)? {
                break st.code().unwrap_or(-1);
            }
            if start.elapsed() > Duration::from_secs_f64(limit) {
                taskkill_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{}: timeout", id));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let entry = json!({"id": id, "argv": argv, "exit_code": code, "log": rel_str(root, &log), "log_sha256": digest(&log)?});
        let checks = receipt["checks"].as_array_mut().unwrap();
        checks.push(entry);
        let entry = checks.last_mut().unwrap().as_object_mut().unwrap();
        if code != 0 {
            return Err(format!("{}: process exit {}", id, code));
        }
        if let Some(pats) = step.get("fail_patterns").and_then(|p| p.as_array()) {
            for pat in pats {
                let text = String::from_utf8_lossy(&std::fs::read(&log).map_err(io)?).into_owned();
                if Regex::new(pat.as_str().unwrap()).unwrap().is_match(&text) {
                    return Err(format!("{}: error pattern in log", id));
                }
            }
        }
        if step.get("report").is_some() {
            let report = PathBuf::from(reports[id].as_str().unwrap());
            if !is_relative_to(&resolve(&report), &resolve(&run_dir)) || !report.is_file() {
                return Err(format!("{}: missing or invalid fresh report", id));
            }
            // Python builds all three values before entry.update(): a failing report leaves the entry without them.
            let (rep, sha, counts) = (rel_str(root, &report), digest(&report)?, parse_report(&report, step["format"].as_str().unwrap())?);
            entry.insert("report".into(), Value::String(rep));
            entry.insert("report_sha256".into(), Value::String(sha));
            entry.insert("counts".into(), counts);
        }
    }
    if fingerprint(root, &config)? != before || digest(config_path)? != config_hash || tools_identity(&config, root, &run_dir)? != tool_ids {
        return Err("Inputs or runtime tools changed while checking".into());
    }
    let o = receipt.as_object_mut().unwrap();
    o.insert("status".into(), "PASS".into());
    o.insert("reason".into(), "Configured checks passed; acceptance scope remains per task".into());
    o.insert("source_sha256".into(), before.into());
    o.insert("config".into(), rel_str(root, config_path).into());
    o.insert("config_sha256".into(), config_hash.into());
    o.insert("tools".into(), Value::Object(tool_ids));
    Ok(())
}

fn run(root: &Path, config_path: Res<PathBuf>) -> i32 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let run_id = format!("{}-{}", nanos, rand_hex(8));
    let mut receipt = json!({"schema": 1, "status": "NOT_RUN", "run_id": run_id, "reason": "Check started", "project": root.to_string_lossy(), "checks": []});
    if let Err(e) = write_receipt(root, &receipt) {
        println!("NOT_RUN: {}", e);
        return 3;
    }
    let mut executing = false;
    let r = config_path.and_then(|cp| execute(root, &cp, &run_id, &mut receipt, &mut executing));
    match r {
        Ok(()) => {
            if let Err(e) = write_receipt(root, &receipt) {
                println!("FAIL: {}", e);
                return 1;
            }
            println!("PASS: {}", run_id);
            0
        }
        Err(e) => {
            let status = if executing { "FAIL" } else { "NOT_RUN" };
            receipt["status"] = status.into();
            receipt["reason"] = e.clone().into();
            let _ = write_receipt(root, &receipt);
            println!("{}: {}", status, e);
            if executing {
                1
            } else {
                3
            }
        }
    }
}

fn verify_inner(root: &Path) -> Res<()> {
    let b = std::fs::read(inside(root, "evidence/last-check.json")?).map_err(io)?;
    let receipt: Value = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
    let proj = root.to_string_lossy();
    if receipt.get("schema") != Some(&json!(1)) || receipt.get("status").and_then(|v| v.as_str()) != Some("PASS") || receipt.get("project").and_then(|v| v.as_str()) != Some(&proj) {
        return Err("No passing receipt for this project".into());
    }
    let key = |k: &str| receipt.get(k).and_then(|v| v.as_str()).ok_or_else(|| format!("'{}'", k));
    let config_path = inside(root, key("config")?)?;
    let mut config = read_config(&config_path)?;
    validate_config(&mut config)?;
    if digest(&config_path)? != key("config_sha256")? || fingerprint(root, &config)? != key("source_sha256")? {
        return Err("Source/configuration changed after check".into());
    }
    let run_dir = inside(root, &format!("evidence/runs/{}", key("run_id")?))?;
    if Value::Object(tools_identity(&config, root, &run_dir)?) != receipt["tools"] {
        return Err("Runtime tools changed after check".into());
    }
    let checks = receipt["checks"].as_array().ok_or("'checks'")?;
    let ids: Vec<&str> = checks.iter().map(|c| c["id"].as_str().unwrap_or("")).collect();
    let want: Vec<&str> = steps(&config).iter().map(|s| sid(s)).collect();
    if ids != want {
        return Err("Receipt does not cover configured checks".into());
    }
    for (check, step) in checks.iter().zip(steps(&config)) {
        let log = inside(root, check["log"].as_str().unwrap_or(""))?;
        if check["exit_code"] != json!(0) || digest(&log).ok().as_deref() != check["log_sha256"].as_str() {
            return Err("Check log missing or changed".into());
        }
        if step.get("report").is_some() {
            let report = inside(root, check["report"].as_str().unwrap_or(""))?;
            let ok = digest(&report)? == check["report_sha256"].as_str().unwrap_or("") && parse_report(&report, step["format"].as_str().unwrap())? == check["counts"];
            if !ok {
                return Err("Test report missing or changed".into());
            }
        }
    }
    Ok(())
}

fn verify(root: &Path) -> i32 {
    match verify_inner(root) {
        Ok(()) => {
            println!("PASS: receipt matches current inputs and recorded artifacts");
            0
        }
        Err(e) => {
            println!("NOT_RUN: {}", e);
            3
        }
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut action = None;
    let mut root: Option<String> = None;
    let mut config = "tools/check-config.json".to_string();
    let die = |m: &str| -> ! {
        eprintln!("usage: game_check {{run,verify,fingerprint}} [--root ROOT] [--config CONFIG]\ngame_check: error: {}", m);
        std::process::exit(2)
    };
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        let (k, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        match k {
            "--root" | "--config" => {
                let v = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        argv.get(i).cloned().unwrap_or_else(|| die(&format!("argument {}: expected one argument", k)))
                    }
                };
                if k == "--root" {
                    root = Some(v)
                } else {
                    config = v
                }
            }
            "run" | "verify" | "fingerprint" if action.is_none() => action = Some(a.clone()),
            _ => die(&format!("unrecognized arguments: {}", a)),
        }
        i += 1;
    }
    let action = action.unwrap_or_else(|| die("the following arguments are required: action"));
    let root = resolve(&PathBuf::from(root.unwrap_or_else(|| std::env::current_dir().unwrap().to_string_lossy().into_owned())));
    if !root.is_dir() {
        die("Root must be an existing project directory");
    }
    let code = match action.as_str() {
        "verify" => verify(&root),
        "fingerprint" => {
            let r = read_config(&join(&root, &config)).and_then(|mut c| {
                validate_config(&mut c)?;
                fingerprint(&root, &c)
            });
            match r {
                Ok(f) => {
                    println!("{}", f);
                    0
                }
                Err(e) => {
                    println!("NOT_RUN: {}", e);
                    3
                }
            }
        }
        _ => run(&root, inside(&root, &config)),
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, body: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("gc_test_{}_{}", std::process::id(), name));
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn exclusion_rules() {
        assert!(excluded(&["evidence", "x"]));
        assert!(excluded(&["src", ".git", "x"]));
        assert!(!excluded(&["src", "evidence", "x"]));
        assert!(!excluded(&["src", "Temp"]));
    }

    #[test]
    fn windows_aliases_are_rejected() {
        for bad in ["CON", "nul.txt", "COM1", "a.", "a ", "a:b", ""] {
            assert!(!portable_component(bad), "{}", bad);
        }
        assert!(portable_component("inputs.json"));
    }

    #[test]
    fn json_report_counts() {
        let p = tmp("ok.json", r#"{"tests":[{"name":"a","status":"passed"},{"name":"b","status":"skipped"}]}"#);
        assert_eq!(parse_report(&p, "json").unwrap(), json!({"passed": 1, "failed": 0, "skipped": 1}));
        let p = tmp("dup.json", r#"{"tests":[{"name":"a","status":"passed"},{"name":"a","status":"passed"}]}"#);
        assert!(parse_report(&p, "json").is_err());
        let p = tmp("zero.json", r#"{"tests":[{"name":"a","status":"skipped"}]}"#);
        assert_eq!(parse_report(&p, "json").unwrap_err(), "Zero executed tests");
        let p = tmp("fail.json", r#"{"tests":[{"name":"a","status":"failed"},{"name":"b","status":"passed"}]}"#);
        assert_eq!(parse_report(&p, "json").unwrap_err(), "1 tests failed");
    }

    #[test]
    fn junit_and_nunit() {
        let p = tmp("j.xml", r#"<testsuite tests="2" failures="0"><testcase name="x"/><testcase name="y"><skipped/></testcase></testsuite>"#);
        assert_eq!(parse_report(&p, "junit").unwrap(), json!({"passed": 1, "failed": 0, "skipped": 1}));
        let p = tmp("jf.xml", r#"<testsuite failures="1"><testcase name="x"><failure/></testcase></testsuite>"#);
        assert_eq!(parse_report(&p, "junit").unwrap_err(), "Test suite reports failures/errors");
        let p = tmp("dtd.xml", "<!DOCTYPE a><a/>");
        assert_eq!(parse_report(&p, "junit").unwrap_err(), "DTD/entity reports are unsupported");
        let p = tmp("n.xml", r#"<test-run result="Passed"><test-case result="Passed"/><test-case result="Inconclusive"/></test-run>"#);
        assert_eq!(parse_report(&p, "nunit").unwrap_err(), "1 tests failed");
    }

    #[test]
    fn config_validation() {
        let mut c = json!({"commands": [{"id": "a", "argv": ["x"], "report": "{run_dir}/a.json", "format": "json"}], "exclude_inputs": ["docs/"]});
        validate_config(&mut c).unwrap();
        assert_eq!(c["exclude_inputs"], json!(["docs"]));
        assert_eq!(c["extra_inputs"], json!([]));
        let mut c = json!({"commands": [{"id": "a", "argv": ["x"]}]});
        assert_eq!(validate_config(&mut c).unwrap_err(), "At least one structured test report is required");
        let mut c = json!({"commands": [{"id": "a b", "argv": ["x"]}]});
        assert_eq!(validate_config(&mut c).unwrap_err(), "Command IDs must be unique safe names");
        let mut c = json!({"commands": [{"id": "a", "argv": ["x"], "timeout_seconds": 5000, "report": "{run_dir}/a.json", "format": "json"}]});
        assert!(validate_config(&mut c).unwrap_err().starts_with("Timeout"));
        let mut c = json!({"commands": [{"id": "a", "argv": ["x"], "report": "{run_dir}/a.json", "format": "json"}], "extra_inputs": ["../x"]});
        assert!(validate_config(&mut c).unwrap_err().contains("without traversal"));
    }

    #[test]
    fn placeholders() {
        let s = render("{rs}/t.exe {bin} {root} {run_dir}", Path::new(r"F:\r"), Path::new(r"F:\r\evidence\runs\1"));
        assert!(s.contains(r"F:\r\evidence\runs\1"));
        assert!(!s.contains("{rs}") && !s.contains("{bin}"));
    }
}
