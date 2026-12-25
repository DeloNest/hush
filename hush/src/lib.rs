// Windows handles (HKEY, HANDLE) are pointer-typed but never dereferenced here.
#![allow(clippy::not_unsafe_ptr_arg_deref)]
//! Hush core: finds running games and eases everything around them.
//!
//! Hard rule: nothing here opens, reads or changes a game or anti-cheat process.
//! Processes are listed from the kernel's process list, and the only call that opens
//! another process lives in `guard.rs`, behind an allowlist of ordinary background apps.
pub mod advisor;
pub mod art;
pub mod autopilot;
pub mod bench;
pub mod clean;
pub mod diag;
pub mod fans;
pub mod games;
pub mod gpu;
pub mod guard;
pub mod hardware;
pub mod icon;
pub mod ipc;
pub mod journal;
pub mod nvapi;
pub mod pawnio;
pub mod perf;
pub mod power;
pub mod procs;
pub mod profiles;
pub mod reg;
pub mod sensors;
pub mod throttle;
pub mod tweaks;
pub mod util;
pub mod watchdog;
pub mod window;
