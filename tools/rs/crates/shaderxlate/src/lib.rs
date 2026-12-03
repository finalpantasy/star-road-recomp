//! Maxwell shader translator and cache batch driver: Rust port of tools/shaderxlate (task-75, D-015).
//!
//! Pipeline: `container` (NVN stage sections) -> `decoder` -> `lift` (IR) -> `emit` (SPIR-V +
//! manifest) -> `batch` (cache writer). Output is byte-identical to the Python translator's.

// The code mirrors the Python tool line by line so output ids and orders stay identical; these style
// lints would push it away from that shape.
#![allow(
    clippy::needless_late_init,
    clippy::nonminimal_bool,
    clippy::manual_div_ceil,
    clippy::manual_is_multiple_of,
    clippy::manual_range_contains,
    clippy::unnecessary_sort_by,
    clippy::map_entry,
    unused_assignments
)]

pub mod batch;
pub mod container;
pub mod decoder;
pub mod emit;
pub mod ir;
pub mod json;
pub mod lift;
mod lift_insn;
pub mod spirv;
pub mod translate;

#[cfg(test)]
mod tests;
