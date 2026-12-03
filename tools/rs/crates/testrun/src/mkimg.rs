//! tests/rthard/mkimg.py: turn an AArch64 ELF shared object into the runtime's module files (task-14 test bed).
use rtprep::pyjson::dumps;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn i64le(b: &[u8], o: usize) -> i64 {
    i64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn cstr(b: &[u8], o: usize) -> Result<String, String> {
    let e = b[o..].iter().position(|x| *x == 0).ok_or("unterminated string")?;
    Ok(String::from_utf8_lossy(&b[o..o + e]).into_owned())
}

pub struct Info {
    pub image_size: usize,
    pub text_size: usize,
    pub functions: usize,
    pub eh: (u64, u64),
}

const DT_RELA: i64 = 7;
const DT_RELASZ: i64 = 8;
const DT_JMPREL: i64 = 23;
const DT_PLTRELSZ: i64 = 2;
const DT_SYMTAB: i64 = 6;
const DT_STRTAB: i64 = 5;
const DT_STRSZ: i64 = 10;
const DT_INIT_ARRAY: i64 = 25;
const DT_INIT_ARRAYSZ: i64 = 27;
const DT_FINI_ARRAY: i64 = 26;
const DT_FINI_ARRAYSZ: i64 = 28;

pub fn make(src: &Path, out: &Path, name: &str) -> Result<Info, String> {
    let b = std::fs::read(src).map_err(|e| e.to_string())?;
    if b.len() < 64 || &b[..4] != b"\x7fELF" || b[4] != 2 {
        return Err("not ELF64".into());
    }
    let e_phoff = u64le(&b, 0x20) as usize;
    let e_shoff = u64le(&b, 0x28) as usize;
    let (e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx) = (u16le(&b, 0x36) as usize, u16le(&b, 0x38) as usize, u16le(&b, 0x3A) as usize, u16le(&b, 0x3C) as usize, u16le(&b, 0x3E) as usize);
    // program headers: type, flags, offset, vaddr, filesz, memsz
    let ph_full: Vec<(u32, u32, u64, u64, u64, u64)> = (0..e_phnum)
        .map(|i| {
            let o = e_phoff + i * e_phentsize;
            (u32le(&b, o), u32le(&b, o + 4), u64le(&b, o + 8), u64le(&b, o + 16), u64le(&b, o + 32), u64le(&b, o + 40))
        })
        .collect();
    let loads: Vec<_> = ph_full.iter().filter(|p| p.0 == 1).collect();
    let size = loads.iter().map(|p| p.3 + p.5).max().unwrap_or(0);
    let size = ((size + 0xFFF) & !0xFFF) as usize;
    let mut img = vec![0u8; size];
    let mut text_end = 0u64;
    for &&(_, flags, off, va, fsz, _msz) in &loads {
        img[va as usize..(va + fsz) as usize].copy_from_slice(&b[off as usize..(off + fsz) as usize]);
        if flags & 1 != 0 {
            text_end = text_end.max(va + fsz);
        }
    }
    text_end = (text_end + 3) & !3;
    let mut dyn_: BTreeMap<i64, u64> = BTreeMap::new();
    for p in &ph_full {
        if p.0 == 2 {
            let mut i = 0;
            while i < p.4 as usize {
                let tag = i64le(&b, p.2 as usize + i);
                let val = u64le(&b, p.2 as usize + i + 8);
                if tag == 0 {
                    break;
                }
                dyn_.insert(tag, val);
                i += 16;
            }
        }
    }
    let eh = ph_full.iter().find(|p| p.0 == 0x6474E550);
    let (eh0, eh1) = eh.map(|p| (p.3, p.3 + p.5)).unwrap_or((0, 0));
    // section headers: name, type, flags, addr, offset, size, link, info, addralign, entsize
    let shs: Vec<(u32, u32, u64, u64, usize, usize, u32)> = (0..e_shnum)
        .map(|i| {
            let o = e_shoff + i * e_shentsize;
            (u32le(&b, o), u32le(&b, o + 4), u64le(&b, o + 8), u64le(&b, o + 16), u64le(&b, o + 24) as usize, u64le(&b, o + 32) as usize, u32le(&b, o + 40))
        })
        .collect();
    let mut funcs: Vec<(u64, u64, String)> = Vec::new();
    for sh in &shs {
        if sh.1 == 2 {
            let strs = &shs[sh.6 as usize];
            for i in 0..sh.5 / 24 {
                let o = sh.4 + i * 24;
                let st_name = u32le(&b, o) as usize;
                let st_info = b[o + 4];
                let st_shndx = u16le(&b, o + 6);
                let st_value = u64le(&b, o + 8);
                let st_size = u64le(&b, o + 16);
                if st_info & 0xF == 2 && st_shndx != 0 && st_size != 0 {
                    funcs.push((st_value, st_value + st_size, cstr(&b, strs.4 + st_name)?));
                }
            }
        }
    }
    let shstr = &shs[e_shstrndx];
    for sh in &shs {
        let nm = cstr(&b, shstr.4 + sh.0 as usize)?;
        if nm == ".plt" {
            let mut a = sh.3 + 32;
            while a < sh.3 + sh.5 as u64 {
                funcs.push((a, a + 16, "plt".into()));
                a += 16;
            }
        }
    }
    funcs.sort();
    funcs.dedup();
    let need = |k: i64| dyn_.get(&k).copied().ok_or_else(|| format!("KeyError: {}", k));
    let (symtab, strtab, strsz) = (need(DT_SYMTAB)? as usize, need(DT_STRTAB)? as usize, need(DT_STRSZ)? as usize);
    let nsym = if strtab > symtab { (strtab - symtab) / 24 } else { 0 };
    let mut sb = b"SYM0".to_vec();
    sb.extend_from_slice(&(nsym as u32).to_le_bytes());
    sb.extend_from_slice(&(strsz as u32).to_le_bytes());
    sb.extend_from_slice(&0u32.to_le_bytes());
    for i in 0..nsym {
        let o = symtab + i * 24;
        let st_name = u32le(&img, o);
        let st_info = img[o + 4];
        let st_shndx = u16le(&img, o + 6);
        let st_value = u64le(&img, o + 8);
        let st_size = u64le(&img, o + 16);
        sb.extend_from_slice(&st_name.to_le_bytes());
        sb.extend_from_slice(&[if st_shndx != 0 { 1 } else { 0 }, st_info >> 4, st_info & 0xF, 0]);
        sb.extend_from_slice(&st_value.to_le_bytes());
        sb.extend_from_slice(&st_size.to_le_bytes());
    }
    sb.extend_from_slice(&img[strtab..strtab + strsz]);
    let mut rels: Vec<(u64, u32, u32, i64)> = Vec::new();
    for (a, n) in [(DT_RELA, DT_RELASZ), (DT_JMPREL, DT_PLTRELSZ)] {
        if let Some(&base) = dyn_.get(&a) {
            let total = need(n)? as usize;
            let mut i = 0;
            while i < total {
                let o = base as usize + i;
                let off = u64le(&img, o);
                let info = u64le(&img, o + 8);
                let add = i64le(&img, o + 16);
                rels.push((off, (info & 0xFFFF_FFFF) as u32, (info >> 32) as u32, add));
                i += 24;
            }
        }
    }
    let mut rb = b"REL0".to_vec();
    rb.extend_from_slice(&(rels.len() as u32).to_le_bytes());
    rb.extend_from_slice(&0u32.to_le_bytes());
    rb.extend_from_slice(&0u32.to_le_bytes());
    for (off, typ, sym, add) in &rels {
        rb.extend_from_slice(&off.to_le_bytes());
        rb.extend_from_slice(&typ.to_le_bytes());
        rb.extend_from_slice(&sym.to_le_bytes());
        rb.extend_from_slice(&add.to_le_bytes());
    }
    // Horizon module header: b +8 ; MOD0 offset 8, then the MOD0 record
    img[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    img[4..8].copy_from_slice(&8u32.to_le_bytes());
    img[8..12].copy_from_slice(b"MOD0");
    let words: [i32; 6] = [0, 0, 0, (eh0 as i64 - 8) as i32, (eh1 as i64 - 8) as i32, 0];
    for (i, w) in words.iter().enumerate() {
        img[12 + i * 4..16 + i * 4].copy_from_slice(&w.to_le_bytes());
    }
    let g = |k: i64| dyn_.get(&k).copied().unwrap_or(0);
    let js: Value = json!({
        "module": name, "image_size": size, "text_size": text_end, "rodata_off": 0, "rodata_size": 0, "data_off": 0, "data_size": 0,
        "init_array": {"off": g(DT_INIT_ARRAY), "size": g(DT_INIT_ARRAYSZ)},
        "fini_array": {"off": g(DT_FINI_ARRAY), "size": g(DT_FINI_ARRAYSZ)},
        "mod0": {"off": 8, "eh_frame_hdr": [eh0, eh1]},
        "functions": funcs.iter().map(|(s, e, n)| json!([s, e, n])).collect::<Vec<_>>(),
    });
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let w = |ext: &str, d: &[u8]| std::fs::write(out.join(format!("{}.{}", name, ext)), d).map_err(|e| e.to_string());
    w("img", &img)?;
    w("sym", &sb)?;
    w("rel", &rb)?;
    // json.dump(js, open(..., "w"), indent=1): CRLF on Windows
    w("json", rtprep::pyjson::crlf(&dumps(&js, Some(1), false)).as_bytes())?;
    Ok(Info { image_size: size, text_size: text_end as usize, functions: funcs.len(), eh: (eh0, eh1) })
}

pub fn cli(args: &[String]) -> i32 {
    if args.len() < 3 {
        eprintln!("usage: testrun mkimg <in.so> <outdir> <module name>");
        return 2;
    }
    match make(Path::new(&args[0]), Path::new(&args[1]), &args[2]) {
        Ok(j) => {
            println!("{}: image {:#x} text {:#x} functions {} eh_frame_hdr [{}, {}]", args[2], j.image_size, j.text_size, j.functions, j.eh.0, j.eh.1);
            0
        }
        Err(e) => {
            eprintln!("{}", e);
            1
        }
    }
}
