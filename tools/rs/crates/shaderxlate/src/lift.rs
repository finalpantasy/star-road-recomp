//! Maxwell to IR lifter (port of lift.py). `lift(program)` returns the IR function and Info, or an
//! `Unsupported` reason for anything it does not handle.
//!
//! Core: program, info, block discovery, control flow, symbolic handle tracing. The per-instruction
//! methods live in `lift_insn.rs`.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::decoder::{self, sext, Inst};
use crate::ir::*;

#[derive(Debug)]
pub struct Unsupported(pub String);

pub type R<T> = Result<T, Unsupported>;

pub fn un<T>(s: String) -> R<T> {
    Err(Unsupported(s))
}

pub const RZ: u32 = 255;
pub const PT: u32 = 7;
pub const F32_ONE: u32 = 0x3F80_0000;

/// Oracle-compat switches (SXL_COMPAT), the ones that are ported. Never set for the shipped cache.
#[derive(Clone, Default, Debug)]
pub struct Compat {
    pub no_fmz: bool,
    pub ipa_mul: bool,
    pub gen_null: bool,
    pub fminmax: bool,
}

impl Compat {
    pub fn from_env() -> Result<Compat, String> {
        let mut c = Compat::default();
        if let Ok(v) = std::env::var("SXL_COMPAT") {
            for x in v.split(',').filter(|x| !x.is_empty()) {
                match x {
                    "no_fmz" => c.no_fmz = true,
                    "ipa_mul" => c.ipa_mul = true,
                    "gen_null" => c.gen_null = true,
                    "fminmax" => c.fminmax = true,
                    "half_fold" => return Err("SXL_COMPAT=half_fold is not ported to the Rust translator".into()),
                    _ => {}
                }
            }
        }
        Ok(c)
    }
}

fn side_effect(n: &str) -> bool {
    matches!(
        n,
        "ast" | "stl" | "stg" | "sts" | "kil" | "exit" | "bra" | "sync" | "brk" | "cont" | "out" | "red" | "atom"
            | "atoms" | "sust" | "bar" | "membar" | "brx" | "ret" | "cal"
    )
}

fn nop_op(n: &str) -> bool {
    matches!(n, "nop" | "depbar" | "membar" | "votevtg" | "cctl" | "pbk" | "ssy" | "pcnt")
}

pub struct Program {
    pub stage: &'static str,
    pub code: Vec<u8>,
    pub sph: Option<[u32; 20]>,
    pub consts: Vec<u8>,
    pub key: String,
    pub local_size: Option<(u32, u32, u32)>,
}

impl Program {
    pub fn new(stage: &'static str, code: Vec<u8>, sph: &[u8], consts: Vec<u8>, key: String) -> Result<Program, String> {
        let sph = if sph.is_empty() {
            None
        } else {
            if sph.len() != 80 {
                return Err(format!("unpack requires a buffer of 80 bytes, got {}", sph.len()));
            }
            let mut a = [0u32; 20];
            for (k, c) in sph.chunks(4).enumerate() {
                a[k] = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            }
            Some(a)
        };
        Ok(Program { stage, code, sph, consts, key, local_size: None })
    }
    pub fn sph(&self) -> [u32; 20] {
        self.sph.expect("program has no SPH")
    }
}

#[derive(Clone, Debug)]
pub struct ImgInfo {
    pub dim: &'static str,
    pub arr: bool,
}

/// Texture or image location: handle word (cbuf, offset) and an optional sampler word.
pub type Loc = ((u32, u32), Option<(u32, u32)>);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TexKey {
    Img((u32, u32)),
    Tex(Loc, &'static str, bool, bool),
}

#[derive(Clone, Debug)]
pub struct TexRec {
    pub handle: usize,
    pub dim: Option<&'static str>,
    pub arr: bool,
    pub dc: bool,
    pub addr: u32,
    pub block: usize,
    pub pi: Option<(u32, bool)>,
    pub query: bool,
    pub qmask: u32,
    pub loc: Option<Loc>,
    pub image: bool,
    pub key: Option<TexKey>,
}

#[derive(Default)]
pub struct SsboInfo {
    pub offset: u32,
    pub write: bool,
}

#[derive(Default)]
pub struct Info {
    pub textures: Vec<TexKey>,
    pub images: HashMap<(u32, u32), ImgInfo>,
    pub inputs: HashMap<u32, BTreeSet<u32>>,
    pub input_interp: HashMap<u32, u32>,
    pub outputs: HashMap<u32, BTreeSet<u32>>,
    pub builtins_in: BTreeSet<&'static str>,
    pub builtins_out: BTreeSet<&'static str>,
    pub cbufs: HashMap<u32, u32>,
    pub local_words: u32,
    pub local_dynamic: bool,
    pub gs_emits: bool,
    pub uses_quad: bool,
    pub uses_subgroup: bool,
    pub demotes: bool,
    pub rt_mask: u32,
    pub writes_depth: bool,
    pub ssbos: HashMap<u32, SsboInfo>,
    pub insns: usize,
    pub clip_written: u32,
    pub tex_recs: Vec<TexRec>,
}

fn next_addr(a: i64) -> i64 {
    let a = a + 8;
    if a % 32 == 0 {
        a + 8
    } else {
        a
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum RegKey {
    Reg(u32),
    Local(u32),
}

#[derive(Clone, Debug, PartialEq)]
enum SymRes {
    Unknown,
    Pending,
    Val(Sym),
}

struct Seen {
    pi: Option<(u32, bool)>,
    map: HashMap<(usize, RegKey), SymRes>,
}

enum Cc {
    Always,
    Never,
    Cond(usize),
}

pub type Stack = Vec<(&'static str, i64)>;

pub struct Lifter {
    pub(crate) p: Program,
    pub fnc: Function,
    pub info: Info,
    pub(crate) cur: usize,
    cache: HashMap<u32, usize>,
    pcache: HashMap<u32, usize>,
    pub(crate) pcond: Option<usize>,
    pub(crate) cur_pi: Option<(u32, bool)>,
    vtg_cc: bool,
    pub(crate) zn_cc: bool,
    pub(crate) compat: Compat,
    insts: Vec<Inst>,
    by_addr: HashMap<i64, usize>,
    mblocks: HashMap<i64, (usize, usize)>,
    irb: HashMap<(i64, Stack), usize>,
    work: Vec<(i64, Stack, usize)>,
    exit_blk: Option<usize>,
    brx_cache: HashMap<u32, (Vec<u32>, Vec<i64>)>,
    pub(crate) sb_seen: BTreeSet<u32>,
}

const NO_RD_WRITE: &[&str] = &[
    "ast", "stl", "stg", "sts", "st", "red", "out", "bra", "brx", "exit", "kil", "sync", "brk", "cont", "ssy", "pbk",
    "pcnt", "nop", "depbar", "membar", "isetp", "fsetp", "psetp", "hsetp2", "vsetp", "dsetp",
];

pub const SB_BASE: u32 = 0x110;
pub const SB_COUNT: u32 = 16;

pub fn hex(v: i64) -> String {
    if v < 0 {
        format!("-{:#x}", -v)
    } else {
        format!("{:#x}", v)
    }
}

impl Lifter {
    pub fn new(p: Program, compat: Compat) -> Lifter {
        Lifter {
            p,
            fnc: Function::new(),
            info: Info::default(),
            cur: 0,
            cache: HashMap::new(),
            pcache: HashMap::new(),
            pcond: None,
            cur_pi: None,
            vtg_cc: false,
            zn_cc: false,
            compat,
            insts: vec![],
            by_addr: HashMap::new(),
            mblocks: HashMap::new(),
            irb: HashMap::new(),
            work: vec![],
            exit_blk: None,
            brx_cache: HashMap::new(),
            sb_seen: BTreeSet::new(),
        }
    }

    // ---------- emission helpers ----------
    pub(crate) fn emit(&mut self, op: &'static str, ty: Ty, args: &[usize], attr: Attr) -> usize {
        let n = self.fnc.ops.len();
        self.fnc.ops.push(Op { op, ty, args: args.to_vec(), attr, sym: None, n, psel: None });
        self.fnc.blocks[self.cur].ops.push(n);
        n
    }

    pub(crate) fn o(&self, n: usize) -> &Op {
        &self.fnc.ops[n]
    }

    pub(crate) fn const_(&mut self, v: i64, ty: Ty) -> usize {
        let a = if ty != Ty::Bool { v & 0xFFFF_FFFF } else { (v != 0) as i64 };
        self.emit("const", ty, &[], Attr::I(a))
    }

    pub(crate) fn cu(&mut self, v: i64) -> usize {
        self.const_(v, Ty::U32)
    }

    pub(crate) fn cb(&mut self, v: bool) -> usize {
        self.const_(v as i64, Ty::Bool)
    }

    pub(crate) fn fconst(&mut self, f: f32) -> usize {
        self.const_(f.to_bits() as i64, Ty::F32)
    }

    pub(crate) fn set_block(&mut self, b: usize) {
        self.cur = b;
        self.cache = HashMap::new();
        self.pcache = HashMap::new();
    }

    pub(crate) fn rget(&mut self, r: u32) -> usize {
        if r == RZ {
            let c = self.cu(0);
            self.fnc.ops[c].sym = Some(Sym::Imm(0));
            return c;
        }
        if let Some(&v) = self.cache.get(&r) {
            return v;
        }
        let v = self.emit("rget", Ty::U32, &[], Attr::I(r as i64));
        self.cache.insert(r, v);
        v
    }

    pub(crate) fn rset(&mut self, r: u32, v: usize) {
        if r == RZ {
            return;
        }
        let mut v = v;
        if self.o(v).ty == Ty::F32 {
            v = self.bc_u(v);
        }
        assert!(self.o(v).ty == Ty::U32, "rset of a non-u32 value");
        if let Some(pc) = self.pcond {
            let old = self.rget(r);
            let sym = self.o(v).sym.clone();
            v = self.emit("select", Ty::U32, &[pc, v, old], Attr::None);
            // handle tracing: a predicated MOV/LOP of a handle is read under the same predicate
            self.fnc.ops[v].sym = sym;
            self.fnc.ops[v].psel = self.cur_pi;
        }
        self.emit("rset", Ty::Void, &[v], Attr::I(r as i64));
        self.cache.insert(r, v);
    }

    pub(crate) fn pget(&mut self, p: u32, neg: bool) -> usize {
        let v = if p == PT {
            self.cb(true)
        } else if let Some(&v) = self.pcache.get(&p) {
            v
        } else {
            let v = self.emit("pget", Ty::Bool, &[], Attr::I(p as i64));
            self.pcache.insert(p, v);
            v
        };
        if neg {
            self.emit("lnot", Ty::Bool, &[v], Attr::None)
        } else {
            v
        }
    }

    pub(crate) fn pset(&mut self, p: u32, v: usize) {
        if p == PT {
            return;
        }
        let mut v = v;
        if let Some(pc) = self.pcond {
            let old = self.pget(p, false);
            v = self.emit("select", Ty::Bool, &[pc, v, old], Attr::None);
        }
        self.emit("pset", Ty::Void, &[v], Attr::I(p as i64));
        self.pcache.insert(p, v);
    }

    pub(crate) fn bc_f(&mut self, v: usize) -> usize {
        let o = self.o(v);
        if o.ty == Ty::F32 {
            return v;
        }
        if o.op == "bitcast_u" {
            return o.args[0];
        }
        if o.op == "const" {
            let a = o.attr.int();
            return self.const_(a, Ty::F32);
        }
        self.emit("bitcast_f", Ty::F32, &[v], Attr::None)
    }

    pub(crate) fn bc_u(&mut self, v: usize) -> usize {
        let o = self.o(v);
        if o.ty == Ty::U32 {
            return v;
        }
        if o.op == "bitcast_f" {
            return o.args[0];
        }
        if o.op == "const" {
            let a = o.attr.int();
            return self.cu(a);
        }
        self.emit("bitcast_u", Ty::U32, &[v], Attr::None)
    }

    pub(crate) fn fr(&mut self, r: u32) -> usize {
        let v = self.rget(r);
        self.bc_f(v)
    }

    // ---------- operand B helpers ----------
    /// Constant buffer word at a constant byte offset.
    pub(crate) fn cbuf_const(&mut self, slot: u32, off: i64) -> usize {
        if slot == 1 {
            let v;
            if 0 <= off && (off as usize) + 4 <= self.p.consts.len() {
                let o = off as usize;
                let c = &self.p.consts;
                let w = u32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]);
                v = self.cu(w as i64);
            } else {
                v = self.cu(0);
            }
            let a = self.o(v).attr.int();
            self.fnc.ops[v].sym = Some(Sym::Imm(a as u32));
            return v;
        }
        let e = self.info.cbufs.entry(slot).or_insert(0);
        *e = (*e).max((off + 4) as u32);
        if slot == 0 && (SB_BASE as i64) <= off && off < (SB_BASE + 16 * SB_COUNT) as i64 && (off - SB_BASE as i64) % 16 == 0 {
            self.sb_seen.insert(off as u32);
        }
        let c = self.cu(off);
        let v = self.emit("cbuf", Ty::U32, &[c], Attr::I(slot as i64));
        self.fnc.ops[v].sym = Some(Sym::Cb(slot, off as u32));
        v
    }

    /// b operand for R/I/C forms; `kind` 'f' reads an I-form immediate as a float.
    pub(crate) fn opb(&mut self, i: &Inst, kind: char) -> R<usize> {
        let v = match i.form {
            "R" => self.rget(i.rb()),
            "I" => {
                let v = if kind == 'f' { self.cu(i.imm20f() as i64) } else { self.cu(i.imm20i() as i64) };
                let a = self.o(v).attr.int();
                self.fnc.ops[v].sym = Some(Sym::Imm(a as u32));
                v
            }
            "C" | "RC" => self.cbuf_const(i.cb_slot(), i.cb_off() as i64),
            "I32" => {
                let v = self.cu(i.imm32() as i64);
                let a = self.o(v).attr.int();
                self.fnc.ops[v].sym = Some(Sym::Imm(a as u32));
                v
            }
            f => return un(format!("operand form {} for {}", f, i.name.unwrap_or("?"))),
        };
        Ok(v)
    }

    pub(crate) fn opbu(&mut self, i: &Inst) -> R<usize> {
        self.opb(i, 'u')
    }

    pub(crate) fn opbf(&mut self, i: &Inst) -> R<usize> {
        self.opb(i, 'f')
    }

    pub(crate) fn fneg_abs(&mut self, v: usize, neg: bool, ab: bool) -> usize {
        let mut v = self.bc_f(v);
        if ab {
            v = self.emit("fabs", Ty::F32, &[v], Attr::None);
        }
        if neg {
            v = self.emit("fneg", Ty::F32, &[v], Attr::None);
        }
        v
    }

    pub(crate) fn sat(&mut self, v: usize) -> usize {
        // Maxwell .SAT: NaN -> 0, clamp to [0, 1]
        let z = self.fconst(0.0);
        let one = self.fconst(1.0);
        let gt0 = self.emit("fcmp", Ty::Bool, &[v, z], Attr::I(4));
        let lt1 = self.emit("fcmp", Ty::Bool, &[v, one], Attr::I(1));
        let inner = self.emit("select", Ty::F32, &[lt1, v, one], Attr::None);
        self.emit("select", Ty::F32, &[gt0, inner, z], Attr::None)
    }

    pub(crate) fn fmz_mul(&mut self, a: usize, b: usize, mode: u32) -> usize {
        let mut r = self.emit("fmul", Ty::F32, &[a, b], Attr::None);
        if (mode == 1 || mode == 2) && !self.compat.no_fmz {
            let z = self.fconst(0.0);
            let az = self.emit("fcmp", Ty::Bool, &[a, z], Attr::I(2));
            let bz = self.emit("fcmp", Ty::Bool, &[b, z], Attr::I(2));
            let anyz = self.emit("lor", Ty::Bool, &[az, bz], Attr::None);
            r = self.emit("select", Ty::F32, &[anyz, z, r], Attr::None);
        }
        r
    }

    // ---------- comparisons ----------
    pub(crate) fn fcomp(&mut self, a: usize, b: usize, code: u32) -> usize {
        if code == 0 {
            return self.cb(false);
        }
        if code == 15 {
            return self.cb(true);
        }
        self.emit("fcmp", Ty::Bool, &[a, b], Attr::I(code as i64))
    }

    pub(crate) fn icomp(&mut self, a: usize, b: usize, code: u32, signed: bool) -> usize {
        if code == 0 {
            return self.cb(false);
        }
        if code == 7 {
            return self.cb(true);
        }
        let k: &'static str = match (code, signed) {
            (1, true) => "slt",
            (1, false) => "ult",
            (2, _) => "eq",
            (3, true) => "sle",
            (3, false) => "ule",
            (4, true) => "sgt",
            (4, false) => "ugt",
            (5, _) => "ne",
            (6, true) => "sge",
            (6, false) => "uge",
            _ => panic!("icomp code {}", code),
        };
        self.emit("icmp", Ty::Bool, &[a, b], Attr::S(k))
    }

    pub(crate) fn bop(&mut self, a: usize, b: usize, op: u32) -> R<usize> {
        match op {
            0 => Ok(self.emit("land", Ty::Bool, &[a, b], Attr::None)),
            1 => Ok(self.emit("lor", Ty::Bool, &[a, b], Attr::None)),
            2 => Ok(self.emit("lxor", Ty::Bool, &[a, b], Attr::None)),
            _ => un("bool op 3".into()),
        }
    }

    pub(crate) fn setp_out(&mut self, i: &Inst, r: usize, srcpred: u32, srcpred_inv: bool, bop: u32) -> R<()> {
        let sp = self.pget(srcpred, srcpred_inv);
        let d0 = self.bop(r, sp, bop)?;
        let nr = self.emit("lnot", Ty::Bool, &[r], Attr::None);
        let d1 = self.bop(nr, sp, bop)?;
        self.pset(i.f(3, 3), d0);
        self.pset(i.f(0, 3), d1);
        Ok(())
    }

    // ---------- main ----------
    pub fn run(&mut self) -> R<()> {
        let insts = decoder::decode_code(&self.p.code);
        self.info.insns = insts.len();
        self.vtg_cc = insts.iter().any(|i| i.name == Some("votevtg"));
        self.zn_cc = !self.vtg_cc
            && insts.iter().any(|i| i.name == Some("fset") && i.b(47))
            && insts.iter().any(|i| {
                matches!(i.name, Some("bra") | Some("exit") | Some("sync") | Some("brk") | Some("cont") | Some("kil"))
                    && i.f(0, 5) != 0
                    && i.f(0, 5) != 0xF
            });
        if insts.is_empty() {
            return un("empty program".into());
        }
        let mut by_addr = HashMap::new();
        for (k, i) in insts.iter().enumerate() {
            by_addr.insert(i.addr as i64, k);
        }
        for i in &insts {
            if i.name.is_none() {
                return un(format!("unknown opcode {:016x} at {}", i.w, hex(i.addr as i64)));
            }
        }
        self.insts = insts;
        self.by_addr = by_addr;
        let n = self.insts.len();
        // leaders
        let mut leaders: BTreeSet<i64> = BTreeSet::new();
        leaders.insert(self.insts[0].addr as i64);
        for k in 0..n {
            let i = self.insts[k].clone();
            let nx = if k + 1 < n { Some(self.insts[k + 1].addr as i64) } else { None };
            let name = i.name.unwrap();
            if matches!(name, "bra" | "ssy" | "pbk" | "pcnt") {
                let t = self.branch_target(&i);
                if !self.by_addr.contains_key(&t) && !(name == "bra" && t == i.addr as i64) {
                    return un(format!("{} target {} outside code", name, hex(t)));
                }
                leaders.insert(t);
            }
            if name == "brx" {
                let (_, targets) = self.brx_table(k)?;
                for t in targets {
                    if !self.by_addr.contains_key(&t) {
                        return un(format!("BRX target {} outside code", hex(t)));
                    }
                    leaders.insert(t);
                }
            }
            if matches!(name, "bra" | "exit" | "sync" | "brk" | "cont" | "kil" | "brx" | "ret") {
                if let Some(nx) = nx {
                    leaders.insert(nx);
                }
            }
        }
        let starts: Vec<i64> = leaders.into_iter().collect();
        for (k, &s) in starts.iter().enumerate() {
            let e = if k + 1 < starts.len() { starts[k + 1] } else { self.insts[n - 1].addr as i64 + 8 };
            let b = self.by_addr[&s];
            let mut end = b;
            while end < n && (self.insts[end].addr as i64) < e {
                end += 1;
            }
            self.mblocks.insert(s, (b, end));
        }
        let a0 = self.insts[0].addr as i64;
        let entry = self.get_block(a0, &Vec::new())?;
        self.fnc.entry = entry;
        while let Some((addr, stack, blk)) = self.work.pop() {
            self.lift_block(addr, stack, blk)?;
        }
        self.fnc.compute_preds();
        self.resolve_textures()?;
        Ok(())
    }

    /// Jump table of the BRX at insts[k]: (entries, targets).
    fn brx_table(&mut self, k: usize) -> R<(Vec<u32>, Vec<i64>)> {
        let brx = self.insts[k].clone();
        if let Some(c) = self.brx_cache.get(&brx.addr) {
            return Ok(c.clone());
        }
        let bad = || Unsupported(format!("BRX at {} without a recognized jump table", hex(brx.addr as i64)));
        let writer = |insts: &Vec<Inst>, mut j: usize, reg: u32| -> Option<usize> {
            while j > 0 {
                j -= 1;
                let x = &insts[j];
                let nm = x.name.unwrap();
                if matches!(nm, "bra" | "brx" | "exit" | "sync" | "brk" | "cont" | "ret") {
                    return None;
                }
                if x.rd() == reg && !NO_RD_WRITE.contains(&nm) {
                    return Some(j);
                }
            }
            None
        };
        let insts = &self.insts;
        let j = match writer(insts, k, brx.ra()) {
            Some(j) => j,
            None => return Err(bad()),
        };
        let l = &insts[j];
        if l.name != Some("ldc") || l.f(36, 5) != 1 || l.f(44, 2) != 0 || l.f(48, 3) != 4 || !(l.pred() == PT && !l.pred_neg()) {
            return Err(bad());
        }
        let ldc = l.clone();
        let cb_off = sext(ldc.f(20, 16) as i64, 16);
        let j = match writer(insts, j, ldc.ra()) {
            Some(j) => j,
            None => return Err(bad()),
        };
        let s = &insts[j];
        if s.name != Some("shl") || s.form != "I" || s.imm20i() != 2 {
            return Err(bad());
        }
        let sra = s.ra();
        let j = match writer(insts, j, sra) {
            Some(j) => j,
            None => return Err(bad()),
        };
        let mn = &insts[j];
        if mn.name != Some("imnmx") || mn.form != "I" || mn.b(48) || mn.f(39, 3) != PT || mn.b(42) || mn.f(43, 2) != 0 {
            return Err(bad());
        }
        let count = ((mn.imm20i() & 0xFFFFF) + 1) as i64;
        if count > 256 || cb_off < 0 || cb_off + 4 * count > self.p.consts.len() as i64 {
            return Err(bad());
        }
        let base = brx.addr as i64 + 8 + sext(brx.f(20, 24) as i64, 24);
        let mut entries = Vec::new();
        for n in 0..count {
            let o = (cb_off + 4 * n) as usize;
            let c = &self.p.consts;
            entries.push(u32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]));
        }
        let mut targets = Vec::new();
        for &e in &entries {
            let mut t = (base + e as i64) & 0xFFFF_FFFF;
            if t % 32 == 0 {
                t += 8;
            }
            targets.push(t);
        }
        self.brx_cache.insert(brx.addr, (entries.clone(), targets.clone()));
        Ok((entries, targets))
    }

    pub(crate) fn branch_target(&self, i: &Inst) -> i64 {
        let mut t = i.addr as i64 + 8 + sext(i.f(20, 24) as i64, 24);
        if t.rem_euclid(32) == 0 {
            t += 8; // a target on a scheduling word means the first instruction of that bundle
        }
        t
    }

    fn get_block(&mut self, addr: i64, stack: &Stack) -> R<usize> {
        // Reaching the target of the top sync entry by fall-through pops it.
        let mut stack = stack.clone();
        while let Some(top) = stack.last() {
            if top.1 == addr {
                stack.pop();
            } else {
                break;
            }
        }
        let key = (addr, stack.clone());
        if let Some(&b) = self.irb.get(&key) {
            return Ok(b);
        }
        if self.irb.len() > 4 * self.mblocks.len() + 64 {
            return un("sync stack does not converge".into());
        }
        let b = self.fnc.new_block(Some(addr as u32));
        self.irb.insert(key, b);
        self.work.push((addr, stack, b));
        Ok(b)
    }

    fn lift_block(&mut self, addr: i64, stack: Stack, blk: usize) -> R<()> {
        self.set_block(blk);
        let mut stack = stack;
        let (s, e) = match self.mblocks.get(&addr) {
            Some(&r) => r,
            None => return un(format!("jump into the middle of a block at {}", hex(addr))),
        };
        for idx in s..e {
            let i = self.insts[idx].clone();
            self.pcond = None;
            let guarded = !(i.pred() == PT && !i.pred_neg());
            if i.pred() == PT && i.pred_neg() {
                continue; // never executes
            }
            let name = i.name.unwrap();
            if matches!(name, "ssy" | "pbk" | "pcnt") {
                stack.push((name, self.branch_target(&i)));
                continue;
            }
            if nop_op(name) {
                continue;
            }
            self.cur_pi = if guarded { Some((i.pred(), i.pred_neg())) } else { None };
            if matches!(name, "bra" | "exit" | "sync" | "brk" | "cont" | "kil" | "brx" | "ret") {
                self.lift_flow(&i, guarded, &stack)?;
                if name == "kil" {
                    continue;
                }
                return Ok(());
            }
            if guarded && side_effect(name) {
                let cond = self.pget(i.pred(), i.pred_neg());
                let then = self.fnc.new_block(None);
                let join = self.fnc.new_block(None);
                self.fnc.blocks[self.cur].term = Term::Cbr(cond, then, join);
                self.set_block(then);
                self.lift_inst(&i)?;
                self.fnc.blocks[self.cur].term = Term::Br(join);
                self.set_block(join);
                continue;
            }
            if guarded {
                self.pcond = Some(self.pget(i.pred(), i.pred_neg()));
            }
            self.lift_inst(&i)?;
            self.pcond = None;
        }
        // fall through
        let nx = next_addr(self.insts[e - 1].addr as i64);
        if !self.mblocks.contains_key(&nx) {
            return un("falls off the end of the code".into());
        }
        let b = self.get_block(nx, &stack)?;
        self.fnc.blocks[self.cur].term = Term::Br(b);
        Ok(())
    }

    fn ccc_cond(&mut self, i: &Inst) -> R<Cc> {
        let c = i.f(0, 5);
        if c == 0xF {
            return Ok(Cc::Always);
        }
        if c == 0 {
            return Ok(Cc::Never);
        }
        // Only VOTE.VTG sets the codes our corpus tests; its early exit is a cull optimization.
        if self.vtg_cc {
            return Ok(Cc::Never);
        }
        if self.zn_cc && matches!(c, 2 | 5 | 7 | 8 | 10 | 13 | 18 | 21) {
            // Python evaluates pget('zf'), pget('nf') first, then the lambda body
            let z = self.pget(P_ZF, false);
            let n = self.pget(P_NF, false);
            let v = match c {
                2 => {
                    let nn = self.emit("lnot", Ty::Bool, &[n], Attr::None);
                    self.emit("land", Ty::Bool, &[nn, z], Attr::None)
                }
                5 => self.emit("lnot", Ty::Bool, &[z], Attr::None),
                7 => {
                    let a = self.emit("land", Ty::Bool, &[n, z], Attr::None);
                    self.emit("lnot", Ty::Bool, &[a], Attr::None)
                }
                8 => self.emit("land", Ty::Bool, &[n, z], Attr::None),
                10 => z,
                13 => {
                    let nz = self.emit("lnot", Ty::Bool, &[z], Attr::None);
                    self.emit("lor", Ty::Bool, &[n, nz], Attr::None)
                }
                18 => self.emit("lnot", Ty::Bool, &[n], Attr::None),
                _ => n,
            };
            return Ok(Cc::Cond(v));
        }
        un(format!("condition code test {} on {} at {}", c, i.name.unwrap(), hex(i.addr as i64)))
    }

    /// Z and N flags from a result, as a .CC write sets them (fp: compare as float).
    pub(crate) fn set_zn(&mut self, v: usize, fp: bool) {
        let zero = if fp { self.fconst(0.0) } else { self.cu(0) };
        let (z, n) = if fp {
            let z = self.fcomp(v, zero, 2);
            (z, self.fcomp(v, zero, 1))
        } else {
            let z = self.icomp(v, zero, 2, true);
            (z, self.icomp(v, zero, 1, true))
        };
        self.pset(P_ZF, z);
        self.pset(P_NF, n);
    }

    fn lift_flow(&mut self, i: &Inst, guarded: bool, stack: &Stack) -> R<()> {
        let name = i.name.unwrap();
        let nx_addr = next_addr(i.addr as i64);
        let cc = if matches!(name, "bra" | "exit" | "sync" | "brk" | "cont" | "kil") { self.ccc_cond(i)? } else { Cc::Always };
        if let Cc::Never = cc {
            // never taken: fall through
            if name == "kil" {
                return Ok(());
            }
            let b = self.get_block(nx_addr, stack)?;
            self.fnc.blocks[self.cur].term = Term::Br(b);
            return Ok(());
        }
        let mut cond: Option<usize> = if guarded { Some(self.pget(i.pred(), i.pred_neg())) } else { None };
        if let Cc::Cond(c) = cc {
            cond = Some(match cond {
                None => c,
                Some(cd) => self.emit("land", Ty::Bool, &[cd, c], Attr::None),
            });
        }
        if name == "kil" {
            self.info.demotes = true;
            match cond {
                None => {
                    self.emit("demote", Ty::Void, &[], Attr::None);
                }
                Some(c) => {
                    let then = self.fnc.new_block(None);
                    let join = self.fnc.new_block(None);
                    self.fnc.blocks[self.cur].term = Term::Cbr(c, then, join);
                    self.set_block(then);
                    self.emit("demote", Ty::Void, &[], Attr::None);
                    self.fnc.blocks[self.cur].term = Term::Br(join);
                    self.set_block(join);
                }
            }
            return Ok(());
        }
        let tb;
        match name {
            "bra" => {
                if i.b(5) {
                    return un("BRA.CA (indirect via constant buffer)".into());
                }
                let t = self.branch_target(i);
                if t == i.addr as i64 && cond.is_none() {
                    self.fnc.blocks[self.cur].term = Term::Ret; // trailing self-loop after the last EXIT
                    return Ok(());
                }
                tb = self.get_block(t, stack)?;
            }
            "exit" => {
                tb = self.exit_block()?;
            }
            "sync" | "brk" | "cont" => {
                let want = match name {
                    "sync" => "ssy",
                    "brk" => "pbk",
                    _ => "pcnt",
                };
                let mut st = stack.clone();
                while let Some(top) = st.last() {
                    if top.0 != want {
                        st.pop();
                    } else {
                        break;
                    }
                }
                if st.is_empty() {
                    return un(format!("{} with no {} on the stack at {}", name, want, hex(i.addr as i64)));
                }
                let t = st.last().unwrap().1;
                st.pop();
                tb = self.get_block(t, &st)?;
            }
            "brx" => {
                // compare the loaded table entry (the branch offset itself, not the index) with each
                // distinct entry; the last distinct target takes everything else
                let k = self.by_addr[&(i.addr as i64)];
                let (entries, targets) = self.brx_table(k)?;
                let mut seen = HashSet::new();
                let mut cases: Vec<(u32, i64)> = Vec::new();
                for (e, t) in entries.iter().zip(targets.iter()) {
                    if seen.insert(*t) {
                        cases.push((*e, *t));
                    }
                }
                let head = self.fnc.new_block(None);
                match cond {
                    None => self.fnc.blocks[self.cur].term = Term::Br(head),
                    Some(c) => {
                        let f = self.get_block(nx_addr, stack)?;
                        self.fnc.blocks[self.cur].term = Term::Cbr(c, head, f);
                    }
                }
                self.set_block(head);
                for &(e, t) in &cases[..cases.len() - 1] {
                    let tb = self.get_block(t, stack)?;
                    let nxt = self.fnc.new_block(None);
                    let ra = self.rget(i.ra());
                    let ce = self.cu(e as i64);
                    let eq = self.emit("icmp", Ty::Bool, &[ra, ce], Attr::S("eq"));
                    self.fnc.blocks[self.cur].term = Term::Cbr(eq, tb, nxt);
                    self.set_block(nxt);
                }
                let last = self.get_block(cases[cases.len() - 1].1, stack)?;
                self.fnc.blocks[self.cur].term = Term::Br(last);
                return Ok(());
            }
            _ => return un(name.to_string()),
        }
        match cond {
            None => self.fnc.blocks[self.cur].term = Term::Br(tb),
            Some(c) => {
                let f = self.get_block(nx_addr, stack)?;
                self.fnc.blocks[self.cur].term = Term::Cbr(c, tb, f);
            }
        }
        Ok(())
    }

    fn exit_block(&mut self) -> R<usize> {
        if let Some(b) = self.exit_blk {
            return Ok(b);
        }
        let b = self.fnc.new_block(None);
        let saved_cur = self.cur;
        let saved_cache = std::mem::take(&mut self.cache);
        let saved_pcache = std::mem::take(&mut self.pcache);
        self.set_block(b);
        if self.p.stage == "fs" {
            self.emit_frag_outputs()?;
        }
        self.fnc.blocks[b].term = Term::Ret;
        self.cur = saved_cur;
        self.cache = saved_cache;
        self.pcache = saved_pcache;
        self.exit_blk = Some(b);
        Ok(b)
    }

    fn emit_frag_outputs(&mut self) -> R<()> {
        let sph = self.p.sph();
        let targets = sph[18];
        let mut reg = 0u32;
        for rt in 0..8u32 {
            let m = (targets >> (4 * rt)) & 0xF;
            if m == 0 {
                continue;
            }
            self.info.rt_mask |= 1 << rt;
            for c in 0..4u32 {
                if m & (1 << c) != 0 {
                    let r = self.rget(reg);
                    let v = self.bc_f(r);
                    self.emit("out", Ty::Void, &[v], Attr::Kic("frag", rt, c));
                    self.info.outputs.entry(rt).or_default().insert(c);
                    reg += 1;
                }
            }
        }
        if sph[19] & 1 != 0 {
            return un("fragment sample mask output".into());
        }
        if sph[19] & 2 != 0 {
            self.info.writes_depth = true;
            let r = self.rget(reg);
            let v = self.bc_f(r);
            self.emit("out", Ty::Void, &[v], Attr::Kic("depth", 0, 0));
        }
        Ok(())
    }

    // ---------- symbolic values ----------
    pub(crate) fn sym_bin(&self, kind: &str, a: usize, b: usize) -> Option<Sym> {
        let (sa, sb) = (self.o(a).sym.clone()?, self.o(b).sym.clone()?);
        Self::sym_bin_v(kind, sa, sb)
    }

    fn sym_bin_v(kind: &str, sa: Sym, sb: Sym) -> Option<Sym> {
        if kind == "or" {
            if let Sym::Imm(0) = sa {
                return Some(sb);
            }
            if let Sym::Imm(0) = sb {
                return Some(sa);
            }
        }
        if kind == "add" {
            if let (Sym::Imm(x), Sym::Imm(y)) = (&sa, &sb) {
                return Some(Sym::Imm(x.wrapping_add(*y)));
            }
        }
        let (x, y) = if sa <= sb { (sa, sb) } else { (sb, sa) };
        Some(if kind == "or" { Sym::Or(Box::new(x), Box::new(y)) } else { Sym::Add(Box::new(x), Box::new(y)) })
    }

    fn reg_sym_in(&self, blk: usize, reg: RegKey, seen: &mut Seen) -> SymRes {
        let key = (blk, reg);
        if let Some(r) = seen.map.get(&key) {
            return r.clone();
        }
        seen.map.insert(key, SymRes::Pending);
        let preds = self.fnc.blocks[blk].preds.clone();
        if preds.is_empty() {
            seen.map.insert(key, SymRes::Unknown);
            return SymRes::Unknown;
        }
        let mut vals: Option<Vec<Sym>> = Some(Vec::new());
        for p in preds {
            match self.reg_sym_out(p, reg, seen) {
                SymRes::Pending => continue,
                SymRes::Unknown => {
                    vals = None;
                    break;
                }
                SymRes::Val(s) => {
                    let vs = vals.as_mut().unwrap();
                    if !vs.contains(&s) {
                        vs.push(s);
                    }
                }
            }
        }
        let mut res = SymRes::Unknown;
        if let Some(vs) = &vals {
            if vs.is_empty() {
                return SymRes::Pending; // only reached around a loop so far: optimistic, the caller decides
            }
            if vs.len() == 1 {
                res = SymRes::Val(vs[0].clone());
            }
        }
        seen.map.insert(key, res.clone());
        res
    }

    fn reg_sym_out(&self, blk: usize, reg: RegKey, seen: &mut Seen) -> SymRes {
        let r = match reg {
            RegKey::Local(w) => return self.local_sym_before(blk, w, self.fnc.blocks[blk].ops.len(), seen),
            RegKey::Reg(r) => r,
        };
        for &oid in self.fnc.blocks[blk].ops.iter().rev() {
            let o = self.o(oid);
            if o.op == "rset" && o.attr.int() == r as i64 {
                return self.value_sym(blk, o.args[0], seen);
            }
        }
        self.reg_sym_in(blk, reg, seen)
    }

    /// Word index of a constant local address (shr/iadd of consts), else None.
    fn const_word(&self, v: usize) -> Option<u32> {
        let o = self.o(v);
        if o.op == "const" {
            return Some(o.attr.int() as u32);
        }
        if (o.op == "shr" || o.op == "iadd") && o.args.len() == 2 {
            let a = self.const_word(o.args[0])?;
            let b = self.const_word(o.args[1])?;
            return Some(if o.op == "shr" { a.checked_shr(b).unwrap_or(0) } else { a.wrapping_add(b) });
        }
        None
    }

    fn local_sym_before(&self, blk: usize, w: u32, end: usize, seen: &mut Seen) -> SymRes {
        for &oid in self.fnc.blocks[blk].ops[..end].iter().rev() {
            let o = self.o(oid);
            if o.op != "stl" {
                continue;
            }
            let ow = match self.const_word(o.args[0]) {
                None => return SymRes::Unknown,
                Some(x) => x,
            };
            if ow == w {
                return self.value_sym(blk, o.args[1], seen);
            }
        }
        self.reg_sym_in(blk, RegKey::Local(w), seen)
    }

    fn value_sym(&self, blk: usize, v: usize, seen: &mut Seen) -> SymRes {
        let o = self.o(v);
        let ps = if o.op == "select" { o.psel } else { None };
        if let (Some(pi), Some(ps)) = (seen.pi, ps) {
            if ps.0 == pi.0 && o.sym.is_some() {
                // a predicated write seen by an instruction under the same predicate register: the
                // opposite polarity never sees the written value, only the old one
                return if ps.1 == pi.1 { SymRes::Val(o.sym.clone().unwrap()) } else { self.value_sym(blk, o.args[2], seen) };
            }
        }
        if let Some(s) = &o.sym {
            return SymRes::Val(s.clone());
        }
        if o.op == "rget" {
            return self.reg_sym_in(blk, RegKey::Reg(o.attr.int() as u32), seen);
        }
        if o.op == "ldl" {
            let w = match self.const_word(o.args[0]) {
                None => return SymRes::Unknown,
                Some(w) => w,
            };
            return match self.fnc.blocks[blk].ops.iter().position(|&x| x == v) {
                None => SymRes::Unknown,
                Some(idx) => self.local_sym_before(blk, w, idx, seen),
            };
        }
        if o.op == "or" {
            let a = self.value_sym(blk, o.args[0], seen);
            let b = self.value_sym(blk, o.args[1], seen);
            return match (a, b) {
                (SymRes::Val(a), SymRes::Val(b)) => match Self::sym_bin_v("or", a, b) {
                    Some(s) => SymRes::Val(s),
                    None => SymRes::Unknown,
                },
                _ => SymRes::Unknown,
            };
        }
        SymRes::Unknown
    }

    fn resolve_textures(&mut self) -> R<()> {
        let n = self.info.tex_recs.len();
        // sampling ops first, so a size query can share the binding of a sample of the same handle
        let mut order: Vec<usize> = (0..n).filter(|&k| !self.info.tex_recs[k].query).collect();
        order.extend((0..n).filter(|&k| self.info.tex_recs[k].query));
        for ri in order {
            let rec = self.info.tex_recs[ri].clone();
            let mut sres: Option<SymRes> = None;
            if rec.loc.is_none() {
                let mut seen = Seen { pi: rec.pi, map: HashMap::new() };
                sres = Some(self.value_sym(rec.block, rec.handle, &mut seen));
            }
            let mut loc = rec.loc;
            if loc.is_none() {
                if let Some(SymRes::Val(s)) = &sres {
                    match s {
                        Sym::Cb(2, off) => loc = Some(((2, *off), None)),
                        Sym::Or(a, b) => {
                            if let (Sym::Cb(2, x), Sym::Cb(2, y)) = (&**a, &**b) {
                                let (t, smp) = if x <= y { (*x, *y) } else { (*y, *x) };
                                loc = Some(((2, t), Some((2, smp))));
                            }
                        }
                        _ => {}
                    }
                }
            }
            let loc = match loc {
                Some(l) => l,
                None => {
                    let sr = match &sres {
                        Some(SymRes::Val(s)) => s.repr(),
                        Some(SymRes::Pending) => "'pending'".to_string(),
                        _ => "None".to_string(),
                    };
                    return un(format!("bindless texture handle not traced to c[2] (sym {}) at {}", sr, hex(rec.addr as i64)));
                }
            };
            if rec.image {
                if loc.1.is_some() {
                    return un(format!("image handle with a sampler part at {}", hex(rec.addr as i64)));
                }
                if let Some(prev) = self.info.images.get(&loc.0) {
                    if (prev.dim, prev.arr) != (rec.dim.unwrap(), rec.arr) {
                        return un(format!("image ({}, {}) used with two dimensions", loc.0 .0, loc.0 .1));
                    }
                }
                self.info.images.insert(loc.0, ImgInfo { dim: rec.dim.unwrap(), arr: rec.arr });
                self.info.tex_recs[ri].key = Some(TexKey::Img(loc.0));
                continue;
            }
            let mut dim = rec.dim;
            if rec.query {
                // The header query needs an image type the instruction does not give. Use the type of
                // another access to the same handle (a storage image first, then a sample); with none, a
                // 2D texture, or 3D when depth is asked for.
                if loc.1.is_none() && self.info.images.contains_key(&loc.0) {
                    self.info.tex_recs[ri].key = Some(TexKey::Img(loc.0));
                    continue;
                }
                let mut same: Vec<&TexKey> =
                    self.info.textures.iter().filter(|k| matches!(k, TexKey::Tex(l, ..) if *l == loc)).collect();
                if !same.is_empty() {
                    same.sort_by_key(|k| match k {
                        TexKey::Tex(_, d, a, dc) => (*dc, format!("'{}', {}", d, if *a { "True" } else { "False" })),
                        _ => (false, String::new()),
                    });
                    let pick = same[0].clone();
                    self.info.tex_recs[ri].key = Some(pick);
                    continue;
                }
                dim = Some(if rec.qmask & 4 != 0 { "3d" } else { "2d" });
                self.info.tex_recs[ri].dim = dim;
            }
            let key = TexKey::Tex(loc, dim.unwrap(), rec.arr, rec.dc);
            self.info.tex_recs[ri].key = Some(key.clone());
            if !self.info.textures.contains(&key) {
                self.info.textures.push(key);
            }
        }
        Ok(())
    }
}

pub fn lift(p: Program, compat: Compat) -> R<(Function, Info, Program)> {
    let mut lf = Lifter::new(p, compat);
    lf.run()?;
    Ok((lf.fnc, lf.info, lf.p))
}
