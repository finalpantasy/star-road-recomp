//! IL2CPP global-metadata.dat v29 parser (port of tools/il2cpp/metadata.py).
use crate::{hex, i32at, u32at};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;

pub const META_DEFAULT: &str = r"A:\AI\Recomps\smrpg-work\v101\romfs\Data\Managed\Metadata\global-metadata.dat";

pub const HEADER_SECTIONS: &[&str] = &[
    "stringLiteral", "stringLiteralData", "string", "events", "properties", "methods", "parameterDefaultValues",
    "fieldDefaultValues", "fieldAndParamDefaultData", "fieldMarshaledSizes", "parameters", "fields", "genericParameters",
    "genericParameterConstraints", "genericContainers", "nestedTypes", "interfaces", "vtableMethods", "interfaceOffsets",
    "typeDefinitions", "images", "assemblies", "fieldRefs", "referencedAssemblies", "attributeData", "attributeDataRange",
    "unresolvedVirtualCallParameterTypes", "unresolvedVirtualCallParameterRanges", "windowsRuntimeTypeNames",
    "windowsRuntimeStrings", "exportedTypeDefinitions",
];

/// (section, record size) in the order of metadata.py RECORDS.
pub const RECORD_SIZES: &[(&str, usize)] = &[
    ("events", 24),
    ("properties", 20),
    ("methods", 32),
    ("parameterDefaultValues", 12),
    ("fieldDefaultValues", 12),
    ("fieldMarshaledSizes", 12),
    ("parameters", 12),
    ("fields", 12),
    ("genericParameters", 16),
    ("genericContainers", 16),
    ("interfaceOffsets", 8),
    ("typeDefinitions", 88),
    ("images", 40),
    ("assemblies", 64),
    ("fieldRefs", 8),
    ("attributeDataRange", 8),
];
pub const SIMPLE_ARRAYS: &[&str] = &[
    "genericParameterConstraints", "nestedTypes", "interfaces", "vtableMethods", "referencedAssemblies",
    "unresolvedVirtualCallParameterTypes", "exportedTypeDefinitions",
];

#[derive(Clone, Debug)]
pub struct Method {
    pub name_index: i64,
    pub declaring_type: i64,
    pub return_type: i64,
    pub parameter_start: i64,
    pub generic_container_index: i64,
    pub token: i64,
    pub flags: i64,
    pub iflags: i64,
    pub slot: i64,
    pub parameter_count: i64,
}
#[derive(Clone, Debug)]
pub struct Param {
    pub name_index: i64,
    pub token: i64,
    pub type_index: i64,
}
#[derive(Clone, Debug)]
pub struct Field {
    pub name_index: i64,
    pub type_index: i64,
    pub token: i64,
}
#[derive(Clone, Debug)]
pub struct GenericParam {
    pub owner_index: i64,
    pub name_index: i64,
}
#[derive(Clone, Debug)]
pub struct TypeDef {
    pub name_index: i64,
    pub namespace_index: i64,
    pub byval_type_index: i64,
    pub declaring_type_index: i64,
    pub parent_index: i64,
    pub element_type_index: i64,
    pub generic_container_index: i64,
    pub flags: i64,
    pub field_start: i64,
    pub method_start: i64,
    pub event_start: i64,
    pub property_start: i64,
    pub nested_types_start: i64,
    pub interfaces_start: i64,
    pub vtable_start: i64,
    pub interface_offsets_start: i64,
    pub method_count: i64,
    pub property_count: i64,
    pub field_count: i64,
    pub event_count: i64,
    pub nested_type_count: i64,
    pub vtable_count: i64,
    pub interfaces_count: i64,
    pub interface_offsets_count: i64,
    pub bitfield: i64,
    pub token: i64,
}
#[derive(Clone, Debug)]
pub struct Image {
    pub name_index: i64,
    pub assembly_index: i64,
    pub type_start: i64,
    pub type_count: i64,
    pub token: i64,
}

pub struct Metadata {
    pub data: Vec<u8>,
    pub sha256: String,
    pub version: i32,
    pub sections: HashMap<&'static str, (usize, usize)>,
    pub counts: Vec<(String, usize)>,
    pub methods: Vec<Method>,
    pub parameters: Vec<Param>,
    pub fields: Vec<Field>,
    pub generic_params: Vec<GenericParam>,
    pub type_defs: Vec<TypeDef>,
    pub images: Vec<Image>,
    pub string_literals: Vec<(u32, u32)>,
    str_cache: RefCell<HashMap<i64, String>>,
}

fn i16at(b: &[u8], a: usize) -> i64 {
    i16::from_le_bytes(b[a..a + 2].try_into().unwrap()) as i64
}
fn u16at(b: &[u8], a: usize) -> i64 {
    u16::from_le_bytes(b[a..a + 2].try_into().unwrap()) as i64
}

impl Metadata {
    pub fn load(path: &str) -> Result<Metadata, String> {
        let d = std::fs::read(path).map_err(|e| format!("cannot read {}: {}", path, e))?;
        let sanity = u32at(&d, 0);
        let version = i32at(&d, 4);
        if sanity != 0xFAB11BAF || version != 29 {
            return Err(format!("expected metadata v29, got sanity={:#x} version={}", sanity, version));
        }
        let mut sections = HashMap::new();
        let mut pos = 8;
        for n in HEADER_SECTIONS {
            sections.insert(*n, (i32at(&d, pos) as usize, i32at(&d, pos + 4) as usize));
            pos += 8;
        }
        let mut counts = Vec::new();
        for (name, rs) in RECORD_SIZES {
            let (_off, size) = sections[name];
            if size % rs != 0 {
                return Err(format!("{}: size {:#x} not divisible by record size {}", name, size, rs));
            }
            counts.push((name.to_string(), size / rs));
        }
        for name in SIMPLE_ARRAYS {
            counts.push((name.to_string(), sections[name].1 / 4));
        }
        let (off, size) = sections["stringLiteral"];
        let string_literals: Vec<(u32, u32)> = (0..size / 8).map(|i| (u32at(&d, off + 8 * i), u32at(&d, off + 8 * i + 4))).collect();
        counts.push(("stringLiteral".to_string(), string_literals.len()));
        let rows = |name: &str, rs: usize| -> Vec<usize> {
            let (off, size) = sections[name];
            (0..size / rs).map(|i| off + i * rs).collect()
        };
        let g = |a: usize| i32at(&d, a) as i64;
        let methods = rows("methods", 32)
            .into_iter()
            .map(|a| Method {
                name_index: g(a),
                declaring_type: g(a + 4),
                return_type: g(a + 8),
                parameter_start: g(a + 12),
                generic_container_index: g(a + 16),
                token: g(a + 20),
                flags: u16at(&d, a + 24),
                iflags: u16at(&d, a + 26),
                slot: u16at(&d, a + 28),
                parameter_count: u16at(&d, a + 30),
            })
            .collect();
        let parameters = rows("parameters", 12).into_iter().map(|a| Param { name_index: g(a), token: g(a + 4), type_index: g(a + 8) }).collect();
        let fields = rows("fields", 12).into_iter().map(|a| Field { name_index: g(a), type_index: g(a + 4), token: g(a + 8) }).collect();
        let generic_params = rows("genericParameters", 16).into_iter().map(|a| GenericParam { owner_index: g(a), name_index: g(a + 4) }).collect();
        let _ = i16at;
        let type_defs = rows("typeDefinitions", 88)
            .into_iter()
            .map(|a| TypeDef {
                name_index: g(a),
                namespace_index: g(a + 4),
                byval_type_index: g(a + 8),
                declaring_type_index: g(a + 12),
                parent_index: g(a + 16),
                element_type_index: g(a + 20),
                generic_container_index: g(a + 24),
                flags: u32at(&d, a + 28) as i64,
                field_start: g(a + 32),
                method_start: g(a + 36),
                event_start: g(a + 40),
                property_start: g(a + 44),
                nested_types_start: g(a + 48),
                interfaces_start: g(a + 52),
                vtable_start: g(a + 56),
                interface_offsets_start: g(a + 60),
                method_count: u16at(&d, a + 64),
                property_count: u16at(&d, a + 66),
                field_count: u16at(&d, a + 68),
                event_count: u16at(&d, a + 70),
                nested_type_count: u16at(&d, a + 72),
                vtable_count: u16at(&d, a + 74),
                interfaces_count: u16at(&d, a + 76),
                interface_offsets_count: u16at(&d, a + 78),
                bitfield: u32at(&d, a + 80) as i64,
                token: u32at(&d, a + 84) as i64,
            })
            .collect();
        let images = rows("images", 40)
            .into_iter()
            .map(|a| Image { name_index: g(a), assembly_index: g(a + 4), type_start: g(a + 8), type_count: g(a + 12), token: g(a + 28) })
            .collect();
        Ok(Metadata {
            sha256: hex(&Sha256::digest(&d)),
            data: d,
            version,
            sections,
            counts,
            methods,
            parameters,
            fields,
            generic_params,
            type_defs,
            images,
            string_literals,
            str_cache: RefCell::new(HashMap::new()),
        })
    }

    pub fn string(&self, idx: i64) -> String {
        if let Some(s) = self.str_cache.borrow().get(&idx) {
            return s.clone();
        }
        let base = self.sections["string"].0 + idx as usize;
        let e = base + self.data[base..].iter().position(|&c| c == 0).unwrap();
        let s = String::from_utf8_lossy(&self.data[base..e]).into_owned();
        self.str_cache.borrow_mut().insert(idx, s.clone());
        s
    }

    pub fn literal(&self, i: usize) -> String {
        let (ln, di) = self.string_literals[i];
        let base = self.sections["stringLiteralData"].0 + di as usize;
        String::from_utf8_lossy(&self.data[base..base + ln as usize]).into_owned()
    }

    pub fn image_name(&self, i: usize) -> String {
        self.string(self.images[i].name_index)
    }

    pub fn type_owner_image(&self) -> Vec<i64> {
        let mut out = vec![-1i64; self.type_defs.len()];
        for (ii, im) in self.images.iter().enumerate() {
            for t in im.type_start..im.type_start + im.type_count {
                out[t as usize] = ii as i64;
            }
        }
        out
    }

    pub fn method_name(&self, i: usize) -> String {
        self.string(self.methods[i].name_index)
    }
    pub fn field_name(&self, i: usize) -> String {
        self.string(self.fields[i].name_index)
    }
}
