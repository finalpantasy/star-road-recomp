//! Port of tests/shaderxlate/test_shaderxlate.py: synthetic encodings only, no game data. The corpus
//! slice, former-failure and built-in program checks are covered by the full batch parity run.

use std::path::Path;

use crate::container;
use crate::decoder;
use crate::emit::Emitter;
use crate::ir::*;
use crate::json::Value;
use crate::lift::{self, Compat, Info, Lifter, Program};
use crate::translate;
use crate::jobj;

// ---------------------------------------------------------------- tiny assembler for test programs

fn enc(name: &str, form: &str, f: &[(u32, u64, u32)]) -> u64 {
    let row = decoder::table().rows.iter().find(|r| r.name == name && r.form == form).unwrap_or_else(|| panic!("{} {}", name, form));
    let mut w = row.val;
    for &(pos, val, width) in f {
        w |= (val & ((1u64 << width) - 1)) << pos;
    }
    w
}

fn ins(name: &str, form: &str, rd: u64, ra: u64, rb: Option<u64>, f: &[(u32, u64, u32)]) -> u64 {
    let mut w = enc(name, form, f);
    w |= rd | (ra << 8) | (7 << 16);
    if let Some(rb) = rb {
        w |= rb << 20;
    }
    w
}

fn mov32i(rd: u64, bits: u64) -> u64 {
    ins("mov32i", "I32", rd, 0, None, &[(20, bits, 32), (12, 0xF, 4)])
}

fn fadd_r(rd: u64, ra: u64, rb: u64) -> u64 {
    ins("fadd", "R", rd, ra, Some(rb), &[])
}

fn exit_() -> u64 {
    enc("exit", "-", &[]) | 0xF | (7 << 16)
}

fn bra(rel: i64) -> u64 {
    enc("bra", "-", &[]) | 0xF | (7 << 16) | (((rel as u64) & 0xFF_FFFF) << 20)
}

fn pack_code(words: &[u64]) -> Vec<u8> {
    let mut out: Vec<u64> = Vec::new();
    for grp in words.chunks(3) {
        out.push(0x001F_8000_FC00_07E0);
        let mut g = grp.to_vec();
        while g.len() < 3 {
            g.push(enc("nop", "-", &[]) | (0xF << 8));
        }
        out.extend(g);
    }
    out.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn sph_bytes(w: [u32; 20]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn fs_sph(rt: u32, imap: &[(u32, u32)]) -> Vec<u8> {
    let mut w = [0u32; 20];
    w[0] = 2 | (3 << 5) | (5 << 10);
    for &(i, b) in imap {
        w[(6 + (i >> 2)) as usize] |= b << ((i & 3) * 8);
    }
    w[18] = rt;
    sph_bytes(w)
}

fn vs_sph() -> Vec<u8> {
    let mut w = [0u32; 20];
    w[0] = 1 | (3 << 5) | (1 << 10);
    sph_bytes(w)
}

fn gs_sph(max_vertices: u32, topology: u32, invocations: u32) -> Vec<u8> {
    let mut w = [0u32; 20];
    w[0] = 1 | (3 << 5) | (4 << 10);
    w[2] = invocations << 24;
    w[3] = topology << 24;
    w[4] = max_vertices;
    sph_bytes(w)
}

fn build(stage: &'static str, code: Vec<u8>, sph: &[u8], consts: Vec<u8>) -> Program {
    Program::new(stage, code, sph, consts, "test".to_string()).unwrap()
}

fn spv_ok(spv: &[u8], tag: &str) {
    let tool = translate::spirv_val_path();
    if !Path::new(&tool).exists() {
        return; // python: (None, 'spirv-val not found') passes `ok is not False`
    }
    let p = std::env::temp_dir().join(format!("sxl_test_{}.spv", tag));
    std::fs::write(&p, spv).unwrap();
    let (ok, msg) = translate::validate(&p).unwrap();
    let _ = std::fs::remove_file(&p);
    assert!(ok, "{}", msg);
}

struct Full {
    ops: Vec<Op>,
    block_ops: Vec<Vec<usize>>,
    spv: Vec<u8>,
    em: Emitter,
}

fn full(prog: Program, mode: &'static str) -> Full {
    let (f, info, prog) = lift::lift(prog, Compat::default()).unwrap_or_else(|e| panic!("{}", e.0));
    let ops = f.ops.clone();
    let block_ops = f.blocks.iter().map(|b| b.ops.clone()).collect();
    let mut em = Emitter::new(f, info, prog, mode, Compat::default());
    let spv = em.run().unwrap_or_else(|_| panic!("emit failed"));
    Full { ops, block_ops, spv, em }
}

impl Full {
    fn all(&self) -> Vec<&Op> {
        self.block_ops.iter().flatten().map(|&n| &self.ops[n]).collect()
    }
    fn info(&self) -> &Info {
        self.em.info()
    }
}

fn lift_fn(prog: Program) -> Result<Function, String> {
    lift::lift(prog, Compat::default()).map(|(f, _, _)| f).map_err(|e| e.0)
}

fn ops_of(f: &Function) -> Vec<&Op> {
    f.blocks.iter().flat_map(|b| b.ops.iter()).map(|&n| &f.ops[n]).collect()
}

fn root(f: &Function, mut v: usize) -> &Op {
    while matches!(f.ops[v].op, "bitcast_f" | "bitcast_u" | "fneg" | "fabs") {
        v = f.ops[v].args[0];
    }
    &f.ops[v]
}

fn lift_words_consts(words: &[u64], stage: &'static str, consts: Vec<u8>) -> Result<Function, String> {
    let mut w = words.to_vec();
    w.push(exit_());
    w.push(bra(-8));
    lift_fn(build(stage, pack_code(&w), &fs_sph(0xF, &[]), consts))
}

fn lift_words(words: &[u64]) -> Function {
    lift_words_consts(words, "fs", vec![]).unwrap()
}

fn spv_opcodes(spv: &[u8]) -> Vec<u32> {
    let w: Vec<u32> = spv.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let mut out = vec![];
    let mut k = 5;
    while k < w.len() {
        out.push(w[k] & 0xFFFF);
        k += (w[k] >> 16) as usize;
    }
    out
}

fn spv_words(spv: &[u8]) -> Vec<u32> {
    spv.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn mval(v: &Value, k: &str) -> Value {
    v.get(k).cloned().unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- tests

#[test]
fn decoder_table_unique() {
    let mut seen = std::collections::HashSet::new();
    for r in &decoder::table().rows {
        assert!(seen.insert((r.mask, r.val)), "{}", r.name);
        assert!(decoder::match_word(r.val).is_some());
    }
}

#[test]
fn decoder_known_words() {
    assert_eq!(decoder::match_word(exit_()), Some(("exit", "-")));
    assert_eq!(decoder::match_word(mov32i(1, 0x3F80_0000)), Some(("mov32i", "I32")));
    assert_eq!(decoder::match_word(fadd_r(0, 1, 2)), Some(("fadd", "R")));
    assert_eq!(decoder::match_word(enc("tex_b", "-", &[])).unwrap().0, "tex_b");
    assert_eq!(decoder::match_word(enc("votevtg", "-", &[])).unwrap().0, "votevtg");
}

#[test]
fn decoder_skips_sched_words() {
    let code = pack_code(&[mov32i(0, 1), exit_(), bra(-8)]);
    let insts = decoder::decode_code(&code);
    assert_eq!(insts.iter().map(|i| i.name.unwrap()).collect::<Vec<_>>(), vec!["mov32i", "exit", "bra"]);
    assert_eq!(insts.iter().map(|i| i.addr).collect::<Vec<_>>(), vec![8, 16, 24]);
}

#[test]
fn fs_constant_color_validates() {
    let code = pack_code(&[mov32i(0, 0x3F80_0000), mov32i(1, 0x3F00_0000), mov32i(2, 0), mov32i(3, 0x3F80_0000), exit_(), bra(-8)]);
    let f = full(build("fs", code, &fs_sph(0xF, &[]), vec![]), "structured");
    assert_eq!(f.info().rt_mask, 1);
    spv_ok(&f.spv, "fs_const");
}

#[test]
fn fs_add_two_inputs() {
    let ipa = |rd: u64, a: u64| ins("ipa", "-", rd, 0xFF, Some(0xFF), &[(28, a, 10), (39, 0xFF, 8)]);
    let code = pack_code(&[ipa(4, 0x80), ipa(5, 0x84), fadd_r(0, 4, 5), mov32i(1, 0), mov32i(2, 0), mov32i(3, 0), exit_(), bra(-8)]);
    let f = full(build("fs", code, &fs_sph(0xF, &[(0, 0x0A)]), vec![]), "structured");
    let want: std::collections::BTreeSet<u32> = [0, 1].into_iter().collect();
    assert_eq!(f.info().inputs.len(), 1);
    assert_eq!(f.info().inputs[&0], want);
    spv_ok(&f.spv, "fs_add");
}

fn ast(src: u64, a: u64, n: u64) -> u64 {
    ins("ast", "-", src, 0xFF, None, &[(20, a, 11), (47, n - 1, 2), (39, 0xFF, 8)])
}

#[test]
fn vs_position_invariant() {
    let code = pack_code(&[mov32i(0, 0), mov32i(1, 0), mov32i(2, 0), mov32i(3, 0x3F80_0000), ast(0, 0x70, 4), exit_(), bra(-8)]);
    let f = full(build("vs", code, &vs_sph(), vec![]), "structured");
    assert!(f.info().builtins_out.contains("position"));
    let words = spv_words(&f.spv);
    let mut i = 5;
    let mut decos: std::collections::HashMap<u32, Vec<Vec<u32>>> = Default::default();
    while i < words.len() {
        let n = (words[i] >> 16) as usize;
        let op = words[i] & 0xFFFF;
        if op == 71 {
            decos.entry(words[i + 1]).or_default().push(words[i + 2..i + n].to_vec());
        }
        i += n;
    }
    let pos: Vec<&u32> = decos.iter().filter(|(_, d)| d.contains(&vec![11, 0])).map(|(v, _)| v).collect();
    assert!(!pos.is_empty() && decos[pos[0]].contains(&vec![18]));
    spv_ok(&f.spv, "vs_pos");
}

#[test]
fn vs_unwritten_outputs_default_w1() {
    let code = pack_code(&[mov32i(0, 0), mov32i(1, 0), ast(0, 0x70, 2), ast(0, 0x80, 2), exit_(), bra(-8)]);
    let f = full(build("vs", code, &vs_sph(), vec![]), "structured");
    let w = spv_words(&f.spv);
    let (mut consts, mut comps, mut init, mut builtin, mut names) = (
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
    );
    let mut i = 5;
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        let op = w[i] & 0xFFFF;
        if op == 43 && n == 4 {
            consts.insert(w[i + 2], w[i + 3]);
        } else if op == 44 {
            comps.insert(w[i + 2], w[i + 3..i + n].to_vec());
        } else if op == 59 && n == 5 && w[i + 3] == 3 {
            init.insert(w[i + 2], w[i + 4]);
        } else if op == 71 && w[i + 2] == 11 {
            builtin.insert(w[i + 1], w[i + 3]);
        } else if op == 71 && w[i + 2] == 30 {
            names.insert(w[i + 1], w[i + 3]);
        }
        i += n;
    }
    let pos: Vec<u32> = builtin.iter().filter(|(v, b)| **b == 0 && init.contains_key(*v)).map(|(v, _)| *v).collect();
    let gen: Vec<u32> = names.iter().filter(|(v, l)| **l == 0 && init.contains_key(*v)).map(|(v, _)| *v).collect();
    assert!(!pos.is_empty() && !gen.is_empty());
    for v in [pos[0], gen[0]] {
        let parts = &comps[&init[&v]];
        let vals: Vec<u32> = parts.iter().map(|c| consts[c]).collect();
        assert_eq!(vals, vec![0, 0, 0, 0x3F80_0000]);
    }
    spv_ok(&f.spv, "vs_w1");
}

#[test]
fn vtg_cull_exit_not_taken() {
    let cc_exit = enc("exit", "-", &[]) | 0x1C | (7 << 16);
    let code = pack_code(&[enc("votevtg", "-", &[]), cc_exit, mov32i(3, 0x3F80_0000), ast(0, 0x70, 4), exit_(), bra(-8)]);
    let f = full(build("vs", code, &vs_sph(), vec![]), "structured");
    let outs = f.all().into_iter().filter(|o| o.op == "out").count();
    assert_eq!(outs, 4, "position store must survive the cull exit");
}

#[test]
fn branch_target_on_sched_word() {
    let code = pack_code(&[bra(8 * 2), mov32i(0, 0), mov32i(1, 0), exit_(), bra(-8)]);
    let insts = decoder::decode_code(&code);
    let lf = Lifter::new(build("vs", code, &vs_sph(), vec![]), Compat::default());
    assert_eq!(lf.branch_target(&insts[0]), 0x28);
}

#[test]
fn loop_is_structured() {
    let isetp = ins("isetp", "I", 7, 1, None, &[(20, 4, 19), (49, 1, 3), (39, 7, 3)]);
    let iadd = ins("iadd32i", "I32", 1, 1, None, &[(20, 1, 32)]);
    let bra_p = |rel: i64| enc("bra", "-", &[]) | 0xF | (((rel as u64) & 0xFF_FFFF) << 20);
    let code = pack_code(&[mov32i(1, 0), iadd, isetp, bra_p(0x10 - 0x30), mov32i(0, 0), mov32i(2, 0), mov32i(3, 0), exit_(), bra(-8)]);
    let f = full(build("fs", code, &fs_sph(0x1, &[]), vec![]), "structured");
    assert_eq!(f.em.cf_mode(), "structured", "{:?}", f.em.fallback_reason());
    assert!(spv_opcodes(&f.spv).contains(&246));
    spv_ok(&f.spv, "loop");
}

#[test]
fn dispatcher_fallback_validates() {
    let code = pack_code(&[mov32i(0, 0x3F80_0000), mov32i(1, 0), mov32i(2, 0), mov32i(3, 0), exit_(), bra(-8)]);
    let f = full(build("fs", code, &fs_sph(0xF, &[]), vec![]), "dispatcher");
    assert_eq!(f.em.cf_mode(), "dispatcher");
    spv_ok(&f.spv, "disp");
}

fn c2_handle(rd: u64, tex_off: u64, smp_off: Option<u64>) -> Vec<u64> {
    let mut out = vec![ins("mov", "C", rd, 0, None, &[(20, tex_off >> 2, 14), (34, 2, 5), (39, 0xF, 4)])];
    if let Some(s) = smp_off {
        out.push(ins("lop", "C", rd, rd, None, &[(20, s >> 2, 14), (34, 2, 5), (41, 1, 2), (48, 7, 3)]));
    }
    out
}

#[test]
fn bindless_handle_or_traced() {
    let mov_c = ins("mov", "C", 8, 0, None, &[(20, 0x168 >> 2, 14), (34, 2, 5), (39, 0xF, 4)]);
    let lop_c = ins("lop", "C", 8, 8, None, &[(20, 0x568 >> 2, 14), (34, 2, 5), (41, 1, 2), (48, 7, 3)]);
    let tex = ins("tex_b", "-", 0, 4, Some(8), &[(28, 2, 3), (31, 0xF, 4)]);
    let code = pack_code(&[mov_c, lop_c, mov32i(4, 0), mov32i(5, 0), tex, exit_(), bra(-8)]);
    let f = full(build("fs", code, &fs_sph(0xF, &[]), vec![]), "structured");
    let man = f.em.manifest("k").ok().unwrap();
    let t = match mval(&man, "textures") {
        Value::Arr(a) => a,
        _ => panic!(),
    };
    assert_eq!(t.len(), 1);
    assert_eq!(mval(&t[0], "nvn"), jobj! {"kind" => Value::s("separate"), "index" => Value::Int(0), "sampler_index" => Value::Int(0)});
    assert_eq!(mval(&man, "ubos"), Value::Arr(vec![]), "c[2] handle reads must not become a UBO");
    spv_ok(&f.spv, "bindless");
}

#[test]
fn unsupported_reports_reason() {
    let code = pack_code(&[enc("brx", "-", &[]) | 0xF | (7 << 16), exit_(), bra(-8)]);
    match lift_fn(build("fs", code, &fs_sph(0xF, &[]), vec![])) {
        Err(e) => assert!(e.contains("BRX"), "{}", e),
        Ok(_) => panic!("BRX must fail with a reason"),
    }
}

// ---------------------------------------------------------------- regressions found by the oracle

#[test]
fn ffma_rc_takes_b_from_register() {
    let w = 0x51a0_0618_0027_0a03u64; // FFMA R3, R10, R12, c[6][0x8]
    let i = decoder::decode_code(&pack_code(&[w]))[0].clone();
    let f = lift_words(&[w]);
    let fm: Vec<&Op> = ops_of(&f).into_iter().filter(|o| o.op == "ffma").collect();
    assert_eq!(fm.len(), 1);
    let (b, c) = (root(&f, fm[0].args[1]), root(&f, fm[0].args[2]));
    assert!(b.op == "rget" && b.attr.int() == i.rc() as i64 && i.rc() == 12);
    assert!(c.op == "cbuf" && c.attr.int() == 6);
}

#[test]
fn ffma_fmz_stays_fused() {
    let w = ins("ffma", "R", 1, 2, Some(3), &[(39, 4, 8), (53, 2, 2)]);
    let f = lift_words(&[w]);
    let names: Vec<&str> = ops_of(&f).iter().map(|o| o.op).collect();
    assert!(names.contains(&"ffma") && !names.contains(&"fmul"), "{:?}", names);
}

#[test]
fn hfma2_rc_operands() {
    let w = 0x60a4_8b84_0007_0c0cu64; // HFMA2.MRG_H0 R12, R12, R23, c[1][0x0]
    let i = decoder::decode_code(&pack_code(&[w]))[0].clone();
    let consts: Vec<u8> = [2.0f32, 0.0, 0.0, 0.0].iter().flat_map(|x| x.to_le_bytes()).collect();
    let f = lift_words_consts(&[w], "fs", consts).unwrap();
    let fm: Vec<&Op> = ops_of(&f).into_iter().filter(|o| o.op == "ffma").collect();
    assert_eq!(fm.len(), 2);
    for x in fm {
        let mut b = x.args[1];
        while matches!(f.ops[b].op, "fneg" | "fabs" | "h2f_lo" | "shr" | "bitcast_f") {
            b = f.ops[b].args[0];
        }
        assert!(f.ops[b].op == "rget" && f.ops[b].attr.int() == i.rc() as i64);
        assert_ne!(root(&f, x.args[2]).op, "h2f_lo", "cbuf operand of HFMA2 RC is an f32, not a half pair");
    }
}

#[test]
fn mrg_h1_writes_lane_one() {
    let w = ins("hadd2", "R", 0, 1, Some(2), &[(49, 3, 2)]);
    let f = lift_words(&[w]);
    let packs: Vec<&Op> = ops_of(&f).into_iter().filter(|o| o.op == "f2h_pack").collect();
    assert_eq!(packs.len(), 1);
    let hi = &f.ops[packs[0].args[1]];
    assert!(hi.op == "fadd" && f.ops[hi.args[0]].op == "h2f_lo" && f.ops[f.ops[hi.args[0]].args[0]].op == "shr");
}

#[test]
fn half_results_round_through_fp16() {
    let w1 = ins("hadd2", "R", 0, 1, Some(2), &[]);
    let w2 = ins("hadd2", "R", 3, 0, Some(2), &[(49, 1, 2)]);
    let f = lift_words(&[w1, w2]);
    let n = ops_of(&f).iter().filter(|o| o.op == "h2f_lo" && f.ops[o.args[0]].op == "f2h_pack").count();
    assert!(n > 0, "R0 lane 0 must be unpacked from the packed fp16 value");
}

#[test]
fn fmul_scale_codes() {
    let want = [(1u64, 0.5f32), (2, 0.25), (3, 0.125), (4, 8.0), (5, 4.0), (6, 2.0)];
    for (code, k) in want {
        let w = ins("fmul", "R", 0, 1, Some(2), &[(41, code, 3)]);
        let f = lift_words(&[w]);
        let mut vals = vec![];
        for o in ops_of(&f).into_iter().filter(|o| o.op == "fmul") {
            for &a in &o.args {
                let c = root(&f, a);
                if c.op == "const" {
                    vals.push(c.attr.int());
                }
            }
        }
        assert!(vals.contains(&(k.to_bits() as i64)), "{} {:?}", code, vals);
    }
}

#[test]
fn iadd_carry_chain() {
    let cc = ins("iadd", "R", 0, 1, Some(2), &[(47, 1, 1)]);
    let x = ins("iadd", "R", 3, 4, Some(5), &[(43, 1, 1)]);
    let f = full(build("fs", pack_code(&[cc, x, exit_(), bra(-8)]), &fs_sph(0xF, &[]), vec![]), "structured");
    let ops = f.all();
    assert!(ops.iter().any(|o| o.op == "icmp" && matches!(o.attr, Attr::S("ult"))));
    assert!(ops.iter().any(|o| o.op == "select"));
    spv_ok(&f.spv, "iadd_cc");
}

#[test]
fn i2f_f16_result() {
    let w = ins("i2f", "R", 0, 0, Some(1), &[(8, 1, 2), (10, 2, 2)]);
    let f = lift_words(&[w]);
    let packs: Vec<&Op> = ops_of(&f).into_iter().filter(|o| o.op == "f2h_pack").collect();
    assert!(packs.len() == 1 && matches!(f.ops[packs[0].args[0]].op, "u2f" | "s2f"));
}

#[test]
fn fset_cc_drives_neu_branch() {
    let fset = 0x5882_8380_0ff7_0affu64; // FSET.CC RZ, R10, RZ
    let br = (bra(8) & !0x1F) | 13;
    let f = lift_words(&[fset, br, mov32i(0, 0)]);
    let ops = ops_of(&f);
    assert!(ops.iter().any(|o| o.op == "pset" && o.attr.int() == P_ZF as i64));
    assert!(ops.iter().any(|o| o.op == "pset" && o.attr.int() == P_NF as i64));
    assert!(f.blocks.iter().any(|b| matches!(b.term, Term::Cbr(..))));
}

#[test]
fn ldg_through_storage_descriptor() {
    let lo = 0x4c10_8000_0447_000cu64; // IADD.CC R12, R0, c[0][0x110]
    let hi = 0x4c10_0800_0457_ff0du64; // IADD.X  R13, RZ, c[0][0x114]
    let ldg = 0xeed5_a000_0007_0c00u64 | (8 << 20); // LDG.E.64 R0, [R12 + 0x8]
    let f = full(build("fs", pack_code(&[lo, hi, ldg, exit_(), bra(-8)]), &fs_sph(0xF, &[]), vec![]), "structured");
    let all = f.all();
    let sl: Vec<&&Op> = all.iter().filter(|o| o.op == "sload").collect();
    assert!(sl.len() == 2 && sl.iter().all(|o| o.attr.int() == 0));
    assert!(all.iter().any(|o| o.op == "and" && f.ops[o.args[1]].op == "const" && f.ops[o.args[1]].attr.int() == 0xFFFF_FF00), "base not aligned down");
    let man = f.em.manifest("t").ok().unwrap();
    let s = match mval(&man, "ssbos") {
        Value::Arr(a) => a,
        _ => panic!(),
    };
    assert_eq!(s.len(), 1);
    let b = mval(&s[0], "binding");
    assert_eq!(
        s[0],
        jobj! {"binding" => b, "desc" => jobj!{"cbuf" => Value::Int(0), "offset" => Value::Int(0x110)}, "nvn_index" => Value::Int(0),
               "write" => Value::Bool(false), "base_align" => Value::Int(256)}
    );
    spv_ok(&f.spv, "ldg");
}

#[test]
fn ldg_untraced_base_uses_only_descriptor() {
    let lo = 0x4c10_8000_0447_000cu64;
    let ldg = 0xeed4_a000_0007_0c00u64; // LDG.E.32 R0, [R12]
    let f = lift_words(&[lo, bra(0), ldg]);
    let attrs: Vec<i64> = ops_of(&f).iter().filter(|o| o.op == "sload").map(|o| o.attr.int()).collect();
    assert_eq!(attrs, vec![0]);
    assert!(lift_words_consts(&[ldg], "fs", vec![]).is_err(), "LDG without a descriptor should be unsupported");
}

const GS_PROLOGUE: [u64; 5] = [0xf0c8_0000_01d7_000d, 0x5f04_7f80_20d7_0d00, 0x50f4_1ba0_6ff7_0d07, 0xefd0_0000_0007_0004, 0x0108_0000_0000_f004];

#[test]
fn vmad_selects_bytes() {
    let mut w = GS_PROLOGUE[..2].to_vec();
    w.push(0xeff0_0000_0647_ff00);
    let f = lift_words_consts(&w, "vs", vec![]).unwrap();
    let mut bfes: Vec<i64> = ops_of(&f)
        .iter()
        .filter(|o| o.op == "bfe_u" && f.ops[o.args[1]].op == "const" && f.ops[o.args[2]].op == "const" && f.ops[o.args[2]].attr.int() == 8)
        .map(|o| f.ops[o.args[1]].attr.int())
        .collect();
    bfes.sort();
    assert_eq!(&bfes[..2], &[0, 16]);
}

#[test]
fn gs_vertex_reads_emit_and_cut() {
    let mut words = GS_PROLOGUE.to_vec();
    words.extend([0xefd8_0200_0707_ff02, 0xefd8_0000_0807_ff03, 0xeff0_0000_0707_ff02, 0xeff0_0000_0807_ff03, 0xfbe0_0080_0ff7_0000, 0xfbe0_0100_0ff7_0000]);
    words.push(exit_());
    words.push(bra(-8));
    let f = full(build("gs", pack_code(&words), &gs_sph(3, 7, 1), vec![]), "structured");
    let all = f.all();
    assert_eq!(all.iter().filter(|o| o.op == "gs_emit").count(), 1);
    assert_eq!(all.iter().filter(|o| o.op == "gs_cut").count(), 1);
    assert!(all.iter().filter(|o| o.op == "in").all(|o| !o.args.is_empty()), "per-vertex reads must carry the vertex index");
    let g = mval(&f.em.manifest("t").ok().unwrap(), "geometry");
    assert_eq!(
        g,
        jobj! {"input" => Value::s("triangles"), "input_vertices" => Value::Int(3), "output" => Value::s("triangle_strip"),
               "max_vertices" => Value::Int(3), "invocations" => Value::Int(1)}
    );
    spv_ok(&f.spv, "gs");
}

#[test]
fn vsetp_compares_selected_bytes() {
    let w = [GS_PROLOGUE[0], GS_PROLOGUE[2]];
    let f = lift_words_consts(&w, "vs", vec![]).unwrap();
    let cmps: Vec<&Op> = ops_of(&f).into_iter().filter(|o| o.op == "icmp").collect();
    assert!(cmps.iter().any(|c| root(&f, c.args[0]).op == "bfe_u" || f.ops[c.args[0]].op == "bfe_u"));
}

const TXQ_B: u64 = 0xdf50_0001_8047_0000;
const TXQ_BOUND: u64 = 0xdf48_0483_8047_0000;
const SUST_B_3D: u64 = 0xeb20_038a_00f7_0400;

fn txq_mask(w: u64, mask: u64) -> u64 {
    (w & !(0xF << 31)) | (mask << 31)
}

fn textures(man: &Value) -> Vec<Value> {
    match mval(man, "textures") {
        Value::Arr(a) => a,
        _ => panic!(),
    }
}

#[test]
fn txq_b_size_query() {
    let txq = TXQ_B | (4 << 8);
    let mut w = c2_handle(4, 0x168, Some(0x568));
    w.extend([mov32i(5, 0), txq, exit_(), bra(-8)]);
    let f = full(build("fs", pack_code(&w), &fs_sph(0xF, &[]), vec![]), "structured");
    let mut comps: Vec<u32> = f.all().iter().filter(|o| o.op == "txq").map(|o| match o.attr {
        Attr::Txq { comp, .. } => comp,
        _ => panic!(),
    }).collect();
    comps.sort();
    assert_eq!(comps, vec![0, 1]);
    let t = textures(&f.em.manifest("k").ok().unwrap());
    assert_eq!(t.len(), 1);
    assert_eq!(mval(&t[0], "dim"), Value::s("2d"));
    assert_eq!(mval(&t[0], "nvn"), jobj! {"kind" => Value::s("separate"), "index" => Value::Int(0), "sampler_index" => Value::Int(0)});
    assert!(spv_opcodes(&f.spv).contains(&103), "no OpImageQuerySizeLod");
    spv_ok(&f.spv, "txq1");
}

#[test]
fn txq_b_levels_and_absent_depth() {
    let txq = txq_mask(TXQ_B | (4 << 8), 0xC);
    let mut w = c2_handle(4, 0x168, Some(0x568));
    w.extend([mov32i(5, 0), txq, exit_(), bra(-8)]);
    let f = full(build("fs", pack_code(&w), &fs_sph(0xF, &[]), vec![]), "structured");
    let mut comps: Vec<u32> = f.all().iter().filter(|o| o.op == "txq").map(|o| match o.attr {
        Attr::Txq { comp, .. } => comp,
        _ => panic!(),
    }).collect();
    comps.sort();
    assert_eq!(comps, vec![2, 3]);
    let dims = |m: &Value| textures(m).iter().map(|t| mval(t, "dim")).collect::<Vec<_>>();
    assert_eq!(dims(&f.em.manifest("k").ok().unwrap()), vec![Value::s("3d")]);
    let ops = spv_opcodes(&f.spv);
    assert!(ops.contains(&106) && ops.contains(&103));
    spv_ok(&f.spv, "txq2");
    let tld = ins("tld_b", "-", 8, 0, Some(4), &[(28, 2, 3), (31, 0xF, 4)]);
    let mut w = c2_handle(4, 0x168, Some(0x568));
    w.extend([mov32i(5, 0), txq, tld, exit_(), bra(-8)]);
    let f = full(build("fs", pack_code(&w), &fs_sph(0xF, &[]), vec![]), "structured");
    assert_eq!(dims(&f.em.manifest("k").ok().unwrap()), vec![Value::s("2d")]);
    let ops = spv_opcodes(&f.spv);
    assert!(ops.contains(&106) && !ops.contains(&103));
    spv_ok(&f.spv, "txq3");
}

#[test]
fn txq_b_shares_fetch_binding() {
    let tld = ins("tld_b", "-", 8, 0, Some(4), &[(28, 2, 3), (31, 0xF, 4)]);
    let mut w = c2_handle(4, 0x170, Some(0x570));
    w.extend([mov32i(5, 0), TXQ_B | (4 << 8), tld, exit_(), bra(-8)]);
    let f = full(build("fs", pack_code(&w), &fs_sph(0xF, &[]), vec![]), "structured");
    let t = textures(&f.em.manifest("k").ok().unwrap());
    assert_eq!(t.len(), 1);
    assert_eq!(mval(&t[0], "nvn"), jobj! {"kind" => Value::s("separate"), "index" => Value::Int(1), "sampler_index" => Value::Int(1)});
    spv_ok(&f.spv, "txq4");
}

#[test]
fn compute_bound_txq_and_sust_image() {
    let mut w = vec![mov32i(0, 0), TXQ_BOUND];
    w.extend(c2_handle(7, 0x120, None));
    w.extend([mov32i(4, 1), mov32i(5, 2), mov32i(6, 3), SUST_B_3D, exit_(), bra(-8)]);
    let mut prog = build("cs", pack_code(&w), &[], vec![]);
    prog.local_size = Some((4, 4, 4));
    let f = full(prog, "structured");
    let man = f.em.manifest("k").ok().unwrap();
    let imgs = match mval(&man, "images") {
        Value::Arr(a) => a,
        _ => panic!(),
    };
    assert_eq!(imgs.len(), 1);
    let b = mval(&imgs[0], "binding");
    assert_eq!(
        imgs[0],
        jobj! {"binding" => b, "dim" => Value::s("3d"), "format" => Value::s("unknown"),
               "handle" => jobj!{"cbuf" => Value::Int(2), "offset" => Value::Int(0x120)},
               "nvn" => jobj!{"kind" => Value::s("image"), "index" => Value::Int(0)}}
    );
    assert!(textures(&man).is_empty());
    assert_eq!(mval(&man, "local_size"), Value::Arr(vec![Value::Int(4), Value::Int(4), Value::Int(4)]));
    let ops = spv_opcodes(&f.spv);
    assert!(ops.contains(&104) && ops.contains(&99) && ops.contains(&51), "need OpImageQuerySize, OpImageWrite, OpSpecConstantComposite");
    spv_ok(&f.spv, "cs");
}

#[test]
fn control_section_stage_and_local_size() {
    let mut c = vec![0u8; 0x880];
    c[0x714..0x718].copy_from_slice(&5u32.to_le_bytes());
    for (k, v) in [8u32, 8, 1].iter().enumerate() {
        c[0x748 + 4 * k..0x74c + 4 * k].copy_from_slice(&v.to_le_bytes());
    }
    assert_eq!(container::nvn_stage(&c), Some("cs"));
    assert_eq!(container::local_size(&c), Ok((8, 8, 1)));
    c[0x714..0x718].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(container::nvn_stage(&c), Some("fs"));
    for (k, v) in [64u32, 64, 1].iter().enumerate() {
        c[0x748 + 4 * k..0x74c + 4 * k].copy_from_slice(&v.to_le_bytes());
    }
    assert!(container::local_size(&c).is_err(), "4096 invocations accepted");
}
