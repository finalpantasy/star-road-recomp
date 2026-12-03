//! Function lifter: decode -> IR ops -> C (port of the Lifter class of tools/lifter/lift.py).
use crate::eh::{EhInfo, LsdaCache, Site};
use crate::fields::{F, I};
use crate::insn::{bit_v, bit_x, decode_range, emit_op, mask_ret, Insn, DIRTY_SP, MASK_ALL};
use crate::jt::{self, Jt};
use crate::lower::{self, is_control};
use crate::ops;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// The loaded module image (shared by every worker).
pub struct Img {
    pub name: String,
    pub base: u64,
    pub words: Vec<u32>,
    pub img: Vec<u8>,
    pub eh: Option<EhInfo>,
    pub redirect: HashMap<u64, String>,
}

/// An image plus the per-pass function start tables.
pub struct Mod {
    pub img: Arc<Img>,
    pub starts: HashSet<u64>,
    pub ends: HashMap<u64, u64>,
    pub polls: bool,
}

impl Mod {
    pub fn rd_mem(&self, addr: u64, n: usize) -> Option<I> {
        let base = self.img.base;
        if addr < base {
            return None;
        }
        let o = (addr - base) as usize;
        if o + n > self.img.img.len() {
            return None;
        }
        let mut v: u128 = 0;
        for (i, b) in self.img.img[o..o + n].iter().enumerate() {
            v |= (*b as u128) << (8 * i);
        }
        Some(v as I)
    }
}

#[derive(Debug)]
pub enum LiftErr {
    Unlifted(String),
    Error(String),
}

#[derive(Default, Clone, Debug)]
pub struct Info {
    pub insns: i64,
    pub calls: i64,
    pub tail: i64,
    pub mid: i64,
    pub jt: i64,
    pub jt_unresolved: i64,
    pub br_tail_ptr: i64,
    pub eh_sites: i64,
    pub eh_pads: i64,
    pub eh_pads_out: i64,
    pub eh_nosite: i64,
    pub polls: i64,
    pub redirects: i64,
    pub mid_t: BTreeSet<u64>,
}

pub fn fname(a: u64) -> String {
    format!("f_{:x}", a)
}

pub struct Lifter<'a> {
    pub m: &'a Mod,
    summ_cache: HashMap<u64, Option<u64>>,
    lsda_cache: LsdaCache,
    live: HashMap<u64, u64>,
    vs: HashSet<u32>,
    sites: HashMap<u64, Site>,
    poll_live_env: bool,
}

fn flush_lines(dirty: u64, mask: u64) -> Vec<String> {
    let mut out = Vec::new();
    let m = dirty & mask;
    for n in 0..31u32 {
        if m & bit_x(n) != 0 {
            out.push(format!("c->x[{}] = x{};", n, n));
        }
    }
    if m & (1u64 << DIRTY_SP) != 0 {
        out.push("c->x[31] = sp;".to_string());
    }
    for n in 0..32u32 {
        if m & bit_v(n) != 0 {
            out.push(format!("c->v[{}] = v{};", n, n));
        }
    }
    out
}

fn opt_u(v: I) -> u32 {
    v as u32
}

impl<'a> Lifter<'a> {
    pub fn new(m: &'a Mod) -> Lifter<'a> {
        let poll_live_env = std::env::var("SMRPG_POLL_LIVE").map(|v| v != "0").unwrap_or(true);
        Lifter { m, summ_cache: HashMap::new(), lsda_cache: HashMap::new(), live: HashMap::new(), vs: HashSet::new(), sites: HashMap::new(), poll_live_env }
    }

    /// Registers written by a small leaf-like callee (outlined helper detection), else None for standard.
    pub fn callee_writes(&mut self, addr: u64) -> Option<u64> {
        if let Some(r) = self.summ_cache.get(&addr) {
            return *r;
        }
        let mut res = None;
        let m = self.m;
        if let Some(&end) = m.ends.get(&addr) {
            if end != 0 && end - addr <= 160 {
                let insns = decode_range(&m.img.words, m.img.base, addr, end);
                let mut w: Option<u64> = Some(0);
                let mut frame = false;
                for ins in &insns {
                    let nm = match ins.nm {
                        None => {
                            w = None;
                            break;
                        }
                        Some(n) => n,
                    };
                    if is_control(nm) {
                        continue;
                    }
                    if matches!(nm, "stp_wb" | "st_wb" | "addsub_imm") && ins.f.opt("rn") == Some(31) {
                        frame = true;
                    }
                    if let Some((_, wr)) = ins.rw {
                        w = Some(w.unwrap() | wr);
                    }
                }
                if let Some(w) = w {
                    if !frame {
                        let mut mask = 0u64;
                        for i in 2..19 {
                            mask |= bit_x(i);
                        }
                        for i in 4..32 {
                            mask |= bit_v(i);
                        }
                        let extra = w & mask;
                        if extra != 0 {
                            res = Some(extra | bit_x(0) | bit_x(1));
                        }
                    }
                }
            }
        }
        self.summ_cache.insert(addr, res);
        res
    }

    /// Lift [start, end) as one function entered at `entry`.
    pub fn lift(&mut self, start: u64, end: u64, entry: u64) -> Result<(String, Info), LiftErr> {
        let m = self.m;
        let imgm = &*m.img;
        let insns = decode_range(&imgm.words, imgm.base, start, end);
        let mut info = Info { insns: insns.len() as i64, ..Default::default() };
        let pos: HashMap<u64, usize> = insns.iter().enumerate().map(|(i, x)| (x.a, i)).collect();
        // exception call sites
        let mut sites: HashMap<u64, Site> = HashMap::new();
        if let Some(eh) = &imgm.eh {
            for ins in &insns {
                if matches!(ins.nm, Some("bl") | Some("blr")) {
                    let s = eh.site(&imgm.img, &mut self.lsda_cache, ins.a + 4).map_err(LiftErr::Error)?;
                    if s.0 != 0 {
                        sites.insert(ins.a, s);
                    }
                }
            }
        }
        let site_pads: HashMap<u64, u64> = sites.iter().filter(|(_, s)| s.0 == 1 && start <= s.1 && s.1 < end).map(|(a, s)| (*a, s.1)).collect();
        let mut jump_entries: HashSet<u64> = HashSet::new();
        jump_entries.insert(entry);
        jump_entries.extend(site_pads.values().copied());
        let text_range = (imgm.base, imgm.base + imgm.words.len() as u64 * 4);

        let valid_target = |t: u64| -> bool {
            if let Some(&i) = pos.get(&t) {
                return insns[i].nm.is_some();
            }
            let w = imgm.words[((t as i128 - imgm.base as i128).div_euclid(4)) as usize];
            lower::decode_any(w, t).is_ok()
        };
        let rd_mem = |addr: u64, n: usize| m.rd_mem(addr, n);

        let has_pad = sites.values().any(|s| s.0 == 1);
        info.eh_sites = sites.len() as i64;
        info.eh_pads = sites.values().filter(|s| s.0 == 1).count() as i64;
        info.eh_pads_out = sites.values().filter(|s| s.0 == 1 && !(start <= s.1 && s.1 < end)).count() as i64;
        info.eh_nosite = sites.values().filter(|s| s.0 == 3).count() as i64;
        self.sites = sites;

        let mut df_banned: HashSet<u64> = HashSet::new();
        let mut preds: Option<HashMap<u64, Vec<u64>>> = None;
        let mut leaders: HashSet<u64>;
        let mut jtm: HashMap<u64, Jt>;
        let mut reach: HashSet<u64>;
        let mut bad: Option<(u64, String)>;
        loop {
            leaders = HashSet::new();
            leaders.insert(entry);
            info.jt_unresolved = 0;
            info.br_tail_ptr = 0;
            let mut df_vis: HashMap<u64, HashSet<u64>> = HashMap::new();
            let mut df_orph: HashMap<u64, HashSet<u64>> = HashMap::new();
            let mut pad_roots: HashSet<u64> = HashSet::new();
            jtm = HashMap::new();
            bad = None;
            let mut work: Vec<u64> = vec![entry];
            let mut seen: HashSet<u64> = HashSet::new();
            reach = HashSet::new();
            loop {
                while let Some(w0) = work.pop() {
                    let mut a = w0;
                    while start <= a && a < end && !seen.contains(&a) {
                        seen.insert(a);
                        let i = pos[&a];
                        let ins = &insns[i];
                        let nm = match ins.nm {
                            None => {
                                if bad.is_none() {
                                    bad = Some((a, ins.why.clone()));
                                }
                                break;
                            }
                            Some(n) => n,
                        };
                        let f = &ins.f;
                        reach.insert(a);
                        let nxt = a + 4;
                        if nm == "b" {
                            let t = f.t("target");
                            if start <= t && t < end {
                                leaders.insert(t);
                                work.push(t);
                            }
                            break;
                        }
                        if matches!(nm, "bcond" | "cbz" | "tbz") {
                            let t = f.t("target");
                            if start <= t && t < end {
                                leaders.insert(t);
                                work.push(t);
                            }
                            leaders.insert(nxt);
                        } else if nm == "br" {
                            let mut r = jt::match_jump_table(&insns, i, imgm.base, &rd_mem, (start, end), Some(text_range.1));
                            if r.is_none() {
                                r = jt::match_split_jump_table(&insns, i, &rd_mem, text_range, &jump_entries, &valid_target);
                            }
                            if r.is_none() {
                                r = jt::match_compact_jump_table(&insns, i, &rd_mem, (start, end), &jump_entries, &valid_target);
                            }
                            if r.is_none() && !df_banned.contains(&a) {
                                if preds.is_none() {
                                    preds = Some(jt::cfg_preds(&insns, &pos));
                                }
                                if let Some(d) = jt::match_compact_dataflow(&insns, &pos, preds.as_ref().unwrap(), i, &rd_mem, (start, end), &jump_entries, &valid_target) {
                                    r = Some(d.result);
                                    df_vis.insert(a, d.visited);
                                    df_orph.insert(a, d.orphans);
                                }
                            }
                            if let Some(r) = r {
                                for &t in &r.2 {
                                    if start <= t && t < end {
                                        leaders.insert(t);
                                        work.push(t);
                                    }
                                }
                                jtm.insert(a, r);
                            } else {
                                let mut org: Option<&'static str> = None;
                                let mut k = i as isize - 1;
                                while k > (i as isize - 30).max(-1) {
                                    let i2 = &insns[k as usize];
                                    k -= 1;
                                    let nm2 = match i2.nm {
                                        None => continue,
                                        Some(n) => n,
                                    };
                                    if let Some((_, w)) = i2.rw {
                                        if w & (1u64 << f.u("rn")) != 0 {
                                            org = Some(nm2);
                                            break;
                                        }
                                    }
                                }
                                if matches!(org, Some("addsub_reg") | Some("addsub_ext")) {
                                    info.jt_unresolved += 1;
                                } else {
                                    info.br_tail_ptr += 1;
                                }
                            }
                            break;
                        } else if nm == "ret" || nm == "brk" {
                            break;
                        }
                        a = nxt;
                    }
                }
                let mut new: Vec<u64> = site_pads.iter().filter(|(a, p)| reach.contains(a) && !pad_roots.contains(p)).map(|(_, p)| *p).collect();
                new.sort_unstable();
                new.dedup();
                if new.is_empty() {
                    break;
                }
                pad_roots.extend(new.iter().copied());
                leaders.extend(new.iter().copied());
                work.extend(new.iter().copied());
            }
            // a path through an address that another table can jump to is incomplete: drop that table and redo
            let mut bad_df: Vec<u64> = Vec::new();
            for (a, vis) in &df_vis {
                if !jtm.contains_key(a) {
                    continue;
                }
                let mut un: HashSet<u64> = vis.clone();
                un.extend(df_orph[a].iter().copied());
                let hit = jtm.iter().any(|(a2, r)| a2 != a && r.2.iter().any(|t| un.contains(t)));
                if hit {
                    bad_df.push(*a);
                }
            }
            if bad_df.is_empty() {
                break;
            }
            df_banned.extend(bad_df);
        }
        if let Some((a, why)) = bad {
            let msg = format!("{:x}: {}", a, why);
            return Err(LiftErr::Unlifted(msg));
        }
        // ---- basic-block dirty-register dataflow (forward, union at joins)
        let order: Vec<u64> = insns.iter().map(|x| x.a).filter(|a| reach.contains(a)).collect();
        let mut din: HashMap<u64, u64> = leaders.iter().map(|&a| (a, 0)).collect();
        din.insert(entry, 0);
        let (mut used_r, mut used_w) = (0u64, 0u64);
        let mut flags_used = false;
        for &a in &order {
            let ins = &insns[pos[&a]];
            let nm = ins.nm.unwrap();
            let f = &ins.f;
            if is_control(nm) {
                if matches!(nm, "cbz" | "tbz") && f.get("rt") != 31 {
                    used_r |= bit_x(f.u("rt"));
                }
                if matches!(nm, "br" | "blr" | "ret") && f.get("rn") != 31 {
                    used_r |= bit_x(f.u("rn"));
                }
                if nm == "bcond" {
                    flags_used = true;
                }
                continue;
            }
            let (r, w) = ins.rw.unwrap();
            used_r |= r;
            used_w |= w;
            let def = ops::lookup(nm);
            if def.fr || def.fw {
                flags_used = true;
            }
        }
        let mut changed = true;
        let mut iterations = 0;
        while changed && iterations < 8 {
            changed = false;
            iterations += 1;
            let mut dirty = 0u64;
            for &a in &order {
                if leaders.contains(&a) {
                    let da = din[&a];
                    let nd = if reach.contains(&(a.wrapping_sub(4))) && !matches!(insns[pos[&(a - 4)]].nm, Some("b") | Some("br") | Some("ret")) {
                        da | dirty
                    } else {
                        da
                    };
                    if nd != da {
                        din.insert(a, nd);
                        changed = true;
                    }
                    dirty = din[&a];
                } else if !reach.contains(&(a.wrapping_sub(4))) {
                    dirty = din.get(&a).copied().unwrap_or(0);
                }
                let ins = &insns[pos[&a]];
                let nm = ins.nm.unwrap();
                let f = &ins.f;
                if is_control(nm) {
                    if matches!(nm, "b" | "bcond" | "cbz" | "tbz") {
                        let t = f.t("target");
                        if start <= t && t < end && leaders.contains(&t) {
                            let dt = din[&t];
                            if (dt | dirty) != dt {
                                din.insert(t, dt | dirty);
                                changed = true;
                            }
                        }
                        if nm == "b" {
                            dirty = 0;
                        }
                    } else if nm == "br" {
                        if let Some(r) = jtm.get(&a) {
                            for t in &r.2 {
                                if let Some(&dt) = din.get(t) {
                                    if (dt | dirty) != dt {
                                        din.insert(*t, dt | dirty);
                                        changed = true;
                                    }
                                }
                            }
                        }
                        dirty = 0;
                    } else if matches!(nm, "bl" | "blr" | "svc" | "brk" | "ret") {
                        dirty = 0;
                    }
                    continue;
                }
                dirty |= ins.rw.unwrap().1;
            }
        }
        let live_on = m.polls && self.poll_live_env;
        self.live = if live_on { self.poll_liveness(&order, &insns, &pos, &reach, start, end, &jtm) } else { HashMap::new() };
        // ---- emit
        let mut l: Vec<String> = Vec::new();
        let has_call = insns.iter().any(|x| matches!(x.nm, Some("bl") | Some("blr")));
        let used = used_r | used_w;
        let xs: Vec<u32> = (0..31u32).filter(|&n| used & bit_x(n) != 0 || (n == 30 && has_call) || (has_pad && (19..=29).contains(&n))).collect();
        let xs_set: HashSet<u32> = xs.iter().copied().collect();
        self.vs = (0..32u32).filter(|&n| used & bit_v(n) != 0 || (has_pad && (8..=15).contains(&n))).collect();
        l.push(format!("void {}(Ctx *restrict c) {{", fname(entry)));
        if !xs.is_empty() {
            l.push(format!("  u64 {};", xs.iter().map(|n| format!("x{}", n)).collect::<Vec<_>>().join(", ")));
        }
        l.push("  u64 x31 = 0, sp = c->x[31];".to_string());
        let mut vs: Vec<u32> = self.vs.iter().copied().collect();
        vs.sort_unstable();
        if !vs.is_empty() {
            l.push(format!("  v128 {};", vs.iter().map(|n| format!("v{}", n)).collect::<Vec<_>>().join(", ")));
        }
        if flags_used {
            l.push("  u8 fl[4] = {0, 0, 0, 0};".to_string());
        }
        for &n in &xs {
            l.push(format!("  x{} = c->x[{}];", n, n));
        }
        for &n in &vs {
            l.push(format!("  v{} = c->v[{}];", n, n));
        }
        let top = order[0] == entry;
        if top {
            l.push(format!("L_{:x}:;", entry));
        } else {
            l.push(format!("goto L_{:x};", entry));
        }
        let mut dirty = 0u64;
        for &a in &order {
            let ins = &insns[pos[&a]];
            let nm = ins.nm.unwrap();
            if leaders.contains(&a) && !(top && a == entry) {
                l.push(format!("L_{:x}:;", a));
                dirty = din[&a];
            } else if !reach.contains(&a.wrapping_sub(4)) && !(top && a == entry) {
                dirty = din.get(&a).copied().unwrap_or(dirty);
            }
            if is_control(nm) {
                dirty = self.emit_control(&mut l, a, nm, &ins.f, start, end, &jtm, dirty, &mut info, &xs_set)?;
                continue;
            }
            l.push(format!("  {}", emit_op(nm, &ins.f)));
            dirty |= ins.rw.unwrap().1;
        }
        l.push("}".to_string());
        info.jt = jtm.len() as i64;
        Ok((l.join("\n"), info))
    }

    #[allow(clippy::too_many_arguments)]
    fn poll_liveness(&self, order: &[u64], insns: &[Insn], pos: &HashMap<u64, usize>, reach: &HashSet<u64>, start: u64, end: u64, jt: &HashMap<u64, Jt>) -> HashMap<u64, u64> {
        let mut back: Vec<u64> = Vec::new();
        for &a in order {
            let ins = &insns[pos[&a]];
            let nm = ins.nm.unwrap();
            if matches!(nm, "b" | "bcond" | "cbz" | "tbz") && start <= ins.f.t("target") && ins.f.t("target") <= a {
                back.push(a);
            } else if nm == "br" {
                if let Some(r) = jt.get(&a) {
                    if r.2.iter().any(|&t| start <= t && t <= a) {
                        back.push(a);
                    }
                }
            }
        }
        if back.is_empty() {
            return HashMap::new();
        }
        let all = MASK_ALL;
        let mut live: HashMap<u64, u64> = HashMap::new();
        let mut changed = true;
        while changed {
            changed = false;
            for &a in order.iter().rev() {
                let ins = &insns[pos[&a]];
                let nm = ins.nm.unwrap();
                let f = &ins.f;
                let nxt = if reach.contains(&(a + 4)) && a + 4 < end { live.get(&(a + 4)).copied().unwrap_or(0) } else { all };
                let v: u64;
                if is_control(nm) {
                    if matches!(nm, "b" | "bcond" | "cbz" | "tbz") {
                        let t = f.t("target");
                        let lt = if start <= t && t < end { live.get(&t).copied().unwrap_or(0) } else { all };
                        let mut vv = if nm == "b" { lt } else { lt | nxt };
                        if matches!(nm, "cbz" | "tbz") && f.get("rt") != 31 {
                            vv |= bit_x(f.u("rt"));
                        }
                        v = vv;
                    } else if nm == "br" && jt.contains_key(&a) {
                        let r = &jt[&a];
                        let mut vv = if r.0 != 31 { bit_x(r.0) } else { 0 };
                        for &t in &r.2 {
                            vv |= if start <= t && t < end { live.get(&t).copied().unwrap_or(0) } else { all };
                        }
                        v = vv;
                    } else {
                        v = all;
                    }
                } else {
                    let (r, w) = ins.rw.unwrap();
                    v = r | (nxt & !w);
                }
                let old = live.get(&a).copied().unwrap_or(0);
                if v | old != old {
                    live.insert(a, v | old);
                    changed = true;
                }
            }
        }
        back.iter().map(|&a| (a, live.get(&a).copied().unwrap_or(all))).collect()
    }

    fn poll_lines(&self, a: u64, dirty: u64) -> Vec<String> {
        if !self.m.polls {
            return Vec::new();
        }
        let live = self.live.get(&a).copied().unwrap_or(MASK_ALL) | (1u64 << DIRTY_SP);
        let mut fl = flush_lines(dirty & live, MASK_ALL).join(" ");
        let dead = dirty & !live;
        let mut z: Vec<String> = Vec::new();
        for n in 0..31u32 {
            if dead & bit_x(n) != 0 {
                z.push(format!("c->x[{}] = 0;", n));
            }
        }
        for n in 0..32u32 {
            if dead & bit_v(n) != 0 {
                z.push(format!("c->v[{}] = (v128){{0, 0}};", n));
            }
        }
        if !z.is_empty() {
            fl = format!("{}{}", if fl.is_empty() { String::new() } else { format!("{} ", fl) }, z.join(" "));
        }
        let pre = if fl.is_empty() { String::new() } else { format!("{} ", fl) };
        vec![format!("if (__builtin_expect(g_gc_pending != 0, 0)) {{ {} c->pc = 0x{:x}ull; gc_poll(c); }}", pre, a)]
    }

    fn exc_lines(&self, a: u64, start: u64, end: u64, xs_set: &HashSet<u32>) -> Vec<String> {
        let s = match self.sites.get(&a) {
            Some(s) if !matches!(s.0, 0 | 2) => *s,
            _ => return vec!["if (__builtin_expect(c->exc != 0, 0)) return;".to_string()],
        };
        if s.0 == 3 {
            return vec![format!("if (__builtin_expect(c->exc != 0, 0)) {{ eh_no_site(c, 0x{:x}ull); return; }}", a)];
        }
        let (_k, pad, lsda, action) = s;
        let mut out = vec![
            "if (__builtin_expect(c->exc != 0, 0)) {".to_string(),
            format!("  if (!eh_land(c, 0x{:x}ull, 0x{:x}ull)) return;", lsda, action),
        ];
        let mut restore: Vec<String> = (19..30u32).filter(|n| xs_set.contains(n)).map(|n| format!("c->x[{}] = x{};", n, n)).collect();
        restore.push("c->x[31] = sp;".to_string());
        restore.extend((8..16u32).filter(|n| self.vs.contains(n)).map(|n| format!("c->v[{}] = v{};", n, n)));
        out.push(format!("  {}", restore.join(" ")));
        if start <= pad && pad < end {
            let ld: Vec<String> = [0u32, 1].iter().filter(|n| xs_set.contains(n)).map(|n| format!("x{} = c->x[{}];", n, n)).collect();
            if !ld.is_empty() {
                out.push(format!("  {}", ld.join(" ")));
            }
            out.push(format!("  goto L_{:x};", pad));
        } else {
            out.push(format!("  c->pc = 0x{:x}ull; __attribute__((musttail)) return rt_dispatch(c);", pad));
        }
        out.push("}".to_string());
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_control(
        &mut self,
        l: &mut Vec<String>,
        a: u64,
        nm: &str,
        f: &F,
        start: u64,
        end: u64,
        jt: &HashMap<u64, Jt>,
        dirty: u64,
        info: &mut Info,
        xs_set: &HashSet<u32>,
    ) -> Result<u64, LiftErr> {
        let m = self.m;
        let reload_after = |s: &Self, callee_w: Option<u64>| -> Vec<String> {
            let mut outl = Vec::new();
            let mut xs: Vec<u32> = vec![0, 1];
            if let Some(cw) = callee_w {
                if cw != 0 {
                    xs.extend((2..19u32).filter(|&n| cw & bit_x(n) != 0));
                }
            }
            for n in xs {
                if xs_set.contains(&n) {
                    outl.push(format!("x{} = c->x[{}];", n, n));
                }
            }
            let mut vv: Vec<u32> = vec![0, 1, 2, 3];
            if let Some(cw) = callee_w {
                if cw != 0 {
                    vv.extend((4..32u32).filter(|&n| cw & bit_v(n) != 0));
                }
            }
            for n in vv {
                if s.vs.contains(&n) {
                    outl.push(format!("v{} = c->v[{}];", n, n));
                }
            }
            outl
        };
        if matches!(nm, "b" | "bcond" | "cbz" | "tbz") {
            let t = f.t("target");
            let cond: Option<String> = match nm {
                "b" => None,
                "bcond" => Some(format!("ir_cond(fl, {})", f.get("cond"))),
                "cbz" => {
                    let reg = if f.get("rt") != 31 { format!("x{}", f.get("rt")) } else { "x31".to_string() };
                    let v = if f.get("sf") != 0 { reg } else { format!("(u32){}", reg) };
                    Some(format!("{} {} 0", v, if f.get("nz") != 0 { "!=" } else { "==" }))
                }
                _ => {
                    let reg = if f.get("rt") != 31 { format!("x{}", f.get("rt")) } else { "x31".to_string() };
                    Some(format!("(({} >> {}) & 1) {} 0", reg, f.get("bit"), if f.get("nz") != 0 { "!=" } else { "==" }))
                }
            };
            if start <= t && t < end {
                if t <= a {
                    info.polls += 1;
                    for ln in self.poll_lines(a, dirty) {
                        l.push(format!("  {}", ln));
                    }
                }
                match &cond {
                    None => l.push(format!("  goto L_{:x};", t)),
                    Some(c) => l.push(format!("  if ({}) goto L_{:x};", c, t)),
                }
                return Ok(if cond.is_none() { 0 } else { dirty });
            }
            info.tail += 1;
            let mut body: Vec<String> = flush_lines(dirty, MASK_ALL);
            if m.img.redirect.contains_key(&t) {
                info.redirects += 1;
                body.push(format!("c->pc = 0x{:x}ull; __attribute__((musttail)) return rt_dispatch(c);", t));
            } else if m.starts.contains(&t) {
                body.push(format!("__attribute__((musttail)) return {}(c);", fname(t)));
            } else {
                info.mid += 1;
                info.mid_t.insert(t);
                body.push(format!("c->pc = 0x{:x}ull; __attribute__((musttail)) return rt_dispatch(c);", t));
            }
            match cond {
                None => {
                    for ln in body {
                        l.push(format!("  {}", ln));
                    }
                    return Ok(0);
                }
                Some(c) => {
                    l.push(format!("  if ({}) {{", c));
                    for ln in body {
                        l.push(format!("    {}", ln));
                    }
                    l.push("  }".to_string());
                    return Ok(dirty);
                }
            }
        }
        if nm == "bl" {
            let t = f.t("target");
            info.calls += 1;
            l.push(format!("  x30 = 0x{:x}ull;", a + 4));
            let d = dirty | bit_x(30);
            for ln in flush_lines(d, MASK_ALL) {
                l.push(format!("  {}", ln));
            }
            let is_redirect = m.img.redirect.contains_key(&t);
            let cw = if m.starts.contains(&t) && !is_redirect { self.callee_writes(t) } else { None };
            if is_redirect {
                info.redirects += 1;
                l.push(format!("  rt_icall(c, 0x{:x}ull);", t));
            } else if m.starts.contains(&t) {
                l.push(format!("  {}(c);", fname(t)));
            } else {
                info.mid += 1;
                info.mid_t.insert(t);
                l.push(format!("  c->pc = 0x{:x}ull; rt_dispatch(c);", t));
            }
            for ln in self.exc_lines(a, start, end, xs_set) {
                l.push(format!("  {}", ln));
            }
            for ln in reload_after(self, cw) {
                l.push(format!("  {}", ln));
            }
            return Ok(0);
        }
        if nm == "blr" {
            info.calls += 1;
            l.push(format!("  {{ u64 _t = x{}; x30 = 0x{:x}ull;", f.get("rn"), a + 4));
            let d = dirty | bit_x(30);
            for ln in flush_lines(d, MASK_ALL) {
                l.push(format!("    {}", ln));
            }
            l.push("    rt_icall(c, _t); }".to_string());
            for ln in self.exc_lines(a, start, end, xs_set) {
                l.push(format!("  {}", ln));
            }
            for ln in reload_after(self, None) {
                l.push(format!("  {}", ln));
            }
            return Ok(0);
        }
        if nm == "ret" {
            for ln in flush_lines(dirty & !(1u64 << DIRTY_SP), mask_ret()) {
                l.push(format!("  {}", ln));
            }
            l.push("  c->x[31] = sp;".to_string());
            l.push("  return;".to_string());
            return Ok(0);
        }
        if nm == "br" {
            if let Some(r) = jt.get(&a) {
                let targets = &r.2;
                if targets.iter().any(|&t| start <= t && t <= a) {
                    info.polls += 1;
                    for ln in self.poll_lines(a, dirty) {
                        l.push(format!("  {}", ln));
                    }
                }
                let rn = f.get("rn");
                l.push(format!("  switch (x{}) {{", rn));
                let mut seen: HashSet<u64> = HashSet::new();
                for &t in targets {
                    if !seen.insert(t) {
                        continue;
                    }
                    if start <= t && t < end {
                        l.push(format!("  case 0x{:x}ull: goto L_{:x};", t, t));
                    } else {
                        if !m.starts.contains(&t) {
                            info.mid += 1;
                            info.mid_t.insert(t);
                        }
                        l.push(format!("  case 0x{:x}ull: c->pc = 0x{:x}ull; goto TAIL_PC_{:x};", t, t, a));
                    }
                }
                l.push(format!("  default: c->pc = x{}; goto TAIL_PC_{:x};", rn, a));
                l.push("  }".to_string());
                l.push(format!("  TAIL_PC_{:x}:;", a));
                for ln in flush_lines(dirty, MASK_ALL) {
                    l.push(format!("  {}", ln));
                }
                l.push("  __attribute__((musttail)) return rt_dispatch(c);".to_string());
                return Ok(0);
            }
            for ln in flush_lines(dirty, MASK_ALL) {
                l.push(format!("  {}", ln));
            }
            l.push(format!("  c->pc = x{}; __attribute__((musttail)) return rt_dispatch(c);", f.get("rn")));
            return Ok(0);
        }
        if nm == "svc" {
            for ln in flush_lines(dirty, MASK_ALL) {
                l.push(format!("  {}", ln));
            }
            l.push(format!("  c->pc = 0x{:x}ull; rt_svc(c, {});", a + 4, f.get("imm")));
            for n in 0..9u32 {
                if xs_set.contains(&n) {
                    l.push(format!("  x{} = c->x[{}];", n, n));
                }
            }
            return Ok(0);
        }
        if nm == "brk" {
            for ln in flush_lines(dirty, MASK_ALL) {
                l.push(format!("  {}", ln));
            }
            l.push(format!("  c->pc = 0x{:x}ull; rt_brk(c, {}); return;", a, f.get("imm")));
            return Ok(0);
        }
        let _ = opt_u;
        Err(LiftErr::Unlifted(format!("control {}", nm)))
    }
}
