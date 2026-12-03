//! Python-compatible JSON text (json.dumps defaults: ensure_ascii, ", " and ": " separators, float repr) and repr() of strings,
//! so receipts and reports stay byte-identical to the Python tools they replace.
use serde_json::Value;
use std::fmt::Write;

/// json.dumps(value, indent=indent, sort_keys=sort_keys) with Python's default separators.
pub fn dumps(v: &Value, indent: Option<usize>, sort_keys: bool) -> String {
    let mut s = String::new();
    write_value(&mut s, v, indent, sort_keys, 0);
    s
}

fn write_value(out: &mut String, v: &Value, indent: Option<usize>, sort: bool, level: usize) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                let _ = write!(out, "{}", i);
            } else if let Some(u) = n.as_u64() {
                let _ = write!(out, "{}", u);
            } else {
                out.push_str(&float_repr(n.as_f64().unwrap_or(0.0)));
            }
        }
        Value::String(s) => write_str(out, s),
        Value::Array(a) => {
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
                newline(out, indent, level + 1);
                write_value(out, x, indent, sort, level + 1);
            }
            newline(out, indent, level);
            out.push(']');
        }
        Value::Object(m) => {
            if m.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            let mut items: Vec<(&String, &Value)> = m.iter().collect();
            if sort {
                items.sort_by(|a, b| a.0.cmp(b.0));
            }
            for (i, (k, x)) in items.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                newline(out, indent, level + 1);
                write_str(out, k);
                out.push_str(": ");
                write_value(out, x, indent, sort, level + 1);
            }
            newline(out, indent, level);
            out.push('}');
        }
    }
}

fn newline(out: &mut String, indent: Option<usize>, level: usize) {
    if let Some(n) = indent {
        out.push('\n');
        for _ in 0..n * level {
            out.push(' ');
        }
    }
}

/// A JSON string literal as Python's ensure_ascii encoder writes it.
pub fn write_str(out: &mut String, s: &str) {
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
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{:04x}", u);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// repr(float) as Python prints it (shortest round trip digits, exponent form outside 1e-4..1e16).
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{:e}", f); // d.ddde[-]x, shortest digits
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut r = String::new();
    if neg {
        r.push('-');
    }
    if (-4..16).contains(&exp) {
        if exp >= 0 {
            let int_len = exp as usize + 1;
            if digits.len() <= int_len {
                r.push_str(&digits);
                for _ in digits.len()..int_len {
                    r.push('0');
                }
                r.push_str(".0");
            } else {
                r.push_str(&digits[..int_len]);
                r.push('.');
                r.push_str(&digits[int_len..]);
            }
        } else {
            r.push_str("0.");
            for _ in 0..(-exp - 1) {
                r.push('0');
            }
            r.push_str(&digits);
        }
    } else {
        r.push_str(&digits[..1]);
        if digits.len() > 1 {
            r.push('.');
            r.push_str(&digits[1..]);
        }
        let _ = write!(r, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    r
}

/// Python round(x, ndigits) for floats (round half even on the exact binary value).
pub fn round(x: f64, nd: usize) -> f64 {
    format!("{:.*}", nd, x).parse().unwrap_or(x)
}

/// repr(str).
pub fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut r = String::new();
    r.push(quote);
    for c in s.chars() {
        match c {
            '\\' => r.push_str("\\\\"),
            '\n' => r.push_str("\\n"),
            '\r' => r.push_str("\\r"),
            '\t' => r.push_str("\\t"),
            c if c == quote => {
                r.push('\\');
                r.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(r, "\\x{:02x}", c as u32);
            }
            c => r.push(c),
        }
    }
    r.push(quote);
    r
}

/// repr(list of str).
pub fn repr_list<S: AsRef<str>>(items: &[S]) -> String {
    let v: Vec<String> = items.iter().map(|s| repr_str(s.as_ref())).collect();
    format!("[{}]", v.join(", "))
}

/// Text as Python's text-mode write on Windows stores it: every "\n" becomes "\r\n".
pub fn crlf(s: &str) -> String {
    s.replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dumps_matches_python() {
        let v = json!({"b": [1, 2.5, "x\u{e9}"], "a": {}, "c": [], "n": null, "t": true});
        assert_eq!(dumps(&v, None, true), r#"{"a": {}, "b": [1, 2.5, "x\u00e9"], "c": [], "n": null, "t": true}"#);
        assert_eq!(dumps(&json!({"a": [1, {"b": 2}]}), Some(2), false), "{\n  \"a\": [\n    1,\n    {\n      \"b\": 2\n    }\n  ]\n}");
        assert_eq!(dumps(&json!({"a": [1, 2]}), Some(1), false), "{\n \"a\": [\n  1,\n  2\n ]\n}");
    }
    #[test]
    fn floats() {
        assert_eq!(float_repr(1.0), "1.0");
        assert_eq!(float_repr(0.5), "0.5");
        assert_eq!(float_repr(1e-5), "1e-05");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(123456789.125), "123456789.125");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(round(2.675, 2), 2.67);
        assert_eq!(round(0.25, 1), 0.2);
    }
    #[test]
    fn reprs() {
        assert_eq!(repr_str("it's"), "\"it's\"");
        assert_eq!(repr_str("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(repr_list(&["0x1", "0x2"]), "['0x1', '0x2']");
    }
}
