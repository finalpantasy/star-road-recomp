//! LSDA call-site tables and .eh_frame_hdr parsing (port of tools/lifter/eh_tables.py and tools/il2cpp/ehframe.py).
use std::collections::HashMap;

pub const OMIT: u8 = 0xFF;

/// EH ABI entry points the runtime replaces in place (eh_tables.REDIRECT_NAMES).
pub const REDIRECT_NAMES: [&str; 27] = [
    "__cxa_allocate_exception", "__cxa_free_exception", "__cxa_throw", "__cxa_rethrow", "__cxa_begin_catch",
    "__cxa_end_catch", "__cxa_get_exception_ptr", "__cxa_current_exception_type", "__cxa_uncaught_exception",
    "__cxa_uncaught_exceptions", "_Unwind_Resume", "__gxx_personality_v0", "__cxa_call_unexpected", "_ZSt9terminatev",
    "_ZNSt13exception_ptrC1ERKS_", "_ZNSt13exception_ptrC2ERKS_", "_ZNSt13exception_ptrD1Ev", "_ZNSt13exception_ptrD2Ev",
    "_ZNSt13exception_ptraSERKS_", "_ZSt17current_exceptionv", "_ZSt17rethrow_exceptionSt13exception_ptr",
    "__cxa_current_primary_exception", "__cxa_rethrow_primary_exception", "__cxa_increment_exception_refcount",
    "__cxa_decrement_exception_refcount", "_Unwind_RaiseException", "_Unwind_Resume_or_Rethrow",
];

pub type Res<T> = Result<T, String>;

pub fn uleb(b: &[u8], mut i: usize) -> (u128, usize) {
    let (mut r, mut s) = (0u128, 0u32);
    loop {
        let x = b[i];
        i += 1;
        if s < 128 {
            r |= ((x & 0x7F) as u128) << s;
        }
        s += 7;
        if x & 0x80 == 0 {
            return (r, i);
        }
    }
}

pub fn sleb(b: &[u8], mut i: usize) -> (i128, usize) {
    let (mut r, mut s) = (0i128, 0u32);
    loop {
        let x = b[i];
        i += 1;
        if s < 120 {
            r |= ((x & 0x7F) as i128) << s;
        }
        s += 7;
        if x & 0x80 == 0 {
            if x & 0x40 != 0 && s < 127 {
                r -= 1i128 << s;
            }
            return (r, i);
        }
    }
}

fn u16le(b: &[u8], i: usize) -> u64 {
    u16::from_le_bytes([b[i], b[i + 1]]) as u64
}
fn u32le(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as u64
}
fn u64le(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

/// ehframe.read_encoded: value masked to 64 bits (None for the omit encoding).
pub fn read_encoded(img: &[u8], mut i: usize, enc: u8, data_base: u64) -> Res<(Option<u64>, usize)> {
    if enc == OMIT {
        return Ok((None, i));
    }
    let fmt = enc & 0x0F;
    let app = enc & 0x70;
    let start = i as i128;
    let v: i128 = match fmt {
        0x00 | 0x04 => {
            let v = u64le(img, i) as i128;
            i += 8;
            v
        }
        0x01 => {
            let (v, n) = uleb(img, i);
            i = n;
            v as i128
        }
        0x02 => {
            let v = u16le(img, i) as i128;
            i += 2;
            v
        }
        0x03 => {
            let v = u32le(img, i) as i128;
            i += 4;
            v
        }
        0x09 => {
            let (v, n) = sleb(img, i);
            i = n;
            v
        }
        0x0A => {
            let v = u16le(img, i) as u16 as i16 as i128;
            i += 2;
            v
        }
        0x0B => {
            let v = u32le(img, i) as u32 as i32 as i128;
            i += 4;
            v
        }
        0x0C => {
            let v = u64le(img, i) as i64 as i128;
            i += 8;
            v
        }
        _ => return Err(format!("ValueError: unsupported pointer encoding {:#x}", enc)),
    };
    let v = if app == 0x10 {
        v + start
    } else if app == 0x30 {
        v + data_base as i128
    } else if app == 0x00 {
        v
    } else {
        return Err(format!("ValueError: unsupported pointer application {:#x}", enc));
    };
    Ok((Some(v as u64), i))
}

pub struct Cie {
    pub aug: String,
    pub fde_enc: u8,
    pub lsda_enc: u8,
}

pub fn parse_cie(img: &[u8], off: usize) -> Res<Cie> {
    let mut i = off + 8;
    let version = img[i];
    i += 1;
    let e = i + img[i..].iter().position(|&c| c == 0).ok_or("no aug end")?;
    let aug = String::from_utf8_lossy(&img[i..e]).to_string();
    i = e + 1;
    if version >= 4 {
        i += 2;
    }
    let (_, n) = uleb(img, i);
    i = n;
    let (_, n) = sleb(img, i);
    i = n;
    if version == 1 {
        i += 1;
    } else {
        let (_, n) = uleb(img, i);
        i = n;
    }
    let mut cie = Cie { aug: aug.clone(), fde_enc: 0, lsda_enc: OMIT };
    if aug.starts_with('z') {
        let (alen, n) = uleb(img, i);
        i = n;
        let end = i + alen as usize;
        for ch in aug[1..].chars() {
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
                    let (_, n) = read_encoded(img, i, penc, 0)?;
                    i = n;
                }
                _ => {}
            }
        }
        let _ = end;
        i = end;
    }
    let _ = i;
    Ok(cie)
}

#[derive(Clone, Debug)]
pub struct Fde {
    pub start: u64,
    pub size: u64,
    pub lsda: u64,
}

pub fn parse_fde_table(img: &[u8], hdr_start: usize, _hdr_end: usize) -> Res<Vec<Fde>> {
    let (tab_enc, ptr_enc, cnt_enc) = (img[hdr_start + 3], img[hdr_start + 1], img[hdr_start + 2]);
    let mut i = hdr_start + 4;
    let (_, n) = read_encoded(img, i, ptr_enc, hdr_start as u64)?;
    i = n;
    let (count, n) = read_encoded(img, i, cnt_enc, hdr_start as u64)?;
    i = n;
    let count = count.ok_or("no count")?;
    let mut out = Vec::with_capacity(count as usize);
    let mut cies: HashMap<usize, Cie> = HashMap::new();
    for k in 0..count as usize {
        if tab_enc != 0x3B {
            return Err(format!("ValueError: unsupported table encoding {:#x}", tab_enc));
        }
        let a = u32le(img, i + 8 * k) as u32 as i32 as i64;
        let b = u32le(img, i + 8 * k + 4) as u32 as i32 as i64;
        let start = hdr_start as i64 + a;
        let fde = (hdr_start as i64 + b) as usize;
        let cie_ptr = u32le(img, fde + 4) as usize;
        let cie_off = fde + 4 - cie_ptr;
        if !cies.contains_key(&cie_off) {
            cies.insert(cie_off, parse_cie(img, cie_off)?);
        }
        let cie = &cies[&cie_off];
        let _ = start;
        let mut j = fde + 8;
        let (pc, n) = read_encoded(img, j, cie.fde_enc, 0)?;
        j = n;
        let (rng, n) = read_encoded(img, j, cie.fde_enc & 0x0F, 0)?;
        j = n;
        let mut lsda = 0u64;
        if cie.aug.starts_with('z') {
            let (alen, n) = uleb(img, j);
            j = n;
            if cie.lsda_enc != OMIT && alen != 0 {
                let (l, _) = read_encoded(img, j, cie.lsda_enc, 0)?;
                lsda = l.unwrap_or(0);
            }
        }
        out.push(Fde { start: pc.unwrap_or(0), size: rng.unwrap_or(0), lsda });
    }
    out.sort_by_key(|f| f.start);
    Ok(out)
}

/// eh_tables._enc: value at a module offset; no masking, pcrel resolved against the field.
fn enc(img: &[u8], mut i: usize, enc: u8) -> Res<(Option<i128>, usize)> {
    if enc == 0xFF {
        return Ok((None, i));
    }
    let (fmt, app, start) = (enc & 0x0F, enc & 0x70, i as i128);
    let v: i128 = match fmt {
        0x00 | 0x04 => {
            let v = u64le(img, i) as i128;
            i += 8;
            v
        }
        0x0C => {
            let v = u64le(img, i) as i64 as i128;
            i += 8;
            v
        }
        0x01 => {
            let (v, n) = uleb(img, i);
            i = n;
            v as i128
        }
        0x09 => {
            let (v, n) = sleb(img, i);
            i = n;
            v
        }
        0x02 => {
            let v = u16le(img, i) as i128;
            i += 2;
            v
        }
        0x0A => {
            let v = u16le(img, i) as u16 as i16 as i128;
            i += 2;
            v
        }
        0x03 => {
            let v = u32le(img, i) as i128;
            i += 4;
            v
        }
        0x0B => {
            let v = u32le(img, i) as u32 as i32 as i128;
            i += 4;
            v
        }
        _ => return Err(format!("ValueError: encoding {:#x}", enc)),
    };
    let v = if v != 0 && app == 0x10 { v + start } else { v };
    Ok((Some(v), i))
}

pub struct Lsda {
    pub lpstart: i128,
    pub sites: Vec<(i128, i128, i128, u128)>,
    pub end: usize,
}

/// Immutable part, shared by every worker.
pub struct EhInfo {
    pub base: u64,
    pub fdes: Vec<Fde>,
    pub starts: Vec<u64>,
}

pub type LsdaCache = HashMap<(u64, u64), std::rc::Rc<Lsda>>;

pub type Site = (u8, u64, u64, u64);

impl EhInfo {
    pub fn new(img: &[u8], base: u64, h0: usize, h1: usize) -> Res<EhInfo> {
        let mut fdes = parse_fde_table(img, h0, h1)?;
        fdes.sort_by_key(|f| f.start);
        let starts = fdes.iter().map(|f| f.start).collect();
        Ok(EhInfo { base, fdes, starts })
    }

    pub fn fde(&self, ip_off: i128) -> Option<&Fde> {
        let k = self.starts.partition_point(|&s| (s as i128) <= ip_off) as isize - 1;
        if k < 0 {
            return None;
        }
        let f = &self.fdes[k as usize];
        if (f.start as i128) <= ip_off && ip_off < (f.start + f.size) as i128 {
            Some(f)
        } else {
            None
        }
    }

    fn lsda(&self, img: &[u8], cache: &mut LsdaCache, lsda_off: u64, func_off: u64) -> Res<std::rc::Rc<Lsda>> {
        if let Some(r) = cache.get(&(lsda_off, func_off)) {
            return Ok(r.clone());
        }
        let mut i = lsda_off as usize;
        let lpenc = img[i];
        i += 1;
        let mut lpstart = func_off as i128;
        if lpenc != 0xFF {
            let (v, n) = enc(img, i, lpenc)?;
            lpstart = v.unwrap();
            i = n;
        }
        let ttenc = img[i];
        i += 1;
        if ttenc != 0xFF {
            let (_, n) = uleb(img, i);
            i = n;
        }
        let csenc = img[i];
        i += 1;
        let (n, nx) = uleb(img, i);
        i = nx;
        let end = i + n as usize;
        let mut sites = Vec::new();
        while i < end {
            let (s, n1) = enc(img, i, csenc & 0x0F)?;
            let (ln, n2) = enc(img, n1, csenc & 0x0F)?;
            let (lp, n3) = enc(img, n2, csenc & 0x0F)?;
            let (act, n4) = uleb(img, n3);
            i = n4;
            sites.push((s.unwrap(), ln.unwrap(), lp.unwrap(), act));
        }
        let r = std::rc::Rc::new(Lsda { lpstart, sites, end });
        cache.insert((lsda_off, func_off), r.clone());
        Ok(r)
    }

    /// (kind, pad, lsda, action) for a call whose return address is ra (absolute guest addresses).
    pub fn site(&self, img: &[u8], cache: &mut LsdaCache, ra: u64) -> Res<Site> {
        let ip = ra as i128 - 1 - self.base as i128;
        let f = match self.fde(ip) {
            Some(f) if f.lsda != 0 => f,
            _ => return Ok((0, 0, 0, 0)),
        };
        let lsda = f.lsda;
        let l = self.lsda(img, cache, lsda, f.start)?;
        let off = ip - l.lpstart;
        for &(s, ln, lp, act) in &l.sites {
            if off < s {
                break;
            }
            if off < s + ln {
                if lp == 0 {
                    return Ok((2, 0, self.base + lsda, 0));
                }
                let pad = (self.base as i128 + l.lpstart + lp) as u64;
                let action = if act != 0 { (self.base as i128 + l.end as i128 + act as i128 - 1) as u64 } else { 0 };
                return Ok((1, pad, self.base + lsda, action));
            }
        }
        Ok((3, 0, self.base + lsda, 0))
    }
}
