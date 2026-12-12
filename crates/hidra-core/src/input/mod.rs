//! The `InputChannel` test seam and its in-memory fake.
//!
//! Host-side input (ADR-0002) is: the Core **exclusively grabs** the keyboard/
//! mouse evdev nodes (`EVIOCGRAB`), reads every event, and **re-injects** each
//! one via uinput — modifying only the mapped ones, letting system keys pass
//! through.
//!
//! The seam here is the surface through which the Core puts events *back into
//! the host*: **uinput reinjection**. That is the observable the Core is
//! tested against — "the right events reach uinput" — which is exactly what
//! [`MemoryInputChannel`] records. The *evdev in* half (the grab + read loop)
//! is the capture path that feeds the Mapping engine (P4); it is where events
//! come *from*, not the reinjection surface the Core is responsible for.
//!
//! [`UinputChannel`] is the real uinput backend (a skeleton for T1 — the full
//! grab + reinjection loop lands with the capture ticket). It requires
//! `/dev/uinput` at runtime and therefore runs only on hardware; the tests use
//! the fake.

use std::io;

use evdev::{AttributeSet, InputEvent, KeyCode, RelativeAxisCode, uinput::VirtualDevice};

/// Error returned by an [`InputChannel`] reinjection.
#[derive(Debug, thiserror::Error)]
#[error("input channel error: {0}")]
pub struct InputChannelError(pub String);

impl From<io::Error> for InputChannelError {
    fn from(e: io::Error) -> Self {
        Self(e.to_string())
    }
}

/// The host-input reinjection surface: the point where (possibly modified)
/// events are put back into the system via uinput.
pub trait InputChannel {
    /// Reinject one event. The real backend terminates the event sequence with
    /// a `SYN_REPORT` (uinput requires it); the fake records the event as-is so
    /// tests assert exactly what the Core decided to reinject.
    fn reinject(&mut self, event: &InputEvent) -> Result<(), InputChannelError>;
}

/// The real uinput backend: a virtual input device the Core emits events into.
///
/// Requires write access to `/dev/uinput` (granted by the `70-hidra.rules`
/// udev `uaccess`, ADR-0006). The virtual device **mirrors the captured
/// device's capabilities** (key codes, relative axes, `MSC_SCAN`): the
/// reinjection path forwards *every* event (ADR-0002), so the virtual device
/// must declare every type the source emits — a KEY the kernel did not announce
/// is silently dropped, and a MISC (`MSC_SCAN`) the virtual device did not
/// declare fails the write. Per r1-B §2.2 the reinjector mimes the physical
/// device rather than a generic one.
pub struct UinputChannel {
    device: VirtualDevice,
}

impl UinputChannel {
    /// Create (attach) the virtual input device named `name`, declaring the
    /// given capabilities. Fails if `/dev/uinput` is not writable — the caller
    /// should degrade (ADR-0006), not crash.
    ///
    /// `MSC_SCAN` is always declared: real keyboards prepend one `MSC_SCAN`
    /// (MISC) event before each `EV_KEY`, and the capture path forwards every
    /// event untouched except the mapped ones — so the virtual device must
    /// declare every event type the source emits.
    pub fn with_capabilities(
        name: &str,
        keys: &AttributeSet<KeyCode>,
        relative_axes: &AttributeSet<RelativeAxisCode>,
    ) -> io::Result<Self> {
        let mut msc = AttributeSet::default();
        msc.insert(evdev::MiscCode::MSC_SCAN);
        let device = VirtualDevice::builder()?
            .name(name)
            .with_keys(keys)?
            .with_relative_axes(relative_axes)?
            .with_msc(&msc)?
            .build()?;
        Ok(Self { device })
    }

    /// A plain virtual device with no declared capabilities (the T1 skeleton
    /// constructor — kept for call sites that only emit `EV_SYN`-terminated
    /// smoke events). Prefer [`Self::with_capabilities`] for capture.
    pub fn new(name: &str) -> io::Result<Self> {
        let device = VirtualDevice::builder()?.name(name).build()?;
        Ok(Self { device })
    }

    /// A virtual keyboard that declares `keys` (plus the full standard key
    /// set is *not* assumed — only what is passed). Used by the Macro replay
    /// path: the Macro's key codes are declared so the kernel does not drop
    /// the injected events.
    pub fn keyboard_with_keys(name: &str, keys: &AttributeSet<KeyCode>) -> io::Result<Self> {
        Self::with_capabilities(name, keys, &AttributeSet::default())
    }
}

impl InputChannel for UinputChannel {
    fn reinject(&mut self, event: &InputEvent) -> Result<(), InputChannelError> {
        // `emit` appends the required `SYN_REPORT`. A lone event therefore
        // reaches the compositor as a complete, terminated sequence.
        self.device
            .emit(std::slice::from_ref(event))
            .map_err(InputChannelError::from)
    }
}

mod fake {
    use super::*;

    /// In-memory [`InputChannel`] that records every reinjected event.
    ///
    /// The whole point of the seam: a test drives the Core and then reads
    /// [`Self::reinjected`] to assert exactly what would have gone to uinput —
    /// with no `/dev/uinput` and no root.
    #[derive(Debug, Default)]
    pub struct MemoryInputChannel {
        reinjected: Vec<InputEvent>,
    }

    impl MemoryInputChannel {
        /// An empty channel (nothing reinjected yet).
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// The events reinjected so far, in order.
        #[must_use]
        pub fn reinjected(&self) -> &[InputEvent] {
            &self.reinjected
        }
    }

    impl InputChannel for MemoryInputChannel {
        fn reinject(&mut self, event: &InputEvent) -> Result<(), InputChannelError> {
            self.reinjected.push(*event);
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use evdev::EventType;

        // Raw evdev event-type codes (KEY=1, RELATIVE=2, SYNCHRONIZATION=0).
        const EV_KEY: u16 = EventType::KEY.0;
        const EV_REL: u16 = EventType::RELATIVE.0;
        const EV_SYN: u16 = EventType::SYNCHRONIZATION.0;

        #[test]
        fn records_reinjected_key_press() {
            let mut chan = MemoryInputChannel::new();
            let press = InputEvent::new(EV_KEY, 30, 1); // KEY_A down
            chan.reinject(&press).unwrap();
            assert_eq!(chan.reinjected(), std::slice::from_ref(&press));
        }

        #[test]
        fn records_passthrough_then_modified_sequence() {
            // Simulate the Core's decision: let a mouse move pass, reinject a
            // (remapped) button, terminate with SYN. The observable is the
            // exact reinjected sequence.
            let mut chan = MemoryInputChannel::new();
            let move_x = InputEvent::new(EV_REL, 0, 12); // REL_X
            let btn = InputEvent::new(EV_KEY, 272, 1); // BTN_LEFT
            let syn = InputEvent::new(EV_SYN, 0, 0);
            for e in [&move_x, &btn, &syn] {
                chan.reinject(e).unwrap();
            }
            assert_eq!(chan.reinjected(), [move_x, btn, syn]);
        }

        #[test]
        fn empty_channel_has_reinjected_nothing() {
            let chan = MemoryInputChannel::new();
            assert!(chan.reinjected().is_empty());
        }
    }
}

pub use fake::MemoryInputChannel;
