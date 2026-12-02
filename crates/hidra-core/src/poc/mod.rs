//! The T2 UBS PoC — the device-layer proof of concept.
//!
//! This is a **proof, not the Detection engine** (that is T3/P2). It is small
//! and honest: two commands, `hidra devices` and `hidra set-dpi <n>`, that go
//! the real way — enumerate hidraw, resolve the live Channel by pinging, and
//! read + write DPI over the [`hidra_hidpp`] transport and the public
//! `openlogi-hidpp` feature types.
//!
//! Two halves:
//! - [`ids`] — the pure decision logic (recognition, addressing, dedupe, DPI
//!   validation, value formatting). Hardware-free; **unit-tested in CI**.
//! - [`discover`] — the async transport layer that touches real nodes. Not
//!   exercised in CI (no hardware); the decisions it makes are the tested ones.

pub mod discover;
pub mod ids;
