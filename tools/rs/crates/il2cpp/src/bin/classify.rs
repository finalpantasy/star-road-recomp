#![allow(clippy::needless_range_loop, clippy::unnecessary_unwrap, clippy::unnecessary_sort_by)]
//! Port of tools/il2cpp/classify.py: origin classification of every .text function.
//! Needs features.srf from build_features. Usage: classify [outdir]
use il2cpp::features::Features;
use il2cpp::model::{sanitize, Model};
use il2cpp::registration::{Registrations, TypeNamer};
use il2cpp::{die, Loaded, OUT_DEFAULT};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

const CLASSES: [&str; 11] = [
    "game_csharp", "unity_bcl_csharp", "cri_csharp", "il2cpp_glue", "libil2cpp", "unity_native", "cri_native", "nn_sdk",
    "libc_libcxx", "thirdparty_c", "unknown",
];

#[derive(Clone)]
struct Lab {
    cls: String,
    sub: String,
    conf: String,
    ev: String,
}

fn lab(cls: &str, sub: &str, conf: &str, ev: &str) -> Lab {
    Lab { cls: cls.into(), sub: sub.into(), conf: conf.into(), ev: ev.into() }
}

/// Insertion-ordered counter (Python Counter / dict order).
#[derive(Default)]
struct OC {
    keys: Vec<String>,
    vals: Vec<i64>,
    idx: HashMap<String, usize>,
}
impl OC {
    fn add(&mut self, k: &str, n: i64) {
        match self.idx.get(k) {
            Some(&i) => self.vals[i] += n,
            None => {
                self.idx.insert(k.to_string(), self.keys.len());
                self.keys.push(k.to_string());
                self.vals.push(n);
            }
        }
    }
    fn get(&self, k: &str) -> i64 {
        self.idx.get(k).map(|&i| self.vals[i]).unwrap_or(0)
    }
    fn most_common(&self, n: usize) -> Vec<(String, i64)> {
        let mut v: Vec<(String, i64)> = self.keys.iter().cloned().zip(self.vals.iter().copied()).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.truncate(n);
        v
    }
}

fn image_class(name: &str) -> &'static str {
    if matches!(name, "Assembly-CSharp.dll" | "__Generated" | "MeshBakerCore.dll") {
        "game_csharp"
    } else if name.starts_with("CriMw") {
        "cri_csharp"
    } else {
        "unity_bcl_csharp"
    }
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn import_class(sym: &str) -> &'static str {
    let pre = ["_ZN2nn", "_ZNK2nn", "nn", "__nnDetail", "_ZThn", "__nn"];
    if pre.iter().any(|p| sym.starts_with(p)) && !sym.contains("nnmusl") {
        return "nn_sdk";
    }
    if first_chars(sym, 8).contains("2nn") || sym.starts_with("nvn") {
        return "nn_sdk";
    }
    "libc_libcxx"
}

fn dynsym_class(sym: &str) -> &'static str {
    if matches!(sym, "malloc" | "free" | "calloc" | "realloc" | "aligned_alloc") {
        return "libc_libcxx";
    }
    if ["nninit", "nnMain", "__nnDetail", "nndetail"].iter().any(|p| sym.starts_with(p)) || first_chars(sym, 8).contains("2nn") {
        return "nn_sdk";
    }
    if sym.starts_with("Libz") {
        return "thirdparty_c";
    }
    "libc_libcxx"
}

struct Rules {
    r0: Regex,
    r1: Regex,
    r2a: Regex,
    r2b: Regex,
    r3: Regex,
}

impl Rules {
    fn new() -> Rules {
        Rules {
            r0: Regex::new(r"(?i)\\il2cpp\\|/il2cpp/|libil2cpp|^GC_|Boehm|il2cpp_|Il2CppLog|Baselib_").unwrap(),
            r1: Regex::new(r"^E\d{8,}|CRIWARE|(?i:\bcri(?:atom|sofdec|mana|file|ware|ssl)[a-z_]*)|(?i:^cri[A-Z]\w+)").unwrap(),
            r2a: Regex::new(r"(?i)^\.?/?(?:Runtime|Modules|Platforms|PlatformDependent|External)/|::Scripting::|PhysX|PxFoundation|FMOD|^UnityEngine").unwrap(),
            r2b: Regex::new(r"(?i)Program Files\\Unity\\Hub\\Editor\\[^\\]+\\Editor\\Data\\").unwrap(),
            r3: Regex::new(r"m_[A-Z]|GameObject|Texture|Shader|Material|Mesh|Camera|Renderer|Collider|Rigidbody|Animator|Transform|Canvas|Particle|Cubemap|RenderTexture|Profiler|Prefab|Terrain|NavMesh|Joint|Quality|Graphics|Sprite").unwrap(),
        }
    }
    /// unity_native strong rule: the `(?!il2cpp)` lookahead is applied by hand after each prefix match.
    fn r2(&self, s: &str) -> bool {
        if self.r2a.is_match(s) {
            return true;
        }
        self.r2b.find_iter(s).any(|m| !s[m.end()..].to_ascii_lowercase().starts_with("il2cpp"))
    }
}

fn bisect_left(v: &[usize], k: usize) -> usize {
    v.partition_point(|&a| a < k)
}

fn main() {
    let t0 = std::time::Instant::now();
    let outdir = std::env::args().nth(1).unwrap_or_else(|| OUT_DEFAULT.to_string());
    let l = Loaded::load().unwrap_or_else(|e| die(e));
    let (nso, meta) = (&l.nso, &l.meta);
    let reg = Registrations::new(nso, meta, &l.img).unwrap_or_else(|e| die(e));
    let mut namer = TypeNamer::new(&reg);
    let m = Model::new(meta, &reg).unwrap_or_else(|e| die(e));
    let f = Features::load(&format!("{}/features.srf", outdir)).unwrap_or_else(|e| die(e));
    let (funcs, strs, gots, calls, tails) = (&f.funcs, &f.strs, &f.gots, &f.calls, &f.tails);
    let strings: HashMap<u64, &str> = f.strings.iter().map(|(a, s)| (*a, s.as_str())).collect();
    let nf = funcs.len();
    let mut start_to_k: HashMap<u64, usize> = HashMap::new();
    for (k, fu) in funcs.iter().enumerate() {
        start_to_k.insert(fu[0], k);
    }
    let mut label: Vec<Option<Lab>> = vec![None; nf];
    let mut names: Vec<Option<String>> = vec![None; nf];
    let mut comments: HashMap<usize, String> = HashMap::new();
    let mut point_only: HashSet<usize> = HashSet::new();
    let mut missing = OC::default();

    let put = |label: &mut Vec<Option<Lab>>, names: &mut Vec<Option<String>>, addr: u64, cls: &str, sub: &str, conf: &str, ev: &str, name: Option<&str>| -> bool {
        let Some(&k) = start_to_k.get(&addr) else { return false };
        if label[k].is_some() {
            if names[k].is_none() {
                if let Some(n) = name {
                    if !n.is_empty() {
                        names[k] = Some(n.to_string());
                    }
                }
            }
            return true;
        }
        label[k] = Some(lab(cls, sub, conf, ev));
        if let Some(n) = name {
            if !n.is_empty() && names[k].is_none() {
                names[k] = Some(n.to_string());
            }
        }
        true
    };

    let syms = m.sym_names(meta, &mut namer);
    // A1: managed methods
    for (mi, &p) in m.method_ptr.iter().enumerate() {
        if p != 0 {
            let iname = meta.image_name(m.type_image[m.method_type[mi]] as usize);
            if !put(&mut label, &mut names, p, image_class(&iname), &iname, "A", "method_ptr", Some(&syms[mi])) {
                missing.add("method_ptr", 1);
            } else {
                let full = m.method_full_name(meta, &mut namer, mi);
                comments.insert(start_to_k[&p], format!("{} | token {} | method {}", full, il2cpp::pyhex(meta.methods[mi].token), mi));
            }
        }
    }
    // A2: generic method instances
    let mut gtab: HashMap<i32, (i32, i32, i32)> = HashMap::new();
    for &(gi, mi, inv, adj) in &reg.generic_method_table {
        gtab.insert(gi, (mi, inv, adj));
    }
    for (si, &(mdi, _ci, _mi)) in reg.method_specs.iter().enumerate() {
        let Some(&e) = gtab.get(&(si as i32)) else { continue };
        let gmi = e.0;
        if !(0 <= gmi && (gmi as usize) < reg.generic_method_pointers.len()) {
            continue;
        }
        let p = reg.generic_method_pointers[gmi as usize];
        if p == 0 {
            continue;
        }
        let mt = m.method_type[mdi as usize];
        let iname = meta.image_name(m.type_image[mt] as usize);
        let nm = format!("Generic$${}$${}_g{}", sanitize(&namer.typedef_name(mt as i64)), sanitize(&meta.method_name(mdi as usize)), si);
        if !put(&mut label, &mut names, p, image_class(&iname), &iname, "A", "generic_method_ptr", Some(&nm)) {
            missing.add("generic_ptr", 1);
        }
    }
    // A3: il2cpp glue
    for (i, &p) in reg.invoker_pointers.iter().enumerate() {
        if p != 0 && !put(&mut label, &mut names, p, "il2cpp_glue", "invoker", "A", "invoker_ptr", Some(&format!("il2cpp_invoker_{}", i))) {
            missing.add("invoker", 1);
        }
    }
    for (i, &p) in reg.unresolved_virtual.iter().enumerate() {
        if p != 0 && !put(&mut label, &mut names, p, "il2cpp_glue", "unresolved_virtual", "A", "unresolved_virtual_ptr", Some(&format!("il2cpp_unresolved_virtual_{}", i))) {
            missing.add("unresolved_virtual", 1);
        }
    }
    for (i, &p) in reg.reverse_pinvoke.iter().enumerate() {
        if p != 0 && !put(&mut label, &mut names, p, "il2cpp_glue", "reverse_pinvoke", "A", "reverse_pinvoke_ptr", Some(&format!("il2cpp_reverse_pinvoke_{}", i))) {
            missing.add("reverse_pinvoke", 1);
        }
    }
    let kinds = ["delegate_pinvoke", "marshal_to_native", "marshal_from_native", "marshal_cleanup", "create_ccw"];
    for row in &reg.interop {
        let tname = match reg.type_addr_to_index.get(&row[6]) {
            Some(&ti) => sanitize(&namer.type_name(ti)),
            None => String::new(),
        };
        for (j, kname) in kinds.iter().enumerate() {
            if row[j] != 0 && !put(&mut label, &mut names, row[j], "il2cpp_glue", "interop", "A", &format!("interop_{}", kname), Some(&format!("Interop$${}$${}", tname, kname))) {
                missing.add("interop", 1);
            }
        }
    }
    for module in &reg.modules {
        for k in 0..module.adjustor_thunk_count {
            let p = reg.u64(module.adjustor_thunks + 16 * k + 8);
            if p != 0 && !put(&mut label, &mut names, p, "il2cpp_glue", "adjustor_thunk", "A", "adjustor_thunk", Some(&format!("il2cpp_adjustor_{}_{}", sanitize(&module.name), k))) {
                missing.add("adjustor", 1);
            }
        }
    }
    let gadj_n = reg.generic_method_table.iter().map(|e| e.3 as i64).max().unwrap_or(-1).max(-1) + 1;
    let gadj_base = reg.get(&reg.code_reg, "genericAdjustorThunks");
    for k in 0..gadj_n as u64 {
        let p = reg.u64(gadj_base + 8 * k);
        if p != 0 && !put(&mut label, &mut names, p, "il2cpp_glue", "adjustor_thunk", "A", "generic_adjustor_thunk", Some(&format!("il2cpp_generic_adjustor_{}", k))) {
            missing.add("gadjustor", 1);
        }
    }
    // A4: dynamic symbols
    let tsize = nso.segments[0].size as u64;
    let mut dynv: Vec<(u64, &'static str)> = Vec::new();
    for s in nso.dynsyms() {
        if s.shndx != 0 && s.value < tsize && !s.name.is_empty() {
            put(&mut label, &mut names, s.value, dynsym_class(&s.name), "dynsym", "A", "dynsym", Some(&s.name));
            dynv.push((s.value, dynsym_class(&s.name)));
        }
    }
    dynv.sort();
    let mut band_dyn: HashSet<u64> = HashSet::new();
    let mut run: Vec<(u64, &str)> = Vec::new();
    let mut tail = dynv.clone();
    tail.push((1u64 << 60, ""));
    for (v, c) in tail {
        if let Some(&(lv, lc)) = run.last() {
            if c != lc || v - lv > 32768 {
                if run.len() >= 10 {
                    band_dyn.extend(run.iter().map(|x| x.0));
                }
                run.clear();
            }
        }
        run.push((v, c));
    }
    for (v, _c) in &dynv {
        if !band_dyn.contains(v) {
            point_only.insert(start_to_k[v]);
        }
    }
    // A5: import thunks
    for k in 0..nf {
        if !gots[k].is_empty() && funcs[k][1] - funcs[k][0] <= 32 && label[k].is_none() {
            let sym = &gots[k][0];
            label[k] = Some(lab(import_class(sym), "import_thunk", "A", "import_thunk"));
            names[k] = Some(format!("imp_{}", sanitize(sym)));
            point_only.insert(k);
        }
    }
    // B: strong strings
    let rules = Rules::new();
    let pri = |c: &str| match c {
        "libil2cpp" => 0,
        "cri_native" => 1,
        _ => 3,
    };
    for k in 0..nf {
        if label[k].is_some() || strs[k].is_empty() {
            continue;
        }
        let mut votes = OC::default();
        for a in &strs[k] {
            let s = strings[a];
            if rules.r0.is_match(s) {
                votes.add("libil2cpp", 1);
            }
            if rules.r1.is_match(s) {
                votes.add("cri_native", 1);
            }
            if rules.r2(s) {
                votes.add("unity_native", 1);
            }
        }
        if votes.keys.is_empty() {
            for a in &strs[k] {
                if rules.r3.is_match(strings[a]) {
                    votes.add("unity_native", 1);
                }
            }
        }
        if !votes.keys.is_empty() {
            let mut best = votes.keys[0].clone();
            for c in &votes.keys {
                if (votes.get(c), -pri(c)) > (votes.get(&best), -pri(&best)) {
                    best = c.clone();
                }
            }
            label[k] = Some(lab(&best, "string", "B", &format!("string:{}", best)));
        }
    }
    // region rule
    for &(a, b) in &f.gaps {
        if b - a > 200000 {
            for k in 0..nf {
                if a as u64 <= funcs[k][0] && funcs[k][0] < b as u64 && label[k].is_none() {
                    label[k] = Some(lab("thirdparty_c", "fde_less_band", "B", &format!("fde_less_region_{:x}", a)));
                }
            }
        }
    }
    // C/D neighbour smoothing
    let lab_pos: Vec<usize> = (0..nf).filter(|k| label[*k].is_some() && !point_only.contains(k)).collect();
    let unl: Vec<usize> = (0..nf).filter(|k| label[*k].is_none()).collect();
    let mut fin: Vec<Option<Lab>> = label.clone();
    let (mut res_c, mut res_d, mut res_u) = (0i64, 0i64, 0i64);
    let mut pending: Vec<usize> = Vec::new();
    let mut cand_of: HashMap<usize, (Option<usize>, Option<usize>)> = HashMap::new();
    for &k in &unl {
        let i = bisect_left(&lab_pos, k);
        let prev = if i > 0 { Some(lab_pos[i - 1]) } else { None };
        let nxt = if i < lab_pos.len() { Some(lab_pos[i]) } else { None };
        let cp = prev.map(|p| label[p].as_ref().unwrap().cls.clone());
        let cn = nxt.map(|p| label[p].as_ref().unwrap().cls.clone());
        if cp.is_some() && cp == cn {
            let (lp, ln) = (label[prev.unwrap()].as_ref().unwrap(), label[nxt.unwrap()].as_ref().unwrap());
            let sub = if lp.sub == ln.sub { lp.sub.clone() } else { "mixed".to_string() };
            fin[k] = Some(lab(cp.as_ref().unwrap(), &sub, "C", "between_same_class"));
            res_c += 1;
        } else if cp.is_none() && cn.is_none() {
            fin[k] = Some(lab("unknown", "", "U", "none"));
            res_u += 1;
        } else {
            cand_of.insert(k, (prev, nxt));
            pending.push(k);
        }
    }
    let mut callers: HashMap<usize, Vec<usize>> = HashMap::new();
    for k in 0..nf {
        for &c2 in &calls[k] {
            callers.entry(c2 as usize).or_default().push(k);
        }
        for &c2 in &tails[k] {
            callers.entry(c2 as usize).or_default().push(k);
        }
    }
    let mut cur: HashMap<usize, String> = HashMap::new();
    for _it in 0..6 {
        let mut changed = 0;
        for &k in &pending {
            if cur.contains_key(&k) {
                continue;
            }
            let (prev, nxt) = cand_of[&k];
            let cands: HashSet<String> = [prev, nxt].iter().flatten().map(|&x| label[x].as_ref().unwrap().cls.clone()).collect();
            let mut vote = OC::default();
            let mut neigh: Vec<usize> = calls[k].iter().map(|&x| x as usize).collect();
            neigh.extend(tails[k].iter().map(|&x| x as usize));
            if let Some(c) = callers.get(&k) {
                neigh.extend(c.iter().copied());
            }
            for c2 in neigh {
                let lc: Option<String> = match &fin[c2] {
                    Some(x) => Some(x.cls.clone()),
                    None => cur.get(&c2).cloned(),
                };
                if let Some(lc) = lc {
                    if cands.contains(&lc) {
                        vote.add(&lc, 1);
                    }
                }
            }
            let mc = vote.most_common(2);
            if vote.keys.len() == 1 || (vote.keys.len() == 2 && mc[0].1 >= 2 * mc[1].1) {
                cur.insert(k, mc[0].0.clone());
                changed += 1;
            }
        }
        if changed == 0 {
            break;
        }
    }
    for &k in &pending {
        let (prev, nxt) = cand_of[&k];
        if let Some(c) = cur.get(&k) {
            let use_ = if prev.is_some() && label[prev.unwrap()].as_ref().unwrap().cls == *c { prev.unwrap() } else { nxt.unwrap() };
            fin[k] = Some(lab(c, &label[use_].as_ref().unwrap().sub, "D", "boundary_callgraph"));
        } else {
            let dp = prev.map(|p| (k - p) as u64).unwrap_or(1 << 60);
            let dn = nxt.map(|n| (n - k) as u64).unwrap_or(1 << 60);
            let use_ = if dp <= dn { prev.unwrap() } else { nxt.unwrap() };
            let lu = label[use_].as_ref().unwrap();
            fin[k] = Some(lab(&lu.cls, &lu.sub, "D", "boundary_nearest"));
        }
        res_d += 1;
    }
    let label: Vec<Lab> = fin.into_iter().map(|x| x.unwrap()).collect();

    // outputs
    std::fs::create_dir_all(&outdir).unwrap();
    let mut counts = OC::default();
    let mut sizes = OC::default();
    let mut conf_counts: HashMap<String, OC> = HashMap::new();
    let mut tsv = String::from("rva\tend_rva\tsize\thas_fde\thas_lsda\tclass\tsubclass\tconf\tevidence\tname\n");
    for (k, fu) in funcs.iter().enumerate() {
        let lb = &label[k];
        let _ = writeln!(tsv, "{:#x}\t{:#x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", fu[0], fu[1], fu[1] - fu[0], fu[2], fu[3], lb.cls, lb.sub, lb.conf, lb.ev, names[k].as_deref().unwrap_or(""));
        counts.add(&lb.cls, 1);
        sizes.add(&lb.cls, (fu[1] - fu[0]) as i64);
        conf_counts.entry(lb.cls.clone()).or_default().add(&lb.conf, 1);
    }
    std::fs::write(format!("{}/functions.tsv", outdir), tsv).unwrap();
    let mut classes = Map::new();
    for c in CLASSES {
        if counts.get(c) != 0 {
            let cc = &conf_counts[c];
            let mut bc = Map::new();
            for (k, v) in cc.keys.iter().zip(&cc.vals) {
                bc.insert(k.clone(), json!(v));
            }
            classes.insert(c.to_string(), json!({"functions": counts.get(c), "bytes": sizes.get(c), "by_conf": Value::Object(bc)}));
        }
    }
    let mut miss = Map::new();
    for (k, v) in missing.keys.iter().zip(&missing.vals) {
        miss.insert(k.clone(), json!(v));
    }
    let mut sub_by_class: Vec<(String, OC)> = Vec::new();
    for lb in &label {
        if !sub_by_class.iter().any(|(c, _)| *c == lb.cls) {
            sub_by_class.push((lb.cls.clone(), OC::default()));
        }
        sub_by_class.iter_mut().find(|(c, _)| *c == lb.cls).unwrap().1.add(&lb.sub, 1);
    }
    let mut subc = Map::new();
    for (c, oc) in &sub_by_class {
        let mut mm = Map::new();
        for (k, v) in oc.most_common(80) {
            mm.insert(k, json!(v));
        }
        subc.insert(c.clone(), Value::Object(mm));
    }
    let summary = json!({
        "total_functions": nf,
        "fde_functions": funcs.iter().filter(|x| x[2] != 0).count(),
        "fde_less_functions": funcs.iter().filter(|x| x[2] == 0).count(),
        "classes": Value::Object(classes.clone()),
        "missing_anchor_targets": Value::Object(miss.clone()),
        "sub_counts": Value::Object(subc),
        "inferred": {"C": res_c, "D": res_d, "U": res_u},
    });
    let mut buf = Vec::new();
    {
        use serde::Serialize;
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, serde_json::ser::PrettyFormatter::with_indent(b" "));
        summary.serialize(&mut ser).unwrap();
    }
    std::fs::write(format!("{}/origin_summary.json", outdir), buf).unwrap();
    let mut gn = String::from("rva\tsize\tclass\tname\tcomment\n");
    let mut gc = String::from("rva\tsize\tclass\tconf\n");
    for (k, fu) in funcs.iter().enumerate() {
        match &names[k] {
            Some(n) if !n.is_empty() => {
                let _ = writeln!(gn, "{:#x}\t{}\t{}\t{}\t{}", fu[0], fu[1] - fu[0], label[k].cls, n, comments.get(&k).map(|s| s.replace('\t', " ")).unwrap_or_default());
            }
            _ => {
                let _ = writeln!(gc, "{:#x}\t{}\t{}\t{}", fu[0], fu[1] - fu[0], label[k].cls, label[k].conf);
            }
        }
    }
    std::fs::write(format!("{}/ghidra_names.tsv", outdir), gn).unwrap();
    std::fs::write(format!("{}/ghidra_classes.tsv", outdir), gc).unwrap();
    let mut imp = String::from("slot_rva\tsymbol\n");
    for (slot, sym) in &f.got_map {
        let _ = writeln!(imp, "{:#x}\t{}", slot, sym);
    }
    std::fs::write(format!("{}/imports.tsv", outdir), imp).unwrap();
    let mut fan: HashMap<usize, i64> = HashMap::new();
    let mut fan_order: Vec<usize> = Vec::new();
    for k in 0..nf {
        for &c2 in &calls[k] {
            let e = fan.entry(c2 as usize).or_insert_with(|| {
                fan_order.push(c2 as usize);
                0
            });
            *e += 1;
        }
    }
    let mut ranked: Vec<(usize, i64)> = fan_order.iter().map(|&c| (c, fan[&c])).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    ranked.truncate(300);
    let mut hot = String::from("rva\tsize\tclass\tdistinct_callers\tname\tfirst_string\n");
    for (c2, n) in ranked {
        let fs = if strs[c2].is_empty() { String::new() } else { first_chars(strings[&strs[c2][0]], 60).replace(['\t', '\n'], " ") };
        let _ = writeln!(hot, "{:#x}\t{}\t{}\t{}\t{}\t{}", funcs[c2][0], funcs[c2][1] - funcs[c2][0], label[c2].cls, n, names[c2].as_deref().unwrap_or(""), fs);
    }
    std::fs::write(format!("{}/hot_callees.tsv", outdir), hot).unwrap();
    println!("done {:.1}s", t0.elapsed().as_secs_f64());
    let mut cl = Map::new();
    for (c, v) in &classes {
        cl.insert(c.clone(), v["functions"].clone());
    }
    println!("{}", serde_json::to_string_pretty(&Value::Object(cl)).unwrap());
    println!("{{'C': {}, 'D': {}, 'U': {}}} {}", res_c, res_d, res_u, serde_json::to_string(&Value::Object(miss)).unwrap());
}
