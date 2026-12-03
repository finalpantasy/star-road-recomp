#![allow(clippy::needless_range_loop, clippy::unnecessary_unwrap, clippy::unnecessary_sort_by)]
//! Function inventory helpers for the NSO .text segment (port of tools/il2cpp/functions.py).
pub const NOP: u32 = 0xD503201F;

pub fn text_words(img: &[u8], size: usize) -> Vec<u32> {
    (0..size / 4).map(|i| u32::from_le_bytes(img[4 * i..4 * i + 4].try_into().unwrap())).collect()
}

/// Uncovered regions of .text that contain something other than zero/nop words. `fdes` is (start, size) sorted by start.
pub fn find_code_gaps(fdes: &[(i64, i64)], text_size: i64, words: &[u32]) -> Vec<(i64, i64)> {
    let mut gaps = Vec::new();
    let mut prev = 0i64;
    for &(s, sz) in fdes {
        if s > prev {
            gaps.push((prev, s));
        }
        prev = prev.max(s + sz);
    }
    if prev < text_size {
        gaps.push((prev, text_size));
    }
    gaps.into_iter()
        .filter(|&(a, b)| words[(a / 4) as usize..(b / 4) as usize].iter().any(|&w| w != 0 && w != NOP))
        .collect()
}

pub fn split_gap_functions(a: i64, b: i64, words: &[u32], bl_targets: &std::collections::HashSet<i64>, anchors: &std::collections::HashSet<i64>) -> Vec<i64> {
    let mut starts = std::collections::BTreeSet::new();
    starts.insert(a);
    for &t in bl_targets {
        if a <= t && t < b {
            starts.insert(t);
        }
    }
    for &t in anchors {
        if a <= t && t < b {
            starts.insert(t);
        }
    }
    let mut i = a / 4;
    let end = b / 4;
    let mut prev_term = false;
    while i < end {
        let w = words[i as usize];
        if w == NOP || w == 0 {
            i += 1;
            continue;
        }
        if prev_term {
            starts.insert(i * 4);
        }
        prev_term = w == 0xD65F03C0 || (w & 0xFC000000) == 0x14000000 || (w & 0xFFFFFC1F) == 0xD61F0000;
        i += 1;
    }
    starts.into_iter().filter(|&s| a <= s && s < b && words[(s / 4) as usize] != 0 && words[(s / 4) as usize] != NOP).collect()
}

pub struct Scan {
    pub bl: Vec<(usize, i64)>,
    pub bb: Vec<(usize, i64)>,
    pub adrp_idx: Vec<usize>,
}

pub fn scan_text(words: &[u32]) -> Scan {
    let mut s = Scan { bl: Vec::new(), bb: Vec::new(), adrp_idx: Vec::new() };
    for (i, &w) in words.iter().enumerate() {
        let t = w & 0xFC000000;
        if t == 0x94000000 || t == 0x14000000 {
            let mut off = (w & 0x3FFFFFF) as i64;
            if off & 0x2000000 != 0 {
                off -= 0x4000000;
            }
            let tg = (i as i64 + off) * 4;
            if t == 0x94000000 {
                s.bl.push((i, tg));
            } else {
                s.bb.push((i, tg));
            }
        } else if (w & 0x9F000000) == 0x90000000 {
            s.adrp_idx.push(i);
        }
    }
    s
}

/// (instruction index, is_load, address) for ADRP + ADD/LDR/STR pairs.
pub fn adrp_targets(words: &[u32], adrp_idx: &[usize], window: usize) -> Vec<(usize, bool, i64)> {
    let n = words.len();
    let mut out = Vec::new();
    for &i in adrp_idx {
        let w = words[i];
        let rd = w & 31;
        let immlo = (w >> 29) & 3;
        let immhi = (w >> 5) & 0x7FFFF;
        let mut imm = ((immhi << 2) | immlo) as i64;
        if imm & 0x100000 != 0 {
            imm -= 0x200000;
        }
        let page = (((i * 4) as i64) & !0xFFF) + (imm << 12);
        for j in i + 1..(i + 1 + window).min(n) {
            let x = words[j];
            if ((x & 0xFFC00000) == 0x91000000 || (x & 0xFFC00000) == 0x91400000) && ((x >> 5) & 31) == rd {
                let mut imm12 = ((x >> 10) & 0xFFF) as i64;
                if (x & 0xFFC00000) == 0x91400000 {
                    imm12 <<= 12;
                }
                out.push((i, false, page + imm12));
                break;
            }
            if (x & 0xFFC00000) == 0xF9400000 && ((x >> 5) & 31) == rd {
                out.push((i, true, page + ((x >> 10) & 0xFFF) as i64 * 8));
                break;
            }
            if (x & 0x3B000000) == 0x39000000 && ((x >> 5) & 31) == rd {
                let sz = (x >> 30) & 3;
                out.push((i, true, page + ((((x >> 10) & 0xFFF) << sz) as i64)));
                break;
            }
            if (x & 31) == rd && (x & 0xFC000000) != 0x94000000 && matches!(x & 0x7F800000, 0x52800000 | 0x12800000 | 0x72800000) {
                break;
            }
        }
    }
    out
}

/// The C string at a rodata address if it looks like text.
pub fn printable_cstr(ro: &[u8], addr: i64, ro_base: i64, ro_size: i64) -> Option<String> {
    let off = addr - ro_base;
    if !(0 <= off && off < ro_size) {
        return None;
    }
    let off = off as usize;
    let hi = (off + 400).min(ro.len());
    let end = off + ro[off..hi].iter().position(|&c| c == 0)?;
    if end - off < 3 {
        return None;
    }
    let b = &ro[off..end];
    if b.iter().any(|&c| c < 9 || (13 < c && c < 32) || c == 127) {
        return None;
    }
    Some(String::from_utf8_lossy(b).into_owned())
}
