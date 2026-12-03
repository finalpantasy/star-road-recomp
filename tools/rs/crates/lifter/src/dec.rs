//! A64 base decoder (port of tools/lifter/dec.py). Produces the decoded dict as `D` (op name plus fields); a field the
//! Python set to None is simply absent, string-valued fields are replaced by the number the lowering maps them to.
use crate::fields::{F, I};
use crate::fl;

#[derive(Debug, Clone)]
pub struct Unsupported(pub String);

pub fn un<T>(s: &str) -> Result<T, Unsupported> {
    Err(Unsupported(s.to_string()))
}

#[derive(Clone, Debug)]
pub struct D {
    pub op: &'static str,
    pub f: F,
}

fn d(op: &'static str, f: F) -> Result<D, Unsupported> {
    Ok(D { op, f })
}

pub fn b(w: u32, hi: u32, lo: u32) -> I {
    ((w >> lo) & (((1u64 << (hi - lo + 1)) - 1) as u32)) as I
}

pub fn sext(v: I, bits: u32) -> I {
    let m: I = 1 << (bits - 1);
    (v ^ m) - m
}

pub fn ones(n: u32) -> I {
    (1i128 << n) - 1
}

pub fn bit_length(v: I) -> u32 {
    128 - (v as u128).leading_zeros()
}

pub const M64: I = 0xFFFF_FFFF_FFFF_FFFF;

/// ARM DecodeBitMasks for logical immediates: returns wmask.
pub fn decode_bit_masks(n: I, imms: I, immr: I, datasize: u32) -> Result<I, Unsupported> {
    let combined = (n << 6) | (!imms & 0x3F);
    let length = bit_length(combined) as i32 - 1;
    if length < 1 {
        return un("bitmask");
    }
    let length = length as u32;
    let levels = ones(length);
    let s = imms & levels;
    let r = immr & levels;
    if s == levels {
        return un("bitmask reserved");
    }
    let esize = 1u32 << length;
    let mut welem = (ones(s as u32 + 1)) as u128;
    if r != 0 {
        let r = r as u32;
        welem = ((welem >> r) | (welem << (esize - r))) & (ones(esize) as u128);
    }
    let mut out: u128 = 0;
    for i in 0..(datasize / esize) {
        out |= welem << (i * esize);
    }
    Ok((out & (ones(datasize) as u128)) as I)
}

pub fn decode(w: u32, pc: u64) -> Result<D, Unsupported> {
    let op0 = b(w, 28, 25);
    if op0 == 0b1000 || op0 == 0b1001 {
        return dp_imm(w, pc);
    }
    if op0 == 0b1010 || op0 == 0b1011 {
        return branch_sys(w, pc);
    }
    if op0 & 0b0101 == 0b0100 {
        return ldst(w, pc);
    }
    if op0 & 0b0111 == 0b0101 {
        return dp_reg(w, pc);
    }
    if op0 & 0b0111 == 0b0111 {
        return fp(w, pc);
    }
    un(&format!("op0 {:x}", op0))
}

fn dp_imm(w: u32, pc: u64) -> Result<D, Unsupported> {
    let sf = b(w, 31, 31);
    let rd = b(w, 4, 0);
    let rn = b(w, 9, 5);
    let k = b(w, 28, 23);
    if b(w, 28, 24) == 0b10000 {
        let imm = sext((b(w, 23, 5) << 2) | b(w, 30, 29), 21);
        if b(w, 31, 31) != 0 {
            let val = (((pc & !0xFFF) as I) + (imm << 12)) & M64;
            return d("adrp", fl! {rd: rd, val: val});
        }
        let val = (pc as I + imm) & M64;
        return d("adr", fl! {rd: rd, val: val});
    }
    if k == 0b100010 {
        let imm = b(w, 21, 10) << (if b(w, 22, 22) != 0 { 12 } else { 0 });
        return d("addsub_imm", fl! {sf: sf, sub: b(w,30,30), s: b(w,29,29), rd: rd, rn: rn, imm: imm});
    }
    if k == 0b100100 {
        let ds = if sf != 0 { 64 } else { 32 };
        if sf == 0 && b(w, 22, 22) != 0 {
            return un("logimm N");
        }
        let imm = decode_bit_masks(b(w, 22, 22), b(w, 15, 10), b(w, 21, 16), ds)?;
        return d("log_imm", fl! {sf: sf, opc: b(w,30,29), rd: rd, rn: rn, imm: imm});
    }
    if k == 0b100101 {
        let opc = b(w, 30, 29);
        if opc == 1 {
            return un("movw opc");
        }
        let hw = b(w, 22, 21);
        if sf == 0 && hw > 1 {
            return un("movw hw");
        }
        return d("movw", fl! {sf: sf, opc: opc, rd: rd, imm: b(w,20,5), shift: hw * 16});
    }
    if k == 0b100110 {
        let opc = b(w, 30, 29);
        if opc == 3 {
            return un("bfm opc");
        }
        return d("bfm", fl! {sf: sf, opc: opc, rd: rd, rn: rn, immr: b(w,21,16), imms: b(w,15,10)});
    }
    if k == 0b100111 {
        if b(w, 30, 29) != 0 || b(w, 21, 21) != 0 {
            return un("extr");
        }
        return d("extr", fl! {sf: sf, rd: rd, rn: rn, rm: b(w,20,16), lsb: b(w,15,10)});
    }
    un("dpimm")
}

fn branch_sys(w: u32, pc: u64) -> Result<D, Unsupported> {
    let pcv = pc as I;
    if b(w, 30, 26) == 0b00101 {
        let tgt = (pcv + (sext(b(w, 25, 0), 26) << 2)) & M64;
        return d(if b(w, 31, 31) != 0 { "bl" } else { "b" }, fl! {target: tgt});
    }
    if b(w, 30, 25) == 0b011010 {
        let tgt = (pcv + (sext(b(w, 23, 5), 19) << 2)) & M64;
        return d("cbz", fl! {sf: b(w,31,31), nz: b(w,24,24), rt: b(w,4,0), target: tgt});
    }
    if b(w, 30, 25) == 0b011011 {
        let tgt = (pcv + (sext(b(w, 18, 5), 14) << 2)) & M64;
        let bit = (b(w, 31, 31) << 5) | b(w, 23, 19);
        return d("tbz", fl! {nz: b(w,24,24), rt: b(w,4,0), bit: bit, target: tgt});
    }
    if b(w, 31, 24) == 0b01010100 && b(w, 4, 4) == 0 {
        let tgt = (pcv + (sext(b(w, 23, 5), 19) << 2)) & M64;
        return d("bcond", fl! {cond: b(w,3,0), target: tgt});
    }
    if b(w, 31, 21) == 0b11010100000 && b(w, 4, 0) == 1 {
        return d("svc", fl! {imm: b(w,20,5)});
    }
    if b(w, 31, 21) == 0b11010100001 && b(w, 4, 0) == 0 {
        return d("brk", fl! {imm: b(w,20,5)});
    }
    if b(w, 31, 25) == 0b1101011 {
        let opc = b(w, 24, 21);
        if b(w, 20, 16) != 0x1F || b(w, 15, 10) != 0 || b(w, 4, 0) != 0 {
            return un("brreg");
        }
        let rn = b(w, 9, 5);
        return match opc {
            0 => d("br", fl! {rn: rn}),
            1 => d("blr", fl! {rn: rn}),
            2 => d("ret", fl! {rn: rn}),
            _ => un("brreg opc"),
        };
    }
    if b(w, 31, 22) == 0b1101010100 {
        if w & 0xFFFFF01F == 0xD503201F {
            return d("nop", F::new());
        }
        if w & 0xFFFFF0FF == 0xD50330BF {
            return d("dmb", fl! {crm: b(w,11,8)});
        }
        if w & 0xFFFFF0FF == 0xD503309F {
            return d("dmb", fl! {crm: b(w,11,8)});
        }
        if w & 0xFFFFF0FF == 0xD50330DF {
            return d("nop", F::new());
        }
        if w & 0xFFFFF0FF == 0xD503305F {
            return d("clrex", F::new());
        }
        let l = b(w, 21, 21);
        if b(w, 20, 20) == 1 {
            let sysreg = b(w, 20, 5);
            return d(if l != 0 { "mrs" } else { "msr" }, fl! {sysreg: sysreg, rt: b(w,4,0)});
        }
        return un("system");
    }
    un("branch/sys")
}

fn wbmode(m: I) -> I {
    // {0: None, 1: "post", 2: None, 3: "pre"} mapped through lower._WB (None 0, post 1, pre 2)
    match m {
        1 => 1,
        3 => 2,
        _ => 0,
    }
}

fn ldst(w: u32, pc: u64) -> Result<D, Unsupported> {
    let rt = b(w, 4, 0);
    let rn = b(w, 9, 5);
    let size = b(w, 31, 30);
    let v = b(w, 26, 26);
    if b(w, 29, 24) == 0b001000 {
        let (o2, l, o1, o0) = (b(w, 23, 23), b(w, 22, 22), b(w, 21, 21), b(w, 15, 15));
        if o1 != 0 {
            let (rs, rt2) = (b(w, 20, 16), b(w, 14, 10));
            if o2 == 1 {
                return d("cas", fl! {size: size, rs: rs, rt: rt, rn: rn});
            }
            let sz8 = if b(w, 30, 30) != 0 { 8 } else { 4 };
            if b(w, 31, 31) != 0 {
                return d(if l != 0 { "ldxp" } else { "stxp" }, fl! {size: sz8, rt: rt, rt2: rt2, rn: rn, rs: rs});
            }
            return d("casp", fl! {size: sz8, rs: rs, rt: rt, rn: rn});
        }
        if o2 == 0 {
            return d(if l != 0 { "ldxr" } else { "stxr" }, fl! {size: size, rt: rt, rn: rn, rs: b(w,20,16), ordered: o0});
        }
        if o0 == 0 {
            return un("ldlar");
        }
        return d(if l != 0 { "ldar" } else { "stlr" }, fl! {size: size, rt: rt, rn: rn});
    }
    if b(w, 29, 27) == 0b011 && b(w, 25, 24) == 0 {
        let opc = size;
        let addr = (pc as I + (sext(b(w, 23, 5), 19) << 2)) & M64;
        if v != 0 {
            if opc == 3 {
                return un("ldr lit v");
            }
            let nb = [4, 8, 16][opc as usize];
            return d("ldr_lit", fl! {v: 1, nbytes: nb, signed: 0, rt: rt, addr: addr});
        }
        if opc == 3 {
            return d("nop", F::new());
        }
        let nb = [4, 8, 4][opc as usize];
        return d("ldr_lit", fl! {v: 0, nbytes: nb, signed: (opc == 2), dst64: (opc != 0), rt: rt, addr: addr});
    }
    if b(w, 29, 27) == 0b101 {
        let mode = b(w, 25, 23);
        let opc = size;
        let l = b(w, 22, 22);
        let (nbytes, signed): (I, I);
        if v != 0 {
            if opc == 3 {
                return un("ldp v opc");
            }
            nbytes = [4, 8, 16][opc as usize];
            signed = 0;
        } else {
            if opc == 3 || (opc == 1 && l == 0) {
                return un("ldp opc");
            }
            nbytes = if opc == 2 { 8 } else { 4 };
            signed = (opc == 1) as I;
        }
        let imm = sext(b(w, 21, 15), 7) * nbytes;
        let wb = wbmode(mode);
        return d(
            if l != 0 { "ldp" } else { "stp" },
            fl! {v: v, nbytes: nbytes, signed: signed, rt: rt, rt2: b(w,14,10), rn: rn, imm: imm, wb: wb},
        );
    }
    if b(w, 29, 27) == 0b111 {
        let opc = b(w, 23, 22);
        let (load, nbytes, signed, dst64, vv): (bool, I, I, I, I);
        if v != 0 {
            nbytes = if size == 0 && (opc & 2) != 0 { 16 } else { 1 << size };
            if opc & 2 != 0 && size != 0 {
                return un("ldr v opc");
            }
            load = opc & 1 != 0;
            signed = 0;
            dst64 = 1;
            vv = 1;
        } else {
            nbytes = 1 << size;
            vv = 0;
            if opc == 0 {
                load = false;
                signed = 0;
                dst64 = 1;
            } else if opc == 1 {
                load = true;
                signed = 0;
                dst64 = 1;
            } else if opc == 2 {
                if size == 3 {
                    return d("nop", F::new());
                }
                load = true;
                signed = 1;
                dst64 = 1;
            } else {
                if size >= 2 {
                    return un("ldrs opc");
                }
                load = true;
                signed = 1;
                dst64 = 0;
            }
        }
        let opn = if load { "ldr" } else { "str" };
        let mut base = fl! {rt: rt, rn: rn, v: vv, nbytes: nbytes, signed: signed, dst64: dst64};
        if b(w, 25, 24) == 0b01 {
            base.set("imm", b(w, 21, 10) * nbytes);
            base.set("wb", 0);
            return d(opn, base);
        }
        if b(w, 25, 24) == 0b00 {
            if b(w, 21, 21) == 0 {
                let m = b(w, 11, 10);
                base.set("imm", sext(b(w, 20, 12), 9));
                base.set("wb", wbmode(m));
                return d(opn, base);
            }
            if b(w, 11, 10) == 0b10 {
                let option = b(w, 15, 13);
                if option & 2 == 0 {
                    return un("ldr regoff opt");
                }
                let amt = if b(w, 12, 12) != 0 { (bit_length(nbytes) - 1) as I } else { 0 };
                base.set("rm", b(w, 20, 16));
                base.set("option", option);
                base.set("amt", amt);
                base.set("imm", 0);
                base.set("wb", 0);
                return d(opn, base);
            }
            if b(w, 11, 10) == 0 && b(w, 21, 21) == 1 {
                let (o3, opc3) = (b(w, 15, 15), b(w, 14, 12));
                if o3 == 0 {
                    return d("atomic", fl! {size: size, opc: opc3, rs: b(w,20,16), rt: rt, rn: rn});
                }
                if opc3 == 0 {
                    return d("atomic", fl! {size: size, opc: 8, rs: b(w,20,16), rt: rt, rn: rn});
                }
            }
            return un("lse atomic");
        }
        return un("ldst 111");
    }
    un("ldst")
}

fn dp_reg(w: u32, _pc: u64) -> Result<D, Unsupported> {
    let sf = b(w, 31, 31);
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    if b(w, 28, 24) == 0b01010 {
        return d(
            "log_reg",
            fl! {sf: sf, opc: b(w,30,29), shift: b(w,23,22), neg: b(w,21,21), rd: rd, rn: rn, rm: rm, amt: b(w,15,10)},
        );
    }
    if b(w, 28, 24) == 0b01011 {
        if b(w, 21, 21) == 0 {
            if b(w, 23, 22) == 3 {
                return un("addsub shift");
            }
            return d(
                "addsub_reg",
                fl! {sf: sf, sub: b(w,30,30), s: b(w,29,29), shift: b(w,23,22), rd: rd, rn: rn, rm: rm, amt: b(w,15,10)},
            );
        }
        if b(w, 23, 22) != 0 || b(w, 12, 10) > 4 {
            return un("addsub ext");
        }
        return d(
            "addsub_ext",
            fl! {sf: sf, sub: b(w,30,30), s: b(w,29,29), option: b(w,15,13), amt: b(w,12,10), rd: rd, rn: rn, rm: rm},
        );
    }
    let k = b(w, 28, 21);
    if k == 0b11010000 && b(w, 15, 10) == 0 {
        return d("adc", fl! {sf: sf, sub: b(w,30,30), s: b(w,29,29), rd: rd, rn: rn, rm: rm});
    }
    if k == 0b11010010 {
        if b(w, 29, 29) == 0 || b(w, 10, 10) != 0 || b(w, 4, 4) != 0 {
            return un("ccmp");
        }
        return d(
            "ccmp",
            fl! {sf: sf, sub: b(w,30,30), isimm: b(w,11,11), rm: rm, cond: b(w,15,12), rn: rn, nzcv: b(w,3,0)},
        );
    }
    if k == 0b11010100 {
        if b(w, 29, 29) != 0 || b(w, 11, 11) != 0 {
            return un("csel");
        }
        return d("csel", fl! {sf: sf, kind: (b(w,30,30) << 1) | b(w,10,10), rd: rd, rn: rn, rm: rm, cond: b(w,15,12)});
    }
    if k == 0b11010110 {
        let opcode = b(w, 15, 10);
        if b(w, 30, 30) == 0 {
            if !matches!(opcode, 2 | 3 | 8 | 9 | 10 | 11) || b(w, 29, 29) != 0 {
                return un("dp2");
            }
            return d("dp2", fl! {sf: sf, kind: opcode, rd: rd, rn: rn, rm: rm});
        }
        if rm != 0 {
            return un("dp1");
        }
        if !matches!(opcode, 0 | 1 | 2 | 3 | 4 | 5) {
            return un("dp1 op");
        }
        if sf == 0 && opcode == 3 {
            return un("rev64 w");
        }
        return d("dp1", fl! {sf: sf, kind: opcode, rd: rd, rn: rn});
    }
    if b(w, 28, 24) == 0b11011 {
        if b(w, 30, 29) != 0 {
            return un("dp3");
        }
        let (op31, o0) = (b(w, 23, 21), b(w, 15, 15));
        let kind: Option<I> = match (op31, o0) {
            (0, 0) => Some(0),
            (0, 1) => Some(1),
            (1, 0) => Some(2),
            (1, 1) => Some(3),
            (2, 0) => Some(4),
            (5, 0) => Some(5),
            (5, 1) => Some(6),
            (6, 0) => Some(7),
            _ => None,
        };
        match kind {
            Some(k) if !(op31 != 0 && sf == 0) => {
                return d("dp3", fl! {sf: sf, kind: k, rd: rd, rn: rn, rm: rm, ra: b(w,14,10)});
            }
            _ => return un("dp3 op"),
        }
    }
    un("dpreg")
}

/// The scalar FP and SIMD forms the base decoder recognises; the lowering never handles them (the extension decoders
/// do), so only the op name matters. The Unsupported cases keep the Python reasons.
fn fp(w: u32, _pc: u64) -> Result<D, Unsupported> {
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    let _ = (rd, rn, rm);
    if w & 0xBFE0FC00 == 0x0EA01C00 && rm == rn {
        return d("vmov", F::new());
    }
    if w & 0xBFFFFFE0 == 0x2F00E400 {
        return d("vzero", F::new());
    }
    if b(w, 30, 30) != 0 || b(w, 29, 29) != 0 {
        return un("simd");
    }
    let ptype = b(w, 23, 22);
    if b(w, 28, 24) == 0b11111 {
        if ptype > 1 {
            return un("fp3 type");
        }
        return d("fp3", F::new());
    }
    if b(w, 28, 24) != 0b11110 {
        return un("simd");
    }
    let sf = b(w, 31, 31);
    if b(w, 21, 21) != 0 && b(w, 15, 10) == 0 {
        let (rmode, opcode) = (b(w, 20, 19), b(w, 18, 16));
        if ptype > 1 {
            return un("fpint type");
        }
        if rmode == 0 && (opcode == 6 || opcode == 7) {
            if (sf != 0 && ptype == 0) || (sf == 0 && ptype != 0) {
                return un("fmov size");
            }
            return d("fmov_gen", F::new());
        }
        if rmode == 0 && (opcode == 2 || opcode == 3) {
            return d("cvtf", F::new());
        }
        let ok = matches!(
            (rmode, opcode),
            (3, 0) | (3, 1) | (0, 0) | (0, 1) | (1, 0) | (1, 1) | (2, 0) | (2, 1) | (0, 4) | (0, 5)
        );
        if ok {
            return d("fcvti", F::new());
        }
        return un("fpint");
    }
    if ptype > 1 {
        return un("fp half");
    }
    if b(w, 21, 21) != 0 && b(w, 14, 10) == 0b10000 {
        let opcode = b(w, 20, 15);
        if !matches!(opcode, 0 | 1 | 2 | 3 | 4 | 5 | 8 | 9 | 10 | 11 | 12 | 14 | 15) {
            return un("fp1");
        }
        return d("fp1", F::new());
    }
    if b(w, 21, 21) != 0 && b(w, 13, 10) == 0b1000 && b(w, 15, 14) == 0 {
        let opc2 = b(w, 4, 0);
        if !matches!(opc2, 0 | 8 | 16 | 24) {
            return un("fcmp");
        }
        return d("fcmp", F::new());
    }
    if b(w, 21, 21) != 0 && b(w, 12, 10) == 0b100 && b(w, 9, 5) == 0 {
        return d("fmov_imm", F::new());
    }
    if b(w, 21, 21) != 0 && b(w, 11, 10) == 0b10 {
        let opcode = b(w, 15, 12);
        if opcode > 8 {
            return un("fp2");
        }
        return d("fp2", F::new());
    }
    if b(w, 21, 21) != 0 && b(w, 11, 10) == 0b11 {
        return d("fcsel", F::new());
    }
    un("fp")
}
