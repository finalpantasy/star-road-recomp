---
id: task-74
title: Port the lifter to Rust (D-015)
status: In Progress
depends: D-015
---

## Scope

The ARM64 lifter in `tools/lifter/` (decoder, IR lowering, SIMD and crypto ops, jump tables, eh tables, inventory, coverage, gen, build/link driver) and its tests (`tests/test_lifter.py`, `tests/test_lifter_jump_tables.py`, `tests/test_lifter_crypto.py`, `tests/test_crypto_a64.py`). Parity bar: the generated C for every module is byte-identical to the Python lifter's, and `link.rsp` matches.

## Acceptance

- Rust crate(s) under `tools/rs/crates/`, release build, `cargo clippy` and `cargo test` clean for those crates.
- Parity: on the same real inputs, the Rust tool gives byte-identical output (or an identical JSON report) to the Python it replaces. Every difference is diagnosed and fixed, never waved through. Evidence table in this card.
- Timing: Python versus Rust wall time for each tool on the same input, in this card.
- Same command-line interface and report format where other tools or `tools/check-config.json` call it, or a documented replacement line.
- The Python stays in place until the lead wires the Rust version in; list here which Python files the port replaces.
- No Python left in the ported path unless a needed library is Python-only (name it and why).

## Result (2026-12-03): the whole lifter is ported; parity proven on the real modules

Crate `tools/rs/crates/lifter` (package `smrpg-lifter`, library `lifter`, binary `lifter.exe`, no dependencies). Modules: `dec` (decoder), `lower` plus `simd_a`, `simd_b` (IR lowering, crypto, CRC, PMULL), `ops` plus `ops_table` (the 129 op specs, generated once from the Python), `insn`, `jt` (split, compact and dataflow jump-table matchers), `eh` (eh_frame_hdr and LSDA tables), `lift` (the function lifter), `inventory`, `gen` (ops_gen.h, interp_gen.inc, IR records), `build` (chunking, synthetic-entry passes, report JSON, regs.c, compile, link, status, coverage), `json`, `sha256` (SHA extensions with a checked scalar fallback), `tests_rt` (test runners). Tests: `tests/jump_tables.rs` (24 tests, port of test_lifter_jump_tables.py), `tests/crypto.rs` (port of test_lifter_crypto.py, compiles the emitted C with clang and runs it), unit tests in `sha256.rs`.

### Python files the port replaces (they stay until the lead wires the Rust in)

`tools/lifter/build.py`, `coverage.py`, `dec.py`, `eh_tables.py`, `gen.py`, `inventory.py`, `lift.py`, `lower.py`, `lower_crypto.py`, `lower_simd_a.py`, `lower_simd_b.py`, `ops.py`, `ops_crypto.py`, `ops_simd_a.py`, `ops_simd_b.py`; `tests/test_lifter.py`, `tests/test_lifter_jump_tables.py`, `tests/test_lifter_crypto.py`, `tests/test_crypto_a64.py`. The parts of `tools/il2cpp/ehframe.py` and `functions.py` that the lifter imports (FDE table parse, `find_code_gaps`, `split_gap_functions`) are re-implemented in `eh.rs` and `inventory.rs`; the rest of those two files belongs to task-77.

Not ported (not lifter code): `tools/lifter/check_generic_slots.py` and `run_boot.py` (one-off diagnostics). Python callers that still import the Python modules as a library: `tests/oracle/oracle.py` (imports lift, lower, gen; the Unicorn oracle stays Python) and `tools/decompgen/generate.py` (task-77).

### Command lines

Global options go before the command: `--build DIR` (default `A:\AI\Recomps\smrpg-work\build`), `--img DIR`, `--inv DIR`, `--ir-out DIR` (irgen output, default `<build>\img`), `--root DIR`, `--task2 FILE`. `lifter` = `A:\AI\Recomps\smrpg-work\build\rs-target\release\lifter.exe` (`cargo build --release --manifest-path tools/rs/Cargo.toml -p smrpg-lifter`).

| Python | Rust |
| --- | --- |
| `python -I tools/lifter/build.py inv [mods]` | `lifter inv [mods]` |
| `python -I tools/lifter/build.py irgen [mods] [--jobs N]` | `lifter irgen [mods] [--jobs N]` |
| `python -I tools/lifter/build.py lift [mods] [--jobs N] [--limit N] [--no-synth]` | `lifter lift [mods] [--jobs N] [--limit N] [--no-synth]` |
| `python -I tools/lifter/build.py compile [--budget S] [--jobs N] [--only STR]` | `lifter compile [--budget S] [--jobs N] [--only STR]` |
| `python -I tools/lifter/build.py link [--exe]` | `lifter link [--exe]` |
| `python -I tools/lifter/build.py status` | `lifter status` |
| `python -I tools/lifter/coverage.py main --mask 0xFFE0FC00 --top 40 --ext simd_a` | `lifter coverage main --mask 0xFFE0FC00 --top 40 --ext simd_a` |
| `python -I tools/lifter/gen.py` (writes the generated headers to its GEN_DIR) | `lifter gen DIR` |
| `python -I tests/test_crypto_a64.py --report P` | `lifter test-crypto-a64 --report P` |
| `python tests/test_lifter.py --report P [--per-op N] [--states N]` | `lifter test-lifter --report P [--per-op N] [--states N]` |
| `python -I tests/test_lifter_jump_tables.py` and `test_lifter_crypto.py` | `cargo test --release --manifest-path tools/rs/Cargo.toml -p smrpg-lifter` |

`test-lifter` runs the Rust unit tests through cargo, then the same runtime-boot and Unicorn oracle scripts as the Python runner (those two stay Python: the oracle needs Unicorn), then the lift-and-compile smoke in process. Build-order notes for callers: `tools/rtprep/build_game.py` reads `bin\link.rsp`; the Rust `link` writes the same file in the same format (forward slashes, no trailing newline, CRLF between lines as Python text mode on Windows writes it).

### Parity evidence (Python lifter and Rust lifter on the same real inputs, separate output dirs on A:, live generated code never touched)

Python ran from a scratchpad copy of `tools/lifter` and `tools/il2cpp` with only the output directories redirected (`build\t74_py`). Rust wrote to `build\t74_rs`. Inputs: `build\img` (main, sdk, subsdk0) and the live inventory.

| Output | Result |
| --- | --- |
| `inv` tsv (main, sdk, subsdk0) | byte-identical to Python and to the live files; printed stats lines identical |
| `lift` chunk files, all 536 `<mod>_NNNN.c` plus `regs.c` (726 MB) | 0 differing bytes, Python vs Rust; also 0 differences against the live `build\c` directory |
| `lift_<mod>.json` (counts, flags, reasons, failed lists, synthetic block) | identical bytes except the three pass timings (floats), CRLF included |
| `synth_<mod>.tsv` (2093 synthetic entries for main, 79 sdk, 6 subsdk0) | byte-identical |
| `ops_gen.h`, `interp_gen.inc`, `prelude.h` | byte-identical to Python and to live |
| `irgen` `ir_main.bin`, `ir_sdk.bin`, `ir_subsdk0.bin` (9.2M, 1.5M, 0.85M records) | byte-identical to Python. sdk and subsdk0 also equal the live files. The live `ir_main.bin` is older (24 Nov, differs at byte 72672865); the Python of today gives the Rust bytes, so it is stale, not a Rust difference |
| `link.rsp` (546 objects, hash of 726 MB of sources plus runtime headers) | identical to Python once the build directory name is normalized (placeholder objects named by the Python cache key) |
| `compile` (one chunk, subsdk0_0000) | same cache file name; the two `.o` differ only in the COFF timestamp (bytes 4-7), the rest is identical |
| `coverage` main, sdk, subsdk0, and sdk with `--ext simd_a` | identical output (after CRLF) |
| `test-crypto-a64` report JSON | byte-identical to the Python report |
| jump-table tests | 24 of 24 pass; crypto and CRC vectors on emitted C pass (clang) |

Differences found and fixed while proving this: the GC poll line had a double space before `c->pc` in the Python output (Rust had one), and the group names in the generated op table were lower case (a compile error, caught at the first build). Nothing is waved through.

### Timings (the PC was shared with other heavy runs; BelowNormal workers were starved, so wall times are noisy)

| Step | Python | Rust |
| --- | --- | --- |
| `inv` (3 modules) | 1.7 s | 1.2 s |
| `lift` (3 modules, 2 passes, 16 workers, wall) | 36.7 s | 29.4 s (starved) |
| `lift`, 24 sdk chunks, one thread, CPU time | 8.0 s | 1.1 s (7x) |
| `irgen`, main (9.2M words), one thread, CPU time | about 97 s (1.38 s per 131072 words, measured) | 3.2 s (30x) |
| `irgen` (3 modules, 16 workers, wall) | 10 s | 7 to 12 s (starved) |
| `coverage sdk` | 9.8 s | 1.2 s |
| `coverage main` | not timed | 2.9 s |
| `link` (546 objects) | 2.7 s | 2.5 s |
| `compile`, one 1.4 MB chunk (clang bound) | 80 s | 88 s |

## Left

Nothing in the ported scope. The lead still has to point `tools/check-config.json` (`lifter` entry), `tools/rtprep/build_game.py` and `runtime/CMakeLists.txt` at the Rust commands above and drop the Python later; `tests/oracle/oracle.py` and `tools/decompgen/generate.py` import the Python lifter as a library until they are ported. A full all-module compile and `link --exe` were not run (the object cache holds live objects; one chunk was compared).

`test-lifter` check (run under the heavy slot): `lifter test-lifter --skip cargo,boot --per-op 4 --states 2` gave oracle PASSED (3444 compared, 0 mismatches, 14 skipped by Unicorn) and lift-and-compile smoke PASSED (400 lifted, 0 listed, `clang -fsyntax-only` clean). The `cargo` and `boot` steps were skipped in that run only to keep it under 10 minutes: the Python `tests/test_lifter.py` itself died on a 300 s timeout in `test_runtime_boot.py` on the loaded PC (a timeout in the boot test, unrelated to the lifter), and the Rust runner calls the same script with the same limit. Options: `--skip` takes any of `cargo,boot,oracle`.
