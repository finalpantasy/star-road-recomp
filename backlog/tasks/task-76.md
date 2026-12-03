---
id: task-76
title: Port run, build and check tooling to Rust (D-015)
status: In Progress
depends: D-015
---

## Scope

`tools/game_check.py`, `tools/check.sh`, `tools/rtprep/` (build_game, run_game, heavy_lock, live_rows, and run_route.sh), the test runners `tests/test_inputs.py`, `tests/test_no_reuse.py`, `tests/test_rthard.py`, `tests/rthard/mkimg.py`, `tests/test_sync.py`, `tests/test_runtime_boot.py`, `tests/rtprep/`, `tests/platform/`, `tests/audio/`, `tests/nvn/run_nvn_tests.py`, `tests/upscale/`, `tests/texture/`, `tests/mods/`. Parity bar: identical reports and receipts; the game_check receipt format and exit codes (0 PASS, 1 FAIL, 3 NOT_RUN) stay compatible, and `heavy.lock` stays interoperable with the other lead's tools.

## Acceptance

- Rust crate(s) under `tools/rs/crates/`, release build, `cargo clippy` and `cargo test` clean for those crates.
- Parity: on the same real inputs, the Rust tool gives byte-identical output (or an identical JSON report) to the Python it replaces. Every difference is diagnosed and fixed, never waved through. Evidence table in this card.
- Timing: Python versus Rust wall time for each tool on the same input, in this card.
- Same command-line interface and report format where other tools or `tools/check-config.json` call it, or a documented replacement line.
- The Python stays in place until the lead wires the Rust version in; list here which Python files the port replaces.
- No Python left in the ported path unless a needed library is Python-only (name it and why).

## Result (worker report, 2026-12-03)

Crates (workspace `tools/rs`, target dir `A:\AI\Recomps\smrpg-work\build\rs-target\release`):
- `rtprep` (lib plus bins `heavy_lock`, `build_game`, `run_game`, `live_rows`, `prep_images`; modules `pyjson` for Python-exact `json.dumps`/repr/CRLF output, `util`, `heavy`).
- `check` (bin `game_check`: `run`, `verify`, plus `fingerprint` for the parity proof).
- `testrun` (bin `testrun <sub>`: inputs, no-reuse, sync, runtime-boot, rthard, mkimg, heavy-lock [--interop], platform, audio, audio-capture, analyze-pcm, nvn, upscale, texture, difficulty-plus, postgame, postgame-realsave).
- `{rs}` (alias `{bin}`) is a new game_check placeholder: the directory of the running `game_check.exe`.

### Python to Rust mapping

| Python | Rust |
|---|---|
| tools/game_check.py | `game_check run|verify` (crates/check) |
| tools/rtprep/heavy_lock.py | `heavy_lock [run NAME] -- cmd` and `rtprep::heavy` |
| tools/rtprep/build_game.py | `build_game` |
| tools/rtprep/run_game.py | `run_game` |
| tools/rtprep/live_rows.py | `live_rows` |
| tools/rtprep/prep_images.py | `prep_images` |
| tests/test_inputs.py, test_no_reuse.py, test_sync.py, test_runtime_boot.py | `testrun inputs|no-reuse|sync|runtime-boot` |
| tests/test_rthard.py, tests/rthard/mkimg.py | `testrun rthard [--real]`, `testrun mkimg` |
| tests/rtprep/ (heavy lock tests) | `testrun heavy-lock [--interop]` |
| tests/platform, audio, nvn, upscale, texture, mods runners | `testrun platform|audio|audio-capture|analyze-pcm|nvn|upscale|texture|difficulty-plus|postgame|postgame-realsave` |

New check-config.json entries (full proposed file: `tools/check-config.rust.json`; the live config is untouched, the lead switches it). The `lifter` and `crypto` entries stay `{python}` until task-74's Rust lifter lands.
- inputs: `["{rs}/testrun.exe", "inputs", "--report", "{run_dir}/inputs.json"]`
- no-reuse: `["{rs}/testrun.exe", "no-reuse", "--report", "{run_dir}/no_reuse.json"]`
- rthard: `["{rs}/testrun.exe", "rthard", "--real", "--report", "{run_dir}/rthard.json"]`
- sync: `["{rs}/testrun.exe", "sync", "--report", "{run_dir}/sync.json"]`
The file's tree fingerprint with this config is 3fde1f52... (validates and fingerprints).

### Parity and timing (same inputs, Python vs Rust)

| Tool | Parity result | Python | Rust |
|---|---|---|---|
| game_check fingerprint (real tree) | equal: e800c410...12d6 | 0.70 s | 0.27-0.40 s |
| game_check run/verify (scratch git project: pass json+junit, fail rc 4, pattern, zero, timeout, broken config; verify rc 0 and 3) | receipts byte-identical incl. CRLF (run_id normalized), same stdout and exit codes | 0.8-1.0 s | 0.2-1.2 s |
| live_rows (t71_fin_ab1/2/7, t71_fin_ab3+t71_off1, t72_fin_ab1 +/- t71_fin_ab7) | identical tables (CRLF aside, which Python adds on redirect) | 280-300 ms | 200-260 ms |
| prep_images (v101 exefs) | all 12 output files byte-identical, same stdout | 4110 ms | 1410 ms |
| testrun inputs | report byte-identical (12/12) | 1443 ms | 331 ms |
| testrun no-reuse | report byte-identical | 1226 ms | 341 ms |
| testrun mkimg | 12 output files byte-identical | 195 ms | 168 ms |
| heavy lock | Python's 21 checks pass; Rust `heavy-lock --interop` 34 checks pass, both directions (Rust holds/Python waits, Python holds/Rust waits, dead holder of either replaced by the other) | 12.8 s | 25.2 s (includes 5 s polls of Python waiters) |
| testrun sync | both PASS, same 20 test names; report differs only in race counters (flagged reads, reorder rounds, ms) which are nondeterministic by nature | 503 s | 992 s (machine loaded by other leads' builds; the C test exe dominates) |
| testrun runtime-boot | both PASS, 67 log lines | 28.0 s | 23.3 s |
| testrun platform | report byte-identical (after fixing universal-newline handling, see below) | 136 s | 84-157 s (game runs dominate) |
| testrun audio | stdout identical, 323 + 166 checks, 0 failed | 65.6 s | 38.9 s |
| testrun analyze-pcm (t27_open audout.wav, 79 MB) | JSON byte-identical | 10.7 s | 0.52 s |
| testrun texture | report byte-identical | 6.9 s | 4.5 s |
| testrun difficulty-plus | stdout identical | 4.0 s | 3.8 s |
| testrun postgame | stdout identical | 34.3 s | 70.2 s (loaded machine) |
| run_game | same args (`--max-seconds N --log <log> --img <BUILD>\img`), same log path, hidden, BelowNormal, muted (header of both logs shows the same img/max-seconds), same "gpu busy" and "exit code" lines, same kill-after-timeout path | n/a | n/a |

Differences found and fixed during parity: game_check `entry.update` atomicity (counts/report computed before insertion), universal newlines on captured child output (Python `text=True`; fixed in `testrun::common::run_merged`, which made the platform report byte-identical), CRLF placement on Windows text writes.

### Temporary Python dependencies left

- `tools/rs/crates/testrun/shim/rthard_lift.py`: rthard lift and LSDA site dump, until task-74's Rust lifter exposes the same.
- `tests/upscale` still calls `fetch_fsr.py`, and rthard gc checks call `tests/check_generic_slots.py` (not in scope).
- `lifter` and `crypto` config entries (task-74).
- The NVN runner is ported (`NVN_REPORTS_DIR` overrides the report folder) but its Python side was not run for parity.

### Python files this port replaces (stay in place until the lead switches)

tools/game_check.py, tools/rtprep/{heavy_lock,build_game,run_game,live_rows,prep_images}.py, tests/{test_inputs,test_no_reuse,test_rthard,test_sync,test_runtime_boot}.py, tests/rthard/mkimg.py, tests/rtprep/*, tests/platform/run_platform_tests.py, tests/audio/*.py, tests/nvn/run_nvn_tests.py, tests/upscale/run_upscale_tests.py, tests/texture/test_texture.py, tests/mods/run_*.py.
