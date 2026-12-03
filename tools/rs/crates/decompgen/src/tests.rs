//! Port of tools/decompgen/test_decompgen.py: hand-encoded A64 words, exact shapes accepted, near misses refused.
use super::*;

const RET: u32 = 0xD65F03C0;
const PC: u64 = 0x7100001000;

fn m(words: &[u32]) -> Option<Spec> {
    let insns: Vec<_> = words.iter().enumerate().map(|(i, &w)| dec::decode(w, PC + 4 * i as u64).unwrap()).collect();
    patterns::matches(&insns, PC)
}

#[test]
fn empty_and_getters() {
    assert_eq!(m(&[RET]).unwrap().pattern, "empty");
    for (w, v) in [(0xF9400800u32, "u64"), (0xB9400800, "u32"), (0x39400400, "u8"), (0x79400400, "u16"), (0x39C00400, "s8w"), (0xB9800400, "s32x"), (0x39800400, "s8x"), (0x79C00400, "s16w")] {
        let s = m(&[w, RET]).unwrap();
        assert_eq!((s.pattern, s.variant.as_str()), ("get", v), "{:x}", w);
    }
    assert!(m(&[0xB9800400, RET]).unwrap().rust_body.contains("as i32 as i64 as u64"));
    let s = m(&[0x39C00400, RET]).unwrap();
    assert!(s.rust_body.contains("as i8 as i32 as u32"));
    assert_eq!((s.base_reg, s.offset, s.nbytes), (0, 1, 1));
    assert!(m(&[0xF8408C00, RET]).is_none());
    assert!(m(&[0xF9400401, RET]).is_none());
    assert_eq!(m(&[0xBD400800, RET]).unwrap().pattern, "vget");
    assert!(m(&[0xF9400800]).is_none());
    assert!(m(&[0xF9400800, 0xD503201F, RET]).is_none());
}

#[test]
fn nullsafe_setters_bool() {
    let s = m(&[0xB4000040, 0xF9400800, RET]).unwrap();
    assert_eq!((s.pattern, s.kind, s.offset), ("get_nullsafe", "NLEAF", 0x10));
    assert!(m(&[0xB4000060, 0xF9400800, RET]).is_none());
    assert!(m(&[0x34000040, 0xF9400800, RET]).is_none());
    assert!(m(&[0xB5000040, 0xF9400800, RET]).is_none());
    let s = m(&[0xB9000401, RET]).unwrap();
    assert_eq!((s.pattern, s.kind, s.base_reg, s.offset, s.nbytes), ("set", "SLEAF", 0, 4, 4));
    assert!(s.rust_body.contains("b as u32"));
    assert!(m(&[0x3900401F, RET]).unwrap().rust_body.contains("guest_st8(a.wrapping_add(delta).wrapping_add(0x10), 0)"));
    assert!(m(&[0xB8004C01, RET]).is_none());
    assert!(m(&[0xB9000408, RET]).is_none());
    assert!(m(&[0x2D000401, RET]).is_none());
    let s = m(&[0x12000028, 0x39010008, RET]).unwrap();
    assert_eq!((s.pattern, s.variant.as_str(), s.kind, s.base_reg, s.offset, s.nbytes), ("set_bool", "w8", "SLEAF", 0, 0x40, 1));
    assert_eq!(s.rust_body, "unsafe { store_low_bit(a.wrapping_add(delta).wrapping_add(0x40), b) };\na");
    assert_eq!(m(&[0x12000049, 0x39000409, RET]).unwrap().rust_body, "unsafe { store_low_bit(a.wrapping_add(delta).wrapping_add(0x1), c) };\na");
    for w in [[0x12000028u32, 0x39004009, RET], [0x12000428, 0x39004008, RET], [0x92400028, 0x39004008, RET], [0x72000028, 0x39004008, RET],
        [0x12000020, 0x39004000, RET], [0x12000028, 0x79004008, RET], [0x12000028, 0x38010C08, RET], [0x12000068, 0x39004008, RET]] {
        assert!(m(&w).is_none(), "{:x?}", w);
    }
    assert!(m(&[0x12000028, 0x39004008]).is_none());
    assert_eq!(manifest_row(0x71002cdf10, 63, &s), "SLEAF(main_0063, 71002cdf10, smrpg_g_set_bool_71002cdf10, 0, 64, 1)");
    assert!(rust_function(0x71002cdf10, &s, None).contains("(a: u64, b: u64, _: u64, delta: u64)"));
}

#[test]
fn constants_add_mov() {
    assert_eq!(m(&[0x52800020, RET]).unwrap().rust_body, "0x1");
    assert_eq!(m(&[0x52824680, 0x72AACF00, RET]).unwrap().rust_body, "0x56781234");
    assert_eq!(m(&[0x2A1F03E0, RET]).unwrap().rust_body, "0");
    assert_eq!(m(&[0x12800000, RET]).unwrap().rust_body, "0xffffffff");
    assert_eq!(m(&[0x92800000, RET]).unwrap().rust_body, "0xffffffffffffffff");
    assert!(m(&[0x52800021, RET]).is_none());
    assert!(m(&[0x72A00000, RET]).is_none());
    assert!(m(&[0x52800020, 0x72800041, RET]).is_none());
    assert_eq!(m(&[0x91006000, RET]).unwrap().rust_body, "a.wrapping_add(0x18)");
    assert_eq!(m(&[0xD1002000, RET]).unwrap().variant, "sub_x");
    assert!(m(&[0xB1006000, RET]).is_none());
    assert_eq!(m(&[0xAA0103E0, RET]).unwrap().rust_body, "b");
    assert_eq!(m(&[0x2A0103E0, RET]).unwrap().rust_body, "u64::from(b as u32)");
    assert_eq!(manifest_row(0x7101347ed8, 207, &m(&[0xB9000401, RET]).unwrap()), "SLEAF(main_0207, 7101347ed8, smrpg_g_set_7101347ed8, 0, 4, 4)");
}

#[test]
fn float_rows() {
    let s = m(&[0xBD401C00, RET]).unwrap();
    assert_eq!((s.pattern, s.kind, s.vkind, s.vreg, s.base_reg, s.offset, s.nbytes), ("vget", "VLEAF", 1, 0, 0, 0x1c, 4));
    assert_eq!(s.rust_body, "unsafe { u64::from(guest_ld32(a.wrapping_add(0x1c))) }");
    let s = m(&[0xFD400800, RET]).unwrap();
    assert_eq!((s.vkind, s.nbytes, s.rust_body.as_str()), (1, 8, "unsafe { guest_ld64(a.wrapping_add(0x10)) }"));
    let s = m(&[0xBD001C00, RET]).unwrap();
    assert_eq!((s.pattern, s.vkind, s.nbytes), ("vset", 2, 4));
    assert!(s.rust_body.contains("guest_st32(a.wrapping_add(delta).wrapping_add(0x1c), vlo as u32)"));
    assert!(rust_function(0x710003f1f0, &s, None).contains("(a: u64, _: u64, _: u64, vlo: u64, delta: u64) -> u64"));
    assert_eq!(m(&[0xFD000800, RET]).unwrap().nbytes, 8);
    for w in [[0x3D400800u32, RET], [0x3DC00800, RET], [0xBD401C10, RET], [0xBC401400, RET]] {
        assert!(m(&w).is_none());
    }
    let s = m(&[0x1E2E1000, RET]).unwrap();
    assert_eq!((s.pattern, s.vkind, s.rust_body.as_str()), ("vconst", 3, "0x3f800000"));
    assert_eq!(m(&[0x1E669000, RET]).unwrap().rust_body, "0x4034000000000000");
    assert_eq!(m(&[0x1E2703E0, RET]).unwrap().rust_body, "0");
    assert_eq!(m(&[0x9E6703E0, RET]).unwrap().variant, "d0_zr");
    assert_eq!(m(&[0x1E2703E2, RET]).unwrap().vreg, 2);
    assert_eq!(m(&[0x6F00E400, RET]).unwrap().variant, "q0_zero");
    assert!(m(&[0x1E2703F1, RET]).is_none());
    assert!(m(&[0x1E2603E0, RET]).is_none());
    assert!(rust_function(0x7100290590, &m(&[0x1E2703E0, RET]).unwrap(), None)
        .contains("fn smrpg_g_vconst_7100290590(_: u64, _: u64, _: u64, _: u64, _: u64) -> u64"));
}

#[test]
fn two_level_and_cmp() {
    assert_eq!(manifest_row(0x710003f1e0, 11, &m(&[0xBD401C00, RET]).unwrap()), "VLEAF(main_0011, 710003f1e0, smrpg_g_vget_710003f1e0, 1, 0, 0, 28, 4, 0)");
    assert_eq!(manifest_row(0x7100171d60, 38, &m(&[0xF9400808, 0xB9401900, RET]).unwrap()), "DLEAF(main_0038, 7100171d60, smrpg_g_get2_7100171d60, 0, 16, 8, 24)");
    assert_eq!(
        manifest_row(0x71002e3158, 63, &m(&[0xF940FC08, 0xBD400900, RET]).unwrap()),
        "VLEAF(main_0063, 71002e3158, smrpg_g_vget2_71002e3158, 4, 0, 0, 504, 8, 8)"
    );
    let s = m(&[0xB9401008, 0x7100011F, 0x1A9F17E0, RET]).unwrap();
    assert_eq!((s.pattern, s.kind, s.variant.as_str(), s.offset, s.nbytes), ("get_cmp", "GLEAF", "u32_eq_imm_w", 0x10, 4));
    assert!(s.rust_body.contains("(v & 0xffffffff) == (0x0 & 0xffffffff)"));
    assert_eq!(m(&[0xB9401008, 0x6B01011F, 0x1A9F17E0, RET]).unwrap().variant, "u32_eq_x1_w");
    assert_eq!(m(&[0xF9400808, 0xF100011F, 0x1A9F17E0, RET]).unwrap().variant, "u64_eq_imm_x");
    for w in [[0xB9401008u32, 0x7100411F, 0x1A9F17E0, RET], [0xB9401008, 0x6B03011F, 0x1A9F17E0, RET], [0xB9400428, 0x6B01011F, 0x1A9F17E0, RET],
        [0xB9401008, 0x7100011F, 0x1A9F27E0, RET], [0xB9401008, 0x7100011F, 0x9A9F17E0, RET], [0xB9401008, 0x3100011F, 0x1A9F17E0, RET],
        [0xB9801008, 0x7100011F, 0x1A9F17E0, RET]] {
        assert!(m(&w).is_none(), "{:x?}", w);
    }
}
