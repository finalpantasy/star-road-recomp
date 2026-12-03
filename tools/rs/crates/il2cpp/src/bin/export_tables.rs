//! Port of tools/il2cpp/export_tables.py: IL2CPP metadata and registration tables as TSVs plus registrations.json.
use il2cpp::metadata::{Metadata, META_DEFAULT};
use il2cpp::model::{esc, hx, Model};
use il2cpp::pyhex;
use il2cpp::registration::{Registrations, TypeNamer};
use il2cpp::{Nso, MAIN_DEFAULT};
use serde_json::{json, Map, Value};
use std::fmt::Write as _;

const OUT_DEFAULT: &str = r"A:\AI\Recomps\smrpg-work\analysis\il2cpp";

fn write_tsv(path: &str, header: &str, rows: &[Vec<String>]) -> usize {
    let mut s = header.split(' ').collect::<Vec<_>>().join("\t");
    s.push('\n');
    for r in rows {
        s.push_str(&r.join("\t"));
        s.push('\n');
    }
    std::fs::write(path, s).unwrap_or_else(|e| {
        eprintln!("cannot write {}: {}", path, e);
        std::process::exit(1)
    });
    rows.len()
}

fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

fn fail(e: String) -> ! {
    eprintln!("{}", e);
    std::process::exit(1)
}

fn main() {
    let t0 = std::time::Instant::now();
    let outdir = std::env::args().nth(1).unwrap_or_else(|| OUT_DEFAULT.to_string());
    std::fs::create_dir_all(&outdir).unwrap();
    let nso = Nso::load(&std::env::var("SMRPG_NSO").unwrap_or_else(|_| MAIN_DEFAULT.into())).unwrap_or_else(|e| fail(e));
    let meta = Metadata::load(&std::env::var("SMRPG_META").unwrap_or_else(|_| META_DEFAULT.into())).unwrap_or_else(|e| fail(e));
    let syms = nso.dynsyms();
    let img = nso.relocated_image(&syms, 0).0;
    let reg = Registrations::new(&nso, &meta, &img).unwrap_or_else(|e| fail(e));
    let mut namer = TypeNamer::new(&reg);
    let m = Model::new(&meta, &reg).unwrap_or_else(|e| fail(e));
    let p = |f: &str| format!("{}\\{}", outdir, f);
    let mut counts: Vec<(&str, usize)> = Vec::new();

    // images
    let mut img_methods = vec![0usize; meta.images.len()];
    for mi in 0..meta.methods.len() {
        img_methods[m.type_image[m.method_type[mi]] as usize] += 1;
    }
    let mut rows = Vec::new();
    for (i, im) in meta.images.iter().enumerate() {
        let name = meta.image_name(i);
        let module = reg.module_by_name(&name);
        let ptrs: Vec<u64> = module.map(|md| md.pointers.iter().copied().filter(|&x| x != 0).collect()).unwrap_or_default();
        rows.push(vec![
            s(i), name.clone(), s(im.assembly_index), s(im.type_start), s(im.type_count), pyhex(im.token), s(img_methods[i]),
            module.map(|md| s(md.method_pointer_count)).unwrap_or_default(), s(ptrs.len()),
            ptrs.iter().min().map(|&v| hx(v)).unwrap_or_default(), ptrs.iter().max().map(|&v| hx(v)).unwrap_or_default(),
        ]);
    }
    counts.push(("images", write_tsv(&p("images.tsv"),
        "image_index name assembly_index type_start type_count token methods module_method_slots methods_with_code min_rva max_rva", &rows)));

    // types
    let mut rows = Vec::new();
    for (ti, t) in meta.type_defs.iter().enumerate() {
        let sz = reg.typedef_sizes(ti);
        let parent = if t.parent_index >= 0 { namer.type_name(t.parent_index as usize) } else { String::new() };
        let decl = if t.declaring_type_index >= 0 { s(reg.types[t.declaring_type_index as usize].data) } else { String::new() };
        let szc = |k: usize| sz.map(|a| s(a[k])).unwrap_or_default();
        rows.push(vec![
            s(ti), meta.image_name(m.type_image[ti] as usize), esc(&namer.typedef_name(ti as i64)), esc(&meta.string(t.namespace_index)),
            esc(&meta.string(t.name_index)), pyhex(t.token), pyhex(t.flags), s(t.bitfield & 1), s((t.bitfield >> 1) & 1),
            esc(&parent), decl, s(t.generic_container_index), s(t.field_start), s(t.field_count), s(t.method_start), s(t.method_count),
            szc(0), szc(1), szc(2), szc(3),
        ]);
    }
    counts.push(("types", write_tsv(&p("types.tsv"),
        "type_index image full_name namespace name token flags is_valuetype is_enum parent declaring_type generic_container field_start field_count method_start method_count instance_size native_size static_size thread_static_size", &rows)));

    // methods
    let symn = m.sym_names(&meta, &mut namer);
    let mut rows = Vec::new();
    for (mi, me) in meta.methods.iter().enumerate() {
        let ti = m.method_type[mi];
        let inv = m.method_invoker[mi];
        let inv_rva = if inv >= 0 && (inv as usize) < reg.invoker_pointers.len() { reg.invoker_pointers[inv as usize] } else { 0 };
        rows.push(vec![
            s(mi), meta.image_name(m.type_image[ti] as usize), s(ti), esc(&namer.typedef_name(ti as i64)), esc(&meta.method_name(mi)),
            esc(&namer.method_sig(mi)), esc(&namer.type_name(me.return_type as usize)), pyhex(me.token), pyhex(me.flags), pyhex(me.iflags),
            s(if me.slot != 0xFFFF { me.slot } else { -1 }), s(me.parameter_count), s(if me.generic_container_index >= 0 { 1 } else { 0 }),
            hx(m.method_ptr[mi]), s(inv), hx(inv_rva), symn[mi].clone(),
        ]);
    }
    counts.push(("methods", write_tsv(&p("methods.tsv"),
        "method_index image type_index type name signature return_type token flags iflags slot param_count is_generic_def rva invoker_index invoker_rva symbol", &rows)));

    // fields
    let mut rows = Vec::new();
    for (ti, t) in meta.type_defs.iter().enumerate() {
        let offs = reg.field_offsets(ti);
        for k in 0..t.field_count {
            let fi = (t.field_start + k) as usize;
            let f = &meta.fields[fi];
            let attrs = reg.types[f.type_index as usize].attrs;
            rows.push(vec![
                s(fi), s(ti), esc(&namer.typedef_name(ti as i64)), esc(&meta.field_name(fi)), esc(&namer.type_name(f.type_index as usize)),
                offs.as_ref().map(|o| s(o[k as usize])).unwrap_or_default(), s(if attrs & 0x10 != 0 { 1 } else { 0 }),
                s(if attrs & 0x40 != 0 { 1 } else { 0 }), pyhex(attrs as i64),
            ]);
        }
    }
    counts.push(("fields", write_tsv(&p("fields.tsv"), "field_index type_index type name field_type offset is_static is_literal attrs", &rows)));

    // strings
    let rows: Vec<Vec<String>> = (0..meta.string_literals.len()).map(|i| vec![s(i), s(meta.string_literals[i].0), esc(&meta.literal(i))]).collect();
    counts.push(("string_literals", write_tsv(&p("strings.tsv"), "index length value", &rows)));

    // generics
    let mut rows = Vec::new();
    for (i, a) in reg.generic_insts.iter().enumerate() {
        let names: Vec<String> = a.iter().map(|&x| namer.type_name(x)).collect();
        rows.push(vec![s(i), s(a.len()), esc(&names.join(","))]);
    }
    counts.push(("generic_insts", write_tsv(&p("generic_insts.tsv"), "index argc args", &rows)));

    let mut rows = Vec::new();
    for (i, &(first, ci, _mi)) in reg.generic_classes.iter().enumerate() {
        let tdi = match reg.type_addr_to_index.get(&first) {
            Some(&t) => reg.types[t].data,
            None => first,
        };
        let cidx = reg.generic_inst_addr_to_index.get(&ci).map(|&v| v as i64).unwrap_or(-1);
        let args = if cidx >= 0 {
            let names: Vec<String> = reg.generic_insts[cidx as usize].iter().map(|&x| namer.type_name(x)).collect();
            esc(&names.join(","))
        } else {
            String::new()
        };
        rows.push(vec![s(i), s(tdi), esc(&namer.typedef_name(tdi as i64)), s(cidx), args]);
    }
    counts.push(("generic_classes", write_tsv(&p("generic_classes.tsv"), "index type_def_index type class_inst class_args", &rows)));

    // generic method instances
    let mut gtab = std::collections::HashMap::new();
    for &(gi, mi, inv, adj) in &reg.generic_method_table {
        gtab.insert(gi, (mi, inv, adj));
    }
    let mut rows = Vec::new();
    for (si, &(mdi, ci, mi_)) in reg.method_specs.iter().enumerate() {
        let (mut ptr, mut inv, mut inv_rva, mut adj) = (String::new(), String::new(), String::new(), String::new());
        if let Some(&(gmi, ginv, gadj)) = gtab.get(&(si as i32)) {
            if gmi >= 0 && (gmi as usize) < reg.generic_method_pointers.len() {
                ptr = hx(reg.generic_method_pointers[gmi as usize]);
            }
            if ginv >= 0 && (ginv as usize) < reg.invoker_pointers.len() {
                inv_rva = hx(reg.invoker_pointers[ginv as usize]);
            }
            adj = s(gadj);
            inv = s(ginv);
        }
        let mut join = |x: i32| -> String {
            if x >= 0 {
                let names: Vec<String> = reg.generic_insts[x as usize].iter().map(|&a| namer.type_name(a)).collect();
                names.join(",")
            } else {
                String::new()
            }
        };
        let cargs = join(ci);
        let margs = join(mi_);
        let mname = format!("{}::{}", namer.typedef_name(m.method_type[mdi as usize] as i64), meta.method_name(mdi as usize));
        rows.push(vec![s(si), s(mdi), esc(&mname), s(ci), esc(&cargs), s(mi_), esc(&margs), ptr, inv, inv_rva, adj]);
    }
    counts.push(("generic_methods", write_tsv(&p("generic_methods.tsv"),
        "spec_index method_def_index method class_inst class_args method_inst method_args rva invoker_index invoker_rva adjustor_index", &rows)));

    let hexmap = |v: &[(&str, u64)]| -> Value {
        let mut mp = Map::new();
        for (k, x) in v {
            mp.insert(k.to_string(), Value::String(format!("{:#x}", x)));
        }
        Value::Object(mp)
    };
    let mut mc = Map::new();
    for (k, v) in &meta.counts {
        mc.insert(k.clone(), json!(v));
    }
    let mut tc = Map::new();
    for (k, v) in &counts {
        tc.insert(k.to_string(), json!(v));
    }
    let info = json!({
        "nso_sha256": nso.raw_sha256, "metadata_sha256": meta.sha256,
        "code_registration_rva": format!("{:#x}", reg.code_reg_addr), "metadata_registration_rva": format!("{:#x}", reg.meta_reg_addr),
        "code_registration": hexmap(&reg.code_reg), "metadata_registration": hexmap(&reg.meta_reg),
        "metadata_counts": Value::Object(mc), "tsv_rows": Value::Object(tc),
        "modules": reg.modules.iter().map(|md| json!({"name": md.name, "methodPointerCount": md.method_pointer_count,
            "adjustorThunkCount": md.adjustor_thunk_count, "addr": format!("{:#x}", md.addr)})).collect::<Vec<_>>(),
        "images_without_module": m.missing_module.iter().collect::<Vec<_>>(),
    });
    let mut buf = Vec::new();
    {
        use serde::Serialize;
        let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
        info.serialize(&mut ser).unwrap();
    }
    std::fs::write(p("registrations.json"), buf).unwrap();
    let mut line = String::new();
    let _ = write!(line, "done in {:.1}s", t0.elapsed().as_secs_f64());
    let cs: Vec<String> = counts.iter().map(|(k, v)| format!("'{}': {}", k, v)).collect();
    println!("{} {{{}}}", line, cs.join(", "));
}
