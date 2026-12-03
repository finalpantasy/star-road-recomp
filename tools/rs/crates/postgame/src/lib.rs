//! Minimal read-only MS-NRBF reader for the game's data_tbl files (port of tools/postgame/nrbf_read.py).
//! Only what the .tbl files use: an array of class records, class members that are primitives, strings, primitive
//! arrays or object references. Not a codec; never writes.

use std::collections::HashMap;

#[derive(Clone, Debug)]
pub enum V {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<V>),
    /// Ordered map with Python dict semantics: a repeated key keeps its first position and takes the last value.
    Dict(Vec<(String, V)>),
    Ref(i32),
    Obj(i32),
    Arr(i32),
}

/// A record as stored in the object table before resolution.
#[derive(Clone, Debug)]
struct Class {
    name: String,
    names: Vec<String>,
    types: Vec<u8>,
    extra: Vec<Extra>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
enum Extra {
    Prim(u8),
    Name(String),
    Pair(String, i32),
    None,
}

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl Rd<'_> {
    fn u8(&mut self) -> u8 {
        let v = self.b[self.p];
        self.p += 1;
        v
    }
    fn i32(&mut self) -> i32 {
        let v = i32::from_le_bytes(self.b[self.p..self.p + 4].try_into().unwrap());
        self.p += 4;
        v
    }
    fn lps(&mut self) -> String {
        let (mut n, mut sh) = (0usize, 0u32);
        loop {
            let c = self.u8();
            n |= ((c & 0x7F) as usize) << sh;
            sh += 7;
            if c & 0x80 == 0 {
                break;
            }
        }
        let s = std::str::from_utf8(&self.b[self.p..self.p + n]).expect("UnicodeDecodeError").to_string();
        self.p += n;
        s
    }
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let a: [u8; N] = self.b[self.p..self.p + N].try_into().unwrap();
        self.p += N;
        a
    }
    fn prim(&mut self, t: u8) -> V {
        match t {
            18 => V::Str(self.lps()),
            1 => V::Bool(self.u8() != 0),
            2 => V::Int(self.u8() as i128),
            3 | 14 => V::Int(u16::from_le_bytes(self.take::<2>()) as i128),
            6 => V::Float(f64::from_le_bytes(self.take::<8>())),
            7 => V::Int(i16::from_le_bytes(self.take::<2>()) as i128),
            8 => V::Int(i32::from_le_bytes(self.take::<4>()) as i128),
            9 => V::Int(i64::from_le_bytes(self.take::<8>()) as i128),
            10 => V::Int(self.u8() as i8 as i128),
            11 => V::Float(f32::from_le_bytes(self.take::<4>()) as f64),
            15 => V::Int(u32::from_le_bytes(self.take::<4>()) as i128),
            16 => V::Int(u64::from_le_bytes(self.take::<8>()) as i128),
            _ => panic!("TypeError: primitive type {} is not supported", t),
        }
    }
}

enum Obj {
    Str(String),
    Class(Vec<(String, V)>),
    List(Vec<V>),
}

struct State<'a> {
    r: Rd<'a>,
    objs: HashMap<i32, Obj>,
    classes: HashMap<i32, Class>,
}

fn upsert(d: &mut Vec<(String, V)>, k: String, v: V) {
    if let Some(e) = d.iter_mut().find(|(n, _)| *n == k) {
        e.1 = v;
    } else {
        d.push((k, v));
    }
}

fn read_extra(r: &mut Rd, bt: u8) -> Extra {
    match bt {
        0 | 7 => Extra::Prim(r.u8()),
        3 => Extra::Name(r.lps()),
        4 => {
            let n = r.lps();
            Extra::Pair(n, r.i32())
        }
        _ => Extra::None,
    }
}

impl State<'_> {
    fn read_member(&mut self, bt: u8, extra: &Extra) -> V {
        if bt == 0 {
            match extra {
                Extra::Prim(t) => return self.r.prim(*t),
                _ => panic!("member primitive type missing"),
            }
        }
        self.read_record()
    }

    fn read_class_values(&mut self, cls: &Class) -> Vec<(String, V)> {
        let mut d = Vec::new();
        for i in 0..cls.names.len() {
            let v = self.read_member(cls.types[i], &cls.extra[i]);
            upsert(&mut d, cls.names[i].clone(), v);
        }
        d
    }

    fn read_record(&mut self) -> V {
        let t = self.r.u8();
        match t {
            0 => {
                self.r.p += 16;
                V::Null
            }
            12 => {
                self.r.i32();
                self.r.lps();
                V::Null
            }
            11 | 10 => V::Null,
            13 => {
                self.r.u8();
                V::Null
            }
            14 => {
                self.r.i32();
                V::Null
            }
            9 => V::Ref(self.r.i32()),
            6 => {
                let oid = self.r.i32();
                let s = self.r.lps();
                self.objs.insert(oid, Obj::Str(s.clone()));
                V::Str(s)
            }
            5 => {
                let oid = self.r.i32();
                let name = self.r.lps();
                let n = self.r.i32().max(0) as usize;
                let names: Vec<String> = (0..n).map(|_| self.r.lps()).collect();
                let types: Vec<u8> = (0..n).map(|_| self.r.u8()).collect();
                let mut extra = Vec::new();
                for &bt in &types {
                    extra.push(read_extra(&mut self.r, bt));
                }
                self.r.i32();
                let cls = Class { name: name.clone(), names, types, extra };
                self.classes.insert(oid, cls.clone());
                let mut o = self.read_class_values(&cls);
                upsert(&mut o, "__class".into(), V::Str(name));
                self.objs.insert(oid, Obj::Class(o));
                V::Obj(oid)
            }
            1 => {
                let oid = self.r.i32();
                let mid = self.r.i32();
                let cls = self.classes.get(&mid).expect("KeyError: class").clone();
                self.classes.insert(oid, cls.clone());
                let mut o = self.read_class_values(&cls);
                upsert(&mut o, "__class".into(), V::Str(cls.name.clone()));
                self.objs.insert(oid, Obj::Class(o));
                V::Obj(oid)
            }
            15 => {
                let oid = self.r.i32();
                let n = self.r.i32().max(0);
                let pt = self.r.u8();
                let vals: Vec<V> = (0..n).map(|_| self.r.prim(pt)).collect();
                self.objs.insert(oid, Obj::List(vals));
                V::Arr(oid)
            }
            7 => {
                let oid = self.r.i32();
                let at = self.r.u8();
                let rank = self.r.i32().max(0) as usize;
                let lens: Vec<i32> = (0..rank).map(|_| self.r.i32()).collect();
                if at >= 3 {
                    for _ in 0..rank {
                        self.r.i32();
                    }
                }
                let bt = self.r.u8();
                let extra = read_extra(&mut self.r, bt);
                let mut total: i64 = 1;
                for x in &lens {
                    total *= *x as i64;
                }
                let mut vals = Vec::new();
                for _ in 0..total.max(0) {
                    vals.push(self.read_member(bt, &extra));
                }
                self.objs.insert(oid, Obj::List(vals));
                V::Arr(oid)
            }
            16 | 17 => {
                let oid = self.r.i32();
                let n = self.r.i32().max(0) as usize;
                let mut vals = Vec::new();
                while vals.len() < n {
                    let v = self.read_record();
                    vals.push(v);
                }
                self.objs.insert(oid, Obj::List(vals));
                V::Arr(oid)
            }
            _ => panic!("ValueError: record {} at {}", t, self.r.p),
        }
    }
}

fn resolve_obj(st: &State, id: i32, depth: usize) -> V {
    if depth > 900 {
        panic!("RecursionError: maximum recursion depth exceeded");
    }
    match st.objs.get(&id).unwrap_or_else(|| panic!("KeyError: {}", id)) {
        Obj::Str(s) => V::Str(s.clone()),
        Obj::List(l) => V::List(l.iter().map(|x| resolve(st, x, depth + 1)).collect()),
        Obj::Class(d) => {
            let mut out = Vec::new();
            for (k, x) in d {
                upsert(&mut out, k.clone(), resolve(st, x, depth + 1));
            }
            V::Dict(out)
        }
    }
}

fn resolve(st: &State, v: &V, depth: usize) -> V {
    match v {
        V::Ref(i) | V::Obj(i) | V::Arr(i) => resolve_obj(st, *i, depth + 1),
        o => o.clone(),
    }
}

/// read_nrbf + resolve: the root record with every reference replaced by its object.
pub fn read_table(data: &[u8]) -> V {
    let mut st = State { r: Rd { b: data, p: 0 }, objs: HashMap::new(), classes: HashMap::new() };
    let mut root: Option<V> = None;
    let mut first = true;
    while st.r.p < data.len() {
        if data[st.r.p] == 11 {
            break;
        }
        let v = st.read_record();
        if first && !matches!(v, V::Null) {
            root = Some(v);
            first = false;
        }
    }
    match root {
        Some(v) => resolve(&st, &v, 0),
        None => V::Null,
    }
}

/// Python `repr(float)`, as `json.dumps` writes a float.
pub fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let s = format!("{:e}", f);
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let (neg, mant) = match mant.strip_prefix('-') {
        Some(m) => (true, m),
        None => (false, mant),
    };
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let sign = if neg { "-" } else { "" };
    if !(-4..16).contains(&exp) {
        let mut m = digits[..1].to_string();
        if digits.len() > 1 {
            m.push('.');
            m.push_str(&digits[1..]);
        }
        return format!("{}{}e{}{:02}", sign, m, if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    if exp < 0 {
        return format!("{}0.{}{}", sign, "0".repeat((-exp - 1) as usize), digits);
    }
    let int_len = exp as usize + 1;
    if digits.len() <= int_len {
        format!("{}{}{}.0", sign, digits, "0".repeat(int_len - digits.len()))
    } else {
        format!("{}{}.{}", sign, &digits[..int_len], &digits[int_len..])
    }
}

fn json_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `json.dumps(value, ensure_ascii=False, indent=1)`.
pub fn dumps(v: &V) -> String {
    let mut out = String::new();
    dump(v, 0, &mut out);
    out
}

fn dump(v: &V, level: usize, out: &mut String) {
    let pad = |n: usize| " ".repeat(n);
    match v {
        V::Null | V::Ref(_) | V::Obj(_) | V::Arr(_) => out.push_str("null"),
        V::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        V::Int(i) => out.push_str(&i.to_string()),
        V::Float(f) => out.push_str(&py_float(*f)),
        V::Str(s) => json_str(s, out),
        V::List(l) => {
            if l.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (i, x) in l.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad(level + 1));
                dump(x, level + 1, out);
            }
            out.push('\n');
            out.push_str(&pad(level));
            out.push(']');
        }
        V::Dict(d) => {
            if d.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (i, (k, x)) in d.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad(level + 1));
                json_str(k, out);
                out.push_str(": ");
                dump(x, level + 1, out);
            }
            out.push('\n');
            out.push_str(&pad(level));
            out.push('}');
        }
    }
}
