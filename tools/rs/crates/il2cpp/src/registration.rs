//! Il2CppCodeRegistration / Il2CppMetadataRegistration locator and tables (port of tools/il2cpp/registration.py).
use crate::metadata::Metadata;
use crate::{i32at, u32at, u64at, Nso};
use std::collections::HashMap;

pub const CODEREG_FIELDS: &[(&str, bool)] = &[
    ("reversePInvokeWrapperCount", true), ("reversePInvokeWrappers", false),
    ("genericMethodPointersCount", true), ("genericMethodPointers", false),
    ("genericAdjustorThunks", false),
    ("invokerPointersCount", true), ("invokerPointers", false),
    ("unresolvedVirtualCallCount", true), ("unresolvedVirtualCallPointers", false),
    ("interopDataCount", true), ("interopData", false),
    ("windowsRuntimeFactoryCount", true), ("windowsRuntimeFactoryTable", false),
    ("codeGenModulesCount", true), ("codeGenModules", false),
];
pub const METAREG_FIELDS: &[&str] = &[
    "genericClassesCount", "genericClasses", "genericInstsCount", "genericInsts", "genericMethodTableCount",
    "genericMethodTable", "typesCount", "types", "methodSpecsCount", "methodSpecs", "fieldOffsetsCount", "fieldOffsets",
    "typeDefinitionsSizesCount", "typeDefinitionsSizes", "metadataUsagesCount", "metadataUsages",
];
pub const CODEGEN_MODULE_FIELDS: &[&str] = &[
    "moduleName", "methodPointerCount", "methodPointers", "adjustorThunkCount", "adjustorThunks", "invokerIndices",
    "reversePInvokeWrapperCount", "reversePInvokeWrapperIndices", "rgctxRangesCount", "rgctxRanges", "rgctxsCount",
    "rgctxs", "debuggerMetadata",
];

pub fn element(t: u8) -> Option<&'static str> {
    Some(match t {
        1 => "void", 2 => "bool", 3 => "char", 4 => "sbyte", 5 => "byte", 6 => "short", 7 => "ushort", 8 => "int",
        9 => "uint", 10 => "long", 11 => "ulong", 12 => "float", 13 => "double", 14 => "string",
        22 => "TypedReference", 24 => "IntPtr", 25 => "UIntPtr", 28 => "object",
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub struct Il2Type {
    pub data: u64,
    pub attrs: u32,
    pub ty: u8,
    pub byref: bool,
    pub valuetype: bool,
    pub addr: u64,
}

pub struct Module {
    pub name: String,
    pub addr: u64,
    pub method_pointer_count: u64,
    pub adjustor_thunk_count: u64,
    pub pointers: Vec<u64>,
    pub invokers: Vec<i32>,
    pub adjustor_thunks: u64,
}

pub struct Registrations<'a> {
    pub nso: &'a Nso,
    pub meta: &'a Metadata,
    pub img: &'a [u8],
    pub code_reg_addr: usize,
    pub code_reg: Vec<(&'static str, u64)>,
    pub meta_reg_addr: usize,
    pub meta_reg: Vec<(&'static str, u64)>,
    pub types: Vec<Il2Type>,
    pub type_addr_to_index: HashMap<u64, usize>,
    pub generic_insts: Vec<Vec<usize>>,
    pub generic_inst_addr_to_index: HashMap<u64, usize>,
    pub generic_classes: Vec<(u64, u64, u64)>,
    pub method_specs: Vec<(i32, i32, i32)>,
    pub generic_method_table: Vec<(i32, i32, i32, i32)>,
    pub generic_method_pointers: Vec<u64>,
    pub invoker_pointers: Vec<u64>,
    pub reverse_pinvoke: Vec<u64>,
    pub unresolved_virtual: Vec<u64>,
    pub interop: Vec<[u64; 7]>,
    pub modules: Vec<Module>,
    pub field_offset_ptrs: Vec<u64>,
    pub typedef_size_ptrs: Vec<u64>,
}

fn find_u64(img: &[u8], v: u64, lo: usize, hi: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut p = (lo + 7) & !7;
    while p + 8 <= hi {
        if u64at(img, p) == v {
            out.push(p);
        }
        p += 8;
    }
    out
}

impl<'a> Registrations<'a> {
    pub fn get(&self, v: &[(&'static str, u64)], name: &str) -> u64 {
        v.iter().find(|(n, _)| *n == name).unwrap().1
    }
    pub fn u64(&self, a: u64) -> u64 {
        u64at(self.img, a as usize)
    }
    pub fn cstr(&self, a: usize) -> String {
        let e = a + self.img[a..].iter().position(|&c| c == 0).unwrap();
        String::from_utf8_lossy(&self.img[a..e]).into_owned()
    }
    pub fn ptr_array(&self, a: u64, n: u64) -> Vec<u64> {
        (0..n as usize).map(|i| u64at(self.img, a as usize + 8 * i)).collect()
    }
    pub fn i32_array(&self, a: u64, n: usize) -> Vec<i32> {
        (0..n).map(|i| i32at(self.img, a as usize + 4 * i)).collect()
    }

    pub fn new(nso: &'a Nso, meta: &'a Metadata, img: &'a [u8]) -> Result<Registrations<'a>, String> {
        let mut r = Registrations {
            nso, meta, img, code_reg_addr: 0, code_reg: Vec::new(), meta_reg_addr: 0, meta_reg: Vec::new(),
            types: Vec::new(), type_addr_to_index: HashMap::new(), generic_insts: Vec::new(),
            generic_inst_addr_to_index: HashMap::new(), generic_classes: Vec::new(), method_specs: Vec::new(),
            generic_method_table: Vec::new(), generic_method_pointers: Vec::new(), invoker_pointers: Vec::new(),
            reverse_pinvoke: Vec::new(), unresolved_virtual: Vec::new(), interop: Vec::new(),
            modules: Vec::new(), field_offset_ptrs: Vec::new(), typedef_size_ptrs: Vec::new(),
        };
        r.locate_code_registration()?;
        r.locate_metadata_registration()?;
        r.load_tables();
        Ok(r)
    }

    fn locate_code_registration(&mut self) -> Result<(), String> {
        let (nso, meta, img) = (self.nso, self.meta, self.img);
        let mut name = meta.image_name(0).into_bytes();
        name.push(0);
        let ro = &nso.segments[1];
        let (rlo, rhi) = (ro.mem_off as usize, (ro.mem_off + ro.size) as usize);
        let finder = memchr::memmem::Finder::new(&name);
        let mut cands = Vec::new();
        let mut i = rlo;
        while let Some(p) = finder.find(&img[i..rhi]) {
            let s = i + p;
            if img[s - 1] == 0 {
                cands.push(s);
            }
            i = s + 1;
        }
        if cands.is_empty() {
            return Err("module name string not found".into());
        }
        let d = &nso.segments[2];
        let (dlo, dhi) = (d.mem_off as usize, (d.mem_off + d.size) as usize);
        let mut found = None;
        'outer: for s in cands {
            for m in find_u64(img, s as u64, dlo, dhi) {
                for arr_slot in find_u64(img, m as u64, dlo, dhi) {
                    for reg_slot in find_u64(img, arr_slot as u64, dlo, dhi) {
                        let count = u64at(img, reg_slot - 8);
                        if (1..=128).contains(&count) {
                            found = Some((arr_slot, reg_slot, count));
                            break 'outer;
                        }
                    }
                }
            }
        }
        let (arr, reg_slot, count) = found.ok_or("CodeRegistration not located")?;
        let base = reg_slot - 8 * (CODEREG_FIELDS.len() - 1);
        self.code_reg_addr = base;
        for (i, (n, _)) in CODEREG_FIELDS.iter().enumerate() {
            self.code_reg.push((*n, u64at(img, base + 8 * i)));
        }
        if self.get(&self.code_reg, "codeGenModulesCount") != count || self.get(&self.code_reg, "codeGenModules") != arr as u64 {
            return Err("CodeRegistration layout check failed".into());
        }
        for (n, is_count) in CODEREG_FIELDS {
            let v = self.get(&self.code_reg, n);
            if *is_count {
                if v >= 1 << 24 {
                    return Err(format!("{} {}", n, v));
                }
            } else if v != 0 && nso.seg_of(v).is_none() {
                return Err(format!("{} {:#x}", n, v));
            }
        }
        Ok(())
    }

    fn locate_metadata_registration(&mut self) -> Result<(), String> {
        let (nso, img) = (self.nso, self.img);
        let n = self.meta.type_defs.len() as u64;
        let d = &nso.segments[2];
        let mut hit = None;
        for h in find_u64(img, n, d.mem_off as usize, (d.mem_off + d.size) as usize) {
            if u64at(img, h + 16) == n && nso.seg_of(u64at(img, h + 8)).is_some() && nso.seg_of(u64at(img, h + 24)).is_some() {
                hit = Some(h - 80);
                break;
            }
        }
        let hit = hit.ok_or("MetadataRegistration not located")?;
        self.meta_reg_addr = hit;
        for (i, n) in METAREG_FIELDS.iter().enumerate() {
            self.meta_reg.push((*n, u64at(img, hit + 8 * i)));
        }
        let mr = &self.meta_reg;
        if self.get(mr, "fieldOffsetsCount") != n || self.get(mr, "typeDefinitionsSizesCount") != n {
            return Err("MetadataRegistration count check failed".into());
        }
        if self.get(mr, "genericMethodTableCount") != self.get(&self.code_reg, "genericMethodPointersCount") {
            return Err("generic table/pointer count mismatch".into());
        }
        Ok(())
    }

    fn load_tables(&mut self) {
        let img = self.img;
        let cr = self.code_reg.clone();
        let mr = self.meta_reg.clone();
        let (cg, mg) = (|n: &str| self.get(&cr, n), |n: &str| self.get(&mr, n));
        let tptrs = self.ptr_array(mg("types"), mg("typesCount"));
        let types: Vec<Il2Type> = tptrs
            .iter()
            .map(|&p| {
                let data = u64at(img, p as usize);
                let bits = u32at(img, p as usize + 8);
                Il2Type { data, attrs: bits & 0xFFFF, ty: ((bits >> 16) & 0xFF) as u8, byref: (bits >> 29) & 1 != 0, valuetype: (bits >> 31) & 1 != 0, addr: p }
            })
            .collect();
        let mut t2i = HashMap::new();
        for (i, t) in types.iter().enumerate() {
            t2i.insert(t.addr, i);
        }
        let ginst_ptrs = self.ptr_array(mg("genericInsts"), mg("genericInstsCount"));
        let generic_insts: Vec<Vec<usize>> = ginst_ptrs
            .iter()
            .map(|&p| {
                let argc = u64at(img, p as usize);
                let argv = u64at(img, p as usize + 8);
                (0..argc as usize).map(|i| t2i[&u64at(img, argv as usize + 8 * i)]).collect()
            })
            .collect();
        let mut gi2i = HashMap::new();
        for (i, p) in ginst_ptrs.iter().enumerate() {
            gi2i.insert(*p, i);
        }
        let generic_classes = self
            .ptr_array(mg("genericClasses"), mg("genericClassesCount"))
            .iter()
            .map(|&p| (u64at(img, p as usize), u64at(img, p as usize + 8), u64at(img, p as usize + 16)))
            .collect();
        let ms = mg("methodSpecs") as usize;
        let method_specs = (0..mg("methodSpecsCount") as usize)
            .map(|i| (i32at(img, ms + 12 * i), i32at(img, ms + 12 * i + 4), i32at(img, ms + 12 * i + 8)))
            .collect();
        let gt = mg("genericMethodTable") as usize;
        let generic_method_table = (0..mg("genericMethodTableCount") as usize)
            .map(|i| {
                let b = gt + 16 * i;
                (i32at(img, b), i32at(img, b + 4), i32at(img, b + 8), i32at(img, b + 12))
            })
            .collect();
        let generic_method_pointers = self.ptr_array(cg("genericMethodPointers"), cg("genericMethodPointersCount"));
        let invoker_pointers = self.ptr_array(cg("invokerPointers"), cg("invokerPointersCount"));
        let reverse_pinvoke = self.ptr_array(cg("reversePInvokeWrappers"), cg("reversePInvokeWrapperCount"));
        let unresolved_virtual = self.ptr_array(cg("unresolvedVirtualCallPointers"), cg("unresolvedVirtualCallCount"));
        let io = cg("interopData") as usize;
        let interop: Vec<[u64; 7]> = (0..cg("interopDataCount") as usize)
            .map(|i| {
                let mut a = [0u64; 7];
                for (j, x) in a.iter_mut().enumerate() {
                    *x = u64at(img, io + 56 * i + 8 * j);
                }
                a
            })
            .collect();
        let mut modules = Vec::new();
        for p in self.ptr_array(cg("codeGenModules"), cg("codeGenModulesCount")) {
            let f: Vec<u64> = (0..CODEGEN_MODULE_FIELDS.len()).map(|i| u64at(img, p as usize + 8 * i)).collect();
            let n = (f[1] & 0xFFFFFFFF) as usize;
            modules.push(Module {
                name: self.cstr(f[0] as usize),
                addr: p,
                method_pointer_count: f[1] & 0xFFFFFFFF,
                adjustor_thunk_count: f[3] & 0xFFFFFFFF,
                adjustor_thunks: f[4],
                pointers: self.ptr_array(f[2], n as u64),
                invokers: if f[5] != 0 { self.i32_array(f[5], n) } else { Vec::new() },
            });
        }
        let field_offset_ptrs = self.ptr_array(mg("fieldOffsets"), mg("fieldOffsetsCount"));
        let typedef_size_ptrs = self.ptr_array(mg("typeDefinitionsSizes"), mg("typeDefinitionsSizesCount"));
        self.types = types;
        self.type_addr_to_index = t2i;
        self.generic_insts = generic_insts;
        self.generic_inst_addr_to_index = gi2i;
        self.generic_classes = generic_classes;
        self.method_specs = method_specs;
        self.generic_method_table = generic_method_table;
        self.generic_method_pointers = generic_method_pointers;
        self.invoker_pointers = invoker_pointers;
        self.reverse_pinvoke = reverse_pinvoke;
        self.unresolved_virtual = unresolved_virtual;
        self.interop = interop;
        self.modules = modules;
        self.field_offset_ptrs = field_offset_ptrs;
        self.typedef_size_ptrs = typedef_size_ptrs;
    }

    pub fn module_by_name(&self, name: &str) -> Option<&Module> {
        // Python dict keeps the last module for a duplicate name
        self.modules.iter().rev().find(|m| m.name == name)
    }

    pub fn typedef_sizes(&self, ti: usize) -> Option<[u32; 4]> {
        let p = self.typedef_size_ptrs[ti] as usize;
        if p == 0 {
            return None;
        }
        Some([u32at(self.img, p), u32at(self.img, p + 4), u32at(self.img, p + 8), u32at(self.img, p + 12)])
    }

    pub fn field_offsets(&self, ti: usize) -> Option<Vec<i32>> {
        let t = &self.meta.type_defs[ti];
        let p = self.field_offset_ptrs[ti];
        if p == 0 || t.field_count == 0 {
            return None;
        }
        Some(self.i32_array(p, t.field_count as usize))
    }
}

pub struct TypeNamer<'a> {
    pub reg: &'a Registrations<'a>,
    typedef_cache: HashMap<i64, String>,
    type_cache: HashMap<usize, String>,
}

impl<'a> TypeNamer<'a> {
    pub fn new(reg: &'a Registrations<'a>) -> Self {
        TypeNamer { reg, typedef_cache: HashMap::new(), type_cache: HashMap::new() }
    }

    pub fn typedef_name(&mut self, ti: i64) -> String {
        if let Some(r) = self.typedef_cache.get(&ti) {
            return r.clone();
        }
        let meta = self.reg.meta;
        let t = &meta.type_defs[ti as usize];
        let nm = meta.string(t.name_index);
        let r = if t.declaring_type_index >= 0 {
            let outer = self.typedef_name(self.reg.types[t.declaring_type_index as usize].data as i64);
            format!("{}/{}", outer, nm)
        } else {
            let ns = meta.string(t.namespace_index);
            if ns.is_empty() { nm } else { format!("{}.{}", ns, nm) }
        };
        self.typedef_cache.insert(ti, r.clone());
        r
    }

    pub fn type_name(&mut self, idx: usize) -> String {
        if let Some(r) = self.type_cache.get(&idx) {
            return r.clone();
        }
        self.type_cache.insert(idx, "<recursive>".to_string());
        let r = self.type_name_inner(idx);
        self.type_cache.insert(idx, r.clone());
        r
    }

    fn type_name_inner(&mut self, idx: usize) -> String {
        let reg = self.reg;
        let t = reg.types[idx].clone();
        let mut s = if let Some(e) = element(t.ty) {
            e.to_string()
        } else {
            match t.ty {
                0x11 | 0x12 => self.typedef_name(t.data as i64),
                0x13 | 0x1E => reg.meta.string(reg.meta.generic_params[t.data as usize].name_index),
                0x1D => self.type_name(reg.type_addr_to_index[&t.data]) + "[]",
                0x0F => self.type_name(reg.type_addr_to_index[&t.data]) + "*",
                0x14 => {
                    let et = reg.u64(t.data);
                    let rank = reg.img[t.data as usize + 8] as usize;
                    self.type_name(reg.type_addr_to_index[&et]) + "[" + &",".repeat(rank.saturating_sub(1)) + "]"
                }
                0x15 => {
                    let gc = t.data;
                    let first = reg.u64(gc);
                    let ci = reg.u64(gc + 8);
                    let tdi = match reg.type_addr_to_index.get(&first) {
                        Some(&ti) => reg.types[ti].data,
                        None => first,
                    };
                    let mut base = self.typedef_name(tdi as i64);
                    let args = reg.generic_insts[reg.generic_inst_addr_to_index[&ci]].clone();
                    if let Some(tick) = base.find('`') {
                        let mut end = tick + 1;
                        let b = base.as_bytes();
                        while end < b.len() && b[end].is_ascii_digit() {
                            end += 1;
                        }
                        base = format!("{}{}", &base[..tick], &base[end..]);
                    }
                    let names: Vec<String> = args.iter().map(|&a| self.type_name(a)).collect();
                    format!("{}<{}>", base, names.join(","))
                }
                0x1B => "fnptr".to_string(),
                o => format!("type{:#x}", o),
            }
        };
        if t.byref {
            s.push('&');
        }
        s
    }

    pub fn method_sig(&mut self, mi: usize) -> String {
        let meta = self.reg.meta;
        let m = &meta.methods[mi];
        let mut ps = Vec::new();
        for p in m.parameter_start..m.parameter_start + m.parameter_count {
            ps.push(self.type_name(meta.parameters[p as usize].type_index as usize));
        }
        format!("({})", ps.join(","))
    }
}
