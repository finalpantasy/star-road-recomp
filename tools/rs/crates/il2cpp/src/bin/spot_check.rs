//! Port of tools/il2cpp/spot_check.py: disassemble 20 named methods with llvm-objdump (aarch64) and judge them.
//! Usage: spot_check [analysis_dir]. Uses `llvm-objdump` from PATH (override with SMRPG_OBJDUMP).
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::process::Command;

const BASE: u64 = 0x7100000000;
const PROBES: &[(&str, &str, &str)] = &[
    ("System.Object::.ctor()", r"\bret\b", "empty constructor returns immediately"),
    ("System.String::get_Length()", r"ldr\s+w0, \[x0, #0x10\]", "String length field at +0x10"),
    ("System.String::get_Chars(", r"ldr|ldrh", "reads a char from the string"),
    ("UnityEngine.Mathf::Abs(float)", r"fabs\s+s0, s\d+", "Mathf.Abs(float) is fabs (after IL2CPP init check)"),
    ("UnityEngine.Mathf::Max(int,int)", r"cmp\s+w0, w1|csel|smax", "Mathf.Max(int,int) compares and selects"),
    ("System.Math::Abs(int)", r"cneg|cmp|neg|csneg|abs", "Math.Abs(int) negates conditionally"),
];

/// CPython random.Random: MT19937 seeded through init_by_array, with sample().
struct PyRandom {
    mt: [u32; 624],
    idx: usize,
}

impl PyRandom {
    fn new(seed: u32) -> Self {
        let mut mt = [0u32; 624];
        mt[0] = 19650218;
        for i in 1..624 {
            mt[i] = 1812433253u32.wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_add(i as u32);
        }
        let key = [seed];
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..624usize.max(key.len()) {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1664525)).wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1566083941)).wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
        }
        mt[0] = 0x80000000;
        PyRandom { mt, idx: 624 }
    }
    fn next_u32(&mut self) -> u32 {
        if self.idx >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x80000000) | (self.mt[(k + 1) % 624] & 0x7fffffff);
                let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908b0df;
                }
                self.mt[k] = v;
            }
            self.idx = 0;
        }
        let mut y = self.mt[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c5680;
        y ^= (y << 15) & 0xefc60000;
        y ^ (y >> 18)
    }
    fn getrandbits(&mut self, k: u32) -> u32 {
        self.next_u32() >> (32 - k)
    }
    fn randbelow(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let k = usize::BITS - n.leading_zeros();
        let mut r = self.getrandbits(k) as usize;
        while r >= n {
            r = self.getrandbits(k) as usize;
        }
        r
    }
    /// random.sample(population, k) (indices into a population of length n)
    fn sample(&mut self, n: usize, k: usize) -> Vec<usize> {
        let mut setsize = 21usize;
        if k > 5 {
            setsize += 4usize.pow(((k * 3) as f64).log(4.0).ceil() as u32);
        }
        let mut result = vec![0usize; k];
        if n <= setsize {
            let mut pool: Vec<usize> = (0..n).collect();
            for i in 0..k {
                let j = self.randbelow(n - i);
                result[i] = pool[j];
                pool[j] = pool[n - i - 1];
            }
        } else {
            let mut selected = HashSet::new();
            for r in result.iter_mut() {
                let mut j = self.randbelow(n);
                while selected.contains(&j) {
                    j = self.randbelow(n);
                }
                selected.insert(j);
                *r = j;
            }
        }
        result
    }
}

struct Row {
    method: String,
    image: String,
    rva: String,
    size: i64,
    first: String,
    decoded: usize,
    bad: usize,
    term: bool,
    why: String,
    probe_ok: Option<bool>,
    ok: bool,
}

fn py_bool(b: bool) -> &'static str {
    if b { "True" } else { "False" }
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| il2cpp::OUT_DEFAULT.to_string());
    let elf = format!("{}/main_v101.elf", out);
    let objdump = std::env::var("SMRPG_OBJDUMP").unwrap_or_else(|_| "llvm-objdump".to_string());
    let ftxt = std::fs::read_to_string(format!("{}/functions.tsv", out)).unwrap_or_else(|e| il2cpp::die(e));
    let mut fns: HashMap<u64, (u64, String, String, String)> = HashMap::new();
    for line in ftxt.split('\n').skip(1) {
        if line.is_empty() {
            continue;
        }
        let p: Vec<&str> = line.split('\t').collect();
        fns.insert(u64::from_str_radix(&p[0][2..], 16).unwrap(), (u64::from_str_radix(&p[1][2..], 16).unwrap(), p[5].to_string(), p[7].to_string(), p[2].to_string()));
    }
    let mtxt = std::fs::read_to_string(format!("{}/methods.tsv", out)).unwrap_or_else(|e| il2cpp::die(e));
    let mut lines = mtxt.split('\n');
    let hdr: Vec<&str> = lines.next().unwrap().split('\t').collect();
    let col = |n: &str| hdr.iter().position(|h| *h == n).unwrap();
    let (c_type, c_name, c_sig, c_rva, c_image) = (col("type"), col("name"), col("signature"), col("rva"), col("image"));
    let mut methods: Vec<Vec<&str>> = Vec::new();
    for l in lines {
        if l.is_empty() {
            continue;
        }
        let r: Vec<&str> = l.split('\t').collect();
        if !r[c_rva].is_empty() {
            methods.push(r);
        }
    }
    let mut by_sig: Vec<(String, usize)> = Vec::new();
    let mut seen = HashSet::new();
    for (i, d) in methods.iter().enumerate() {
        let k = format!("{}::{}{}", d[c_type], d[c_name], d[c_sig]);
        if seen.insert(k.clone()) {
            by_sig.push((k, i));
        }
    }
    let mut picks: Vec<(usize, Option<&str>, String)> = Vec::new();
    for (sig, rx, why) in PROBES {
        if let Some((_, i)) = by_sig.iter().find(|(k, _)| k.starts_with(sig)) {
            picks.push((*i, Some(rx), why.to_string()));
        }
    }
    let size_of = |d: &Vec<&str>| -> i64 { fns[&u64::from_str_radix(&d[c_rva][2..], 16).unwrap()].3.parse().unwrap() };
    let mut rnd = PyRandom::new(20261124);
    let game: Vec<usize> = (0..methods.len()).filter(|&i| methods[i][c_image] == "Assembly-CSharp.dll" && (8..=600).contains(&size_of(&methods[i]))).collect();
    let other: Vec<usize> = (0..methods.len()).filter(|&i| methods[i][c_image] != "Assembly-CSharp.dll" && (8..=600).contains(&size_of(&methods[i]))).collect();
    for j in rnd.sample(game.len(), 9) {
        picks.push((game[j], None, "random Assembly-CSharp method".to_string()));
    }
    let want = 20 - picks.len();
    for j in rnd.sample(other.len(), want) {
        picks.push((other[j], None, "random engine/BCL method".to_string()));
    }
    let line_re = Regex::new(r"^\s*7[0-9a-f]+:").unwrap();
    let term_re = Regex::new(r"\t(ret|b|br|retab|braa|brab)\s*(\s|$)").unwrap();
    let bl_re = Regex::new(r"\tbl\s").unwrap();
    let mut rows: Vec<Row> = Vec::new();
    for (di, rx, why) in picks.iter().take(20) {
        let d = &methods[*di];
        let a = u64::from_str_radix(&d[c_rva][2..], 16).unwrap();
        let size: i64 = fns[&a].3.parse().unwrap();
        let stop = a + (size.min(512) as u64);
        let o = Command::new(&objdump)
            .args(["-d", "--no-show-raw-insn", &format!("--start-address={:#x}", BASE + a), &format!("--stop-address={:#x}", BASE + stop), &elf])
            .output()
            .unwrap_or_else(|e| il2cpp::die(format!("cannot run {}: {}", objdump, e)));
        let txt = String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n");
        let ls: Vec<&str> = txt.lines().filter(|l| line_re.is_match(l)).collect();
        let decoded = ls.len();
        let bad = ls.iter().filter(|l| l.contains(".inst") || l.contains("<unknown>")).count();
        let term = ls.iter().any(|l| term_re.is_match(l)) || (!ls.is_empty() && bl_re.is_match(ls[ls.len() - 1]));
        let first = ls.first().map(|l| l.split_once(':').unwrap().1.trim().to_string()).unwrap_or_default();
        let probe_ok = rx.map(|r| Regex::new(r).unwrap().is_match(&txt));
        let ok = a.is_multiple_of(4) && decoded > 0 && bad == 0 && term && probe_ok != Some(false);
        rows.push(Row { method: format!("{}::{}{}", d[c_type], d[c_name], d[c_sig]), image: d[c_image].to_string(), rva: d[c_rva].to_string(), size, first, decoded, bad, term, why: why.clone(), probe_ok, ok });
    }
    let mut s = String::from("method\timage\trva\tsize\tfirst_insn\tinsns_checked\tundecoded\tterminator\tprobe\tprobe_ok\tplausible\n");
    for r in &rows {
        s.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            r.method, r.image, r.rva, r.size, r.first, r.decoded, r.bad, py_bool(r.term), r.why,
            r.probe_ok.map(py_bool).unwrap_or(""), py_bool(r.ok)
        ));
    }
    let dest = std::env::args().nth(2).unwrap_or_else(|| format!("{}/spot_check.tsv", out));
    std::fs::write(&dest, s).unwrap();
    println!("{} checked, {} plausible", rows.len(), rows.iter().filter(|r| r.ok).count());
    for r in &rows {
        let m: String = r.method.chars().take(80).collect();
        println!("{:<3} {:<10} {:<9} {:<80} | {}", if r.ok { "OK" } else { "BAD" }, r.rva, r.size, m, r.first);
    }
}

#[cfg(test)]
mod tests {
    use super::PyRandom;

    #[test]
    fn sample_matches_cpython() {
        let mut r = PyRandom::new(20261124);
        assert_eq!(r.sample(100000, 9), vec![22714, 88515, 448, 5836, 88096, 90640, 18061, 79439, 60969]);
    }
}
