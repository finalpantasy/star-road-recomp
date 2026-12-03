//! Port of tools/il2cpp/nso2elf.py: NSO image to an AArch64 ELF64 (ET_EXEC) with function symbols.
use il2cpp::Nso;
use std::fs;

const OUT_DIR: &str = r"A:\AI\Recomps\smrpg-work\analysis\il2cpp";
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

fn parse_hex(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|_| {
        eprintln!("bad hex {}", s);
        std::process::exit(1)
    })
}

fn load_names(path: &str, classes: bool) -> Vec<(u64, u64, String)> {
    let t = fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {}", path, e);
        std::process::exit(1)
    });
    let mut out = Vec::new();
    for line in t.split('\n').skip(1) {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let p: Vec<&str> = line.split('\t').collect();
        let rva = parse_hex(p[0]);
        let size: u64 = p[1].parse().unwrap();
        let name = if classes { format!("{}_{:x}", p[2], rva) } else { p[3].to_string() };
        out.push((rva, size, name));
    }
    out
}

fn pad_to(v: &mut Vec<u8>, n: usize) {
    if v.len() < n {
        v.resize(n, 0);
    }
}

#[allow(clippy::too_many_arguments)]
fn sh(name: u32, ty: u32, flags: u64, addr: u64, off: u64, size: u64, link: u32, info: u32, align: u64, ent: u64) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(name.to_le_bytes());
    b.extend(ty.to_le_bytes());
    b.extend(flags.to_le_bytes());
    b.extend(addr.to_le_bytes());
    b.extend(off.to_le_bytes());
    b.extend(size.to_le_bytes());
    b.extend(link.to_le_bytes());
    b.extend(info.to_le_bytes());
    b.extend(align.to_le_bytes());
    b.extend(ent.to_le_bytes());
    b
}

fn ph(ty: u32, flags: u32, off: u64, va: u64, filesz: u64, memsz: u64, align: u64) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(ty.to_le_bytes());
    b.extend(flags.to_le_bytes());
    b.extend(off.to_le_bytes());
    b.extend(va.to_le_bytes());
    b.extend(va.to_le_bytes());
    b.extend(filesz.to_le_bytes());
    b.extend(memsz.to_le_bytes());
    b.extend(align.to_le_bytes());
    b
}

fn build_elf(nso: &Nso, names: &mut [(u64, u64, String)], base: u64) -> Vec<u8> {
    let syms0 = nso.dynsyms();
    let (img, _) = nso.relocated_image(&syms0, base);
    let segs: [(&str, &il2cpp::Segment, u32, u64); 3] = [
        (".text", &nso.segments[0], PF_R | PF_X, 0x6),
        (".rodata", &nso.segments[1], PF_R, 0x2),
        (".data", &nso.segments[2], PF_R | PF_W, 0x3),
    ];
    let mut shstr = vec![0u8];
    let mut sh_names = std::collections::HashMap::new();
    for n in [".text", ".rodata", ".data", ".bss", ".symtab", ".strtab", ".shstrtab"] {
        sh_names.insert(n, shstr.len() as u32);
        shstr.extend(n.as_bytes());
        shstr.push(0);
    }
    let mut strtab = vec![0u8];
    let mut symtab = vec![0u8; 24];
    names.sort();
    for (rva, size, name) in names.iter() {
        symtab.extend((strtab.len() as u32).to_le_bytes());
        symtab.push(0x12);
        symtab.push(0);
        symtab.extend(1u16.to_le_bytes());
        symtab.extend((base + rva).to_le_bytes());
        symtab.extend(size.to_le_bytes());
        strtab.extend(name.as_bytes());
        strtab.push(0);
    }
    let (ehsize, phsize, shsize) = (64usize, 56usize, 64usize);
    let nph = 4usize;
    let mut off = 0x1000usize;
    let mut file_parts: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut seg_info = Vec::new();
    for (name, seg, flags, shflags) in segs.iter() {
        let data = img[seg.mem_off as usize..(seg.mem_off + seg.size) as usize].to_vec();
        seg_info.push((*name, *seg, *flags, *shflags, off, data.len()));
        let l = data.len();
        file_parts.push((off, data));
        off = (off + l + 0xFFF) & !0xFFF;
    }
    let bss_start = (nso.segments[2].mem_off + nso.segments[2].size) as usize;
    let bss_size = nso.image_size - bss_start;
    let symtab_off = off;
    off += symtab.len();
    let strtab_off = off;
    off += strtab.len();
    let shstr_off = off;
    off += shstr.len();
    off = (off + 7) & !7;
    let sh_off = off;
    let mut phs = Vec::new();
    for (name, seg, flags, _sf, foff, flen) in &seg_info {
        let memsz = if *name == ".data" { flen + bss_size } else { *flen };
        phs.extend(ph(1, *flags, *foff as u64, base + seg.mem_off as u64, *flen as u64, memsz as u64, 0x1000));
    }
    phs.extend(ph(0x6474E551, PF_R | PF_W, 0, 0, 0, 0, 16));
    let mut shs = vec![0u8; 64];
    for (name, seg, _f, sflags, foff, flen) in &seg_info {
        shs.extend(sh(sh_names[name], 1, *sflags, base + seg.mem_off as u64, *foff as u64, *flen as u64, 0, 0, 0x10, 0));
    }
    shs.extend(sh(sh_names[".bss"], 8, 0x3, base + bss_start as u64, off as u64, bss_size as u64, 0, 0, 0x10, 0));
    shs.extend(sh(sh_names[".symtab"], 2, 0, 0, symtab_off as u64, symtab.len() as u64, 6, 1, 8, 24));
    shs.extend(sh(sh_names[".strtab"], 3, 0, 0, strtab_off as u64, strtab.len() as u64, 0, 0, 1, 0));
    shs.extend(sh(sh_names[".shstrtab"], 3, 0, 0, shstr_off as u64, shstr.len() as u64, 0, 0, 1, 0));
    let mut eh = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0];
    eh.extend([0u8; 8]);
    eh.extend(2u16.to_le_bytes());
    eh.extend(183u16.to_le_bytes());
    eh.extend(1u32.to_le_bytes());
    eh.extend(base.to_le_bytes());
    eh.extend((ehsize as u64).to_le_bytes());
    eh.extend((sh_off as u64).to_le_bytes());
    eh.extend(0u32.to_le_bytes());
    for v in [ehsize, phsize, nph, shsize, shs.len() / 64, 7] {
        eh.extend((v as u16).to_le_bytes());
    }
    let mut out = eh;
    out.extend(phs);
    pad_to(&mut out, 0x1000);
    for (foff, data) in file_parts {
        pad_to(&mut out, foff);
        out.extend(data);
    }
    pad_to(&mut out, symtab_off);
    out.extend(&symtab);
    out.extend(&strtab);
    out.extend(&shstr);
    pad_to(&mut out, sh_off);
    out.extend(shs);
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| format!("{}\\main_v101.elf", OUT_DIR));
    let base = args.get(2).map(|s| parse_hex(s)).unwrap_or(0x7100000000);
    let nso_path = std::env::var("SMRPG_NSO").unwrap_or_else(|_| il2cpp::MAIN_DEFAULT.to_string());
    let dir = std::env::var("SMRPG_IL2CPP_DIR").unwrap_or_else(|_| OUT_DIR.to_string());
    let nso = Nso::load(&nso_path).unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(1)
    });
    let mut names = load_names(&format!("{}\\ghidra_names.tsv", dir), false);
    names.extend(load_names(&format!("{}\\ghidra_classes.tsv", dir), true));
    let elf = build_elf(&nso, &mut names, base);
    fs::write(&out, &elf).unwrap_or_else(|e| {
        eprintln!("cannot write {}: {}", out, e);
        std::process::exit(1)
    });
    println!("wrote {} {} bytes, {} symbols, base {:#x}", out, elf.len(), names.len(), base);
}
