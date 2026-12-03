//! Bounded recovery tests for separate address calculation and table loads (port of tests/test_lifter_jump_tables.py).
use lifter::insn::decode_range;
use lifter::jt::{cfg_preds, match_compact_dataflow, match_compact_jump_table, match_split_jump_table, Jt};
use std::collections::{HashMap, HashSet};

const BASE: u64 = 0x100000;
const TABLE: u64 = BASE + 0x100;

fn words() -> Vec<u32> {
    vec![
        0x10000808, // adr x8, TABLE
        0x10000069, // adr x9, instruction 4
        0x7100041F, // cmp w0, #1
        0x540000C8, // b.hi instruction 9
        0x8B20490A, // add x10, x8, w0, uxtw #2
        0xB980014B, // ldrsw x11, [x10]
        0x8B0B012C, // add x12, x9, x11
        0xD61F0180, // br x12
        0xD65F03C0, // ret
        0xD65F03C0, // ret
    ]
}

fn set(v: &[u64]) -> HashSet<u64> {
    v.iter().copied().collect()
}

fn split_match(w: &[u32], entries: &[u64], values: &[i64], forbidden: &[u64]) -> Option<Jt> {
    let end = BASE + w.len() as u64 * 4;
    let insns = decode_range(w, BASE, BASE, end);
    let data: HashMap<u64, i128> = values.iter().enumerate().map(|(i, v)| (TABLE + i as u64 * 4, (*v as u32) as i128)).collect();
    let rd = |addr: u64, size: usize| if size == 4 { data.get(&addr).copied() } else { None };
    let valid = |a: u64| !forbidden.contains(&a);
    match_split_jump_table(&insns, 7, &rd, (BASE, end), &set(entries), &valid)
}

fn split_default() -> Option<Jt> {
    split_match(&words(), &[BASE], &[-12, 16], &[])
}

#[test]
fn split_unsigned_guard_and_signed_offsets() {
    assert_eq!(split_default(), Some((0, 0, vec![BASE + 4, BASE + 32])));
}

#[test]
fn split_load_then_sign_extend_in_add() {
    let mut w = words();
    w[5] = 0xB940014B; // ldr w11
    w[6] = 0x8B2BC12C; // add x12, x9, w11, sxtw
    assert_eq!(split_match(&w, &[BASE], &[-12, 16], &[]), split_default());
}

#[test]
fn split_unguarded_and_bypassed() {
    let mut w = words();
    w[3] = 0xD503201F; // nop instead of b.hi
    assert_eq!(split_match(&w, &[BASE], &[-12, 16], &[]), None);
    assert_eq!(split_match(&words(), &[BASE, BASE + 16], &[-12, 16], &[]), None);
    assert_eq!(split_match(&words(), &[BASE, BASE + 28], &[-12, 16], &[]), None);
}

#[test]
fn split_guard_on_stale_value() {
    let mut w = words();
    w[4] |= 1 << 16; // the address calculation uses w1
    assert_eq!(split_match(&w, &[BASE], &[-12, 16], &[]), None);
}

#[test]
fn split_wrong_scale() {
    let mut w = words();
    w[4] ^= 1 << 10; // uxtw #3 for 4-byte entries
    assert_eq!(split_match(&w, &[BASE], &[-12, 16], &[]), None);
}

#[test]
fn split_unreadable_or_invalid_target() {
    for v in [vec![-12], vec![-12, 17], vec![-12, 28]] {
        assert_eq!(split_match(&words(), &[BASE], &v, &[]), None);
    }
    assert_eq!(split_match(&words(), &[BASE], &[-12, 16], &[BASE + 32]), None);
}

fn adr(rd: u32, pc: u64, target: u64) -> u32 {
    let off = target as i64 - pc as i64;
    (0x10000000u32) | (((off & 3) as u32) << 29) | ((((off >> 2) & 0x7FFFF) as u32) << 5) | rd
}

fn bhi(pc: u64, target: u64) -> u32 {
    0x54000008 | ((((target as i64 - pc as i64) >> 2) & 0x7FFFF) as u32) << 5
}

fn cmp_w(rn: u32, imm: u32) -> u32 {
    0x7100001F | imm << 10 | rn << 5
}

const NOP: u32 = 0xD503201F;
const RET: u32 = 0xD65F03C0;
const MOV_W9_W1: u32 = 0x2A0103E9;
const AND_W9_W1_3: u32 = 0x12000429;
const LDRB: u32 = 0x38606800;
const LDRH: u32 = 0x78607800;
const ADD_LSL2: u32 = 0x8B000800;
const BR_X11: u32 = 0xD61F0160;
const CTAB: u64 = BASE + 0x100;

fn compact_words(load: u32, index: Option<Vec<u32>>, guard: Option<Vec<u32>>) -> Vec<u32> {
    let guard = guard.unwrap_or_else(|| vec![cmp_w(1, 3), bhi(BASE + 8, BASE + 48)]);
    let index = index.unwrap_or_else(|| vec![MOV_W9_W1]);
    let mut head = vec![adr(10, BASE, CTAB)];
    head.extend(guard);
    head.extend(index);
    let n = head.len() as u64;
    let mut w = head;
    w.push(adr(11, BASE + 4 * n, BASE + 4 * (n + 4)));
    w.push(load | 9 << 16 | 10 << 5 | 12);
    w.push(ADD_LSL2 | 12 << 16 | 11 << 5 | 11);
    w.push(BR_X11);
    w.extend([RET; 5]);
    w
}

fn br_index(insns: &[lifter::insn::Insn]) -> usize {
    insns.iter().position(|x| x.nm == Some("br")).unwrap()
}

fn default_data() -> HashMap<u64, i128> {
    (0..4).map(|i| (CTAB + i, i as i128)).collect()
}

fn cmatch(w: &[u32], entries: &[u64], data: &HashMap<u64, i128>, forbidden: &[u64]) -> Option<Jt> {
    let end = BASE + w.len() as u64 * 4;
    let insns = decode_range(w, BASE, BASE, end);
    let idx = br_index(&insns);
    let rd = |addr: u64, _size: usize| data.get(&addr).copied();
    let valid = |a: u64| !forbidden.contains(&a);
    match_compact_jump_table(&insns, idx, &rd, (BASE, end), &set(entries), &valid)
}

fn ctargets(w: &[u32]) -> Option<Jt> {
    let base = BASE + 4 * (w.len() as u64 - 5);
    Some((0, 0, (0..4).map(|i| base + 4 * i).collect()))
}

#[test]
fn compact_guarded_byte_table() {
    let w = compact_words(LDRB, None, None);
    assert_eq!(cmatch(&w, &[BASE], &default_data(), &[]), ctargets(&w));
}

#[test]
fn compact_conditional_compare_guard() {
    let mut guard = vec![0xF100011F, 0x7A430800 | 1 << 12 | 1 << 5 | 2, bhi(BASE + 12, BASE + 52)];
    let w = compact_words(LDRB, None, Some(guard.clone()));
    assert_eq!(cmatch(&w, &[BASE], &default_data(), &[]), ctargets(&w));
    guard[1] = 0x7A430800 | 1 << 12 | 1 << 5;
    assert_eq!(cmatch(&compact_words(LDRB, None, Some(guard)), &[BASE], &default_data(), &[]), None);
}

#[test]
fn compact_mask_bounds_the_index() {
    let w = compact_words(LDRB, Some(vec![AND_W9_W1_3]), Some(vec![NOP]));
    assert_eq!(cmatch(&w, &[BASE], &default_data(), &[]), ctargets(&w));
}

#[test]
fn compact_halfword_table() {
    let w = compact_words(LDRH, None, Some(vec![cmp_w(1, 3), bhi(BASE + 8, BASE + 48)]));
    let data: HashMap<u64, i128> = (0..4).map(|i| (CTAB + 2 * i, i as i128)).collect();
    assert_eq!(cmatch(&w, &[BASE], &data, &[]), ctargets(&w));
}

#[test]
fn compact_rejects_missing_or_wrong_guard() {
    let d = default_data();
    for g in [
        vec![NOP, NOP],
        vec![cmp_w(2, 3), bhi(BASE + 8, BASE + 48)],
        vec![cmp_w(1, 3), NOP],
        vec![cmp_w(1, 3), bhi(BASE + 8, BASE + 20)],
    ] {
        assert_eq!(cmatch(&compact_words(LDRB, None, Some(g)), &[BASE], &d, &[]), None);
    }
}

#[test]
fn compact_rejects_bypassed_guard_and_bad_targets() {
    let w = compact_words(LDRB, None, None);
    assert_eq!(cmatch(&w, &[BASE, BASE + 16], &default_data(), &[]), None);
    let outside: HashMap<u64, i128> = [(CTAB, 0), (CTAB + 1, 1), (CTAB + 2, 2), (CTAB + 3, 40)].into_iter().collect();
    assert_eq!(cmatch(&w, &[BASE], &outside, &[]), None);
    let unreadable: HashMap<u64, i128> = [(CTAB, 0), (CTAB + 1, 1), (CTAB + 2, 2)].into_iter().collect();
    assert_eq!(cmatch(&w, &[BASE], &unreadable, &[]), None);
    assert_eq!(cmatch(&w, &[BASE], &default_data(), &[BASE + 4 * (w.len() as u64 - 5)]), None);
}

// ---------------------------------------------------------------- dataflow
fn b_(pc: u64, target: u64) -> u32 {
    0x14000000 | ((((target as i64 - pc as i64) >> 2) & 0x3FFFFFF) as u32)
}

fn cbz_x(rt: u32, pc: u64, target: u64) -> u32 {
    0xB4000000 | ((((target as i64 - pc as i64) >> 2) & 0x7FFFF) as u32) << 5 | rt
}

const ADD_W1_1: u32 = 0x11000421;
const MOV_X10_X3: u32 = 0xAA0303EA;
const CTAB2: u64 = BASE + 0x180;

fn build(pre: &[u32]) -> (Vec<u32>, usize) {
    let n = pre.len();
    let mut w = pre.to_vec();
    w.push(adr(11, BASE + 4 * n as u64, BASE + 4 * (n as u64 + 4)));
    w.push(LDRB | 9 << 16 | 10 << 5 | 12);
    w.push(ADD_LSL2 | 12 << 16 | 11 << 5 | 11);
    w.push(BR_X11);
    w.extend([RET; 5]);
    (w, n)
}

fn run_df(w: &[u32], entries: &[u64], data: &HashMap<u64, i128>) -> (Option<Jt>, Option<Jt>) {
    let end = BASE + w.len() as u64 * 4;
    let insns = decode_range(w, BASE, BASE, end);
    let pos: HashMap<u64, usize> = insns.iter().enumerate().map(|(i, x)| (x.a, i)).collect();
    let idx = br_index(&insns);
    let rd = |addr: u64, _size: usize| data.get(&addr).copied();
    let valid = |_a: u64| true;
    let es = set(entries);
    let lin = match_compact_jump_table(&insns, idx, &rd, (BASE, end), &es, &valid);
    let df = match_compact_dataflow(&insns, &pos, &cfg_preds(&insns, &pos), idx, &rd, (BASE, end), &es, &valid);
    (lin, df.map(|d| d.result))
}

fn expect(w: &[u32]) -> Option<Jt> {
    ctargets(w)
}

fn exit_of(n_pre: usize) -> u64 {
    BASE + 4 * (n_pre as u64 + 4 + 4)
}

#[test]
fn df_base_and_guard_in_earlier_block() {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, MOV_W9_W1, b_(BASE + 16, BASE + 20)];
    pre[2] = bhi(BASE + 8, exit_of(pre.len()));
    let (w, _) = build(&pre);
    let (lin, df) = run_df(&w, &[BASE], &default_data());
    assert_eq!(lin, None);
    assert_eq!(df, expect(&w));
}

#[test]
fn df_diamond_where_both_paths_agree() {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, MOV_W9_W1, cbz_x(2, BASE + 16, BASE + 28), NOP, b_(BASE + 24, BASE + 32), NOP];
    pre[2] = bhi(BASE + 8, exit_of(pre.len()));
    let (w, _) = build(&pre);
    let (lin, df) = run_df(&w, &[BASE], &default_data());
    assert_eq!(lin, None);
    assert_eq!(df, expect(&w));
}

#[test]
fn df_rejects_two_reaching_bases() {
    let mut pre = vec![cmp_w(1, 3), 0, MOV_W9_W1, cbz_x(2, BASE + 12, BASE + 24), adr(10, BASE + 16, CTAB), b_(BASE + 20, BASE + 28), adr(10, BASE + 24, CTAB2), NOP];
    pre[1] = bhi(BASE + 4, exit_of(pre.len()));
    let (w, _) = build(&pre);
    let mut data = default_data();
    for (i, v) in [3, 2, 1, 0].iter().enumerate() {
        data.insert(CTAB2 + i as u64, *v);
    }
    assert_eq!(run_df(&w, &[BASE], &data).1, None);
}

#[test]
fn df_rejects_guard_bypassed_on_one_path() {
    let mut pre = vec![adr(10, BASE, CTAB), MOV_W9_W1, cbz_x(2, BASE + 8, BASE + 20), cmp_w(1, 3), 0];
    pre[4] = bhi(BASE + 16, exit_of(pre.len()));
    let (w, _) = build(&pre);
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, None);
}

#[test]
fn df_rejects_register_redefined_after_guard() {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, ADD_W1_1, MOV_W9_W1, b_(BASE + 16, BASE + 20)];
    pre[2] = bhi(BASE + 8, exit_of(pre.len()));
    let (w, _) = build(&pre);
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, None);
}

#[test]
fn df_rejects_table_base_redefined() {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, MOV_W9_W1, MOV_X10_X3, b_(BASE + 20, BASE + 24)];
    pre[2] = bhi(BASE + 8, exit_of(pre.len()));
    let (w, _) = build(&pre);
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, None);
}

#[test]
fn df_rejects_unknown_entry_into_the_middle() {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, MOV_W9_W1, b_(BASE + 16, BASE + 20)];
    pre[2] = bhi(BASE + 8, exit_of(pre.len()));
    let (w, _) = build(&pre);
    assert_eq!(run_df(&w, &[BASE, BASE + 12], &default_data()).1, None);
}

#[test]
fn df_rejects_guard_taken_edge_only() {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, MOV_W9_W1];
    let n = pre.len() as u64;
    pre[2] = bhi(BASE + 8, BASE + 4 * n);
    let (w, _) = build(&pre);
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, None);
}

#[test]
fn df_callee_saved_base_survives_a_call() {
    fn words(base_reg: u32) -> Vec<u32> {
        let mut pre = vec![adr(base_reg, BASE, CTAB), 0x94000001, cmp_w(1, 3), 0, MOV_W9_W1];
        let n = pre.len();
        pre[3] = bhi(BASE + 12, exit_of(n));
        let mut w = pre;
        w.push(adr(11, BASE + 4 * n as u64, BASE + 4 * (n as u64 + 4)));
        w.push(LDRB | 9 << 16 | base_reg << 5 | 12);
        w.push(ADD_LSL2 | 12 << 16 | 11 << 5 | 11);
        w.push(BR_X11);
        w.extend([RET; 5]);
        w
    }
    let w = words(19);
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, expect(&w));
    assert_eq!(run_df(&words(10), &[BASE], &default_data()).1, None);
}

#[test]
fn df_narrow_load_index_is_zero_extended() {
    let mut pre = vec![adr(10, BASE, CTAB), 0x79400028, 0x71000D1F, 0];
    let n = pre.len();
    pre[3] = bhi(BASE + 12, exit_of(n));
    let mut w = pre;
    w.push(adr(11, BASE + 4 * n as u64, BASE + 4 * (n as u64 + 4)));
    w.push(LDRB | 8 << 16 | 10 << 5 | 12);
    w.push(ADD_LSL2 | 12 << 16 | 11 << 5 | 11);
    w.push(BR_X11);
    w.extend([RET; 5]);
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, expect(&w));
}

fn orphan_words() -> Vec<u32> {
    let mut pre = vec![adr(10, BASE, CTAB), cmp_w(1, 3), 0, MOV_W9_W1];
    let n = pre.len();
    pre[2] = bhi(BASE + 8, exit_of(n));
    let (mut w, n) = build(&pre);
    w[n + 4] = b_(BASE + 4 * (n as u64 + 4), BASE + 12);
    w
}

#[test]
fn df_table_target_loop_back_is_resolved() {
    let w = orphan_words();
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, expect(&w));
}

#[test]
fn df_rejects_orphan_block_that_is_not_a_target() {
    let mut w = orphan_words();
    let pc = BASE + 4 * w.len() as u64;
    w.push(b_(pc, BASE + 12));
    assert_eq!(run_df(&w, &[BASE], &default_data()).1, None);
}
