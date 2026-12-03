//! IR op table (port of tools/lifter/ops*.py). The table data is in ops_table.rs.
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum K {
    Reg,
    Imm,
    Byte,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum G {
    Base,
    SimdA,
    SimdB,
    Crypto,
    SimdBSat,
}

pub struct Fld {
    pub name: &'static str,
    pub kind: K,
    /// "R", "W" or "RW" (empty for non registers)
    pub role: &'static [u8],
    /// b'x', b's', b'v' (b' ' for non registers)
    pub rtype: u8,
}

pub struct OpDef {
    pub name: &'static str,
    pub group: G,
    pub fields: &'static [Fld],
    pub body: &'static str,
    pub fr: bool,
    pub fw: bool,
    pub mem: bool,
}

pub use crate::ops_table::OP_TABLE;

/// Extension modules selected by SMRPG_EXT (default simd_a,simd_b); the crypto ops and the scalar saturating ops follow the
/// same rules as the Python: crypto always, ns_* only with simd_b.
#[derive(Clone, Copy, Debug)]
pub struct Ext {
    pub simd_a: bool,
    pub simd_b: bool,
}

pub fn ext_names() -> Vec<String> {
    let v = std::env::var("SMRPG_EXT").unwrap_or_else(|_| "simd_a,simd_b".to_string());
    v.split(',').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()
}

pub fn ext() -> Ext {
    static E: OnceLock<Ext> = OnceLock::new();
    *E.get_or_init(|| {
        let n = ext_names();
        Ext { simd_a: n.iter().any(|x| x == "simd_a"), simd_b: n.iter().any(|x| x == "simd_b") }
    })
}

fn loaded(g: G) -> bool {
    let e = ext();
    match g {
        G::Base | G::Crypto => true,
        G::SimdA => e.simd_a,
        G::SimdB | G::SimdBSat => e.simd_b,
    }
}

/// The ops in Python ORDER (base, simd_a, simd_b, crypto, simd_b scalar saturating).
pub fn order() -> &'static Vec<&'static OpDef> {
    static O: OnceLock<Vec<&'static OpDef>> = OnceLock::new();
    O.get_or_init(|| OP_TABLE.iter().filter(|o| loaded(o.group)).collect())
}

pub fn lookup(name: &str) -> &'static OpDef {
    static M: OnceLock<HashMap<&'static str, &'static OpDef>> = OnceLock::new();
    M.get_or_init(|| order().iter().map(|o| (o.name, *o)).collect()).get(name).unwrap_or_else(|| panic!("no op {name}"))
}

pub fn try_lookup(name: &str) -> Option<&'static OpDef> {
    static M: OnceLock<HashMap<&'static str, &'static OpDef>> = OnceLock::new();
    M.get_or_init(|| order().iter().map(|o| (o.name, *o)).collect()).get(name).copied()
}
