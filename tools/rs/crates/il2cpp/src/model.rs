//! Method table model shared by export_tables, classify and friends (port of export_tables.Model).
use crate::metadata::Metadata;
use crate::registration::{Registrations, TypeNamer};
use std::collections::{BTreeSet, HashMap};

pub struct Model {
    pub type_image: Vec<i64>,
    pub method_type: Vec<usize>,
    pub method_ptr: Vec<u64>,
    pub method_invoker: Vec<i64>,
    pub missing_module: BTreeSet<String>,
}

pub fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$' { c } else { '_' }).collect()
}

pub fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

pub fn hx(v: u64) -> String {
    if v == 0 { String::new() } else { format!("{:#x}", v) }
}

impl Model {
    pub fn new(meta: &Metadata, reg: &Registrations) -> Result<Model, String> {
        let type_image = meta.type_owner_image();
        let mut method_type: Vec<Option<usize>> = vec![None; meta.methods.len()];
        for (ti, t) in meta.type_defs.iter().enumerate() {
            for mi in t.method_start..t.method_start + t.method_count {
                method_type[mi as usize] = Some(ti);
            }
        }
        let method_type: Vec<usize> = method_type.into_iter().map(|x| x.ok_or("method without a type")).collect::<Result<_, _>>()?;
        let mut method_ptr = vec![0u64; meta.methods.len()];
        let mut method_invoker = vec![-1i64; meta.methods.len()];
        let mut missing = BTreeSet::new();
        for (mi, m) in meta.methods.iter().enumerate() {
            let ii = type_image[method_type[mi]];
            let name = meta.image_name(ii as usize);
            let Some(module) = reg.module_by_name(&name) else {
                missing.insert(name);
                continue;
            };
            let rid = (m.token & 0xFFFFFF) as usize;
            if rid == 0 {
                continue;
            }
            let k = rid - 1;
            if k as u64 >= module.method_pointer_count {
                return Err(format!("method {} rid {} out of range in {}", mi, rid, name));
            }
            method_ptr[mi] = module.pointers[k];
            method_invoker[mi] = if module.invokers.is_empty() { -1 } else { module.invokers[k] as i64 };
        }
        Ok(Model { type_image, method_type, method_ptr, method_invoker, missing_module: missing })
    }

    /// Unique sanitized symbol per method: Ns.Type$$Method (suffix _<idx> on collisions).
    pub fn sym_names(&self, meta: &Metadata, namer: &mut TypeNamer) -> Vec<String> {
        let base: Vec<String> = (0..meta.methods.len())
            .map(|mi| format!("{}$${}", sanitize(&namer.typedef_name(self.method_type[mi] as i64)), sanitize(&meta.method_name(mi))))
            .collect();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for b in &base {
            *seen.entry(b).or_insert(0) += 1;
        }
        base.iter().enumerate().map(|(mi, b)| if seen[b.as_str()] == 1 { b.clone() } else { format!("{}_{}", b, mi) }).collect()
    }

    pub fn method_full_name(&self, meta: &Metadata, namer: &mut TypeNamer, mi: usize) -> String {
        format!("{}::{}{}", namer.typedef_name(self.method_type[mi] as i64), meta.method_name(mi), namer.method_sig(mi))
    }
}
