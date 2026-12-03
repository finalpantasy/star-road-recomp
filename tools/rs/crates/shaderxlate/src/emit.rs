//! IR to SPIR-V emitter (port of emit.py). Two control-flow strategies share the per-block code
//! generator: structured (nested selections and loops from post-dominators) and a dispatcher
//! fallback. Id allocation order mirrors the Python emitter call for call, because the output must
//! be byte-identical.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::ir::*;
use crate::jobj;
use crate::json::Value;
use crate::lift::{Compat, Info, Program, TexKey};
use crate::spirv::{self, dec, glsl, op, Module};

pub enum EmitErr {
    Emit(String),
    Fallback(String),
}

pub type ER<T> = Result<T, EmitErr>;

fn ee<T>(s: String) -> ER<T> {
    Err(EmitErr::Emit(s))
}

fn fb<T>(s: &str) -> ER<T> {
    Err(EmitErr::Fallback(s.to_string()))
}

const EXIT_STATE: u32 = 0xFFFF_FFFF;
const SCOPE_SUBGROUP: u32 = 3;
const IMG_BIAS: u32 = 0x1;
const IMG_LOD: u32 = 0x2;
const IMG_CONSTOFF: u32 = 0x8;
const IMG_SAMPLE: u32 = 0x40;

pub fn set_of_stage(s: &str) -> u32 {
    match s {
        "vs" => 0,
        "fs" => 1,
        "gs" => 2,
        "tcs" => 3,
        "tes" => 4,
        _ => 0,
    }
}

fn exec_of_stage(s: &str) -> u32 {
    match s {
        "vs" => 0,
        "tcs" => 1,
        "tes" => 2,
        "gs" => 3,
        "fs" => 4,
        _ => 5,
    }
}

fn dim_spv(d: &str) -> u32 {
    match d {
        "1d" => 0,
        "2d" => 1,
        "3d" => 2,
        "cube" => 3,
        _ => 1, // 2dms
    }
}

fn fcmp_op(code: u32) -> Option<u32> {
    Some(match code {
        1 => op::FOrdLessThan,
        2 => op::FOrdEqual,
        3 => op::FOrdLessThanEqual,
        4 => op::FOrdGreaterThan,
        5 => op::FOrdNotEqual,
        6 => op::FOrdGreaterThanEqual,
        9 => op::FUnordLessThan,
        10 => op::FUnordEqual,
        11 => op::FUnordLessThanEqual,
        12 => op::FUnordGreaterThan,
        13 => op::FUnordNotEqual,
        14 => op::FUnordGreaterThanEqual,
        _ => return None,
    })
}

fn icmp_op(s: &str) -> u32 {
    match s {
        "eq" => op::IEqual,
        "ne" => op::INotEqual,
        "slt" => op::SLessThan,
        "ult" => op::ULessThan,
        "sle" => op::SLessThanEqual,
        "ule" => op::ULessThanEqual,
        "sgt" => op::SGreaterThan,
        "ugt" => op::UGreaterThan,
        "sge" => op::SGreaterThanEqual,
        "uge" => op::UGreaterThanEqual,
        _ => panic!("icmp {}", s),
    }
}

fn bin_u(name: &str) -> Option<u32> {
    Some(match name {
        "iadd" => op::IAdd,
        "isub" => op::ISub,
        "imul" => op::IMul,
        "and" => op::BitwiseAnd,
        "or" => op::BitwiseOr,
        "xor" => op::BitwiseXor,
        "shl" => op::ShiftLeftLogical,
        "shr" => op::ShiftRightLogical,
        "sar" => op::ShiftRightArithmetic,
        _ => return None,
    })
}

fn ext_u2(name: &str) -> Option<u32> {
    Some(match name {
        "umin" => glsl::UMin,
        "umax" => glsl::UMax,
        "smin" => glsl::SMin,
        "smax" => glsl::SMax,
        _ => return None,
    })
}

fn ext_f1(name: &str) -> Option<u32> {
    Some(match name {
        "fsin" => glsl::Sin,
        "fcos" => glsl::Cos,
        "fex2" => glsl::Exp2,
        "flg2" => glsl::Log2,
        "frsq" => glsl::InverseSqrt,
        "fsqrt" => glsl::Sqrt,
        "ffloor" => glsl::Floor,
        "fceil" => glsl::Ceil,
        "ftrunc" => glsl::Trunc,
        "fround" => glsl::RoundEven,
        "fabs" => glsl::FAbs,
        _ => return None,
    })
}

fn is_statement(name: &str) -> bool {
    matches!(name, "rset" | "pset" | "out" | "stl" | "demote" | "gs_emit" | "gs_cut" | "sust")
}

fn sext4(v: u32) -> i64 {
    if v & 8 != 0 {
        v as i64 - 16
    } else {
        v as i64
    }
}

fn bit_length(v: u32) -> u32 {
    32 - v.leading_zeros()
}

// ---------------------------------------------------------------- analysis

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Live {
    R(u32),
    P(u32),
}

fn walk(f: &Function, bid: usize, live: &mut HashSet<Live>, mark: &mut Option<&mut HashSet<usize>>) {
    let b = &f.blocks[bid];
    let mut need: HashSet<usize> = HashSet::new();
    if let Term::Cbr(c, _, _) = b.term {
        need.insert(c);
    }
    for &n in b.ops.iter().rev() {
        let o = &f.ops[n];
        let mut root = false;
        if o.op == "rset" {
            let k = Live::R(o.attr.int() as u32);
            if live.contains(&k) {
                root = true;
                live.remove(&k);
            }
        } else if o.op == "pset" {
            let k = Live::P(o.attr.int() as u32);
            if live.contains(&k) {
                root = true;
                live.remove(&k);
            }
        } else if is_statement(o.op) {
            root = true;
        }
        if root {
            need.insert(o.n);
        }
        if need.contains(&o.n) {
            if o.op == "rget" {
                live.insert(Live::R(o.attr.int() as u32));
            } else if o.op == "pget" {
                live.insert(Live::P(o.attr.int() as u32));
            }
            let args: &[usize] = if matches!(o.op, "tex" | "txq" | "sust") { &o.args[1..] } else { &o.args[..] };
            for &a in args {
                need.insert(a);
            }
        }
    }
    if let Some(m) = mark {
        m.extend(need.iter().copied());
    }
}

/// Reachable blocks (Python stack order), preds among them, and the set of live op numbers.
pub fn analyze(f: &mut Function) -> (Vec<usize>, HashSet<usize>) {
    let blocks = f.reachable();
    for &b in &blocks {
        f.blocks[b].preds.clear();
    }
    for &b in &blocks {
        for s in f.blocks[b].succs() {
            f.blocks[s].preds.push(b);
        }
    }
    let mut live_in: HashMap<usize, HashSet<Live>> = blocks.iter().map(|&b| (b, HashSet::new())).collect();
    let order: Vec<usize> = blocks.iter().rev().copied().collect();
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &order {
            let mut out: HashSet<Live> = HashSet::new();
            for s in f.blocks[b].succs() {
                out.extend(live_in[&s].iter().copied());
            }
            walk(f, b, &mut out, &mut None);
            if out != live_in[&b] {
                live_in.insert(b, out);
                changed = true;
            }
        }
    }
    let mut mark: HashSet<usize> = HashSet::new();
    for &b in &blocks {
        let mut out: HashSet<Live> = HashSet::new();
        for s in f.blocks[b].succs() {
            out.extend(live_in[&s].iter().copied());
        }
        let mut m = Some(&mut mark);
        walk(f, b, &mut out, &mut m);
    }
    (blocks, mark)
}

pub struct LoopInfo {
    pub head: usize,
    pub body: HashSet<usize>,
    pub exit: Option<usize>,
}

/// Natural loops of a reducible CFG in the order the Python dict gets them.
fn find_loops(bl: &[Block], blocks: &[usize]) -> ER<Vec<LoopInfo>> {
    let entry = blocks[0];
    let mut rpo: Vec<usize> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    seen.insert(entry);
    let mut onstack: HashSet<usize> = HashSet::new();
    onstack.insert(entry);
    let mut retreat: Vec<(usize, usize)> = Vec::new();
    let mut st: Vec<(usize, Vec<usize>, usize)> = vec![(entry, bl[entry].succs(), 0)];
    while !st.is_empty() {
        let top = st.len() - 1;
        let (x, ref succs, ix) = st[top];
        if ix >= succs.len() {
            onstack.remove(&x);
            rpo.push(x);
            st.pop();
            continue;
        }
        let n = succs[ix];
        st[top].2 += 1;
        if onstack.contains(&n) {
            retreat.push((x, n));
        } else if !seen.contains(&n) {
            seen.insert(n);
            onstack.insert(n);
            st.push((n, bl[n].succs(), 0));
        }
    }
    rpo.reverse();
    if retreat.is_empty() {
        return Ok(vec![]);
    }
    let mut dom: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    dom.insert(entry, [entry].into_iter().collect());
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &rpo[1..] {
            let ps: Vec<&BTreeSet<usize>> = bl[b].preds.iter().filter_map(|q| dom.get(q)).collect();
            let mut d: BTreeSet<usize> = if ps.is_empty() {
                BTreeSet::new()
            } else {
                let mut acc = ps[0].clone();
                for p in &ps[1..] {
                    acc = acc.intersection(p).copied().collect();
                }
                acc
            };
            d.insert(b);
            if dom.get(&b) != Some(&d) {
                dom.insert(b, d);
                changed = true;
            }
        }
    }
    let mut loops: Vec<LoopInfo> = Vec::new();
    for &(src, h) in &retreat {
        if !dom.get(&src).map(|d| d.contains(&h)).unwrap_or(false) {
            return fb("irreducible control flow");
        }
        let ix = match loops.iter().position(|l| l.head == h) {
            Some(i) => i,
            None => {
                loops.push(LoopInfo { head: h, body: [h].into_iter().collect(), exit: None });
                loops.len() - 1
            }
        };
        let mut work = vec![src];
        while let Some(x) = work.pop() {
            if loops[ix].body.contains(&x) {
                continue;
            }
            loops[ix].body.insert(x);
            work.extend(bl[x].preds.iter().copied());
        }
    }
    for l in loops.iter_mut() {
        let mut exits: BTreeSet<usize> = BTreeSet::new();
        for &n in &l.body {
            for t in bl[n].succs() {
                if !l.body.contains(&t) {
                    exits.insert(t);
                }
            }
        }
        if exits.len() > 1 {
            return fb(&format!("loop with {} exit targets", exits.len()));
        }
        l.exit = exits.into_iter().next();
    }
    Ok(loops)
}

/// Immediate post-dominator of each block (None = virtual exit); `succ` is the post-dominance graph.
fn ipdoms(blocks: &[usize], succ: &HashMap<usize, Vec<usize>>) -> HashMap<usize, Option<usize>> {
    let mut order: Vec<usize> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let b0 = blocks[0];
    let mut st: Vec<(usize, usize)> = vec![(b0, 0)];
    seen.insert(b0);
    while !st.is_empty() {
        let top = st.len() - 1;
        let (x, ix) = st[top];
        let ss = &succ[&x];
        if ix >= ss.len() {
            order.push(x);
            st.pop();
            continue;
        }
        st[top].1 += 1;
        let n = ss[ix];
        if !seen.contains(&n) {
            seen.insert(n);
            st.push((n, 0));
        }
    }
    let mut pd: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    for &b in &order {
        let ss = &succ[&b];
        if ss.is_empty() {
            pd.insert(b, [b].into_iter().collect());
            continue;
        }
        let mut acc: Option<BTreeSet<usize>> = None;
        for s in ss {
            let ps = pd.get(s).expect("post-dominator order");
            acc = Some(match acc {
                None => ps.clone(),
                Some(a) => a.intersection(ps).copied().collect(),
            });
        }
        let mut a = acc.unwrap();
        a.insert(b);
        pd.insert(b, a);
    }
    let mut res = HashMap::new();
    for &b in blocks {
        let p = pd.get(&b).expect("post-dominator of unreached block");
        let mut best: Option<usize> = None;
        for &c in p.iter() {
            if c == b {
                continue;
            }
            if best.is_none() || pd[&c].len() > pd[&best.unwrap()].len() {
                best = Some(c);
            }
        }
        res.insert(b, best);
    }
    res
}

// ---------------------------------------------------------------- emitter

#[derive(Clone, Copy, PartialEq)]
enum Init {
    No,
    Zero,
    W1,
}

struct St {
    loops: Vec<LoopInfo>,
    ix: HashMap<usize, usize>,
    hl_of: HashMap<usize, u32>,
    ipd: HashMap<usize, Option<usize>>,
    emitted: HashSet<usize>,
}

type TexVar = (u32, u32, u32);
type ImgVar = (u32, u32, &'static str, bool);

pub struct Emitter {
    ops: Rc<Vec<Op>>,
    entry: usize,
    live_cell: Rc<HashSet<usize>>,
    blocks_all: Vec<Block>,
    info: Info,
    p: Program,
    compat: Compat,
    stage: &'static str,
    mode: &'static str,
    pub m: Module,
    t_void: u32,
    t_bool: u32,
    t_u32: u32,
    t_i32: u32,
    t_f32: u32,
    t_v4f: u32,
    t_v2f: u32,
    t_v4u: u32,
    t_ivec: [u32; 5],
    t_fvec: [u32; 5],
    set: u32,
    interface: Vec<u32>,
    inputs: Vec<((&'static str, u32), u32)>,
    outputs: Vec<((&'static str, u32), u32)>,
    regvars: HashMap<u32, u32>,
    predvars: HashMap<u32, u32>,
    fvars: Vec<u32>,
    ubos: HashMap<u32, u32>,
    textures: HashMap<TexKey, TexVar>,
    manifest_tex: Vec<Value>,
    manifest_img: Vec<Value>,
    images: HashMap<(u32, u32), ImgVar>,
    manifest_ubo: Vec<Value>,
    manifest_ssbo: Vec<Value>,
    ssbos: HashMap<u32, u32>,
    c1var: Option<u32>,
    c1len: u32,
    localvar: Option<u32>,
    local_len: u32,
    uses_lane: bool,
    v: HashMap<usize, u32>,
    noc: Vec<u32>,
    code: Vec<u32>,
    labels: HashMap<usize, u32>,
    cf_mode: &'static str,
    fallback_reason: Option<String>,
}

const GS_IN_VERTICES: u32 = 3;

fn gs_topology(t: u32) -> Option<(&'static str, u32)> {
    match t {
        1 => Some(("points", 27)),
        6 => Some(("line_strip", 28)),
        7 => Some(("triangle_strip", 29)),
        _ => None,
    }
}

fn key_str(k: &(&'static str, u32)) -> String {
    format!("('{}', {})", k.0, k.1)
}

impl Emitter {
    pub fn new(fnc: Function, info: Info, p: Program, mode: &'static str, compat: Compat) -> Emitter {
        let mut m = Module::new();
        m.cap("Shader");
        let t_void = m.t_void();
        let t_bool = m.t_bool();
        let t_u32 = m.t_u32();
        let t_i32 = m.t_i32();
        let t_f32 = m.t_f32();
        let t_v4f = m.t_vec(t_f32, 4);
        let t_v2f = m.t_vec(t_f32, 2);
        let t_v4u = m.t_vec(t_u32, 4);
        let iv2 = m.t_vec(t_i32, 2);
        let iv3 = m.t_vec(t_i32, 3);
        let iv4 = m.t_vec(t_i32, 4);
        let fv3 = m.t_vec(t_f32, 3);
        let stage = p.stage;
        Emitter {
            ops: Rc::new(fnc.ops),
            entry: fnc.entry,
            live_cell: Rc::new(HashSet::new()),
            blocks_all: fnc.blocks,
            info,
            p,
            compat,
            stage,
            mode,
            m,
            t_void,
            t_bool,
            t_u32,
            t_i32,
            t_f32,
            t_v4f,
            t_v2f,
            t_v4u,
            t_ivec: [0, t_i32, iv2, iv3, iv4],
            t_fvec: [0, t_f32, t_v2f, fv3, t_v4f],
            set: set_of_stage(stage),
            interface: vec![],
            inputs: vec![],
            outputs: vec![],
            regvars: HashMap::new(),
            predvars: HashMap::new(),
            fvars: vec![],
            ubos: HashMap::new(),
            textures: HashMap::new(),
            manifest_tex: vec![],
            manifest_img: vec![],
            images: HashMap::new(),
            manifest_ubo: vec![],
            manifest_ssbo: vec![],
            ssbos: HashMap::new(),
            c1var: None,
            c1len: 0,
            localvar: None,
            local_len: 0,
            uses_lane: false,
            v: HashMap::new(),
            noc: vec![],
            code: vec![],
            labels: HashMap::new(),
            cf_mode: "structured",
            fallback_reason: None,
        }
    }

    // ---- small helpers
    fn ins(&mut self, opc: u32, w: &[u32]) {
        spirv::ins(&mut self.code, opc, w);
    }

    fn new_(&mut self, opc: u32, ty: u32, w: &[u32]) -> u32 {
        let r = self.m.id();
        let mut words = Vec::with_capacity(w.len() + 2);
        words.push(ty);
        words.push(r);
        words.extend_from_slice(w);
        spirv::ins(&mut self.code, opc, &words);
        r
    }

    fn ext(&mut self, ty: u32, inst: u32, args: &[u32]) -> u32 {
        let r = self.m.id();
        let g = self.m.glsl_id();
        let mut words = vec![ty, r, g, inst];
        words.extend_from_slice(args);
        spirv::ins(&mut self.code, op::ExtInst, &words);
        r
    }

    fn cu(&mut self, v: u32) -> u32 {
        self.m.const_u32(v)
    }

    fn cf(&mut self, f: f32) -> u32 {
        self.m.const_f32(f)
    }

    fn ty_id(&self, t: Ty) -> u32 {
        match t {
            Ty::U32 => self.t_u32,
            Ty::F32 => self.t_f32,
            Ty::Bool => self.t_bool,
            Ty::V4f => self.t_v4f,
            Ty::Void => panic!("void value used"),
        }
    }

    fn t_v3u(&mut self) -> u32 {
        let u = self.t_u32;
        self.m.t_vec(u, 3)
    }

    fn get(&mut self, n: usize, want: Ty) -> ER<u32> {
        let r = *self.v.get(&n).expect("value not emitted");
        let ops = self.ops.clone();
        let o = &ops[n];
        if o.ty == want {
            return Ok(r);
        }
        if (o.ty == Ty::U32 && want == Ty::F32) || (o.ty == Ty::F32 && want == Ty::U32) {
            let t = self.ty_id(want);
            return Ok(self.new_(op::Bitcast, t, &[r]));
        }
        ee(format!("type {} used as {} ({})", o.ty.name(), want.name(), o.op))
    }

    // ---- variables
    fn fvar(&mut self, ty: u32, init: Option<u32>) -> u32 {
        let pt = self.m.t_ptr("Function", ty);
        let v = self.m.id();
        match init {
            None => spirv::ins(&mut self.fvars, op::Variable, &[pt, v, 7]),
            Some(i) => spirv::ins(&mut self.fvars, op::Variable, &[pt, v, 7, i]),
        }
        v
    }

    fn regvar(&mut self, r: u32) -> u32 {
        if let Some(&v) = self.regvars.get(&r) {
            return v;
        }
        let init = self.cu(0);
        let t = self.t_u32;
        let v = self.fvar(t, Some(init));
        self.regvars.insert(r, v);
        self.m.name(v, &format!("R{}", r));
        v
    }

    fn predvar(&mut self, p: u32) -> u32 {
        if let Some(&v) = self.predvars.get(&p) {
            return v;
        }
        let init = self.m.const_bool(false);
        let t = self.t_bool;
        let v = self.fvar(t, Some(init));
        self.predvars.insert(p, v);
        self.m.name(v, &format!("P{}", pred_name(p)));
        v
    }

    fn io_var(&mut self, sc: &'static str, ty: u32, name: &str, init: Init) -> u32 {
        let v;
        match init {
            Init::W1 => {
                let z = self.m.const_f32(0.0);
                let pt = self.m.t_ptr(sc, ty);
                let one = self.m.const_f32(1.0);
                let cc = self.m.const_composite(ty, &[z, z, z, one]);
                v = self.m.gvar(pt, sc, Some(cc));
            }
            Init::Zero => {
                let pt = self.m.t_ptr(sc, ty);
                let nl = self.m.const_null(ty);
                v = self.m.gvar(pt, sc, Some(nl));
            }
            Init::No => {
                let pt = self.m.t_ptr(sc, ty);
                v = self.m.gvar(pt, sc, None);
            }
        }
        self.m.name(v, name);
        self.interface.push(v);
        v
    }

    fn find_in(&self, key: (&'static str, u32)) -> Option<u32> {
        self.inputs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    fn find_out(&self, key: (&'static str, u32)) -> Option<u32> {
        self.outputs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    fn input_var(&mut self, kind: &'static str, idx: u32) -> ER<u32> {
        let key = (kind, idx);
        if let Some(v) = self.find_in(key) {
            return Ok(v);
        }
        let v;
        match kind {
            "gen" => {
                let t = self.t_v4f;
                v = self.io_var("Input", t, &format!("in{}", idx), Init::No);
                self.m.deco(v, dec::Location, &[idx]);
                if self.stage == "fs" {
                    let t = self.info.input_interp.get(&idx).copied().unwrap_or(2);
                    if t == 1 {
                        self.m.deco(v, dec::Flat, &[]);
                    } else if t == 3 {
                        self.m.deco(v, dec::NoPerspective, &[]);
                    }
                }
            }
            "frag_coord" => {
                let t = self.t_v4f;
                v = self.io_var("Input", t, "FragCoord", Init::No);
                self.m.deco(v, dec::BuiltIn, &[15]);
            }
            "point_coord" => {
                let t = self.t_v2f;
                v = self.io_var("Input", t, "PointCoord", Init::No);
                self.m.deco(v, dec::BuiltIn, &[16]);
            }
            "front_facing" => {
                let t = self.t_bool;
                v = self.io_var("Input", t, "FrontFacing", Init::No);
                self.m.deco(v, dec::BuiltIn, &[17]);
            }
            "vertex_id" => {
                let t = self.t_i32;
                v = self.io_var("Input", t, "VertexIndex", Init::No);
                self.m.deco(v, dec::BuiltIn, &[42]);
            }
            "instance_id" => {
                let t = self.t_i32;
                v = self.io_var("Input", t, "InstanceIndex", Init::No);
                self.m.deco(v, dec::BuiltIn, &[43]);
            }
            "local_invocation_id" | "workgroup_id" => {
                let t = self.t_v3u();
                let l = kind.starts_with('l');
                v = self.io_var("Input", t, if l { "LocalInvocationId" } else { "WorkgroupId" }, Init::No);
                self.m.deco(v, dec::BuiltIn, &[if l { 27 } else { 26 }]);
            }
            "lane_id" => {
                self.m.cap("GroupNonUniform");
                let t = self.t_u32;
                v = self.io_var("Input", t, "SubgroupLocalInvocationId", Init::No);
                self.m.deco(v, dec::BuiltIn, &[41]);
                if self.stage == "fs" {
                    self.m.deco(v, dec::Flat, &[]);
                }
            }
            _ => return ee(format!("input {}", kind)),
        }
        self.inputs.push((key, v));
        Ok(v)
    }

    fn output_var(&mut self, kind: &'static str, idx: u32) -> ER<u32> {
        let key = (kind, idx);
        if let Some(v) = self.find_out(key) {
            return Ok(v);
        }
        let v;
        match kind {
            "gen" => {
                let t = self.t_v4f;
                v = self.io_var("Output", t, &format!("out{}", idx), if self.compat.gen_null { Init::Zero } else { Init::W1 });
                self.m.deco(v, dec::Location, &[idx]);
            }
            "frag" => {
                let t = self.t_v4f;
                v = self.io_var("Output", t, &format!("rt{}", idx), Init::Zero);
                self.m.deco(v, dec::Location, &[idx]);
            }
            "depth" => {
                let t = self.t_f32;
                v = self.io_var("Output", t, "FragDepth", Init::No);
                self.m.deco(v, dec::BuiltIn, &[22]);
            }
            "position" => {
                let t = self.t_v4f;
                v = self.io_var("Output", t, "Position", Init::W1);
                self.m.deco(v, dec::BuiltIn, &[0]);
                self.m.deco(v, dec::Invariant, &[]);
            }
            "point_size" => {
                let t = self.t_f32;
                v = self.io_var("Output", t, "PointSize", Init::No);
                self.m.deco(v, dec::BuiltIn, &[1]);
            }
            "clip" => {
                let n = bit_length(self.info.clip_written).max(1);
                let f = self.t_f32;
                let a = self.m.t_array(f, n);
                v = self.io_var("Output", a, "ClipDistance", Init::No);
                self.m.deco(v, dec::BuiltIn, &[3]);
                self.m.cap("ClipDistance");
            }
            "layer" | "viewport" => {
                let t = self.t_i32;
                v = self.io_var("Output", t, kind, Init::No);
                self.m.deco(v, dec::BuiltIn, &[if kind == "layer" { 9 } else { 10 }]);
                if self.stage != "gs" {
                    self.m.cap("ShaderViewportIndexLayerEXT");
                    self.m.ext("SPV_EXT_shader_viewport_index_layer");
                } else if kind == "viewport" {
                    self.m.cap("MultiViewport");
                }
            }
            _ => return ee(format!("output {}", kind)),
        }
        self.outputs.push((key, v));
        Ok(v)
    }

    // ---- resources
    fn plan_resources(&mut self, blocks: &[usize], live: &HashSet<usize>) {
        let mut slots: HashMap<u32, u32> = HashMap::new();
        let mut texkeys: Vec<TexKey> = Vec::new();
        let mut imgkeys: BTreeSet<(u32, u32)> = BTreeSet::new();
        let mut sbs: BTreeSet<u32> = BTreeSet::new();
        let ops = self.ops.clone();
        for &b in blocks {
            for &n in &self.blocks_all[b].ops {
                if !live.contains(&n) {
                    continue;
                }
                let o = &ops[n];
                match o.op {
                    "cbuf" => {
                        let off = &ops[o.args[0]];
                        let hi: u32 = if off.op != "const" { 0x10000 } else { off.attr.int() as u32 + 4 };
                        let e = slots.entry(o.attr.int() as u32).or_insert(0);
                        *e = (*e).max(hi);
                    }
                    "sload" => {
                        sbs.insert(o.attr.int() as u32);
                    }
                    "tex" | "txq" | "sust" => {
                        let tk = match &o.attr {
                            Attr::Tex(t) => t.tkey,
                            Attr::Txq { tkey, .. } => *tkey,
                            Attr::Sust { tkey, .. } => *tkey,
                            _ => panic!("texture attr"),
                        };
                        let k = self.info.tex_recs[tk].key.clone().expect("texture key");
                        match k {
                            TexKey::Img(loc) => {
                                imgkeys.insert(loc);
                            }
                            k => {
                                if !texkeys.contains(&k) {
                                    texkeys.push(k);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut binding: u32 = 1;
        let mut slot_list: Vec<u32> = slots.keys().copied().collect();
        slot_list.sort();
        for slot in slot_list {
            let size = 0x10000u32.min((slots[&slot] + 15) & !15);
            let n = size / 16;
            let v4u = self.t_v4u;
            let arr = self.m.t_array(v4u, n);
            if self.m.stride_first(arr) {
                self.m.deco(arr, dec::ArrayStride, &[16]);
            }
            let st = self.m.t_struct(&format!("ubo{}", slot), &[arr]);
            self.m.deco(st, dec::Block, &[]);
            self.m.mdeco(st, 0, dec::Offset, &[0]);
            let pt = self.m.t_ptr("Uniform", st);
            let var = self.m.gvar(pt, "Uniform", None);
            self.m.name(var, &format!("c{}", slot));
            self.m.deco(var, dec::DescriptorSet, &[self.set]);
            self.m.deco(var, dec::Binding, &[binding]);
            self.ubos.insert(slot, var);
            self.manifest_ubo.push(jobj! {
                "binding" => Value::Int(binding as i64), "cbuf" => Value::Int(slot as i64),
                "nvn_index" => Value::Int(slot as i64 - 3), "size" => Value::Int(size as i64)});
            binding += 1;
        }
        for k in texkeys {
            let (h, s, dim, arr, dc) = match &k {
                TexKey::Tex(loc, dim, arr, dc) => (loc.0, loc.1, *dim, *arr, *dc),
                _ => panic!("tex key"),
            };
            let f32t = self.t_f32;
            let img = self.m.t_image(f32t, dim_spv(dim), dc as u32, arr as u32, (dim == "2dms") as u32, 1, 0);
            if dim == "1d" {
                self.m.cap("Sampled1D");
            }
            if dim == "cube" && arr {
                self.m.cap("ImageCubeArray");
            }
            let simg = self.m.t_sampled_image(img);
            let pt = self.m.t_ptr("UniformConstant", simg);
            let var = self.m.gvar(pt, "UniformConstant", None);
            self.m.name(var, &format!("tex{}", binding));
            self.m.deco(var, dec::DescriptorSet, &[self.set]);
            self.m.deco(var, dec::Binding, &[binding]);
            self.textures.insert(k.clone(), (var, img, simg));
            let hoff = h.1;
            let nvn;
            match s {
                None => {
                    if (0x20..0x168).contains(&hoff) && (hoff - 0x20) % 8 == 0 {
                        nvn = jobj! {"kind" => Value::s("combined"), "index" => Value::Int(((hoff - 0x20) / 8) as i64)};
                    } else {
                        nvn = jobj! {"kind" => Value::s("raw")};
                    }
                }
                Some(sv) => {
                    let soff = sv.1;
                    if (0x168..0x568).contains(&hoff) && 0x568 <= soff && (hoff - 0x168) % 8 == 0 && (soff - 0x568) % 8 == 0 {
                        nvn = jobj! {"kind" => Value::s("separate"), "index" => Value::Int(((hoff - 0x168) / 8) as i64),
                                     "sampler_index" => Value::Int(((soff - 0x568) / 8) as i64)};
                    } else {
                        nvn = jobj! {"kind" => Value::s("raw")};
                    }
                }
            }
            let mut d = jobj! {
                "binding" => Value::Int(binding as i64),
                "dim" => Value::Str(format!("{}{}", dim, if arr { "_array" } else { "" })),
                "shadow" => Value::Bool(dc),
                "array_len" => Value::Int(1),
                "handle" => jobj!{"cbuf" => Value::Int(h.0 as i64), "offset" => Value::Int(hoff as i64)},
                "sampler_handle" => match s {
                    Some(sv) => jobj!{"cbuf" => Value::Int(sv.0 as i64), "offset" => Value::Int(sv.1 as i64)},
                    None => Value::Null },
                "nvn" => nvn};
            if dim == "2dms" {
                d.set("multisample", Value::Bool(true));
            }
            self.manifest_tex.push(d);
            binding += 1;
        }
        for loc in imgkeys {
            let (dim, arr) = {
                let d = &self.info.images[&loc];
                (d.dim, d.arr)
            };
            let f32t = self.t_f32;
            let img = self.m.t_image(f32t, dim_spv(dim), 0, arr as u32, 0, 2, 0);
            if dim == "1d" {
                self.m.cap("Image1D");
            }
            self.m.cap("StorageImageWriteWithoutFormat");
            let pt = self.m.t_ptr("UniformConstant", img);
            let var = self.m.gvar(pt, "UniformConstant", None);
            self.m.name(var, &format!("img{}", binding));
            self.m.deco(var, dec::DescriptorSet, &[self.set]);
            self.m.deco(var, dec::Binding, &[binding]);
            self.images.insert(loc, (var, img, dim, arr));
            let off = loc.1;
            let nvn = if loc.0 == 2 && (0x120..0x160).contains(&off) && (off - 0x120) % 8 == 0 {
                jobj! {"kind" => Value::s("image"), "index" => Value::Int(((off - 0x120) / 8) as i64)}
            } else {
                jobj! {"kind" => Value::s("raw"), "index" => Value::Int(-1)}
            };
            self.manifest_img.push(jobj! {
                "binding" => Value::Int(binding as i64),
                "dim" => Value::Str(format!("{}{}", dim, if arr { "_array" } else { "" })),
                "format" => Value::s("unknown"),
                "handle" => jobj!{"cbuf" => Value::Int(loc.0 as i64), "offset" => Value::Int(off as i64)},
                "nvn" => nvn});
            binding += 1;
        }
        for k in sbs {
            let u = self.t_u32;
            let rt = self.m.t_rtarray(u);
            if self.m.stride_first(rt) {
                self.m.deco(rt, dec::ArrayStride, &[4]);
            }
            let st = self.m.t_struct(&format!("ssbo{}", k), &[rt]);
            self.m.deco(st, dec::Block, &[]);
            self.m.mdeco(st, 0, dec::Offset, &[0]);
            self.m.mdeco(st, 0, dec::NonWritable, &[]);
            let pt = self.m.t_ptr("StorageBuffer", st);
            let var = self.m.gvar(pt, "StorageBuffer", None);
            self.m.name(var, &format!("sb{}", k));
            self.m.deco(var, dec::DescriptorSet, &[self.set]);
            self.m.deco(var, dec::Binding, &[binding]);
            self.ssbos.insert(k, var);
            self.manifest_ssbo.push(jobj! {
                "binding" => Value::Int(binding as i64),
                "desc" => jobj!{"cbuf" => Value::Int(0), "offset" => Value::Int(0x110 + 16 * k as i64)},
                "nvn_index" => Value::Int(k as i64), "write" => Value::Bool(false), "base_align" => Value::Int(256)});
            binding += 1;
        }
    }

    fn c1_array(&mut self) -> u32 {
        if let Some(v) = self.c1var {
            return v;
        }
        let data: Vec<u8> = if self.p.consts.is_empty() { vec![0, 0, 0, 0] } else { self.p.consts.clone() };
        let n = (data.len() / 4).max(1);
        if data.len() < n * 4 {
            panic!("unpack requires a buffer of {} bytes", n * 4);
        }
        let u = self.t_u32;
        let arr = self.m.t_array(u, n as u32);
        let mut parts = Vec::with_capacity(n);
        for k in 0..n {
            let w = u32::from_le_bytes([data[4 * k], data[4 * k + 1], data[4 * k + 2], data[4 * k + 3]]);
            parts.push(self.cu(w));
        }
        let init = self.m.const_composite(arr, &parts);
        let pt = self.m.t_ptr("Private", arr);
        let v = self.m.gvar(pt, "Private", Some(init));
        self.c1var = Some(v);
        self.m.name(v, "c1");
        self.c1len = n as u32;
        v
    }

    fn local_array(&mut self) -> u32 {
        if let Some(v) = self.localvar {
            return v;
        }
        let mut n = self.info.local_words;
        if self.info.local_dynamic {
            let sph = self.p.sph();
            n = n.max(((sph[1] & 0xFF_FFFF) + 3) / 4);
        }
        let n = n.max(1);
        self.local_len = n;
        let u = self.t_u32;
        let arr = self.m.t_array(u, n);
        let v = self.fvar(arr, None);
        self.localvar = Some(v);
        self.m.name(v, "lmem");
        v
    }

    // ---- op generation
    fn gen_block(&mut self, bid: usize, live: &HashSet<usize>) -> ER<()> {
        let ops = self.ops.clone();
        let blk_ops: Vec<usize> = self.blocks_all[bid].ops.clone();
        for n in blk_ops {
            if !live.contains(&n) {
                continue;
            }
            let o = &ops[n];
            let name = o.op;
            let mut r: Option<u32> = None;
            match name {
                "const" => {
                    if o.ty == Ty::Bool {
                        r = Some(self.m.const_bool(o.attr.int() != 0));
                    } else {
                        let t = self.ty_id(o.ty);
                        r = Some(self.m.constant(t, (o.attr.int() & 0xFFFF_FFFF) as u32));
                    }
                }
                "rget" => {
                    let rv = self.regvar(o.attr.int() as u32);
                    let t = self.t_u32;
                    r = Some(self.new_(op::Load, t, &[rv]));
                }
                "rset" => {
                    let rv = self.regvar(o.attr.int() as u32);
                    let a = self.get(o.args[0], Ty::U32)?;
                    self.ins(op::Store, &[rv, a]);
                }
                "pget" => {
                    let pv = self.predvar(o.attr.int() as u32);
                    let t = self.t_bool;
                    r = Some(self.new_(op::Load, t, &[pv]));
                }
                "pset" => {
                    let pv = self.predvar(o.attr.int() as u32);
                    let a = self.get(o.args[0], Ty::Bool)?;
                    self.ins(op::Store, &[pv, a]);
                }
                "bitcast_f" | "bitcast_u" => {
                    let want = if name == "bitcast_f" { Ty::F32 } else { Ty::U32 };
                    let src = o.args[0];
                    let sv = self.v[&src];
                    if ops[src].ty == want {
                        r = Some(sv);
                    } else {
                        let t = self.ty_id(want);
                        r = Some(self.new_(op::Bitcast, t, &[sv]));
                    }
                }
                "select" => {
                    let t = o.ty;
                    let c = self.get(o.args[0], Ty::Bool)?;
                    let a = self.get(o.args[1], t)?;
                    let b = self.get(o.args[2], t)?;
                    let ti = self.ty_id(t);
                    r = Some(self.new_(op::Select, ti, &[c, a, b]));
                }
                "fadd" | "fmul" | "fsub" => {
                    let opc = match name {
                        "fadd" => op::FAdd,
                        "fmul" => op::FMul,
                        _ => op::FSub,
                    };
                    let a = self.get(o.args[0], Ty::F32)?;
                    let b = self.get(o.args[1], Ty::F32)?;
                    let t = self.t_f32;
                    let x = self.new_(opc, t, &[a, b]);
                    self.noc.push(x);
                    r = Some(x);
                }
                "ffma" => {
                    let mut args = Vec::new();
                    for &a in &o.args {
                        args.push(self.get(a, Ty::F32)?);
                    }
                    let t = self.t_f32;
                    r = Some(self.ext(t, glsl::Fma, &args));
                }
                "fneg" => {
                    let a = self.get(o.args[0], Ty::F32)?;
                    let t = self.t_f32;
                    r = Some(self.new_(op::FNegate, t, &[a]));
                }
                "frcp" => {
                    let one = self.cf(1.0);
                    let a = self.get(o.args[0], Ty::F32)?;
                    let t = self.t_f32;
                    r = Some(self.new_(op::FDiv, t, &[one, a]));
                }
                "fmin" | "fmax" => {
                    let nm = match (self.compat.fminmax, name == "fmin") {
                        (true, true) => glsl::FMin,
                        (true, false) => glsl::FMax,
                        (false, true) => glsl::NMin,
                        (false, false) => glsl::NMax,
                    };
                    let a = self.get(o.args[0], Ty::F32)?;
                    let b = self.get(o.args[1], Ty::F32)?;
                    let t = self.t_f32;
                    r = Some(self.ext(t, nm, &[a, b]));
                }
                "fcmp" => {
                    let a = self.get(o.args[0], Ty::F32)?;
                    let c = self.get(o.args[1], Ty::F32)?;
                    let code = o.attr.int() as u32;
                    let tb = self.t_bool;
                    if let Some(opc) = fcmp_op(code) {
                        r = Some(self.new_(opc, tb, &[a, c]));
                    } else if code == 7 || code == 8 {
                        let na = self.new_(op::IsNan, tb, &[a]);
                        let nc = self.new_(op::IsNan, tb, &[c]);
                        let anyn = self.new_(op::LogicalOr, tb, &[na, nc]);
                        r = Some(if code == 8 { anyn } else { self.new_(op::LogicalNot, tb, &[anyn]) });
                    } else if code == 0 {
                        r = Some(self.m.const_bool(false));
                    } else if code == 15 {
                        r = Some(self.m.const_bool(true));
                    } else {
                        return ee(format!("fcmp {}", code));
                    }
                }
                "icmp" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let b = self.get(o.args[1], Ty::U32)?;
                    let s = match o.attr {
                        Attr::S(s) => s,
                        _ => panic!("icmp attr"),
                    };
                    let tb = self.t_bool;
                    r = Some(self.new_(icmp_op(s), tb, &[a, b]));
                }
                "land" | "lor" | "lxor" => {
                    let opc = match name {
                        "land" => op::LogicalAnd,
                        "lor" => op::LogicalOr,
                        _ => op::LogicalNotEqual,
                    };
                    let a = self.get(o.args[0], Ty::Bool)?;
                    let b = self.get(o.args[1], Ty::Bool)?;
                    let tb = self.t_bool;
                    r = Some(self.new_(opc, tb, &[a, b]));
                }
                "lnot" => {
                    let a = self.get(o.args[0], Ty::Bool)?;
                    let tb = self.t_bool;
                    r = Some(self.new_(op::LogicalNot, tb, &[a]));
                }
                "not" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t = self.t_u32;
                    r = Some(self.new_(op::Not, t, &[a]));
                }
                "ineg" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t = self.t_u32;
                    r = Some(self.new_(op::SNegate, t, &[a]));
                }
                "sabs" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t = self.t_u32;
                    r = Some(self.ext(t, glsl::SAbs, &[a]));
                }
                "bfe_u" | "bfe_s" | "bfi" => {
                    let opc = match name {
                        "bfe_u" => op::BitFieldUExtract,
                        "bfe_s" => op::BitFieldSExtract,
                        _ => op::BitFieldInsert,
                    };
                    let mut args = Vec::new();
                    for &a in &o.args {
                        args.push(self.get(a, Ty::U32)?);
                    }
                    let t = self.t_u32;
                    r = Some(self.new_(opc, t, &args));
                }
                "popc" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t = self.t_u32;
                    r = Some(self.new_(op::BitCount, t, &[a]));
                }
                "findmsb_u" | "findmsb_s" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t = self.t_u32;
                    r = Some(self.ext(t, if name == "findmsb_u" { glsl::FindUMsb } else { glsl::FindSMsb }, &[a]));
                }
                "u2f" | "s2f" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t = self.t_f32;
                    r = Some(self.new_(if name == "u2f" { op::ConvertUToF } else { op::ConvertSToF }, t, &[a]));
                }
                "f2u" => {
                    let a = self.get(o.args[0], Ty::F32)?;
                    let t = self.t_u32;
                    r = Some(self.new_(op::ConvertFToU, t, &[a]));
                }
                "f2s" => {
                    let a = self.get(o.args[0], Ty::F32)?;
                    let ti = self.t_i32;
                    let t = self.new_(op::ConvertFToS, ti, &[a]);
                    let tu = self.t_u32;
                    r = Some(self.new_(op::Bitcast, tu, &[t]));
                }
                "f2h_pack" => {
                    let a = self.get(o.args[0], Ty::F32)?;
                    let b = self.get(o.args[1], Ty::F32)?;
                    let t2 = self.t_v2f;
                    let vec = self.new_(op::CompositeConstruct, t2, &[a, b]);
                    let tu = self.t_u32;
                    r = Some(self.ext(tu, glsl::PackHalf2x16, &[vec]));
                }
                "h2f_lo" => {
                    let a = self.get(o.args[0], Ty::U32)?;
                    let t2 = self.t_v2f;
                    let vec = self.ext(t2, glsl::UnpackHalf2x16, &[a]);
                    let tf = self.t_f32;
                    r = Some(self.new_(op::CompositeExtract, tf, &[vec, 0]));
                }
                "extract" => {
                    let tf = self.t_f32;
                    let src = self.v[&o.args[0]];
                    r = Some(self.new_(op::CompositeExtract, tf, &[src, o.attr.int() as u32]));
                }
                "cbuf" => r = Some(self.gen_cbuf(o)?),
                "sload" => {
                    let var = self.ssbos[&(o.attr.int() as u32)];
                    let u = self.t_u32;
                    let pt = self.m.t_ptr("StorageBuffer", u);
                    let z = self.cu(0);
                    let a = self.get(o.args[0], Ty::U32)?;
                    let ptr = self.new_(op::AccessChain, pt, &[var, z, a]);
                    r = Some(self.new_(op::Load, u, &[ptr]));
                }
                "c1_dyn" => {
                    let var = self.c1_array();
                    let a = self.get(o.args[0], Ty::U32)?;
                    let u = self.t_u32;
                    let c2 = self.cu(2);
                    let idx = self.new_(op::ShiftRightLogical, u, &[a, c2]);
                    let lim = self.cu(self.c1len - 1);
                    let idx = self.ext(u, glsl::UMin, &[idx, lim]);
                    let pt = self.m.t_ptr("Private", u);
                    let ptr = self.new_(op::AccessChain, pt, &[var, idx]);
                    r = Some(self.new_(op::Load, u, &[ptr]));
                }
                "in" => r = Some(self.gen_in(o)?),
                "builtin" => r = Some(self.gen_builtin(o)?),
                "out" => self.gen_out(o)?,
                "ldl" | "stl" => {
                    let var = self.local_array();
                    let mut idx = self.get(o.args[0], Ty::U32)?;
                    let a0 = &ops[o.args[0]];
                    let u = self.t_u32;
                    if a0.op != "const" {
                        let lim = self.cu(self.local_len - 1);
                        idx = self.ext(u, glsl::UMin, &[idx, lim]);
                    } else if a0.attr.int() >= self.local_len as i64 {
                        return ee("local index out of range".into());
                    }
                    let pt = self.m.t_ptr("Function", u);
                    let ptr = self.new_(op::AccessChain, pt, &[var, idx]);
                    if name == "ldl" {
                        r = Some(self.new_(op::Load, u, &[ptr]));
                    } else {
                        let v = self.get(o.args[1], Ty::U32)?;
                        self.ins(op::Store, &[ptr, v]);
                    }
                }
                "tex" => r = Some(self.gen_tex(o)?),
                "txq" => r = Some(self.gen_txq(o)?),
                "sust" => {
                    let (tkey, nc) = match &o.attr {
                        Attr::Sust { tkey, ncoord, .. } => (*tkey, *ncoord),
                        _ => panic!("sust attr"),
                    };
                    let loc = match self.info.tex_recs[tkey].key.clone().unwrap() {
                        TexKey::Img(l) => l,
                        _ => panic!("sust key"),
                    };
                    let (var, img, _, _) = self.images[&loc];
                    let args = &o.args[1..];
                    let mut ci = Vec::new();
                    for &c in &args[..nc] {
                        let g = self.get(c, Ty::U32)?;
                        let ti = self.t_i32;
                        ci.push(self.new_(op::Bitcast, ti, &[g]));
                    }
                    let coord = if nc == 1 {
                        ci[0]
                    } else {
                        let t = self.t_ivec[nc];
                        self.new_(op::CompositeConstruct, t, &ci)
                    };
                    let mut tv = Vec::new();
                    for &t in &args[nc..(nc + 4).min(args.len())] {
                        tv.push(self.get(t, Ty::F32)?);
                    }
                    let t4 = self.t_v4f;
                    let texel = self.new_(op::CompositeConstruct, t4, &tv);
                    let ld = self.new_(op::Load, img, &[var]);
                    self.ins(op::ImageWrite, &[ld, coord, texel]);
                }
                "quad_bcast" => {
                    self.m.cap("GroupNonUniform");
                    self.m.cap("GroupNonUniformQuad");
                    let sc = self.cu(SCOPE_SUBGROUP);
                    let a = self.get(o.args[0], Ty::U32)?;
                    let at = self.cu(o.attr.int() as u32);
                    let u = self.t_u32;
                    r = Some(self.new_(op::GroupNonUniformQuadBroadcast, u, &[sc, a, at]));
                }
                "fswzadd" => r = Some(self.gen_fswzadd(o)?),
                "gs_emit" => self.ins(op::EmitVertex, &[]),
                "gs_cut" => self.ins(op::EndPrimitive, &[]),
                "demote" => {
                    self.m.cap("DemoteToHelperInvocation");
                    self.m.ext("SPV_EXT_demote_to_helper_invocation");
                    self.ins(op::DemoteToHelperInvocation, &[]);
                }
                _ => {
                    if let Some(opc) = bin_u(name) {
                        let a = self.get(o.args[0], Ty::U32)?;
                        let b = self.get(o.args[1], Ty::U32)?;
                        let u = self.t_u32;
                        r = Some(self.new_(opc, u, &[a, b]));
                    } else if let Some(g) = ext_u2(name) {
                        let a = self.get(o.args[0], Ty::U32)?;
                        let b = self.get(o.args[1], Ty::U32)?;
                        let u = self.t_u32;
                        r = Some(self.ext(u, g, &[a, b]));
                    } else if let Some(g) = ext_f1(name) {
                        let a = self.get(o.args[0], Ty::F32)?;
                        let f = self.t_f32;
                        r = Some(self.ext(f, g, &[a]));
                    } else {
                        return ee(format!("no emitter for IR op {}", name));
                    }
                }
            }
            if let Some(x) = r {
                self.v.insert(o.n, x);
            }
        }
        Ok(())
    }

    fn gen_cbuf(&mut self, o: &Op) -> ER<u32> {
        let ops = self.ops.clone();
        let var = self.ubos[&(o.attr.int() as u32)];
        let off = &ops[o.args[0]];
        let u = self.t_u32;
        let pu = self.m.t_ptr("Uniform", u);
        let ptr;
        if off.op == "const" {
            let a = off.attr.int() as u32;
            if a & 3 != 0 {
                return ee("unaligned constant buffer read".into());
            }
            let c0 = self.cu(0);
            let c1 = self.cu(a >> 4);
            let c2 = self.cu((a >> 2) & 3);
            ptr = self.new_(op::AccessChain, pu, &[var, c0, c1, c2]);
        } else {
            let ov = self.get(o.args[0], Ty::U32)?;
            let c4 = self.cu(4);
            let vi = self.new_(op::ShiftRightLogical, u, &[ov, c4]);
            let cf = self.cu(0xFFF);
            let vi = self.new_(op::BitwiseAnd, u, &[vi, cf]);
            let c2 = self.cu(2);
            let inner = self.new_(op::ShiftRightLogical, u, &[ov, c2]);
            let c3 = self.cu(3);
            let ci = self.new_(op::BitwiseAnd, u, &[inner, c3]);
            let c0 = self.cu(0);
            ptr = self.new_(op::AccessChain, pu, &[var, c0, vi, ci]);
        }
        Ok(self.new_(op::Load, u, &[ptr]))
    }

    fn kic(o: &Op) -> (&'static str, u32, u32) {
        match o.attr {
            Attr::Kic(k, i, c) => (k, i, c),
            _ => panic!("kic attr"),
        }
    }

    fn gs_vertex_input(&mut self, o: &Op) -> ER<u32> {
        let (kind, idx, comp) = Self::kic(o);
        let nv = GS_IN_VERTICES;
        let a0 = self.get(o.args[0], Ty::U32)?;
        let lim = self.cu(nv - 1);
        let u = self.t_u32;
        let vtx = self.ext(u, glsl::UMin, &[a0, lim]);
        let f = self.t_f32;
        if kind == "gen" {
            let key = ("gen_v", idx);
            let var = match self.find_in(key) {
                Some(v) => v,
                None => {
                    let v4 = self.t_v4f;
                    let arr = self.m.t_array(v4, nv);
                    let v = self.io_var("Input", arr, &format!("in{}", idx), Init::No);
                    self.m.deco(v, dec::Location, &[idx]);
                    self.inputs.push((key, v));
                    v
                }
            };
            let pt = self.m.t_ptr("Input", f);
            let cc = self.cu(comp);
            let ptr = self.new_(op::AccessChain, pt, &[var, vtx, cc]);
            return Ok(self.new_(op::Load, f, &[ptr]));
        }
        let key = ("position_v", 0);
        let var = match self.find_in(key) {
            Some(v) => v,
            None => {
                let v4 = self.t_v4f;
                let blk = self.m.t_struct("gs_in_pervertex", &[v4]);
                self.m.deco(blk, dec::Block, &[]);
                self.m.mdeco(blk, 0, dec::BuiltIn, &[0]);
                let arr = self.m.t_array(blk, nv);
                let v = self.io_var("Input", arr, "gl_in", Init::No);
                self.inputs.push((key, v));
                v
            }
        };
        let pt = self.m.t_ptr("Input", f);
        let c0 = self.cu(0);
        let cc = self.cu(comp);
        let ptr = self.new_(op::AccessChain, pt, &[var, vtx, c0, cc]);
        Ok(self.new_(op::Load, f, &[ptr]))
    }

    fn gen_in(&mut self, o: &Op) -> ER<u32> {
        let (kind, idx, comp) = Self::kic(o);
        if !o.args.is_empty() {
            return self.gs_vertex_input(o);
        }
        let f = self.t_f32;
        match kind {
            "gen" | "frag_coord" | "point_coord" => {
                let var = self.input_var(kind, if kind == "gen" { idx } else { 0 })?;
                let pt = self.m.t_ptr("Input", f);
                let cc = self.cu(comp);
                let ptr = self.new_(op::AccessChain, pt, &[var, cc]);
                Ok(self.new_(op::Load, f, &[ptr]))
            }
            "front_facing" => {
                let v = self.input_var("front_facing", 0)?;
                let tb = self.t_bool;
                Ok(self.new_(op::Load, tb, &[v]))
            }
            "vertex_id" | "instance_id" => {
                let v = self.input_var(kind, 0)?;
                let ti = self.t_i32;
                let t = self.new_(op::Load, ti, &[v]);
                let tu = self.t_u32;
                Ok(self.new_(op::Bitcast, tu, &[t]))
            }
            _ => ee(format!("input {}", kind)),
        }
    }

    fn gen_builtin(&mut self, o: &Op) -> ER<u32> {
        let a = match o.attr {
            Attr::S(s) => s,
            _ => panic!("builtin attr"),
        };
        if a == "lane_id" {
            self.uses_lane = true;
            let v = self.input_var("lane_id", 0)?;
            let u = self.t_u32;
            return Ok(self.new_(op::Load, u, &[v]));
        }
        if self.stage == "cs" && (a.starts_with("tid") || a.starts_with("ctaid")) {
            let kind = if a.starts_with("tid") { "local_invocation_id" } else { "workgroup_id" };
            let iv = self.input_var(kind, 0)?;
            let t3 = self.t_v3u();
            let vec = self.new_(op::Load, t3, &[iv]);
            let u = self.t_u32;
            let lane: u32 = a[a.len() - 1..].parse().unwrap();
            return Ok(self.new_(op::CompositeExtract, u, &[vec, lane]));
        }
        ee(format!("builtin {}", a))
    }

    fn gen_out(&mut self, o: &Op) -> ER<()> {
        let (kind, idx, comp) = Self::kic(o);
        let val = o.args[0];
        let f = self.t_f32;
        match kind {
            "gen" | "frag" | "position" => {
                let var = self.output_var(kind, idx)?;
                let pt = self.m.t_ptr("Output", f);
                let cc = self.cu(comp);
                let ptr = self.new_(op::AccessChain, pt, &[var, cc]);
                let g = self.get(val, Ty::F32)?;
                self.ins(op::Store, &[ptr, g]);
            }
            "depth" | "point_size" => {
                let var = self.output_var(kind, 0)?;
                let g = self.get(val, Ty::F32)?;
                self.ins(op::Store, &[var, g]);
            }
            "clip" => {
                let var = self.output_var("clip", 0)?;
                let pt = self.m.t_ptr("Output", f);
                let ci = self.cu(idx);
                let ptr = self.new_(op::AccessChain, pt, &[var, ci]);
                let g = self.get(val, Ty::F32)?;
                self.ins(op::Store, &[ptr, g]);
            }
            "layer" | "viewport" => {
                let g = self.get(val, Ty::U32)?;
                let ti = self.t_i32;
                let iv = self.new_(op::Bitcast, ti, &[g]);
                let var = self.output_var(kind, 0)?;
                self.ins(op::Store, &[var, iv]);
            }
            _ => return ee(format!("output {}", kind)),
        }
        Ok(())
    }

    fn gen_fswzadd(&mut self, o: &Op) -> ER<u32> {
        self.m.cap("GroupNonUniform");
        let a = self.get(o.args[0], Ty::F32)?;
        let b = self.get(o.args[1], Ty::F32)?;
        let u = self.t_u32;
        let tb = self.t_bool;
        let f = self.t_f32;
        let lv = self.input_var("lane_id", 0)?;
        let lane = self.new_(op::Load, u, &[lv]);
        let c3 = self.cu(3);
        let lane = self.new_(op::BitwiseAnd, u, &[lane, c3]);
        let c1 = self.cu(1);
        let sh = self.new_(op::ShiftLeftLogical, u, &[lane, c1]);
        let ca = self.cu(o.attr.int() as u32);
        let inner = self.new_(op::ShiftRightLogical, u, &[ca, sh]);
        let c3b = self.cu(3);
        let sel = self.new_(op::BitwiseAnd, u, &[inner, c3b]);
        let k1 = self.cu(1);
        let is1 = self.new_(op::IEqual, tb, &[sel, k1]);
        let k2 = self.cu(2);
        let is2 = self.new_(op::IEqual, tb, &[sel, k2]);
        let k3 = self.cu(3);
        let is3 = self.new_(op::IEqual, tb, &[sel, k3]);
        let na = self.new_(op::FNegate, f, &[a]);
        let nb = self.new_(op::FNegate, f, &[b]);
        let av = self.new_(op::Select, f, &[is1, na, a]);
        let z = self.cf(0.0);
        let av = self.new_(op::Select, f, &[is3, z, av]);
        let bv = self.new_(op::Select, f, &[is2, nb, b]);
        let r = self.new_(op::FAdd, f, &[av, bv]);
        self.noc.push(r);
        Ok(r)
    }

    fn gen_txq(&mut self, o: &Op) -> ER<u32> {
        self.m.cap("ImageQuery");
        let (tkey, comp) = match o.attr {
            Attr::Txq { tkey, comp } => (tkey, comp),
            _ => panic!("txq attr"),
        };
        let key = self.info.tex_recs[tkey].key.clone().unwrap();
        let (image, storage, dim, arr);
        match key {
            TexKey::Img(loc) => {
                let (var, img, d, a) = self.images[&loc];
                image = self.new_(op::Load, img, &[var]);
                storage = true;
                dim = d;
                arr = a;
            }
            TexKey::Tex(_, d, a, _) => {
                let (var, img, simg) = self.textures[&key];
                let l = self.new_(op::Load, simg, &[var]);
                image = self.new_(op::Image, img, &[l]);
                storage = false;
                dim = d;
                arr = a;
            }
        }
        let txq_dims = match dim {
            "1d" => 1,
            "2d" => 2,
            "3d" => 3,
            "cube" => 2,
            _ => 2,
        };
        let n = txq_dims + arr as usize;
        let u = self.t_u32;
        let ti = self.t_i32;
        if comp == 3 {
            if storage || dim == "2dms" {
                return Ok(self.cu(1));
            }
            let l = self.new_(op::ImageQueryLevels, ti, &[image]);
            return Ok(self.new_(op::Bitcast, u, &[l]));
        }
        if comp as usize >= n {
            return Ok(self.cu(1));
        }
        let tn = self.t_ivec[n];
        let mut size;
        if storage || dim == "2dms" {
            size = self.new_(op::ImageQuerySize, tn, &[image]);
        } else {
            let g = self.get(o.args[1], Ty::U32)?;
            let lod = self.new_(op::Bitcast, ti, &[g]);
            size = self.new_(op::ImageQuerySizeLod, tn, &[image, lod]);
        }
        if n > 1 {
            size = self.new_(op::CompositeExtract, ti, &[size, comp]);
        }
        Ok(self.new_(op::Bitcast, u, &[size]))
    }

    fn gen_tex(&mut self, o: &Op) -> ER<u32> {
        let ops = self.ops.clone();
        let at = match &o.attr {
            Attr::Tex(t) => t.clone(),
            _ => panic!("tex attr"),
        };
        let key = self.info.tex_recs[at.tkey].key.clone().unwrap();
        let (var, img, simg) = self.textures[&key];
        let (dim, arr, dc, kind) = (at.dim, at.arr, at.dc, at.kind);
        let nc = at.ncoord;
        let args = &o.args[1..];
        let coords: Vec<usize> = args[..nc].to_vec();
        let mut extra: std::collections::VecDeque<usize> = args[nc..].iter().copied().collect();
        let arr_idx = if arr { extra.pop_front() } else { None };
        let lodv = if at.has_lod { extra.pop_front() } else { None };
        let offv = if at.has_off { extra.pop_front() } else { None };
        let dref = if at.has_dref { extra.pop_front() } else { None };
        let msv = if at.has_ms { extra.pop_front() } else { None };
        let ssimg = {
            let _ = ();
            self.new_(op::Load, simg, &[var])
        };
        let si = ssimg;
        let mut constoff: Option<u32> = None;
        if let Some(ov) = offv {
            let oo = &ops[ov];
            if oo.op != "const" {
                return ee("texture offset not constant".into());
            }
            if dim == "cube" {
                return ee("offset on cube texture".into());
            }
            let ofs: Vec<i64> = (0..nc).map(|k| sext4(((oo.attr.int() >> (4 * k)) & 0xF) as u32)).collect();
            if ofs.iter().any(|&x| x != 0) {
                if nc == 1 {
                    constoff = Some(self.m.const_i32(ofs[0]));
                } else {
                    let t = self.t_ivec[nc];
                    let parts: Vec<u32> = ofs.iter().map(|&x| self.m.const_i32(x)).collect();
                    constoff = Some(self.m.const_composite(t, &parts));
                }
            }
        }
        let nall = nc + arr as usize;
        let ti = self.t_i32;
        let v4 = self.t_v4f;
        if kind == "tld" {
            let mut comps = Vec::new();
            for &c in &coords {
                let g = self.get(c, Ty::U32)?;
                comps.push(self.new_(op::Bitcast, ti, &[g]));
            }
            if arr {
                let g = self.get(arr_idx.unwrap(), Ty::U32)?;
                comps.push(self.new_(op::Bitcast, ti, &[g]));
            }
            let coord = if nall == 1 {
                comps[0]
            } else {
                let t = self.t_ivec[nall];
                self.new_(op::CompositeConstruct, t, &comps)
            };
            let image = self.new_(op::Image, img, &[si]);
            let mut mask = 0u32;
            let mut tops: Vec<u32> = Vec::new();
            if dim != "2dms" {
                let lod = match lodv {
                    Some(l) => {
                        let g = self.get(l, Ty::U32)?;
                        self.new_(op::Bitcast, ti, &[g])
                    }
                    None => self.m.const_i32(0),
                };
                mask = IMG_LOD;
                tops = vec![lod];
            }
            if let Some(c) = constoff {
                mask |= IMG_CONSTOFF;
                tops.push(c);
            }
            if dim == "2dms" {
                mask |= IMG_SAMPLE;
                let g = self.get(msv.unwrap(), Ty::U32)?;
                let b = self.new_(op::Bitcast, ti, &[g]);
                tops.push(b);
            }
            let mut w = vec![image, coord, mask];
            w.extend(tops);
            return Ok(self.new_(op::ImageFetch, v4, &w));
        }
        let mut comps = Vec::new();
        for &c in &coords {
            comps.push(self.get(c, Ty::F32)?);
        }
        let u = self.t_u32;
        let f = self.t_f32;
        if arr {
            let ai = self.get(arr_idx.unwrap(), Ty::U32)?;
            let m = self.cu(0xFFFF);
            let ai = self.new_(op::BitwiseAnd, u, &[ai, m]);
            comps.push(self.new_(op::ConvertUToF, f, &[ai]));
        }
        let coord = if nall == 1 {
            comps[0]
        } else {
            let t = self.t_fvec[nall];
            self.new_(op::CompositeConstruct, t, &comps)
        };
        if kind == "tld4" {
            if constoff.is_some() {
                self.m.cap("ImageGatherExtended");
            }
            let tail: Vec<u32> = match constoff {
                None => vec![],
                Some(c) => vec![IMG_CONSTOFF, c],
            };
            if dc {
                let d = self.get(dref.unwrap(), Ty::F32)?;
                let mut w = vec![si, coord, d];
                w.extend(tail);
                return Ok(self.new_(op::ImageDrefGather, v4, &w));
            }
            let cc = self.cu(at.comp);
            let mut w = vec![si, coord, cc];
            w.extend(tail);
            return Ok(self.new_(op::ImageGather, v4, &w));
        }
        let lodmode = at.lod;
        let implicit = self.stage == "fs" && (lodmode == 0 || lodmode == 2);
        let mut mask = 0u32;
        let mut tops: Vec<u32> = Vec::new();
        if implicit {
            if lodmode == 2 {
                mask |= IMG_BIAS;
                tops.push(self.get(lodv.unwrap(), Ty::F32)?);
            }
        } else {
            mask |= IMG_LOD;
            if lodmode == 2 || lodmode == 3 {
                tops.push(self.get(lodv.unwrap(), Ty::F32)?);
            } else {
                tops.push(self.cf(0.0));
            }
        }
        if let Some(c) = constoff {
            mask |= IMG_CONSTOFF;
            tops.push(c);
        }
        let mut tail: Vec<u32> = Vec::new();
        if mask != 0 {
            tail.push(mask);
            tail.extend(tops);
        }
        if dc {
            let d = self.get(dref.unwrap(), Ty::F32)?;
            let mut w = vec![si, coord, d];
            w.extend(tail);
            let s = self.new_(if implicit { op::ImageSampleDrefImplicitLod } else { op::ImageSampleDrefExplicitLod }, f, &w);
            return Ok(self.new_(op::CompositeConstruct, v4, &[s, s, s, s]));
        }
        let mut w = vec![si, coord];
        w.extend(tail);
        Ok(self.new_(if implicit { op::ImageSampleImplicitLod } else { op::ImageSampleExplicitLod }, v4, &w))
    }

    // ---- control flow
    fn label(&mut self, b: usize) -> u32 {
        if let Some(&l) = self.labels.get(&b) {
            return l;
        }
        let l = self.m.id();
        self.labels.insert(b, l);
        l
    }

    fn cond_id(&mut self, cond: usize) -> ER<u32> {
        self.get(cond, Ty::Bool)
    }

    fn special(x: usize, stop: Option<usize>, stop_lbl: Option<u32>, exits: &HashMap<usize, u32>) -> Option<u32> {
        if Some(x) == stop {
            return stop_lbl;
        }
        exits.get(&x).copied()
    }

    fn enter(&mut self, st: &St, x: usize) -> u32 {
        if st.ix.contains_key(&x) {
            st.hl_of[&x]
        } else {
            self.label(x)
        }
    }

    fn open_loop(&mut self, st: &mut St, h: usize, stop: Option<usize>, stop_lbl: Option<u32>, exits: &HashMap<usize, u32>) -> ER<Option<usize>> {
        let li = st.ix[&h];
        let mb = st.loops[li].exit;
        let cl = self.m.id();
        let fresh = mb.is_none() || mb == stop || exits.contains_key(&mb.unwrap());
        let ml = if fresh { self.m.id() } else { self.label(mb.unwrap()) };
        let hl = st.hl_of[&h];
        self.ins(op::Label, &[hl]);
        self.ins(op::LoopMerge, &[ml, cl, 0]);
        let lh = self.label(h);
        self.ins(op::Branch, &[lh]);
        let mut ex2 = HashMap::new();
        ex2.insert(h, cl);
        self.region(st, h, mb, Some(ml), &ex2, Some(li), true)?;
        self.ins(op::Label, &[cl]);
        self.ins(op::Branch, &[hl]);
        if fresh {
            self.ins(op::Label, &[ml]);
            match mb {
                None => self.ins(op::Unreachable, &[]),
                Some(m) => {
                    let sl = Self::special(m, stop, stop_lbl, exits);
                    self.ins(op::Branch, &[sl.expect("loop merge target")]);
                }
            }
            return Ok(None);
        }
        Ok(mb)
    }

    #[allow(clippy::too_many_arguments)]
    fn region(&mut self, st: &mut St, b0: usize, stop: Option<usize>, stop_lbl: Option<u32>, exits: &HashMap<usize, u32>, inside: Option<usize>, in_loop_head: bool) -> ER<()> {
        let mut b = b0;
        let mut ilh = in_loop_head;
        loop {
            if Some(b) == stop {
                self.ins(op::Branch, &[stop_lbl.expect("stop label")]);
                return Ok(());
            }
            if st.ix.contains_key(&b) && !ilh {
                if st.emitted.contains(&b) {
                    return fb("loop entered twice");
                }
                match self.open_loop(st, b, stop, stop_lbl, exits)? {
                    None => return Ok(()),
                    Some(nb) => {
                        b = nb;
                        continue;
                    }
                }
            }
            ilh = false;
            if st.emitted.contains(&b) {
                return fb("block reached twice");
            }
            if let Some(li) = inside {
                if !st.loops[li].body.contains(&b) {
                    return fb("loop body leaves its loop");
                }
            }
            st.emitted.insert(b);
            let lb = self.label(b);
            self.ins(op::Label, &[lb]);
            // gen_block needs the live set; it is kept in self.live_for_emit
            let live = self.live_cell.clone();
            self.gen_block(b, &live)?;
            let mut t = self.blocks_all[b].term.clone();
            match t {
                Term::Ret => {
                    self.ins(op::Return, &[]);
                    return Ok(());
                }
                Term::Cbr(_, tb, fb_) if tb == fb_ => {
                    t = Term::Br(tb);
                }
                _ => {}
            }
            match t {
                Term::Br(nxt) => {
                    let sl = Self::special(nxt, stop, stop_lbl, exits);
                    if let Some(sl) = sl {
                        self.ins(op::Branch, &[sl]);
                        return Ok(());
                    }
                    let e = self.enter(st, nxt);
                    self.ins(op::Branch, &[e]);
                    b = nxt;
                    continue;
                }
                Term::Cbr(cond, tb, fb_) => {
                    let c = self.cond_id(cond)?;
                    let mb = st.ipd[&b];
                    if let Some(m) = mb {
                        if Some(m) != stop && (exits.contains_key(&m) || inside.map(|li| !st.loops[li].body.contains(&m)).unwrap_or(false)) {
                            return fb("selection merge outside its construct");
                        }
                    }
                    if mb.is_none() || mb == stop {
                        let ml = self.m.id();
                        let tgt = |s: &mut Self, st: &St, x: usize| -> u32 {
                            if Some(x) == stop {
                                return ml;
                            }
                            match Self::special(x, stop, stop_lbl, exits) {
                                Some(v) => v,
                                None => s.enter(st, x),
                            }
                        };
                        self.ins(op::SelectionMerge, &[ml, 0]);
                        let t1 = tgt(self, st, tb);
                        let t2 = tgt(self, st, fb_);
                        self.ins(op::BranchConditional, &[c, t1, t2]);
                        for arm in [tb, fb_] {
                            if Self::special(arm, stop, stop_lbl, exits).is_none() {
                                self.region(st, arm, stop, Some(ml), exits, inside, false)?;
                            }
                        }
                        self.ins(op::Label, &[ml]);
                        match stop {
                            None => self.ins(op::Unreachable, &[]),
                            Some(_) => self.ins(op::Branch, &[stop_lbl.expect("stop label")]),
                        }
                        return Ok(());
                    }
                    let mbv = mb.unwrap();
                    let ml = self.label(mbv);
                    let tgt2 = |s: &mut Self, st: &St, x: usize| -> u32 {
                        if x == mbv {
                            return ml;
                        }
                        match Self::special(x, stop, stop_lbl, exits) {
                            Some(v) => v,
                            None => s.enter(st, x),
                        }
                    };
                    self.ins(op::SelectionMerge, &[ml, 0]);
                    let t1 = tgt2(self, st, tb);
                    let t2 = tgt2(self, st, fb_);
                    self.ins(op::BranchConditional, &[c, t1, t2]);
                    for arm in [tb, fb_] {
                        if arm != mbv && Self::special(arm, stop, stop_lbl, exits).is_none() {
                            self.region(st, arm, Some(mbv), Some(ml), exits, inside, false)?;
                        }
                    }
                    b = mbv;
                }
                _ => return fb("terminator none"),
            }
        }
    }

    fn emit_structured(&mut self, blocks: &[usize]) -> ER<()> {
        let loops = find_loops(&self.blocks_all, blocks)?;
        let mut ix = HashMap::new();
        for (i, l) in loops.iter().enumerate() {
            ix.insert(l.head, i);
        }
        let mut hl_of = HashMap::new();
        for l in &loops {
            hl_of.insert(l.head, self.m.id());
        }
        let mut psucc: HashMap<usize, Vec<usize>> = HashMap::new();
        for &b in blocks {
            let mut out = Vec::new();
            for t in self.blocks_all[b].succs() {
                if let Some(&li) = ix.get(&t) {
                    if loops[li].body.contains(&b) {
                        if let Some(e) = loops[li].exit {
                            out.push(e);
                        }
                        continue;
                    }
                }
                out.push(t);
            }
            psucc.insert(b, out);
        }
        let ipd = ipdoms(blocks, &psucc);
        let mut st = St { loops, ix, hl_of, ipd, emitted: HashSet::new() };
        let e = self.enter(&st, blocks[0]);
        self.ins(op::Branch, &[e]);
        self.region(&mut st, blocks[0], None, None, &HashMap::new(), None, false)
    }

    fn emit_dispatcher(&mut self, blocks: &[usize]) -> ER<()> {
        let u = self.t_u32;
        let state = self.fvar(u, None);
        self.m.name(state, "pc");
        let h = self.m.id();
        let d = self.m.id();
        let sw = self.m.id();
        let c = self.m.id();
        let mm = self.m.id();
        let s0 = self.cu(blocks[0] as u32);
        self.ins(op::Store, &[state, s0]);
        self.ins(op::Branch, &[h]);
        self.ins(op::Label, &[h]);
        self.ins(op::LoopMerge, &[mm, c, 0]);
        self.ins(op::Branch, &[d]);
        self.ins(op::Label, &[d]);
        let s = self.new_(op::Load, u, &[state]);
        self.ins(op::SelectionMerge, &[sw, 0]);
        let mut sargs = vec![s, sw];
        for &b in blocks {
            sargs.push(b as u32);
            let l = self.label(b);
            sargs.push(l);
        }
        self.ins(op::Switch, &sargs);
        let live = self.live_cell.clone();
        for &b in blocks {
            let l = self.label(b);
            self.ins(op::Label, &[l]);
            self.gen_block(b, &live)?;
            let t = self.blocks_all[b].term.clone();
            let nxt = match t {
                Term::Ret => self.cu(EXIT_STATE),
                Term::Br(x) => self.cu(x as u32),
                Term::Cbr(cond, tb, fb_) => {
                    let cc = self.cond_id(cond)?;
                    let a = self.cu(tb as u32);
                    let bb = self.cu(fb_ as u32);
                    self.new_(op::Select, u, &[cc, a, bb])
                }
                Term::None => return ee("terminator none".into()),
            };
            self.ins(op::Store, &[state, nxt]);
            self.ins(op::Branch, &[sw]);
        }
        self.ins(op::Label, &[sw]);
        self.ins(op::Branch, &[c]);
        self.ins(op::Label, &[c]);
        let s2 = self.new_(op::Load, u, &[state]);
        let ex = self.cu(EXIT_STATE);
        let tb = self.t_bool;
        let go = self.new_(op::INotEqual, tb, &[s2, ex]);
        self.ins(op::BranchConditional, &[go, h, mm]);
        self.ins(op::Label, &[mm]);
        self.ins(op::Return, &[]);
        Ok(())
    }

    // ---- driver
    pub fn run(&mut self) -> ER<Vec<u8>> {
        let ops_v = Rc::try_unwrap(std::mem::take(&mut self.ops)).unwrap_or_else(|r| (*r).clone());
        let mut f = Function { blocks: std::mem::take(&mut self.blocks_all), entry: self.entry, ops: ops_v };
        let (blocks, live) = analyze(&mut f);
        self.blocks_all = f.blocks;
        self.ops = Rc::new(f.ops);
        self.live_cell = Rc::new(live);
        let live = self.live_cell.clone();
        self.plan_resources(&blocks, &live);
        self.labels.clear();
        self.code.clear();
        let mut mode = self.mode;
        self.fallback_reason = None;
        if mode == "structured" {
            match self.emit_structured(&blocks) {
                Ok(()) => {}
                Err(EmitErr::Fallback(s)) => {
                    mode = "dispatcher";
                    self.fallback_reason = Some(s);
                }
                Err(e) => return Err(e),
            }
        }
        if mode == "dispatcher" {
            self.code.clear();
            self.labels.clear();
            self.v.clear();
            self.noc.clear();
            self.emit_dispatcher(&blocks)?;
        }
        self.cf_mode = if mode == "structured" { "structured" } else { "dispatcher" };
        let noc = std::mem::take(&mut self.noc);
        for r in noc {
            self.m.deco(r, dec::NoContraction, &[]);
        }
        let tv = self.t_void;
        let fn_t = self.m.t_func(tv, &[]);
        let fid = self.m.id();
        let l0 = self.m.id();
        let mut words: Vec<u32> = Vec::new();
        spirv::ins(&mut words, op::Function, &[tv, fid, 0, fn_t]);
        spirv::ins(&mut words, op::Label, &[l0]);
        words.extend_from_slice(&self.fvars);
        words.extend_from_slice(&self.code);
        spirv::ins(&mut words, op::FunctionEnd, &[]);
        self.m.funcs.push(words);
        let mut ew = vec![exec_of_stage(self.stage), fid];
        ew.extend(spirv::string("main"));
        ew.extend_from_slice(&self.interface);
        spirv::ins(&mut self.m.entry, op::EntryPoint, &ew);
        if self.stage == "fs" {
            spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, 7]);
            if self.outputs.iter().any(|(k, _)| k.0 == "depth") {
                spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, 12]);
            }
        } else if self.stage == "gs" {
            let g = self.gs_modes()?;
            self.m.cap("Geometry");
            spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, 22]);
            spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, 0, g.1]);
            spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, 26, g.2]);
            spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, gs_topology(g.0).unwrap().1]);
        } else if self.stage == "cs" {
            let ls = self.local_size();
            spirv::ins(&mut self.m.modes, op::ExecutionMode, &[fid, 17, ls.0, ls.1, ls.2]);
            let t3 = self.t_v3u();
            let parts = [self.m.spec_u32(0, ls.0), self.m.spec_u32(1, ls.1), self.m.spec_u32(2, ls.2)];
            let wg = self.m.spec_composite(t3, &parts);
            self.m.deco(wg, dec::BuiltIn, &[25]);
        }
        self.m.name(fid, "main");
        Ok(self.m.assemble())
    }

    /// (topology code, invocations, max vertices)
    fn gs_modes(&self) -> ER<(u32, u32, u32)> {
        let sph = self.p.sph();
        let topo = (sph[3] >> 24) & 0xF;
        if gs_topology(topo).is_none() {
            return ee(format!("geometry output topology {}", topo));
        }
        let inv = (sph[2] >> 24) & 0xFF;
        let mx = sph[4] & 0xFFF;
        if !(1..=32).contains(&inv) || !(1..=256).contains(&mx) {
            return ee(format!("geometry invocations {} / max vertices {}", inv, mx));
        }
        Ok((topo, inv, mx))
    }

    fn local_size(&self) -> (u32, u32, u32) {
        self.p.local_size.unwrap_or((1, 1, 1))
    }

    pub fn manifest(&self, key: &str) -> ER<Value> {
        let info = &self.info;
        let mut ins_: Vec<Value> = Vec::new();
        let mut sorted_in: Vec<&((&'static str, u32), u32)> = self.inputs.iter().collect();
        sorted_in.sort_by_key(|(k, _)| key_str(k));
        let comps_of = |s: Option<&BTreeSet<u32>>| -> String {
            match s {
                Some(s) => s.iter().map(|&c| ['x', 'y', 'z', 'w'][c as usize]).collect(),
                None => String::new(),
            }
        };
        for ((kind, idx), _) in sorted_in {
            if *kind == "gen" || *kind == "gen_v" {
                let comps = comps_of(info.inputs.get(idx));
                let mut d = jobj! {"location" => Value::Int(*idx as i64), "attr" => Value::Int(*idx as i64), "components" => Value::Str(comps)};
                if self.stage == "fs" {
                    let interp = match info.input_interp.get(idx).copied().unwrap_or(2) {
                        1 => "flat",
                        3 => "noperspective",
                        _ => "smooth",
                    };
                    d.set("interp", Value::s(interp));
                }
                ins_.push(d);
            }
        }
        let mut outs: Vec<Value> = Vec::new();
        let mut bout: Vec<Value> = Vec::new();
        let mut sorted_out: Vec<&((&'static str, u32), u32)> = self.outputs.iter().collect();
        sorted_out.sort_by_key(|(k, _)| key_str(k));
        for ((kind, idx), _) in sorted_out {
            match *kind {
                "gen" | "frag" => {
                    let comps = comps_of(info.outputs.get(idx));
                    outs.push(jobj! {"location" => Value::Int(*idx as i64), "components" => Value::Str(comps)});
                }
                "clip" => bout.push(Value::Str(format!("clip_distance[{}]", bit_length(info.clip_written).max(1)))),
                "depth" => bout.push(Value::s("frag_depth")),
                "viewport" => bout.push(Value::s("viewport_index")),
                k => bout.push(Value::s(k)),
            }
        }
        let mut bin_: BTreeSet<String> = BTreeSet::new();
        for ((k, _), _) in &self.inputs {
            if *k != "gen" && *k != "gen_v" {
                bin_.insert(if *k == "position_v" { "position".to_string() } else { k.to_string() });
            }
        }
        let ls = self.local_size();
        let mut d = jobj! {
            "key" => Value::s(key), "stage" => Value::s(self.stage), "spirv_version" => Value::s("1.3"),
            "sets" => jobj!{"set" => Value::Int(self.set as i64)},
            "ubos" => Value::Arr(self.manifest_ubo.clone()),
            "textures" => Value::Arr(self.manifest_tex.clone()),
            "images" => Value::Arr(self.manifest_img.clone()),
            "ssbos" => Value::Arr(self.manifest_ssbo.clone()),
            "inputs" => Value::Arr(ins_), "outputs" => Value::Arr(outs),
            "builtins_in" => Value::Arr(bin_.into_iter().map(Value::Str).collect()),
            "builtins_out" => Value::Arr(bout),
            "local_size" => Value::Arr(vec![Value::Int(ls.0 as i64), Value::Int(ls.1 as i64), Value::Int(ls.2 as i64)]),
            "shared_bytes" => Value::Int(0),
            "local_bytes" => Value::Int(4 * self.local_len as i64),
            "requires" => jobj!{"subgroup_size_32" => Value::Bool(self.uses_lane),
                                "fragment_shader_interlock" => Value::Bool(false),
                                "geometry_passthrough" => Value::Bool(false)},
            "constants_inlined" => Value::Bool(true),
            "cf_mode" => Value::s(self.cf_mode),
            "cf_fallback" => match &self.fallback_reason { Some(s) => Value::s(s), None => Value::Null }};
        if self.stage == "gs" {
            let g = self.gs_modes()?;
            d.set(
                "geometry",
                jobj! {"input" => Value::s("triangles"), "input_vertices" => Value::Int(GS_IN_VERTICES as i64),
                       "output" => Value::s(gs_topology(g.0).unwrap().0), "max_vertices" => Value::Int(g.2 as i64),
                       "invocations" => Value::Int(g.1 as i64)},
            );
        }
        if self.stage == "fs" {
            d.set(
                "frag",
                jobj! {"rt_mask" => Value::Int(info.rt_mask as i64), "writes_depth" => Value::Bool(info.writes_depth),
                       "early_fragment_tests" => Value::Bool(false), "discards" => Value::Bool(info.demotes)},
            );
        }
        Ok(d)
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    pub fn cf_mode(&self) -> &str {
        self.cf_mode
    }

    pub fn fallback_reason(&self) -> Option<&String> {
        self.fallback_reason.as_ref()
    }

    pub fn insns(&self) -> usize {
        self.info.insns
    }

    pub fn key(&self) -> &str {
        &self.p.key
    }
}
