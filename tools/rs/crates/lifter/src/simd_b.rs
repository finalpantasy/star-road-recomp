//! Advanced SIMD (vector) decode (port of tools/lifter/lower_simd_b.py).
use crate::dec::{b, bit_length};
use crate::fields::{F, I};
use crate::fl;

type R = Option<(&'static str, F)>;

pub fn decode_lower(w: u32) -> R {
    decode(w)
}

fn decode(w: u32) -> R {
    if w >> 31 != 0 {
        return None;
    }
    if b(w, 30, 30) != 0 {
        if let Some(s) = scalar_sat(w) {
            return Some(s);
        }
    }
    let top = b(w, 28, 24);
    if top == 0x0E || top == 0x0F {
        return simd(w, top);
    }
    if b(w, 29, 24) == 0b001100 || b(w, 29, 24) == 0b001101 {
        return ldst_struct(w);
    }
    None
}

fn scalar_sat(w: u32) -> R {
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    let unsigned = b(w, 29, 29);
    let mut size = b(w, 23, 22);
    let mask = w & 0xDF20FC00;
    if mask == 0x5E200C00 || mask == 0x5E204C00 {
        return Some(("ns_sat", fl! {rd: rd, rn: rn, rm: rm, size: size, uns: unsigned, shift: (mask == 0x5E204C00) as I}));
    }
    if w & 0xDF3FFC00 == 0x5E214800 && size != 3 {
        return Some(("ns_shn", fl! {rd: rd, rn: rn, size: size, sh: 0, kind: 4 + 2 * unsigned}));
    }
    if w & 0xDF80F400 == 0x5F009400 {
        let immh = b(w, 22, 19);
        size = bit_length(immh) as I - 1;
        if (0..3).contains(&size) {
            let sh = (16 << size) - b(w, 22, 16);
            return Some(("ns_shn", fl! {rd: rd, rn: rn, size: size, sh: sh, kind: 4 + b(w,11,11) + 2 * unsigned}));
        }
    }
    None
}

fn simd(w: u32, top: I) -> R {
    let (q, u) = (b(w, 30, 30), b(w, 29, 29));
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    if top == 0x0F {
        if b(w, 10, 10) == 0 {
            return indexed(w, q, u, rd, rn);
        }
        if b(w, 22, 19) == 0 {
            return modimm(w, q, u, rd);
        }
        return shift_imm(w, q, u, rd, rn);
    }
    let (b21, b10, b11, b15) = (b(w, 21, 21), b(w, 10, 10), b(w, 11, 11), b(w, 15, 15));
    let size = b(w, 23, 22);
    if b21 != 0 {
        if b10 != 0 {
            return three_same(w, q, u, size, rd, rn, rm);
        }
        if b11 != 0 {
            if b(w, 20, 17) == 0b0000 {
                return two_misc(w, q, u, size, rd, rn);
            }
            if b(w, 20, 17) == 0b1000 {
                return across(w, q, u, size, rd, rn);
            }
            return None;
        }
        return three_diff(w, q, u, size, rd, rn, rm);
    }
    if b15 != 0 {
        return None;
    }
    if b10 != 0 {
        return copy(w, q, u, rd, rn);
    }
    if u == 0 && b(w, 11, 10) == 0b10 {
        return permute(w, q, size, rd, rn, rm);
    }
    if u == 1 && size == 0 {
        let imm4 = b(w, 14, 11);
        if q == 0 && imm4 & 8 != 0 {
            return None;
        }
        return Some(("nv_ext", fl! {q: q, imm4: imm4, rd: rd, rn: rn, rm: rm}));
    }
    if u == 0 && b(w, 11, 10) == 0 && size == 0 {
        let ln = b(w, 14, 13);
        let mut regs: Vec<I> = (0..=ln).map(|k| (rn + k) % 32).collect();
        while regs.len() < 4 {
            regs.push(rn);
        }
        return Some((
            "nv_tbl",
            fl! {q: q, len: ln, op: b(w,12,12), rd: rd, rn: regs[0], rn2: regs[1], rn3: regs[2], rn4: regs[3], rm: rm},
        ));
    }
    None
}

fn three_same(w: u32, q: I, u: I, size: I, rd: I, rn: I, rm: I) -> R {
    let opc = b(w, 15, 11);
    if opc == 0b00011 {
        let o = (u << 2) | size;
        if o == 2 && rm == rn {
            return Some(("nv_mov", fl! {q: q, rd: rd, rn: rn}));
        }
        return Some(("nv_logic", fl! {q: q, opc: o, rd: rd, rn: rn, rm: rm}));
    }
    if opc >= 0b11000 {
        let (a, sz) = (size >> 1, size & 1);
        if sz != 0 && q == 0 {
            return None;
        }
        let ok = matches!(
            (u, opc),
            (0, 0x18) | (0, 0x19) | (0, 0x1A) | (0, 0x1B) | (0, 0x1C) | (0, 0x1E) | (0, 0x1F)
                | (1, 0x18) | (1, 0x1A) | (1, 0x1B) | (1, 0x1C) | (1, 0x1D) | (1, 0x1E) | (1, 0x1F)
        );
        if !ok {
            return None;
        }
        if matches!((u, opc), (0, 0x1B) | (0, 0x1C) | (1, 0x1B) | (1, 0x1F)) && a != 0 {
            return None;
        }
        return Some(("nv_3fp", fl! {q: q, sz: sz, a: a, u: u, opc: opc, rd: rd, rn: rn, rm: rm}));
    }
    if size == 3 && q == 0 {
        return None;
    }
    let allow: Option<I> = match opc {
        0x00 => Some(7),
        0x01 => Some(15),
        0x02 => Some(7),
        0x04 => Some(7),
        0x05 => Some(15),
        0x06 => Some(15),
        0x07 => Some(15),
        0x08 => Some(15),
        0x09 => Some(15),
        0x0A => Some(15),
        0x0B => Some(15),
        0x0C => Some(7),
        0x0D => Some(7),
        0x0E => Some(7),
        0x0F => Some(7),
        0x10 => Some(15),
        0x11 => Some(15),
        0x12 => Some(7),
        0x13 => Some(7),
        0x14 => Some(7),
        0x15 => Some(7),
        0x16 => Some(6),
        0x17 => Some(15),
        _ => None,
    };
    match allow {
        None => return None,
        Some(a) if (a >> size) & 1 == 0 => return None,
        _ => {}
    }
    if opc == 0x13 && u != 0 && size != 0 {
        return None;
    }
    if opc == 0x17 && u != 0 {
        return None;
    }
    Some(("nv_3int", fl! {q: q, size: size, u: u, opc: opc, rd: rd, rn: rn, rm: rm}))
}

fn three_diff(w: u32, q: I, u: I, size: I, rd: I, rn: I, rm: I) -> R {
    let opc = b(w, 15, 12);
    if opc > 14 || size == 3 {
        return None;
    }
    if u != 0 && matches!(opc, 9 | 11 | 13 | 14) {
        return None;
    }
    if matches!(opc, 9 | 11 | 13) && size == 0 {
        return None;
    }
    if opc == 14 && size != 0 {
        return None;
    }
    Some(("nv_3diff", fl! {q: q, size: size, u: u, opc: opc, rd: rd, rn: rn, rm: rm}))
}

fn fp_misc_ok(u: I, a: I, opc: I) -> bool {
    matches!(
        (u, a, opc),
        (0, 1, 0x0C) | (0, 1, 0x0D) | (0, 1, 0x0E) | (0, 1, 0x0F) | (1, 1, 0x0C) | (1, 1, 0x0D) | (1, 1, 0x0F)
            | (0, 0, 0x16) | (1, 0, 0x16) | (0, 0, 0x17)
            | (0, 0, 0x18) | (0, 1, 0x18) | (0, 0, 0x19) | (0, 1, 0x19) | (0, 0, 0x1A) | (0, 1, 0x1A) | (0, 0, 0x1B) | (0, 1, 0x1B)
            | (0, 0, 0x1C) | (0, 1, 0x1C) | (0, 0, 0x1D) | (0, 1, 0x1D)
            | (1, 0, 0x18) | (1, 0, 0x19) | (1, 1, 0x19) | (1, 0, 0x1A) | (1, 1, 0x1A) | (1, 0, 0x1B) | (1, 1, 0x1B)
            | (1, 0, 0x1C) | (1, 1, 0x1C) | (1, 0, 0x1D) | (1, 1, 0x1D) | (1, 1, 0x1F)
    )
}

fn two_misc(w: u32, q: I, u: I, size: I, rd: I, rn: I) -> R {
    let opc = b(w, 16, 12);
    if opc >= 0x0C && (matches!(opc, 0x0C | 0x0D | 0x0E | 0x0F) || opc >= 0x16) {
        let (a, sz) = (size >> 1, size & 1);
        if !fp_misc_ok(u, a, opc) {
            return None;
        }
        if opc == 0x16 && u == 1 && sz == 0 {
            return None;
        }
        if opc == 0x1C && a != 0 && sz != 0 {
            return None;
        }
        if opc == 0x16 || opc == 0x17 {
            return Some(("nv_2fp", fl! {q: q, sz: sz, a: a, u: u, opc: opc, rd: rd, rn: rn}));
        }
        if sz != 0 && q == 0 {
            return None;
        }
        return Some(("nv_2fp", fl! {q: q, sz: sz, a: a, u: u, opc: opc, rd: rd, rn: rn}));
    }
    let ok0 = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 18, 20];
    let ok1 = [0, 2, 3, 4, 5, 6, 7, 8, 9, 11, 18, 19, 20];
    let okset: &[I] = if u != 0 { &ok1 } else { &ok0 };
    if !okset.contains(&opc) {
        return None;
    }
    if opc == 0 && size == 3 {
        return None;
    }
    if (u, opc) == (0, 0) && size == 3 {
        return None;
    }
    if (u, opc) == (1, 0) && size > 1 {
        return None;
    }
    if (u, opc) == (0, 1) && size != 0 {
        return None;
    }
    if (opc == 2 || opc == 6) && size == 3 {
        return None;
    }
    if opc == 4 && size == 3 {
        return None;
    }
    if (u, opc) == (0, 5) && size != 0 {
        return None;
    }
    if (u, opc) == (1, 5) && size > 1 {
        return None;
    }
    if matches!(opc, 18 | 19 | 20) && size == 3 {
        return None;
    }
    if matches!(opc, 3 | 7 | 8 | 9 | 10 | 11) && size == 3 && q == 0 {
        return None;
    }
    if size == 3 && q == 0 && !matches!(opc, 18 | 19 | 20) {
        return None;
    }
    Some(("nv_2misc", fl! {q: q, size: size, u: u, opc: opc, rd: rd, rn: rn}))
}

fn across(w: u32, q: I, u: I, size: I, rd: I, rn: I) -> R {
    let opc = b(w, 16, 12);
    let mk = || Some(("nv_across", fl! {q: q, size: size, u: u, opc: opc, rd: rd, rn: rn}));
    if matches!(opc, 0x03 | 0x0A | 0x1A) {
        if size == 3 || (size == 2 && q == 0) {
            return None;
        }
        return mk();
    }
    if opc == 0x1B && u == 0 {
        if size == 3 || (size == 2 && q == 0) {
            return None;
        }
        return mk();
    }
    if u != 0 && (opc == 0x0C || opc == 0x0F) {
        if (size & 1) != 0 || q == 0 {
            return None;
        }
        return mk();
    }
    None
}

fn permute(w: u32, q: I, size: I, rd: I, rn: I, rm: I) -> R {
    let opc = b(w, 14, 12);
    if opc == 0 || opc == 4 {
        return None;
    }
    if size == 3 && q == 0 {
        return None;
    }
    Some(("nv_perm", fl! {q: q, size: size, opc: opc, rd: rd, rn: rn, rm: rm}))
}

fn copy(w: u32, q: I, op: I, rd: I, rn: I) -> R {
    let (imm5, imm4) = (b(w, 20, 16), b(w, 14, 11));
    if b(w, 23, 21) != 0 {
        return None;
    }
    if imm5 & 15 == 0 {
        return None;
    }
    let esz = bit_length(imm5 & -imm5) as I - 1;
    let idx = imm5 >> (esz + 1);
    if op != 0 {
        if q == 0 {
            return None;
        }
        let idx2 = imm4 >> esz;
        return Some(("nv_inse", fl! {esz: esz, idx: idx, idx2: idx2, rd: rd, rn: rn}));
    }
    if imm4 == 0 {
        if esz == 3 && q == 0 {
            return None;
        }
        return Some(("nv_dupe", fl! {q: q, esz: esz, idx: idx, rd: rd, rn: rn}));
    }
    if imm4 == 1 {
        if esz == 3 && q == 0 {
            return None;
        }
        return Some(("nv_dupg", fl! {q: q, esz: esz, rd: rd, rn: rn}));
    }
    if imm4 == 3 {
        if q == 0 {
            return None;
        }
        return Some(("nv_insg", fl! {esz: esz, idx: idx, rd: rd, rn: rn}));
    }
    if imm4 == 5 {
        if esz == 3 || (esz == 2 && q == 0) {
            return None;
        }
        return Some(("nv_umov", fl! {q: q, esz: esz, sgn: 1, idx: idx, rd: rd, rn: rn}));
    }
    if imm4 == 7 {
        if (esz == 3) != (q != 0) || esz > 3 {
            return None;
        }
        return Some(("nv_umov", fl! {q: q, esz: esz, sgn: 0, idx: idx, rd: rd, rn: rn}));
    }
    None
}

fn rep(v: I, n: u32, bits: u32) -> I {
    let mut s: u128 = 0;
    for i in 0..n {
        s += ((v as u128) & ((1u128 << bits) - 1)) << (bits * i);
    }
    s as I
}

fn modimm(w: u32, q: I, op: I, rd: I) -> R {
    let cmode = b(w, 15, 12);
    if b(w, 11, 10) != 0b01 {
        return None;
    }
    let imm8 = (b(w, 18, 16) << 5) | b(w, 9, 5);
    let c31 = cmode >> 1;
    let mut imm: I;
    if c31 < 4 {
        imm = rep(imm8 << (8 * c31), 2, 32);
    } else if c31 < 6 {
        imm = rep(imm8 << (8 * (c31 - 4)), 4, 16);
    } else if c31 == 6 {
        imm = rep(if cmode & 1 == 0 { (imm8 << 8) | 0xFF } else { (imm8 << 16) | 0xFFFF }, 2, 32);
    } else {
        if cmode & 1 == 0 {
            if op == 0 {
                imm = rep(imm8, 8, 8);
            } else {
                imm = 0;
                for i in 0..8 {
                    if (imm8 >> i) & 1 != 0 {
                        imm += 0xFFi128 << (8 * i);
                    }
                }
            }
        } else {
            let (a, bb, cdefgh) = (imm8 >> 7, (imm8 >> 6) & 1, imm8 & 0x3F);
            if op == 0 {
                let f32v = (a << 31) | ((bb ^ 1) << 30) | ((if bb != 0 { 0x1F } else { 0 }) << 25) | (cdefgh << 19);
                imm = rep(f32v, 2, 32);
            } else {
                if q == 0 {
                    return None;
                }
                imm = (a << 63) | ((bb ^ 1) << 62) | ((if bb != 0 { 0xFF } else { 0 }) << 54) | (cdefgh << 48);
            }
            return Some(("nv_movi", fl! {q: q, rd: rd, imm: imm}));
        }
        return Some(("nv_movi", fl! {q: q, rd: rd, imm: imm}));
    }
    if cmode & 1 != 0 && c31 < 6 {
        return Some(("nv_bici", fl! {q: q, bic: op, rd: rd, imm: imm}));
    }
    if op != 0 {
        imm = (!imm) & 0xFFFF_FFFF_FFFF_FFFF;
    }
    Some(("nv_movi", fl! {q: q, rd: rd, imm: imm}))
}

fn shift_imm(w: u32, q: I, u: I, rd: I, rn: I) -> R {
    let (immh, immb, opc) = (b(w, 22, 19), b(w, 18, 16), b(w, 15, 11));
    let hb = bit_length(immh) as I - 1;
    let immhb = (immh << 3) | immb;
    let esize = 8 << hb;
    if hb == 3 && q == 0 && !matches!(opc, 0x10 | 0x11 | 0x12 | 0x13 | 0x14) {
        return None;
    }
    let right = 2 * esize - immhb;
    let left = immhb - esize;
    if matches!(opc, 0x00 | 0x02 | 0x04 | 0x06) {
        return Some(("nv_shift", fl! {q: q, esz: hb, sh: right, opc: opc >> 1, u: u, rd: rd, rn: rn}));
    }
    if opc == 0x08 && u != 0 {
        return Some(("nv_shift", fl! {q: q, esz: hb, sh: right, opc: 4, u: u, rd: rd, rn: rn}));
    }
    if opc == 0x0A {
        return Some(("nv_shift", fl! {q: q, esz: hb, sh: left, opc: 5, u: u, rd: rd, rn: rn}));
    }
    if opc == 0x0C && u != 0 {
        return Some(("nv_shift", fl! {q: q, esz: hb, sh: left, opc: 6, u: u, rd: rd, rn: rn}));
    }
    if opc == 0x0E {
        return Some(("nv_shift", fl! {q: q, esz: hb, sh: left, opc: 7, u: u, rd: rd, rn: rn}));
    }
    if matches!(opc, 0x10 | 0x11 | 0x12 | 0x13) {
        if hb == 3 {
            return None;
        }
        let kind = if opc == 0x10 || opc == 0x11 { (opc & 1) | (u << 1) } else { 4 + (opc & 1) + 2 * u };
        return Some(("nv_shn", fl! {q: q, esz: hb, sh: right, kind: kind, rd: rd, rn: rn}));
    }
    if opc == 0x14 {
        if hb == 3 {
            return None;
        }
        return Some(("nv_shll", fl! {q: q, esz: hb, sh: left, u: u, rd: rd, rn: rn}));
    }
    if opc == 0x1C || opc == 0x1F {
        if hb < 2 || (hb == 3 && q == 0) {
            return None;
        }
        return Some(("nv_fixcvt", fl! {q: q, sz: hb - 2, to_int: (opc == 0x1F) as I, u: u, fbits: right, rd: rd, rn: rn}));
    }
    None
}

fn indexed(w: u32, q: I, u: I, rd: I, rn: I) -> R {
    let (size, l, m, h) = (b(w, 23, 22), b(w, 21, 21), b(w, 20, 20), b(w, 11, 11));
    let (rmlo, opc) = (b(w, 19, 16), b(w, 15, 12));
    let fpop = matches!((u, opc), (0, 1) | (0, 5) | (0, 9) | (1, 9));
    if fpop && size >= 2 {
        let sz = size & 1;
        let (idx, rm);
        if sz == 0 {
            idx = (h << 1) | l;
            rm = (m << 4) | rmlo;
        } else {
            if l != 0 {
                return None;
            }
            idx = h;
            rm = (m << 4) | rmlo;
            if q == 0 {
                return None;
            }
        }
        return Some(("nv_elemf", fl! {q: q, sz: sz, u: u, opc: opc, idx: idx, rd: rd, rn: rn, rm: rm}));
    }
    if fpop || size == 0 || size == 3 {
        return None;
    }
    let (idx, rm);
    if size == 1 {
        idx = (h << 2) | (l << 1) | m;
        rm = rmlo;
    } else {
        idx = (h << 1) | l;
        rm = (m << 4) | rmlo;
    }
    let okop = matches!(
        (u, opc),
        (0, 2) | (0, 3) | (0, 6) | (0, 7) | (0, 8) | (0, 10) | (0, 11) | (0, 12) | (0, 13) | (1, 2) | (1, 6) | (1, 10) | (1, 0) | (1, 4)
    );
    if !okop {
        return None;
    }
    Some(("nv_elem", fl! {q: q, size: size, u: u, opc: opc, idx: idx, rd: rd, rn: rn, rm: rm}))
}

fn ldst_struct(w: u32) -> R {
    let (q, l) = (b(w, 30, 30), b(w, 22, 22));
    let (rt, rn) = (b(w, 4, 0), b(w, 9, 5));
    let post = b(w, 23, 23);
    let single = b(w, 24, 24);
    let rm = b(w, 20, 16);
    if post == 0 && rm != 0 {
        return None;
    }
    let mut wb = 0;
    if post != 0 {
        wb = if rm == 31 { 1 } else { 2 };
    }
    let rmf = if wb == 2 { rm } else { 31 };
    let regs_of = |n: I| -> Vec<I> {
        let mut regs: Vec<I> = (0..n).map(|k| (rt + k) % 32).collect();
        while regs.len() < 4 {
            regs.push(rt);
        }
        regs
    };
    if single == 0 {
        if b(w, 21, 21) != 0 {
            return None;
        }
        let (opc, size) = (b(w, 15, 12), b(w, 11, 10));
        let nregs: I = match opc {
            0 | 2 => 4,
            4 | 6 => 3,
            7 => 1,
            8 | 10 => 2,
            _ => return None,
        };
        let selem: I = match opc {
            0 => 4,
            2 => 1,
            4 => 3,
            6 => 1,
            7 => 1,
            8 => 2,
            _ => 1,
        };
        if selem > 1 && size == 3 && q == 0 {
            return None;
        }
        let regs = regs_of(nregs);
        let tb = nregs * (8 << q);
        return Some((
            if l != 0 { "nv_ldm" } else { "nv_stm" },
            fl! {q: q, esz: size, opc: opc, wb: wb, rt: regs[0], rt2: regs[1], rt3: regs[2], rt4: regs[3], rn: rn, rm: rmf, imm: tb},
        ));
    }
    let (r, opc3, s, size) = (b(w, 21, 21), b(w, 15, 13), b(w, 12, 12), b(w, 11, 10));
    let selem = (((opc3 & 1) << 1) | r) + 1;
    let scale = opc3 >> 1;
    let regs = regs_of(selem);
    if scale == 3 {
        if l == 0 || s != 0 {
            return None;
        }
        return Some((
            "nv_ldr",
            fl! {q: q, esz: size, sel: selem, wb: wb, rt: regs[0], rt2: regs[1], rt3: regs[2], rt4: regs[3], rn: rn, rm: rmf, imm: selem << size},
        ));
    }
    let (esz, idx);
    if scale == 0 {
        esz = 0;
        idx = (q << 3) | (s << 2) | size;
    } else if scale == 1 {
        if size & 1 != 0 {
            return None;
        }
        esz = 1;
        idx = (q << 2) | (s << 1) | (size >> 1);
    } else if size == 0 {
        esz = 2;
        idx = (q << 1) | s;
    } else if size == 1 && s == 0 {
        esz = 3;
        idx = q;
    } else {
        return None;
    }
    Some((
        if l != 0 { "nv_ldl" } else { "nv_stl" },
        fl! {esz: esz, sel: selem, idx: idx, wb: wb, rt: regs[0], rt2: regs[1], rt3: regs[2], rt4: regs[3], rn: rn, rm: rmf, imm: selem << esz},
    ))
}
