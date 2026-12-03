//! Atomic primitives and `Arc` for targets with and without atomics.
//!
//! The standard `core::sync::atomic::AtomicBool` and `alloc::sync::Arc`
//! need actual atomic instructions (`target_has_atomic = "ptr"`). Small
//! bare-metal RISC-V targets (like `riscv32imc`, the ESP32-C3) have none,
//! so there they fall back to the equivalent primitives of
//! [`portable-atomic`](https://docs.rs/portable-atomic) and its companion
//! [`portable-atomic-util`](https://docs.rs/portable-atomic-util). The
//! crate enables those dependencies with `unsafe-assume-single-core`
//! (`crates/rust-lua/Cargo.toml`), so `portable-atomic` emulates the
//! operations by disabling interrupts with the privileged `csrrci`
//! instruction on the `mstatus` register; it does not use the
//! `critical-section` crate, so the HAL has to provide nothing. This is the
//! same assumption the `esp-hal` crates make for these chips: the code must
//! run on a single core, in a privileged mode where interrupts can be masked.
//! A multi-core target without atomics would need `critical-section`. On every
//! target with atomics the standard types are used unchanged.
//!
//! `AtomicBool` alone only needs `target_has_atomic = "8"` and `Arc` needs
//! `target_has_atomic = "ptr"`, but the interpreter uses both together, so
//! this module and the `Cargo.toml` target block gate the fallback of both on
//! `target_has_atomic = "ptr"`: a target with 8-bit atomics but no pointer
//! atomics does not matter in practice, and one gate keeps the two types
//! consistent.

#[cfg(target_has_atomic = "ptr")]
pub use alloc::sync::Arc;
#[cfg(target_has_atomic = "ptr")]
pub use core::sync::atomic::AtomicBool;

#[cfg(not(target_has_atomic = "ptr"))]
pub use portable_atomic::AtomicBool;
#[cfg(not(target_has_atomic = "ptr"))]
pub use portable_atomic_util::Arc;
