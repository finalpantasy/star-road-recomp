//! Scalar floating point and Advanced SIMD scalar decode (port of tools/lifter/lower_simd_a.py).
use crate::dec::b;
use crate::fields::{F, I};
use crate::fl;

type R = Option<(&'static str, F)>;

fn vfp_expand_imm(ptype: I, imm8: I) -> I {
    let a = (imm8 >> 7) & 1;
    let bb = (imm8 >> 6) & 1;
    let cd = (imm8 >> 4) & 3;
    let efgh = imm8 & 15;
    if ptype == 0 {
        return (a << 31) | ((bb ^ 1) << 30) | ((if bb != 0 { 0x1F } else { 0 }) << 25) | (cd << 23) | (efgh << 19);
    }
    if ptype == 1 {
        return (a << 63) | ((bb ^ 1) << 62) | ((if bb != 0 { 0xFF } else { 0 }) << 54) | (cd << 52) | (efgh << 48);
    }
    (a << 15) | ((bb ^ 1) << 14) | ((if bb != 0 { 3 } else { 0 }) << 12) | (cd << 10) | (efgh << 6)
}

pub fn decode_lower(w: u32) -> R {
    decode(w)
}

fn decode(w: u32) -> R {
    let top = b(w, 28, 24);
    if b(w, 31, 30) == 1 && (top == 0b11110 || top == 0b11111) {
        return simd_scalar(w);
    }
    if b(w, 30, 29) != 0 {
        return None;
    }
    let sf = b(w, 31, 31);
    let ptype = b(w, 23, 22);
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    if top == 0b11111 {
        if sf != 0 || ptype == 2 {
            return None;
        }
        return Some(("fp3", fl! {ftype: ptype, kind: (b(w,21,21) << 1) | b(w,15,15), rd: rd, rn: rn, rm: rm, ra: b(w,14,10)}));
    }
    if top != 0b11110 {
        return None;
    }
    if b(w, 21, 21) == 0 {
        let (rmode, opcode, scale) = (b(w, 20, 19), b(w, 18, 16), b(w, 15, 10));
        if ptype == 2 || (sf == 0 && scale < 32) {
            return None;
        }
        let fbits = 64 - scale;
        if rmode == 0 && (opcode == 2 || opcode == 3) {
            return Some(("cvtf", fl! {ftype: ptype, sf: sf, uns: opcode & 1, fbits: fbits, rd: rd, rn: rn}));
        }
        if rmode == 3 && (opcode == 0 || opcode == 1) {
            return Some(("fcvti", fl! {ftype: ptype, sf: sf, rm: 3, uns: opcode & 1, fbits: fbits, rd: rd, rn: rn}));
        }
        return None;
    }
    if b(w, 15, 10) == 0 {
        let (rmode, opcode) = (b(w, 20, 19), b(w, 18, 16));
        if rmode == 0 && (opcode == 6 || opcode == 7) {
            if ptype == 2 {
                return None;
            }
            if ptype == 0 && sf != 0 {
                return None;
            }
            if ptype == 1 && sf == 0 {
                return None;
            }
            let sz: I = match ptype {
                0 => 4,
                1 => 8,
                _ => 2,
            };
            if opcode == 6 {
                return Some(("fmov_tx", fl! {sz: sz, hi: 0, rd: rd, rn: rn}));
            }
            return Some(("fmov_fx", fl! {sz: sz, rd: rd, rn: rn}));
        }
        if rmode == 1 && (opcode == 6 || opcode == 7) && ptype == 2 && sf != 0 {
            if opcode == 6 {
                return Some(("fmov_tx", fl! {sz: 8, hi: 1, rd: rd, rn: rn}));
            }
            return Some(("fmov_hx", fl! {rd: rd, rn: rn}));
        }
        if ptype == 2 {
            return None;
        }
        if rmode == 0 && (opcode == 2 || opcode == 3) {
            return Some(("cvtf", fl! {ftype: ptype, sf: sf, uns: opcode & 1, fbits: 0, rd: rd, rn: rn}));
        }
        let rnd: Option<I> = match (rmode, opcode) {
            (0, 0) | (0, 1) => Some(0),
            (1, 0) | (1, 1) => Some(1),
            (2, 0) | (2, 1) => Some(2),
            (3, 0) | (3, 1) => Some(3),
            (0, 4) | (0, 5) => Some(4),
            _ => None,
        };
        if let Some(r) = rnd {
            return Some(("fcvti", fl! {ftype: ptype, sf: sf, rm: r, uns: opcode & 1, fbits: 0, rd: rd, rn: rn}));
        }
        return None;
    }
    if sf != 0 || ptype == 2 {
        return None;
    }
    if b(w, 14, 10) == 0b10000 {
        let kind = b(w, 20, 15);
        if matches!(kind, 0 | 1 | 2 | 3 | 8 | 9 | 10 | 11 | 12 | 14 | 15) {
            return Some(("fp1", fl! {ftype: ptype, kind: kind, rd: rd, rn: rn}));
        }
        if matches!(kind, 4 | 5 | 7) {
            let dst = match kind {
                4 => 0,
                5 => 1,
                _ => 3,
            };
            if dst == ptype {
                return None;
            }
            return Some(("fp1", fl! {ftype: ptype, kind: kind, rd: rd, rn: rn}));
        }
        return None;
    }
    if b(w, 13, 10) == 0b1000 && b(w, 15, 14) == 0 {
        let opc2 = b(w, 4, 0);
        if !matches!(opc2, 0 | 8 | 16 | 24) {
            return None;
        }
        let zero = (opc2 >> 3) & 1;
        if zero != 0 && rm != 0 {
            return None;
        }
        return Some(("fcmp", fl! {ftype: ptype, e: (opc2 >> 4) & 1, zero: zero, rn: rn, rm: rm}));
    }
    if b(w, 12, 10) == 0b100 {
        if b(w, 9, 5) != 0 {
            return None;
        }
        return Some(("fmovi", fl! {rd: rd, imm: vfp_expand_imm(ptype, b(w,20,13))}));
    }
    let low = b(w, 11, 10);
    if low == 1 {
        return Some(("fccmp", fl! {ftype: ptype, e: b(w,4,4), cond: b(w,15,12), nzcv: b(w,3,0), rn: rn, rm: rm}));
    }
    if low == 2 {
        let opc = b(w, 15, 12);
        if opc > 8 {
            return None;
        }
        return Some(("fp2", fl! {ftype: ptype, kind: opc, rd: rd, rn: rn, rm: rm}));
    }
    if low == 3 {
        return Some(("fcsel", fl! {ftype: ptype, cond: b(w,15,12), rd: rd, rn: rn, rm: rm}));
    }
    None
}

// (U, size[1], opcode) -> (rm, uns)
fn cvt_misc(u: I, s1: I, opc: I) -> Option<(I, I)> {
    match (u, s1, opc) {
        (0, 0, 0b11010) => Some((0, 0)),
        (0, 0, 0b11011) => Some((2, 0)),
        (0, 0, 0b11100) => Some((4, 0)),
        (0, 1, 0b11010) => Some((1, 0)),
        (0, 1, 0b11011) => Some((3, 0)),
        (1, 0, 0b11010) => Some((0, 1)),
        (1, 0, 0b11011) => Some((2, 1)),
        (1, 0, 0b11100) => Some((4, 1)),
        (1, 1, 0b11010) => Some((1, 1)),
        (1, 1, 0b11011) => Some((3, 1)),
        _ => None,
    }
}

fn cmpz(u: I, opc: I) -> Option<I> {
    match (u, opc) {
        (0, 0b01100) => Some(0),
        (1, 0b01100) => Some(1),
        (0, 0b01101) => Some(2),
        (1, 0b01101) => Some(3),
        (0, 0b01110) => Some(4),
        _ => None,
    }
}

fn pair(s1: I, opc: I) -> Option<I> {
    match (s1, opc) {
        (0, 0b01101) => Some(0),
        (0, 0b01100) => Some(1),
        (0, 0b01111) => Some(2),
        (1, 0b01100) => Some(3),
        (1, 0b01111) => Some(4),
        _ => None,
    }
}

fn same(u: I, s1: I, opc: I) -> Option<I> {
    match (u, s1, opc) {
        (0, 0, 0b11011) => Some(1),
        (0, 0, 0b11100) => Some(4),
        (0, 0, 0b11111) => Some(2),
        (0, 1, 0b11111) => Some(3),
        (1, 0, 0b11100) => Some(5),
        (1, 0, 0b11101) => Some(7),
        (1, 1, 0b11010) => Some(0),
        (1, 1, 0b11100) => Some(6),
        (1, 1, 0b11101) => Some(8),
        _ => None,
    }
}

fn simd_scalar(w: u32) -> R {
    let u = b(w, 29, 29);
    let size = b(w, 23, 22);
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    let sz = size & 1;
    if b(w, 28, 24) == 0b11111 {
        let opc = b(w, 15, 12);
        if b(w, 10, 10) != 0 || size < 2 {
            return None;
        }
        let (h, l) = (b(w, 11, 11), b(w, 21, 21));
        let idx;
        if sz == 0 {
            idx = (h << 1) | l;
        } else {
            if l != 0 {
                return None;
            }
            idx = h;
        }
        let kind: Option<I> = match opc {
            0b0001 => Some(0),
            0b0101 => Some(1),
            0b1001 => Some(if u != 0 { 3 } else { 2 }),
            _ => None,
        };
        let kind = kind?;
        if u != 0 && opc != 0b1001 {
            return None;
        }
        return Some(("felem", fl! {ftype: sz, kind: kind, idx: idx, rd: rd, rn: rn, rm: rm}));
    }
    if b(w, 29, 29) == 0 && b(w, 23, 21) == 0 && b(w, 15, 15) == 0 && b(w, 14, 11) == 0 && b(w, 10, 10) == 1 {
        let imm5 = b(w, 20, 16);
        for (s, n, bl) in [(1, 1, 1), (2, 2, 2), (4, 4, 3), (8, 8, 4)] {
            if imm5 & s != 0 {
                return Some(("dup_s", fl! {sz: n, idx: imm5 >> bl, rd: rd, rn: rn}));
            }
        }
        return None;
    }
    let b21 = b(w, 21, 21);
    let b1110 = b(w, 11, 10);
    if b21 != 0 && b1110 == 2 && b(w, 20, 17) == 0 {
        let opc = b(w, 16, 12);
        let s1 = size >> 1;
        if opc == 0b11101 && s1 == 0 {
            return Some(("cvtf_v", fl! {ftype: sz, sf: sz, uns: u, fbits: 0, rd: rd, rn: rn}));
        }
        if let Some(k) = cvt_misc(u, s1, opc) {
            return Some(("fcvti_v", fl! {ftype: sz, sf: sz, rm: k.0, uns: k.1, rd: rd, rn: rn}));
        }
        if s1 == 1 && (opc == 0b01100 || opc == 0b01101 || opc == 0b01110) {
            if let Some(kk) = cmpz(u, opc) {
                return Some(("fcmz", fl! {ftype: sz, kind: kk, rd: rd, rn: rn}));
            }
        }
        if s1 == 1 && opc == 0b11101 {
            return Some(("fest", fl! {ftype: sz, kind: if u != 0 { 1 } else { 0 }, rd: rd, rn: rn}));
        }
        if s1 == 1 && opc == 0b11111 && u == 0 {
            return Some(("fest", fl! {ftype: sz, kind: 2, rd: rd, rn: rn}));
        }
        return None;
    }
    if b21 != 0 && b1110 == 2 && b(w, 20, 17) == 0b1000 {
        let opc = b(w, 16, 12);
        if u == 0 && size == 3 && opc == 0b11011 {
            return Some(("addp_s", fl! {rd: rd, rn: rn}));
        }
        let k = pair(size >> 1, opc);
        if u == 1 {
            if let Some(k) = k {
                return Some(("fpair", fl! {ftype: sz, kind: k, rd: rd, rn: rn}));
            }
        }
        return None;
    }
    if b21 != 0 && b(w, 10, 10) == 1 {
        let opc = b(w, 15, 11);
        if let Some(k) = same(u, size >> 1, opc) {
            return Some(("f3same", fl! {ftype: sz, kind: k, rd: rd, rn: rn, rm: rm}));
        }
    }
    None
}
