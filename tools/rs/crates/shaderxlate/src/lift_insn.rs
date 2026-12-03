//! Per-instruction lifting (the `i_*` methods of lift.py).

use crate::decoder::{sext, Inst};
use crate::ir::*;
use crate::lift::*;

fn tex_dims(c: u32) -> (&'static str, bool) {
    match c {
        0 => ("1d", false),
        1 => ("1d", true),
        2 => ("2d", false),
        3 => ("2d", true),
        4 => ("3d", false),
        5 => ("3d", true),
        6 => ("cube", false),
        _ => ("cube", true),
    }
}

fn dim_coords(d: &str) -> usize {
    match d {
        "1d" => 1,
        "2d" => 2,
        "3d" => 3,
        "cube" => 3,
        "2dms" => 2,
        _ => panic!("dim {}", d),
    }
}

fn su_dims(c: u32) -> Option<(&'static str, bool)> {
    match c {
        0 => Some(("1d", false)),
        2 => Some(("1d", true)),
        3 => Some(("2d", false)),
        4 => Some(("2d", true)),
        5 => Some(("3d", false)),
        _ => None,
    }
}

fn ls_size(c: u32) -> Option<(u32, bool)> {
    match c {
        0 => Some((8, false)),
        1 => Some((8, true)),
        2 => Some((16, false)),
        3 => Some((16, true)),
        4 => Some((32, false)),
        5 => Some((64, false)),
        6 => Some((128, false)),
        _ => None,
    }
}

const SB_ALIGN: u32 = 256;

impl Lifter {
    pub(crate) fn lift_inst(&mut self, i: &Inst) -> R<()> {
        let name = i.name.unwrap();
        match name {
            "mov" => self.i_mov(i),
            "mov32i" => self.i_mov32i(i),
            "sel" => self.i_sel(i),
            "s2r" => self.i_s2r(i),
            "fadd" | "fadd32i" => self.i_fadd(i),
            "fmul" | "fmul32i" => self.i_fmul(i),
            "ffma" | "ffma32i" => self.i_ffma(i),
            "fmnmx" => self.i_fmnmx(i),
            "mufu" => self.i_mufu(i),
            "rro" => self.i_rro(i),
            "fsetp" => self.i_fsetp(i),
            "fset" => self.i_fset(i),
            "fcmp" => self.i_fcmp(i),
            "f2f" => self.i_f2f(i),
            "f2i" => self.i_f2i(i),
            "i2f" => self.i_i2f(i),
            "i2i" => self.i_i2i(i),
            "iadd" | "iadd32i" => self.i_iadd(i),
            "iadd3" => self.i_iadd3(i),
            "iscadd" | "iscadd32i" => self.i_iscadd(i),
            "xmad" => self.i_xmad(i),
            "isetp" => self.i_isetp(i),
            "iset" => self.i_iset(i),
            "imnmx" => self.i_imnmx(i),
            "vsetp" => self.i_vsetp(i),
            "vmad" => self.i_vmad(i),
            "vmnmx" => self.i_vmnmx(i),
            "lop" | "lop32i" => self.i_lop(i),
            "lop3" => self.i_lop3(i),
            "shl" => self.i_shl(i),
            "shr" => self.i_shr(i),
            "bfe" => self.i_bfe(i),
            "bfi" => self.i_bfi(i),
            "popc" => self.i_popc(i),
            "flo" => self.i_flo(i),
            "pset" => self.i_pset(i),
            "psetp" => self.i_psetp(i),
            "p2r" => un("P2R".into()),
            "r2p" => un("R2P".into()),
            "hadd2" => self.i_hadd2(i),
            "hmul2" => self.i_hmul2(i),
            "hfma2" => self.i_hfma2(i),
            "hsetp2" => self.i_hsetp2(i),
            "ldc" => self.i_ldc(i),
            "ldl" => self.i_ldl(i),
            "stl" => self.i_stl(i),
            "ldg" => self.i_ldg(i),
            "stg" => un("STG (global memory)".into()),
            "ald" => self.i_ald(i),
            "isberd" => self.i_isberd(i),
            "out" => self.i_out(i),
            "ast" => self.i_ast(i),
            "ipa" => self.i_ipa(i),
            "shfl" => self.i_shfl(i),
            "fswzadd" => self.i_fswzadd(i),
            "vote" => un("VOTE".into()),
            "tex_b" => self.tex_common(i, "tex"),
            "tld_b" => self.tex_common(i, "tld"),
            "tld4_b" => self.tex_common(i, "tld4"),
            "txq_b" => self.txq_common(i, true),
            "txq" => self.txq_common(i, false),
            "tex" => un("TEX (bound)".into()),
            "texs" => un("TEXS".into()),
            "sust_b" => self.i_sust_b(i),
            _ => un(format!("opcode {} at {}", name, hex(i.addr as i64))),
        }
    }

    // moves
    fn i_mov(&mut self, i: &Inst) -> R<()> {
        let v = self.opbu(i)?;
        if (i.form == "R" || i.form == "C") && i.f(39, 4) != 0xF {
            return un("MOV quad mask".into());
        }
        self.rset(i.rd(), v);
        Ok(())
    }

    fn i_mov32i(&mut self, i: &Inst) -> R<()> {
        if i.f(12, 4) != 0xF {
            return un("MOV32I quad mask".into());
        }
        let v = self.cu(i.imm32() as i64);
        let a = self.o(v).attr.int();
        self.fnc.ops[v].sym = Some(Sym::Imm(a as u32));
        self.rset(i.rd(), v);
        Ok(())
    }

    fn i_sel(&mut self, i: &Inst) -> R<()> {
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let c = self.pget(i.f(39, 3), i.b(42));
        let r = self.emit("select", Ty::U32, &[c, a, b], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_s2r(&mut self, i: &Inst) -> R<()> {
        let sr = i.f(20, 8);
        let v = match sr {
            0 => {
                self.info.uses_subgroup = true;
                self.emit("builtin", Ty::U32, &[], Attr::S("lane_id"))
            }
            30 | 31 => self.cu(0),         // W-scale factors: only feed the VTG cull vote
            18 => self.cu(F32_ONE as i64), // Y direction
            19 => self.cu(0),              // thread kill
            29 => {
                let c = if self.p.stage == "fs" || self.p.stage == "cs" { 0 } else { 3 << 16 };
                self.cu(c)
            }
            17 => self.emit("builtin", Ty::U32, &[], Attr::S("invocation_id")),
            33..=35 => {
                let nm: &'static str = ["tid0", "tid1", "tid2"][(sr - 33) as usize];
                self.emit("builtin", Ty::U32, &[], Attr::S(nm))
            }
            37..=39 => {
                let nm: &'static str = ["ctaid0", "ctaid1", "ctaid2"][(sr - 37) as usize];
                self.emit("builtin", Ty::U32, &[], Attr::S(nm))
            }
            _ => return un(format!("S2R SR{}", sr)),
        };
        self.rset(i.rd(), v);
        Ok(())
    }

    // float arithmetic
    fn i_fadd(&mut self, i: &Inst) -> R<()> {
        let (a, b, sat);
        if i.form == "I32" {
            let r = self.rget(i.ra());
            a = self.fneg_abs(r, i.b(56), i.b(54));
            let o = self.opbu(i)?;
            b = self.fneg_abs(o, i.b(53), i.b(57));
            sat = false;
        } else {
            let r = self.rget(i.ra());
            a = self.fneg_abs(r, i.b(48), i.b(46));
            let o = self.opbf(i)?;
            b = self.fneg_abs(o, i.b(45), i.b(49));
            sat = i.b(50);
        }
        let mut r = self.emit("fadd", Ty::F32, &[a, b], Attr::None);
        if sat {
            r = self.sat(r);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_fmul(&mut self, i: &Inst) -> R<()> {
        let (a, b, sat, fmz, scale);
        if i.form == "I32" {
            a = self.fr(i.ra());
            let o = self.opbu(i)?;
            b = self.bc_f(o);
            sat = i.b(55);
            fmz = i.f(53, 2);
            scale = 0;
        } else {
            let r = self.rget(i.ra());
            a = self.fneg_abs(r, i.b(48), false);
            let o = self.opbf(i)?;
            b = self.bc_f(o);
            sat = i.b(50);
            fmz = i.f(44, 2);
            scale = i.f(41, 3);
        }
        let mut r = self.fmz_mul(a, b, fmz);
        if scale != 0 {
            let mul = match scale {
                1 => 0.5f32,
                2 => 0.25,
                3 => 0.125,
                4 => 8.0,
                5 => 4.0,
                6 => 2.0,
                _ => return un(format!("FMUL scale {}", scale)),
            };
            let c = self.fconst(mul);
            r = self.emit("fmul", Ty::F32, &[r, c], Attr::None);
        }
        if sat {
            r = self.sat(r);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_ffma(&mut self, i: &Inst) -> R<()> {
        let mut a = self.fr(i.ra());
        let (b, mut c, nega, negc, sat, fmz);
        if i.form == "I32" {
            let o = self.opbu(i)?;
            b = self.bc_f(o);
            c = self.fr(i.rd());
            nega = i.b(56);
            negc = i.b(57);
            sat = i.b(55);
            fmz = i.f(53, 2);
        } else {
            if i.form == "RC" {
                // RC: b is register Rc, c is the cbuf
                b = self.fr(i.rc());
                let cb = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
                c = self.bc_f(cb);
            } else {
                let o = self.opbf(i)?;
                b = self.bc_f(o);
                c = self.fr(i.rc());
            }
            nega = i.b(48);
            negc = i.b(49);
            sat = i.b(50);
            fmz = i.f(53, 2);
        }
        if nega {
            a = self.emit("fneg", Ty::F32, &[a], Attr::None);
        }
        if negc {
            c = self.emit("fneg", Ty::F32, &[c], Attr::None);
        }
        let mut r;
        if (fmz == 1 || fmz == 2) && !self.compat.no_fmz {
            // FFMA stays fused (one rounding); FMZ only changes the case where a or b is zero:
            // 0 * anything = +0, so the result is 0 + c
            let z = self.fconst(0.0);
            let az = self.emit("fcmp", Ty::Bool, &[a, z], Attr::I(2));
            let bz = self.emit("fcmp", Ty::Bool, &[b, z], Attr::I(2));
            let anyz = self.emit("lor", Ty::Bool, &[az, bz], Attr::None);
            let zc = self.emit("fadd", Ty::F32, &[z, c], Attr::None);
            let fm = self.emit("ffma", Ty::F32, &[a, b, c], Attr::None);
            r = self.emit("select", Ty::F32, &[anyz, zc, fm], Attr::None);
        } else {
            r = self.emit("ffma", Ty::F32, &[a, b, c], Attr::None);
        }
        if sat {
            r = self.sat(r);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_fmnmx(&mut self, i: &Inst) -> R<()> {
        let ra = self.rget(i.ra());
        let a = self.fneg_abs(ra, i.b(48), i.b(46));
        let o = self.opbf(i)?;
        let b = self.fneg_abs(o, i.b(45), i.b(49));
        let p = self.pget(i.f(39, 3), i.b(42));
        let mn = self.emit("fmin", Ty::F32, &[a, b], Attr::None);
        let mx = self.emit("fmax", Ty::F32, &[a, b], Attr::None);
        let r = self.emit("select", Ty::F32, &[p, mn, mx], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_mufu(&mut self, i: &Inst) -> R<()> {
        let op = i.f(20, 4);
        let ra = self.rget(i.ra());
        let a = self.fneg_abs(ra, i.b(48), i.b(46));
        let name = match op {
            0 => "fcos",
            1 => "fsin",
            2 => "fex2",
            3 => "flg2",
            4 => "frcp",
            5 => "frsq",
            8 => "fsqrt",
            _ => return un(format!("MUFU op {}", op)),
        };
        let mut r = self.emit(name, Ty::F32, &[a], Attr::None);
        if i.b(50) {
            r = self.sat(r);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_rro(&mut self, i: &Inst) -> R<()> {
        // RRO prepares the operand of MUFU.SIN/COS/EX2; MUFU takes radians/plain values after it.
        let o = self.opbf(i)?;
        let b = self.fneg_abs(o, i.b(45), i.b(49));
        self.rset(i.rd(), b);
        Ok(())
    }

    fn i_fsetp(&mut self, i: &Inst) -> R<()> {
        let ra = self.rget(i.ra());
        let a = self.fneg_abs(ra, i.b(43), i.b(7));
        let o = self.opbf(i)?;
        let b = self.fneg_abs(o, i.b(6), i.b(44));
        let r = self.fcomp(a, b, i.f(48, 4));
        self.setp_out(i, r, i.f(39, 3), i.b(42), i.f(45, 2))
    }

    fn i_fset(&mut self, i: &Inst) -> R<()> {
        let ra = self.rget(i.ra());
        let a = self.fneg_abs(ra, i.b(43), i.b(54));
        let o = self.opbf(i)?;
        let b = self.fneg_abs(o, i.b(53), i.b(44));
        let r = self.fcomp(a, b, i.f(48, 4));
        let p = self.pget(i.f(39, 3), i.b(42));
        let r = self.bop(r, p, i.f(45, 2))?;
        let v;
        if i.b(52) {
            let t = self.fconst(1.0);
            let f = self.fconst(0.0);
            v = self.emit("select", Ty::F32, &[r, t, f], Attr::None);
        } else {
            let t = self.cu(0xFFFF_FFFF);
            let f = self.cu(0);
            v = self.emit("select", Ty::U32, &[r, t, f], Attr::None);
        }
        self.rset(i.rd(), v);
        if i.b(47) && self.zn_cc {
            self.set_zn(v, i.b(52));
        }
        Ok(())
    }

    fn i_fcmp(&mut self, i: &Inst) -> R<()> {
        let a = self.rget(i.ra());
        let (b, c);
        if i.form == "RC" {
            b = self.rget(i.rc());
            let cb = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            c = self.bc_f(cb);
        } else {
            b = self.opbf(i)?;
            c = self.fr(i.rc());
        }
        let z = self.fconst(0.0);
        let r = self.fcomp(c, z, i.f(48, 4));
        let bu = self.bc_u(b);
        let s = self.emit("select", Ty::U32, &[r, a, bu], Attr::None);
        self.rset(i.rd(), s);
        Ok(())
    }

    // conversions
    /// F2F/F2I b operand as f32: F16 (half selected by .H1, bit 41) or F32.
    fn float_src(&mut self, i: &Inst, sf: u32) -> R<usize> {
        if sf == 1 {
            let o = self.opbu(i)?;
            return Ok(self.half_lane(o, if i.b(41) { 1 } else { 0 }));
        }
        if sf == 2 {
            let o = self.opbf(i)?;
            return Ok(self.bc_f(o));
        }
        un(format!("{} source format {}", i.name.unwrap().to_uppercase(), sf))
    }

    fn i_f2f(&mut self, i: &Inst) -> R<()> {
        let (sf, df) = (i.f(10, 2), i.f(8, 2));
        let rm = (((i.w >> 40) & 4) | ((i.w >> 39) & 3)) as u32;
        let fs = self.float_src(i, sf)?;
        let mut b = self.fneg_abs(fs, i.b(45), i.b(49));
        if df != 1 && df != 2 {
            return un(format!("F2F {}->{}", sf, df));
        }
        if sf == df {
            // same format: integer rounding modes (RN/RM/RP/RZ as floor/ceil/trunc/round-even)
            let op = match rm {
                0 => None,
                1 => Some("ffloor"),
                2 => Some("fceil"),
                3 => Some("ftrunc"),
                4 => Some("fround"),
                5 => Some("ffloor"),
                6 => Some("fceil"),
                _ => Some("ftrunc"),
            };
            if let Some(op) = op {
                b = self.emit(op, Ty::F32, &[b], Attr::None);
            }
        }
        if i.b(50) {
            b = self.sat(b);
        }
        if df == 2 {
            self.rset(i.rd(), b);
        } else {
            let z = self.fconst(0.0);
            let r = self.emit("f2h_pack", Ty::U32, &[b, z], Attr::None);
            self.rset(i.rd(), r);
        }
        Ok(())
    }

    fn i_f2i(&mut self, i: &Inst) -> R<()> {
        let sf = i.f(10, 2);
        let dfmt = (((i.w >> 10) & 4) | ((i.w >> 8) & 3)) as u32;
        let fs = self.float_src(i, sf)?;
        let b = self.fneg_abs(fs, i.b(45), i.b(49));
        let rm = i.f(39, 2);
        let op = match rm {
            0 => "fround",
            1 => "ffloor",
            2 => "fceil",
            _ => "ftrunc",
        };
        let b = self.emit(op, Ty::F32, &[b], Attr::None);
        let signed = dfmt & 4 != 0;
        let bits = [8u32, 16, 32, 64][(dfmt & 3) as usize];
        if bits == 64 {
            return un("F2I 64-bit".into());
        }
        let (lo, hi): (i64, i64) =
            if signed { (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1) } else { (0, (1i64 << bits) - 1) };
        // clamp in float (exact for these bounds except 32-bit hi, handled by the compare)
        let flo = self.fconst(lo as f32);
        let mx = self.emit("fmax", Ty::F32, &[b, flo], Attr::None);
        let mut r = self.emit(if signed { "f2s" } else { "f2u" }, Ty::U32, &[mx], Attr::None);
        let hi_f = if bits < 32 {
            hi as f32
        } else if signed {
            2147483648.0f32
        } else {
            4294967296.0f32
        };
        let hi_c = self.fconst(hi_f);
        let over = self.emit("fcmp", Ty::Bool, &[b, hi_c], Attr::I(if bits == 32 { 6 } else { 4 }));
        let hc = self.cu(hi & 0xFFFF_FFFF);
        r = self.emit("select", Ty::U32, &[over, hc, r], Attr::None);
        let nan = self.emit("fcmp", Ty::Bool, &[b, b], Attr::I(8));
        let z = self.cu(0);
        r = self.emit("select", Ty::U32, &[nan, z, r], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_i2f(&mut self, i: &Inst) -> R<()> {
        let sfmt = (((i.w >> 11) & 4) | ((i.w >> 10) & 3)) as u32;
        let dfmt = i.f(8, 2);
        if dfmt != 1 && dfmt != 2 {
            return un("I2F to F64".into());
        }
        let mut b = self.opbu(i)?;
        let sel = i.f(41, 2);
        let bits = [8u32, 16, 32, 64][(sfmt & 3) as usize];
        let signed = sfmt & 4 != 0;
        if bits == 64 {
            return un("I2F 64-bit".into());
        }
        if bits < 32 {
            let p = self.cu((sel * 8) as i64);
            let l = self.cu(bits as i64);
            b = self.emit(if signed { "bfe_s" } else { "bfe_u" }, Ty::U32, &[b, p, l], Attr::None);
        }
        if i.b(49) {
            b = self.emit("sabs", Ty::U32, &[b], Attr::None);
        }
        if i.b(45) {
            b = self.emit("ineg", Ty::U32, &[b], Attr::None);
        }
        let mut r = self.emit(if signed { "s2f" } else { "u2f" }, Ty::F32, &[b], Attr::None);
        if dfmt == 1 {
            // F16 result in H0, H1 cleared (as F2F.F16)
            let f = r;
            let z = self.fconst(0.0);
            r = self.emit("f2h_pack", Ty::U32, &[f, z], Attr::None);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_i2i(&mut self, i: &Inst) -> R<()> {
        let sfmt = (((i.w >> 11) & 4) | ((i.w >> 10) & 3)) as u32;
        let dfmt = (((i.w >> 10) & 4) | ((i.w >> 8) & 3)) as u32;
        let mut b = self.opbu(i)?;
        let sel = i.f(41, 2);
        let sb = [8u32, 16, 32, 64][(sfmt & 3) as usize];
        let db = [8u32, 16, 32, 64][(dfmt & 3) as usize];
        if sb == 64 || db == 64 {
            return un("I2I 64-bit".into());
        }
        if sb < 32 {
            let p = self.cu((sel * 8) as i64);
            let l = self.cu(sb as i64);
            b = self.emit(if sfmt & 4 != 0 { "bfe_s" } else { "bfe_u" }, Ty::U32, &[b, p, l], Attr::None);
        }
        if i.b(49) {
            b = self.emit("sabs", Ty::U32, &[b], Attr::None);
        }
        if i.b(45) {
            b = self.emit("ineg", Ty::U32, &[b], Attr::None);
        }
        if i.b(50) {
            if dfmt & 4 != 0 {
                let lo = -(1i64 << (db - 1));
                let hi = (1i64 << (db - 1)) - 1;
                let c = self.cu(lo);
                b = self.emit("smax", Ty::U32, &[b, c], Attr::None);
                let c = self.cu(hi);
                b = self.emit("smin", Ty::U32, &[b, c], Attr::None);
            } else {
                if sfmt & 4 != 0 {
                    let c = self.cu(0);
                    b = self.emit("smax", Ty::U32, &[b, c], Attr::None);
                }
                let m = if db < 32 { (1i64 << db) - 1 } else { 0xFFFF_FFFF };
                let c = self.cu(m);
                b = self.emit("umin", Ty::U32, &[b, c], Attr::None);
            }
        } else if db < 32 {
            let p = self.cu(0);
            let l = self.cu(db as i64);
            b = self.emit(if dfmt & 4 != 0 { "bfe_s" } else { "bfe_u" }, Ty::U32, &[b, p, l], Attr::None);
        }
        self.rset(i.rd(), b);
        Ok(())
    }

    // integer
    fn i_iadd(&mut self, i: &Inst) -> R<()> {
        let mut a = self.rget(i.ra());
        let mut b = self.opbu(i)?;
        let (avg, x, sat);
        if i.form == "I32" {
            avg = i.f(55, 2);
            x = i.b(53);
            sat = i.b(54);
        } else {
            avg = i.f(48, 2);
            x = i.b(43);
            sat = i.b(50);
        }
        let cc = if i.form == "I32" { i.b(52) } else { i.b(47) };
        if sat {
            return un("IADD.SAT".into());
        }
        if avg == 1 {
            b = self.emit("ineg", Ty::U32, &[b], Attr::None);
        } else if avg == 2 {
            a = self.emit("ineg", Ty::U32, &[a], Attr::None);
        }
        let mut r = self.emit("iadd", Ty::U32, &[a, b], Attr::None);
        if avg == 3 {
            if x || cc {
                return un("IADD.PO with carry".into());
            }
            let one = self.cu(1);
            r = self.emit("iadd", Ty::U32, &[r, one], Attr::None);
        }
        let mut cin: Option<usize> = None;
        if x {
            // carry-in from the CC flag written by an earlier IADD.CC (stored as predicate 'cc')
            let c = self.pget(P_CC, false);
            cin = Some(c);
            let one = self.cu(1);
            let zero = self.cu(0);
            let s = self.emit("select", Ty::U32, &[c, one, zero], Attr::None);
            r = self.emit("iadd", Ty::U32, &[r, s], Attr::None);
        }
        self.fnc.ops[r].sym = if avg == 0 && !x { self.sym_bin("add", a, b) } else { None };
        if cc {
            // unsigned carry-out of a + b (+ cin)
            let mut co = self.emit("icmp", Ty::Bool, &[r, a], Attr::S("ult"));
            if let Some(c) = cin {
                let eq = self.emit("icmp", Ty::Bool, &[r, a], Attr::S("eq"));
                let ce = self.emit("land", Ty::Bool, &[c, eq], Attr::None);
                co = self.emit("lor", Ty::Bool, &[co, ce], Attr::None);
            }
            self.pset(P_CC, co);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_iadd3(&mut self, i: &Inst) -> R<()> {
        if i.f(31, 6) != 0 || i.f(37, 2) != 0 || i.b(48) {
            return un("IADD3 with parts/shift/carry".into());
        }
        let mut a = self.rget(i.ra());
        let mut b = self.opbu(i)?;
        let mut c = self.rget(i.rc());
        if i.b(51) {
            a = self.emit("ineg", Ty::U32, &[a], Attr::None);
        }
        if i.b(50) {
            b = self.emit("ineg", Ty::U32, &[b], Attr::None);
        }
        if i.b(49) {
            c = self.emit("ineg", Ty::U32, &[c], Attr::None);
        }
        let ab = self.emit("iadd", Ty::U32, &[a, b], Attr::None);
        let r = self.emit("iadd", Ty::U32, &[ab, c], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_iscadd(&mut self, i: &Inst) -> R<()> {
        let mut a = self.rget(i.ra());
        let mut b = self.opbu(i)?;
        let (sh, avg);
        if i.form == "I32" {
            sh = i.f(53, 5);
            avg = 0;
        } else {
            sh = i.f(39, 5);
            avg = i.f(48, 2);
        }
        let c = self.cu(sh as i64);
        a = self.emit("shl", Ty::U32, &[a, c], Attr::None);
        if avg == 1 {
            b = self.emit("ineg", Ty::U32, &[b], Attr::None);
        } else if avg == 2 {
            a = self.emit("ineg", Ty::U32, &[a], Attr::None);
        } else if avg == 3 {
            return un("ISCADD.PO".into());
        }
        let r = self.emit("iadd", Ty::U32, &[a, b], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn ext16(&mut self, v: usize, high: bool, signed: bool) -> usize {
        if signed && high {
            let c = self.cu(16);
            return self.emit("sar", Ty::U32, &[v, c], Attr::None);
        }
        if signed {
            let z = self.cu(0);
            let s = self.cu(16);
            return self.emit("bfe_s", Ty::U32, &[v, z, s], Attr::None);
        }
        if high {
            let c = self.cu(16);
            return self.emit("shr", Ty::U32, &[v, c], Attr::None);
        }
        let c = self.cu(0xFFFF);
        self.emit("and", Ty::U32, &[v, c], Attr::None)
    }

    fn i_xmad(&mut self, i: &Inst) -> R<()> {
        let a = self.rget(i.ra());
        let (b, hib, mut c, cop);
        if i.form == "I" {
            b = self.cu(i.f(20, 16) as i64);
            hib = false;
            c = self.rget(i.rc());
            cop = i.f(50, 3);
        } else if i.form == "C" {
            b = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            hib = i.b(52);
            c = self.rget(i.rc());
            cop = i.f(50, 2);
        } else if i.form == "RC" {
            b = self.rget(i.rc());
            hib = i.b(52);
            c = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            cop = i.f(50, 2);
        } else {
            b = self.rget(i.rb());
            hib = i.b(35);
            c = self.rget(i.rc());
            cop = i.f(50, 3);
        }
        let (hia, sa, sb, psl, mrg, x) = (i.b(53), i.b(48), i.b(49), i.b(36), i.b(37), i.b(38));
        if x {
            return un("XMAD.X".into());
        }
        let b_raw = b;
        let ea = self.ext16(a, hia, sa);
        let eb = self.ext16(b, hib, sb);
        let mut r = self.emit("imul", Ty::U32, &[ea, eb], Attr::None);
        if psl {
            let c16 = self.cu(16);
            r = self.emit("shl", Ty::U32, &[r, c16], Attr::None);
        }
        if cop == 1 {
            let m = self.cu(0xFFFF);
            c = self.emit("and", Ty::U32, &[c, m], Attr::None);
        } else if cop == 2 {
            let s = self.cu(16);
            c = self.emit("shr", Ty::U32, &[c, s], Attr::None);
        } else if cop == 3 {
            let c31 = self.cu(31);
            let sa_ = self.emit("shr", Ty::U32, &[ea, c31], Attr::None);
            let c16 = self.cu(16);
            let adj_a = self.emit("shl", Ty::U32, &[sa_, c16], Attr::None);
            let c31b = self.cu(31);
            let sb_ = self.emit("shr", Ty::U32, &[eb, c31b], Attr::None);
            let c16b = self.cu(16);
            let adj_b = self.emit("shl", Ty::U32, &[sb_, c16b], Attr::None);
            let s = self.emit("iadd", Ty::U32, &[adj_a, adj_b], Attr::None);
            c = self.emit("isub", Ty::U32, &[c, s], Attr::None);
        } else if cop == 4 {
            let c16 = self.cu(16);
            let sh = self.emit("shl", Ty::U32, &[b_raw, c16], Attr::None);
            c = self.emit("iadd", Ty::U32, &[c, sh], Attr::None);
        } else if cop != 0 {
            return un(format!("XMAD mode {}", cop));
        }
        r = self.emit("iadd", Ty::U32, &[r, c], Attr::None);
        if mrg {
            let m = self.cu(0xFFFF);
            let lo = self.emit("and", Ty::U32, &[r, m], Attr::None);
            let c16 = self.cu(16);
            let hi = self.emit("shl", Ty::U32, &[b_raw, c16], Attr::None);
            r = self.emit("or", Ty::U32, &[lo, hi], Attr::None);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_isetp(&mut self, i: &Inst) -> R<()> {
        if i.b(43) {
            return un("ISETP.X".into());
        }
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let r = self.icomp(a, b, i.f(49, 3), i.b(48));
        self.setp_out(i, r, i.f(39, 3), i.b(42), i.f(45, 2))
    }

    fn i_iset(&mut self, i: &Inst) -> R<()> {
        if i.b(43) {
            return un("ISET.X".into());
        }
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let r = self.icomp(a, b, i.f(49, 3), i.b(48));
        let p = self.pget(i.f(39, 3), i.b(42));
        let r = self.bop(r, p, i.f(45, 2))?;
        let one = if i.b(44) { F32_ONE as i64 } else { 0xFFFF_FFFF };
        let t = self.cu(one);
        let f = self.cu(0);
        let s = self.emit("select", Ty::U32, &[r, t, f], Attr::None);
        self.rset(i.rd(), s);
        Ok(())
    }

    fn i_imnmx(&mut self, i: &Inst) -> R<()> {
        if i.f(43, 2) != 0 {
            return un("IMNMX extended mode".into());
        }
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let s = i.b(48);
        let p = self.pget(i.f(39, 3), i.b(42));
        let mn = self.emit(if s { "smin" } else { "umin" }, Ty::U32, &[a, b], Attr::None);
        let mx = self.emit(if s { "smax" } else { "umax" }, Ty::U32, &[a, b], Attr::None);
        let r = self.emit("select", Ty::U32, &[p, mn, mx], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    // ---------- video ops (VMAD, VMNMX) ----------
    /// Video operand select: bytes 0-3 (sel 0-3), halves (4, 5), word (6); +8 is signed.
    fn vsel(&mut self, v: usize, sel: u32) -> R<usize> {
        let signed = sel & 8 != 0;
        let s = sel & 7;
        if s == 6 {
            return Ok(v);
        }
        if s == 7 {
            return un(format!("video select {}", sel));
        }
        let (pos, bits) = if s < 4 { (s * 8, 8) } else { ((s - 4) * 16, 16) };
        let p = self.cu(pos as i64);
        let b = self.cu(bits as i64);
        Ok(self.emit(if signed { "bfe_s" } else { "bfe_u" }, Ty::U32, &[v, p, b], Attr::None))
    }

    fn video_ab(&mut self, i: &Inst) -> R<(usize, usize, bool, bool)> {
        let asel = (i.f(48, 1) << 3) | i.f(36, 3);
        let bsel = (i.f(49, 1) << 3) | i.f(28, 3);
        let ra = self.rget(i.ra());
        let a = self.vsel(ra, asel)?;
        let b;
        if i.b(50) {
            let rb = self.rget(i.rb());
            b = self.vsel(rb, bsel)?;
        } else {
            let mut imm = i.f(20, 16) as i64;
            if bsel & 8 != 0 {
                imm = sext(imm, 16);
            }
            b = self.cu(imm);
        }
        Ok((a, b, asel & 8 != 0, bsel & 8 != 0))
    }

    fn i_vsetp(&mut self, i: &Inst) -> R<()> {
        let (a, b, sa, sb) = self.video_ab(i)?;
        let asel = (i.f(48, 1) << 3) | i.f(36, 3);
        let bsel = (i.f(49, 1) << 3) | i.f(28, 3);
        let cmp = (i.f(47, 1) << 2) | i.f(43, 2);
        let signed;
        if sa != sb {
            if (asel & 7) == 6 || ((bsel & 7) == 6 && i.b(50)) {
                return un("VSETP mixed-sign 32-bit compare".into());
            }
            signed = true; // both are extended bytes/halves: exact as signed 32-bit values
        } else {
            signed = sa;
        }
        let r = self.icomp(a, b, cmp, signed);
        self.setp_out(i, r, i.f(39, 3), i.b(42), i.f(45, 2))
    }

    fn i_vmad(&mut self, i: &Inst) -> R<()> {
        let (a, b, _, _) = self.video_ab(i)?;
        let (avg, scale, sat) = (i.f(53, 2), i.f(51, 2), i.b(55));
        if scale != 0 || sat || i.b(47) {
            // the shifted and saturated forms need the high product word; the corpus never uses them
            return un("VMAD scale/sat/CC".into());
        }
        let mut c = self.rget(i.rc());
        if avg == 1 {
            c = self.emit("ineg", Ty::U32, &[c], Attr::None);
        }
        let mut prod = self.emit("imul", Ty::U32, &[a, b], Attr::None);
        if avg == 2 {
            prod = self.emit("ineg", Ty::U32, &[prod], Attr::None);
        }
        let mut r = self.emit("iadd", Ty::U32, &[prod, c], Attr::None);
        if avg == 3 {
            let one = self.cu(1);
            r = self.emit("iadd", Ty::U32, &[r, one], Attr::None);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_vmnmx(&mut self, i: &Inst) -> R<()> {
        let (a, b, sa, sb) = self.video_ab(i)?;
        let (mx, dfmt, sat, vop) = (i.b(56), i.b(54), i.b(55), i.f(51, 3));
        if sat || i.b(47) {
            return un("VMNMX sat/CC".into());
        }
        let mut r;
        if sa == sb {
            let nm = match (sa, mx) {
                (true, true) => "smax",
                (true, false) => "smin",
                (false, true) => "umax",
                (false, false) => "umin",
            };
            r = self.emit(nm, Ty::U32, &[a, b], Attr::None);
        } else {
            // one signed, one unsigned: a negative signed value is below every unsigned value
            let (s_v, u_v) = if sa { (a, b) } else { (b, a) };
            let z = self.cu(0);
            let neg = self.emit("icmp", Ty::Bool, &[s_v, z], Attr::S("slt"));
            let both = self.emit(if mx { "umax" } else { "umin" }, Ty::U32, &[a, b], Attr::None);
            r = self.emit("select", Ty::U32, &[neg, if mx { u_v } else { s_v }, both], Attr::None);
        }
        let c = self.rget(i.rc());
        if vop == 4 {
            r = self.emit("iadd", Ty::U32, &[r, c], Attr::None);
        } else if vop == 5 || vop == 6 {
            let nm = match (dfmt, vop == 5) {
                (true, true) => "smin",
                (true, false) => "smax",
                (false, true) => "umin",
                (false, false) => "umax",
            };
            r = self.emit(nm, Ty::U32, &[r, c], Attr::None);
        } else if vop <= 3 {
            let (pos, bits) = match vop {
                0 => (16, 16),
                1 => (0, 16),
                2 => (0, 8),
                _ => (16, 8),
            };
            let p = self.cu(pos);
            let b = self.cu(bits);
            r = self.emit("bfi", Ty::U32, &[c, r, p, b], Attr::None);
        } else {
            return un(format!("VMNMX video op {}", vop));
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn lop_core(&mut self, a: usize, b: usize, op: u32) -> usize {
        match op {
            0 => self.emit("and", Ty::U32, &[a, b], Attr::None),
            1 => self.emit("or", Ty::U32, &[a, b], Attr::None),
            2 => self.emit("xor", Ty::U32, &[a, b], Attr::None),
            _ => b,
        }
    }

    fn i_lop(&mut self, i: &Inst) -> R<()> {
        let mut a = self.rget(i.ra());
        let mut b = self.opbu(i)?;
        let (op, na, nb, x, pop);
        if i.form == "I32" {
            op = i.f(53, 2);
            na = i.b(55);
            nb = i.b(56);
            x = i.b(57);
            pop = None;
        } else {
            op = i.f(41, 2);
            na = i.b(39);
            nb = i.b(40);
            x = i.b(43);
            pop = Some(i.f(44, 2));
        }
        if x {
            return un("LOP.X".into());
        }
        if na {
            a = self.emit("not", Ty::U32, &[a], Attr::None);
        }
        if nb {
            b = self.emit("not", Ty::U32, &[b], Attr::None);
        }
        let r = self.lop_core(a, b, op);
        if op == 1 && !na && !nb {
            let s = self.sym_bin("or", a, b);
            self.fnc.ops[r].sym = s;
        } else if op == 3 && !nb {
            let s = self.o(b).sym.clone();
            self.fnc.ops[r].sym = s;
        }
        self.rset(i.rd(), r);
        if let Some(pop) = pop {
            if i.f(48, 3) != PT {
                let pv = if pop == 0 {
                    self.cb(false)
                } else if pop == 1 {
                    self.cb(true)
                } else {
                    let z = self.cu(0);
                    self.emit("icmp", Ty::Bool, &[r, z], Attr::S(if pop == 2 { "eq" } else { "ne" }))
                };
                self.pset(i.f(48, 3), pv);
            }
        }
        Ok(())
    }

    fn i_lop3(&mut self, i: &Inst) -> R<()> {
        if i.form != "R" {
            return un(format!("LOP3 form {}", i.form));
        }
        let a = self.rget(i.ra());
        let b = self.rget(i.rb());
        let c = self.rget(i.rc());
        let lut = i.f(28, 8);
        // sum of minterms
        let mut res = self.cu(0);
        let na = self.emit("not", Ty::U32, &[a], Attr::None);
        let nb = self.emit("not", Ty::U32, &[b], Attr::None);
        let nc = self.emit("not", Ty::U32, &[c], Attr::None);
        for m in 0..8u32 {
            if lut & (1 << m) != 0 {
                let t = self.emit("and", Ty::U32, &[if m & 4 != 0 { a } else { na }, if m & 2 != 0 { b } else { nb }], Attr::None);
                let t = self.emit("and", Ty::U32, &[t, if m & 1 != 0 { c } else { nc }], Attr::None);
                res = self.emit("or", Ty::U32, &[res, t], Attr::None);
            }
        }
        self.rset(i.rd(), res);
        if i.f(48, 3) != PT {
            return un("LOP3 predicate output".into());
        }
        Ok(())
    }

    fn shift_amount_clamp(&mut self, v: usize, amount: usize, left: bool, signed: bool, wrap: bool) -> usize {
        let opn: &'static str = if left {
            "shl"
        } else if signed {
            "sar"
        } else {
            "shr"
        };
        if wrap {
            let c = self.cu(31);
            let amount = self.emit("and", Ty::U32, &[amount, c], Attr::None);
            return self.emit(opn, Ty::U32, &[v, amount], Attr::None);
        }
        let c31 = self.cu(31);
        let big = self.emit("icmp", Ty::Bool, &[amount, c31], Attr::S("ugt"));
        let c31b = self.cu(31);
        let am = self.emit("umin", Ty::U32, &[amount, c31b], Attr::None);
        let r = self.emit(opn, Ty::U32, &[v, am], Attr::None);
        let fill = if left || !signed {
            self.cu(0)
        } else {
            let c = self.cu(31);
            self.emit("sar", Ty::U32, &[v, c], Attr::None)
        };
        self.emit("select", Ty::U32, &[big, fill, r], Attr::None)
    }

    fn is_const_lt32(&self, b: usize) -> bool {
        let o = self.o(b);
        o.op == "const" && o.attr.int() < 32
    }

    fn i_shl(&mut self, i: &Inst) -> R<()> {
        if i.b(43) {
            return un("SHL.X".into());
        }
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let r = if self.is_const_lt32(b) {
            self.emit("shl", Ty::U32, &[a, b], Attr::None)
        } else {
            self.shift_amount_clamp(a, b, true, false, i.b(39))
        };
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_shr(&mut self, i: &Inst) -> R<()> {
        if i.f(43, 2) != 0 || i.b(40) {
            return un("SHR.X/BREV".into());
        }
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let s = i.b(48);
        let r = if self.is_const_lt32(b) {
            self.emit(if s { "sar" } else { "shr" }, Ty::U32, &[a, b], Attr::None)
        } else {
            self.shift_amount_clamp(a, b, false, s, i.b(39))
        };
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_bfe(&mut self, i: &Inst) -> R<()> {
        if i.b(40) {
            return un("BFE.BREV".into());
        }
        let a = self.rget(i.ra());
        let b = self.opbu(i)?;
        let c = self.cu(0xFF);
        let pos = self.emit("and", Ty::U32, &[b, c], Attr::None);
        let c8 = self.cu(8);
        let c8b = self.cu(8);
        let ln = self.emit("bfe_u", Ty::U32, &[b, c8, c8b], Attr::None);
        let s = i.b(48);
        // Maxwell clamps; for in-range fields (all our corpus uses constants) plain extract is exact
        let ob = self.o(b);
        let r;
        if ob.op == "const" && (ob.attr.int() & 0xFF) + ((ob.attr.int() >> 8) & 0xFF) <= 32 {
            r = self.emit(if s { "bfe_s" } else { "bfe_u" }, Ty::U32, &[a, pos, ln], Attr::None);
        } else {
            return un("BFE with variable field".into());
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_bfi(&mut self, i: &Inst) -> R<()> {
        let a = self.rget(i.ra());
        let (b, c);
        if i.form == "RC" {
            b = self.rget(i.rc());
            c = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
        } else {
            b = self.opbu(i)?;
            c = self.rget(i.rc());
        }
        if self.o(b).op != "const" {
            return un("BFI with variable field".into());
        }
        let ba = self.o(b).attr.int();
        let pos = ba & 0xFF;
        let mut ln = (ba >> 8) & 0xFF;
        if pos + ln > 32 {
            ln = 0.max(32 - pos);
        }
        if pos >= 32 {
            self.rset(i.rd(), c);
            return Ok(());
        }
        let p = self.cu(pos);
        let l = self.cu(ln);
        let r = self.emit("bfi", Ty::U32, &[c, a, p, l], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_popc(&mut self, i: &Inst) -> R<()> {
        let mut b = self.opbu(i)?;
        if i.b(40) {
            b = self.emit("not", Ty::U32, &[b], Attr::None);
        }
        let r = self.emit("popc", Ty::U32, &[b], Attr::None);
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_flo(&mut self, i: &Inst) -> R<()> {
        let mut b = self.opbu(i)?;
        if i.b(40) {
            b = self.emit("not", Ty::U32, &[b], Attr::None);
        }
        let mut r = self.emit(if i.b(48) { "findmsb_s" } else { "findmsb_u" }, Ty::U32, &[b], Attr::None);
        if i.b(41) {
            // shift amount form: 31 - msb (0xFFFFFFFF stays)
            let m = self.cu(0xFFFF_FFFF);
            let ok = self.emit("icmp", Ty::Bool, &[r, m], Attr::S("ne"));
            let c31 = self.cu(31);
            let d = self.emit("isub", Ty::U32, &[c31, r], Attr::None);
            r = self.emit("select", Ty::U32, &[ok, d, r], Attr::None);
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_pset(&mut self, i: &Inst) -> R<()> {
        let a = self.pget(i.f(12, 3), i.b(15));
        let b = self.pget(i.f(29, 3), i.b(32));
        let c = self.pget(i.f(39, 3), i.b(42));
        let ab = self.bop(a, b, i.f(24, 2))?;
        let r = self.bop(ab, c, i.f(45, 2))?;
        let one = if i.b(44) { F32_ONE as i64 } else { 0xFFFF_FFFF };
        let t = self.cu(one);
        let f = self.cu(0);
        let s = self.emit("select", Ty::U32, &[r, t, f], Attr::None);
        self.rset(i.rd(), s);
        Ok(())
    }

    fn i_psetp(&mut self, i: &Inst) -> R<()> {
        let a = self.pget(i.f(12, 3), i.b(15));
        let b = self.pget(i.f(29, 3), i.b(32));
        let ab = self.bop(a, b, i.f(24, 2))?;
        self.setp_out(i, ab, i.f(39, 3), i.b(42), i.f(45, 2))
    }

    // half precision (computed in f32, packed back to f16)
    fn half_src(&mut self, v: usize, swz: u32, nega: bool, absa: bool) -> [usize; 2] {
        let (lo, hi);
        if swz == 1 {
            // F32 operand
            let f = self.bc_f(v);
            lo = f;
            hi = f;
        } else if swz == 0 {
            lo = self.half_lane(v, 0);
            hi = self.half_lane(v, 1);
        } else if swz == 2 {
            lo = self.half_lane(v, 0);
            hi = lo;
        } else {
            lo = self.half_lane(v, 1);
            hi = lo;
        }
        let mut out = [0usize; 2];
        for (k, x) in [lo, hi].into_iter().enumerate() {
            let mut x = x;
            if absa {
                x = self.emit("fabs", Ty::F32, &[x], Attr::None);
            }
            if nega {
                x = self.emit("fneg", Ty::F32, &[x], Attr::None);
            }
            out[k] = x;
        }
        out
    }

    fn half_imm(&mut self, i: &Inst) -> usize {
        let h0 = (i.f(20, 10) as i64) << 6;
        let h1 = ((((i.w >> 47) & 0x200) | ((i.w >> 30) & 0x1FF)) as i64) << 6;
        self.cu(h0 | (h1 << 16))
    }

    fn half_out(&mut self, i: &Inst, lo: usize, hi: usize, ofmt: u32, sat: bool) {
        let (mut lo, mut hi) = (lo, hi);
        if sat {
            lo = self.sat(lo);
            hi = self.sat(hi);
        }
        let r;
        if ofmt == 0 {
            r = self.emit("f2h_pack", Ty::U32, &[lo, hi], Attr::None);
        } else if ofmt == 1 {
            r = self.bc_u(lo);
        } else if ofmt == 2 {
            // MRG_H0: lane 0 result into H0, keep the old H1
            let old = self.rget(i.rd());
            let z = self.fconst(0.0);
            let p = self.emit("f2h_pack", Ty::U32, &[lo, z], Attr::None);
            let m = self.cu(0xFFFF_0000);
            let a = self.emit("and", Ty::U32, &[old, m], Attr::None);
            r = self.emit("or", Ty::U32, &[a, p], Attr::None);
        } else {
            // MRG_H1: lane 1 result into H1, keep the old H0
            let old = self.rget(i.rd());
            let z = self.fconst(0.0);
            let p = self.emit("f2h_pack", Ty::U32, &[z, hi], Attr::None);
            let m = self.cu(0xFFFF);
            let a = self.emit("and", Ty::U32, &[old, m], Attr::None);
            r = self.emit("or", Ty::U32, &[a, p], Attr::None);
        }
        self.rset(i.rd(), r);
    }

    fn half_lane(&mut self, v: usize, lane: u32) -> usize {
        let mut v = v;
        if lane != 0 {
            let c = self.cu(16);
            v = self.emit("shr", Ty::U32, &[v, c], Attr::None);
        }
        self.emit("h2f_lo", Ty::F32, &[v], Attr::None)
    }

    fn i_hadd2(&mut self, i: &Inst) -> R<()> {
        let f = i.form;
        if f == "I32" {
            return un("HADD2_32I".into());
        }
        let ra = self.rget(i.ra());
        let a = self.half_src(ra, i.f(47, 2), i.b(43), i.b(44));
        let (b, sat);
        if f == "R" {
            let rb = self.rget(i.rb());
            b = self.half_src(rb, i.f(28, 2), i.b(31), i.b(30));
            sat = i.b(32);
        } else if f == "I" {
            let h = self.half_imm(i);
            b = self.half_src(h, 0, false, false);
            sat = i.b(52);
        } else {
            let c = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            b = self.half_src(c, 1, i.b(56), i.b(54));
            sat = i.b(52);
        }
        let lo = self.emit("fadd", Ty::F32, &[a[0], b[0]], Attr::None);
        let hi = self.emit("fadd", Ty::F32, &[a[1], b[1]], Attr::None);
        self.half_out(i, lo, hi, i.f(49, 2), sat);
        Ok(())
    }

    fn i_hmul2(&mut self, i: &Inst) -> R<()> {
        let f = i.form;
        if f == "I32" {
            return un("HMUL2_32I".into());
        }
        let (a, b, sat);
        if f == "R" {
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), i.b(31), i.b(44));
            let rb = self.rget(i.rb());
            b = self.half_src(rb, i.f(28, 2), false, i.b(30));
            sat = i.b(32);
        } else if f == "I" {
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), i.b(43), i.b(44));
            let h = self.half_imm(i);
            b = self.half_src(h, 0, false, false);
            sat = i.b(52);
        } else {
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), i.b(43), i.b(44));
            let c = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            b = self.half_src(c, 1, false, i.b(54));
            sat = i.b(52);
        }
        let lo = self.emit("fmul", Ty::F32, &[a[0], b[0]], Attr::None);
        let hi = self.emit("fmul", Ty::F32, &[a[1], b[1]], Attr::None);
        self.half_out(i, lo, hi, i.f(49, 2), sat);
        Ok(())
    }

    fn i_hfma2(&mut self, i: &Inst) -> R<()> {
        let f = i.form;
        if f == "I32" {
            return un("HFMA2_32I".into());
        }
        let (a, b, c, sat);
        if f == "R" {
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), i.b(31), false);
            let rb = self.rget(i.rb());
            b = self.half_src(rb, i.f(28, 2), false, false);
            let rc = self.rget(i.rc());
            c = self.half_src(rc, i.f(35, 2), i.b(30), false);
            sat = i.b(32);
        } else if f == "I" {
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), false, false);
            let h = self.half_imm(i);
            b = self.half_src(h, 0, false, false);
            let rc = self.rget(i.rc());
            c = self.half_src(rc, i.f(53, 2), i.b(51), false);
            sat = i.b(52);
        } else if f == "C" {
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), i.b(56), false);
            let cb = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            b = self.half_src(cb, 1, false, false);
            let rc = self.rget(i.rc());
            c = self.half_src(rc, i.f(53, 2), i.b(51), false);
            sat = i.b(52);
        } else {
            // RC: b is register Rc with the swizzle at bits 53-54, c is the cbuf word as one f32
            let ra = self.rget(i.ra());
            a = self.half_src(ra, i.f(47, 2), i.b(56), false);
            let rc = self.rget(i.rc());
            b = self.half_src(rc, i.f(53, 2), false, false);
            let cb = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            c = self.half_src(cb, 1, i.b(51), false);
            sat = i.b(52);
        }
        let lo = self.emit("ffma", Ty::F32, &[a[0], b[0], c[0]], Attr::None);
        let hi = self.emit("ffma", Ty::F32, &[a[1], b[1], c[1]], Attr::None);
        self.half_out(i, lo, hi, i.f(49, 2), sat);
        Ok(())
    }

    fn i_hsetp2(&mut self, i: &Inst) -> R<()> {
        let f = i.form;
        let ra = self.rget(i.ra());
        let a = self.half_src(ra, i.f(47, 2), i.b(43), i.b(44));
        let (b, cmp, hand);
        if f == "R" {
            let rb = self.rget(i.rb());
            b = self.half_src(rb, i.f(28, 2), i.b(31), i.b(30));
            cmp = i.f(35, 4);
            hand = i.b(49);
        } else if f == "I" {
            let h = self.half_imm(i);
            b = self.half_src(h, 0, false, false);
            cmp = i.f(49, 4);
            hand = i.b(53);
        } else {
            let cb = self.cbuf_const(i.cb_slot(), i.cb_off() as i64);
            b = self.half_src(cb, 1, i.b(56), i.b(54));
            cmp = i.f(49, 4);
            hand = i.b(53);
        }
        let r0 = self.fcomp(a[0], b[0], cmp);
        let r1 = self.fcomp(a[1], b[1], cmp);
        let sp = self.pget(i.f(39, 3), i.b(42));
        let bop = i.f(45, 2);
        if hand {
            let r = self.emit("land", Ty::Bool, &[r0, r1], Attr::None);
            let v = self.bop(r, sp, bop)?;
            self.pset(i.f(3, 3), v);
            let nr = self.emit("lnot", Ty::Bool, &[r], Attr::None);
            let v = self.bop(nr, sp, bop)?;
            self.pset(i.f(0, 3), v);
        } else {
            let v = self.bop(r0, sp, bop)?;
            self.pset(i.f(3, 3), v);
            let v = self.bop(r1, sp, bop)?;
            self.pset(i.f(0, 3), v);
        }
        Ok(())
    }

    // constants and memory
    fn i_ldc(&mut self, i: &Inst) -> R<()> {
        let size = i.f(48, 3);
        let slot = i.f(36, 5);
        let off = sext(i.f(20, 16) as i64, 16);
        let mode = i.f(44, 2);
        if mode != 0 {
            return un(format!("LDC address mode {}", mode));
        }
        let ra = self.rget(i.ra());
        let nwords = match size {
            4 => 1u32,
            5 => 2,
            _ => return un(format!("LDC size {}", size)),
        };
        if self.o(ra).op == "const" {
            let base = (self.o(ra).attr.int() + off) & 0xFFFF_FFFF;
            for k in 0..nwords {
                let v = self.cbuf_const(slot, base + 4 * k as i64);
                self.rset(i.rd() + k, v);
            }
            return Ok(());
        }
        if slot == 1 {
            for k in 0..nwords {
                let c = self.cu(off + 4 * k as i64);
                let addr = self.emit("iadd", Ty::U32, &[ra, c], Attr::None);
                let v = self.emit("c1_dyn", Ty::U32, &[addr], Attr::None);
                self.rset(i.rd() + k, v);
            }
            return Ok(());
        }
        self.info.cbufs.insert(slot, 0x10000);
        for k in 0..nwords {
            let c = self.cu(off + 4 * k as i64);
            let addr = self.emit("iadd", Ty::U32, &[ra, c], Attr::None);
            let v = self.emit("cbuf", Ty::U32, &[addr], Attr::I(slot as i64));
            let rs = self.o(ra).sym.clone();
            self.fnc.ops[v].sym = rs.map(|s| Sym::Cbx(slot, Box::new(s), ((off + 4 * k as i64) & 0xFFFF_FFFF) as u32));
            self.rset(i.rd() + k, v);
        }
        Ok(())
    }

    fn local_addr(&mut self, i: &Inst, nbytes: u32) -> R<usize> {
        let ra = self.rget(i.ra());
        let off = sext(i.f(20, 24) as i64, 24);
        if self.o(ra).op == "const" {
            let a = (self.o(ra).attr.int() + off) & 0xFFFF_FFFF;
            if a > 0x10000 {
                return un("local address out of range".into());
            }
            self.info.local_words = self.info.local_words.max((a as u32 + nbytes + 3) / 4);
            return Ok(self.cu(a));
        }
        self.info.local_dynamic = true;
        let c = self.cu(off);
        Ok(self.emit("iadd", Ty::U32, &[ra, c], Attr::None))
    }

    fn word_of(&mut self, addr: usize, k: u32) -> usize {
        let c2 = self.cu(2);
        let w = self.emit("shr", Ty::U32, &[addr, c2], Attr::None);
        if k != 0 {
            let ck = self.cu(k as i64);
            self.emit("iadd", Ty::U32, &[w, ck], Attr::None)
        } else {
            w
        }
    }

    fn sub_shift(&mut self, addr: usize) -> usize {
        let c3 = self.cu(3);
        let a = self.emit("and", Ty::U32, &[addr, c3], Attr::None);
        let c3b = self.cu(3);
        self.emit("shl", Ty::U32, &[a, c3b], Attr::None)
    }

    fn i_ldl(&mut self, i: &Inst) -> R<()> {
        let (bits, signed) = match ls_size(i.f(48, 3)) {
            Some(x) => x,
            None => return un(format!("LDL size {}", i.f(48, 3))),
        };
        let addr = self.local_addr(i, 4.max(bits / 8))?;
        if bits >= 32 {
            for k in 0..bits / 32 {
                let w = self.word_of(addr, k);
                let v = self.emit("ldl", Ty::U32, &[w], Attr::None);
                self.rset(i.rd() + k, v);
            }
            return Ok(());
        }
        let wi = self.word_of(addr, 0);
        let w = self.emit("ldl", Ty::U32, &[wi], Attr::None);
        let ss = self.sub_shift(addr);
        let cb = self.cu(bits as i64);
        let v = self.emit(if signed { "bfe_s" } else { "bfe_u" }, Ty::U32, &[w, ss, cb], Attr::None);
        self.rset(i.rd(), v);
        Ok(())
    }

    fn i_stl(&mut self, i: &Inst) -> R<()> {
        let bits = match ls_size(i.f(48, 3)) {
            Some((b, _)) => b,
            None => return un(format!("STL size {}", i.f(48, 3))),
        };
        let addr = self.local_addr(i, 4.max(bits / 8))?;
        if bits >= 32 {
            for k in 0..bits / 32 {
                let w = self.word_of(addr, k);
                let r = self.rget(i.rd() + k);
                self.emit("stl", Ty::Void, &[w, r], Attr::None);
            }
            return Ok(());
        }
        let widx = self.word_of(addr, 0);
        let old = self.emit("ldl", Ty::U32, &[widx], Attr::None);
        let rd = self.rget(i.rd());
        let ss = self.sub_shift(addr);
        let cb = self.cu(bits as i64);
        let new = self.emit("bfi", Ty::U32, &[old, rd, ss, cb], Attr::None);
        self.emit("stl", Ty::Void, &[widx, new], Attr::None);
        Ok(())
    }

    /// Storage descriptor offset (in c[0]) that the low address word v was built from, or None.
    fn sb_desc(&self, v: usize, depth: u32) -> Option<u32> {
        let o = self.o(v);
        if o.op == "cbuf" && o.attr.int() == 0 && self.o(o.args[0]).op == "const" {
            let off = self.o(o.args[0]).attr.int() as u32;
            if SB_BASE <= off && off < SB_BASE + 16 * SB_COUNT && (off - SB_BASE) % 16 == 0 {
                return Some(off);
            }
            return None;
        }
        if depth < 8 && (o.op == "iadd" || o.op == "select") {
            for &a in &o.args {
                if let Some(r) = self.sb_desc(a, depth + 1) {
                    return Some(r);
                }
            }
        }
        None
    }

    fn i_ldg(&mut self, i: &Inst) -> R<()> {
        let (bits, signed) = match ls_size(i.f(48, 3)) {
            Some(x) => x,
            None => return un(format!("LDG size {}", i.f(48, 3))),
        };
        let low = self.rget(i.ra());
        let mut doff = self.sb_desc(low, 0);
        if doff.is_none() {
            // base built in another block: fall back to the only descriptor this program reads
            if self.sb_seen.len() != 1 {
                return un("LDG address not traced to a storage descriptor".into());
            }
            doff = self.sb_seen.iter().next().copied();
        }
        let doff = doff.unwrap();
        let k = (doff - SB_BASE) / 16;
        let write = self.info.ssbos.get(&k).map(|s| s.write).unwrap_or(false);
        self.info.ssbos.insert(k, SsboInfo { offset: doff, write });
        let base = self.cbuf_const(0, doff as i64);
        let m = self.cu((!(SB_ALIGN as i64 - 1)) & 0xFFFF_FFFF);
        let hb = self.emit("and", Ty::U32, &[base, m], Attr::None);
        let mut addr = self.emit("isub", Ty::U32, &[low, hb], Attr::None);
        let imm = sext(i.f(20, 24) as i64, 24);
        if imm != 0 {
            let c = self.cu(imm);
            addr = self.emit("iadd", Ty::U32, &[addr, c], Attr::None);
        }
        if bits >= 32 {
            for n in 0..bits / 32 {
                let w = self.word_of(addr, n);
                let v = self.emit("sload", Ty::U32, &[w], Attr::I(k as i64));
                self.rset(i.rd() + n, v);
            }
            return Ok(());
        }
        let wi = self.word_of(addr, 0);
        let w = self.emit("sload", Ty::U32, &[wi], Attr::I(k as i64));
        let ss = self.sub_shift(addr);
        let cb = self.cu(bits as i64);
        let v = self.emit(if signed { "bfe_s" } else { "bfe_u" }, Ty::U32, &[w, ss, cb], Attr::None);
        self.rset(i.rd(), v);
        Ok(())
    }

    // attributes
    fn attr_kind(&self, a: u32) -> R<(&'static str, u32, u32)> {
        if (0x80..0x280).contains(&a) {
            return Ok(("gen", (a - 0x80) >> 4, (a >> 2) & 3));
        }
        if (0x70..0x80).contains(&a) {
            return Ok(("position", 0, (a >> 2) & 3));
        }
        if a == 0x6c {
            return Ok(("point_size", 0, 0));
        }
        if a == 0x64 {
            return Ok(("layer", 0, 0));
        }
        if a == 0x68 {
            return Ok(("viewport", 0, 0));
        }
        if (0x2c0..0x2e0).contains(&a) {
            return Ok(("clip", (a - 0x2c0) >> 2, 0));
        }
        if a == 0x2e0 || a == 0x2e4 {
            return Ok(("point_coord", 0, (a >> 2) & 1));
        }
        if a == 0x2f8 {
            return Ok(("instance_id", 0, 0));
        }
        if a == 0x2fc {
            return Ok(("vertex_id", 0, 0));
        }
        if a == 0x3fc {
            return Ok(("front_facing", 0, 0));
        }
        if a == 0x60 {
            return Ok(("primitive_id", 0, 0));
        }
        un(format!("attribute {}", hex(a as i64)))
    }

    fn read_attr(&mut self, a: u32, vtx: Option<usize>) -> R<usize> {
        let (kind, idx, comp) = self.attr_kind(a)?;
        if let Some(vtx) = vtx {
            if kind == "gen" {
                self.info.inputs.entry(idx).or_default().insert(comp);
                return Ok(self.emit("in", Ty::F32, &[vtx], Attr::Kic(kind, idx, comp)));
            }
            if kind == "position" {
                self.info.builtins_in.insert("position");
                return Ok(self.emit("in", Ty::F32, &[vtx], Attr::Kic(kind, idx, comp)));
            }
            return un(format!("per-vertex read of attribute {}", kind));
        }
        if kind == "gen" {
            self.info.inputs.entry(idx).or_default().insert(comp);
            return Ok(self.emit("in", Ty::F32, &[], Attr::Kic(kind, idx, comp)));
        }
        if matches!(kind, "instance_id" | "vertex_id" | "primitive_id") {
            self.info.builtins_in.insert(kind);
            return Ok(self.emit("in", Ty::U32, &[], Attr::Kic(kind, idx, comp)));
        }
        if kind == "front_facing" {
            self.info.builtins_in.insert(kind);
            let ff = self.emit("in", Ty::Bool, &[], Attr::Kic(kind, idx, comp));
            let t = self.cu(0xFFFF_FFFF);
            let f = self.cu(0);
            return Ok(self.emit("select", Ty::U32, &[ff, t, f], Attr::None));
        }
        if kind == "position" && self.p.stage == "fs" {
            self.info.builtins_in.insert("frag_coord");
            return Ok(self.emit("in", Ty::F32, &[], Attr::Kic("frag_coord", 0, comp)));
        }
        if kind == "point_coord" {
            self.info.builtins_in.insert(kind);
            return Ok(self.emit("in", Ty::F32, &[], Attr::Kic(kind, idx, comp)));
        }
        un(format!("read of attribute {} in {}", kind, self.p.stage))
    }

    fn i_ald(&mut self, i: &Inst) -> R<()> {
        if i.b(31) || i.b(32) {
            return un("ALD.P/O".into());
        }
        if i.ra() != RZ {
            return un("ALD indexed".into());
        }
        let base = i.f(20, 11);
        let n = i.f(47, 2) + 1;
        let mut vtx = None;
        if self.p.stage == "gs" {
            // Rc is the ISBE vertex handle; with primitive index 0 it is the vertex index (ISBERD)
            let rc = i.f(39, 8);
            vtx = Some(self.rget(rc));
        } else if i.f(39, 8) != RZ {
            return un(format!("ALD vertex handle in {}", self.p.stage));
        }
        let mut vals = Vec::new();
        for k in 0..n {
            vals.push(self.read_attr(base + 4 * k, vtx)?);
        }
        for (k, v) in vals.into_iter().enumerate() {
            self.rset(i.rd() + k as u32, v);
        }
        Ok(())
    }

    fn i_isberd(&mut self, i: &Inst) -> R<()> {
        // ISBE read: the vertex handle is (primitive index * vertices per primitive) + vertex index; we
        // model one primitive per invocation (SR29 low byte 0), so the handle is the vertex index.
        if i.f(20, 31) != 0 {
            return un(format!("ISBERD mode {}", hex(i.f(20, 31) as i64)));
        }
        if self.p.stage != "gs" {
            return un(format!("ISBERD in {}", self.p.stage));
        }
        let r = self.rget(i.ra());
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_out(&mut self, i: &Inst) -> R<()> {
        if self.p.stage != "gs" {
            return un(format!("OUT in {}", self.p.stage));
        }
        if i.form == "R" && i.rb() != RZ {
            return un("OUT stream register".into());
        }
        if i.form != "R" && i.form != "I" {
            return un(format!("OUT form {}", i.form));
        }
        if i.form == "I" && i.f(20, 19) != 0 {
            return un("OUT stream immediate".into());
        }
        let t = i.f(39, 2);
        if t == 0 {
            return un("OUT type 0".into());
        }
        if t & 1 != 0 {
            self.emit("gs_emit", Ty::Void, &[], Attr::None);
            self.info.gs_emits = true;
        }
        if t & 2 != 0 {
            self.emit("gs_cut", Ty::Void, &[], Attr::None);
        }
        // Rd receives the next output handle; Unity programs only pass it to the next OUT
        Ok(())
    }

    fn i_ast(&mut self, i: &Inst) -> R<()> {
        if i.b(31) {
            return un("AST.P".into());
        }
        if i.ra() != RZ {
            return un("AST indexed".into());
        }
        let base = i.f(20, 11);
        let n = i.f(47, 2) + 1;
        let src = i.f(0, 8);
        for k in 0..n {
            let (kind, idx, comp) = self.attr_kind(base + 4 * k)?;
            let v = self.rget(src + k);
            if kind == "gen" {
                self.info.outputs.entry(idx).or_default().insert(comp);
            } else if kind == "clip" {
                self.info.clip_written |= 1 << idx;
                self.info.builtins_out.insert("clip");
            } else {
                self.info.builtins_out.insert(kind);
            }
            if kind == "layer" || kind == "viewport" {
                self.emit("out", Ty::Void, &[v], Attr::Kic(kind, idx, comp));
            } else {
                let f = self.bc_f(v);
                self.emit("out", Ty::Void, &[f], Attr::Kic(kind, idx, comp));
            }
        }
        Ok(())
    }

    fn i_ipa(&mut self, i: &Inst) -> R<()> {
        let a = i.f(28, 10);
        if i.b(38) {
            return un("IPA indexed".into());
        }
        let mode = i.f(54, 2);
        let k = self.attr_kind(a)?;
        let mut v;
        if k.0 == "gen" {
            let loc = k.1;
            let sph = self.p.sph();
            let interp = (sph[(6 + (loc >> 2)) as usize] >> ((loc & 3) * 8)) & 0xFF;
            let t = (interp >> (2 * k.2)) & 3;
            let e = self.info.input_interp.entry(loc).or_insert(0);
            *e = (*e).max(t);
            let ra = self.read_attr(a, None)?;
            v = self.bc_f(ra);
            if mode == 1 {
                // IPA.MUL: hardware interpolates attr/w and multiplies by Rb; with Rb = w (the
                // glslc idiom, Rb = rcp(IPA.PASS a[0x7c])) the host's smooth value is identical.
                let rb = self.rget(i.rb());
                if self.compat.ipa_mul || !self.is_w_reciprocal(rb) {
                    let fw = self.emit("in", Ty::F32, &[], Attr::Kic("frag_coord", 0, 3));
                    self.info.builtins_in.insert("frag_coord");
                    let m = self.emit("fmul", Ty::F32, &[v, fw], Attr::None);
                    let bf = self.bc_f(rb);
                    v = self.emit("fmul", Ty::F32, &[m, bf], Attr::None);
                }
            } else if mode == 0 && t == 2 {
                // IPA.PASS of a perspective input returns attr/w linearly interpolated
                let fw = self.emit("in", Ty::F32, &[], Attr::Kic("frag_coord", 0, 3));
                self.info.builtins_in.insert("frag_coord");
                v = self.emit("fmul", Ty::F32, &[v, fw], Attr::None);
            }
        } else {
            let ra = self.read_attr(a, None)?;
            v = self.bc_f(ra);
        }
        if i.b(51) {
            v = self.sat(v);
        }
        self.rset(i.rd(), v);
        Ok(())
    }

    fn is_w_reciprocal(&self, v: usize) -> bool {
        // pattern: MUFU.RCP(IPA.PASS a[0x7c]) possibly through a register in this block
        // (the Python w_regs / wrcp_regs sets are never filled, so those branches are always false)
        let mut v = v;
        if self.o(v).op == "bitcast_u" {
            v = self.o(v).args[0];
        }
        let o = self.o(v);
        if o.op == "frcp" {
            let mut x = o.args[0];
            if self.o(x).op == "bitcast_f" {
                x = self.o(x).args[0];
            }
            let xo = self.o(x);
            if xo.op == "rget" {
                return false;
            }
            return xo.op == "in" && matches!(xo.attr, Attr::Kic("frag_coord", 0, 3));
        }
        false
    }

    // warp
    fn i_shfl(&mut self, i: &Inst) -> R<()> {
        let mode = i.f(30, 2);
        let a = self.rget(i.ra());
        let b = if i.b(28) { self.cu(i.f(20, 5) as i64) } else { self.rget(i.rb()) };
        let c;
        if i.b(29) {
            c = i.f(34, 13);
        } else {
            return un("SHFL with register c operand".into());
        }
        if i.f(48, 3) != PT {
            return un("SHFL predicate output".into());
        }
        let seg = (c >> 8) & 0x1F;
        let clamp = c & 0x1F;
        let r;
        if mode == 0 && seg == 0x1C && clamp == 3 && self.o(b).op == "const" {
            self.info.uses_quad = true;
            let at = self.o(b).attr.int() & 3;
            r = self.emit("quad_bcast", Ty::U32, &[a], Attr::I(at));
        } else {
            return un(format!("SHFL mode {} seg {} clamp {}", mode, hex(seg as i64), clamp));
        }
        self.rset(i.rd(), r);
        Ok(())
    }

    fn i_fswzadd(&mut self, i: &Inst) -> R<()> {
        let a = self.fr(i.ra());
        let b = self.fr(i.rb());
        self.info.uses_quad = true;
        self.info.uses_subgroup = true;
        let r = self.emit("fswzadd", Ty::F32, &[a, b], Attr::I(i.f(28, 8) as i64));
        self.rset(i.rd(), r);
        Ok(())
    }

    // textures
    fn tex_common(&mut self, i: &Inst, kind: &'static str) -> R<()> {
        let (mut dim, arr, lod, aoffi, dc, mask, lc, ms, comp);
        match kind {
            "tex" => {
                let d = tex_dims(i.f(28, 3));
                dim = d.0;
                arr = d.1;
                lod = i.f(37, 3);
                aoffi = i.b(36);
                dc = i.b(50);
                mask = i.f(31, 4);
                lc = i.b(40);
                ms = false;
                comp = 0;
            }
            "tld" => {
                let d = tex_dims(i.f(28, 3));
                dim = d.0;
                arr = d.1;
                lod = if i.b(55) { 3 } else { 1 };
                aoffi = i.b(35);
                dc = false;
                mask = i.f(31, 4);
                lc = i.b(54);
                ms = i.b(50);
                comp = 0;
            }
            _ => {
                let d = tex_dims(i.f(28, 3));
                dim = d.0;
                arr = d.1;
                lod = 0;
                let toff = i.f(36, 2);
                if toff == 2 {
                    return un("TLD4.PTP".into());
                }
                aoffi = toff == 1;
                dc = i.b(50);
                mask = i.f(31, 4);
                lc = i.b(40);
                ms = false;
                comp = i.f(38, 2);
            }
        }
        if lc {
            return un("texture LOD clamp".into());
        }
        if lod == 6 || lod == 7 {
            return un("texture LBA/LLA".into());
        }
        let rd = i.rd();
        if rd == RZ {
            return Ok(());
        }
        let mut ra = i.ra();
        let mut rb = i.rb();
        macro_rules! take_a {
            () => {{
                if ra == RZ {
                    self.cu(0)
                } else {
                    let v = self.rget(ra);
                    ra += 1;
                    v
                }
            }};
        }
        macro_rules! take_b {
            () => {{
                if rb == RZ {
                    self.cu(0)
                } else {
                    let v = self.rget(rb);
                    rb += 1;
                    v
                }
            }};
        }
        if ms {
            if dim != "2d" {
                return un(format!("multisample fetch on {}", dim));
            }
            dim = "2dms";
        }
        let array_idx = if arr { Some(take_a!()) } else { None };
        let handle = take_b!();
        let ncoord = dim_coords(dim);
        let mut coords = Vec::new();
        for _ in 0..ncoord {
            coords.push(take_a!());
        }
        let lodv = if lod > 1 { Some(take_b!()) } else { None };
        let offs = if aoffi { Some(take_b!()) } else { None };
        let dref = if dc { Some(take_b!()) } else { None };
        let msv = if ms { Some(take_b!()) } else { None };
        let tkey = self.texture_key(handle, dim, arr, dc, i);
        let mut args = vec![handle];
        args.extend(&coords);
        for x in [array_idx, lodv, offs, dref, msv].into_iter().flatten() {
            args.push(x);
        }
        let attr = Attr::Tex(Box::new(TexAttr {
            kind,
            dim,
            arr,
            lod,
            dc,
            comp,
            mask,
            tkey,
            ncoord,
            has_lod: lodv.is_some(),
            has_off: offs.is_some(),
            has_dref: dref.is_some(),
            has_ms: msv.is_some(),
        }));
        let v = self.emit("tex", Ty::V4f, &args, attr);
        let mut out = rd;
        for c in 0..4u32 {
            if mask & (1 << c) != 0 {
                let e = self.emit("extract", Ty::F32, &[v], Attr::I(c as i64));
                self.rset(out, e);
                out += 1;
                if out > 254 {
                    break;
                }
            }
        }
        Ok(())
    }

    fn texture_key(&mut self, handle: usize, dim: &'static str, arr: bool, dc: bool, i: &Inst) -> usize {
        self.info.tex_recs.push(TexRec {
            handle,
            dim: Some(dim),
            arr,
            dc,
            addr: i.addr,
            block: self.cur,
            pi: self.cur_pi,
            query: false,
            qmask: 0,
            loc: None,
            image: false,
            key: None,
        });
        self.info.tex_recs.len() - 1
    }

    /// TXQ / TXQ.B: texture header queries (query 1, dimension).
    fn txq_common(&mut self, i: &Inst, bindless: bool) -> R<()> {
        let query = i.f(22, 6);
        let mask = i.f(31, 4);
        if query != 1 {
            return un(format!("TXQ query {}", query));
        }
        let rd = i.rd();
        if rd == RZ || mask == 0 {
            return Ok(());
        }
        let mut ra = i.ra();
        macro_rules! take_a {
            () => {{
                if ra == RZ {
                    self.cu(0)
                } else {
                    let v = self.rget(ra);
                    ra += 1;
                    v
                }
            }};
        }
        let handle = if bindless { take_a!() } else { self.cu(0) };
        let lod = take_a!();
        let mut rec = TexRec {
            handle,
            dim: None,
            arr: false,
            dc: false,
            addr: i.addr,
            block: self.cur,
            pi: self.cur_pi,
            query: true,
            qmask: mask,
            loc: None,
            image: false,
            key: None,
        };
        if !bindless {
            rec.loc = Some(((2, 4 * i.f(36, 13)), None));
        }
        self.info.tex_recs.push(rec);
        let tkey = self.info.tex_recs.len() - 1;
        let mut out = rd;
        for c in 0..4u32 {
            if mask & (1 << c) != 0 {
                let v = self.emit("txq", Ty::U32, &[handle, lod], Attr::Txq { comp: c, tkey });
                self.rset(out, v);
                out += 1;
                if out >= RZ {
                    break;
                }
            }
        }
        Ok(())
    }

    /// SUST.B formatted store.
    fn i_sust_b(&mut self, i: &Inst) -> R<()> {
        let dc = i.f(33, 3);
        let (dim, arr) = match su_dims(dc) {
            Some(x) => x,
            None => return un(format!("SUST dimension {}", dc)),
        };
        let mask = i.f(20, 4);
        if mask != 0xF {
            return un(format!("SUST component mask {}", hex(mask as i64)));
        }
        if i.f(49, 2) != 0 {
            return un(format!("SUST clamp mode {}", i.f(49, 2)));
        }
        let rc = i.f(39, 8);
        let handle = if rc == RZ { self.cu(0) } else { self.rget(rc) };
        let mut ra = i.ra();
        let mut rd = i.rd();
        let n = dim_coords(dim);
        let mut coords = Vec::new();
        for _ in 0..(n + if arr { 1 } else { 0 }) {
            if ra == RZ {
                coords.push(self.cu(0));
            } else {
                let r = ra;
                ra += 1;
                coords.push(self.rget(r));
            }
        }
        let mut texel = Vec::new();
        for _ in 0..4 {
            if rd == RZ {
                texel.push(self.cu(0));
            } else {
                let r = rd;
                rd += 1;
                texel.push(self.rget(r));
            }
        }
        self.info.tex_recs.push(TexRec {
            handle,
            dim: Some(dim),
            arr,
            dc: false,
            addr: i.addr,
            block: self.cur,
            pi: self.cur_pi,
            query: false,
            qmask: 0,
            loc: None,
            image: true,
            key: None,
        });
        let tkey = self.info.tex_recs.len() - 1;
        let mut args = vec![handle];
        let nco = coords.len();
        args.extend(coords);
        args.extend(texel);
        self.emit("sust", Ty::Void, &args, Attr::Sust { tkey, dim, arr, ncoord: nco });
        Ok(())
    }
}
