//! Per-function features (port of tools/il2cpp/build_features.py) with an own versioned binary format
//! (`SRF1`) in place of the Python pickle features.pkl.
use crate::ehframe::{self, Info};
use crate::functions as fx;
use crate::model::Model;
use crate::Nso;
use std::collections::{BTreeMap, HashMap, HashSet};

pub struct Features {
    pub funcs: Vec<[u64; 4]>,
    pub gaps: Vec<(i64, i64)>,
    pub strs: Vec<Vec<u64>>,
    pub gots: Vec<Vec<String>>,
    pub dataref: Vec<Vec<u64>>,
    /// callee indices in CPython set iteration order
    pub calls: Vec<Vec<u32>>,
    pub tails: Vec<Vec<u32>>,
    /// rodata string address to text, in first-seen order
    pub strings: Vec<(u64, String)>,
    pub n_bl: u64,
    pub n_b: u64,
    pub n_adrp: u64,
    pub got_map: Vec<(u64, String)>,
    pub fde_version: u8,
    pub fde_eh_frame_ptr: u64,
    pub fde_count: u64,
    pub fde_ncies: u64,
    pub fde_personalities: Vec<u64>,
}

/// Iteration order of a CPython `set` of small ints built by adding `items` (distinct, in insertion order).
pub fn cpy_set_order(items: &[u32]) -> Vec<u32> {
    fn insert_clean(table: &mut [Option<u32>], mask: usize, key: u32) {
        let hash = key as usize;
        let mut i = hash & mask;
        let mut perturb = hash;
        loop {
            if table[i].is_none() {
                table[i] = Some(key);
                return;
            }
            if i + 9 <= mask {
                for j in 1..=9 {
                    if table[i + j].is_none() {
                        table[i + j] = Some(key);
                        return;
                    }
                }
            }
            perturb >>= 5;
            i = (i * 5 + 1 + perturb) & mask;
        }
    }
    let mut mask = 7usize;
    let mut table: Vec<Option<u32>> = vec![None; 8];
    let mut used = 0usize;
    for &k in items {
        insert_clean(&mut table, mask, k);
        used += 1;
        if used * 5 < mask * 3 {
            continue;
        }
        let minused = if used > 50000 { used * 2 } else { used * 4 };
        let mut newsize = 8usize;
        while newsize <= minused {
            newsize <<= 1;
        }
        let old = std::mem::replace(&mut table, vec![None; newsize]);
        mask = newsize - 1;
        for e in old.into_iter().flatten() {
            insert_clean(&mut table, mask, e);
        }
    }
    table.into_iter().flatten().collect()
}

fn bisect_right(v: &[u64], x: i64) -> usize {
    v.partition_point(|&a| (a as i64) <= x)
}

pub fn build(nso: &Nso, model: &Model, img: &[u8]) -> Result<Features, String> {
    let tsize = nso.segments[0].size as usize;
    let words = fx::text_words(img, tsize);
    let (fdes, info): (Vec<ehframe::Fde>, Info) = ehframe::parse_fde_table(img, nso.eh_frame_hdr_start)?;
    let syms = nso.dynsyms();
    let mut got: BTreeMap<u64, String> = BTreeMap::new();
    for (r_off, rtype, si, _add) in nso.relocs() {
        if matches!(rtype, 1025 | 1026 | 257) && syms[si as usize].shndx == 0 {
            got.insert(r_off, syms[si as usize].name.clone());
        }
    }
    let sc = fx::scan_text(&words);
    let bl_targets: HashSet<i64> = sc.bl.iter().map(|&(_, t)| t).collect();
    let mut anchors: HashSet<i64> = HashSet::new();
    for &p in &model.method_ptr {
        if p != 0 {
            anchors.insert(p as i64);
        }
    }
    for s in &syms {
        if s.shndx != 0 && (s.value as usize) < tsize {
            anchors.insert(s.value as i64);
        }
    }
    let fd: Vec<(i64, i64)> = fdes.iter().map(|f| (f.start as i64, f.size as i64)).collect();
    let gaps = fx::find_code_gaps(&fd, tsize as i64, &words);
    let mut gap_funcs: Vec<(i64, i64)> = Vec::new();
    for &(a, b) in &gaps {
        for s in fx::split_gap_functions(a, b, &words, &bl_targets, &anchors) {
            gap_funcs.push((s, b));
        }
    }
    let mut funcs: Vec<[u64; 4]> = fdes.iter().map(|f| [f.start, f.start + f.size, 1, if f.lsda.unwrap_or(0) != 0 { 1 } else { 0 }]).collect();
    gap_funcs.sort();
    for k in 0..gap_funcs.len() {
        let (s, bend) = gap_funcs[k];
        let e = if k + 1 < gap_funcs.len() && gap_funcs[k + 1].0 < bend { gap_funcs[k + 1].0 } else { bend };
        let mut j = e / 4;
        while j > s / 4 + 1 && (words[(j - 1) as usize] == 0 || words[(j - 1) as usize] == fx::NOP) {
            j -= 1;
        }
        funcs.push([s as u64, (j * 4) as u64, 0, 0]);
    }
    funcs.sort();
    let fstarts: Vec<u64> = funcs.iter().map(|f| f[0]).collect();
    let func_of = |addr: i64| -> i64 {
        let k = bisect_right(&fstarts, addr) as i64 - 1;
        if k >= 0 && addr < funcs[k as usize][1] as i64 {
            k
        } else {
            -1
        }
    };
    let ro = &nso.segments[1];
    let ro_img = &img[ro.mem_off as usize..(ro.mem_off + ro.size) as usize];
    let (ro_lo, ro_hi) = (ro.mem_off as i64, (ro.mem_off + ro.size) as i64);
    let data_lo = nso.segments[2].mem_off as i64;
    let data_hi = data_lo + nso.segments[2].size as i64 + nso.bss_size as i64;
    let nf = funcs.len();
    let mut strs: Vec<Vec<u64>> = vec![Vec::new(); nf];
    let mut gots: Vec<Vec<String>> = vec![Vec::new(); nf];
    let mut dataref: Vec<Vec<u64>> = vec![Vec::new(); nf];
    let mut str_cache: HashMap<i64, Option<String>> = HashMap::new();
    let mut strings: Vec<(u64, String)> = Vec::new();
    for (i, is_ld, addr) in fx::adrp_targets(&words, &sc.adrp_idx, 6) {
        let k = func_of(i as i64 * 4);
        if k < 0 {
            continue;
        }
        let k = k as usize;
        if ro_lo <= addr && addr < ro_hi {
            str_cache.entry(addr).or_insert_with(|| {
                let v = fx::printable_cstr(ro_img, addr, ro_lo, ro.size as i64);
                if let Some(s) = &v {
                    strings.push((addr as u64, s.clone()));
                }
                v
            });
            if str_cache[&addr].is_some() {
                strs[k].push(addr as u64);
            }
        } else if data_lo <= addr && addr < data_hi {
            if is_ld && got.contains_key(&(addr as u64)) {
                gots[k].push(got[&(addr as u64)].clone());
            } else {
                dataref[k].push(addr as u64);
            }
        }
    }
    let mut calls_in: Vec<Vec<u32>> = vec![Vec::new(); nf];
    let mut seen: HashSet<(u32, u32)> = HashSet::new();
    for &(i, tg) in &sc.bl {
        let k = func_of(i as i64 * 4);
        let c = func_of(tg);
        if k >= 0 && c >= 0 && seen.insert((k as u32, c as u32)) {
            calls_in[k as usize].push(c as u32);
        }
    }
    let mut tails_in: Vec<Vec<u32>> = vec![Vec::new(); nf];
    seen.clear();
    for &(i, tg) in &sc.bb {
        let k = func_of(i as i64 * 4);
        let c = func_of(tg);
        if k >= 0 && c >= 0 && c != k && seen.insert((k as u32, c as u32)) {
            tails_in[k as usize].push(c as u32);
        }
    }
    // the Python pickle round trip re-adds each set in iteration order, so classify.py sees the order of a second set
    let calls = calls_in.iter().map(|v| cpy_set_order(&cpy_set_order(v))).collect();
    let tails = tails_in.iter().map(|v| cpy_set_order(&cpy_set_order(v))).collect();
    Ok(Features {
        funcs,
        gaps,
        strs,
        gots,
        dataref,
        calls,
        tails,
        strings,
        n_bl: sc.bl.len() as u64,
        n_b: sc.bb.len() as u64,
        n_adrp: sc.adrp_idx.len() as u64,
        got_map: got.into_iter().collect(),
        fde_version: info.version,
        fde_eh_frame_ptr: info.eh_frame_ptr.unwrap_or(0),
        fde_count: info.count,
        fde_ncies: info.ncies as u64,
        fde_personalities: info.personalities,
    })
}

// ---- binary format SRF1: little-endian, u64 counts, strings as u32 length + bytes.
struct W(Vec<u8>);
impl W {
    fn u64(&mut self, v: u64) {
        self.0.extend(v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.0.extend((s.len() as u32).to_le_bytes());
        self.0.extend(s.as_bytes());
    }
    fn u64s(&mut self, v: &[u64]) {
        self.u64(v.len() as u64);
        for &x in v {
            self.u64(x);
        }
    }
    fn u32s(&mut self, v: &[u32]) {
        self.u64(v.len() as u64);
        for &x in v {
            self.0.extend(x.to_le_bytes());
        }
    }
}
struct R<'a>(&'a [u8], usize);
impl R<'_> {
    fn u64(&mut self) -> u64 {
        let v = u64::from_le_bytes(self.0[self.1..self.1 + 8].try_into().unwrap());
        self.1 += 8;
        v
    }
    fn str(&mut self) -> String {
        let n = u32::from_le_bytes(self.0[self.1..self.1 + 4].try_into().unwrap()) as usize;
        self.1 += 4;
        let s = String::from_utf8_lossy(&self.0[self.1..self.1 + n]).into_owned();
        self.1 += n;
        s
    }
    fn u64s(&mut self) -> Vec<u64> {
        let n = self.u64() as usize;
        (0..n).map(|_| self.u64()).collect()
    }
    fn u32s(&mut self) -> Vec<u32> {
        let n = self.u64() as usize;
        let v = (0..n).map(|i| u32::from_le_bytes(self.0[self.1 + 4 * i..self.1 + 4 * i + 4].try_into().unwrap())).collect();
        self.1 += 4 * n;
        v
    }
}

impl Features {
    pub fn save(&self, path: &str) -> Result<(), String> {
        let mut w = W(b"SRF1".to_vec());
        w.u64(self.funcs.len() as u64);
        for f in &self.funcs {
            for &x in f {
                w.u64(x);
            }
        }
        w.u64(self.gaps.len() as u64);
        for &(a, b) in &self.gaps {
            w.u64(a as u64);
            w.u64(b as u64);
        }
        for v in &self.strs {
            w.u64s(v);
        }
        for v in &self.gots {
            w.u64(v.len() as u64);
            for s in v {
                w.str(s);
            }
        }
        for v in &self.dataref {
            w.u64s(v);
        }
        for v in &self.calls {
            w.u32s(v);
        }
        for v in &self.tails {
            w.u32s(v);
        }
        w.u64(self.strings.len() as u64);
        for (a, s) in &self.strings {
            w.u64(*a);
            w.str(s);
        }
        for x in [self.n_bl, self.n_b, self.n_adrp] {
            w.u64(x);
        }
        w.u64(self.got_map.len() as u64);
        for (a, s) in &self.got_map {
            w.u64(*a);
            w.str(s);
        }
        w.u64(self.fde_version as u64);
        w.u64(self.fde_eh_frame_ptr);
        w.u64(self.fde_count);
        w.u64(self.fde_ncies);
        w.u64s(&self.fde_personalities);
        std::fs::write(path, w.0).map_err(|e| format!("cannot write {}: {}", path, e))
    }

    pub fn load(path: &str) -> Result<Features, String> {
        let b = std::fs::read(path).map_err(|e| format!("cannot read {}: {}", path, e))?;
        if b.len() < 4 || &b[..4] != b"SRF1" {
            return Err(format!("{} is not a SRF1 features file (run build_features)", path));
        }
        let mut r = R(&b, 4);
        let nf = r.u64() as usize;
        let funcs = (0..nf).map(|_| [r.u64(), r.u64(), r.u64(), r.u64()]).collect();
        let ng = r.u64() as usize;
        let gaps = (0..ng).map(|_| (r.u64() as i64, r.u64() as i64)).collect();
        let strs = (0..nf).map(|_| r.u64s()).collect();
        let gots = (0..nf)
            .map(|_| {
                let n = r.u64() as usize;
                (0..n).map(|_| r.str()).collect()
            })
            .collect();
        let dataref = (0..nf).map(|_| r.u64s()).collect();
        let calls = (0..nf).map(|_| r.u32s()).collect();
        let tails = (0..nf).map(|_| r.u32s()).collect();
        let ns = r.u64() as usize;
        let strings = (0..ns).map(|_| (r.u64(), r.str())).collect();
        let (n_bl, n_b, n_adrp) = (r.u64(), r.u64(), r.u64());
        let ng = r.u64() as usize;
        let got_map = (0..ng).map(|_| (r.u64(), r.str())).collect();
        Ok(Features {
            funcs, gaps, strs, gots, dataref, calls, tails, strings, n_bl, n_b, n_adrp, got_map,
            fde_version: r.u64() as u8,
            fde_eh_frame_ptr: r.u64(),
            fde_count: r.u64(),
            fde_ncies: r.u64(),
            fde_personalities: r.u64s(),
        })
    }

    /// Canonical text dump used to compare against the Python pickle.
    pub fn dump(&self) -> String {
        use std::fmt::Write;
        let hexs = |s: &str| s.bytes().map(|b| format!("{:02x}", b)).collect::<String>();
        let mut o = String::new();
        let _ = writeln!(o, "funcs {}", self.funcs.len());
        for (k, f) in self.funcs.iter().enumerate() {
            let _ = writeln!(o, "f {} {} {} {} {}", k, f[0], f[1], f[2], f[3]);
        }
        for (a, b) in &self.gaps {
            let _ = writeln!(o, "gap {} {}", a, b);
        }
        for k in 0..self.funcs.len() {
            if !self.strs[k].is_empty() {
                let _ = writeln!(o, "s {} {}", k, self.strs[k].iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","));
            }
            if !self.gots[k].is_empty() {
                let _ = writeln!(o, "g {} {}", k, self.gots[k].iter().map(|s| hexs(s)).collect::<Vec<_>>().join(","));
            }
            if !self.dataref[k].is_empty() {
                let _ = writeln!(o, "d {} {}", k, self.dataref[k].iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","));
            }
            if !self.calls[k].is_empty() {
                let _ = writeln!(o, "c {} {}", k, self.calls[k].iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","));
            }
            if !self.tails[k].is_empty() {
                let mut t = self.tails[k].clone();
                t.sort();
                let _ = writeln!(o, "t {} {}", k, t.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","));
            }
        }
        for (a, s) in &self.strings {
            let _ = writeln!(o, "S {} {}", a, hexs(s));
        }
        let _ = writeln!(o, "n {} {} {}", self.n_bl, self.n_b, self.n_adrp);
        for (a, s) in &self.got_map {
            let _ = writeln!(o, "G {} {}", a, hexs(s));
        }
        let _ = writeln!(o, "fde {} {} {} {} {:?}", self.fde_version, self.fde_eh_frame_ptr, self.fde_count, self.fde_ncies, self.fde_personalities);
        o
    }
}

#[cfg(test)]
mod tests {
    use super::cpy_set_order;

    #[test]
    fn set_order_matches_cpython() {
        let v = cpy_set_order(&[6496, 6488, 6502, 6506, 6507, 6478, 6516, 6520, 144476]);
        assert_eq!(v, vec![6496, 6520, 6502, 6506, 6507, 6478, 6516, 6488, 144476]);
    }
}
