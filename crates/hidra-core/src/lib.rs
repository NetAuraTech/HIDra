//! HIDra **Core** — the headless daemon.
//!
//! The Core owns *all* device access (HID++ I/O, host-side input capture and
//! reinjection, focus tracking, and Profile Activation) and runs as a systemd
//! **user** service (`Type=dbus`, watchdog, `Restart=always`) — see
//! `docs/adr/0001` and `docs/spec/hidra-spec.md` §3. The UI is a pure D-Bus
//! client; no other component touches the devices.
//!
//! ## The three test seams
//!
//! Every interaction with the outside world is hidden behind one of three
//! traits so the whole Core runs against in-memory fakes in plain CI — no
//! hardware, no root (spec §11 "Testing Decisions"):
//!
//! - [`device::Device`] — a Device's HID++ read/write surface.
//! - [`input::InputChannel`] — host input: evdev in, uinput reinjection out.
//! - [`focus::FocusProvider`] — the focused application id + a change signal.
//!
//! The [`config`] module is the **Config store** (the single source of truth,
//! ADR-0004): Profile / G915 / G502 X / PRO X / Binding / Mapping / Macro types
//! persisted as JSON under `~/.config/hidra/` with atomic writes.

pub mod capture;
pub mod config;
pub mod db;
pub mod detection;
pub mod device;
pub mod focus;
pub mod input;
pub mod profiles;
pub mod remap;
pub mod system;
#[cfg(feature = "tray")]
pub mod tray;
pub mod watchdog;
