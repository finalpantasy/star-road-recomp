---
id: task-77
title: Port the IL2CPP, decomp generator and remaining tools to Rust (D-015)
status: In Progress
depends: D-015
---

## Scope

`tools/il2cpp/`, `tools/decompgen/`, `tools/nvngen/`, `tools/extract.py`, `tools/ffmpeg/`, `tools/thirdparty/`, `tools/postgame/`, `runtime/decomp/check_log.py`, `check_pure.py`, `wrap_chunk.py`, `runtime/gfx/texture/tools/export_manifest*.py`. Also triage `tools/spike/` and `tools/survey/`: port what a current command or document still uses, list the rest for retirement to Git history. Parity bar: byte-identical generated outputs (gen.rs, gen.def, gen.index.tsv, IL2CPP dumps, manifests) on the real inputs.

## Acceptance

- Rust crate(s) under `tools/rs/crates/`, release build, `cargo clippy` and `cargo test` clean for those crates.
- Parity: on the same real inputs, the Rust tool gives byte-identical output (or an identical JSON report) to the Python it replaces. Every difference is diagnosed and fixed, never waved through. Evidence table in this card.
- Timing: Python versus Rust wall time for each tool on the same input, in this card.
- Same command-line interface and report format where other tools or `tools/check-config.json` call it, or a documented replacement line.
- The Python stays in place until the lead wires the Rust version in; list here which Python files the port replaces.
- No Python left in the ported path unless a needed library is Python-only (name it and why).

## Result (worker, 2026-12-03)

Crates in `tools/rs/crates/` (release build; `cargo clippy --release --all-targets` and `cargo test --release` clean for all eight; decompgen has 5 unit tests). Rust binaries are in the shared target dir (`A:\AI\Recomps\smrpg-work\build\rs-target\release\`). Runs used the real owner data on A:, into separate `build\t77_*` dirs. Python is untouched.

| Crate (bins) | Replaces | Parity on real inputs | Python | Rust |
|---|---|---|---|---|
| decompgen (`decompgen`) | `tools/decompgen/generate.py`, `patterns.py` (decoder subset of `tools/lifter/dec.py` embedded) | gen.rs, gen.def, gen.index.tsv, gen.report.txt byte-identical in 5 configs (full run 13,624 matches, 352 chunks; default; `--limit 1000 --max-chunks 40`; `--chunks`/`--exclude-chunks`; `--limit 5000 --max-chunks 7 --chunks 10:300`); `--stats-only` identical | 12.5 s | 0.57 s |
| nvngen (`nvngen enums\|sigs\|doc`) | `gen_enums.py`, `gen_sigs.py`, `gen_doc.py` | nvn_enums.h, nvn_sigs.inc identical (and equal to the repo copies); doc block and `--check` identical on a scratch root | <0.25 s | <0.25 s |
| decompglue (`check_pure`) | `runtime/decomp/check_pure.py` | stdout identical on real pure.def (re-run after clippy edits) and a 151-entry synthetic def (17 PASS, rest FAIL) | 5.8 s / 13.1 s | 1.7 s / 1.55 s |
| decompglue (`check_log`) | `check_log.py` | strict and `--summary` stdout identical on synthetic manifests built from task45_ab.log; error path same | 0.29 / 0.69 s | 0.10 / 0.11 s |
| decompglue (`wrap_chunk`) | `wrap_chunk.py` | output identical on main_0012.c (38 rows) | 0.21 s | 0.20 s |
| texmanifest (`export_manifest`, `export_manifest_extra`) | `runtime/gfx/texture/tools/export_manifest.py`, `export_manifest_extra.py` (UnityFS and type-tree reader ported from `tools/survey/unityfs.py`) | manifests identical (13,883 textures, 1,074 bundles, 13 inline, 310 inline_extra files, md5 equal) | 61 s / 13 s | 11.1 s / 0.8 s |
| extract (`extract`) | `tools/extract.py` | stdout, stderr, manifest.json identical against a stub hactool (no real `hactool.exe` on this machine; a real run is not proven) | 12.8 s | 7.5 s |
| postgame (`nrbf_read`, `script_scan`) | `tools/postgame/nrbf_read.py`, `script_scan.py` | nrbf_read: 98 of 98 data_tbl files identical; script_scan: 40 script bins identical | 25 s / 6.4 s | 28 s / 3.2 s (nrbf is per-process startup bound) |
| fetchers (`fetch_imgui`, `fetch_fsr`, `ffmpeg_build`) | `tools/thirdparty/fetch_imgui.py`, `fetch_fsr.py`, `tools/ffmpeg/build.py` | fetch_imgui: unpacked tree identical from the cached zip (305 files); ffmpeg `--verify-only` stdout and license.txt identical, `--configure-only` configure_cmd.txt, stdout, stderr identical; fetch_fsr: build and present-path checked, no live download run | 0.67 s | 0.45 s |
| il2cpp (`nso`, `nso2elf`, `ehframe_dump`) | `tools/il2cpp/nso.py`, `lz4block.py`, `ehframe.py`, `nso2elf.py` | `nso` stdout identical; `main_v101.elf` byte-identical (70,740,656 bytes, 157,221 symbols) and equal to the live file; 152,217 FDE rows plus header identical via a Python driver | 2.1 s / 124 s | 0.28 s / 0.56 s |

Notes: Python on Windows writes CRLF to redirected stdout and `wrap_chunk` output; compared after `tr -d '\r'`. Rust writes LF and treats an existing CRLF file with equal text as unchanged. `ffmpeg_build` gained `--configure-only`; `fetch_fsr` gained `--archive ZIP`; `check_log` gained `--leaves` and `--gen-dir`; `check_pure` gained `--def-dir`; `decompgen` gained `--leaves` and `--work`; `nvngen doc` gained `--root` and `--out`. All additions are optional. Python-only libraries needed: none for the ported tools (`tools/il2cpp/ghidra_apply_il2cpp.py` runs inside Ghidra, a Python-only host, so it is not ported).

### Command mapping (callers not edited; the lead switches them)

| Python line | Rust line |
|---|---|
| `python -I tools/decompgen/generate.py ARGS` (docs/DECOMP.md 92-97, tasks 46, 47, 50) | `decompgen ARGS` |
| `python -I runtime/decomp/check_log.py [--summary] LOG` (docs/DECOMP.md 661) | `check_log [--summary] LOG` |
| `python -I runtime/decomp/check_pure.py [--work D]` (docs/DECOMP.md 160) | `check_pure [--work D]` |
| `"${Python3_EXECUTABLE}" -I "${glue}/wrap_chunk.py" "${original}" "${manifest}" "${wrapped}"` (runtime/decomp/game.cmake line 83) | `wrap_chunk "${original}" "${manifest}" "${wrapped}"` |
| `python tools/nvngen/gen_enums.py`, `gen_sigs.py`, `gen_doc.py` (docs/NVN.md) | `nvngen enums`, `nvngen sigs`, `nvngen doc` |
| `python -I tools/thirdparty/fetch_imgui.py` (docs/PLATFORM.md 110, runtime/CMakeLists.txt comments) | `fetch_imgui` |
| `python -I tools/thirdparty/fetch_fsr.py`, `python -I tools/ffmpeg/build.py` (docs/REUSE_LEDGER.md, runtime/CMakeLists.txt 44-87 comments) | `fetch_fsr`, `ffmpeg_build` |
| `python tools/extract.py ARGS` (README.md 37) | `extract ARGS` |
| `python -I tools/il2cpp/nso.py` (docs/analysis/il2cpp.md 31) | `nso` |
| `python -I tools/il2cpp/nso2elf.py [out] [base]` | `nso2elf [out] [base]` |
| `python -I tools/postgame/script_scan.py FILE [GROUP]` (docs/analysis/postgame-flags.md 28) | `script_scan FILE [GROUP]` |
| export_manifest*.py (texture tools) | `export_manifest`, `export_manifest_extra` |

`tools/check-config.json` calls none of these. Python modules other tools import and still need Rust equivalents or the Python kept: `tools/il2cpp/nso.py` and `ehframe.py` are imported by `tests/oracle/oracle.py`, `tools/rtprep/prep_images.py`, `tools/lifter/inventory.py`, `eh_tables.py` (task-74 and task-76 own those callers); `tools/survey/unityfs.py` is imported by `tools/shaderxlate/container.py` (task-75).

### Triage of tools/spike and tools/survey

- `tools/survey/unityfs.py` (with `lz4_block` from `nso.py`): used, ported in `texmanifest` (lib `unityfs`).
- Retire to Git history (referenced only as history in `docs/analysis/platform-survey.md`, no command runs them): `tools/survey/nnimports.py`, `nso.py`, `probe_*`, `scan_*`, `utf*`.
- Retire to Git history: all of `tools/spike/` (referenced only as history by `docs/RECOMPILER.md`).
Nothing was deleted.

### Not done (left for a follow-up)

`tools/il2cpp/` remainder, about 1,900 lines with no parity run yet: `metadata.py`, `registration.py`, `export_tables.py`, `build_features.py` (writes a Python pickle, features.pkl, so Rust needs its own intermediate format), `classify.py`, `loo_check.py`, `ghidra_export.py`, `spot_check.py`, `crosscheck_dumper.py`, and `functions.py` (a library with no CLI; its callers are lifter code). Their outputs to compare are `analysis\il2cpp\*.tsv` and `*.json` (methods, types, fields, functions, registrations, origin_summary, loo_check, spot_check, ghidra_*). `extract` needs one real run with a real `hactool.exe` before it replaces the Python. `fetch_fsr` and `ffmpeg_build` downloads and full builds were not run.

## Result, part 2: tools/il2cpp remainder (worker, 2026-12-03)

All in crate `tools/rs/crates/il2cpp` (bins `metadata`, `export_tables`, `build_features`, `features_dump`, `classify`, `loo_check`, `ghidra_export`, `crosscheck_dumper`, `spot_check`, plus part 1's `nso`, `nso2elf`, `ehframe_dump`). Library modules: `metadata`, `registration` (locators and `TypeNamer`), `model`, `functions`, `features`, `ehframe`. `cargo clippy --release --all-targets` and `cargo test --release` clean for all eight crates (il2cpp adds 3 unit tests: LZ4, CPython set order, CPython `random.sample`).

| Rust | Replaces | Parity on the real dump (separate A: dirs) | Python | Rust |
|---|---|---|---|---|
| `metadata` | `metadata.py` | stdout identical (counts, 59 images) | 0.32 s | 0.12 s |
| `export_tables` | `registration.py`, `export_tables.py` | images, types, methods (67,746), fields (40,480), strings, generic_insts, generic_classes, generic_methods TSVs and registrations.json byte-identical | 3.3 s | 0.29 s |
| `build_features` | `build_features.py`, `functions.py` | replaces features.pkl with `features.srf`; compared through a canonical dump of every field (157,221 functions, 372,425 lines, including the order of the call sets): identical | 7.6 s | 0.75 s |
| `classify` | `classify.py` | functions.tsv, origin_summary.json, ghidra_names.tsv, ghidra_classes.tsv, imports.tsv, hot_callees.tsv byte-identical | 4.75 s | 1.2 s |
| `loo_check` | `loo_check.py` | loo_check.json identical | 0.51 s | 0.24 s |
| `ghidra_export` | `ghidra_export.py` | ghidra_structs.tsv byte-identical | 2.5 s | 0.34 s |
| `crosscheck_dumper` | `crosscheck_dumper.py` | report.json identical, and equal to the live crosscheck/report.json | 2.0 s | 1.9 s |
| `spot_check` | `spot_check.py` | spot_check.tsv and stdout identical, equal to the live file (needs `llvm-objdump` on PATH or `SMRPG_OBJDUMP`; includes a CPython-exact MT19937 `random.sample`) | 5.8 s | 6.4 s (objdump bound) |

Differences found and fixed: the pickle round trip makes CPython re-add each `calls` set in iteration order, so classify.py sees the order of a second set (it decides tie order in hot_callees.tsv); the Rust stores that order (`cpy_set_order` applied twice, proven against real CPython sets). The one Python-only construct, the `(?!il2cpp)` lookahead in a classify string rule, is applied by hand after the prefix match.

Pickle: features.pkl is read only by `classify.py` (checked with grep over tools, tests, runtime, docs); nothing else reads it. New format `SRF1` (little-endian, versioned magic, written and read by `il2cpp::features`); `features_dump` prints it as canonical text.

Ghidra: `ghidra_export.py` is plain Python (it writes ghidra_structs.tsv), so it is ported to Rust. The script that runs inside Ghidra is `ghidra_apply_il2cpp.py` (Jython); it is rewritten as a Java GhidraScript at `tools/rs/crates/il2cpp/ghidra/ApplyIl2cpp.java` (same steps: structs, names, class names, import labels, idempotent). It is NOT compiled or run: this machine has no Ghidra and no JDK. Verify it in Ghidra against the Python result before dropping the Jython file.

Command mapping additions (callers not edited):

| Python | Rust |
|---|---|
| `python -I tools/il2cpp/metadata.py` (docs/analysis/il2cpp.md 32) | `metadata` |
| `python -I tools/il2cpp/export_tables.py [outdir]` | `export_tables [outdir]` |
| `python -I tools/il2cpp/build_features.py [outdir]` | `build_features [outdir]` (writes features.srf) |
| `python -I tools/il2cpp/classify.py [outdir]` | `classify [outdir]` |
| `python -I tools/il2cpp/loo_check.py [outdir]` | `loo_check [outdir]` |
| `python -I tools/il2cpp/ghidra_export.py [outdir]` | `ghidra_export [outdir]` |
| `python -I tools/il2cpp/crosscheck_dumper.py` | `crosscheck_dumper [analysis_dir] [report.json]` |
| `python -I tools/il2cpp/spot_check.py` | `spot_check [analysis_dir] [out.tsv]` |
| Ghidra script `ghidra_apply_il2cpp.py` | `ApplyIl2cpp.java` (unverified) |

Inputs default to the same A: paths as the Python; `SMRPG_NSO` and `SMRPG_META` override the NSO and metadata paths. Python modules of this folder still imported elsewhere: `nso.py`, `ehframe.py`, `functions.py`, `export_tables.py` Model by `tests/oracle/oracle.py`, `tools/rtprep/prep_images.py`, `tools/lifter/inventory.py`, `eh_tables.py` (task-74/76 callers; the Rust library `il2cpp` offers the same data).

`extract`: full parity needs a real `hactool.exe`; it stays at the stub check from part 1.

Retirement (owner approved, the lead deletes): `tools/spike/` and the unused `tools/survey/` files (all but `unityfs.py`, which `tools/shaderxlate/container.py` still imports until task-75 lands).

Left: a real Ghidra run of `ApplyIl2cpp.java`; `extract` against a real hactool; live downloads of `fetch_fsr` and `ffmpeg_build`.
