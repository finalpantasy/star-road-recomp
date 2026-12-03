//! Exact trivial-function patterns, a port of tools/decompgen/patterns.py.

use crate::dec::{Insn, Mem};

#[derive(Clone, Debug)]
pub struct Spec {
    pub pattern: &'static str,
    pub variant: String,
    pub kind: &'static str,
    pub rust_body: String,
    pub base_reg: u32,
    pub offset: i64,
    pub nbytes: u32,
    pub vkind: u32,
    pub vreg: u32,
    pub offset2: i64,
}

fn spec(pattern: &'static str, variant: String, kind: &'static str, body: String, base_reg: u32, offset: i64, nbytes: u32) -> Spec {
    Spec { pattern, variant, kind, rust_body: body, base_reg, offset, nbytes, vkind: 0, vreg: 0, offset2: 0 }
}

pub const ARGS: [&str; 3] = ["a", "b", "c"];
fn guest_ld(n: u32) -> &'static str {
    match n { 1 => "guest_ld8", 2 => "guest_ld16", 4 => "guest_ld32", _ => "guest_ld64" }
}
fn guest_st(n: u32) -> &'static str {
    match n { 1 => "guest_st8", 2 => "guest_st16", 4 => "guest_st32", _ => "guest_st64" }
}
fn unsigned(n: u32) -> &'static str {
    match n { 1 => "u8", 2 => "u16", 4 => "u32", _ => "u64" }
}
fn signed(n: u32) -> &'static str {
    match n { 1 => "i8", 2 => "i16", 4 => "i32", _ => "i64" }
}

fn hex(v: u64) -> String {
    format!("0x{:x}", v)
}
fn hexi(v: i64) -> String {
    format!("0x{:x}", v)
}

fn is_ret(i: &Insn) -> bool {
    matches!(i, Insn::Ret { rn: 30 })
}

fn empty(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() == 1 && is_ret(&insns[0]) {
        return Some(spec("empty", "ret".into(), "LEAF", "a".into(), 0, 0, 0));
    }
    None
}

fn mov_wide(i: &Insn, state: Option<(u64, u32)>) -> Option<(u64, u32)> {
    if let Insn::Movw { sf, opc, rd: 0, imm, shift } = *i {
        let mask: u64 = if sf != 0 { u64::MAX } else { 0xFFFF_FFFF };
        if opc == 2 {
            return Some(((imm << shift) & mask, sf));
        }
        if opc == 0 {
            return Some((!(imm << shift) & mask, sf));
        }
        if opc == 3 {
            if let Some((v, ssf)) = state {
                if ssf == sf {
                    return Some(((v & !(0xFFFFu64 << shift) | (imm << shift)) & mask, sf));
                }
            }
        }
    }
    None
}

fn const_return(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() < 2 || insns.len() > 5 || !is_ret(insns.last().unwrap()) {
        return None;
    }
    let first = &insns[0];
    match *first {
        Insn::LogReg { sf, opc, shift, neg, rd, rn, rm, amt } => {
            if (opc, rd, rn, rm, shift, amt, neg) == (1, 0, 31, 31, 0, 0, 0) && insns.len() == 2 {
                return Some(spec("const", (if sf != 0 { "zero_x" } else { "zero_w" }).into(), "LEAF", "0".into(), 0, 0, 0));
            }
            return None;
        }
        Insn::LogImm { sf, opc, rd, rn, imm } => {
            if (opc, rd, rn) == (1, 0, 31) && insns.len() == 2 {
                return Some(spec("const", (if sf != 0 { "orr_imm_x" } else { "orr_imm_w" }).into(), "LEAF", hex(imm), 0, 0, 0));
            }
            return None;
        }
        _ => {}
    }
    let mut state: Option<(u64, u32)> = None;
    for i in &insns[..insns.len() - 1] {
        state = Some(mov_wide(i, state)?);
    }
    // a sequence must start with movz or movn
    match *first {
        Insn::Movw { opc, .. } if opc == 0 || opc == 2 => {}
        _ => return None,
    }
    let (v, sf) = state?;
    Some(spec("const", (if sf != 0 { "wide_x" } else { "wide_w" }).into(), "LEAF", hex(v), 0, 0, 0))
}

fn plain_mem<'a>(i: &'a Insn, load: bool, vector: u32, rn_ok: &dyn Fn(u32) -> bool) -> Option<&'a Mem> {
    if let Insn::Mem(m) = i {
        if m.load != load || m.v != vector || m.wb || m.rm {
            return None;
        }
        if rn_ok(m.rn) && 0 <= m.imm && m.imm < (1 << 16) && m.imm % (m.nbytes as i64) == 0 {
            return Some(m);
        }
    }
    None
}

fn le2(n: u32) -> bool {
    n <= 2
}

fn load_expr(i: &Mem, address: &str) -> String {
    let n = i.nbytes;
    let raw = format!("{}({})", guest_ld(n), address);
    if !i.signed {
        return if n == 8 { raw } else { format!("u64::from({})", raw) };
    }
    if i.dst64 {
        return format!("{} as {} as i64 as u64", raw, signed(n));
    }
    format!("u64::from({} as {} as i32 as u32)", raw, signed(n))
}

fn load_variant(i: &Mem) -> String {
    format!(
        "{}{}{}",
        if i.signed { "s" } else { "u" },
        i.nbytes * 8,
        if i.signed { if i.dst64 { "x" } else { "w" } } else { "" }
    )
}

fn getter(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    let i = plain_mem(&insns[0], true, 0, &le2)?;
    if i.rt != 0 {
        return None;
    }
    let address = format!("{}.wrapping_add({})", ARGS[i.rn as usize], hexi(i.imm));
    Some(spec("get", load_variant(i), "GLEAF", format!("unsafe {{ {} }}", load_expr(i, &address)), i.rn, i.imm, i.nbytes))
}

fn nullsafe_getter(insns: &[Insn], pc: u64) -> Option<Spec> {
    if insns.len() != 3 || !is_ret(&insns[2]) {
        return None;
    }
    match insns[0] {
        Insn::Cbz { sf: 1, nz: 0, rt: 0, target } if target == pc + 8 => {}
        _ => return None,
    }
    let i = plain_mem(&insns[1], true, 0, &le2)?;
    if i.rt != 0 || i.rn != 0 {
        return None;
    }
    let address = format!("a.wrapping_add({})", hexi(i.imm));
    let body = format!("if a == 0 {{\n    a\n}} else {{\n    unsafe {{ {} }}\n}}", load_expr(i, &address));
    Some(spec("get_nullsafe", load_variant(i), "NLEAF", body, 0, i.imm, i.nbytes))
}

fn setter(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    let i = plain_mem(&insns[0], false, 0, &le2)?;
    if !(i.rt <= 2 || i.rt == 31) {
        return None;
    }
    let n = i.nbytes;
    let mut value = if i.rt == 31 { "0".to_string() } else { ARGS[i.rt as usize].to_string() };
    if n != 8 && i.rt != 31 {
        value = format!("{} as {}", value, unsigned(n));
    }
    let body = format!(
        "unsafe {{ {}({}.wrapping_add(delta).wrapping_add({}), {}) }};\na",
        guest_st(n),
        ARGS[i.rn as usize],
        hexi(i.imm),
        value
    );
    let variant = format!("u{}_{}", n * 8, if i.rt == 31 { "zr".to_string() } else { format!("x{}", i.rt) });
    Some(spec("set", variant, "SLEAF", body, i.rn, i.imm, n))
}

fn set_bool(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 3 || !is_ret(&insns[2]) {
        return None;
    }
    let (arn, ard) = match insns[0] {
        Insn::LogImm { sf: 0, opc: 0, imm: 1, rd, rn, .. } if rn <= 2 && (3..=28).contains(&rd) => (rn, rd),
        _ => return None,
    };
    let s = plain_mem(&insns[1], false, 0, &le2)?;
    if s.nbytes != 1 || s.rt != ard {
        return None;
    }
    let body = format!(
        "unsafe {{ store_low_bit({}.wrapping_add(delta).wrapping_add({}), {}) }};\na",
        ARGS[s.rn as usize],
        hexi(s.imm),
        ARGS[arn as usize]
    );
    Some(spec("set_bool", format!("w{}", ard), "SLEAF", body, s.rn, s.imm, 1))
}

fn add_imm(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    if let Insn::AddSubImm { sf, sub, s: 0, rd: 0, rn, imm } = insns[0] {
        if rn > 2 {
            return None;
        }
        let method = if sub != 0 { "wrapping_sub" } else { "wrapping_add" };
        let src = ARGS[rn as usize];
        let body = if sf != 0 {
            format!("{}.{}({})", src, method, hex(imm))
        } else {
            format!("u64::from(({} as u32).{}({}))", src, method, hex(imm))
        };
        return Some(spec(
            "add_imm",
            format!("{}_{}", if sub != 0 { "sub" } else { "add" }, if sf != 0 { "x" } else { "w" }),
            "LEAF",
            body,
            0,
            0,
            0,
        ));
    }
    None
}

fn mov_reg(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    if let Insn::LogReg { sf, opc: 1, shift: 0, neg: 0, rd: 0, rn: 31, rm, amt: 0 } = insns[0] {
        if rm != 1 && rm != 2 {
            return None;
        }
        let src = ARGS[rm as usize];
        let body = if sf != 0 { src.to_string() } else { format!("u64::from({} as u32)", src) };
        return Some(spec("mov_reg", (if sf != 0 { "x" } else { "w" }).into(), "LEAF", body, 0, 0, 0));
    }
    None
}

fn is_scratch(r: u32) -> bool {
    (8..18).contains(&r)
}
fn is_vreg(r: u32) -> bool {
    r < 16
}
fn is_vbytes(n: u32) -> bool {
    n == 4 || n == 8
}

fn vfp_expand_imm(dbl: u32, imm8: u32) -> u64 {
    let (a, bb, cd, efgh) = (((imm8 >> 7) & 1) as u64, ((imm8 >> 6) & 1) as u64, ((imm8 >> 4) & 3) as u64, (imm8 & 15) as u64);
    if dbl == 0 {
        return (a << 31) | ((bb ^ 1) << 30) | ((if bb != 0 { 0x1F } else { 0 }) << 25) | (cd << 23) | (efgh << 19);
    }
    (a << 63) | ((bb ^ 1) << 62) | ((if bb != 0 { 0xFFu64 } else { 0 }) << 54) | (cd << 52) | (efgh << 48)
}

#[allow(clippy::too_many_arguments)]
fn vspec(pattern: &'static str, variant: String, vkind: u32, body: String, vreg: u32, base: u32, off: i64, nbytes: u32, off2: i64) -> Spec {
    Spec { pattern, variant, kind: "VLEAF", rust_body: body, base_reg: base, offset: off, nbytes, vkind, vreg, offset2: off2 }
}

fn vget(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    let i = plain_mem(&insns[0], true, 1, &le2)?;
    if !is_vbytes(i.nbytes) || !is_vreg(i.rt) {
        return None;
    }
    let address = format!("{}.wrapping_add({})", ARGS[i.rn as usize], hexi(i.imm));
    let body = format!("unsafe {{ {} }}", load_expr(i, &address));
    Some(vspec("vget", format!("{}{}", if i.nbytes == 4 { "s" } else { "d" }, i.rt), 1, body, i.rt, i.rn, i.imm, i.nbytes, 0))
}

fn vset(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    let i = plain_mem(&insns[0], false, 1, &le2)?;
    if !is_vbytes(i.nbytes) || !is_vreg(i.rt) {
        return None;
    }
    let n = i.nbytes;
    let value = if n == 4 { "vlo as u32" } else { "vlo" };
    let body = format!(
        "unsafe {{ {}({}.wrapping_add(delta).wrapping_add({}), {}) }};\n0",
        guest_st(n),
        ARGS[i.rn as usize],
        hexi(i.imm),
        value
    );
    Some(vspec("vset", format!("{}{}", if n == 4 { "s" } else { "d" }, i.rt), 2, body, i.rt, i.rn, i.imm, n, 0))
}

fn vconst(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 2 || !is_ret(&insns[1]) {
        return None;
    }
    match insns[0] {
        Insn::FmovImm { dbl, rd, imm8 } if is_vreg(rd) => {
            let value = vfp_expand_imm(dbl, imm8);
            Some(vspec("vconst", format!("{}{}_imm", if dbl != 0 { "d" } else { "s" }, rd), 3, hex(value), rd, 0, 0, 0, 0))
        }
        Insn::FmovGen { to_gen: false, sf, rd, rn: 31 } if is_vreg(rd) => {
            Some(vspec("vconst", format!("{}{}_zr", if sf != 0 { "d" } else { "s" }, rd), 3, "0".into(), rd, 0, 0, 0, 0))
        }
        Insn::Vzero { q, rd } if is_vreg(rd) => {
            Some(vspec("vconst", format!("{}{}_zero", if q != 0 { "q" } else { "d" }, rd), 3, "0".into(), rd, 0, 0, 0, 0))
        }
        _ => None,
    }
}

fn two_level(insns: &[Insn], vector: u32) -> Option<(&Mem, &Mem)> {
    if insns.len() != 3 || !is_ret(&insns[2]) {
        return None;
    }
    let f = plain_mem(&insns[0], true, 0, &le2)?;
    if f.nbytes != 8 || f.signed {
        return None;
    }
    let t = f.rt;
    if !(is_scratch(t) || t == 0 && vector == 0) {
        return None;
    }
    let i = plain_mem(&insns[1], true, vector, &|n| n == t)?;
    Some((f, i))
}

fn getter2(insns: &[Insn], _pc: u64) -> Option<Spec> {
    let (f, i) = two_level(insns, 0)?;
    if i.rt != 0 {
        return None;
    }
    let first = format!("{}.wrapping_add({})", ARGS[f.rn as usize], hexi(f.imm));
    let body = format!("unsafe {{\n    let p = guest_ld64({});\n    {}\n}}", first, load_expr(i, &format!("p.wrapping_add({})", hexi(i.imm))));
    let mut s = spec("get2", load_variant(i), "DLEAF", body, f.rn, f.imm, 8);
    s.offset2 = i.imm;
    Some(s)
}

fn vget2(insns: &[Insn], _pc: u64) -> Option<Spec> {
    let (f, i) = two_level(insns, 1)?;
    if !is_vbytes(i.nbytes) || !is_vreg(i.rt) {
        return None;
    }
    let first = format!("{}.wrapping_add({})", ARGS[f.rn as usize], hexi(f.imm));
    let body = format!("unsafe {{\n    let p = guest_ld64({});\n    {}\n}}", first, load_expr(i, &format!("p.wrapping_add({})", hexi(i.imm))));
    Some(vspec("vget2", format!("{}{}", if i.nbytes == 4 { "s" } else { "d" }, i.rt), 4, body, i.rt, f.rn, f.imm, 8, i.imm))
}

fn get_cmp(insns: &[Insn], _pc: u64) -> Option<Spec> {
    if insns.len() != 4 || !is_ret(&insns[3]) {
        return None;
    }
    let ld = plain_mem(&insns[0], true, 0, &le2)?;
    if ld.signed || !matches!(ld.nbytes, 1 | 2 | 4 | 8) || !is_scratch(ld.rt) {
        return None;
    }
    let t = ld.rt;
    let cond = match insns[2] {
        Insn::Csel { sf: 0, kind: 1, rd: 0, rn: 31, rm: 31, cond } if cond == 0 || cond == 1 => cond,
        _ => return None,
    };
    let (other, kind, csf) = match insns[1] {
        Insn::AddSubImm { sf, sub: 1, s: 1, rd: 31, rn, imm } if rn == t && imm <= 15 => (hex(imm), "imm".to_string(), sf),
        Insn::AddSubReg { sf, sub: 1, s: 1, shift: 0, rd: 31, rn, rm, amt: 0 } if rn == t && (rm == 1 || rm == 2) && rm != ld.rn => {
            (ARGS[rm as usize].to_string(), format!("x{}", rm), sf)
        }
        _ => return None,
    };
    let n = ld.nbytes;
    let loaded = format!("{}({}.wrapping_add({}))", guest_ld(n), ARGS[ld.rn as usize], hexi(ld.imm));
    let loaded = if n == 8 { loaded } else { format!("u64::from({})", loaded) };
    let mask = if csf != 0 { "u64::MAX" } else { "0xffffffff" };
    let op = if cond == 0 { "!=" } else { "==" };
    let body = format!("unsafe {{\n    let v = {};\n    u64::from((v & {}) {} ({} & {}))\n}}", loaded, mask, op, other, mask);
    let variant = format!("u{}_{}_{}_{}", n * 8, if cond == 0 { "ne" } else { "eq" }, kind, if csf != 0 { "x" } else { "w" });
    Some(spec("get_cmp", variant, "GLEAF", body, ld.rn, ld.imm, n))
}

type Pat = fn(&[Insn], u64) -> Option<Spec>;
const PATTERNS: [Pat; 14] = [
    empty, const_return, getter, nullsafe_getter, setter, set_bool, add_imm, mov_reg, vget, vset, vconst, getter2, vget2, get_cmp,
];
pub const FAMILIES: [&str; 14] = [
    "empty", "const", "get", "get_nullsafe", "set", "set_bool", "add_imm", "mov_reg", "vget", "vset", "vconst", "get2", "vget2", "get_cmp",
];

pub fn matches(insns: &[Insn], pc: u64) -> Option<Spec> {
    for p in PATTERNS {
        if let Some(s) = p(insns, pc) {
            return Some(s);
        }
    }
    None
}
