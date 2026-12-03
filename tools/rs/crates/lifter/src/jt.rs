//! Jump table recovery (port of the match_* functions of tools/lifter/lift.py).
use crate::dec::{ones, sext};
use crate::fields::{F, I};
use crate::insn::{bit_x, op_regs, Insn};
use crate::lower::is_control;
use std::collections::{HashMap, HashSet};

pub type RdMem<'a> = &'a dyn Fn(u64, usize) -> Option<I>;
pub type Valid<'a> = &'a dyn Fn(u64) -> bool;
/// (index register, extension option, targets); the split and compact matchers return (0, 0, targets)
pub type Jt = (u32, u32, Vec<u64>);

#[allow(clippy::too_many_arguments)]
pub fn jump_table_targets(
    rd_mem: RdMem,
    table: u64,
    count: I,
    size: I,
    signed: I,
    d64: I,
    base: I,
    opt: I,
    shift: I,
) -> Option<Vec<u64>> {
    if !(0 < count && count <= 4096) {
        return None;
    }
    let mut targets = Vec::new();
    for i in 0..count {
        let raw = rd_mem((table as I + i * size) as u64, size as usize)?;
        let mut value = if signed != 0 { sext(raw, (size * 8) as u32) } else { raw };
        if d64 == 0 {
            value &= 0xFFFF_FFFF;
        }
        let width = (8 << (opt & 3)) as u32;
        value &= ones(width);
        if opt & 4 != 0 {
            value = sext(value, width);
        }
        targets.push((base + (value << shift)) as u64);
    }
    Some(targets)
}

fn boundaries_of(insns: &[Insn], entries: &HashSet<u64>) -> HashSet<u64> {
    let mut b: HashSet<u64> = entries.clone();
    for i in insns {
        if matches!(i.nm, Some("b") | Some("bcond") | Some("cbz") | Some("tbz")) {
            b.insert(i.f.t("target"));
        }
    }
    b
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum V {
    Input(u32),
    Write(usize),
    Write3(usize, u32),
    Const(I),
    Target(I, Box<V>, I, I),
    Indexed(I, I, I),
    Table(I, I, I, I, I),
}

fn vreg(regs: &HashMap<u32, V>, n: u32) -> V {
    regs.get(&n).cloned().unwrap_or(V::Input(n))
}

pub fn match_split_jump_table(
    insns: &[Insn],
    idx: usize,
    rd_mem: RdMem,
    text_range: (u64, u64),
    entries: &HashSet<u64>,
    valid_target: Valid,
) -> Option<Jt> {
    let lo = idx.saturating_sub(40);
    let br_addr = insns[idx].a;
    let br = &insns[idx].f;
    let boundaries = boundaries_of(insns, entries);
    if boundaries.contains(&br_addr) {
        return None;
    }
    let mut regs: HashMap<u32, V> = HashMap::new();
    let mut maxima: HashMap<(V, i32), I> = HashMap::new();
    let mut cmp: Option<(V, I, I)> = None;
    for k in lo..idx {
        let ins = &insns[k];
        let (a, nm, f) = (ins.a, ins.nm, &ins.f);
        if boundaries.contains(&a) {
            regs.clear();
            maxima.clear();
            cmp = None;
        }
        if nm == Some("bcond") && cmp.is_some() && matches!(f.get("cond"), 2 | 8) {
            let (obj, sf, imm) = cmp.clone().unwrap();
            let t = f.t("target");
            if !(a < t && t <= br_addr) {
                let maximum = imm - (f.get("cond") == 2) as I;
                if maximum >= 0 {
                    let key = (obj, sf as i32);
                    let cur = maxima.get(&key).copied().unwrap_or(maximum);
                    maxima.insert(key, cur.min(maximum));
                    cmp = None;
                    continue;
                }
            }
        }
        cmp = None;
        let nm = match nm {
            None => {
                regs.clear();
                maxima.clear();
                continue;
            }
            Some(n) if is_control(n) => {
                regs.clear();
                maxima.clear();
                continue;
            }
            Some(n) => n,
        };
        if nm == "addsubs_imm" && f.get("sub") != 0 && f.get("rd") == 31 && f.get("rn") != 31 {
            cmp = Some((vreg(&regs, f.u("rn")), f.get("sf"), f.get("imm")));
            continue;
        }
        let mut result = V::Write(k);
        let dest = f.opt("rd").unwrap_or_else(|| f.opt("rt").unwrap_or(31)) as u32;
        if nm == "movi" {
            result = V::Const(f.get("imm"));
        } else if nm == "log_reg" && f.get("opc") == 1 && f.get("rn") == 31 && f.get("neg") == 0 && f.get("amt") == 0 {
            let src = vreg(&regs, f.u("rm"));
            if f.get("sf") != 0 && f.get("rm") != 31 {
                result = src;
            } else if f.get("rm") != 31 && maxima.contains_key(&(src.clone(), 0)) {
                let v = maxima[&(src, 0)];
                maxima.insert((result.clone(), 1), v);
            }
        } else if nm == "log_imm" && f.get("opc") == 0 {
            maxima.insert((result.clone(), 1), f.get("imm"));
        } else if nm == "addsub_imm" && f.get("sf") != 0 && f.get("sub") == 0 && matches!(vreg(&regs, f.u("rn")), V::Const(_)) {
            if let V::Const(c) = vreg(&regs, f.u("rn")) {
                result = V::Const(((c + f.get("imm")) as u64) as I);
            }
        } else if (nm == "addsub_ext" || nm == "addsub_reg") && f.get("sf") != 0 && f.get("sub") == 0 && f.get("rm") != 31 {
            let (base, offset) = (vreg(&regs, f.u("rn")), vreg(&regs, f.u("rm")));
            if let V::Const(bc) = base {
                if nm == "addsub_ext" || f.get("shift") == 0 {
                    let opt = if nm == "addsub_ext" { f.get("option") } else { 3 };
                    if matches!(offset, V::Table(..)) && matches!(opt, 2 | 3 | 6 | 7) {
                        result = V::Target(bc, Box::new(offset), opt, f.get("amt"));
                    } else if matches!(opt, 2 | 3 | 6 | 7) {
                        let mut maximum = maxima.get(&(offset.clone(), 1)).copied();
                        if matches!(opt, 2 | 6) {
                            maximum = maxima.get(&(offset.clone(), 0)).copied().or(maximum);
                        }
                        if let Some(m) = maximum {
                            if (0..4096).contains(&m) {
                                result = V::Indexed(bc, m + 1, f.get("amt"));
                            }
                        }
                    }
                }
            }
        } else if nm == "ld" {
            if let V::Indexed(base, count, shift) = vreg(&regs, f.u("rn")) {
                if (1i128 << shift) == f.get("sz") {
                    result = V::Table(((base + f.get("imm")) as u64) as I, count, f.get("sz"), f.get("sgn"), f.get("d64"));
                }
            }
        }
        let written = op_regs(nm, f).map(|x| x.1).unwrap_or(0);
        for n in 0..31u32 {
            if written & bit_x(n) != 0 {
                regs.insert(n, if n == dest { result.clone() } else { V::Write3(k, n) });
            }
        }
    }
    let target = vreg(&regs, br.u("rn"));
    let (base, table, count, size, signed, d64, opt, shift) = match target {
        V::Target(base, off, opt, shift) => match *off {
            V::Table(table, count, size, signed, d64) => (base, table, count, size, signed, d64, opt, shift),
            _ => return None,
        },
        _ => return None,
    };
    let targets = jump_table_targets(rd_mem, table as u64, count, size, signed, d64, base, opt, shift)?;
    if targets.is_empty() || targets.iter().any(|&t| t & 3 != 0 || !(text_range.0 <= t && t < text_range.1) || !valid_target(t)) {
        return None;
    }
    Some((0, 0, targets))
}

// ----------------------------------------------------------------------------------------------- compact switch tables
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum E {
    O(u32),
    W(u64),
    Wn(u64, u32),
    C(I),
    Z(Box<E>),
    Lo(Box<E>),
    And(Box<E>, I),
    Ubx(Box<E>, I, I),
    Tab(I, I, I, I),
    Target(I, Box<E>, I),
    J(u64, u32),
}

fn lo32(e: &E) -> E {
    match e {
        E::Z(x) => (**x).clone(),
        E::C(c) => E::C(c & 0xFFFF_FFFF),
        _ => E::Lo(Box::new(e.clone())),
    }
}

fn bound_of(e: &E, m32: &HashMap<E, I>, m64: &HashMap<E, I>) -> Option<I> {
    match e {
        E::C(c) => Some(*c),
        E::Z(x) => bound32(x, m32),
        _ => m64.get(e).copied(),
    }
}

fn bound32(s: &E, m32: &HashMap<E, I>) -> Option<I> {
    let mut cands: Vec<I> = Vec::new();
    if let Some(v) = m32.get(s) {
        cands.push(*v);
    }
    match s {
        E::C(c) => cands.push(*c),
        E::And(inner, mask) => {
            cands.push(*mask);
            if let Some(i) = bound32(inner, m32) {
                cands.push(i);
            }
        }
        E::Ubx(inner, immr, mask) => {
            let i = bound32(inner, m32);
            cands.push(match i {
                None => *mask,
                Some(i) => (*mask).min(i >> *immr),
            });
        }
        _ => {}
    }
    cands.into_iter().min()
}

type Cmp = (E, I, I);

#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct CS {
    regs: HashMap<u32, E>,
    m32: HashMap<E, I>,
    m64: HashMap<E, I>,
    cmp: Option<Cmp>,
}

impl CS {
    fn reg(&self, n: u32) -> E {
        self.regs.get(&n).cloned().unwrap_or(E::O(n))
    }
}

fn cs_depth(e: &E) -> u32 {
    1 + match e {
        E::Z(x) | E::Lo(x) | E::And(x, _) | E::Ubx(x, _, _) | E::Target(_, x, _) => cs_depth(x),
        _ => 0,
    }
}

fn cs_join(x: &CS, y: &CS, whr: u64) -> CS {
    let mut regs = HashMap::new();
    let mut keys: HashSet<u32> = x.regs.keys().copied().collect();
    keys.extend(y.regs.keys().copied());
    for n in keys {
        let (vx, vy) = (x.reg(n), y.reg(n));
        regs.insert(n, if vx == vy { vx } else { E::J(whr, n) });
    }
    let m32 = x.m32.iter().filter_map(|(k, v)| y.m32.get(k).map(|w| (k.clone(), (*v).max(*w)))).collect();
    let m64 = x.m64.iter().filter_map(|(k, v)| y.m64.get(k).map(|w| (k.clone(), (*v).max(*w)))).collect();
    CS { regs, m32, m64, cmp: if x.cmp == y.cmp { x.cmp.clone() } else { None } }
}

/// Run one instruction on `st` in place; returns the compare that was pending when it ran.
fn cs_apply(st: &mut CS, a: u64, nm: Option<&'static str>, f: &F) -> Option<Cmp> {
    let prev = st.cmp.take();
    if matches!(nm, Some("b") | Some("bcond") | Some("cbz") | Some("tbz")) {
        return prev;
    }
    if matches!(nm, Some("bl") | Some("blr")) {
        for n in 0..31u32 {
            if !(19..=29).contains(&n) {
                st.regs.insert(n, E::Wn(a, n));
            }
        }
        return prev;
    }
    let nm = match nm {
        Some(n) if !is_control(n) => n,
        _ => {
            st.regs.clear();
            st.m32.clear();
            st.m64.clear();
            return prev;
        }
    };
    if nm == "addsubs_imm" && f.get("sub") != 0 && f.get("rd") == 31 && f.get("rn") != 31 {
        st.cmp = Some((st.reg(f.u("rn")), f.get("sf"), f.get("imm")));
        return prev;
    }
    if nm == "ccmp_imm" && f.get("sub") != 0 && f.get("rn") != 31 && f.get("cond") == 1 && (f.get("nzcv") & 6) == 2 {
        st.cmp = Some((st.reg(f.u("rn")), f.get("sf"), f.get("imm")));
        return prev;
    }
    let mut result = E::W(a);
    let dest = f.opt("rd").unwrap_or_else(|| f.opt("rt").unwrap_or(31)) as u32;
    if nm == "movi" {
        result = E::C(f.get("imm"));
    } else if nm == "log_reg" && f.get("opc") == 1 && f.get("rn") == 31 && f.get("neg") == 0 && f.get("amt") == 0 && f.get("rm") != 31 {
        let src = st.reg(f.u("rm"));
        result = if f.get("sf") != 0 { src } else { E::Z(Box::new(lo32(&src))) };
    } else if nm == "log_imm" && f.get("opc") == 0 && f.get("rn") != 31 {
        let mask = f.get("imm") & (if f.get("sf") != 0 { u64::MAX as I } else { 0xFFFF_FFFF });
        if mask <= 0xFFFF_FFFF {
            result = E::Z(Box::new(E::And(Box::new(lo32(&st.reg(f.u("rn")))), mask)));
        }
    } else if nm == "addsub_imm" && f.get("sf") != 0 && f.get("sub") == 0 && matches!(st.reg(f.u("rn")), E::C(_)) {
        if let E::C(c) = st.reg(f.u("rn")) {
            result = E::C(((c + f.get("imm")) as u64) as I);
        }
    } else if nm == "bfm" && f.get("opc") == 2 && f.get("imms") >= f.get("immr") && f.get("rn") != 31 {
        let width = f.get("imms") - f.get("immr") + 1;
        if width < 32 {
            let src = st.reg(f.u("rn"));
            let sf = f.get("sf") != 0;
            let s32: Option<E> = match &src {
                E::Z(x) if sf => Some((**x).clone()),
                _ if sf => None,
                _ => Some(lo32(&src)),
            };
            if let Some(s) = s32 {
                result = E::Z(Box::new(E::Ubx(Box::new(s), f.get("immr"), (1i128 << width) - 1)));
            }
        }
    } else if nm == "ld_x"
        && f.get("sgn") == 0
        && matches!(f.get("sz"), 1 | 2)
        && matches!(f.get("opt"), 2 | 3)
        && f.get("rm") != 31
        && f.get("rn") != 31
    {
        let (tbase, tix) = (st.reg(f.u("rn")), st.reg(f.u("rm")));
        if let E::C(bc) = tbase {
            if matches!(f.get("amt"), 0 | 1) {
                let ix = if f.get("opt") == 3 { tix } else { E::Z(Box::new(lo32(&tix))) };
                if let Some(m) = bound_of(&ix, &st.m32, &st.m64) {
                    if (0..4096).contains(&m) {
                        result = E::Tab(bc, m + 1, f.get("sz"), 1i128 << f.get("amt"));
                    }
                }
            }
        }
    } else if (nm == "addsub_ext" || nm == "addsub_reg") && f.get("sf") != 0 && f.get("sub") == 0 && f.get("rm") != 31 && f.get("rn") != 31 {
        let (basev, off) = (st.reg(f.u("rn")), st.reg(f.u("rm")));
        if let (E::C(bc), E::Tab(..)) = (&basev, &off) {
            if (nm == "addsub_ext" && matches!(f.get("option"), 2 | 3)) || (nm == "addsub_reg" && f.get("shift") == 0) {
                result = E::Target(*bc, Box::new(off.clone()), f.get("amt"));
            }
        }
    }
    if result == E::W(a) && matches!(nm, "ld" | "ld_x" | "ld_wb" | "ld_x_wb") && f.get("sgn") == 0 && matches!(f.get("sz"), 1 | 2 | 4) {
        result = E::Z(Box::new(E::Lo(Box::new(E::W(a)))));
    }
    if cs_depth(&result) > 6 {
        result = E::W(a);
    }
    let written = op_regs(nm, f).map(|x| x.1).unwrap_or(0);
    for n in 0..31u32 {
        if written & bit_x(n) != 0 {
            st.regs.insert(n, if n == dest { result.clone() } else { E::Wn(a, n) });
        }
    }
    prev
}

fn cs_refine(st: &mut CS, f: &F, prev: &Option<Cmp>) {
    if let Some((key, sf, imm)) = prev {
        if matches!(f.get("cond"), 2 | 8) {
            let maximum = *imm - (f.get("cond") == 2) as I;
            if maximum >= 0 {
                let kk = if *sf != 0 { key.clone() } else { lo32(key) };
                let tab = if *sf != 0 { &mut st.m64 } else { &mut st.m32 };
                let cur = tab.get(&kk).copied().unwrap_or(maximum);
                tab.insert(kk, cur.min(maximum));
            }
        }
    }
}

fn compact_finish(st: &CS, br: &F, rd_mem: RdMem, func_range: (u64, u64), valid_target: Valid) -> Option<Jt> {
    let (base, table, count, size, scale, shift) = match st.reg(br.u("rn")) {
        E::Target(base, off, shift) => match *off {
            E::Tab(table, count, size, scale) => (base, table, count, size, scale, shift),
            _ => return None,
        },
        _ => return None,
    };
    if shift > 4 {
        return None;
    }
    let mut targets = Vec::new();
    for i in 0..count {
        let raw = rd_mem((table + i * scale) as u64, size as usize)?;
        targets.push((base + (raw << shift)) as u64);
    }
    let (lo_f, hi_f) = func_range;
    if targets.iter().any(|&t| t & 3 != 0 || !(lo_f <= t && t < hi_f) || !valid_target(t)) {
        return None;
    }
    Some((0, 0, targets))
}

fn compact_trace(trace: &[Insn], br_addr: u64, br: &F, rd_mem: RdMem, func_range: (u64, u64), valid_target: Valid) -> Option<Jt> {
    let mut st = CS::default();
    for (k, ins) in trace.iter().enumerate() {
        let nxt = if k + 1 < trace.len() { trace[k + 1].a } else { br_addr };
        let prev = cs_apply(&mut st, ins.a, ins.nm, &ins.f);
        if ins.nm == Some("bcond") && nxt == ins.a + 4 && ins.f.t("target") != ins.a + 4 {
            cs_refine(&mut st, &ins.f, &prev);
        }
    }
    compact_finish(&st, br, rd_mem, func_range, valid_target)
}

fn linear_trace<'a>(insns: &'a [Insn], idx: usize, entries: &HashSet<u64>) -> &'a [Insn] {
    let boundaries = boundaries_of(insns, entries);
    let lo = idx.saturating_sub(64);
    let mut start = lo;
    let mut k = idx as isize - 1;
    while k >= lo as isize {
        let ins = &insns[k as usize];
        let stop = match ins.nm {
            None => true,
            Some(n) => is_control(n) && !matches!(n, "bcond" | "cbz" | "tbz"),
        };
        if stop {
            start = k as usize + 1;
            break;
        }
        if boundaries.contains(&ins.a) {
            start = k as usize;
            break;
        }
        k -= 1;
    }
    &insns[start..idx]
}

pub fn match_compact_jump_table(
    insns: &[Insn],
    idx: usize,
    rd_mem: RdMem,
    func_range: (u64, u64),
    entries: &HashSet<u64>,
    valid_target: Valid,
) -> Option<Jt> {
    let br_addr = insns[idx].a;
    let boundaries = boundaries_of(insns, entries);
    if boundaries.contains(&br_addr) {
        return None;
    }
    compact_trace(linear_trace(insns, idx, entries), br_addr, &insns[idx].f, rd_mem, func_range, valid_target)
}

pub const DF_MAX_NODES: usize = 600;

pub fn cfg_preds(insns: &[Insn], pos: &HashMap<u64, usize>) -> HashMap<u64, Vec<u64>> {
    let mut preds: HashMap<u64, Vec<u64>> = HashMap::new();
    for ins in insns {
        let (a, f) = (ins.a, &ins.f);
        let nm = match ins.nm {
            None => continue,
            Some(n) => n,
        };
        if matches!(nm, "ret" | "brk" | "br") {
            continue;
        }
        let succ: Vec<u64> = if nm == "b" {
            vec![f.t("target")]
        } else if matches!(nm, "bcond" | "cbz" | "tbz") {
            vec![f.t("target"), a + 4]
        } else {
            vec![a + 4]
        };
        for t in succ {
            if pos.contains_key(&t) {
                preds.entry(t).or_default().push(a);
            }
        }
    }
    preds
}

pub struct Df {
    pub result: Jt,
    pub visited: HashSet<u64>,
    pub orphans: HashSet<u64>,
}

#[allow(clippy::too_many_arguments)]
pub fn match_compact_dataflow(
    insns: &[Insn],
    pos: &HashMap<u64, usize>,
    preds: &HashMap<u64, Vec<u64>>,
    idx: usize,
    rd_mem: RdMem,
    func_range: (u64, u64),
    entries: &HashSet<u64>,
    valid_target: Valid,
) -> Option<Df> {
    let br_addr = insns[idx].a;
    let br = &insns[idx].f;
    if entries.contains(&br_addr) {
        return None;
    }
    let mut nodes: HashSet<u64> = HashSet::new();
    nodes.insert(br_addr);
    let mut stack = vec![br_addr];
    while let Some(a) = stack.pop() {
        if entries.contains(&a) {
            continue;
        }
        if let Some(ps) = preds.get(&a) {
            for &p in ps {
                if !nodes.contains(&p) {
                    nodes.insert(p);
                    if nodes.len() > DF_MAX_NODES {
                        return None;
                    }
                    stack.push(p);
                }
            }
        }
    }
    let tops: HashSet<u64> = nodes.iter().copied().filter(|a| entries.contains(a) || preds.get(a).map_or(true, |v| v.is_empty())).collect();
    let orphans: HashSet<u64> = tops.iter().copied().filter(|a| !entries.contains(a)).collect();
    let mut fixed: Vec<u64> = tops.difference(&orphans).copied().collect();
    fixed.sort_unstable();
    let mut orphan_list: Vec<u64> = orphans.iter().copied().collect();
    orphan_list.sort_unstable();

    let run = |seed: Option<&CS>, extra: &[u64]| -> Option<CS> {
        let mut state: HashMap<u64, CS> = HashMap::new();
        let mut order: Vec<u64> = Vec::new();
        for &a in &fixed {
            state.insert(a, CS::default());
            order.push(a);
        }
        if let Some(s) = seed {
            for &a in &orphan_list {
                if !state.contains_key(&a) {
                    order.push(a);
                }
                state.insert(a, s.clone());
            }
        }
        let mut work: Vec<u64> = order.clone();
        let mut queued: HashSet<u64> = work.iter().copied().collect();
        let mut budget: i64 = 30 * nodes.len() as i64 + 200;
        while let Some(a) = work.pop() {
            queued.remove(&a);
            budget -= 1;
            if budget < 0 {
                return None;
            }
            let ins = &insns[pos[&a]];
            let (nm, f) = (ins.nm, &ins.f);
            let mut st = state[&a].clone();
            if a == br_addr {
                st.cmp = None;
                for &t in extra {
                    if nodes.contains(&t) && !tops.contains(&t) {
                        let new = match state.get(&t) {
                            None => st.clone(),
                            Some(old) => cs_join(old, &st, t),
                        };
                        if state.get(&t).map_or(true, |old| new != *old) {
                            state.insert(t, new);
                            if queued.insert(t) {
                                work.push(t);
                            }
                        }
                    }
                }
                continue;
            }
            let prev = cs_apply(&mut st, a, nm, f);
            if nm.is_none() || matches!(nm, Some("ret") | Some("brk") | Some("br")) {
                continue;
            }
            let succ: Vec<(u64, bool)> = if nm == Some("b") {
                vec![(f.t("target"), true)]
            } else if matches!(nm, Some("bcond") | Some("cbz") | Some("tbz")) {
                vec![(f.t("target"), true), (a + 4, f.t("target") == a + 4)]
            } else {
                vec![(a + 4, true)]
            };
            for (t, plain) in succ {
                if !nodes.contains(&t) || tops.contains(&t) {
                    continue;
                }
                let mut out = st.clone();
                if nm == Some("bcond") && !plain {
                    cs_refine(&mut out, f, &prev);
                }
                let new = match state.get(&t) {
                    None => out,
                    Some(old) => cs_join(old, &out, t),
                };
                if state.get(&t).map_or(true, |old| new != *old) {
                    state.insert(t, new);
                    if queued.insert(t) {
                        work.push(t);
                    }
                }
            }
        }
        let mut got = state.get(&br_addr)?.clone();
        got.cmp = None;
        Some(got)
    };

    let mut seed: Option<CS> = None;
    let mut extra: Vec<u64> = Vec::new();
    let mut r: Option<Jt> = None;
    let mut broke = false;
    for _ in 0..6 {
        let got = run(seed.as_ref(), &extra)?;
        let merged = match &seed {
            None => got,
            Some(s) => cs_join(s, &got, br_addr),
        };
        let rr = compact_finish(&merged, br, rd_mem, func_range, valid_target)?;
        let mut t_sorted: Vec<u64> = rr.2.clone();
        t_sorted.sort_unstable();
        t_sorted.dedup();
        let same = seed.is_some() && Some(&merged) == seed.as_ref() && t_sorted == extra;
        r = Some(rr);
        if same {
            broke = true;
            break;
        }
        seed = Some(merged);
        extra = t_sorted;
    }
    if !broke {
        return None;
    }
    if !orphans.iter().all(|a| extra.binary_search(a).is_ok()) {
        return None;
    }
    let visited: HashSet<u64> = nodes.iter().copied().filter(|a| !tops.contains(a) && *a != br_addr).collect();
    Some(Df { result: r.unwrap(), visited, orphans })
}

// ----------------------------------------------------------------------------------------------- the main matcher
#[derive(Clone, Debug)]
enum S {
    C(I),
    Tab { base: I, sz: I, sgn: I, opt: I, amt: I, rm: I, f: F },
    Sum { base: I, tab: Box<S>, sh: I, nmadd: &'static str, f: F },
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Vn {
    In(u32),
    And(Box<Vn>, I),
    D(usize, u32),
}

fn vn_core(e: &Vn) -> Vn {
    let mut e = e;
    while let Vn::And(x, _) = e {
        e = x;
    }
    e.clone()
}

fn vn_of(vn: &HashMap<u32, Vn>, r: u32) -> Vn {
    vn.get(&r).cloned().unwrap_or(Vn::In(r))
}

fn is_mov(f: &F) -> bool {
    f.get("opc") == 1 && f.get("rn") == 31 && f.get("neg") == 0 && f.get("amt") == 0
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Dep {
    In(u32),
    D1(usize),
    D2(usize, u32),
}

fn dep_of(dep: &HashMap<u32, HashSet<Dep>>, r: u32) -> HashSet<Dep> {
    match dep.get(&r) {
        Some(s) if !s.is_empty() => s.clone(),
        _ => {
            let mut s = HashSet::new();
            s.insert(Dep::In(r));
            s
        }
    }
}

pub fn match_jump_table(insns: &[Insn], idx: usize, base_addr: u64, rd_mem: RdMem, _func_range: (u64, u64), text_end: Option<u64>) -> Option<Jt> {
    let mut sym: HashMap<u32, S> = HashMap::new();
    let lo = idx.saturating_sub(96);
    for ins in &insns[lo..idx] {
        let (nm, f) = match ins.nm {
            None => continue,
            Some(n) => (n, &ins.f),
        };
        if nm == "movi" {
            sym.insert(f.u("rd"), S::C(f.get("imm")));
        } else if nm == "addsub_imm" && f.get("sub") == 0 && f.get("rd") != 31 && f.get("rn") != 31 {
            let rd = f.u("rd");
            match sym.get(&f.u("rn")).cloned() {
                Some(S::C(c)) => {
                    sym.insert(rd, S::C(((c + f.get("imm")) as u64) as I));
                }
                _ => {
                    sym.remove(&rd);
                }
            }
        } else if nm == "ld_x" {
            let rt = f.u("rt");
            match sym.get(&f.u("rn")).cloned() {
                Some(S::C(c)) if f.get("rm") != 31 => {
                    sym.insert(
                        rt,
                        S::Tab { base: c, sz: f.get("sz"), sgn: f.get("sgn"), opt: f.get("opt"), amt: f.get("amt"), rm: f.get("rm"), f: f.clone() },
                    );
                }
                _ => {
                    sym.remove(&rt);
                }
            }
        } else if nm == "log_reg" && is_mov(f) && f.get("shift") == 0 && f.get("sf") == 1 {
            match sym.get(&f.u("rm")).cloned() {
                Some(v) => {
                    sym.insert(f.u("rd"), v);
                }
                None => {
                    sym.remove(&f.u("rd"));
                }
            }
        } else if (nm == "addsub_reg" || nm == "addsub_ext") && f.get("sub") == 0 {
            let (sa, sb) = (sym.get(&f.u("rn")).cloned(), sym.get(&f.u("rm")).cloned());
            let sh = f.get("amt");
            let rd = f.u("rd");
            let nmadd: &'static str = if nm == "addsub_reg" { "addsub_reg" } else { "addsub_ext" };
            match (sa, sb) {
                (Some(S::C(c)), Some(t @ S::Tab { .. })) => {
                    sym.insert(rd, S::Sum { base: c, tab: Box::new(t), sh, nmadd, f: f.clone() });
                }
                (Some(t @ S::Tab { .. }), Some(S::C(c))) if nm == "addsub_reg" && sh == 0 => {
                    sym.insert(rd, S::Sum { base: c, tab: Box::new(t), sh, nmadd, f: f.clone() });
                }
                _ => {
                    sym.remove(&rd);
                }
            }
        } else if let Some((_r, w)) = ins.rw {
            for n in 0..31u32 {
                if w & bit_x(n) != 0 {
                    sym.remove(&n);
                }
            }
        }
    }
    let br = &insns[idx].f;
    let (base, tab, sh, nmadd, fadd) = match sym.get(&br.u("rn")) {
        Some(S::Sum { base, tab, sh, nmadd, f }) => (*base, (**tab).clone(), *sh, *nmadd, f.clone()),
        _ => return None,
    };
    let (taddr, sz, sgn, opt, amt, idxreg, fld) = match tab {
        S::Tab { base, sz, sgn, opt, amt, rm, f } => (base, sz, sgn, opt, amt, rm as u32, f),
        _ => return None,
    };
    if fadd.get("sf") == 0 || (nmadd == "addsub_reg" && fadd.get("shift") != 0) || (1i128 << amt) != sz {
        return None;
    }
    let mut aliases: HashSet<u32> = HashSet::new();
    aliases.insert(idxreg);
    let mut k = idx as isize - 1;
    while k > (idx as isize - 48).max(-1) {
        let ins = &insns[k as usize];
        if ins.nm == Some("log_reg") {
            let f = &ins.f;
            if is_mov(f) && f.get("shift") == 0 && aliases.contains(&f.u("rd")) && f.get("rm") != 31 {
                aliases.insert(f.u("rm"));
            }
        }
        k -= 1;
    }
    let mut bound: Option<I> = None;
    let br_addr = insns[idx].a;
    let mut cmpcore: HashMap<usize, Vn> = HashMap::new();
    let mut vn: HashMap<u32, Vn> = HashMap::new();
    let lo_w = idx.saturating_sub(700);
    for (k, ins) in insns.iter().enumerate().take(idx).skip(lo_w) {
        let (nm, f) = match ins.nm {
            None => continue,
            Some(n) => (n, &ins.f),
        };
        if nm == "addsubs_imm" && f.get("sub") != 0 && f.get("rd") == 31 {
            cmpcore.insert(k, vn_core(&vn_of(&vn, f.u("rn"))));
            continue;
        }
        if nm == "log_reg" && is_mov(f) && f.get("shift") == 0 && f.get("rm") != 31 {
            let v = vn_of(&vn, f.u("rm"));
            vn.insert(f.u("rd"), v);
            continue;
        }
        if nm == "log_imm" && f.get("opc") == 0 && (f.get("imm") & (f.get("imm") + 1)) == 0 && f.get("rd") != 31 && f.get("rn") != 31 {
            let v = Vn::And(Box::new(vn_of(&vn, f.u("rn"))), f.get("imm"));
            vn.insert(f.u("rd"), v);
            continue;
        }
        let wr = match ins.rw {
            Some((_, w)) => w,
            None => continue,
        };
        for n in 0..31u32 {
            if wr & bit_x(n) != 0 {
                vn.insert(n, Vn::D(k, n));
            }
        }
    }
    let idx_core = vn_core(&vn_of(&vn, idxreg));

    let rewritten = |reg: I, k: isize| -> bool {
        let mut j = k + 1;
        while j < idx as isize {
            let ins = &insns[j as usize];
            j += 1;
            if ins.nm.is_none() {
                continue;
            }
            let w = match ins.rw {
                Some((_, w)) => w,
                None => continue,
            };
            if w & (1u64 << reg as u32) != 0 {
                return true;
            }
        }
        false
    };
    let cmp_ok = |k: usize, f: &F| -> bool {
        if cmpcore.get(&k) == Some(&idx_core) {
            return true;
        }
        if aliases.contains(&f.u("rn")) {
            return k < lo_w || !rewritten(f.get("rn"), k as isize);
        }
        false
    };
    let guard_lands = |k: usize, f: &F| -> bool {
        let nxt = match insns.get(k + 1) {
            Some(n) if n.nm == Some("bcond") => n,
            _ => return false,
        };
        let tgt = nxt.f.get("target");
        if !(br_addr as I - 0x80 <= tgt && tgt <= br_addr as I) {
            return false;
        }
        let ti = (tgt - insns[0].a as I) >> 2;
        0 <= ti && ti < idx as I && !rewritten(f.get("rn"), ti as isize - 1)
    };

    let mut k = idx as isize - 1;
    let lim = (idx as isize - 4000).max(-1);
    while k > lim {
        let ku = k as usize;
        let ins = &insns[ku];
        let f = &ins.f;
        if ins.nm == Some("addsubs_imm")
            && f.get("sub") != 0
            && f.get("rd") == 31
            && (cmp_ok(ku, f) || (aliases.contains(&f.u("rn")) && guard_lands(ku, f)))
            && ku + 1 < insns.len()
        {
            let nxt = &insns[ku + 1];
            if nxt.nm == Some("bcond") && matches!(nxt.f.get("cond"), 3 | 9) {
                let t = nxt.f.get("target");
                if br_addr as I - 0x80 <= t && t <= br_addr as I && f.get("imm") < 4096 {
                    bound = Some(if nxt.f.get("cond") == 9 { f.get("imm") + 1 } else { f.get("imm") });
                    break;
                }
            }
        }
        k -= 1;
    }
    let mut k = idx as isize - 1;
    let lim = (idx as isize - 80).max(-1);
    while k > lim {
        if bound.is_some() {
            break;
        }
        let ku = k as usize;
        let ins = &insns[ku];
        let f = &ins.f;
        if ins.nm == Some("addsubs_imm") && f.get("sub") != 0 && f.get("rd") == 31 && cmp_ok(ku, f) {
            bound = Some(f.get("imm") + 1);
            if let Some(nxt) = insns.get(ku + 1) {
                if nxt.nm == Some("bcond") && nxt.f.get("cond") == 2 {
                    bound = Some(f.get("imm"));
                }
            }
            break;
        }
        k -= 1;
    }
    if bound.is_none() {
        let mut order: Vec<usize> = (0..idx).rev().collect();
        order.extend(idx + 1..insns.len());
        for ku in order {
            let ins = &insns[ku];
            let f = &ins.f;
            if ins.nm == Some("addsubs_imm")
                && f.get("sub") != 0
                && f.get("rd") == 31
                && (aliases.contains(&f.u("rn")) || cmpcore.get(&ku) == Some(&idx_core))
                && f.get("imm") < 4096
            {
                if let Some(nxt) = insns.get(ku + 1) {
                    if nxt.nm == Some("bcond") && matches!(nxt.f.get("cond"), 2 | 8 | 9 | 12) {
                        bound = Some(if nxt.f.get("cond") == 2 { f.get("imm") } else { f.get("imm") + 1 });
                        break;
                    }
                }
            }
        }
    }
    if bound.is_none() {
        let mut k = idx as isize - 1;
        let lim = (idx as isize - 40).max(-1);
        while k > lim {
            let ins = &insns[k as usize];
            k -= 1;
            if ins.nm.is_none() {
                continue;
            }
            let wr = match ins.rw {
                Some((_, w)) => w,
                None => continue,
            };
            if wr & bit_x(idxreg) != 0 {
                let f = &ins.f;
                if ins.nm == Some("log_imm") && f.get("opc") == 0 && (f.get("imm") & (f.get("imm") + 1)) == 0 && f.get("imm") < 4096 {
                    bound = Some(f.get("imm") + 1);
                }
                break;
            }
        }
    }
    if bound.is_none() {
        let mut dep: HashMap<u32, HashSet<Dep>> = HashMap::new();
        let mut guards: Vec<(usize, I, HashSet<Dep>)> = Vec::new();
        for k in idx.saturating_sub(600)..idx {
            let ins = &insns[k];
            let (nm, f) = match ins.nm {
                None => continue,
                Some(n) => (n, &ins.f),
            };
            if nm == "addsubs_imm" && f.get("sub") != 0 && f.get("rd") == 31 && f.get("imm") < 4096 && k + 1 < insns.len() {
                let nxt = &insns[k + 1];
                if nxt.nm == Some("bcond") && matches!(nxt.f.get("cond"), 2 | 8) {
                    guards.push((k, if nxt.f.get("cond") == 2 { f.get("imm") } else { f.get("imm") + 1 }, dep_of(&dep, f.u("rn"))));
                }
                continue;
            }
            let wr_ = match ins.rw {
                Some((_, w)) => w,
                None => continue,
            };
            if matches!(nm, "log_reg" | "log_imm" | "addsub_imm" | "addsub_reg" | "csel") && f.opt("rd").unwrap_or(31) != 31 {
                let mut srcs: HashSet<Dep> = HashSet::new();
                for x in ["rn", "rm"] {
                    if let Some(v) = f.opt(x) {
                        if v != 31 {
                            srcs.extend(dep_of(&dep, v as u32));
                        }
                    }
                }
                if srcs.is_empty() {
                    srcs.insert(Dep::D1(k));
                }
                dep.insert(f.u("rd"), srcs);
            } else {
                for n in 0..31u32 {
                    if wr_ & bit_x(n) != 0 {
                        let mut s = HashSet::new();
                        s.insert(Dep::D2(k, n));
                        dep.insert(n, s);
                    }
                }
            }
        }
        let want = dep_of(&dep, idxreg);
        for (_, bd, dp) in guards.iter().rev() {
            let inter: Vec<&Dep> = dp.intersection(&want).collect();
            if !inter.is_empty() && inter.iter().all(|x| !matches!(x, Dep::In(31))) {
                bound = Some(*bd);
                break;
            }
        }
    }
    let bound = bound?;
    let add_opt = if nmadd == "addsub_ext" { fadd.get("option") } else { 3 };
    let targets = jump_table_targets(rd_mem, taddr as u64, bound, sz, sgn, fld.get("d64"), base, add_opt, sh)?;
    if targets.is_empty() {
        return None;
    }
    let bad = targets
        .iter()
        .any(|&t| t & 3 != 0 || t < base_addr || text_end.map_or(false, |e| t >= e) || (t as i128 - br_addr as i128).abs() > 0x40000);
    if bad {
        return None;
    }
    Some((idxreg, opt as u32, targets))
}
