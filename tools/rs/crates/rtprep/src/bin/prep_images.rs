//! Prepare module images for the runtime loader (port of tools/rtprep/prep_images.py; the NSO and LZ4 readers of tools/il2cpp/nso.py
//! and lz4block.py are carried here so this tool has no dependency on the Python).
//! For each of main, sdk, subsdk0 writes into OUT (default A:\AI\Recomps\smrpg-work\build\img) <m>.img .rel .sym .json.
use rtprep::pyjson::{crlf, dumps};
use rtprep::util::*;
use serde_json::{json, Map, Value};
use std::path::Path;

fn u32at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn i64at(b: &[u8], o: usize) -> i64 {
    i64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn lz4(src: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::with_capacity(expected);
    let (n, mut i) = (src.len(), 0usize);
    while i < n {
        let token = src[i];
        i += 1;
        let mut lit = (token >> 4) as usize;
        if lit == 15 {
            loop {
                let b = src[i];
                i += 1;
                lit += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        if lit > 0 {
            out.extend_from_slice(&src[i..i + lit]);
            i += lit;
        }
        if i >= n {
            break;
        }
        let off = src[i] as usize | ((src[i + 1] as usize) << 8);
        i += 2;
        if off == 0 || off > out.len() {
            return Err(format!("bad LZ4 offset {} at src {}", off, i));
        }
        let mut mlen = (token & 15) as usize;
        if mlen == 15 {
            loop {
                let b = src[i];
                i += 1;
                mlen += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        mlen += 4;
        let start = out.len() - off;
        for k in 0..mlen {
            let v = out[start + k];
            out.push(v);
        }
    }
    if out.len() != expected {
        return Err(format!("LZ4 size mismatch: got {} expected {}", out.len(), expected));
    }
    Ok(out)
}

struct Seg {
    name: &'static str,
    mem_off: usize,
    size: usize,
}

struct Nso {
    sha: String,
    build_id: String,
    segs: Vec<Seg>,
    bss_size: usize,
    image: Vec<u8>,
    image_size: usize,
    mod0_off: usize,
    dynamic_off: usize,
    eh: (usize, usize),
    bss: (usize, usize),
    module_object: usize,
    rela: (u64, u64),
    jmprel: (u64, u64),
    symtab: u64,
    strtab: u64,
    strsz: u64,
    init_array: (u64, u64),
    fini_array: (u64, u64),
    hash_tab: u64,
    gnu_hash: u64,
    needed: Vec<String>,
}

impl Nso {
    fn open(path: &Path) -> Result<Nso, String> {
        let raw = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
        if raw.len() < 0x100 || &raw[..4] != b"NSO0" {
            return Err("not an NSO".into());
        }
        let flags = u32at(&raw, 12);
        let mut segs = Vec::new();
        let mut datas: Vec<Vec<u8>> = Vec::new();
        let mut bss_size = 0;
        for (i, name) in ["text", "rodata", "data"].into_iter().enumerate() {
            let (fo, mo, sz, extra) = (u32at(&raw, 0x10 + 0x10 * i) as usize, u32at(&raw, 0x14 + 0x10 * i) as usize, u32at(&raw, 0x18 + 0x10 * i) as usize, u32at(&raw, 0x1c + 0x10 * i) as usize);
            let csz = u32at(&raw, 0x60 + 4 * i) as usize;
            if i == 2 {
                bss_size = extra;
            }
            let blob = &raw[fo..fo + csz];
            datas.push(if flags & (1 << i) != 0 { lz4(blob, sz)? } else { blob.to_vec() });
            segs.push(Seg { name, mem_off: mo, size: sz });
        }
        let image_size = segs[2].mem_off + segs[2].size + bss_size;
        let mut image = vec![0u8; image_size];
        for (s, d) in segs.iter().zip(&datas) {
            image[s.mem_off..s.mem_off + s.size].copy_from_slice(&d[..s.size]);
        }
        let mod_off = u32at(&image, 4) as usize;
        if &image[mod_off..mod_off + 4] != b"MOD0" {
            return Err(format!("MOD0 not at {:x}", mod_off));
        }
        let r = |k: usize| i32::from_le_bytes(image[mod_off + 4 + 4 * k..mod_off + 8 + 4 * k].try_into().unwrap()) as i64;
        let at = |d: i64| (mod_off as i64 + d) as usize;
        let (dyn_off, bss, eh, module_object) = (at(r(0)), (at(r(1)), at(r(2))), (at(r(3)), at(r(4))), at(r(5)));
        let mut dt: std::collections::BTreeMap<i64, Vec<u64>> = Default::default();
        let mut a = dyn_off;
        loop {
            let (tag, val) = (i64at(&image, a), u64at(&image, a + 8));
            a += 16;
            if tag == 0 {
                break;
            }
            dt.entry(tag).or_default().push(val);
        }
        let g = |t: i64, d: u64| dt.get(&t).map(|v| v[0]).unwrap_or(d);
        let strtab = g(5, 0);
        let mut n = Nso {
            sha: sha256_hex(&raw),
            build_id: hex(&raw[0x40..0x60]),
            segs,
            bss_size,
            image,
            image_size,
            mod0_off: mod_off,
            dynamic_off: dyn_off,
            eh,
            bss,
            module_object,
            rela: (g(7, 0), g(8, 0)),
            jmprel: (g(23, 0), g(2, 0)),
            symtab: g(6, 0),
            strtab,
            strsz: g(10, 0),
            init_array: (g(25, 0), g(27, 0)),
            fini_array: (g(26, 0), g(28, 0)),
            hash_tab: g(4, 0),
            gnu_hash: g(0x6ffffef5, 0),
            needed: vec![],
        };
        n.needed = dt.get(&1).map(|v| v.iter().map(|x| n.cstr(strtab as usize + *x as usize)).collect()).unwrap_or_default();
        Ok(n)
    }

    fn cstr(&self, a: usize) -> String {
        let e = self.image[a..].iter().position(|x| *x == 0).map(|p| a + p).unwrap_or(self.image.len());
        String::from_utf8_lossy(&self.image[a..e]).into_owned()
    }

    fn sym_count(&self) -> usize {
        let im = &self.image;
        if self.hash_tab != 0 {
            return u32at(im, self.hash_tab as usize + 4) as usize;
        }
        if self.gnu_hash != 0 {
            let gh = self.gnu_hash as usize;
            let (nb, symoff, bloom_n) = (u32at(im, gh) as usize, u32at(im, gh + 4) as usize, u32at(im, gh + 8) as usize);
            let buckets = gh + 16 + 8 * bloom_n;
            let chains = buckets + 4 * nb;
            let mx = (0..nb).map(|i| u32at(im, buckets + 4 * i) as usize).max().unwrap_or(0);
            if mx < symoff {
                return symoff;
            }
            let mut i = mx - symoff;
            while u32at(im, chains + 4 * i) & 1 == 0 {
                i += 1;
            }
            return symoff + i + 1;
        }
        ((self.strtab - self.symtab) / 24) as usize
    }

    /// (name, value, size, info, shndx)
    fn dynsyms(&self) -> Vec<(String, u64, u64, u8, u16)> {
        (0..self.sym_count())
            .map(|i| {
                let o = self.symtab as usize + 24 * i;
                let nm = u32at(&self.image, o) as usize;
                let (info, shndx) = (self.image[o + 4], u16::from_le_bytes([self.image[o + 6], self.image[o + 7]]));
                (if nm != 0 { self.cstr(self.strtab as usize + nm) } else { String::new() }, u64at(&self.image, o + 8), u64at(&self.image, o + 16), info, shndx)
            })
            .collect()
    }

    fn relocs(&self) -> Vec<(u64, u32, u32, i64)> {
        let mut v = Vec::new();
        for (off, size) in [self.rela, self.jmprel] {
            if off == 0 || size == 0 {
                continue;
            }
            for i in 0..(size / 24) as usize {
                let o = off as usize + 24 * i;
                let info = u64at(&self.image, o + 8);
                v.push((u64at(&self.image, o), (info & 0xFFFF_FFFF) as u32, (info >> 32) as u32, i64at(&self.image, o + 16)));
            }
        }
        v
    }
}

fn prep(name: &str, exefs: &Path, out: &Path) -> Result<(Value, String), String> {
    let n = Nso::open(&exefs.join(name))?;
    let w = |ext: &str, d: &[u8]| write_file(&out.join(format!("{}.{}", name, ext)), d).map_err(|e| e.to_string());
    w("img", &n.image)?;
    let mut rels: Vec<(u64, u32, u32, i64)> = Vec::new();
    let mut other: Vec<(u32, u64)> = Vec::new();
    for r in n.relocs() {
        if [257, 1025, 1026, 1027].contains(&r.1) {
            rels.push(r);
        } else if let Some(e) = other.iter_mut().find(|e| e.0 == r.1) {
            e.1 += 1;
        } else {
            other.push((r.1, 1));
        }
    }
    let mut rb = b"REL0".to_vec();
    rb.extend_from_slice(&(rels.len() as u32).to_le_bytes());
    rb.extend_from_slice(&[0u8; 8]);
    for r in &rels {
        rb.extend_from_slice(&r.0.to_le_bytes());
        rb.extend_from_slice(&r.1.to_le_bytes());
        rb.extend_from_slice(&r.2.to_le_bytes());
        rb.extend_from_slice(&r.3.to_le_bytes());
    }
    w("rel", &rb)?;
    let syms = n.dynsyms();
    let mut strtab = vec![0u8];
    let mut recs = Vec::new();
    for (nm, val, sz, info, shndx) in &syms {
        let mut no = 0u32;
        if !nm.is_empty() {
            no = strtab.len() as u32;
            strtab.extend_from_slice(nm.as_bytes());
            strtab.push(0);
        }
        recs.extend_from_slice(&no.to_le_bytes());
        recs.extend_from_slice(&[if *shndx != 0 { 1 } else { 0 }, info >> 4, info & 15, 0]);
        recs.extend_from_slice(&val.to_le_bytes());
        recs.extend_from_slice(&sz.to_le_bytes());
    }
    let mut sb = b"SYM0".to_vec();
    sb.extend_from_slice(&(syms.len() as u32).to_le_bytes());
    sb.extend_from_slice(&(strtab.len() as u32).to_le_bytes());
    sb.extend_from_slice(&0u32.to_le_bytes());
    sb.extend(recs);
    sb.extend(strtab);
    w("sym", &sb)?;
    let segs: Vec<Value> = n.segs.iter().map(|s| json!({"name": s.name, "mem_off": s.mem_off, "size": s.size})).collect();
    let mut other_json = Map::new();
    for (k, v) in &other {
        other_json.insert(k.to_string(), json!(v));
    }
    let defined = syms.iter().filter(|s| s.4 != 0).count();
    let init_entries: Vec<u64> = if n.init_array.1 != 0 { (0..(n.init_array.1 / 8) as usize).map(|i| u64at(&n.image, n.init_array.0 as usize + 8 * i)).collect() } else { vec![] };
    let (text, rodata, data) = (&n.segs[0], &n.segs[1], &n.segs[2]);
    let info = json!({
        "module": name, "sha256": n.sha, "build_id": n.build_id,
        "image_size": n.image_size, "text_size": text.size,
        "rodata_off": rodata.mem_off, "rodata_size": rodata.size, "data_off": data.mem_off, "data_size": data.size,
        "bss_off": data.mem_off + data.size, "bss_size": n.bss_size,
        "segments": segs,
        "init_array": {"off": n.init_array.0, "size": n.init_array.1},
        "fini_array": {"off": n.fini_array.0, "size": n.fini_array.1},
        "dynamic_off": n.dynamic_off,
        "rela": {"off": n.rela.0, "size": n.rela.1}, "jmprel": {"off": n.jmprel.0, "size": n.jmprel.1},
        "symtab": n.symtab, "strtab": n.strtab, "strsz": n.strsz, "needed": n.needed,
        "mod0": {"off": n.mod0_off, "eh_frame_hdr": [n.eh.0, n.eh.1], "bss": [n.bss.0, n.bss.1], "module_object": n.module_object},
        "nreloc": rels.len(), "nreloc_other": other_json, "nsym": syms.len(),
        "ndefined": defined,
        "init_entries": init_entries,
    });
    w("json", crlf(&dumps(&info, Some(1), false)).as_bytes())?;
    let other_repr = format!("{{{}}}", other.iter().map(|(k, v)| format!("{}: {}", k, v)).collect::<Vec<_>>().join(", "));
    let line = format!(
        "{:<8} image={:#x} relocs={} other={} syms={} defined={} init={}",
        name,
        n.image_size,
        rels.len(),
        other_repr,
        syms.len(),
        defined,
        init_entries.len()
    );
    Ok((info, line))
}

fn main() {
    let exefs = std::env::var("SMRPG_EXEFS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| format!(r"{}\v101\exefs", WORK));
    let out = std::env::var("SMRPG_IMG").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| format!(r"{}\img", BUILD));
    let _ = std::fs::create_dir_all(&out);
    for m in ["main", "sdk", "subsdk0"] {
        match prep(m, Path::new(&exefs), Path::new(&out)) {
            Ok((_, line)) => println!("{}", line),
            Err(e) => {
                eprintln!("{}", e);
                std::process::exit(1);
            }
        }
    }
}
