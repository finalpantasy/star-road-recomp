//! Port of tools/il2cpp/crosscheck_dumper.py: cross-check our IL2CPP map against Il2CppDumper output.
//! Usage: crosscheck_dumper [analysis_dir] [report.json]
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

fn rd(path: &str) -> String {
    let b = std::fs::read(path).unwrap_or_else(|e| il2cpp::die(format!("cannot read {}: {}", path, e)));
    String::from_utf8(b).unwrap_or_else(|e| il2cpp::die(format!("{}: {}", path, e)))
}

/// csv.DictReader(delimiter tab, QUOTE_NONE): header-keyed rows; missing trailing fields read as empty (None in Python).
fn tsv(out: &str, name: &str) -> Vec<HashMap<String, String>> {
    let t = rd(&format!("{}/{}", out, name));
    let mut lines = t.split('\n');
    let hdr: Vec<&str> = lines.next().unwrap_or("").trim_end_matches('\r').split('\t').collect();
    let mut rows = Vec::new();
    for l in lines {
        let l = l.trim_end_matches('\r');
        if l.is_empty() {
            continue;
        }
        let mut d = HashMap::new();
        let mut it = l.split('\t');
        for h in &hdr {
            d.insert(h.to_string(), it.next().unwrap_or("").to_string());
        }
        rows.push(d);
    }
    rows
}

fn unesc(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\\' && i + 1 < c.len() {
            match c[i + 1] {
                't' => out.push('\t'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                '\\' => out.push('\\'),
                o => {
                    out.push('\\');
                    out.push(o);
                }
            }
            i += 2;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

fn hexval(s: &str) -> i64 {
    i64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|_| il2cpp::die(format!("bad hex {}", s)))
}

/// Python universal-newline line iteration.
fn py_lines(t: &str) -> Vec<String> {
    let n = t.replace("\r\n", "\n").replace('\r', "\n");
    let mut v: Vec<String> = n.split('\n').map(|s| s.to_string()).collect();
    if v.last().map(|s| s.is_empty()).unwrap_or(false) {
        v.pop();
    }
    v
}

fn count_map(rows: &[(String, i64)]) -> Value {
    let mut m = Map::new();
    for (k, v) in rows {
        m.insert(k.clone(), json!(v));
    }
    Value::Object(m)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| il2cpp::OUT_DEFAULT.to_string());
    let dump = format!("{}/crosscheck/dumper", out);
    let report_path = args.get(2).cloned().unwrap_or_else(|| format!("{}/crosscheck/report.json", out));
    let mut rep = Map::new();

    // methods
    let script: Value = serde_json::from_str(&rd(&format!("{}/script.json", dump))).unwrap_or_else(|e| il2cpp::die(e));
    let mut theirs: HashMap<i64, String> = HashMap::new();
    for m in script["ScriptMethod"].as_array().unwrap() {
        theirs.insert(m["Address"].as_i64().unwrap(), m["Name"].as_str().unwrap().to_string());
    }
    let mut ours: HashMap<i64, String> = HashMap::new();
    for d in tsv(&out, "methods.tsv") {
        if !d["rva"].is_empty() {
            ours.insert(hexval(&d["rva"]), format!("{}$${}", d["type"].replace('/', "."), d["name"]));
        }
    }
    let gen: HashSet<i64> = tsv(&out, "generic_methods.tsv").iter().filter(|d| !d["rva"].is_empty()).map(|d| hexval(&d["rva"])).collect();
    let oa: HashSet<i64> = ours.keys().copied().collect();
    let ta: HashSet<i64> = theirs.keys().copied().collect();
    let common = oa.intersection(&ta).count();
    let ta_minus_oa: HashSet<i64> = ta.difference(&oa).copied().collect();
    rep.insert("methods".into(), json!({
        "ours": oa.len(), "dumper": ta.len(), "common_addresses": common,
        "ours_only": oa.difference(&ta).count(), "dumper_only": ta_minus_oa.len(),
        "dumper_only_that_are_our_generic_instances": ta_minus_oa.intersection(&gen).count(),
        "dumper_only_unexplained": ta_minus_oa.difference(&gen).count(),
        "name_equal_on_common": oa.intersection(&ta).filter(|a| ours[a] == theirs[a]).count(),
        "dumper_names_with_fully_shared_type": theirs.values().filter(|n| n.contains("__Il2CppFullySharedGenericType")).count(),
    }));
    let mm = script["ScriptMetadataMethod"].as_array().unwrap();
    let known: HashSet<i64> = oa.union(&gen).copied().collect();
    let nz: Vec<i64> = mm.iter().map(|x| x["MethodAddress"].as_i64().unwrap()).filter(|&a| a != 0).collect();
    rep.insert("metadata_method_usages".into(), json!({
        "total": mm.len(), "with_address": nz.len(), "zero_address": mm.len() - nz.len(),
        "address_in_our_map": nz.iter().filter(|a| known.contains(a)).count(),
    }));

    // fields
    let types = tsv(&out, "types.tsv");
    let vt: HashMap<usize, bool> = types.iter().map(|t| (t["type_index"].parse().unwrap(), t["is_valuetype"] == "1")).collect();
    let genm: HashMap<usize, bool> = types.iter().map(|t| (t["type_index"].parse().unwrap(), t["generic_container"] != "-1")).collect();
    let mut ours_f: HashMap<usize, Vec<i64>> = HashMap::new();
    for f in tsv(&out, "fields.tsv") {
        if f["is_static"] == "0" && f["is_literal"] == "0" {
            ours_f.entry(f["type_index"].parse().unwrap()).or_default().push(f["offset"].parse().unwrap_or_else(|_| il2cpp::die("empty field offset")));
        }
    }
    let mut theirs_f: HashMap<usize, Vec<i64>> = HashMap::new();
    let fre = Regex::new(r"^\t(.*);\s*// 0x([0-9A-Fa-f]+)\s*$").unwrap();
    let tdi = Regex::new(r"// TypeDefIndex: (\d+)").unwrap();
    let dump_lines = py_lines(&rd(&format!("{}/dump.cs", dump)));
    let mut cur: Option<usize> = None;
    let mut ndump = 0;
    for line in &dump_lines {
        if let Some(m) = tdi.captures(line) {
            if !line.starts_with('\t') {
                cur = Some(m[1].parse().unwrap());
                ndump += 1;
                continue;
            }
        }
        if let Some(m) = fre.captures(line) {
            let g1 = &m[1];
            if line[1..].starts_with("//") {
                continue;
            }
            if let Some(c) = cur {
                if !format!(" {}", g1).contains(" static ") && !g1.split('=').next().unwrap().contains('(') {
                    theirs_f.entry(c).or_default().push(i64::from_str_radix(&m[2], 16).unwrap());
                }
            }
        }
    }
    let mut c: Vec<(String, i64)> = Vec::new();
    let mut bump = |k: &str| {
        match c.iter_mut().find(|(n, _)| n == k) {
            Some(e) => e.1 += 1,
            None => c.push((k.to_string(), 1)),
        }
    };
    let empty: Vec<i64> = Vec::new();
    for ti in 0..types.len() {
        let of = ours_f.get(&ti).unwrap_or(&empty);
        let o: Vec<i64> = of.iter().map(|&x| if vt[&ti] { x - 16 } else { x }).collect();
        let t = theirs_f.get(&ti).unwrap_or(&empty);
        if &o == t {
            bump("identical");
        } else if genm[&ti] && vt[&ti] && t.iter().all(|&x| x == 0) && of.iter().all(|&x| x == 0) {
            bump("generic_value_type_definition_all_zero_both");
        } else {
            bump("real_difference");
        }
    }
    c.push(("types".into(), types.len() as i64));
    c.push(("instance_fields_ours".into(), ours_f.values().map(|v| v.len() as i64).sum()));
    c.push(("instance_fields_dumper".into(), theirs_f.values().map(|v| v.len() as i64).sum()));
    rep.insert("field_offsets".into(), count_map(&c));
    rep.insert("types_in_dump_cs".into(), json!(ndump));

    // strings
    let st = rd(&format!("{}/strings.tsv", out));
    let rows: Vec<&str> = st.split('\n').collect();
    let rows = &rows[1..rows.len() - 1];
    let ours_s: Vec<String> = rows.iter().map(|r| {
        let p: Vec<&str> = r.splitn(3, '\t').collect();
        if p.len() > 2 { unesc(p[2]) } else { String::new() }
    }).collect();
    let sl: Value = serde_json::from_str(&rd(&format!("{}/stringliteral.json", dump))).unwrap_or_else(|e| il2cpp::die(e));
    let theirs_s: Vec<String> = sl.as_array().unwrap().iter().map(|x| x["value"].as_str().unwrap().to_string()).collect();
    let mut co: HashMap<&str, i64> = HashMap::new();
    let mut ct: HashMap<&str, i64> = HashMap::new();
    for s in &ours_s {
        *co.entry(s).or_insert(0) += 1;
    }
    for s in &theirs_s {
        *ct.entry(s).or_insert(0) += 1;
    }
    let diff = |a: &HashMap<&str, i64>, b: &HashMap<&str, i64>| -> i64 { a.iter().map(|(k, v)| (v - b.get(k).copied().unwrap_or(0)).max(0)).sum() };
    rep.insert("strings".into(), json!({"ours": ours_s.len(), "dumper": theirs_s.len(), "ours_only": diff(&co, &ct), "dumper_only": diff(&ct, &co)}));

    // generic sharing
    let g = tsv(&out, "generic_methods.tsv");
    let mut has: HashMap<&str, i64> = HashMap::new();
    for d in &g {
        if !d["rva"].is_empty() {
            *has.entry(&d["method_def_index"]).or_insert(0) += 1;
        }
    }
    let nop: Vec<&HashMap<String, String>> = g.iter().filter(|d| d["rva"].is_empty()).collect();
    let cov = nop.iter().filter(|d| has.get(d["method_def_index"].as_str()).copied().unwrap_or(0) > 0).count();
    rep.insert("generic_sharing".into(), json!({
        "specs": g.len(), "specs_with_pointer": g.len() - nop.len(), "specs_without_pointer": nop.len(),
        "without_pointer_but_def_has_a_shared_instance": cov,
        "without_pointer_and_no_shared_instance": nop.len() - cov,
        "pointer_specs_with_fully_shared_arg": g.iter().filter(|d| !d["rva"].is_empty() && format!("{}{}", d["class_args"], d["method_args"]).contains("__Il2CppFullySharedGenericType")).count(),
    }));
    let rep = Value::Object(rep);
    let mut buf = Vec::new();
    {
        use serde::Serialize;
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, serde_json::ser::PrettyFormatter::with_indent(b" "));
        rep.serialize(&mut ser).unwrap();
    }
    if let Some(p) = std::path::Path::new(&report_path).parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::write(&report_path, &buf).unwrap();
    println!("{}", String::from_utf8_lossy(&buf));
}
