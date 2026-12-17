//! The fake gateway as a library: the core's test fake (`core/tests/support/`) that `src/main.rs`
//! serves, for tests in crates outside the core's workspace (the desktop's `portable/` Settings
//! tests start one in process, as the core's own tests do).

#[path = "../../../core/tests/support/mod.rs"]
pub mod support;
