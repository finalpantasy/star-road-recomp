//! ARM64 to C lifter (port of tools/lifter, D-015).
#![allow(clippy::manual_div_ceil, clippy::type_complexity, clippy::manual_is_multiple_of, clippy::manual_range_patterns, clippy::needless_range_loop, clippy::unnecessary_map_or, clippy::nonminimal_bool, clippy::too_many_arguments, clippy::map_entry, clippy::manual_strip, clippy::needless_late_init)]
pub mod build;
pub mod dec;
pub mod eh;
pub mod fields;
pub mod gen;
pub mod insn;
pub mod inventory;
pub mod json;
pub mod jt;
pub mod lift;
pub mod lower;
pub mod ops;
pub mod ops_table;
pub mod sha256;
pub mod simd_a;
pub mod simd_b;
pub mod tests_rt;
