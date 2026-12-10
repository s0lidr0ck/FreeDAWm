//! FreeDAWm Pocket: a small web app for a phone that plays the built-in synths (Burley, Cicada,
//! Steeple) with their factory presets in the browser's real-time audio thread, from an on-screen
//! multi-touch keyboard, and shows what the phone does with it: the delay it reports and how much
//! of each audio block the synth takes. It is a device test for the owner's go/no-go on a pocket
//! sketchpad, not the desktop app in a browser. See `docs/pocket.md`.
//!
//! This crate is the WebAssembly module (built with `cargo xtask pocket`, together with the page
//! in `web/`). Its logic ([`keys`], [`limiter`], [`engine`]) is plain Rust tested natively; the
//! exports the page calls are in `ffi`, compiled for wasm32 only.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod browse;
pub mod bundle;
pub mod edit;
pub mod engine;
pub mod export;
pub mod honey;
pub mod idea;
pub mod keys;
pub mod limiter;
pub mod pattern;
pub mod sched;
pub mod take;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
mod ffi;
