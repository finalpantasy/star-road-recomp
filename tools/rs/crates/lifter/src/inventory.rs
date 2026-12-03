//! Function inventory per module (port of tools/lifter/inventory.py plus find_code_gaps and split_gap_functions of
//! tools/il2cpp/functions.py).
use crate::eh::{parse_fde_table, Fde};
use crate::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

pub const NOP: u32 = 0xD503201F;

pub struct SymEnt {
    pub name: String,
    pub defined: bool,
    pub typ: u8,
    pub value: u64,
}

pub fn load_sym(path: &Path) -> Result<Vec<SymEnt>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let cnt = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    let base = 16;
    let strs = base + cnt * 24;
    let mut ents = Vec::with_capacity(cnt);
    for i in 0..cnt {
        let o = base + i * 24;
        let no = u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
        let defined = b[o + 4];
        let typ = b[o + 6];
        let value = u64::from_le_bytes(b[o + 8..o + 16].try_into().unwrap());
        let e = strs + no;
        let z = b[e..].iter().position(|&c| c == 0).ok_or("unterminated symbol name")?;
        // latin1
        let name: String = b[e..e + z].iter().map(|&c| c as char).collect();
        ents.push(SymEnt { name, defined: defined != 0, typ, value });
    }
    Ok(ents)
}

/// (offset, type, symbol, addend)
pub fn load_rel(path: &Path) -> Result<Vec<(u64, u32, u32, i64)>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let cnt = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    let mut out = Vec::with_capacity(cnt);
    for i in 0..cnt {
        let o = 16 + i * 24;
        out.push((
            u64::from_le_bytes(b[o..o + 8].try_into().unwrap()),
            u32::from_le_bytes(b[o + 8..o + 12].try_into().unwrap()),
            u32::from_le_bytes(b[o + 12..o + 16].try_into().unwrap()),
            i64::from_le_bytes(b[o + 16..o + 24].try_into().unwrap()),
        ));
    }
    Ok(out)
}

pub fn find_code_gaps(fdes: &[Fde], text_size: u64, words: &[u32]) -> Vec<(u64, u64)> {
    let mut gaps = Vec::new();
    let mut prev = 0u64;
    for f in fdes {
        if f.start > prev {
            gaps.push((prev, f.start));
        }
        prev = prev.max(f.start + f.size);
    }
    if prev < text_size {
        gaps.push((prev, text_size));
    }
    let mut out = Vec::new();
    for (a, b) in gaps {
        let lo = (a / 4) as usize;
        let hi = ((b / 4) as usize).min(words.len());
        let seg = if lo <= hi { &words[lo..hi] } else { &words[0..0] };
        if seg.iter().any(|&w| w != 0 && w != NOP) {
            out.push((a, b));
        }
    }
    out
}

pub fn split_gap_functions(a: u64, b: u64, words: &[u32], bl_targets: &HashSet<u64>, anchors: &HashSet<u64>) -> Vec<u64> {
    let mut starts: BTreeSet<u64> = BTreeSet::new();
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
    let mut i = (a / 4) as usize;
    let end = (b / 4) as usize;
    let mut prev_term = false;
    while i < end {
        let w = words[i];
        if w == NOP || w == 0 {
            i += 1;
            continue;
        }
        if prev_term {
            starts.insert(i as u64 * 4);
        }
        prev_term = w == 0xD65F03C0 || (w & 0xFC000000) == 0x14000000 || (w & 0xFFFFFC1F) == 0xD61F0000;
        i += 1;
    }
    starts.into_iter().filter(|&s| a <= s && s < b && words[(s / 4) as usize] != 0 && words[(s / 4) as usize] != NOP).collect()
}

pub struct ModJson {
    pub text_size: u64,
    pub eh_frame_hdr: Option<(u64, u64)>,
}

pub fn load_mod_json(path: &Path) -> Result<ModJson, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let j = json::parse(&s)?;
    let text_size = j.get("text_size").and_then(|v| v.as_i128()).ok_or("text_size")? as u64;
    let eh = j.get("mod0").and_then(|m| m.get("eh_frame_hdr")).and_then(|v| v.as_arr()).and_then(|a| {
        if a.len() >= 2 {
            Some((a[0].as_i128()? as u64, a[1].as_i128()? as u64))
        } else {
            None
        }
    });
    Ok(ModJson { text_size, eh_frame_hdr: eh })
}

pub type Row = (u64, u64, String);

pub struct Stats {
    pub fdes: usize,
    pub gaps: usize,
    pub gap_functions: usize,
    pub sym_not_in: usize,
    pub rel_not_in: usize,
    pub bl_not_in: usize,
}

impl Stats {
    /// Python dict repr
    pub fn repr(&self) -> String {
        format!(
            "{{'fdes': {}, 'gaps': {}, 'gap_functions': {}, 'sym_starts_not_in_inventory': {}, 'rel_starts_not_in_inventory': {}, 'bl_targets_not_in_inventory': {}}}",
            self.fdes, self.gaps, self.gap_functions, self.sym_not_in, self.rel_not_in, self.bl_not_in
        )
    }
}

pub fn derive(img_dir: &Path, m: &str) -> Result<(Vec<Row>, Stats), String> {
    let j = load_mod_json(&img_dir.join(format!("{}.json", m)))?;
    let tsz = j.text_size;
    let img = std::fs::read(img_dir.join(format!("{}.img", m))).map_err(|e| e.to_string())?;
    let words: Vec<u32> = img[..tsz as usize].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let (h0, h1) = j.eh_frame_hdr.ok_or("no eh_frame_hdr")?;
    let mut fdes = parse_fde_table(&img, h0 as usize, h1 as usize)?;
    fdes.retain(|f| f.start < tsz);
    fdes.sort_by_key(|f| f.start);
    let mut src: BTreeMap<u64, (&'static str, Option<u64>)> = BTreeMap::new();
    for f in &fdes {
        src.insert(f.start, ("fde", Some(f.start + f.size)));
    }
    let syms = load_sym(&img_dir.join(format!("{}.sym", m)))?;
    let sym_starts: HashSet<u64> = syms.iter().filter(|s| s.defined && s.typ == 2 && 0 < s.value && s.value < tsz).map(|s| s.value).collect();
    let mut rel_starts: HashSet<u64> = HashSet::new();
    for (_off, typ, _symi, addend) in load_rel(&img_dir.join(format!("{}.rel", m)))? {
        if typ == 1027 && 0 < addend && (addend as u64) < tsz && (addend & 3) == 0 {
            rel_starts.insert(addend as u64);
        }
    }
    let mut bl: HashSet<u64> = HashSet::new();
    for (i, &w) in words.iter().enumerate() {
        let t = w & 0xFC000000;
        if t == 0x94000000 || t == 0x14000000 {
            let mut off = (w & 0x3FFFFFF) as i64;
            if off & 0x2000000 != 0 {
                off -= 0x4000000;
            }
            let tg = (i as i64 + off) * 4;
            if 0 <= tg && (tg as u64) < tsz {
                bl.insert(tg as u64);
            }
        }
    }
    let gaps = find_code_gaps(&fdes, tsz, &words);
    let anchors: HashSet<u64> = sym_starts.union(&rel_starts).copied().collect();
    for &(a, b) in &gaps {
        for s in split_gap_functions(a, b, &words, &bl, &anchors) {
            src.insert(s, ("gap", None));
        }
    }
    let starts: Vec<u64> = src.keys().copied().collect();
    let mut out: Vec<Row> = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let (kind, e) = src[&s];
        let nxt = if k + 1 < starts.len() { starts[k + 1] } else { tsz };
        let e = match e {
            Some(e) if e <= nxt => e,
            _ => nxt,
        };
        out.push((s, e, kind.to_string()));
    }
    let sset: HashSet<u64> = starts.iter().copied().collect();
    let stats = Stats {
        fdes: fdes.len(),
        gaps: gaps.len(),
        gap_functions: out.iter().filter(|o| o.2 == "gap").count(),
        sym_not_in: sym_starts.iter().filter(|s| !sset.contains(s)).count(),
        rel_not_in: rel_starts.iter().filter(|s| !sset.contains(s)).count(),
        bl_not_in: bl.iter().filter(|s| !sset.contains(s)).count(),
    };
    Ok((out, stats))
}

pub fn from_task2(path: &Path) -> Result<Vec<Row>, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut out: Vec<Row> = Vec::new();
    for ln in s.lines() {
        if ln.starts_with("rva") {
            continue;
        }
        let p: Vec<&str> = ln.split('\t').collect();
        if p.len() < 6 || !p[0].starts_with("0x") {
            continue;
        }
        let a = u64::from_str_radix(p[0].trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
        let b = u64::from_str_radix(p[1].trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
        out.push((a, b, format!("task2:{}", p[5])));
    }
    out.sort();
    Ok(out)
}

pub fn write_text(path: &Path, s: &str) -> std::io::Result<()> {
    // Python text mode on Windows: every \n becomes \r\n
    std::fs::write(path, s.replace('\n', "\r\n"))
}

pub fn write(inv_dir: &Path, m: &str, rows: &[Row]) -> std::io::Result<()> {
    std::fs::create_dir_all(inv_dir)?;
    let mut s = String::new();
    for (a, b, k) in rows {
        s.push_str(&format!("{:x}\t{:x}\t{}\n", a, b, k));
    }
    write_text(&inv_dir.join(format!("{}.tsv", m)), &s)
}

/// One row per start; the longest end wins when a start is listed twice.
pub fn load(inv_dir: &Path, m: &str) -> Result<Vec<Row>, String> {
    let p = inv_dir.join(format!("{}.tsv", m));
    let s = std::fs::read_to_string(&p).map_err(|e| format!("{}: {}", p.display(), e))?;
    let mut best: HashMap<u64, (u64, String)> = HashMap::new();
    for ln in s.lines() {
        let mut it = ln.splitn(3, '\t');
        let (a, b, k) = (it.next().ok_or("row")?, it.next().ok_or("row")?, it.next().ok_or("row")?);
        let (a, b) = (u64::from_str_radix(a, 16).map_err(|e| e.to_string())?, u64::from_str_radix(b, 16).map_err(|e| e.to_string())?);
        match best.get(&a) {
            Some((e, _)) if b <= *e => {}
            _ => {
                best.insert(a, (b, k.to_string()));
            }
        }
    }
    let mut keys: Vec<u64> = best.keys().copied().collect();
    keys.sort_unstable();
    Ok(keys.into_iter().map(|s| (s, best[&s].0, best[&s].1.clone())).collect())
}
