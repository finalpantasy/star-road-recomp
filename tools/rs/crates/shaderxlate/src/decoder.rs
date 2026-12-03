//! Maxwell (SM 5.x) instruction decoder: opcode matching and field helpers (port of decoder.py).
//! Code is a list of u64 words; every word at index % 4 == 0 is a scheduling control word.

use std::sync::OnceLock;

const TABLE_SRC: &str = include_str!("decoder_table.txt");

pub struct Row {
    pub mask: u64,
    pub val: u64,
    pub name: &'static str,
    pub form: &'static str,
}

pub struct Table {
    /// Rows, most specific pattern first (stable sort by popcount of the mask, descending).
    pub rows: Vec<Row>,
    /// Candidate row indices per top 16 bits of the word.
    lut: Vec<Vec<u16>>,
}

fn build() -> Table {
    let mut rows: Vec<(u32, Row)> = Vec::new();
    for line in TABLE_SRC.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut it = line.split_whitespace();
        let bits = it.next().unwrap();
        let name = it.next().unwrap();
        let form = it.next().unwrap();
        let (mut mask, mut val) = (0u64, 0u64);
        for (i, ch) in bits.chars().enumerate() {
            let shift = 63 - i;
            if ch != 'x' {
                mask |= 1 << shift;
                if ch == '1' {
                    val |= 1 << shift;
                }
            }
        }
        // names and forms live as long as the program: leak the table once
        let name: &'static str = Box::leak(name.to_string().into_boxed_str());
        let form: &'static str = Box::leak(form.to_string().into_boxed_str());
        rows.push((mask.count_ones(), Row { mask, val, name, form }));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0)); // stable: ties keep table order
    let rows: Vec<Row> = rows.into_iter().map(|r| r.1).collect();
    let top = 0xFFFFu64 << 48;
    let mut lut: Vec<Vec<u16>> = vec![Vec::new(); 65536];
    for (t, slot) in lut.iter_mut().enumerate() {
        let w = (t as u64) << 48;
        for (k, r) in rows.iter().enumerate() {
            if (w & r.mask & top) == (r.val & top) {
                slot.push(k as u16);
            }
        }
    }
    Table { rows, lut }
}

pub fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(build)
}

/// (name, form) for an instruction word, or None.
pub fn match_word(word: u64) -> Option<(&'static str, &'static str)> {
    let t = table();
    for &k in &t.lut[(word >> 48) as usize] {
        let r = &t.rows[k as usize];
        if word & r.mask == r.val {
            return Some((r.name, r.form));
        }
    }
    None
}

pub fn sext(v: i64, n: u32) -> i64 {
    if v & (1 << (n - 1)) != 0 {
        v - (1 << n)
    } else {
        v
    }
}

#[derive(Clone, Debug)]
pub struct Inst {
    pub addr: u32,
    pub w: u64,
    pub name: Option<&'static str>,
    pub form: &'static str,
    pub sched: u32,
}

impl Inst {
    pub fn f(&self, lo: u32, n: u32) -> u32 {
        ((self.w >> lo) & ((1u64 << n) - 1)) as u32
    }
    pub fn fi(&self, lo: u32, n: u32) -> i64 {
        ((self.w >> lo) & ((1u64 << n) - 1)) as i64
    }
    pub fn b(&self, lo: u32) -> bool {
        (self.w >> lo) & 1 != 0
    }
    pub fn rd(&self) -> u32 {
        (self.w & 0xFF) as u32
    }
    pub fn ra(&self) -> u32 {
        ((self.w >> 8) & 0xFF) as u32
    }
    pub fn rb(&self) -> u32 {
        ((self.w >> 20) & 0xFF) as u32
    }
    pub fn rc(&self) -> u32 {
        ((self.w >> 39) & 0xFF) as u32
    }
    pub fn pred(&self) -> u32 {
        ((self.w >> 16) & 7) as u32
    }
    pub fn pred_neg(&self) -> bool {
        (self.w >> 19) & 1 != 0
    }
    pub fn cb_slot(&self) -> u32 {
        ((self.w >> 34) & 0x1F) as u32
    }
    pub fn cb_off(&self) -> u32 {
        (((self.w >> 20) & 0x3FFF) << 2) as u32
    }
    /// Signed 20-bit integer immediate (bits 20..38, sign at 56), as a u32 word.
    pub fn imm20i(&self) -> u32 {
        let mut v = ((self.w >> 20) & 0x7FFFF) as u32;
        if (self.w >> 56) & 1 != 0 {
            v |= 0xFFF80000;
        }
        v
    }
    /// Float immediate: 19 bits at 20 plus the sign at 56 form the top 20 bits of an f32.
    pub fn imm20f(&self) -> u32 {
        let v = (((self.w >> 20) & 0x7FFFF) | (((self.w >> 56) & 1) << 19)) as u32;
        v << 12
    }
    pub fn imm32(&self) -> u32 {
        ((self.w >> 20) & 0xFFFF_FFFF) as u32
    }
}

/// Decode a whole code section. Skips scheduling words; unknown words decode with name None.
pub fn decode_code(code: &[u8]) -> Vec<Inst> {
    let n = code.len() / 8;
    let mut out = Vec::with_capacity(n);
    let mut sched = 0u64;
    for i in 0..n {
        let w = u64::from_le_bytes(code[i * 8..i * 8 + 8].try_into().unwrap());
        if i % 4 == 0 {
            sched = w;
            continue;
        }
        let (name, form) = match match_word(w) {
            Some((n, f)) => (Some(n), f),
            None => (None, ""),
        };
        out.push(Inst {
            addr: (i * 8) as u32,
            w,
            name,
            form,
            sched: ((sched >> (21 * (i % 4 - 1))) & 0x1FFFFF) as u32,
        });
    }
    out
}
