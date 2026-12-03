//! NVN stage program view (port of the translation-side part of container.py): control section
//! fields, code, SPH, constants and the cache key. The Unity bundle reader (scan.py's input side)
//! is not part of this port.

use sha2::{Digest, Sha256};

#[derive(Debug)]
pub struct NvnStage {
    pub stage: &'static str,
    pub code: Vec<u8>,
    pub sph: Vec<u8>,
    pub consts: Vec<u8>,
    pub key: String,
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

pub fn stage_key(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn rd32(b: &[u8], off: usize) -> Result<u32, String> {
    b.get(off..off + 4)
        .map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
        .ok_or_else(|| format!("unpack_from requires a buffer of at least {} bytes", off + 4))
}

fn slice(b: &[u8], start: usize, end: usize) -> Vec<u8> {
    // Python slice semantics: clamped, empty when start >= end
    let len = b.len();
    let s = start.min(len);
    let e = end.min(len);
    if s >= e {
        Vec::new()
    } else {
        b[s..e].to_vec()
    }
}

impl NvnStage {
    pub fn new(stage: &'static str, control: &[u8], data: &[u8]) -> Result<NvnStage, String> {
        let prog_size = rd32(control, 0x6F8)? as usize;
        let const_size = rd32(control, 0x6FC)? as usize;
        let const_off = rd32(control, 0x700)? as usize;
        let dsz = rd32(control, 0x704)? as usize;
        let sph_off = rd32(control, 0x708)? as usize;
        if dsz != data.len() {
            return Err(format!("data size mismatch {:x} vs {:x}", dsz, data.len()));
        }
        let key = stage_key(data);
        let start = sph_off + if stage == "cs" { 0 } else { 0x50 };
        let end = sph_off + prog_size;
        let code = slice(data, start, end);
        let sph = if stage != "cs" { slice(data, sph_off, sph_off + 0x50) } else { Vec::new() };
        let consts = slice(data, const_off, const_off + const_size);
        Ok(NvnStage { stage, code, sph, consts, key })
    }
}

/// Stage named by the control section (word 0x714).
pub fn nvn_stage(control: &[u8]) -> Option<&'static str> {
    let v = rd32(control, 0x714).ok()?;
    match v {
        0 => Some("vs"),
        1 => Some("fs"),
        2 => Some("gs"),
        3 => Some("tcs"),
        4 => Some("tes"),
        5 => Some("cs"),
        _ => None,
    }
}

pub fn stage_name(s: &str) -> Option<&'static str> {
    match s {
        "vs" => Some("vs"),
        "fs" => Some("fs"),
        "gs" => Some("gs"),
        "tcs" => Some("tcs"),
        "tes" => Some("tes"),
        "cs" => Some("cs"),
        _ => None,
    }
}

/// Compute workgroup size from the control section (words 0x748, 0x74c, 0x750).
pub fn local_size(control: &[u8]) -> Result<(u32, u32, u32), String> {
    let a = rd32(control, 0x748)?;
    let b = rd32(control, 0x74c)?;
    let c = rd32(control, 0x750)?;
    let ok = |x: u32| (1..=1024).contains(&x);
    if !(ok(a) && ok(b) && ok(c)) || (a as u64) * (b as u64) * (c as u64) > 1024 {
        return Err(format!("compute local size ({}, {}, {}) out of range", a, b, c));
    }
    Ok((a, b, c))
}
