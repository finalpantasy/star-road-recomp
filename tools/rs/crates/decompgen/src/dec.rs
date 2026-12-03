//! A64 decoder subset, a port of tools/lifter/dec.py. Our own code.
//!
//! Every Unsupported rule of the Python decoder is kept (a function that holds an instruction the Python decoder
//! rejects is skipped by the generator), but only the operations the decompgen patterns read keep their fields; every
//! other valid instruction is `Other`.

pub type R = Result<Insn, ()>;

#[derive(Clone, Debug)]
pub enum Insn {
    Ret { rn: u32 },
    Movw { sf: u32, opc: u32, rd: u32, imm: u64, shift: u32 },
    LogReg { sf: u32, opc: u32, shift: u32, neg: u32, rd: u32, rn: u32, rm: u32, amt: u32 },
    LogImm { sf: u32, opc: u32, rd: u32, rn: u32, imm: u64 },
    Mem(Mem),
    Cbz { sf: u32, nz: u32, rt: u32, target: u64 },
    AddSubImm { sf: u32, sub: u32, s: u32, rd: u32, rn: u32, imm: u64 },
    AddSubReg { sf: u32, sub: u32, s: u32, shift: u32, rd: u32, rn: u32, rm: u32, amt: u32 },
    Csel { sf: u32, kind: u32, rd: u32, rn: u32, rm: u32, cond: u32 },
    FmovImm { dbl: u32, rd: u32, imm8: u32 },
    FmovGen { to_gen: bool, sf: u32, rd: u32, rn: u32 },
    Vzero { q: u32, rd: u32 },
    Other,
}

#[derive(Clone, Debug)]
pub struct Mem {
    pub load: bool,
    pub v: u32,
    pub nbytes: u32,
    pub signed: bool,
    pub dst64: bool,
    pub rt: u32,
    pub rn: u32,
    pub imm: i64,
    pub wb: bool,
    pub rm: bool,
}

fn b(w: u32, hi: u32, lo: u32) -> u32 {
    (w >> lo) & (((1u64 << (hi - lo + 1)) - 1) as u32)
}

fn sext(v: u32, bits: u32) -> i64 {
    let m = 1i64 << (bits - 1);
    ((v as i64) ^ m) - m
}

fn ones(n: u32) -> u128 {
    (1u128 << n) - 1
}

fn decode_bit_masks(n: u32, imms: u32, immr: u32, datasize: u32) -> Result<u64, ()> {
    let combined = (n << 6) | (!imms & 0x3F);
    let length = 32 - combined.leading_zeros() as i32 - 1;
    if length < 1 {
        return Err(());
    }
    let length = length as u32;
    let levels = ones(length) as u32;
    let s = imms & levels;
    let r = immr & levels;
    if s == levels {
        return Err(());
    }
    let esize = 1u32 << length;
    let mut welem = ones(s + 1);
    if r != 0 {
        welem = ((welem >> r) | (welem << (esize - r))) & ones(esize);
    }
    let mut out: u128 = 0;
    for i in 0..(datasize / esize) {
        out |= welem << (i * esize);
    }
    Ok((out & ones(datasize)) as u64)
}

pub fn decode(w: u32, pc: u64) -> R {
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
        return dp_reg(w);
    }
    if op0 & 0b0111 == 0b0111 {
        return fp(w);
    }
    Err(())
}

fn dp_imm(w: u32, _pc: u64) -> R {
    let sf = b(w, 31, 31);
    let rd = b(w, 4, 0);
    let rn = b(w, 9, 5);
    let k = b(w, 28, 23);
    if b(w, 28, 24) == 0b10000 {
        return Ok(Insn::Other);
    }
    if k == 0b100010 {
        let imm = (b(w, 21, 10) as u64) << if b(w, 22, 22) != 0 { 12 } else { 0 };
        return Ok(Insn::AddSubImm { sf, sub: b(w, 30, 30), s: b(w, 29, 29), rd, rn, imm });
    }
    if k == 0b100100 {
        let ds = if sf != 0 { 64 } else { 32 };
        if sf == 0 && b(w, 22, 22) != 0 {
            return Err(());
        }
        let imm = decode_bit_masks(b(w, 22, 22), b(w, 15, 10), b(w, 21, 16), ds)?;
        return Ok(Insn::LogImm { sf, opc: b(w, 30, 29), rd, rn, imm });
    }
    if k == 0b100101 {
        let opc = b(w, 30, 29);
        if opc == 1 {
            return Err(());
        }
        let hw = b(w, 22, 21);
        if sf == 0 && hw > 1 {
            return Err(());
        }
        return Ok(Insn::Movw { sf, opc, rd, imm: b(w, 20, 5) as u64, shift: hw * 16 });
    }
    if k == 0b100110 {
        if b(w, 30, 29) == 3 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if k == 0b100111 {
        if b(w, 30, 29) != 0 || b(w, 21, 21) != 0 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    Err(())
}

fn branch_sys(w: u32, pc: u64) -> R {
    if b(w, 30, 26) == 0b00101 {
        return Ok(Insn::Other);
    }
    if b(w, 30, 25) == 0b011010 {
        let tgt = pc.wrapping_add((sext(b(w, 23, 5), 19) << 2) as u64);
        return Ok(Insn::Cbz { sf: b(w, 31, 31), nz: b(w, 24, 24), rt: b(w, 4, 0), target: tgt });
    }
    if b(w, 30, 25) == 0b011011 {
        return Ok(Insn::Other);
    }
    if b(w, 31, 24) == 0b01010100 && b(w, 4, 4) == 0 {
        return Ok(Insn::Other);
    }
    if b(w, 31, 21) == 0b11010100000 && b(w, 4, 0) == 1 {
        return Ok(Insn::Other);
    }
    if b(w, 31, 21) == 0b11010100001 && b(w, 4, 0) == 0 {
        return Ok(Insn::Other);
    }
    if b(w, 31, 25) == 0b1101011 {
        let opc = b(w, 24, 21);
        if b(w, 20, 16) != 0x1F || b(w, 15, 10) != 0 || b(w, 4, 0) != 0 {
            return Err(());
        }
        let rn = b(w, 9, 5);
        return match opc {
            0 | 1 => Ok(Insn::Other),
            2 => Ok(Insn::Ret { rn }),
            _ => Err(()),
        };
    }
    if b(w, 31, 22) == 0b1101010100 {
        if w & 0xFFFFF01F == 0xD503201F
            || w & 0xFFFFF0FF == 0xD50330BF
            || w & 0xFFFFF0FF == 0xD503309F
            || w & 0xFFFFF0FF == 0xD50330DF
            || w & 0xFFFFF0FF == 0xD503305F
        {
            return Ok(Insn::Other);
        }
        if b(w, 20, 20) == 1 {
            return Ok(Insn::Other);
        }
        return Err(());
    }
    Err(())
}

fn ldst(w: u32, _pc: u64) -> R {
    let rt = b(w, 4, 0);
    let rn = b(w, 9, 5);
    let size = b(w, 31, 30);
    let v = b(w, 26, 26);
    if b(w, 29, 24) == 0b001000 {
        let (o2, o0) = (b(w, 23, 23), b(w, 15, 15));
        let o1 = b(w, 21, 21);
        if o1 != 0 {
            return Ok(Insn::Other);
        }
        if o2 == 0 {
            return Ok(Insn::Other);
        }
        if o0 == 0 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if b(w, 29, 27) == 0b011 && b(w, 25, 24) == 0 {
        let opc = size;
        if v != 0 && opc == 3 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if b(w, 29, 27) == 0b101 {
        let opc = size;
        let l = b(w, 22, 22);
        if v != 0 {
            if opc == 3 {
                return Err(());
            }
        } else if opc == 3 || (opc == 1 && l == 0) {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if b(w, 29, 27) == 0b111 {
        let opc = b(w, 23, 22);
        let nbytes;
        let load;
        let signed;
        let dst64;
        if v != 0 {
            nbytes = if size == 0 && opc & 2 != 0 { 16 } else { 1u32 << size };
            if opc & 2 != 0 && size != 0 {
                return Err(());
            }
            load = opc & 1 != 0;
            signed = false;
            dst64 = true;
        } else {
            nbytes = 1u32 << size;
            match opc {
                0 => {
                    load = false;
                    signed = false;
                    dst64 = true;
                }
                1 => {
                    load = true;
                    signed = false;
                    dst64 = true;
                }
                2 => {
                    if size == 3 {
                        return Ok(Insn::Other);
                    }
                    load = true;
                    signed = true;
                    dst64 = true;
                }
                _ => {
                    if size >= 2 {
                        return Err(());
                    }
                    load = true;
                    signed = true;
                    dst64 = false;
                }
            }
        }
        let mk = |imm: i64, wb: bool, rm: bool| Insn::Mem(Mem { load, v, nbytes, signed, dst64, rt, rn, imm, wb, rm });
        if b(w, 25, 24) == 0b01 {
            return Ok(mk((b(w, 21, 10) as i64) * nbytes as i64, false, false));
        }
        if b(w, 25, 24) == 0b00 {
            if b(w, 21, 21) == 0 {
                let m = b(w, 11, 10);
                return Ok(mk(sext(b(w, 20, 12), 9), m == 1 || m == 3, false));
            }
            if b(w, 11, 10) == 0b10 {
                let option = b(w, 15, 13);
                if option & 2 == 0 {
                    return Err(());
                }
                return Ok(mk(0, false, true));
            }
            if b(w, 11, 10) == 0 && b(w, 21, 21) == 1 {
                let (o3, opc3) = (b(w, 15, 15), b(w, 14, 12));
                if o3 == 0 || opc3 == 0 {
                    return Ok(Insn::Other);
                }
            }
            return Err(());
        }
        return Err(());
    }
    Err(())
}

fn dp_reg(w: u32) -> R {
    let sf = b(w, 31, 31);
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    if b(w, 28, 24) == 0b01010 {
        return Ok(Insn::LogReg { sf, opc: b(w, 30, 29), shift: b(w, 23, 22), neg: b(w, 21, 21), rd, rn, rm, amt: b(w, 15, 10) });
    }
    if b(w, 28, 24) == 0b01011 {
        if b(w, 21, 21) == 0 {
            if b(w, 23, 22) == 3 {
                return Err(());
            }
            return Ok(Insn::AddSubReg { sf, sub: b(w, 30, 30), s: b(w, 29, 29), shift: b(w, 23, 22), rd, rn, rm, amt: b(w, 15, 10) });
        }
        if b(w, 23, 22) != 0 || b(w, 12, 10) > 4 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    let k = b(w, 28, 21);
    if k == 0b11010000 && b(w, 15, 10) == 0 {
        return Ok(Insn::Other);
    }
    if k == 0b11010010 {
        if b(w, 29, 29) == 0 || b(w, 10, 10) != 0 || b(w, 4, 4) != 0 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if k == 0b11010100 {
        if b(w, 29, 29) != 0 || b(w, 11, 11) != 0 {
            return Err(());
        }
        return Ok(Insn::Csel { sf, kind: (b(w, 30, 30) << 1) | b(w, 10, 10), rd, rn, rm, cond: b(w, 15, 12) });
    }
    if k == 0b11010110 {
        let opcode = b(w, 15, 10);
        if b(w, 30, 30) == 0 {
            if !matches!(opcode, 2 | 3 | 8 | 9 | 10 | 11) || b(w, 29, 29) != 0 {
                return Err(());
            }
            return Ok(Insn::Other);
        }
        if rm != 0 {
            return Err(());
        }
        if opcode > 5 {
            return Err(());
        }
        // rev64 with sf = 0 is unsupported
        if opcode == 3 && sf == 0 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if b(w, 28, 24) == 0b11011 {
        if b(w, 30, 29) != 0 {
            return Err(());
        }
        let (op31, o0) = (b(w, 23, 21), b(w, 15, 15));
        let ok = matches!((op31, o0), (0, 0) | (0, 1) | (1, 0) | (1, 1) | (2, 0) | (5, 0) | (5, 1) | (6, 0));
        if !ok || (op31 != 0 && sf == 0) {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    Err(())
}

fn fp(w: u32) -> R {
    let (rd, rn, rm) = (b(w, 4, 0), b(w, 9, 5), b(w, 20, 16));
    if w & 0xBFE0FC00 == 0x0EA01C00 && rm == rn {
        return Ok(Insn::Other);
    }
    if w & 0xBFFFFFE0 == 0x2F00E400 {
        return Ok(Insn::Vzero { q: b(w, 30, 30), rd });
    }
    if b(w, 30, 30) != 0 || b(w, 29, 29) != 0 {
        return Err(());
    }
    let ptype = b(w, 23, 22);
    if b(w, 28, 24) == 0b11111 {
        if ptype > 1 {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if b(w, 28, 24) != 0b11110 {
        return Err(());
    }
    let sf = b(w, 31, 31);
    if b(w, 21, 21) != 0 && b(w, 15, 10) == 0 {
        let (rmode, opcode) = (b(w, 20, 19), b(w, 18, 16));
        if ptype > 1 {
            return Err(());
        }
        if rmode == 0 && (opcode == 6 || opcode == 7) {
            if (sf != 0 && ptype == 0) || (sf == 0 && ptype != 0) {
                return Err(());
            }
            return Ok(Insn::FmovGen { to_gen: opcode == 6, sf, rd, rn });
        }
        if rmode == 0 && (opcode == 2 || opcode == 3) {
            return Ok(Insn::Other);
        }
        let ok = matches!((rmode, opcode), (3, 0) | (3, 1) | (0, 0) | (0, 1) | (1, 0) | (1, 1) | (2, 0) | (2, 1) | (0, 4) | (0, 5));
        if ok {
            return Ok(Insn::Other);
        }
        return Err(());
    }
    if ptype > 1 {
        return Err(());
    }
    if b(w, 21, 21) != 0 && b(w, 14, 10) == 0b10000 {
        let opcode = b(w, 20, 15);
        if matches!(opcode, 0 | 1 | 2 | 3 | 4 | 5 | 8 | 9 | 10 | 11 | 12 | 14 | 15) {
            return Ok(Insn::Other);
        }
        return Err(());
    }
    if b(w, 21, 21) != 0 && b(w, 13, 10) == 0b1000 && b(w, 15, 14) == 0 {
        let opc2 = b(w, 4, 0);
        if !matches!(opc2, 0 | 8 | 16 | 24) {
            return Err(());
        }
        return Ok(Insn::Other);
    }
    if b(w, 21, 21) != 0 && b(w, 12, 10) == 0b100 && b(w, 9, 5) == 0 {
        return Ok(Insn::FmovImm { dbl: ptype, rd, imm8: b(w, 20, 13) });
    }
    if b(w, 21, 21) != 0 && b(w, 11, 10) == 0b10 {
        let opcode = b(w, 15, 12);
        if opcode <= 8 {
            return Ok(Insn::Other);
        }
        return Err(());
    }
    if b(w, 21, 21) != 0 && b(w, 11, 10) == 0b11 {
        return Ok(Insn::Other);
    }
    Err(())
}
