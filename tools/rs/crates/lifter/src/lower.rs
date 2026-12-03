//! Decoded instruction -> IR op (port of tools/lifter/lower.py and lower_crypto.py).
use crate::dec::{self, bit_length, ones, un, Unsupported, D, M64};
use crate::fields::{F, I};
use crate::fl;
use crate::ops;
use crate::{simd_a, simd_b};

pub const CONTROL: [&str; 10] = ["b", "bl", "cbz", "tbz", "bcond", "br", "blr", "ret", "svc", "brk"];

pub fn is_control(nm: &str) -> bool {
    matches!(nm, "b" | "bl" | "cbz" | "tbz" | "bcond" | "br" | "blr" | "ret" | "svc" | "brk")
}

/// ARM DecodeBitMasks(immediate=FALSE): returns (wmask, tmask).
pub fn bit_masks(n: I, imms: I, immr: I, datasize: u32) -> Result<(I, I), Unsupported> {
    let combined = (n << 6) | (!imms & 0x3F);
    let length = bit_length(combined) as i32 - 1;
    if length < 1 {
        return un("bitmask");
    }
    let length = length as u32;
    let levels = ones(length);
    let (s, r) = (imms & levels, immr & levels);
    let dd = ((s - r) & 0x3F) & levels;
    let esize = 1u32 << length;
    let mut welem = ones(s as u32 + 1) as u128;
    if r != 0 {
        let r = r as u32;
        welem = ((welem >> r) | (welem << (esize - r))) & (ones(esize) as u128);
    }
    let telem = ones(dd as u32 + 1) as u128;
    let (mut w, mut t) = (0u128, 0u128);
    for i in 0..(datasize / esize) {
        w |= welem << (i * esize);
        t |= telem << (i * esize);
    }
    let m = ones(datasize) as u128;
    Ok(((w & m) as I, (t & m) as I))
}

fn mk(sf: I) -> I {
    if sf != 0 {
        M64
    } else {
        0xFFFF_FFFF
    }
}

/// lower(d): Ok(Some((name, fields))) or Ok(None) when the decoded op has no lowering (the Python returns (None, d)).
pub fn lower(dd: &D) -> Result<Option<(&'static str, F)>, Unsupported> {
    let o = dd.op;
    let d = &dd.f;
    if is_control(o) {
        return Ok(Some((o, d.clone())));
    }
    let g = |k: &str| d.get(k);
    Ok(Some(match o {
        "adrp" | "adr" => ("movi", fl! {rd: g("rd"), imm: g("val")}),
        "addsub_imm" => (
            if g("s") != 0 { "addsubs_imm" } else { "addsub_imm" },
            fl! {sf: g("sf"), sub: g("sub"), rd: g("rd"), rn: g("rn"), imm: g("imm")},
        ),
        "log_imm" => {
            if g("opc") == 3 {
                ("ands_imm", fl! {sf: g("sf"), rd: g("rd"), rn: g("rn"), imm: g("imm")})
            } else {
                ("log_imm", fl! {sf: g("sf"), opc: g("opc"), rd: g("rd"), rn: g("rn"), imm: g("imm")})
            }
        }
        "movw" => {
            let v = g("imm") << g("shift");
            match g("opc") {
                0 => ("movi", fl! {rd: g("rd"), imm: (!v) & mk(g("sf"))}),
                2 => ("movi", fl! {rd: g("rd"), imm: v}),
                _ => ("movk", fl! {sf: g("sf"), rd: g("rd"), imm: g("imm"), shift: g("shift")}),
            }
        }
        "bfm" => {
            let sf = g("sf");
            let (w, t) = bit_masks(sf, g("imms"), g("immr"), if sf != 0 { 64 } else { 32 })?;
            (
                "bfm",
                fl! {sf: sf, opc: g("opc"), rd: g("rd"), rn: g("rn"), immr: g("immr"), imms: g("imms"), wmask: w, tmask: t},
            )
        }
        "extr" => ("extr", fl! {sf: g("sf"), rd: g("rd"), rn: g("rn"), rm: g("rm"), lsb: g("lsb")}),
        "log_reg" => {
            let mut f = fl! {sf: g("sf"), shift: g("shift"), neg: g("neg"), rd: g("rd"), rn: g("rn"), rm: g("rm"), amt: g("amt")};
            if g("opc") == 3 {
                ("ands_reg", f)
            } else {
                f.set("opc", g("opc"));
                ("log_reg", f)
            }
        }
        "addsub_reg" => (
            if g("s") != 0 { "addsubs_reg" } else { "addsub_reg" },
            fl! {sf: g("sf"), sub: g("sub"), shift: g("shift"), rd: g("rd"), rn: g("rn"), rm: g("rm"), amt: g("amt")},
        ),
        "addsub_ext" => (
            if g("s") != 0 { "addsubs_ext" } else { "addsub_ext" },
            fl! {sf: g("sf"), sub: g("sub"), option: g("option"), amt: g("amt"), rd: g("rd"), rn: g("rn"), rm: g("rm")},
        ),
        "adc" => (
            if g("s") != 0 { "adcs" } else { "adc" },
            fl! {sf: g("sf"), sub: g("sub"), rd: g("rd"), rn: g("rn"), rm: g("rm")},
        ),
        "ccmp" => {
            let mut f = fl! {sf: g("sf"), sub: g("sub"), cond: g("cond"), nzcv: g("nzcv"), rn: g("rn")};
            if g("isimm") != 0 {
                f.set("imm", g("rm"));
                ("ccmp_imm", f)
            } else {
                f.set("rm", g("rm"));
                ("ccmp_reg", f)
            }
        }
        "csel" => ("csel", fl! {sf: g("sf"), kind: g("kind"), cond: g("cond"), rd: g("rd"), rn: g("rn"), rm: g("rm")}),
        "dp2" => ("dp2", fl! {sf: g("sf"), kind: g("kind"), rd: g("rd"), rn: g("rn"), rm: g("rm")}),
        "dp1" => ("dp1", fl! {sf: g("sf"), kind: g("kind"), rd: g("rd"), rn: g("rn")}),
        "dp3" => ("dp3", fl! {sf: g("sf"), kind: g("kind"), rd: g("rd"), rn: g("rn"), rm: g("rm"), ra: g("ra")}),
        "nop" => ("nop", F::new()),
        "clrex" => ("clrex", F::new()),
        "dmb" => ("dmb", fl! {crm: g("crm")}),
        "mrs" => ("mrs", fl! {rt: g("rt"), sysreg: g("sysreg")}),
        "msr" => ("msr", fl! {rt: g("rt"), sysreg: g("sysreg")}),
        "ldar" | "stlr" | "ldxr" => (o, fl! {sz: 1i128 << g("size"), rt: g("rt"), rn: g("rn")}),
        "stxr" => ("stxr", fl! {sz: 1i128 << g("size"), rs: g("rs"), rt: g("rt"), rn: g("rn")}),
        "ldxp" => ("ldxp", fl! {sz: g("size"), rt: g("rt"), rt2: g("rt2"), rn: g("rn")}),
        "stxp" => ("stxp", fl! {sz: g("size"), rs: g("rs"), rt: g("rt"), rt2: g("rt2"), rn: g("rn")}),
        "atomic" => ("atomic", fl! {sz: 1i128 << g("size"), opc: g("opc"), rs: g("rs"), rt: g("rt"), rn: g("rn")}),
        "cas" => ("cas", fl! {sz: 1i128 << g("size"), rs: g("rs"), rt: g("rt"), rn: g("rn")}),
        "casp" => ("casp", fl! {sz: g("size"), rs: g("rs"), rs2: g("rs") + 1, rt: g("rt"), rt2: g("rt") + 1, rn: g("rn")}),
        "ldr_lit" => {
            if g("v") != 0 {
                ("ldlitv", fl! {sz: g("nbytes"), rt: g("rt"), addr: g("addr")})
            } else {
                ("ldlit", fl! {sz: g("nbytes"), sgn: g("signed"), d64: g("dst64"), rt: g("rt"), addr: g("addr")})
            }
        }
        "ldp" | "stp" => {
            let wb = g("wb");
            let v = g("v") != 0;
            let mut f = fl! {sz: g("nbytes"), rt: g("rt"), rt2: g("rt2"), rn: g("rn"), imm: g("imm")};
            if o == "ldp" && !v {
                f.set("sgn", g("signed"));
            }
            let nm = match (o == "ldp", v, wb != 0) {
                (true, false, false) => "ldp",
                (true, false, true) => "ldp_wb",
                (true, true, false) => "ldpv",
                (true, true, true) => "ldpv_wb",
                (false, false, false) => "stp",
                (false, false, true) => "stp_wb",
                (false, true, false) => "stpv",
                (false, true, true) => "stpv_wb",
            };
            if wb != 0 {
                f.set("wb", wb);
            }
            (nm, f)
        }
        "ldr" | "str" => {
            let wb = g("wb");
            let v = g("v") != 0;
            let mut f = fl! {sz: g("nbytes"), rt: g("rt"), rn: g("rn")};
            if o == "ldr" && !v {
                f.set("sgn", g("signed"));
                f.set("d64", g("dst64"));
            }
            let isx = d.has("rm");
            let nm = if isx {
                f.set("opt", g("option"));
                f.set("amt", g("amt"));
                f.set("rm", g("rm"));
                match (o == "ldr", v) {
                    (true, false) => "ld_x",
                    (true, true) => "ldv_x",
                    (false, false) => "st_x",
                    (false, true) => "stv_x",
                }
            } else {
                f.set("imm", g("imm"));
                match (o == "ldr", v, wb != 0) {
                    (true, false, false) => "ld",
                    (true, false, true) => "ld_wb",
                    (true, true, false) => "ldv",
                    (true, true, true) => "ldv_wb",
                    (false, false, false) => "st",
                    (false, false, true) => "st_wb",
                    (false, true, false) => "stv",
                    (false, true, true) => "stv_wb",
                }
            };
            if !isx && wb != 0 {
                f.set("wb", wb);
            }
            (nm, f)
        }
        _ => return Ok(None),
    }))
}

/// lower_crypto.decode_lower
pub fn crypto_decode(w: u32) -> Option<(&'static str, F)> {
    let (rd, rn, rm) = ((w & 31) as I, ((w >> 5) & 31) as I, ((w >> 16) & 31) as I);
    if w & 0x7FE0E000 == 0x1AC04000 {
        let size = (w >> 10) & 3;
        if (w >> 31) == (size == 3) as u32 {
            return Some(("crc32", fl! {rd: rd, rn: rn, rm: rm, size: 1i128 << size, castagnoli: (w >> 12) & 1}));
        }
    }
    if w & 0xFFFF0C00 == 0x4E280800 {
        let name = match (w >> 12) & 15 {
            4 => Some("aese"),
            5 => Some("aesd"),
            6 => Some("aesmc"),
            7 => Some("aesimc"),
            _ => None,
        };
        if let Some(n) = name {
            return Some((n, fl! {rd: rd, rn: rn}));
        }
    }
    if w & 0xFFFE0C00 == 0x5E280800 {
        let name = match (w >> 12) & 31 {
            0 => Some("sha1h"),
            1 => Some("sha1su1"),
            2 => Some("sha256su0"),
            _ => None,
        };
        if let Some(n) = name {
            return Some((n, fl! {rd: rd, rn: rn}));
        }
    }
    if w & 0xFFE08C00 == 0x5E000000 {
        let names = ["sha1c", "sha1p", "sha1m", "sha1su0", "sha256h", "sha256h2", "sha256su1"];
        let kind = ((w >> 12) & 7) as usize;
        if kind < names.len() {
            return Some((names[kind], fl! {rd: rd, rn: rn, rm: rm}));
        }
    }
    if w & 0xBF20FC00 == 0x0E20E000 {
        let size = (w >> 22) & 3;
        if size == 0 || size == 3 {
            return Some(("pmull", fl! {rd: rd, rn: rn, rm: rm, high: (w >> 30) & 1, wide: (size == 3) as u32}));
        }
    }
    None
}

/// Decode one word to (opname, fields) or Unsupported(reason).
pub fn decode_any(w: u32, pc: u64) -> Result<(&'static str, F), Unsupported> {
    let reason;
    if w == 0xE7FFDEFE || w == 0 {
        return Ok(("brk", fl! {imm: if w != 0 { 0x1DEFE } else { 0x20000 }}));
    }
    match dec::decode(w, pc) {
        Ok(d) => match lower(&d) {
            Ok(Some(r)) => return Ok(r),
            Ok(None) => reason = format!("base decoded {} without lowering", d.op),
            Err(e) => reason = e.0,
        },
        Err(e) => reason = e.0,
    }
    if let Some(r) = crypto_decode(w) {
        return Ok(r);
    }
    let e = ops::ext();
    if e.simd_a {
        if let Some(r) = simd_a::decode_lower(w) {
            return Ok(r);
        }
    }
    if e.simd_b {
        if let Some(r) = simd_b::decode_lower(w) {
            return Ok(r);
        }
    }
    Err(Unsupported(reason))
}
