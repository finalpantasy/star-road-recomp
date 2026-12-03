//! Execute C emitted by the lifter on the published crypto and CRC vectors (port of tests/test_lifter_crypto.py).
use lifter::fields::F;
use lifter::gen;
use lifter::insn::{bit_v, emit_op, op_regs};
use lifter::lower::decode_any;
use lifter::ops::{self, K};
use std::collections::BTreeSet;
use std::process::Command;

fn decode(w: u32) -> (&'static str, F) {
    decode_any(w, 0).unwrap_or_else(|e| panic!("{:08x}: {}", w, e.0))
}

/// Words written as 0xXXXXXXXXu in the vector source (regex `(0x[0-9a-f]{8})u\b`).
fn vector_words(src: &str) -> BTreeSet<u32> {
    let b = src.as_bytes();
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i + 11 <= b.len() {
        if b[i] == b'0' && b[i + 1] == b'x' && b[i + 2..i + 10].iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)) && b[i + 10] == b'u' {
            let after = b.get(i + 11).copied();
            if after.map(|c| !(c.is_ascii_alphanumeric() || c == b'_')).unwrap_or(true) {
                out.insert(u32::from_str_radix(&src[i + 2..i + 10], 16).unwrap());
                i += 11;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn vector_adapter(vectors: &str) -> String {
    let mut words = vector_words(vectors);
    words.extend([0x0E22E020, 0x4E22E020, 0x4EE2E020]);
    let mut lines: Vec<String> = vec![
        "#define main run_published_vectors".into(),
        vectors.to_string(),
        "#undef main".into(),
        "#include \"mode_lift.h\"".into(),
        "#include \"ops_gen.h\"".into(),
        "int a64_crypto_exec(v128 *v, uint32_t w) {".into(),
        "    switch (w) {".into(),
    ];
    for word in words {
        let (name, f) = decode(word);
        let (reads, _) = op_regs(name, &f).expect("op_regs");
        lines.push(format!("    case 0x{:08x}: {{", word));
        let regs: BTreeSet<i128> = ops::lookup(name).fields.iter().filter(|x| x.kind == K::Reg && x.rtype == b'v').map(|x| f.get(x.name)).collect();
        for reg in regs {
            let value = if reads & bit_v(reg as u32) != 0 { format!(" = v[{}]", reg) } else { String::new() };
            lines.push(format!("        v128 v{}{};", reg, value));
        }
        let rd = f.get("rd");
        lines.push(format!("        {}", emit_op(name, &f)));
        lines.push(format!("        v[{}] = v{};", rd, rd));
        lines.push("        return 1;".into());
        lines.push("    }".into());
    }
    lines.extend(["    default: return 0;".into(), "    }".into(), "}".into()]);
    lines.join("\n")
}

fn crc_tests() -> String {
    let mut lines: Vec<String> = vec!["static void test_crc(void) {".into(), "    uint64_t x0, x1, x2;".into()];
    let wants = [0xcbf43926u32, 0xe3069283];
    let data = b"123456789";
    for (polynomial, expected) in wants.iter().enumerate() {
        for width in 0..4u32 {
            lines.push("    x1 = UINT64_MAX;".into());
            let chunk = 1usize << width;
            let mut i = 0;
            while i < 8 {
                let word = 0x1AC24020u32 | ((polynomial as u32) << 12) | (width << 10) | (((width == 3) as u32) << 31);
                let (name, f) = decode(word);
                let mut value = 0u64;
                for (k, byte) in data[i..i + chunk].iter().enumerate() {
                    value |= (*byte as u64) << (8 * k);
                }
                if width != 3 {
                    value |= u64::MAX << (chunk * 8);
                }
                lines.push(format!("    x2 = UINT64_C(0x{:x}); {} x1 = x0;", value, emit_op(name, &f)));
                i += chunk;
            }
            let (name, f) = decode(0x1AC24020 | ((polynomial as u32) << 12));
            lines.push(format!("    x2 = 0x39; {}", emit_op(name, &f)));
            lines.push(format!("    CHECK((x0 ^ 0xffffffffu) == 0x{:08x}u, \"CRC variant {}/{}\");", expected, polynomial, chunk));
        }
    }
    lines.push("}".into());
    lines.join("\n")
}

const MAIN: &str = r#"
int main(void) {
    run_published_vectors();
    test_crc();
    v128 v[32] = {0};
    uint8_t a[16] = {3, 0x80, 0, 0, 0, 0, 0, 0, 7, 9};
    uint8_t b[16] = {3, 0x80, 0, 0, 0, 0, 0, 0, 3, 7};
    const uint16_t low[8] = {5, 0x4000};
    const uint16_t high[8] = {9, 63};
    memcpy(&v[1], a, sizeof a);
    memcpy(&v[2], b, sizeof b);
    run(v, 0x0e22e020u);
    CHECK(!memcmp(&v[0], low, sizeof low), "pmull .8b");
    run(v, 0x4e22e020u);
    CHECK(!memcmp(&v[0], high, sizeof high), "pmull2 .16b");
    const uint64_t n[2] = {1, UINT64_C(0x8000000000000000)};
    const uint64_t product[2] = {0, UINT64_C(0x4000000000000000)};
    memcpy(&v[1], n, sizeof n);
    memcpy(&v[2], n, sizeof n);
    run(v, 0x4ee2e020u);
    CHECK(!memcmp(&v[0], product, sizeof product), "pmull2 .2d");
    if (!fails) puts("PASS emitted AES, SHA-1, SHA-256, PMULL and CRC vectors");
    return fails != 0;
}
"#;

#[test]
fn emitted_crypto_and_crc_vectors() {
    let root = gen::repo_root();
    let work = std::path::PathBuf::from(std::env::var("SMRPG_TEST_DIR").unwrap_or_else(|_| "A:/AI/Recomps/smrpg-work/build/t74_lifter_crypto".into()));
    std::fs::create_dir_all(&work).unwrap();
    gen::write_all(&work).unwrap();
    let vectors = std::fs::read_to_string(root.join("tests").join("runtime").join("test_crypto_a64.c")).unwrap().replace("\r\n", "\n");
    let src = work.join("vectors.c");
    let exe = work.join("vectors.exe");
    std::fs::write(&src, format!("{}\n{}{}", vector_adapter(&vectors), crc_tests(), MAIN)).unwrap();
    let r = Command::new("clang").args(["-std=c11", "-O2", "-I"]).arg(root.join("runtime")).arg(&src).arg("-o").arg(&exe).output().expect("clang on PATH");
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let p = Command::new(&exe).output().unwrap();
    assert!(p.status.success(), "{}", String::from_utf8_lossy(&p.stdout));
}
