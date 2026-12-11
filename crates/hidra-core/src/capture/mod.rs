//! Host-side input capture (ticket #16, ADR-0002).
//!
//! The Core **exclusively grabs** the managed Devices' evdev nodes
//! (`EVIOCGRAB`) and **re-injects every event** via uinput, modifying only
//! the ones covered by an active Mapping; system keys (Super, lock, …) pass
//! through untouched. The kernel releases the grabs (and destroys the
//! uinput device) when the process dies, so a crash can never leave the
//! keyboard dead.
//!
//! The module splits in two halves:
//!
//! - the **engines** ([`mapping`], [`macro_engine`]) — pure decision logic,
//!   no evdev I/O, unit-tested on the in-memory
//!   [`InputChannel`](crate::input::InputChannel) fake;
//! - the **session** ([`session`]) + **node enumeration** ([`nodes`]) — the
//!   real grab/read/reinject loop and the `/dev/input` discovery, hardware
//!   only (never run in `cargo test`).
//!
//! The **daemon's capture session** ([`daemon`], ticket #54) wires the
//! session into the `run` command: the grabbed devices + reloadable engines
//! the daemon starts at boot and reloads on an edit / Activation — the
//! graceful-degradation half is hardware-only, the reload half is unit-tested
//! on the in-memory fake.

pub mod daemon;
pub mod macro_engine;
pub mod mapping;
pub mod nodes;
pub mod session;

pub use daemon::{DaemonCapture, DaemonCaptureError, start as start_daemon_capture};
pub use macro_engine::{MacroEngine, MacroStep};
pub use mapping::{EventDecision, MappingEngine};
pub use session::{
    CaptureError, CaptureSession, CapturedDevice, apply_decision, open_grabbed,
    session_from_profile,
};
