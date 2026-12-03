#![allow(clippy::needless_range_loop, clippy::unnecessary_unwrap, clippy::unnecessary_sort_by)]
//! Port of tools/il2cpp/ghidra_export.py: C# struct layouts for the Ghidra import script (ghidra_structs.tsv).
use il2cpp::model::sanitize;
use il2cpp::registration::{Registrations, TypeNamer};
use il2cpp::{die, Loaded, OUT_DEFAULT};
use std::collections::HashMap;
use std::fmt::Write as _;

fn prim(t: u8) -> Option<&'static str> {
    Some(match t {
        1 => "void", 2 => "bool", 3 => "ushort", 4 => "sbyte", 5 => "byte", 6 => "short", 7 => "ushort", 8 => "int",
        9 => "uint", 10 => "long", 11 => "ulong", 12 => "float", 13 => "double", 24 => "long", 25 => "ulong",
        _ => return None,
    })
}

fn main() {
    let outdir = std::env::args().nth(1).unwrap_or_else(|| OUT_DEFAULT.to_string());
    let l = Loaded::load().unwrap_or_else(|e| die(e));
    let meta = &l.meta;
    let reg = Registrations::new(&l.nso, meta, &l.img).unwrap_or_else(|e| die(e));
    let mut namer = TypeNamer::new(&reg);
    let n = meta.type_defs.len();
    let base: Vec<String> = (0..n).map(|i| sanitize(&namer.typedef_name(i as i64))).collect();
    let mut cnt: HashMap<&str, usize> = HashMap::new();
    for b in &base {
        *cnt.entry(b).or_insert(0) += 1;
    }
    let names: Vec<String> = base.iter().enumerate().map(|(i, b)| if cnt[b.as_str()] == 1 { b.clone() } else { format!("{}_{}", b, i) }).collect();

    let parent_of = |ti: usize| -> Option<usize> {
        let t = &meta.type_defs[ti];
        if t.parent_index < 0 {
            return None;
        }
        let pt = &reg.types[t.parent_index as usize];
        if pt.ty == 0x12 { Some(pt.data as usize) } else { None }
    };
    let own_fields = |ti: usize| -> Vec<(i64, String, usize)> {
        let t = &meta.type_defs[ti];
        let mut out = Vec::new();
        let Some(offs) = reg.field_offsets(ti) else { return out };
        for k in 0..t.field_count {
            let fi = (t.field_start + k) as usize;
            let f = &meta.fields[fi];
            let ft = &reg.types[f.type_index as usize];
            if ft.attrs & 0x10 != 0 || ft.attrs & 0x40 != 0 {
                continue;
            }
            let off = offs[k as usize] as i64;
            if off < 0 {
                continue;
            }
            out.push((off, meta.field_name(fi), f.type_index as usize));
        }
        out
    };
    let classify_field = |tidx: usize| -> (&'static str, String) {
        let ft = &reg.types[tidx];
        if ft.byref {
            return ("ptr", String::new());
        }
        if let Some(p) = prim(ft.ty) {
            return ("prim", p.to_string());
        }
        if ft.ty == 0x11 {
            let td = &meta.type_defs[ft.data as usize];
            if (td.bitfield >> 1) & 1 != 0 {
                let u = reg.types[td.element_type_index as usize].ty;
                return ("enum", prim(u).unwrap_or("int").to_string());
            }
            return ("vt", ft.data.to_string());
        }
        if ft.ty == 0x15 && ft.valuetype {
            return ("unk", String::new());
        }
        ("ptr", String::new())
    };
    let mut rows: Vec<String> = Vec::new();
    let (mut structs, mut fields) = (0, 0);
    for (ti, t) in meta.type_defs.iter().enumerate() {
        if t.generic_container_index >= 0 {
            continue;
        }
        let Some(sz) = reg.typedef_sizes(ti) else { continue };
        let is_vt = t.bitfield & 1;
        let is_enum = (t.bitfield >> 1) & 1;
        let size = if is_vt != 0 { sz[0] as i64 - 16 } else { sz[0] as i64 };
        if size <= 0 && is_vt == 0 {
            continue;
        }
        let mut chain = Vec::new();
        let mut cur = Some(ti);
        let mut guard = 0;
        while let Some(c) = cur {
            if guard >= 64 {
                break;
            }
            chain.push(c);
            cur = if is_vt == 0 { parent_of(c) } else { None };
            guard += 1;
        }
        let mut flds = Vec::new();
        for &c in chain.iter().rev() {
            flds.extend(own_fields(c));
        }
        let mut under = String::new();
        if is_enum != 0 {
            let u = reg.types[t.element_type_index as usize].ty;
            under = prim(u).unwrap_or("int").to_string();
        }
        rows.push(format!("S\t{}\t{}\t{}\t{}\t{}\t{}", ti, names[ti], size, is_vt, is_enum, under));
        structs += 1;
        if is_enum != 0 {
            continue;
        }
        for (off, fname, tidx) in flds {
            let (kind, arg) = classify_field(tidx);
            let s = sanitize(&fname);
            let _ = &s;
            rows.push(format!("F\t{}\t{}\t{}\t{}\t{}", ti, if is_vt != 0 { off - 16 } else { off }, if s.is_empty() { "f".to_string() } else { s }, kind, arg));
            fields += 1;
        }
    }
    let mut out = rows.join("\n");
    out.push('\n');
    std::fs::write(format!("{}/ghidra_structs.tsv", outdir), out).unwrap();
    let mut probe = String::new();
    for ti in 0..n {
        if matches!(names[ti].as_str(), "UnityEngine.Vector3" | "System.String" | "UnityEngine.Quaternion") {
            let _ = write!(probe, "{}: {:?} ", names[ti], reg.typedef_sizes(ti));
        }
    }
    println!("structs {} fields {} probe sizes {}", structs, fields, probe);
}
