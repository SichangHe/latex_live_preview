//! ltxp's pure decision logic, without I/O: which TeX process to resume (`sched`), which
//! pages the viewer redraws (`viewer`), and source/PDF letter matching (`text`). The server
//! uses it natively, the browser viewer as WASM (`wasm`). Functions inside `verus!` blocks
//! carry specifications checked by `verify/check.sh`; `tests/sim.rs` checks the rest by
//! simulation.
// Verus has no specifications for `abs_diff` or `is_multiple_of`, so verified code avoids them.
#![allow(clippy::manual_abs_diff, clippy::manual_is_multiple_of)]

pub mod policy;
pub mod sched;
pub mod text;
pub mod viewer;
#[cfg(target_arch = "wasm32")]
pub mod wasm;
