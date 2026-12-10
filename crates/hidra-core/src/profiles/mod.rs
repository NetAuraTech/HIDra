//! Profile management and the Activation engine.
//!
//! A **Profile** is a named bundle of device configuration (G915 + G502 X + PRO X).
//! Exactly one Profile is active at a time. When a Profile becomes active (at startup,
//! on app switch, or on hot-plug), the Core **pushes** its values to the present Devices
//! via HID++ — this is **Activation** (GLOSSARY, ADR-0004).
//!
//! Activation is **idempotent**: re-running it with the same active Profile and the same
//! set of present Devices performs no additional device writes. The engine tracks what
//! each Device already holds and skips writes when the Device's current value already
//! matches the Profile's requested value.
//!
//! Pushes are **best-effort per feature**: a failed write (device asleep, link inactive)
//! is **not fatal**; the failure is recorded in the write history and the write is retried
//! on the next Activation (app switch, hot-plug, or manual re-Activation).
//!
//! This module provides:
//! - [`Activate`] — the idempotent push engine.
//! - The write-history log (surfaced in the UI's System tab).
//!
//! The concrete feature writes (DPI, report rate, EQ, sidetone, brightness, etc.) land in
//! T5–T10; this module keeps the engine device-agnostic (it calls the [`Device`](crate::device::Device)
//! interface only).

pub mod activate;
pub mod history;
pub mod manage;
pub mod real;
pub mod runtime;

pub use activate::{Activate, ActivationOutcome, EditScope};
pub use history::{Outcome, WriteEntry, WriteHistory};
pub use manage::{ProfileInfo, ProfileManager};
pub use runtime::ActivationRuntime;
