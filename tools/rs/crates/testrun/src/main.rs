//! testrun: the test runners of tests/*.py as one binary (task-76).
//!
//!   testrun inputs      --report F [--full-dumps]      tests/test_inputs.py
//!   testrun no-reuse    --report F                     tests/test_no_reuse.py
//!   testrun sync        --report F                     tests/test_sync.py
//!   testrun runtime-boot                               tests/test_runtime_boot.py
//!   testrun rthard      [--only eh|gc] [--real] [--jobs N] [--report F]   tests/test_rthard.py
//!   testrun mkimg       IN.so OUTDIR NAME              tests/rthard/mkimg.py
//!   testrun heavy-lock  [--report F] [--interop]       tests/rtprep/test_heavy_lock.py
//!   testrun platform    [--game] [--game-seconds N]    tests/platform/run_platform_tests.py
//!   testrun audio       / audio-capture / analyze-pcm  tests/audio/*.py
//!   testrun nvn         [--no-build] [--no-present] [--no-cache]   tests/nvn/run_nvn_tests.py
//!   testrun upscale     [--seconds N] [--skip-game]    tests/upscale/run_upscale_tests.py
//!   testrun texture     [--report F]                   tests/texture/test_texture.py
//!   testrun difficulty-plus [DATA_DIR] | postgame | postgame-realsave SAVE [--work DIR]    tests/mods/*.py
//! Exit codes are the Python runners' (0 pass, 1 fail, 2 bad input, 3 not run).
mod audio;
mod common;
mod heavytest;
mod mkimg;
mod mods;
mod nvn;
mod platform;
mod rthard;
mod simple;
mod upscale;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = &args.get(1..).unwrap_or(&[]).to_vec();
    let code = match args.first().map(|s| s.as_str()) {
        Some("inputs") => simple::inputs(rest),
        Some("no-reuse") => simple::no_reuse(rest),
        Some("sync") => simple::sync(rest),
        Some("runtime-boot") => simple::runtime_boot(rest),
        Some("rthard") => rthard::main(rest),
        Some("mkimg") => mkimg::cli(rest),
        Some("heavy-lock") => heavytest::main(rest),
        Some("heavy-lock-child") => heavytest::child(rest),
        Some("platform") => platform::main(rest),
        Some("audio") => audio::tests(rest),
        Some("audio-capture") => audio::capture(rest),
        Some("analyze-pcm") => audio::analyze_cli(rest),
        Some("nvn") => nvn::main(rest),
        Some("upscale") => upscale::main(rest),
        Some("texture") => mods::texture(rest),
        Some("difficulty-plus") => mods::difficulty_plus(rest),
        Some("postgame") => mods::postgame(rest),
        Some("postgame-realsave") => mods::postgame_realsave(rest),
        _ => {
            eprintln!("usage: testrun <inputs|no-reuse|sync|runtime-boot|rthard|mkimg|heavy-lock|platform|audio|audio-capture|analyze-pcm|nvn|upscale|texture|difficulty-plus|postgame|postgame-realsave> ...");
            2
        }
    };
    std::process::exit(code);
}
