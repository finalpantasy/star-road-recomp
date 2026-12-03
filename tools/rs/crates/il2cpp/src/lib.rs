//! NSO0 loader (port of tools/il2cpp/nso.py + lz4block.py) and .eh_frame_hdr reader (ehframe.py).
//! Guest addresses are module-relative offsets (text at 0).
use sha2::{Digest, Sha256};

pub mod ehframe;
pub mod features;
pub mod functions;
pub mod metadata;
pub mod model;
pub mod registration;

pub const MAIN_DEFAULT: &str = r"A:\AI\Recomps\smrpg-work\v101\exefs\main";

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn u16at(b: &[u8], a: usize) -> u16 {
    u16::from_le_bytes(b[a..a + 2].try_into().unwrap())
}
pub fn u32at(b: &[u8], a: usize) -> u32 {
    u32::from_le_bytes(b[a..a + 4].try_into().unwrap())
}
pub fn i32at(b: &[u8], a: usize) -> i32 {
    i32::from_le_bytes(b[a..a + 4].try_into().unwrap())
}
pub fn u64at(b: &[u8], a: usize) -> u64 {
    u64::from_le_bytes(b[a..a + 8].try_into().unwrap())
}
pub fn i64at(b: &[u8], a: usize) -> i64 {
    i64::from_le_bytes(b[a..a + 8].try_into().unwrap())
}

/// Raw LZ4 block decoder (no frame header).
pub fn lz4_decompress(src: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    let n = src.len();
    let mut out: Vec<u8> = Vec::with_capacity(expected);
    let mut i = 0;
    let rd = |i: &mut usize| -> Result<u8, String> {
        let b = *src.get(*i).ok_or("LZ4 truncated")?;
        *i += 1;
        Ok(b)
    };
    while i < n {
        let token = rd(&mut i)?;
        let mut lit = (token >> 4) as usize;
        if lit == 15 {
            loop {
                let b = rd(&mut i)?;
                lit += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        if lit > 0 {
            let end = (i + lit).min(n);
            out.extend_from_slice(&src[i..end]);
            i += lit;
        }
        if i >= n {
            break;
        }
        let off = rd(&mut i)? as usize | ((rd(&mut i)? as usize) << 8);
        if off == 0 || off > out.len() {
            return Err(format!("bad LZ4 offset {} at src {}", off, i));
        }
        let mut mlen = (token & 15) as usize;
        if mlen == 15 {
            loop {
                let b = rd(&mut i)?;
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

pub struct Segment {
    pub name: &'static str,
    pub file_off: u32,
    pub mem_off: u32,
    pub size: u32,
    pub comp_size: u32,
    pub compressed: bool,
    pub extra: u32,
    pub data: Vec<u8>,
    pub hash_ok: Option<bool>,
}

pub struct Nso {
    pub raw_sha256: String,
    pub build_id: String,
    pub segments: Vec<Segment>,
    pub bss_size: u32,
    pub image_size: usize,
    pub image: Vec<u8>,
    pub mod0_off: usize,
    pub dynamic_off: usize,
    pub bss_start: usize,
    pub bss_end: usize,
    pub eh_frame_hdr_start: usize,
    pub eh_frame_hdr_end: usize,
    pub module_object: usize,
    pub dt: Vec<(i64, Vec<u64>)>,
    pub rela: (u64, u64, u64),
    pub jmprel: (u64, u64),
    pub symtab: u64,
    pub strtab: u64,
    pub strsz: u64,
    pub init_array: (u64, u64),
    pub fini_array: (u64, u64),
    pub hash_tab: u64,
    pub gnu_hash: u64,
    pub needed: Vec<String>,
}

pub struct Sym {
    pub name: String,
    pub value: u64,
    pub size: u64,
    pub info: u8,
    pub shndx: u16,
}

#[derive(Default, Debug)]
pub struct RelocStats {
    pub relative: u64,
    pub abs64: u64,
    pub glob_dat: u64,
    pub jump_slot: u64,
    pub undef_sym: u64,
    pub other: u64,
}

impl Nso {
    pub fn load(path: &str) -> Result<Nso, String> {
        let raw = std::fs::read(path).map_err(|e| format!("cannot read {}: {}", path, e))?;
        if raw.len() < 0x100 || &raw[0..4] != b"NSO0" {
            return Err("not an NSO".into());
        }
        let flags = u32at(&raw, 12);
        let build_id = hex(&raw[0x40..0x60]);
        let mut segments = Vec::new();
        for (i, name) in ["text", "rodata", "data"].iter().enumerate() {
            let b = 0x10 + 0x10 * i;
            let (fo, mo, sz, extra) = (u32at(&raw, b), u32at(&raw, b + 4), u32at(&raw, b + 8), u32at(&raw, b + 12));
            let csz = u32at(&raw, 0x60 + 4 * i);
            segments.push(Segment {
                name,
                file_off: fo,
                mem_off: mo,
                size: sz,
                comp_size: csz,
                compressed: flags & (1 << i) != 0,
                extra,
                data: Vec::new(),
                hash_ok: None,
            });
        }
        let bss_size = segments[2].extra;
        for (i, s) in segments.iter_mut().enumerate() {
            let blob = &raw[s.file_off as usize..(s.file_off + s.comp_size) as usize];
            s.data = if s.compressed { lz4_decompress(blob, s.size as usize)? } else { blob.to_vec() };
            if flags & (1 << (3 + i)) != 0 {
                let h = &raw[0xA0 + 0x20 * i..0xC0 + 0x20 * i];
                s.hash_ok = Some(Sha256::digest(&s.data).as_slice() == h);
            }
        }
        let image_size = (segments[2].mem_off + segments[2].size + bss_size) as usize;
        let mut image = vec![0u8; image_size];
        for s in &segments {
            image[s.mem_off as usize..(s.mem_off + s.size) as usize].copy_from_slice(&s.data);
        }
        let mut n = Nso {
            raw_sha256: hex(&Sha256::digest(&raw)),
            build_id,
            segments,
            bss_size,
            image_size,
            image,
            mod0_off: 0,
            dynamic_off: 0,
            bss_start: 0,
            bss_end: 0,
            eh_frame_hdr_start: 0,
            eh_frame_hdr_end: 0,
            module_object: 0,
            dt: Vec::new(),
            rela: (0, 0, 24),
            jmprel: (0, 0),
            symtab: 0,
            strtab: 0,
            strsz: 0,
            init_array: (0, 0),
            fini_array: (0, 0),
            hash_tab: 0,
            gnu_hash: 0,
            needed: Vec::new(),
        };
        n.parse_mod0()?;
        n.parse_dynamic();
        Ok(n)
    }

    pub fn cstr(&self, a: usize) -> String {
        let e = self.image[a..].iter().position(|&c| c == 0).map(|p| a + p).unwrap_or(self.image.len());
        String::from_utf8_lossy(&self.image[a..e]).into_owned()
    }

    fn parse_mod0(&mut self) -> Result<(), String> {
        let m = u32at(&self.image, 4) as usize;
        self.mod0_off = m;
        if &self.image[m..m + 4] != b"MOD0" {
            return Err(format!("MOD0 not at {:x}", m));
        }
        let f = |k: usize| (m as i64 + i32at(&self.image, m + 4 + 4 * k) as i64) as usize;
        self.dynamic_off = f(0);
        self.bss_start = f(1);
        self.bss_end = f(2);
        self.eh_frame_hdr_start = f(3);
        self.eh_frame_hdr_end = f(4);
        self.module_object = f(5);
        Ok(())
    }

    fn parse_dynamic(&mut self) {
        let mut a = self.dynamic_off;
        let mut dt: Vec<(i64, Vec<u64>)> = Vec::new();
        loop {
            let tag = i64at(&self.image, a);
            let val = u64at(&self.image, a + 8);
            a += 16;
            if tag == 0 {
                break;
            }
            match dt.iter_mut().find(|(t, _)| *t == tag) {
                Some((_, v)) => v.push(val),
                None => dt.push((tag, vec![val])),
            }
        }
        let g = |t: i64, d: u64| dt.iter().find(|(x, _)| *x == t).map(|(_, v)| v[0]).unwrap_or(d);
        self.rela = (g(7, 0), g(8, 0), g(9, 24));
        self.jmprel = (g(23, 0), g(2, 0));
        self.symtab = g(6, 0);
        self.strtab = g(5, 0);
        self.strsz = g(10, 0);
        self.init_array = (g(25, 0), g(27, 0));
        self.fini_array = (g(26, 0), g(28, 0));
        self.hash_tab = g(4, 0);
        self.gnu_hash = g(0x6ffffef5, 0);
        let needed: Vec<u64> = dt.iter().find(|(x, _)| *x == 1).map(|(_, v)| v.clone()).unwrap_or_default();
        self.needed = needed.iter().map(|v| self.cstr((self.strtab + v) as usize)).collect();
        self.dt = dt;
    }

    pub fn sym_count(&self) -> usize {
        let im = &self.image;
        if self.hash_tab != 0 {
            return u32at(im, self.hash_tab as usize + 4) as usize;
        }
        let gh = self.gnu_hash as usize;
        if gh != 0 {
            let nb = u32at(im, gh) as usize;
            let symoff = u32at(im, gh + 4) as usize;
            let bloom_n = u32at(im, gh + 8) as usize;
            let buckets = gh + 16 + 8 * bloom_n;
            let chains = buckets + 4 * nb;
            let mx = (0..nb).map(|k| u32at(im, buckets + 4 * k) as usize).max().unwrap_or(0);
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

    pub fn dynsyms(&self) -> Vec<Sym> {
        let n = self.sym_count();
        let im = &self.image;
        (0..n)
            .map(|i| {
                let b = self.symtab as usize + 24 * i;
                let nm = u32at(im, b) as usize;
                Sym {
                    name: if nm != 0 { self.cstr(self.strtab as usize + nm) } else { String::new() },
                    info: im[b + 4],
                    shndx: u16at(im, b + 6),
                    value: u64at(im, b + 8),
                    size: u64at(im, b + 16),
                }
            })
            .collect()
    }

    /// (offset, type, sym_index, addend) from RELA then JMPREL.
    pub fn relocs(&self) -> Vec<(u64, u32, u32, i64)> {
        let mut out = Vec::new();
        for (off, size) in [(self.rela.0, self.rela.1), (self.jmprel.0, self.jmprel.1)] {
            if off == 0 || size == 0 {
                continue;
            }
            for i in 0..(size / 24) as usize {
                let b = off as usize + 24 * i;
                let info = u64at(&self.image, b + 8);
                out.push((u64at(&self.image, b), info as u32, (info >> 32) as u32, i64at(&self.image, b + 16)));
            }
        }
        out
    }

    pub fn relocated_image(&self, syms: &[Sym], base: u64) -> (Vec<u8>, RelocStats) {
        let mut img = self.image.clone();
        let mut st = RelocStats::default();
        for (r_off, rtype, si, add) in self.relocs() {
            let put = |img: &mut Vec<u8>, v: u64| img[r_off as usize..r_off as usize + 8].copy_from_slice(&v.to_le_bytes());
            match rtype {
                1027 => {
                    put(&mut img, (add as u64).wrapping_add(base));
                    st.relative += 1;
                }
                257 | 1025 | 1026 => {
                    let s = &syms[si as usize];
                    if s.shndx != 0 {
                        put(&mut img, s.value.wrapping_add(add as u64).wrapping_add(base));
                        match rtype {
                            257 => st.abs64 += 1,
                            1025 => st.glob_dat += 1,
                            _ => st.jump_slot += 1,
                        }
                    } else {
                        st.undef_sym += 1;
                    }
                }
                _ => st.other += 1,
            }
        }
        (img, st)
    }
}

impl Nso {
    /// Segment name containing a module address, `bss`, or None (nso.py seg_of).
    pub fn seg_of(&self, addr: u64) -> Option<&'static str> {
        for s in &self.segments {
            if s.mem_off as u64 <= addr && addr < s.mem_off as u64 + s.size as u64 {
                return Some(s.name);
            }
        }
        let d = &self.segments[2];
        if d.mem_off as u64 + d.size as u64 <= addr && addr < self.image_size as u64 {
            return Some("bss");
        }
        None
    }
}

/// Python `%#x` of an integer.
pub fn pyhex(v: i64) -> String {
    if v < 0 {
        format!("-{:#x}", -(v as i128))
    } else {
        format!("{:#x}", v)
    }
}

pub const OUT_DEFAULT: &str = r"A:\AI\Recomps\smrpg-work\analysis\il2cpp";

/// NSO, metadata and the relocated image (base 0): the inputs every analysis tool starts from.
pub struct Loaded {
    pub nso: Nso,
    pub meta: metadata::Metadata,
    pub img: Vec<u8>,
}

impl Loaded {
    pub fn load() -> Result<Loaded, String> {
        let nso = Nso::load(&std::env::var("SMRPG_NSO").unwrap_or_else(|_| MAIN_DEFAULT.into()))?;
        let meta = metadata::Metadata::load(&std::env::var("SMRPG_META").unwrap_or_else(|_| metadata::META_DEFAULT.into()))?;
        let syms = nso.dynsyms();
        let img = nso.relocated_image(&syms, 0).0;
        Ok(Loaded { nso, meta, img })
    }
}

pub fn die(e: impl std::fmt::Display) -> ! {
    eprintln!("{}", e);
    std::process::exit(1)
}

#[cfg(test)]
mod tests {
    use super::lz4_decompress;

    #[test]
    fn lz4_literal_and_overlap() {
        // 4 literals, then a match of offset 4 and length 4, then 1 literal
        let src = [0x40, b'a', b'b', b'c', b'd', 4, 0, 0x10, b'z'];
        let out = lz4_decompress(&src, 9).unwrap();
        assert_eq!(&out, b"abcdabcdz");
    }
}
