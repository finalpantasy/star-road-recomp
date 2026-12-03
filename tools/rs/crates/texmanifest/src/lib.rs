//! Minimal read-only UnityFS bundle and SerializedFile (metadata, type tree) reader: a port of
//! tools/survey/unityfs.py (D-015). Our own code.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

/// LZ4 block decoder (the survey `lz4_block`): the raw block format, no frame header.
pub fn lz4_block(src: &[u8], out_size: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(out_size);
    let n = src.len();
    let mut i = 0;
    while i < n {
        let t = src[i];
        i += 1;
        let mut lit = (t >> 4) as usize;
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
        out.extend_from_slice(&src[i..(i + lit).min(n)]);
        i += lit;
        if i >= n {
            break;
        }
        let off = src[i] as usize | ((src[i + 1] as usize) << 8);
        i += 2;
        let mut ml = (t & 15) as usize;
        if ml == 15 {
            loop {
                let b = src[i];
                i += 1;
                ml += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        ml += 4;
        let s = out.len() - off;
        if off >= ml {
            out.extend_from_within(s..s + ml);
        } else {
            for k in 0..ml {
                let v = out[s + k];
                out.push(v);
            }
        }
    }
    out
}

pub struct R<'a> {
    pub b: &'a [u8],
    pub p: usize,
    pub be: bool,
}

impl<'a> R<'a> {
    pub fn new(b: &'a [u8], be: bool) -> Self {
        R { b, p: 0, be }
    }
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut a = [0u8; N];
        a.copy_from_slice(&self.b[self.p..self.p + N]);
        self.p += N;
        if self.be {
            a.reverse();
        }
        a
    }
    pub fn u8(&mut self) -> u8 {
        let v = self.b[self.p];
        self.p += 1;
        v
    }
    pub fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take::<2>())
    }
    pub fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take::<4>())
    }
    pub fn i32(&mut self) -> i32 {
        i32::from_le_bytes(self.take::<4>())
    }
    pub fn i64(&mut self) -> i64 {
        i64::from_le_bytes(self.take::<8>())
    }
    pub fn cstr(&mut self) -> String {
        let e = self.b[self.p..].iter().position(|&c| c == 0).expect("cstr") + self.p;
        let v = String::from_utf8_lossy(&self.b[self.p..e]).into_owned();
        self.p = e + 1;
        v
    }
    pub fn align(&mut self, n: usize) {
        self.p = self.p.div_ceil(n) * n;
    }
    pub fn raw(&mut self, n: usize) -> &'a [u8] {
        let v = &self.b[self.p..self.p + n];
        self.p += n;
        v
    }
}

pub struct Bundle {
    f: File,
    pub version: u32,
    pub blocks: Vec<(u32, u32, u16)>,
    /// (name, offset, size, flags)
    pub nodes: Vec<(String, i64, i64, u32)>,
    boff: Vec<(u64, u64)>,
    cache: HashMap<usize, Vec<u8>>,
}

fn dec(b: Vec<u8>, usz: usize, ct: u32) -> Vec<u8> {
    match ct {
        0 => b,
        2 | 3 => lz4_block(&b, usz),
        _ => panic!("NotImplementedError: compression {}", ct),
    }
}

impl Bundle {
    pub fn open(path: &str) -> Bundle {
        let mut f = File::open(path).unwrap_or_else(|e| panic!("cannot open {}: {}", path, e));
        let mut h = vec![0u8; 0x200];
        let got = f.read(&mut h).unwrap();
        h.truncate(got);
        let mut r = R::new(&h, true);
        assert_eq!(r.cstr(), "UnityFS");
        let version = r.u32();
        let _player = r.cstr();
        let _engine = r.cstr();
        let _size = r.i64();
        let csz = r.u32() as usize;
        let usz = r.u32() as usize;
        let flags = r.u32();
        let mut hdr_end = r.p as u64;
        if version >= 7 {
            hdr_end = hdr_end.div_ceil(16) * 16;
        }
        let comp_type = flags & 0x3f;
        let mut bi = vec![0u8; csz];
        let data_start;
        if flags & 0x80 != 0 {
            let end = f.seek(SeekFrom::End(0)).unwrap();
            f.seek(SeekFrom::Start(end - csz as u64)).unwrap();
            f.read_exact(&mut bi).unwrap();
            data_start = hdr_end;
        } else {
            f.seek(SeekFrom::Start(hdr_end)).unwrap();
            f.read_exact(&mut bi).unwrap();
            let mut ds = hdr_end + csz as u64;
            if flags & 0x200 != 0 {
                ds = ds.div_ceil(16) * 16;
            }
            data_start = ds;
        }
        let bi = dec(bi, usz, comp_type);
        let mut q = R::new(&bi, true);
        q.p = 16;
        let mut blocks = Vec::new();
        for _ in 0..q.i32() {
            let (a, b, c) = (q.u32(), q.u32(), q.u16());
            blocks.push((a, b, c));
        }
        let mut nodes = Vec::new();
        for _ in 0..q.i32() {
            let o = q.i64();
            let sz = q.i64();
            let fl = q.u32();
            let nm = q.cstr();
            nodes.push((nm, o, sz, fl));
        }
        let mut boff = Vec::new();
        let (mut co, mut uo) = (data_start, 0u64);
        for &(u, c, _f) in &blocks {
            boff.push((uo, co));
            uo += u as u64;
            co += c as u64;
        }
        Bundle { f, version, blocks, nodes, boff, cache: HashMap::new() }
    }

    fn block(&mut self, i: usize) -> &Vec<u8> {
        if !self.cache.contains_key(&i) {
            let (u, c, fl) = self.blocks[i];
            self.f.seek(SeekFrom::Start(self.boff[i].1)).unwrap();
            let mut raw = vec![0u8; c as usize];
            let got = self.f.read(&mut raw).unwrap();
            raw.truncate(got);
            let d = dec(raw, u as usize, (fl & 0x3f) as u32);
            self.cache.insert(i, d);
        }
        &self.cache[&i]
    }

    pub fn read(&mut self, off: i64, size: i64) -> Vec<u8> {
        let mut out = Vec::new();
        let mut pos = off;
        let end = off + size;
        for i in 0..self.blocks.len() {
            let bs = self.boff[i].0 as i64;
            let be = bs + self.blocks[i].0 as i64;
            if be <= pos || bs >= end {
                continue;
            }
            let blk = self.block(i);
            let lo = (pos.max(bs) - bs) as usize;
            let hi = ((end.min(be) - bs) as usize).min(blk.len());
            if lo < hi {
                out.extend_from_slice(&blk[lo..hi]);
            }
            pos = end.min(be);
        }
        out
    }
}

pub const COMMON_STRINGS: &str = "AABB\0AnimationClip\0AnimationCurve\0AnimationState\0Array\0Base\0BitField\0bitset\0bool\0char\0ColorRGBA\0\
Component\0data\0deque\0double\0dynamic_array\0FastPropertyName\0first\0float\0Font\0GameObject\0Generic Mono\0\
GradientNEW\0GUID\0GUIStyle\0int\0list\0long long\0map\0Matrix4x4f\0MdFour\0MonoBehaviour\0MonoScript\0\
m_ByteSize\0m_Curve\0m_EditorClassIdentifier\0m_EditorHideFlags\0m_Enabled\0m_ExtensionPtr\0m_GameObject\0\
m_Index\0m_IsArray\0m_IsStatic\0m_MetaFlag\0m_Name\0m_ObjectHideFlags\0m_PrefabInternal\0m_PrefabParentObject\0\
m_Script\0m_StaticEditorFlags\0m_Type\0m_Version\0Object\0pair\0PPtr<Component>\0PPtr<GameObject>\0\
PPtr<Material>\0PPtr<MonoBehaviour>\0PPtr<MonoScript>\0PPtr<Object>\0PPtr<Prefab>\0PPtr<Sprite>\0\
PPtr<TextAsset>\0PPtr<Texture>\0PPtr<Texture2D>\0PPtr<Transform>\0Prefab\0Quaternionf\0Rectf\0RectInt\0\
RectOffset\0second\0set\0short\0size\0SInt16\0SInt32\0SInt64\0SInt8\0staticvector\0string\0TextAsset\0\
TextMesh\0Texture\0Texture2D\0Transform\0TypelessData\0UInt16\0UInt32\0UInt64\0UInt8\0unsigned int\0\
unsigned long long\0unsigned short\0vector\0Vector2f\0Vector3f\0Vector4f\0m_ScriptingClassIdentifier\0\
Gradient\0Type*\0int2_storage\0int3_storage\0BoundsInt\0m_CorrespondingSourceObject\0m_PrefabInstance\0\
m_PrefabAsset\0FileSize\0Hash128\0RenderingLayerMask\0";

fn common() -> HashMap<u32, &'static str> {
    let mut m = HashMap::new();
    let mut off = 0u32;
    let parts: Vec<&str> = COMMON_STRINGS.split('\0').collect();
    for t in &parts[..parts.len() - 1] {
        m.insert(off, *t);
        off += t.len() as u32 + 1;
    }
    m
}

/// (level, type, name, byte size, is array, meta flags)
pub type Node = (u8, String, String, i32, u8, i32);

pub struct TypeEntry {
    pub class_id: i32,
    pub tree: Option<Vec<Node>>,
}

pub struct Object {
    pub path_id: i64,
    pub byte_offset: i64,
    pub byte_size: u32,
    pub class_id: i32,
    pub type_index: i32,
}

pub struct Serialized {
    pub version: u32,
    pub data_offset: i64,
    pub types: Vec<TypeEntry>,
    pub objects: Vec<Object>,
}

impl Serialized {
    pub fn parse(data: &[u8]) -> Serialized {
        let mut r = R::new(data, true);
        let _meta_size = r.u32();
        let _file_size = r.u32();
        let version = r.u32();
        let mut data_offset = r.u32() as i64;
        let big = r.u8();
        r.raw(3);
        if version >= 22 {
            let _ms = r.u32();
            let _fs = r.i64();
            data_offset = r.i64();
            r.i64();
        }
        r.be = big != 0;
        let _unity = r.cstr();
        r.be = false;
        let _platform = r.u32();
        let has_tree = r.u8() != 0;
        let cm = common();
        let mut types = Vec::new();
        let ntypes = r.u32();
        for _ in 0..ntypes {
            let cid = r.i32();
            let _stripped = r.u8();
            let _sidx = r.u16();
            if cid == 114 {
                r.raw(16);
            }
            r.raw(16);
            let mut tree = None;
            if has_tree {
                let n = r.u32() as usize;
                let sbs = r.u32() as usize;
                let nsz = if version >= 19 { 32 } else { 24 };
                let nb = r.raw(n * nsz);
                let sb = r.raw(sbs);
                let st = |off: u32| -> String {
                    if off & 0x80000000 != 0 {
                        return cm.get(&(off & 0x7fffffff)).map(|s| s.to_string()).unwrap_or_else(|| format!("?{}", off & 0x7fffffff));
                    }
                    let o = off as usize;
                    let e = sb[o..].iter().position(|&c| c == 0).expect("string table") + o;
                    String::from_utf8(sb[o..e].to_vec()).expect("utf8")
                };
                let mut nodes = Vec::new();
                for k in 0..n {
                    let b = &nb[k * nsz..];
                    let lvl = b[2];
                    let arr = b[3];
                    let to = u32::from_le_bytes(b[4..8].try_into().unwrap());
                    let no = u32::from_le_bytes(b[8..12].try_into().unwrap());
                    let bsz = i32::from_le_bytes(b[12..16].try_into().unwrap());
                    let meta = i32::from_le_bytes(b[20..24].try_into().unwrap());
                    nodes.push((lvl, st(to), st(no), bsz, arr, meta));
                }
                tree = Some(nodes);
                if version >= 21 {
                    let dn = r.u32() as usize;
                    r.raw(4 * dn);
                }
            }
            types.push(TypeEntry { class_id: cid, tree });
        }
        let nobj = r.u32();
        let mut objects = Vec::new();
        for _ in 0..nobj {
            r.align(4);
            let pid = r.i64();
            let bo = if version >= 22 { r.i64() } else { r.u32() as i64 };
            let bs = r.u32();
            let ti = r.i32();
            objects.push(Object { path_id: pid, byte_offset: bo, byte_size: bs, class_id: types[ti as usize].class_id, type_index: ti });
        }
        Serialized { version, data_offset, types, objects }
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Dict(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, k: &str) -> Option<&Value> {
        if let Value::Dict(d) = self {
            d.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v)
        } else {
            None
        }
    }
    /// Python `str(x)` for the scalar kinds the manifests print.
    pub fn py_str(&self) -> String {
        match self {
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format!("{:?}", f),
            Value::Bool(b) => (if *b { "True" } else { "False" }).to_string(),
            Value::Str(s) => s.clone(),
            other => panic!("py_str of {:?}", other),
        }
    }
    pub fn int(&self) -> i128 {
        match self {
            Value::Int(i) => *i,
            Value::Bool(b) => *b as i128,
            other => panic!("not an int: {:?}", other),
        }
    }
    pub fn py_len(&self) -> usize {
        match self {
            Value::Bytes(b) => b.len(),
            Value::List(l) => l.len(),
            Value::Dict(d) => {
                let mut names: Vec<&String> = d.iter().map(|(k, _)| k).collect();
                names.sort();
                names.dedup();
                names.len()
            }
            Value::Str(s) => s.chars().count(),
            other => panic!("len of {:?}", other),
        }
    }
}

fn prim(typ: &str) -> Option<(usize, char)> {
    Some(match typ {
        "SInt8" => (1, 'b'),
        "UInt8" | "char" => (1, 'B'),
        "bool" => (1, '?'),
        "SInt16" | "short" => (2, 'h'),
        "UInt16" | "unsigned short" => (2, 'H'),
        "SInt32" | "int" => (4, 'i'),
        "UInt32" | "unsigned int" => (4, 'I'),
        "SInt64" | "long long" => (8, 'q'),
        "UInt64" | "unsigned long long" => (8, 'Q'),
        "float" => (4, 'f'),
        "double" => (8, 'd'),
        _ => return None,
    })
}

/// Generic type-tree reader (little endian). Returns the root value.
pub fn read_tree(nodes: &[Node], data: &[u8], base: usize) -> Value {
    struct Ctx<'a> {
        nodes: &'a [Node],
        data: &'a [u8],
        pos: usize,
    }
    impl Ctx<'_> {
        fn rd(&mut self, i: usize) -> (Value, usize) {
            let (lvl, typ, _name, _bsz, arr, meta) = self.nodes[i].clone();
            let mut j = i + 1;
            while j < self.nodes.len() && self.nodes[j].0 > lvl {
                j += 1;
            }
            let end = j;
            let v;
            if let Some((sz, c)) = prim(&typ) {
                let b = &self.data[self.pos..self.pos + sz];
                v = match c {
                    'b' => Value::Int(b[0] as i8 as i128),
                    'B' => Value::Int(b[0] as i128),
                    '?' => Value::Bool(b[0] != 0),
                    'h' => Value::Int(i16::from_le_bytes(b.try_into().unwrap()) as i128),
                    'H' => Value::Int(u16::from_le_bytes(b.try_into().unwrap()) as i128),
                    'i' => Value::Int(i32::from_le_bytes(b.try_into().unwrap()) as i128),
                    'I' => Value::Int(u32::from_le_bytes(b.try_into().unwrap()) as i128),
                    'q' => Value::Int(i64::from_le_bytes(b.try_into().unwrap()) as i128),
                    'Q' => Value::Int(u64::from_le_bytes(b.try_into().unwrap()) as i128),
                    'f' => Value::Float(f32::from_le_bytes(b.try_into().unwrap()) as f64),
                    _ => Value::Float(f64::from_le_bytes(b.try_into().unwrap())),
                };
                self.pos += sz;
            } else if typ == "string" {
                let n = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap()) as usize;
                self.pos += 4;
                let s = String::from_utf8_lossy(&self.data[self.pos..self.pos + n]).into_owned();
                self.pos += n;
                self.pos = self.pos.div_ceil(4) * 4;
                return (Value::Str(s), end);
            } else if arr != 0 {
                let ch_data = i + 2;
                let n = i32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
                self.pos += 4;
                let typ2 = self.nodes[ch_data].1.clone();
                let val = if typ2 == "UInt8" || typ2 == "SInt8" || typ2 == "char" {
                    let n = n.max(0) as usize;
                    let v = Value::Bytes(self.data[self.pos..(self.pos + n).min(self.data.len())].to_vec());
                    self.pos += n;
                    v
                } else {
                    let mut l = Vec::new();
                    for _ in 0..n.max(0) {
                        l.push(self.rd(ch_data).0);
                    }
                    Value::List(l)
                };
                if meta & 0x4000 != 0 {
                    self.pos = self.pos.div_ceil(4) * 4;
                }
                return (val, end);
            } else {
                let mut d = Vec::new();
                let mut k = i + 1;
                while k < end {
                    let nm = self.nodes[k].2.clone();
                    let (x, k2) = self.rd(k);
                    d.push((nm, x));
                    k = k2;
                }
                return (Value::Dict(d), end);
            }
            if meta & 0x4000 != 0 {
                self.pos = self.pos.div_ceil(4) * 4;
            }
            (v, end)
        }
    }
    let mut c = Ctx { nodes, data, pos: base };
    c.rd(0).0
}

/// Python `os.path.join(a, b)` on Windows for the simple relative case used by the exporters.
pub fn pyjoin(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if a.ends_with('\\') || a.ends_with('/') {
        format!("{}{}", a, b)
    } else {
        format!("{}\\{}", a, b)
    }
}

pub fn set_below_normal() {
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS};
        SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}
