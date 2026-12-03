//! Minimal ordered JSON value with Python `json.dumps` compatible output (default separators, or
//! `indent=1`), so cache files stay byte-identical to the Python tool's.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn obj() -> Value {
        Value::Obj(Vec::new())
    }
    pub fn s(x: &str) -> Value {
        Value::Str(x.to_string())
    }
    /// Insert or replace a key (replacement keeps the original position, like a Python dict).
    pub fn set(&mut self, k: &str, v: Value) {
        if let Value::Obj(items) = self {
            for it in items.iter_mut() {
                if it.0 == k {
                    it.1 = v;
                    return;
                }
            }
            items.push((k.to_string(), v));
        } else {
            panic!("set on a non-object");
        }
    }
    pub fn get(&self, k: &str) -> Option<&Value> {
        if let Value::Obj(items) = self {
            items.iter().find(|it| it.0 == k).map(|it| &it.1)
        } else {
            None
        }
    }
}

fn esc(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn float_repr(f: f64) -> String {
    // Python repr of a float with a small magnitude set; enough for the report fields
    if f == f.trunc() && f.abs() < 1e16 {
        format!("{:.1}", f)
    } else {
        format!("{}", f)
    }
}

fn dump(v: &Value, out: &mut String, indent: Option<usize>, level: usize) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => out.push_str(&i.to_string()),
        Value::Float(f) => out.push_str(&float_repr(*f)),
        Value::Str(s) => esc(out, s),
        Value::Arr(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                if let Some(n) = indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(n * (level + 1)));
                }
                dump(x, out, indent, level + 1);
            }
            if let Some(n) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * level));
            }
            out.push(']');
        }
        Value::Obj(o) => {
            if o.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                if let Some(n) = indent {
                    out.push('\n');
                    out.push_str(&" ".repeat(n * (level + 1)));
                }
                esc(out, k);
                out.push_str(": ");
                dump(x, out, indent, level + 1);
            }
            if let Some(n) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * level));
            }
            out.push('}');
        }
    }
}

/// `json.dumps(v)`
pub fn to_string(v: &Value) -> String {
    let mut s = String::new();
    dump(v, &mut s, None, 0);
    s
}

/// `json.dumps(v, indent=1)`
pub fn to_string_indent1(v: &Value) -> String {
    let mut s = String::new();
    dump(v, &mut s, Some(1), 0);
    s
}

/// Build an object from pairs.
#[macro_export]
macro_rules! jobj {
    ($($k:expr => $v:expr),* $(,)?) => {
        $crate::json::Value::Obj(vec![$(($k.to_string(), $v)),*])
    };
}
