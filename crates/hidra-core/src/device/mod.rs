//! The `Device` test seam and its in-memory fakes.
//!
//! HIDra drives a Device only through this trait, so the rest of the Core
//! never depends on a real hidraw node. Production wires this to the
//! `openlogi-hidpp` channel (via `hidra-hidpp`); tests wire it to
//! [`FakeDevice`] fixtures modeled on the real `solaar show` dump.
//!
//! [`fake::FakeDevice`] provides those in-memory fixtures; see that module
//! for the exact dump values each fixture is seeded with.

pub mod fake;

pub use fake::FakeDevice;

/// A Device's HID++ read/write surface — the single seam through which the
/// Core talks to hardware.
pub trait Device: Send {
    /// The Device serial (used for dedupe — a Device paired to N Receivers
    /// yields N child nodes with the same serial; spec §2).
    fn serial(&self) -> &str;

    /// The logical device kind (G915 / G502 X / PRO X).
    fn kind(&self) -> DeviceKind;

    /// Read the current value of a device feature.
    ///
    /// `feature` is the HID++ feature id (e.g. `0x2201` ADJUSTABLE DPI,
    /// `0x1004` UNIFIED BATTERY, `0x8040` BRIGHTNESS) and `register` the
    /// feature's register offset.
    fn read(&mut self, feature: u16, register: u8) -> Result<Vec<u8>, DeviceError>;

    /// Write to a device feature.
    fn write(&mut self, feature: u16, register: u8, data: &[u8]) -> Result<(), DeviceError>;

    /// True when the Device is currently reachable on its live Channel.
    fn is_online(&self) -> bool;

    /// Set whether the Device is reachable (hot-plug / wake from sleep).
    ///
    /// Only the in-memory fakes implement anything meaningful here; a real
    /// Device's liveness is a property of its live Channel (ping), not a flag
    /// the Core can toggle, so the real backend ignores the call. Tests use it
    /// to fake a Device going asleep (push fails) and waking (retry succeeds).
    fn set_online(&mut self, _online: bool) {}
}

/// Error returned by a [`Device`] read/write.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("device error: {0}")]
pub struct DeviceError(pub String);

/// A mutable reference to a Device is itself a Device — so engines written
/// over `&mut dyn Device` (the Activation engine, over a heterogeneous set of
/// present Devices) type-check against the same seam.
impl<T: Device + ?Sized> Device for &mut T {
    fn serial(&self) -> &str {
        (**self).serial()
    }

    fn kind(&self) -> DeviceKind {
        (**self).kind()
    }

    fn read(&mut self, feature: u16, register: u8) -> Result<Vec<u8>, DeviceError> {
        (**self).read(feature, register)
    }

    fn write(&mut self, feature: u16, register: u8, data: &[u8]) -> Result<(), DeviceError> {
        (**self).write(feature, register, data)
    }

    fn is_online(&self) -> bool {
        (**self).is_online()
    }

    fn set_online(&mut self, online: bool) {
        (**self).set_online(online)
    }
}

/// Which of the three HIDra-managed Devices this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// G915 (keyboard, `c33e`/`407C`).
    G915,
    /// G502 X Plus (mouse, `c095`/`4099`).
    G502X,
    /// PRO X (headset, `0aba`).
    ProX,
}

impl std::fmt::Display for DeviceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceKind::G915 => write!(f, "G915"),
            DeviceKind::G502X => write!(f, "G502 X"),
            DeviceKind::ProX => write!(f, "PRO X"),
        }
    }
}
