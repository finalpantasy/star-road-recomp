# tools/rs

Rust tooling for Star Road Recomp (D-015). One crate per tool under `crates/`.

    cargo build --release --manifest-path tools/rs/Cargo.toml

Binaries land in `A:\AI\Recomps\smrpg-work\build\rs-target\release\`. Each port records its parity check against the Python it replaces (same input, identical output) and both timings in its task card.
