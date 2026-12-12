//! Device-side remap (ticket #17): G-keys (G915) + Firmware Buttons (G502 X),
//! re-armed on every re-enumeration, with the guided discovery that learns the
//! mouse's Button-Spy slot map.
//!
//! The module splits in two halves, like the capture engines:
//!
//! - the **engines** ([`gkey`], [`spy`], [`discover`], [`rearm`]) — pure
//!   decision logic (mask decoding, push sets, the learn flow), no HID++ I/O,
//!   unit-tested hardware-free against the in-memory
//!   [`Device`](crate::device::Device) fake;
//! - the **transport** ([`real`]) — the hardware half (the raw `0x8010`
//!   divert write, the typed `0x8110`/`0x8100` features, the live spy event
//!   stream), which requires real hidraw nodes and is verified on the host.

pub mod discover;
pub mod gkey;
pub mod real;
pub mod rearm;
pub mod spy;

pub use discover::{DiscoverReport, DiscoverSession, discovery_needed};
pub use gkey::{GKeyDecision, GKeyEngine, GKeyValue, apply_gkey_mapping, decode_gkey_edges};
pub use rearm::{RearmOutcome, RearmPush, rearm_device_side, rearm_pushes};
pub use spy::{
    SpyDecision, SpyEdge, SpyEngine, apply_button_mapping, decode_spy_edges, spy_push,
    spy_push_bytes,
};
