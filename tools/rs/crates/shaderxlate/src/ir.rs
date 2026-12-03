//! Shader IR (port of ir.py): basic blocks of typed operations in an arena.
//!
//! Registers live in function variables; values never cross blocks except through rget/rset and
//! pget/pset. Op numbers (`n`) are arena indices starting at 1, in creation order.

use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    U32,
    F32,
    Bool,
    V4f,
    Void,
}

impl Ty {
    pub fn name(self) -> &'static str {
        match self {
            Ty::U32 => "u32",
            Ty::F32 => "f32",
            Ty::Bool => "bool",
            Ty::V4f => "v4f",
            Ty::Void => "void",
        }
    }
}

/// Predicate register id: 0..6 hardware predicates, or the modelled flags.
pub const P_CC: u32 = 100;
pub const P_ZF: u32 = 101;
pub const P_NF: u32 = 102;

pub fn pred_name(p: u32) -> String {
    match p {
        P_CC => "cc".to_string(),
        P_ZF => "zf".to_string(),
        P_NF => "nf".to_string(),
        n => n.to_string(),
    }
}

/// Symbolic uniform expression (texture handles, addresses). Variant order matches Python's
/// tuple ordering by the leading name string: add < cb < cbx < imm < or.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Sym {
    Add(Box<Sym>, Box<Sym>),
    Cb(u32, u32),
    Cbx(u32, Box<Sym>, u32),
    Imm(u32),
    Or(Box<Sym>, Box<Sym>),
}

impl Sym {
    /// Python repr of the tuple, for failure reasons.
    pub fn repr(&self) -> String {
        match self {
            Sym::Add(a, b) => format!("('add', {}, {})", a.repr(), b.repr()),
            Sym::Or(a, b) => format!("('or', {}, {})", a.repr(), b.repr()),
            Sym::Cb(s, o) => format!("('cb', {}, {})", s, o),
            Sym::Cbx(s, r, o) => format!("('cbx', {}, {}, {})", s, r.repr(), o),
            Sym::Imm(v) => format!("('imm', {})", v),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TexAttr {
    pub kind: &'static str,
    pub dim: &'static str,
    pub arr: bool,
    pub lod: u32,
    pub dc: bool,
    pub comp: u32,
    pub mask: u32,
    pub tkey: usize,
    pub ncoord: usize,
    pub has_lod: bool,
    pub has_off: bool,
    pub has_dref: bool,
    pub has_ms: bool,
}

#[derive(Clone, Debug)]
pub enum Attr {
    None,
    /// Integers: constants (masked to 32 bits, or 0/1 for bool), registers, slots, codes.
    I(i64),
    S(&'static str),
    /// (kind, idx, comp) of an attribute read or write.
    Kic(&'static str, u32, u32),
    Tex(Box<TexAttr>),
    Txq { comp: u32, tkey: usize },
    Sust { tkey: usize, dim: &'static str, arr: bool, ncoord: usize },
}

impl Attr {
    pub fn int(&self) -> i64 {
        match self {
            Attr::I(v) => *v,
            _ => panic!("attr is not an integer: {:?}", self),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Op {
    pub op: &'static str,
    pub ty: Ty,
    pub args: Vec<usize>,
    pub attr: Attr,
    pub sym: Option<Sym>,
    pub n: usize,
    /// (predicate register, negate) of a predicated write (select made by rset).
    pub psel: Option<(u32, bool)>,
}

#[derive(Clone, Debug)]
pub enum Term {
    None,
    Br(usize),
    Cbr(usize, usize, usize),
    Ret,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub id: usize,
    pub ops: Vec<usize>,
    pub term: Term,
    pub addr: Option<u32>,
    pub preds: Vec<usize>,
}

impl Block {
    pub fn succs(&self) -> Vec<usize> {
        match self.term {
            Term::Br(b) => vec![b],
            Term::Cbr(_, t, f) => vec![t, f],
            _ => vec![],
        }
    }
}

#[derive(Default)]
pub struct Function {
    pub blocks: Vec<Block>,
    pub entry: usize,
    pub ops: Vec<Op>,
}

impl Function {
    pub fn new() -> Self {
        let mut f = Function::default();
        // slot 0 is unused: op numbers start at 1
        f.ops.push(Op { op: "", ty: Ty::Void, args: vec![], attr: Attr::None, sym: None, n: 0, psel: None });
        f
    }

    pub fn new_block(&mut self, addr: Option<u32>) -> usize {
        let id = self.blocks.len();
        self.blocks.push(Block { id, ops: vec![], term: Term::None, addr, preds: vec![] });
        id
    }

    pub fn compute_preds(&mut self) {
        for b in self.blocks.iter_mut() {
            b.preds.clear();
        }
        for i in 0..self.blocks.len() {
            for s in self.blocks[i].succs() {
                self.blocks[s].preds.push(i);
            }
        }
    }

    /// Blocks reachable from the entry, in the order the Python stack walk visits them.
    pub fn reachable(&self) -> Vec<usize> {
        let mut seen = vec![false; self.blocks.len()];
        let mut order = Vec::new();
        let mut st = vec![self.entry];
        while let Some(b) = st.pop() {
            if seen[b] {
                continue;
            }
            seen[b] = true;
            order.push(b);
            for s in self.blocks[b].succs().into_iter().rev() {
                st.push(s);
            }
        }
        order
    }

    pub fn op(&self, n: usize) -> &Op {
        &self.ops[n]
    }
}

pub fn cmp_sym(a: &Sym, b: &Sym) -> Ordering {
    a.cmp(b)
}
