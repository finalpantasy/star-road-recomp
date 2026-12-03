---
id: task-75
title: Port the Maxwell shader translator to Rust (D-015)
status: In Progress
depends: D-015
---

## Scope

`tools/shaderxlate/` and its tests (`tests/shaderxlate/`, `tests/oracle/oracle.py` if it belongs to the shader oracle). Parity bar: identical translated shader output (GLSL or SPIR-V) and identical cache files for every shader in the game's shader set.

## Acceptance

- Rust crate(s) under `tools/rs/crates/`, release build, `cargo clippy` and `cargo test` clean for those crates.
- Parity: on the same real inputs, the Rust tool gives byte-identical output (or an identical JSON report) to the Python it replaces. Every difference is diagnosed and fixed, never waved through. Evidence table in this card.
- Timing: Python versus Rust wall time for each tool on the same input, in this card.
- Same command-line interface and report format where other tools or `tools/check-config.json` call it, or a documented replacement line.
- The Python stays in place until the lead wires the Rust version in; list here which Python files the port replaces.
- No Python left in the ported path unless a needed library is Python-only (name it and why).

## Result (worker report, 2026-12-03)

Crate: `tools/rs/crates/shaderxlate/` (lib `shaderxlate`, bin `shaderxlate`). Modules: `container`, `decoder` (+ `decoder_table.txt`, rows 11 to 302 of decoder.py), `ir`, `lift` + `lift_insn`, `spirv`, `emit`, `translate`, `batch`, `json`, `tests`. Deps: sha2, serde_json. No Python in the ported path. Not committed.

### Python files replaced and Rust command lines

No `tools/check-config.json` line and no other repo script calls shaderxlate, so only the two direct commands need replacing.

| Python | Rust |
|---|---|
| `python tools/shaderxlate/batch.py --shaders D --out O [--jobs N] [--limit N] [--no-val] [--keys F] [--extra X]` | `shaderxlate batch --shaders D --out O [same flags]` |
| `python tools/shaderxlate/translate.py CORPUS KEY [--stage S] [--out DIR] [--mode M]` | `shaderxlate translate CORPUS KEY [--stage S] [--out DIR] [--mode M]` |
| `python -I tests/shaderxlate/test_shaderxlate.py --report R` (synthetic part) | `cargo test --release -p shaderxlate` (32 tests, src/tests.rs) |

Files replaced: `batch.py`, `translate.py`, `lift.py`, `emit.py`, `decoder.py`, `ir.py`, `spirv.py`, `container.py` (the NvnStage, stage and local-size part), `tests/shaderxlate/test_shaderxlate.py` (synthetic tests). Binary: `A:\AI\Recomps\smrpg-work\build\rs-target\release\shaderxlate.exe`. Extra helper `shaderxlate cmpdirs A B` byte-compares two output trees (used for the parity table).

Same behavior as the Python: BelowNormal priority, atomic file writes, `SXL_COMPAT` refused by `batch`, spirv-val called as `$SPIRV_VAL --target-env vulkan1.3 file.spv` (default path and report fields as in Python), structured then dispatcher retry on validation failure. Text files are written with CRLF on Windows because the Python wrote them in text mode (the live cache has CRLF in meta, index, report and failures).

### Parity evidence (same input: `A:\AI\Recomps\smrpg-work\shaders`, 25754 corpus programs + 9 `missing`, `--no-val`, 16 jobs, own output dirs `build\t75_py`, `build\t75_rs`)

| Compared | Result |
|---|---|
| spv/ and meta/ (25763 + 25763 files) | byte-identical |
| index.jsonl, variants.jsonl, failures.jsonl | byte-identical |
| report.json | identical except `seconds` |
| totals | 25763 ok, 0 failed, structured 25762, dispatcher 1 (equals the live cache report) |
| Rust output vs live cache `cache/v1` spv/, meta/, index.jsonl, variants.jsonl | byte-identical (live cache was built with spirv-val on, so this also shows the Rust output is the validated one) |
| 4000-program subset, Python vs Rust | 8003 files, only `report.partial.json` seconds differ |

`cmpdirs t75_py t75_rs`: files A=51530 B=51530 differences=1 (report.json, seconds only). failures.jsonl is empty in both (0 failures).

### Timing (wall, same input, no spirv-val)

| Run | Python | Rust |
|---|---|---|
| Full 25763 programs, 16 jobs | 581 s (ran while directory diffs competed for the disk) | 112.8 s |
| 4000-program subset, run alone | 365 s | 7.3 s |

### Checks

- `cargo build --release -p shaderxlate`: clean.
- `cargo clippy --release -p shaderxlate --all-targets`: 0 warnings. The crate allows eight style lints in lib.rs (late init, div_ceil, range contains, and similar) because the code mirrors the Python order of id allocation line by line.
- `cargo test --release -p shaderxlate`: 32 passed.

### Left undone

- `scan.py` and the Unity bundle reader (unityfs, lz4) in container.py: separate input-side tool, not part of this port. The Python test `container_entry_triples` stays with it.
- `oracle_diff.py` and its C++ oracle (needs the Ryubing oracle build).
- SXL_COMPAT=half_fold (oracle mirror only; Rust refuses it with an error). no_fmz, ipa_mul, gen_null and fminmax are ported. The Python test `half_fold_crosses_untouched_loop` is not ported with it.
- `translate --dump` (IR text dump) is not ported.
- spirv-val is not installed on this machine (`vulkan_sdk` is empty), so parity ran with `--no-val`. The validate path is ported the same way but has not been exercised here; the live cache report shows 25763 of 25763 passing validation for identical spv bytes.
- The corpus-slice, former-failure and built-in-program checks of the Python test script are covered by the full parity run (every corpus and `missing` program), not as separate Rust tests.
- Internal-error reason strings (python exception names) are not reproduced; none occurred in the full set.
