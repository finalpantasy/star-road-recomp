//! Port of tools/postgame/script_scan.py: read the game's compiled field scripts (romfs script/*.bin), read only.
//!   script_scan NAME.bin [GROUP]
//! Layout, from the lifted ScriptGroupClass / ScriptObjectClass code: file "BIN\0", group count, then 16 bytes per
//! group at 8 + 16*g = [int start, int end, float bytes, object count]. Streams are records
//! [cmd, (false_offset << 8) | nargs, args x (nargs - 1)], ended by a negative word.
const SCRIPT_DIR: &str = "A:/AI/Recomps/smrpg-work/v101/romfs/Data/StreamingAssets/script/";

fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(b[o..o + 4].try_into().expect("struct.error: buffer too small"))
}

fn groups(b: &[u8]) -> Vec<(i32, Vec<i32>, i32)> {
    let mut out = Vec::new();
    if &b[..4.min(b.len())] != b"BIN\0" {
        return out;
    }
    let n = i32_at(b, 4);
    for g in 0..n {
        let o = 8 + 16 * g as usize;
        let (s, e, cnt) = (i32_at(b, o), i32_at(b, o + 4), i32_at(b, o + 12));
        if !(s != 0 && e > s) {
            continue;
        }
        let ints: Vec<i32> = (0..((e - s) / 4) as usize).map(|k| i32_at(b, s as usize + 4 * k)).collect();
        out.push((g, ints, cnt));
    }
    out
}

fn list(v: &[i32]) -> String {
    format!("[{}]", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "))
}

fn parse_stream(ints: &[i32], mut idx: i64) -> Vec<(i64, i32, i32, Vec<i32>)> {
    let mut recs = Vec::new();
    while 0 <= idx && (idx as usize) < ints.len() && ints[idx as usize] >= 0 {
        let u = idx as usize;
        let cmd = ints[u];
        let w1 = ints[u + 1];
        let nargs = if w1 >= 0x100 { w1 & 0xFF } else { w1 };
        let false_off = if w1 >= 0x100 { w1 >> 8 } else { 0 };
        let a = u + 2;
        let e = (u + 1 + nargs.max(0) as usize).min(ints.len());
        recs.push((idx, cmd, false_off, ints[a.min(e)..e].to_vec()));
        idx += 1 + nargs as i64;
    }
    recs
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(name) = args.first() else {
        eprintln!("usage: script_scan NAME.bin [GROUP]");
        std::process::exit(2)
    };
    let path = std::env::var("SMRPG_SCRIPT_DIR").unwrap_or_else(|_| SCRIPT_DIR.to_string()) + name;
    let b = std::fs::read(&path).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {}", path, e);
        std::process::exit(1)
    });
    let want: Option<i32> = args.get(1).map(|s| s.parse().expect("group"));
    let mut out = String::new();
    for (g, ints, cnt) in groups(&b) {
        if want.is_some_and(|w| w != g) {
            continue;
        }
        out.push_str(&format!("group {} objects {} ints {}\n", g, cnt, ints.len()));
        let mut bases: Vec<i32> = Vec::new();
        let mut i = 0;
        while i < ints.len() && ints[i] >= 0 && (bases.len() as i32) < cnt {
            bases.push(ints[i]);
            i += 1;
        }
        for (k, &base) in bases.iter().enumerate() {
            let ent: Vec<i32> = (0..4).map(|t| ints[base as usize + t]).collect();
            out.push_str(&format!(" obj {} base {} entry/init/exec/term {}\n", k, base, list(&ent)));
            for (t, nm) in [(1, "init"), (2, "exec"), (3, "term")] {
                for r in parse_stream(&ints, ent[t] as i64) {
                    out.push_str(&format!("    {} ({}, {}, {}, {})\n", nm, r.0, r.1, r.2, list(&r.3)));
                }
            }
        }
    }
    print!("{}", out);
}
