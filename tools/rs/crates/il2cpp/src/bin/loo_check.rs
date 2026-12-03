#![allow(clippy::needless_range_loop, clippy::unnecessary_unwrap, clippy::unnecessary_sort_by)]
//! Port of tools/il2cpp/loo_check.py: leave-one-out check of the neighbour inference used for tier C labels.
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn main() {
    let outdir = std::env::args().nth(1).unwrap_or_else(|| il2cpp::OUT_DEFAULT.to_string());
    let text = std::fs::read_to_string(format!("{}/functions.tsv", outdir)).unwrap_or_else(|e| il2cpp::die(e));
    let rows: Vec<Vec<&str>> = text.lines().skip(1).map(|l| l.split('\t').collect()).collect();
    let anchors: Vec<&Vec<&str>> = rows.iter().filter(|r| (r[7] == "A" || r[7] == "B") && r[8] != "dynsym" && r[8] != "import_thunk").collect();
    let n = anchors.len();
    let (mut decisive, mut ok, mut boundary) = (0i64, 0i64, 0i64);
    let mut per_keys: Vec<String> = Vec::new();
    let mut per: HashMap<String, [i64; 3]> = HashMap::new();
    let mut wrong_keys: Vec<(String, String)> = Vec::new();
    let mut wrong: HashMap<(String, String), i64> = HashMap::new();
    for i in 1..n.saturating_sub(1) {
        let c = anchors[i][5].to_string();
        let (p, q) = (anchors[i - 1][5], anchors[i + 1][5]);
        if !per.contains_key(&c) {
            per_keys.push(c.clone());
        }
        let e = per.entry(c.clone()).or_insert([0; 3]);
        if p == q {
            e[0] += 1;
            decisive += 1;
            if p == c {
                ok += 1;
                e[1] += 1;
            } else {
                let key = (c.clone(), p.to_string());
                if !wrong.contains_key(&key) {
                    wrong_keys.push(key.clone());
                }
                *wrong.entry(key).or_insert(0) += 1;
            }
        } else {
            boundary += 1;
            e[2] += 1;
        }
    }
    let acc: f64 = format!("{:.5}", ok as f64 / decisive as f64).parse().unwrap();
    let mut pc = Map::new();
    for c in &per_keys {
        let v = per[c];
        pc.insert(c.clone(), json!({"decisive": v[0], "correct": v[1], "boundary": v[2]}));
    }
    let mut w: Vec<((String, String), i64)> = wrong_keys.iter().map(|k| (k.clone(), wrong[k])).collect();
    w.sort_by(|a, b| b.1.cmp(&a.1));
    w.truncate(10);
    let mut wp = Map::new();
    for ((c, p), v) in w {
        wp.insert(format!("{}_predicted_{}", c, p), json!(v));
    }
    let res = json!({"anchors": n, "decisive": decisive, "correct": ok, "accuracy": acc, "boundary_cases": boundary,
        "per_class": Value::Object(pc), "wrong_pairs": Value::Object(wp)});
    let mut buf = Vec::new();
    {
        use serde::Serialize;
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, serde_json::ser::PrettyFormatter::with_indent(b" "));
        res.serialize(&mut ser).unwrap();
    }
    std::fs::write(format!("{}/loo_check.json", outdir), &buf).unwrap();
    println!("{}", String::from_utf8_lossy(&buf));
}
