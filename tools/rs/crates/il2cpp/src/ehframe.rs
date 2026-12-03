//! .eh_frame_hdr reader (port of tools/il2cpp/ehframe.py): function ranges and LSDA presence per FDE.
use crate::{i32at, u32at, u64at};
use std::collections::BTreeMap;

pub const OMIT: u8 = 0xFF;

fn uleb(b: &[u8], mut i: usize) -> (u64, usize) {
    let (mut r, mut s) = (0u64, 0u32);
    loop {
        let x = b[i];
        i += 1;
        if s < 64 {
            r |= ((x & 0x7F) as u64) << s;
        }
        s += 7;
        if x & 0x80 == 0 {
            return (r, i);
        }
    }
}

fn sleb(b: &[u8], mut i: usize) -> (i64, usize) {
    let (mut r, mut s) = (0i64, 0u32);
    loop {
        let x = b[i];
        i += 1;
        if s < 64 {
            r |= ((x & 0x7F) as i64) << s;
        }
        s += 7;
        if x & 0x80 == 0 {
            if x & 0x40 != 0 && s < 64 {
                r -= 1i64 << s;
            }
            return (r, i);
        }
    }
}

/// Returns (value, next index). `None` for the omit encoding. pcrel is relative to the field address.
pub fn read_encoded(img: &[u8], i: usize, enc: u8, data_base: u64) -> Result<(Option<u64>, usize), String> {
    if enc == OMIT {
        return Ok((None, i));
    }
    let (fmt, app) = (enc & 0x0F, enc & 0x70);
    let start = i as u64;
    let (mut v, i): (u64, usize) = match fmt {
        0x00 | 0x04 => (u64at(img, i), i + 8),
        0x01 => uleb(img, i),
        0x02 => (u16::from_le_bytes(img[i..i + 2].try_into().unwrap()) as u64, i + 2),
        0x03 => (u32at(img, i) as u64, i + 4),
        0x09 => {
            let (x, j) = sleb(img, i);
            (x as u64, j)
        }
        0x0A => (i16::from_le_bytes(img[i..i + 2].try_into().unwrap()) as i64 as u64, i + 2),
        0x0B => (i32at(img, i) as i64 as u64, i + 4),
        0x0C => (u64at(img, i), i + 8),
        _ => return Err(format!("unsupported pointer encoding {:#x}", enc)),
    };
    match app {
        0x10 => v = v.wrapping_add(start),
        0x30 => v = v.wrapping_add(data_base),
        0x00 => {}
        _ => return Err(format!("unsupported pointer application {:#x}", enc)),
    }
    Ok((Some(v), i))
}

#[derive(Clone)]
pub struct Cie {
    pub aug: String,
    pub fde_enc: u8,
    pub lsda_enc: u8,
    pub personality: Option<u64>,
}

pub fn parse_cie(img: &[u8], off: usize) -> Result<Cie, String> {
    let mut i = off + 8;
    let version = img[i];
    i += 1;
    let e = i + img[i..].iter().position(|&c| c == 0).ok_or("bad CIE")?;
    let aug = String::from_utf8_lossy(&img[i..e]).into_owned();
    i = e + 1;
    if version >= 4 {
        i += 2;
    }
    i = uleb(img, i).1;
    i = sleb(img, i).1;
    if version == 1 {
        i += 1;
    } else {
        i = uleb(img, i).1;
    }
    let mut cie = Cie { aug: aug.clone(), fde_enc: 0, lsda_enc: OMIT, personality: None };
    if aug.starts_with('z') {
        let (alen, j) = uleb(img, i);
        i = j;
        let end = i + alen as usize;
        for ch in aug.chars().skip(1) {
            match ch {
                'R' => {
                    cie.fde_enc = img[i];
                    i += 1;
                }
                'L' => {
                    cie.lsda_enc = img[i];
                    i += 1;
                }
                'P' => {
                    let penc = img[i];
                    i += 1;
                    let (p, j) = read_encoded(img, i, penc, 0)?;
                    cie.personality = p;
                    i = j;
                }
                _ => {}
            }
        }
        let _ = end;
    }
    Ok(cie)
}

pub struct Fde {
    pub start: u64,
    pub size: u64,
    pub fde: usize,
    pub lsda: Option<u64>,
    pub personality: Option<u64>,
    pub aug: String,
    pub fde_len: u32,
}

pub struct Info {
    pub version: u8,
    pub eh_frame_ptr: Option<u64>,
    pub count: u64,
    pub ncies: usize,
    pub personalities: Vec<u64>,
}

pub fn parse_fde_table(img: &[u8], hdr_start: usize) -> Result<(Vec<Fde>, Info), String> {
    let (ver, ptr_enc, cnt_enc, tab_enc) = (img[hdr_start], img[hdr_start + 1], img[hdr_start + 2], img[hdr_start + 3]);
    let i = hdr_start + 4;
    let (eh_frame_ptr, i) = read_encoded(img, i, ptr_enc, hdr_start as u64)?;
    let (count, i) = read_encoded(img, i, cnt_enc, hdr_start as u64)?;
    let count = count.ok_or("no FDE count")?;
    let mut cies: BTreeMap<usize, Cie> = BTreeMap::new();
    let mut out = Vec::new();
    for k in 0..count as usize {
        if tab_enc != 0x3B {
            return Err(format!("unsupported table encoding {:#x}", tab_enc));
        }
        let b = i + 8 * k;
        let fde = (hdr_start as i64 + i32at(img, b + 4) as i64) as usize;
        let flen = u32at(img, fde);
        let cie_ptr = u32at(img, fde + 4) as usize;
        let cie_off = fde + 4 - cie_ptr;
        if let std::collections::btree_map::Entry::Vacant(e) = cies.entry(cie_off) {
            e.insert(parse_cie(img, cie_off)?);
        }
        let cie = cies[&cie_off].clone();
        let j = fde + 8;
        let (pc, j) = read_encoded(img, j, cie.fde_enc, 0)?;
        let (rng, j) = read_encoded(img, j, cie.fde_enc & 0x0F, 0)?;
        let mut lsda = None;
        if cie.aug.starts_with('z') {
            let (alen, j) = uleb(img, j);
            if cie.lsda_enc != OMIT && alen != 0 {
                lsda = read_encoded(img, j, cie.lsda_enc, 0)?.0;
            }
        }
        out.push(Fde {
            start: pc.unwrap_or(0),
            size: rng.unwrap_or(0),
            fde,
            lsda,
            personality: cie.personality,
            aug: cie.aug,
            fde_len: flen,
        });
    }
    out.sort_by_key(|r| r.start);
    let mut pers: Vec<u64> = cies.values().filter_map(|c| c.personality).collect();
    pers.sort();
    pers.dedup();
    Ok((out, Info { version: ver, eh_frame_ptr, count, ncies: cies.len(), personalities: pers }))
}
