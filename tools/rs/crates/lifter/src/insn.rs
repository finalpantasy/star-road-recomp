//! Decoded instruction records shared by the lifter and the jump-table matchers.
use crate::dec::M64;
use crate::fields::{F, I};
use crate::lower;
use crate::ops;

pub const DIRTY_SP: u32 = 31;
pub const MASK_ALL: u64 = u64::MAX;

pub fn bit_x(n: u32) -> u64 {
    1u64 << n
}

pub fn bit_v(n: u32) -> u64 {
    1u64 << (32 + n)
}

/// MASK_RET: result registers, callee-saved x19..x29 and v0..v15
pub fn mask_ret() -> u64 {
    let mut m = 0u64;
    for i in 0..8 {
        m |= bit_x(i);
    }
    for i in 19..30 {
        m |= bit_x(i);
    }
    for i in 0..16 {
        m |= bit_v(i);
    }
    m
}

#[derive(Clone, Debug)]
pub struct Insn {
    pub a: u64,
    pub nm: Option<&'static str>,
    pub f: F,
    /// reason when nm is None
    pub why: String,
    /// (reads, writes) register masks for non control ops
    pub rw: Option<(u64, u64)>,
}

/// op_regs: (reads, writes) as bitmasks over x0..x30, sp (bit 31), v0..v31 (bits 32..63). None for ops not in the table.
pub fn op_regs(name: &str, f: &F) -> Option<(u64, u64)> {
    let def = ops::try_lookup(name)?;
    let (mut r, mut w) = (0u64, 0u64);
    for fld in def.fields {
        if fld.kind != ops::K::Reg {
            continue;
        }
        let n = f.get(fld.name) as u32;
        let bit = if fld.rtype == b'v' {
            bit_v(n)
        } else if n == 31 {
            if fld.rtype == b'x' {
                continue;
            }
            1u64 << DIRTY_SP
        } else {
            bit_x(n)
        };
        if fld.role.contains(&b'R') {
            r |= bit;
        }
        if fld.role.contains(&b'W') {
            w |= bit;
        }
    }
    Some((r, w))
}

pub fn decode_range(words: &[u32], base: u64, start: u64, end: u64) -> Vec<Insn> {
    let mut out = Vec::with_capacity(((end - start) / 4) as usize);
    let mut a = start;
    while a < end {
        let w = words[((a - base) >> 2) as usize];
        match lower::decode_any(w, a) {
            Ok((nm, f)) => {
                let rw = op_regs(nm, &f);
                out.push(Insn { a, nm: Some(nm), f, why: String::new(), rw });
            }
            Err(e) => out.push(Insn { a, nm: None, f: F::new(), why: e.0, rw: None }),
        }
        a += 4;
    }
    out
}

pub fn fmt_imm(v: I) -> String {
    if v < 0 {
        if v > -(1i128 << 63) {
            return format!("{}ll", v);
        }
        return format!("(s64)0x{:x}ull", (v & (M64 as I)) as u64);
    }
    if v >= 1i128 << 63 {
        return format!("0x{:x}ull", v);
    }
    if v < 10 {
        format!("{}", v)
    } else {
        format!("0x{:x}", v)
    }
}

pub fn emit_op(name: &str, f: &F) -> String {
    let def = ops::lookup(name);
    let mut s = String::from("OP_");
    s.push_str(name);
    s.push('(');
    for (i, fld) in def.fields.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        let v = f.get(fld.name);
        if fld.kind == ops::K::Imm {
            s.push_str(&fmt_imm(v));
        } else {
            s.push_str(&v.to_string());
        }
    }
    s.push_str(");");
    s
}

pub fn valid_decode(w: u32, pc: u64) -> bool {
    lower::decode_any(w, pc).is_ok()
}
