//! Chunked lift, compile and link driver (port of tools/lifter/build.py).
use crate::eh::{EhInfo, REDIRECT_NAMES};
use crate::gen;
use crate::inventory::{self, Row};
use crate::json::{self, Value};
use crate::lift::{Img, LiftErr, Lifter, Mod};
use crate::lower;
use crate::ops;
use crate::sha256::Sha256;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BASES: [(&str, u64); 3] = [("main", 0x7100000000), ("sdk", 0x7110000000), ("subsdk0", 0x7120000000)];
pub const CHUNK: usize = 400;
pub const IRSEG: usize = 65536;
const BELOW_NORMAL: u32 = 0x4000;
const NO_WINDOW: u32 = 0x08000000;
const MAX_PASSES: usize = 8;
const RT_SRC: [&str; 9] = ["rt_core.c", "loader.c", "svc.c", "hle_nn.c", "main.c", "rt_weak.c", "interp.c", "eh/eh.c", "gc/gc.c"];
const BASE_CFLAGS: [&str; 9] = [
    "-std=gnu11", "-O2", "-march=x86-64-v3", "-ffp-contract=off", "-fno-strict-aliasing", "-fno-exceptions",
    "-fno-asynchronous-unwind-tables", "-fno-stack-protector", "-w",
];

pub fn base_of(name: &str) -> Option<u64> {
    BASES.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

/// Directories and options shared by every step.
#[derive(Clone)]
pub struct Cfg {
    pub build: PathBuf,
    pub img: PathBuf,
    pub inv: PathBuf,
    pub gen: PathBuf,
    pub cdir: PathBuf,
    pub obj: PathBuf,
    pub logs: PathBuf,
    pub bin: PathBuf,
    pub ir_out: PathBuf,
    pub task2: PathBuf,
    pub root: PathBuf,
    pub jobs: usize,
    pub budget: u64,
    pub limit: usize,
    pub only: String,
    pub no_synth: bool,
    pub exe: bool,
}

impl Cfg {
    pub fn new(build: &Path) -> Cfg {
        Cfg {
            build: build.to_path_buf(),
            img: build.join("img"),
            inv: build.join("inv"),
            gen: build.join("gen_game"),
            cdir: build.join("c"),
            obj: build.join("obj"),
            logs: build.join("logs"),
            bin: build.join("bin"),
            ir_out: build.join("img"),
            task2: PathBuf::from(r"A:\AI\Recomps\smrpg-work\analysis\il2cpp\functions.tsv"),
            root: gen::repo_root(),
            jobs: 16,
            budget: 540,
            limit: 0,
            only: String::new(),
            no_synth: false,
            exe: false,
        }
    }
}

pub fn default_build() -> PathBuf {
    PathBuf::from(r"A:\AI\Recomps\smrpg-work\build")
}

#[cfg(windows)]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn SetPriorityClass(h: isize, c: u32) -> i32;
}

pub fn lower_priority() {
    #[cfg(windows)]
    unsafe {
        SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL);
    }
}

fn cflags() -> Vec<String> {
    let mut v: Vec<String> = BASE_CFLAGS.iter().map(|s| s.to_string()).collect();
    let ext = ops::ext_names();
    for x in ["simd_a", "simd_b"] {
        if !ext.iter().any(|e| e == x) {
            v.push(format!("-DNO_{}", x.to_uppercase()));
        }
    }
    v
}

/// Python text mode on Windows: "\n" becomes "\r\n".
fn write_text(path: &Path, s: &str) -> std::io::Result<()> {
    inventory::write_text(path, s)
}

// ------------------------------------------------------------------------------------------ ordered counter
/// A Python Counter that keeps first-insertion order.
#[derive(Default, Clone)]
pub struct Oc(Vec<(String, i64)>);

impl Oc {
    pub fn add(&mut self, k: &str, v: i64) {
        if let Some(e) = self.0.iter_mut().find(|e| e.0 == k) {
            e.1 += v;
        } else {
            self.0.push((k.to_string(), v));
        }
    }
    pub fn update(&mut self, o: &Oc) {
        for (k, v) in &o.0 {
            self.add(k, *v);
        }
    }
    pub fn to_value(&self) -> Value {
        Value::Obj(self.0.iter().map(|(k, v)| (k.clone(), Value::Int(*v as i128))).collect())
    }
    pub fn repr(&self) -> String {
        format!("{{{}}}", self.0.iter().map(|(k, v)| format!("'{}': {}", k, v)).collect::<Vec<_>>().join(", "))
    }
}

// ------------------------------------------------------------------------------------------ module loading
pub fn eh_redirects(cfg: &Cfg, name: &str) -> HashMap<u64, String> {
    let p = cfg.img.join(format!("{}.sym", name));
    let mut out = HashMap::new();
    if !p.exists() {
        return out;
    }
    let base = base_of(name).unwrap();
    if let Ok(syms) = inventory::load_sym(&p) {
        for e in syms {
            if e.defined && e.typ == 2 && e.value != 0 && REDIRECT_NAMES.contains(&e.name.as_str()) {
                out.insert(base + e.value, e.name);
            }
        }
    }
    out
}

pub fn load_img(cfg: &Cfg, name: &str) -> Result<Arc<Img>, String> {
    let base = base_of(name).ok_or_else(|| format!("unknown module {}", name))?;
    let j = inventory::load_mod_json(&cfg.img.join(format!("{}.json", name)))?;
    let img = std::fs::read(cfg.img.join(format!("{}.img", name))).map_err(|e| format!("{}.img: {}", name, e))?;
    let tsz = j.text_size as usize;
    if tsz > img.len() {
        return Err("text_size past image".into());
    }
    let words: Vec<u32> = img[..tsz].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let eh = match j.eh_frame_hdr {
        Some((h0, h1)) if h1 > h0 => Some(EhInfo::new(&img, base, h0 as usize, h1 as usize)?),
        _ => None,
    };
    Ok(Arc::new(Img { name: name.to_string(), base, words, img, eh, redirect: eh_redirects(cfg, name) }))
}

pub fn synth_path(cfg: &Cfg, name: &str) -> PathBuf {
    cfg.inv.join(format!("synth_{}.tsv", name))
}

/// (entry, lo, end), module relative, sorted
pub fn read_synth(cfg: &Cfg, name: &str) -> Vec<(u64, u64, u64)> {
    let mut out = Vec::new();
    if let Ok(s) = std::fs::read_to_string(synth_path(cfg, name)) {
        for ln in s.lines() {
            let p: Vec<&str> = ln.split_whitespace().collect();
            if p.len() == 3 {
                let v: Vec<Option<u64>> = p.iter().map(|x| u64::from_str_radix(x, 16).ok()).collect();
                if let (Some(a), Some(b), Some(c)) = (v[0], v[1], v[2]) {
                    out.push((a, b, c));
                }
            }
        }
    }
    out.sort();
    out
}

fn make_mod(img: &Arc<Img>, rows: &[Row], synth: &[(u64, u64, u64)]) -> Mod {
    let base = img.base;
    let mut starts: HashSet<u64> = rows.iter().map(|r| base + r.0).collect();
    let mut ends: HashMap<u64, u64> = rows.iter().map(|r| (base + r.0, base + r.1)).collect();
    for &(en, _lo, e2) in synth {
        starts.insert(base + en);
        ends.insert(base + en, base + e2);
    }
    Mod { img: img.clone(), starts, ends, polls: true }
}

// ------------------------------------------------------------------------------------------ chunk lifting
pub struct ChunkRes {
    pub mi: usize,
    pub k: usize,
    pub nfuncs: usize,
    pub lifted: usize,
    pub failed: Vec<(u64, u64, String, String)>,
    pub tot: Oc,
    pub flags: Oc,
    pub synth: bool,
    pub mid_t: BTreeSet<u64>,
}

/// Addresses N of every `f_N(c)` in the text (regex `\bf_([0-9a-f]+)\(c\)`).
pub fn call_targets(body: &str) -> HashSet<u128> {
    let b = body.as_bytes();
    let mut out = HashSet::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'f' && b[i + 1] == b'_' && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_digit() || (b'a'..=b'f').contains(&b[j])) {
                j += 1;
            }
            if j > i + 2 && b[j..].starts_with(b"(c)") {
                if let Ok(v) = u128::from_str_radix(&body[i + 2..j], 16) {
                    out.insert(v);
                }
                i = j + 3;
                continue;
            }
        }
        i += 1;
    }
    out
}

const INFO_KEYS: [&str; 13] = [
    "insns", "calls", "tail", "mid", "jt", "jt_unresolved", "br_tail_ptr", "eh_sites", "eh_pads", "eh_pads_out", "eh_nosite", "polls",
    "redirects",
];

fn info_vals(i: &crate::lift::Info) -> [i64; 13] {
    [i.insns, i.calls, i.tail, i.mid, i.jt, i.jt_unresolved, i.br_tail_ptr, i.eh_sites, i.eh_pads, i.eh_pads_out, i.eh_nosite, i.polls, i.redirects]
}

pub fn lift_chunk(cfg: &Cfg, name: &str, mi: usize, k: usize, lifter: &mut Lifter, rows: &[Row], synth: &[(u64, u64, u64)]) -> Result<ChunkRes, String> {
    let base = base_of(name).unwrap();
    let ninv = (rows.len() + CHUNK - 1) / CHUNK;
    let is_synth = k >= ninv;
    // (start, end, lo)
    let part: Vec<(u64, u64, u64)> = if is_synth {
        let lo = (k - ninv) * CHUNK;
        let hi = ((k - ninv + 1) * CHUNK).min(synth.len());
        synth[lo.min(synth.len())..hi].iter().map(|&(en, lo, e2)| (en, e2, lo)).collect()
    } else {
        let hi = ((k + 1) * CHUNK).min(rows.len());
        rows[k * CHUNK..hi].iter().map(|r| (r.0, r.1, r.0)).collect()
    };
    let mut mid_t: BTreeSet<u64> = BTreeSet::new();
    let mut bodies: Vec<String> = Vec::new();
    let mut lifted: Vec<u64> = Vec::new();
    let mut failed: Vec<(u64, u64, String, String)> = Vec::new();
    let mut tot = Oc::default();
    let mut flags = Oc::default();
    for &(s, e, lo) in &part {
        let (a, b) = (base + s, base + e);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lifter.lift(base + lo, b, a)));
        match r {
            Ok(Ok((text, info))) => {
                bodies.push(text);
                lifted.push(a);
                mid_t.extend(info.mid_t.iter().copied());
                for (key, v) in INFO_KEYS.iter().zip(info_vals(&info)) {
                    tot.add(key, v);
                }
                if info.mid != 0 {
                    flags.add("funcs_with_mid_function_targets", 1);
                }
                if info.jt_unresolved != 0 {
                    flags.add("funcs_with_unresolved_br", 1);
                }
            }
            Ok(Err(LiftErr::Unlifted(msg))) => failed.push((a, b - a, "undecodable".into(), msg)),
            Ok(Err(LiftErr::Error(msg))) => failed.push((a, b - a, "lifter-error".into(), msg)),
            Err(p) => {
                let m = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                failed.push((a, b - a, "lifter-error".into(), format!("panic: {}", m)));
            }
        }
    }
    let body = bodies.join("\n");
    let mut called: BTreeSet<u128> = call_targets(&body).into_iter().collect();
    called.extend(lifted.iter().map(|&x| x as u128));
    called.extend(failed.iter().map(|f| f.0 as u128));
    let mut protos = String::new();
    for x in &called {
        protos.push_str(&format!("void f_{:x}(Ctx *restrict c);\n", x));
    }
    let mut stubs = String::new();
    for f in &failed {
        stubs.push_str(&format!("void f_{:x}(Ctx *restrict c) {{ interp_run(c, 0x{:x}ull); }}\n", f.0, f.0));
    }
    let mut reg: Vec<String> = vec![format!("void reg_{}_{:04}(void) {{", name, k)];
    for a in lifted.iter().copied().chain(failed.iter().map(|f| f.0)) {
        reg.push(format!("  rt_reg(0x{:x}ull, f_{:x});", a, a));
    }
    reg.push("}".into());
    let text = format!("#include \"prelude.h\"\n{}\n{}\n{}{}\n", protos, body, stubs, reg.join("\n"));
    std::fs::create_dir_all(&cfg.cdir).map_err(|e| e.to_string())?;
    let path = cfg.cdir.join(format!("{}_{:04}.c", name, k));
    let data = text.as_bytes();
    let same = std::fs::read(&path).map(|o| o == data).unwrap_or(false);
    if !same {
        std::fs::write(&path, data).map_err(|e| format!("{}: {}", path.display(), e))?;
    }
    Ok(ChunkRes { mi, k, nfuncs: part.len(), lifted: lifted.len(), failed, tot, flags, synth: is_synth, mid_t })
}

fn write_prelude(cfg: &Cfg) -> Result<(), String> {
    gen::write_all(&cfg.gen).map_err(|e| e.to_string())?;
    gen::write_if_changed(&cfg.gen.join("prelude.h"), "#include \"ir_ops.h\"\n#include \"mode_lift.h\"\n#include \"ops_gen.h\"\n")
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn hex_ints(v: &[(u64, u64, u64)]) -> String {
    let mut s = String::new();
    for (a, b, c) in v {
        s.push_str(&format!("{:x} {:x} {:x}\n", a, b, c));
    }
    s
}

fn arr_u(v: &[(u64, u64, String, String)]) -> Value {
    Value::Arr(
        v.iter()
            .map(|(a, sz, c, m)| Value::Arr(vec![Value::Int(*a as i128), Value::Int(*sz as i128), Value::Str(c.clone()), Value::Str(m.clone())]))
            .collect(),
    )
}

fn strip_hex_prefix(msg: &str) -> &str {
    let n = msg.bytes().take_while(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)).count();
    if n > 0 && msg[n..].starts_with(": ") {
        &msg[n + 2..]
    } else {
        msg
    }
}

pub fn cmd_inv(cfg: &Cfg, mods: &[String]) -> Result<i32, String> {
    let mods = mods_or_all(mods);
    for m in &mods {
        if m == "main" {
            let rows = inventory::from_task2(&cfg.task2)?;
            inventory::write(&cfg.inv, m, &rows).map_err(|e| e.to_string())?;
            println!("main: {} functions (task-2 inventory)", rows.len());
        } else {
            let (rows, st) = inventory::derive(&cfg.img, m)?;
            inventory::write(&cfg.inv, m, &rows).map_err(|e| e.to_string())?;
            println!("{}: {} functions {}", m, rows.len(), st.repr());
        }
    }
    Ok(0)
}

fn mods_or_all(mods: &[String]) -> Vec<String> {
    if mods.is_empty() {
        BASES.iter().map(|b| b.0.to_string()).collect()
    } else {
        mods.to_vec()
    }
}

pub fn cmd_irgen(cfg: &Cfg, mods: &[String]) -> Result<i32, String> {
    lower_priority();
    write_prelude(cfg)?;
    let t0 = Instant::now();
    for m in mods_or_all(mods) {
        // the Python driver loads the inventory with the module
        inventory::load(&cfg.inv, &m)?;
        let img = load_img(cfg, &m)?;
        let nw = img.words.len();
        let nseg = (nw + IRSEG - 1) / IRSEG;
        std::fs::create_dir_all(&cfg.ir_out).map_err(|e| e.to_string())?;
        let path = cfg.ir_out.join(format!("ir_{}.bin", m));
        let tmp = cfg.ir_out.join(format!("ir_{}.bin.tmp", m));
        let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut bad = 0usize;
        let batch = (cfg.jobs * 2).max(1);
        let mut k0 = 0;
        while k0 < nseg {
            let k1 = (k0 + batch).min(nseg);
            let next = AtomicUsize::new(k0);
            let slots: Mutex<Vec<Option<(Vec<u8>, usize)>>> = Mutex::new((k0..k1).map(|_| None).collect());
            std::thread::scope(|s| {
                for _ in 0..cfg.jobs.min(k1 - k0).max(1) {
                    s.spawn(|| loop {
                        let k = next.fetch_add(1, Ordering::SeqCst);
                        if k >= k1 {
                            break;
                        }
                        let r = irgen_seg(&img, k);
                        slots.lock().unwrap()[k - k0] = Some(r);
                    });
                }
            });
            for r in slots.into_inner().unwrap() {
                let (data, b) = r.unwrap();
                f.write_all(&data).map_err(|e| e.to_string())?;
                bad += b;
            }
            k0 = k1;
        }
        drop(f);
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        println!("{}: {} records, {} undecodable ({:.0}s)", m, nw, bad, t0.elapsed().as_secs_f64());
    }
    Ok(0)
}

fn irgen_seg(img: &Img, k: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(IRSEG * 32);
    let mut bad = 0;
    for i in k * IRSEG..img.words.len().min((k + 1) * IRSEG) {
        let w = img.words[i];
        let rec = match lower::decode_any(w, img.base + i as u64 * 4) {
            Ok((nm, f)) => gen::encode(nm, &f, 0),
            Err(_) => None,
        };
        match rec {
            Some(r) => out.extend_from_slice(&r),
            None => {
                out.extend_from_slice(&gen::encode_bad(w));
                bad += 1;
            }
        }
    }
    (out, bad)
}

pub fn cmd_lift(cfg: &Cfg, mods_arg: &[String]) -> Result<i32, String> {
    lower_priority();
    write_prelude(cfg)?;
    let t0 = Instant::now();
    std::fs::create_dir_all(&cfg.logs).map_err(|e| e.to_string())?;
    let mods = mods_or_all(mods_arg);
    std::fs::create_dir_all(&cfg.cdir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&cfg.inv).map_err(|e| e.to_string())?;
    if cfg.limit == 0 {
        for e in std::fs::read_dir(&cfg.cdir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let f = e.file_name().to_string_lossy().to_string();
            if f.ends_with(".c") && mods.iter().any(|m| m == f.split('_').next().unwrap()) {
                std::fs::remove_file(e.path()).map_err(|e| e.to_string())?;
            }
        }
    }
    let mut imgs: Vec<Arc<Img>> = Vec::new();
    let mut rowsof: Vec<Vec<Row>> = Vec::new();
    for m in &mods {
        rowsof.push(inventory::load(&cfg.inv, m)?);
        imgs.push(load_img(cfg, m)?);
    }
    let nm = mods.len();
    let mut synth: Vec<std::collections::BTreeMap<u64, (u64, u64)>> = vec![Default::default(); nm];
    let mut unresolved: Vec<BTreeSet<i64>> = vec![Default::default(); nm];
    let mut passes: Vec<(usize, usize, f64)> = Vec::new();
    let mut res: Vec<ChunkRes>;
    loop {
        for (i, m) in mods.iter().enumerate() {
            let v: Vec<(u64, u64, u64)> = synth[i].iter().map(|(en, (lo, e))| (*en, *lo, *e)).collect();
            write_text(&synth_path(cfg, m), &hex_ints(&v)).map_err(|e| e.to_string())?;
        }
        // module state of this pass: synthetic entries re-read from the files just written, as the workers did
        let mut mdl: Vec<Mod> = Vec::new();
        let mut synths: Vec<Vec<(u64, u64, u64)>> = Vec::new();
        for (i, m) in mods.iter().enumerate() {
            let sy = read_synth(cfg, m);
            mdl.push(make_mod(&imgs[i], &rowsof[i], &sy));
            synths.push(sy);
        }
        let mut jobs: Vec<(usize, usize)> = Vec::new();
        for i in 0..nm {
            let n = (rowsof[i].len() + CHUNK - 1) / CHUNK;
            let ns = (synth[i].len() + CHUNK - 1) / CHUNK;
            for k in 0..n + ns {
                jobs.push((i, k));
            }
        }
        if cfg.limit > 0 {
            jobs.truncate(cfg.limit);
        }
        let tp = Instant::now();
        let next = AtomicUsize::new(0);
        let results: Mutex<Vec<ChunkRes>> = Mutex::new(Vec::new());
        let err: Mutex<Option<String>> = Mutex::new(None);
        std::thread::scope(|s| {
            for _ in 0..cfg.jobs.max(1) {
                s.spawn(|| {
                    lower_priority_thread();
                    let mut lifters: Vec<Option<Lifter>> = (0..nm).map(|_| None).collect();
                    loop {
                        let j = next.fetch_add(1, Ordering::SeqCst);
                        if j >= jobs.len() {
                            break;
                        }
                        let (mi, k) = jobs[j];
                        if lifters[mi].is_none() {
                            lifters[mi] = Some(Lifter::new(&mdl[mi]));
                        }
                        match lift_chunk(cfg, &mods[mi], mi, k, lifters[mi].as_mut().unwrap(), &rowsof[mi], &synths[mi]) {
                            Ok(r) => results.lock().unwrap().push(r),
                            Err(e) => {
                                *err.lock().unwrap() = Some(e);
                                break;
                            }
                        }
                        if j % 100 == 0 {
                            println!("  pass {}: lifted {}/{} chunks {:.0}s", passes.len() + 1, j + 1, jobs.len(), t0.elapsed().as_secs_f64());
                        }
                    }
                });
            }
        });
        if let Some(e) = err.into_inner().unwrap() {
            return Err(e);
        }
        res = results.into_inner().unwrap();
        let mut newcount = 0usize;
        for i in 0..nm {
            let base = imgs[i].base;
            let starts_sorted: Vec<u64> = rowsof[i].iter().map(|r| r.0).collect();
            let mut targets: BTreeSet<u64> = BTreeSet::new();
            for r in res.iter().filter(|r| r.mi == i) {
                targets.extend(r.mid_t.iter().copied());
            }
            for t in targets {
                let rel = t as i64 - base as i64;
                let relu = rel as u64;
                if (rel >= 0 && (starts_sorted.binary_search(&relu).is_ok() || synth[i].contains_key(&relu))) || unresolved[i].contains(&rel) {
                    continue;
                }
                let idx = starts_sorted.partition_point(|&x| (x as i128) <= rel as i128) as i64 - 1;
                if idx >= 0 && rel & 3 == 0 && (starts_sorted[idx as usize] as i64) < rel && rel < rowsof[i][idx as usize].1 as i64 {
                    synth[i].insert(relu, (starts_sorted[idx as usize], rowsof[i][idx as usize].1));
                    newcount += 1;
                } else {
                    unresolved[i].insert(rel);
                }
            }
        }
        passes.push((jobs.len(), newcount, tp.elapsed().as_secs_f64()));
        println!("pass {}: {} chunks, {} new synthetic entries, {:.1}s", passes.len(), jobs.len(), newcount, tp.elapsed().as_secs_f64());
        if newcount == 0 || cfg.no_synth || passes.len() >= MAX_PASSES {
            break;
        }
    }
    // stale chunk files beyond the final count
    for (i, m) in mods.iter().enumerate() {
        let n = (rowsof[i].len() + CHUNK - 1) / CHUNK + (synth[i].len() + CHUNK - 1) / CHUNK;
        for e in std::fs::read_dir(&cfg.cdir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let f = e.file_name().to_string_lossy().to_string();
            let pre = format!("{}_", m);
            if f.starts_with(&pre) && f.ends_with(".c") {
                if let Ok(k) = f[pre.len()..f.len() - 2].parse::<usize>() {
                    if k >= n {
                        std::fs::remove_file(e.path()).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
    }
    // report, one file per module that produced results
    for (i, m) in mods.iter().enumerate() {
        let mine: Vec<&ChunkRes> = res.iter().filter(|r| r.mi == i).collect();
        if mine.is_empty() {
            continue;
        }
        let mut inv_rs: Vec<&ChunkRes> = mine.iter().copied().filter(|r| !r.synth).collect();
        let mut syn_rs: Vec<&ChunkRes> = mine.iter().copied().filter(|r| r.synth).collect();
        inv_rs.sort_by_key(|r| r.k);
        syn_rs.sort_by_key(|r| r.k);
        let total: usize = inv_rs.iter().map(|r| r.nfuncs).sum();
        let lifted: usize = inv_rs.iter().map(|r| r.lifted).sum();
        let mut tot = Oc::default();
        let mut flags = Oc::default();
        let mut failed: Vec<(u64, u64, String, String)> = Vec::new();
        for r in &inv_rs {
            tot.update(&r.tot);
            flags.update(&r.flags);
            failed.extend(r.failed.iter().cloned());
        }
        let mut stot = Oc::default();
        let mut sfailed: Vec<(u64, u64, String, String)> = Vec::new();
        for r in &syn_rs {
            stot.update(&r.tot);
            sfailed.extend(r.failed.iter().cloned());
        }
        let mut hist = Oc::default();
        for (_fa, _sz, cat, msg) in &failed {
            let rest: String = strip_hex_prefix(msg).chars().take(60).collect();
            hist.add(&format!("{}: {}", cat, rest), 1);
        }
        let mut hs: Vec<(String, i64)> = hist.0.clone();
        hs.sort_by_key(|e| std::cmp::Reverse(e.1));
        let raw_rows = std::fs::read_to_string(cfg.inv.join(format!("{}.tsv", m))).map_err(|e| e.to_string())?.matches('\n').count();
        failed.sort();
        sfailed.sort();
        let reasons = Value::Obj(hs.iter().take(60).map(|(k, v)| (k.clone(), Value::Int(*v as i128))).collect());
        let n_unres = unresolved[i].len();
        let synthetic = Value::Obj(vec![
            ("entries".into(), Value::Int(synth[i].len() as i128)),
            ("lifted".into(), Value::Int(syn_rs.iter().map(|r| r.lifted).sum::<usize>() as i128)),
            ("listed_with_reason".into(), Value::Int(sfailed.len() as i128)),
            ("chunks".into(), Value::Int(syn_rs.len() as i128)),
            (
                "passes".into(),
                Value::Arr(passes.iter().map(|p| Value::Arr(vec![Value::Int(p.0 as i128), Value::Int(p.1 as i128), Value::Float(p.2)])).collect()),
            ),
            ("totals".into(), stot.to_value()),
            ("unresolved_targets".into(), Value::Arr(unresolved[i].iter().take(200).map(|&x| Value::Int(x as i128)).collect())),
            ("n_unresolved".into(), Value::Int(n_unres as i128)),
            ("failed".into(), arr_u(&sfailed)),
        ]);
        let rep = Value::Obj(vec![
            ("inventory_rows".into(), Value::Int(raw_rows as i128)),
            ("functions".into(), Value::Int(total as i128)),
            ("lifted".into(), Value::Int(lifted as i128)),
            ("listed_with_reason".into(), Value::Int(failed.len() as i128)),
            ("chunks".into(), Value::Int(inv_rs.len() as i128)),
            ("totals".into(), tot.to_value()),
            ("flags".into(), flags.to_value()),
            ("reasons".into(), reasons),
            ("failed".into(), arr_u(&failed)),
            ("synthetic".into(), synthetic),
        ]);
        write_text(&cfg.logs.join(format!("lift_{}.json", m)), &json::to_string_indent1(&rep)).map_err(|e| e.to_string())?;
        println!("{}: {} functions, lifted {}, listed with reason {}; {}; flags {}", m, total, lifted, failed.len(), tot.repr(), flags.repr());
        for (kk, v) in hs.iter().take(12) {
            println!("    {:6}  {}", v, kk);
        }
    }
    // registry
    let mut chunks: Vec<String> = Vec::new();
    for e in std::fs::read_dir(&cfg.cdir).map_err(|e| e.to_string())? {
        let f = e.map_err(|e| e.to_string())?.file_name().to_string_lossy().to_string();
        if let Some(stem) = f.strip_suffix(".c") {
            if base_of(stem.split('_').next().unwrap()).is_some() {
                chunks.push(stem.to_string());
            }
        }
    }
    chunks.sort();
    let mut names: Vec<String> = chunks.iter().map(|c| format!("reg_{}", c)).collect();
    let mut red: Vec<(u64, String)> = Vec::new();
    for (m, _) in BASES.iter() {
        red.extend(eh_redirects(cfg, m));
    }
    red.sort();
    let mut s = String::from("#include \"prelude.h\"\n");
    for n in &names {
        s.push_str(&format!("void {}(void);\n", n));
    }
    s.push_str("static const RtRedirect g_rt_redirects[] = {");
    for (ad, nm) in &red {
        s.push_str(&format!("{{0x{:x}ull, \"{}\"}}, ", ad, nm));
    }
    s.push_str("{0, 0}};\n");
    s.push_str(&format!("static void reg_zz_post(void) {{ eh_post_register(g_rt_redirects, {}); }}\n", red.len()));
    names.push("reg_zz_post".into());
    s.push_str(&format!("const RegFn g_reg_chunks[] = {{{}}};\n", names.join(",")));
    s.push_str(&format!("const uint32_t g_reg_nchunks = {};\n", names.len()));
    write_text(&cfg.cdir.join("regs.c"), &s).map_err(|e| e.to_string())?;
    println!("lift wall {:.1}s", t0.elapsed().as_secs_f64());
    Ok(0)
}

fn lower_priority_thread() {}

// ------------------------------------------------------------------------------------------ compile and link
pub fn header_hash(cfg: &Cfg) -> Result<String, String> {
    let mut h = Sha256::new();
    let ext = ops::ext_names();
    for d in [cfg.root.join("runtime"), cfg.gen.clone()] {
        let mut names: Vec<String> = std::fs::read_dir(&d)
            .map_err(|e| format!("{}: {}", d.display(), e))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        for fnm in names {
            if !(fnm.ends_with(".h") || fnm.ends_with(".inc")) {
                continue;
            }
            if fnm.starts_with("ir_simd_") {
                let mid = if fnm.len() >= 5 { &fnm[3..fnm.len() - 2] } else { "" };
                if !ext.iter().any(|e| e == mid) {
                    continue;
                }
            }
            let p = d.join(&fnm);
            if p.is_dir() {
                continue;
            }
            h.update(&std::fs::read(&p).map_err(|e| format!("{}: {}", p.display(), e))?);
        }
    }
    h.update(cflags().join(" ").as_bytes());
    Ok(h.hexdigest())
}

pub fn src_obj(cfg: &Cfg, path: &Path, hh: &str) -> Result<String, String> {
    let mut h = Sha256::new();
    h.update(&std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?);
    h.update(hh.as_bytes());
    let hex = h.hexdigest();
    let base = path.file_name().unwrap().to_string_lossy().to_string();
    let stem = &base[..base.len() - 2];
    let dir = cfg.obj.to_string_lossy().to_string();
    Ok(format!("{}\\{}_{}.o", dir.trim_end_matches(['\\', '/']), stem, &hex[..20]))
}

fn run_cc(cfg: &Cfg, path: &Path, obj: &str, extra: &[&str]) -> (bool, String, f64) {
    let _ = std::fs::create_dir_all(&cfg.obj);
    let tmp = format!("{}.tmp", obj);
    let t = Instant::now();
    let mut cmd = std::process::Command::new("clang");
    cmd.arg("-c").arg(path).arg("-o").arg(&tmp).args(cflags());
    cmd.arg("-I").arg(cfg.root.join("runtime")).arg("-I").arg(&cfg.gen).args(extra);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(BELOW_NORMAL | NO_WINDOW);
    }
    match cmd.output() {
        Ok(o) if o.status.success() => match std::fs::rename(&tmp, obj) {
            Ok(_) => (true, String::new(), t.elapsed().as_secs_f64()),
            Err(e) => (false, e.to_string(), t.elapsed().as_secs_f64()),
        },
        Ok(o) => (false, String::from_utf8_lossy(&o.stderr).chars().take(4000).collect(), t.elapsed().as_secs_f64()),
        Err(e) => (false, e.to_string(), t.elapsed().as_secs_f64()),
    }
}

pub fn cmd_compile(cfg: &Cfg) -> Result<i32, String> {
    let t0 = Instant::now();
    lower_priority();
    let hh = header_hash(cfg)?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&cfg.cdir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".c"))
        .map(|e| e.path())
        .collect();
    files.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().to_string());
    let mut todo: Vec<(PathBuf, String)> = Vec::new();
    let names = obj_names(cfg, &files, &hh)?;
    for (p, o) in files.iter().zip(names) {
        if !Path::new(&o).exists() {
            todo.push((p.clone(), o));
        }
    }
    todo.sort_by_key(|(p, _)| std::cmp::Reverse(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)));
    if !cfg.only.is_empty() {
        todo.retain(|(p, _)| p.file_name().unwrap().to_string_lossy().contains(&cfg.only));
    }
    println!("chunks {}, to compile {}", files.len(), todo.len());
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let fail = AtomicUsize::new(0);
    let log: Mutex<(Vec<(PathBuf, String)>, Vec<(f64, String)>)> = Mutex::new((Vec::new(), Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..cfg.jobs.max(1) {
            s.spawn(|| loop {
                if t0.elapsed().as_secs() > cfg.budget {
                    break;
                }
                let j = next.fetch_add(1, Ordering::SeqCst);
                if j >= todo.len() {
                    break;
                }
                let (p, o) = &todo[j];
                let (ok, err, dt) = run_cc(cfg, p, o, &[]);
                let mut l = log.lock().unwrap();
                l.1.push((dt, p.file_name().unwrap().to_string_lossy().to_string()));
                if ok {
                    done.fetch_add(1, Ordering::SeqCst);
                } else {
                    fail.fetch_add(1, Ordering::SeqCst);
                    l.0.push((p.clone(), err));
                }
                let n = done.load(Ordering::SeqCst) + fail.load(Ordering::SeqCst);
                if n % 25 == 0 {
                    println!("  compiled {} failed {}  {:.0}s", done.load(Ordering::SeqCst), fail.load(Ordering::SeqCst), t0.elapsed().as_secs_f64());
                }
            });
        }
    });
    let (errs, times) = log.into_inner().unwrap();
    let (done, fail) = (done.load(Ordering::SeqCst), fail.load(Ordering::SeqCst));
    let left = todo.len() - done - fail;
    std::fs::create_dir_all(&cfg.logs).map_err(|e| e.to_string())?;
    let mut s = String::new();
    for (p, e) in &errs {
        s.push_str(&format!("== {}\n{}\n", p.display(), e));
    }
    write_text(&cfg.logs.join("compile_errors.txt"), &s).map_err(|e| e.to_string())?;
    let mean = times.iter().map(|t| t.0).sum::<f64>() / (times.len().max(1) as f64);
    let max = times.iter().map(|t| t.0).fold(0.0, f64::max);
    println!("compiled {}, failed {}, still to do {}; wall {:.0}s; mean {:.1}s max {:.1}s", done, fail, left, t0.elapsed().as_secs_f64(), mean, max);
    let mut sl = times.clone();
    sl.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    println!("slowest: {}", sl.iter().take(5).map(|(t, n)| format!("{} {:.0}s", n, t)).collect::<Vec<_>>().join(", "));
    for (p, e) in errs.iter().take(3) {
        println!("FAIL {} {}", p.display(), e.chars().take(600).collect::<String>());
    }
    Ok(0)
}

pub fn cmd_link(cfg: &Cfg) -> Result<i32, String> {
    lower_priority();
    let hh = header_hash(cfg)?;
    let mut objs: Vec<String> = Vec::new();
    let mut jobs: Vec<(PathBuf, String)> = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir(&cfg.cdir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    let cfiles: Vec<String> = names.into_iter().filter(|f| f.ends_with(".c")).collect();
    let paths: Vec<PathBuf> = cfiles.iter().map(|f| cfg.cdir.join(f)).collect();
    for (f, o) in cfiles.iter().zip(obj_names(cfg, &paths, &hh)?) {
        if !Path::new(&o).exists() {
            println!("missing object for {} (run compile)", f);
            return Ok(2);
        }
        objs.push(o);
    }
    for f in RT_SRC {
        let p = cfg.root.join("runtime").join(f);
        if !p.exists() {
            continue;
        }
        let o = src_obj(cfg, &p, &hh)?;
        if !Path::new(&o).exists() {
            jobs.push((p, o.clone()));
        }
        objs.push(o);
    }
    for (p, o) in &jobs {
        let r = run_cc(cfg, p, o, &["-D_WIN32_WINNT=0x0A00", "-g"]);
        if !r.0 {
            println!("FAIL {} {}", p.display(), r.1);
            return Ok(2);
        }
    }
    std::fs::create_dir_all(&cfg.bin).map_err(|e| e.to_string())?;
    let rsp = cfg.bin.join("link.rsp");
    let body: Vec<String> = objs.iter().map(|o| o.replace('\\', "/")).collect();
    write_text(&rsp, &body.join("\n")).map_err(|e| e.to_string())?;
    if !cfg.exe {
        println!("wrote {} ({} objects); the stand-alone exe is not the game route, build with tools/rtprep/build_game.py", rsp.display(), objs.len());
        return Ok(0);
    }
    let exe = cfg.bin.join("smrpg.exe");
    let t = Instant::now();
    let mut cmd = std::process::Command::new("clang");
    cmd.arg(format!("@{}", rsp.display())).arg("-o").arg(&exe).arg("-g").arg("-Wl,--disable-high-entropy-va");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(BELOW_NORMAL | NO_WINDOW);
    }
    let o = cmd.output().map_err(|e| e.to_string())?;
    println!("link rc {} {:.1}s -> {}", o.status.code().unwrap_or(-1), t.elapsed().as_secs_f64(), exe.display());
    if !o.status.success() {
        println!("{}", String::from_utf8_lossy(&o.stderr).chars().take(3000).collect::<String>());
        return Ok(2);
    }
    Ok(0)
}

pub fn cmd_status(cfg: &Cfg) -> Result<i32, String> {
    for (m, _) in BASES.iter() {
        let p = cfg.logs.join(format!("lift_{}.json", m));
        if p.exists() {
            let j = json::parse(&std::fs::read_to_string(&p).map_err(|e| e.to_string())?)?;
            let g = |k: &str| j.get(k).and_then(|v| v.as_i128()).unwrap_or(0);
            println!("{} functions {} lifted {} listed {}", m, g("functions"), g("lifted"), g("listed_with_reason"));
        }
    }
    let n = if cfg.obj.is_dir() { std::fs::read_dir(&cfg.obj).map(|d| d.count()).unwrap_or(0) } else { 0 };
    println!("objects {}", n);
    Ok(0)
}

// ------------------------------------------------------------------------------------------ coverage
pub fn cmd_coverage(cfg: &Cfg, module: &str, mask: u32, top: usize) -> Result<i32, String> {
    let base = base_of(module).ok_or("unknown module")?;
    let p = cfg.img.join(format!("{}.text.bin", module));
    let b = std::fs::read(&p).map_err(|e| format!("{}: {}", p.display(), e))?;
    let n = b.len() / 4;
    let mut ok = 0usize;
    let mut order: Vec<u32> = Vec::new();
    let mut cnt: HashMap<u32, (usize, u32)> = HashMap::new();
    for i in 0..n {
        let w = u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        if lower::decode_any(w, base + i as u64 * 4).is_ok() {
            ok += 1;
        } else {
            let k = w & mask;
            match cnt.get_mut(&k) {
                Some(e) => e.0 += 1,
                None => {
                    cnt.insert(k, (1, w));
                    order.push(k);
                }
            }
        }
    }
    println!("{}: {} words, lowered {}, unlowered {}", module, n, ok, n - ok);
    let mut v: Vec<(u32, usize, u32)> = order.iter().map(|k| (*k, cnt[k].0, cnt[k].1)).collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    for (k, c, ex) in v.iter().take(top) {
        println!("{:8}  key {:08x}  e.g. {:08x}", c, k, ex);
    }
    Ok(0)
}

/// Lift one chunk of one module with the current inventory and synthetic entries (the smoke step of tests/test_lifter.py).
/// Returns (lifted, listed with reason, path of the chunk file).
pub fn smoke_chunk(cfg: &Cfg, name: &str, k: usize) -> Result<(usize, usize, PathBuf), String> {
    write_prelude(cfg)?;
    let img = load_img(cfg, name)?;
    let rows = inventory::load(&cfg.inv, name)?;
    let synth = read_synth(cfg, name);
    let m = make_mod(&img, &rows, &synth);
    let mut lifter = Lifter::new(&m);
    let r = lift_chunk(cfg, name, 0, k, &mut lifter, &rows, &synth)?;
    Ok((r.lifted, r.failed.len(), cfg.cdir.join(format!("{}_{:04}.c", name, k))))
}

/// src_obj for many files, hashed on several threads (the result keeps the input order).
pub fn obj_names(cfg: &Cfg, files: &[PathBuf], hh: &str) -> Result<Vec<String>, String> {
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<Result<String, String>>>> = Mutex::new((0..files.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..cfg.jobs.clamp(1, files.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= files.len() {
                    break;
                }
                let r = src_obj(cfg, &files[i], hh);
                out.lock().unwrap()[i] = Some(r);
            });
        }
    });
    out.into_inner().unwrap().into_iter().map(|r| r.unwrap()).collect()
}
