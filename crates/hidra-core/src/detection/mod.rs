//! The Detection & Channel engine (T3 / ticket #14).
//!
//! The engine enumerates the managed Devices, resolves each one's **live
//! Channel** (which Receiver it is reachable on) by **pinging**, and **dedupes
//! by serial** — so a Device paired to N Receivers (the G502 X is on both the
//! PowerPlay `c53a` and its dongle `c547`) appears **once**, on the Channel
//! whose link is active. It reads each Device's **serial**, **firmware version**
//! (`DEVICE FW VERSION 0x0003`) and **battery** on that live Channel, and
//! reacts to hot-plug by re-running detection and firing a **re-Activation**
//! hook for the Device(s) whose state changed.
//!
//! ## The seam (spec §11)
//!
//! The engine talks to Devices only through the [`crate::device::Device`] seam
//! — the single, sync test seam fixed by T1. A [`Candidate`] is one managed
//! Device behind one (Device, Receiver) transport path: the engine pings it
//! (`Device::is_online`) and reads firmware/battery (`Device::read`) on it.
//! The async, hardware-only half — enumerating real hidraw nodes, the ping's
//! timeout, the real HID++ reads — is isolated behind the [`NodeSource`] seam
//! and the [`transport`] adapter; it is **faked in CI** (no hidraw, no root)
//! and verified on the host afterwards.
//!
//! [`Detector`] (stateful: the last known state + the re-Activation hook) is
//! what the daemon drives: it resolves the candidates its [`NodeSource`] holds,
//! and calls the hook with the Devices whose state changed. T4 plugs the
//! Activation engine into [`Detector::with_hook`] and drives the `NodeSource`
//! from the udev-style detection events.
//!
//! # Glossary
//!
//! - **Channel** — the live link between a Device and a Receiver (one active at
//!   a time, e.g. the G502 X on its PowerPlay vs on its dongle). Resolving the
//!   Channel = pinging each of the Device's candidate Receivers and keeping the
//!   one that answers; a dormant Receiver's link times out (r3 §3, §5.3).
//! - **Dedupe by serial** — a Device paired to N Receivers yields N child nodes
//!   carrying the **same** serial; the engine reports the Device once, on its
//!   live Channel (r3 §4, §5.3).
//!
//! # Re-Activation hook (where T4 plugs the Activation engine)
//!
//! [`Detector::with_hook`] installs a callback fired after each (re-)detection
//! with the Devices whose **state changed** since the previous detection
//! (appeared, went online/offline, or switched Channel). A hot-plug that makes a
//! Device reachable fires the hook with that Device — that is where the active
//! Profile gets (re-)pushed (GLOSSARY: **Activation** runs at startup, on app
//! switch, and on hot-plug).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::device::Device;
use crate::device::DeviceKind;

use ids::format_firmware;

/// The re-Activation hook type: a callback the detector fires after each
/// (re-)detection with the Devices whose state changed. T4 plugs the Activation
/// engine here (see [`Detector::with_hook`]).
type ActivationHook = Arc<dyn Fn(&[DetectedDevice]) + Send + Sync>;

pub mod ids;
pub mod managers;
pub mod transport;

pub use ids::{
    DPI_RANGE, LOGITECH_VID, NodeHit, dedupe_by_serial, device_index, dj_slot, kind_for_id,
    normalize_serial, receiver_label, receiver_pid, validate_dpi,
};

/// A managed Device behind one (Device, Receiver) transport path.
///
/// A Device paired to N Receivers yields N candidates (same [`Device::serial`],
/// one per Receiver's child node); a wired Device yields one (Receiver label
/// "wired (direct)", no slot). The engine pings each candidate's Channel and
/// dedupes by serial, keeping the live one.
#[must_use]
pub struct Candidate {
    /// The Device (provides the serial, kind, ping, and the firmware/battery
    /// reads).
    pub device: Box<dyn Device>,
    /// The Receiver (carrier) this candidate's Channel is on — the label the
    /// report shows as the resolved live Channel (e.g. "PowerPlay (c53a)",
    /// "dongle (c547)", "wired (direct)").
    pub receiver: String,
    /// The product/WPID id the candidate's node reports (`0x4099` for a G502 X
    /// child node, `0x0aba` for a wired PRO X).
    pub wpid: u16,
    /// The DJ slot of this child node, `None` for a wired Device.
    pub slot: Option<u8>,
}

/// One Device as the engine reports it, after serial dedupe and Channel
/// resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedDevice {
    /// The Device's physical serial — the dedupe key.
    pub serial: String,
    /// The logical Device kind.
    pub kind: DeviceKind,
    /// The product/WPID id the live Channel's node reports.
    pub wpid: u16,
    /// The resolved live Channel's Receiver (which Receiver the Device is on).
    pub receiver: String,
    /// The DJ slot on that Receiver, if it is a paired child node.
    pub slot: Option<u8>,
    /// Whether the live Channel answered a ping (the Device is reachable now).
    pub live: bool,
    /// The firmware version (main application) read on the live Channel, if
    /// readable.
    pub firmware: Option<String>,
    /// The battery line read on the live Channel, if readable.
    pub battery: Option<String>,
}

/// The source of the managed Device candidates currently connected — the
/// detection boundary.
///
/// It **holds** the Devices HIDra has open (one [`Candidate`] per (Device,
/// Receiver) transport path). A hot-plug is the source gaining/losing a
/// candidate; a re-detection re-resolves the same held set (re-pinging to catch
/// a Channel switch). The production `NodeSource` (T4) is driven by the udev
/// detection events; tests use [`fakes::MemoryNodes`].
pub trait NodeSource: Send {
    /// The managed Device candidates currently connected.
    fn candidates(&mut self) -> &mut [Candidate];
}

/// DEVICE FW VERSION (`0x0003`) — the firmware feature the engine reads.
const FW_FEATURE: u16 = 0x0003;
/// The main-application firmware entity (entity 0), its register.
const FW_REG: u8 = 0x00;
/// The battery feature's register (all three battery features read reg 0x00).
const BATTERY_REG: u8 = 0x00;

/// The battery feature id per Device kind (the read the engine performs).
///
/// These match [`crate::device::fake::feature`] (the fixture's registry):
/// `0x1004` UNIFIED BATTERY (G502 X), `0x1001` BATTERY VOLTAGE (G915),
/// `0x1F20` ADC MEASUREMENT (PRO X).
fn battery_feature(kind: DeviceKind) -> u16 {
    match kind {
        DeviceKind::G502X => 0x1004,
        DeviceKind::G915 => 0x1001,
        DeviceKind::ProX => 0x1F20,
    }
}

/// Read the Device's firmware version (main-application entity of
/// `DEVICE FW VERSION 0x0003`) on its live Channel, formatted for display.
fn read_firmware(device: &mut Box<dyn Device>) -> Option<String> {
    device
        .read(FW_FEATURE, FW_REG)
        .ok()
        .and_then(|bytes| format_firmware(&bytes))
}

/// Read the Device's battery on its live Channel and render a line.
///
/// The engine core only proves the read reached the live Channel; the
/// production [`transport`] decodes the full feature fields (openlogi-hidpp).
/// The line here is deliberately minimal (feature id + first bytes) so a
/// battery-codec change does not break the detection tests — the tests assert
/// *presence*, not the exact byte layout.
fn read_battery(device: &mut Box<dyn Device>) -> Option<String> {
    let kind = device.kind();
    let feature = battery_feature(kind);
    let bytes = device.read(feature, BATTERY_REG).ok()?;
    let head = bytes
        .iter()
        .take(2)
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Some(format!("battery {feature:#06x}: {head}"))
}

/// Resolve the managed Devices from the current candidates: group by serial,
/// ping each candidate's Channel, keep the **live** one per serial (dedupe),
/// and read firmware + battery on it.
///
/// A Device paired to N Receivers yields N candidates with the same serial;
/// only the one whose RF Channel is active answers a ping (r3 §3.2 — one RF
/// link is live at a time). When **no** candidate is live (the Device is off,
/// or on a Receiver HIDra cannot reach) the first candidate is kept with
/// [`DetectedDevice::live`] = `false` so the Device is still reported (offline),
/// and it is not read (a dormant link would time out).
pub fn detect_devices(candidates: &mut [Candidate]) -> Vec<DetectedDevice> {
    // Group candidate indices by serial (a BTreeMap, so the resolved list is
    // ordered by serial — deterministic regardless of enumeration order).
    let mut by_serial: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, c) in candidates.iter().enumerate() {
        let serial = c.device.serial().to_string();
        by_serial.entry(serial).or_default().push(i);
    }

    let mut resolved = Vec::new();
    for (serial, indices) in &by_serial {
        // The live candidate: the first whose Channel answers a ping. For a
        // dually-paired Device that is the Receiver whose RF link is active.
        let winner = indices
            .iter()
            .find(|&&i| candidates[i].device.is_online())
            .copied()
            .unwrap_or(*indices.first().expect("a serial group holds at least one candidate"));
        let candidate = &mut candidates[winner];
        let device = &mut candidate.device;
        let live = device.is_online();
        let (firmware, battery) = if live {
            (read_firmware(device), read_battery(device))
        } else {
            (None, None)
        };
        resolved.push(DetectedDevice {
            serial: serial.clone(),
            kind: device.kind(),
            wpid: candidate.wpid,
            receiver: candidate.receiver.clone(),
            slot: candidate.slot,
            live,
            firmware,
            battery,
        });
    }
    resolved
}

/// A stateful detector: remembers the last resolved state so a (re-)detection
/// can diff it, and holds the re-Activation hook.
///
/// This is what the daemon drives: it resolves the candidates its [`NodeSource`]
/// holds, diffs against the last state, and fires the hook with the changed
/// Devices.
pub struct Detector<S: NodeSource> {
    source: S,
    /// The last resolved state, keyed by serial (for the change diff).
    last: BTreeMap<String, DetectedDevice>,
    /// The re-Activation hook (T4 plugs the Activation engine here).
    hook: Option<ActivationHook>,
}

impl<S: NodeSource> Detector<S> {
    /// A detector over the given [`NodeSource`], no hook yet.
    #[must_use]
    pub fn new(source: S) -> Self {
        Self {
            source,
            last: BTreeMap::new(),
            hook: None,
        }
    }

    /// Install the **re-Activation hook**: after each [`Detector::detect`], the
    /// callback is called with the Devices whose state changed since the
    /// previous detection (appeared, went online/offline, or switched Channel).
    /// This is where T4 wires the Activation engine: a hot-plug that makes a
    /// Device reachable fires the hook with that Device, which is where the
    /// active Profile is (re-)pushed.
    #[must_use]
    pub fn with_hook(self, hook: impl Fn(&[DetectedDevice]) + Send + Sync + 'static) -> Self {
        let mut this = self;
        this.hook = Some(Arc::new(hook));
        this
    }

    /// Run one detection: resolve the current candidates' live Channels, dedupe
    /// by serial, read firmware/battery, diff against the last state, and fire
    /// the re-Activation hook with the changed Devices. Returns the full
    /// resolved set (the `hidra devices` listing).
    pub fn detect(&mut self) -> Vec<DetectedDevice> {
        let current = detect_devices(self.source.candidates());
        let changed = diff_devices(&self.last, &current);
        self.last = current
            .iter()
            .map(|d| (d.serial.clone(), d.clone()))
            .collect();
        if let Some(hook) = &self.hook {
            hook(&changed);
        }
        current
    }

    /// The last resolved Devices (the `hidra devices` listing) — empty before
    /// the first [`Detector::detect`].
    #[must_use]
    pub fn devices(&self) -> Vec<DetectedDevice> {
        self.last.values().cloned().collect()
    }
}

/// The Devices whose state changed since the last detection: those present now
/// that are (a) new, or (b) present before but whose liveness or Channel
/// (Receiver) changed. A Device that disappeared is *not* re-activated
/// (nothing to push to), so it is excluded here (it is still reflected in the
/// `devices()` listing).
fn diff_devices(
    last: &BTreeMap<String, DetectedDevice>,
    current: &[DetectedDevice],
) -> Vec<DetectedDevice> {
    current
        .iter()
        .filter(|c| match last.get(&c.serial) {
            None => true,
            Some(prev) => prev.live != c.live || prev.receiver != c.receiver,
        })
        .cloned()
        .collect()
}

/// In-memory test fakes for the detection engine: a driveable [`NodeSource`]
/// (simulating a hot-plug) and a recording re-Activation hook.
pub mod fakes {
    use super::{Candidate, DetectedDevice, NodeSource};
    use std::sync::Mutex;

    /// A [`NodeSource`] that owns the currently-connected candidates. A test
    /// drives it to model a hot-plug / hot-unplug (a device node appearing or
    /// disappearing) by calling [`Self::add`] / [`Self::set`].
    #[derive(Default)]
    pub struct MemoryNodes {
        nodes: Vec<Candidate>,
    }

    impl MemoryNodes {
        /// A node set seeded with the given candidates.
        #[must_use]
        pub fn new(nodes: Vec<Candidate>) -> Self {
            Self { nodes }
        }

        /// An empty node set (nothing plugged in yet).
        #[must_use]
        pub fn empty() -> Self {
            Self { nodes: Vec::new() }
        }

        /// Replace the current candidate set (a hot-plug / hot-unplug).
        pub fn set(&mut self, nodes: Vec<Candidate>) {
            self.nodes = nodes;
        }

        /// Append one candidate (a device node appearing).
        pub fn add(&mut self, node: Candidate) {
            self.nodes.push(node);
        }
    }

    impl NodeSource for MemoryNodes {
        fn candidates(&mut self) -> &mut [Candidate] {
            &mut self.nodes
        }
    }

    /// A re-Activation hook that records every call, so a test asserts exactly
    /// which Devices triggered a re-Activation.
    #[derive(Debug, Default)]
    pub struct RecordingHook {
        calls: Mutex<Vec<Vec<DetectedDevice>>>,
    }

    impl RecordingHook {
        /// An empty recorder.
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Record one hook call (the Devices that changed).
        pub fn record(&self, changed: &[DetectedDevice]) {
            self.calls.lock().unwrap().push(changed.to_vec());
        }

        /// The Devices the most recent hook call carried, if any.
        #[must_use]
        pub fn last(&self) -> Option<Vec<DetectedDevice>> {
            self.calls.lock().unwrap().last().cloned()
        }

        /// The serials the most recent hook call carried (empty when none).
        #[must_use]
        pub fn last_serials(&self) -> Vec<String> {
            self.last()
                .map(|devices| devices.into_iter().map(|d| d.serial).collect())
                .unwrap_or_default()
        }

        /// The number of hook calls recorded.
        #[must_use]
        pub fn call_count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::{MemoryNodes, RecordingHook};
    use super::*;
    use crate::device::FakeDevice;
    use std::sync::Arc;

    /// Build a candidate over a `FakeDevice`, with the Receiver / wpid / slot a
    /// real node would carry.
    fn candidate(device: FakeDevice, receiver: &str, wpid: u16, slot: Option<u8>) -> Candidate {
        Candidate {
            device: Box::new(device),
            receiver: receiver.to_string(),
            wpid,
            slot,
        }
    }

    const POWERPLAY: &str = "PowerPlay (c53a)";
    const DONGLE: &str = "dongle (c547)";
    const WIRED: &str = "wired (direct)";

    // --- Channel resolution (ping) + serial dedupe ----------------------------

    #[test]
    fn resolves_the_live_channel_of_a_dually_paired_device() {
        // The G502 X is paired to the PowerPlay (live) AND its dongle (dormant):
        // two candidates, same serial. Only the live Channel answers a ping, so
        // the Device is reported ONCE, on the PowerPlay.
        let mut candidates = vec![
            candidate(
                FakeDevice::g502x().online(false), // dongle link dormant
                DONGLE,
                0x4099,
                Some(1),
            ),
            candidate(
                FakeDevice::g502x(),               // on the PowerPlay pad: live
                POWERPLAY,
                0x4099,
                Some(1),
            ),
        ];
        let resolved = detect_devices(&mut candidates);
        assert_eq!(resolved.len(), 1, "a dually-paired Device is reported once");
        let g502 = &resolved[0];
        assert_eq!(g502.serial, "7C61EB01");
        assert_eq!(g502.kind, DeviceKind::G502X);
        assert_eq!(g502.receiver, POWERPLAY, "the live Channel wins");
        assert!(g502.live);
    }

    #[test]
    fn a_dormant_only_device_is_reported_offline() {
        // Both Channels dormant (the Device is off, or HIDra cannot reach it):
        // still reported, on the first candidate, marked not live.
        let mut candidates = vec![candidate(
            FakeDevice::g502x().online(false),
            DONGLE,
            0x4099,
            Some(1),
        )];
        let resolved = detect_devices(&mut candidates);
        assert_eq!(resolved.len(), 1);
        assert!(!resolved[0].live);
        assert_eq!(resolved[0].receiver, DONGLE);
    }

    #[test]
    fn reports_every_present_device_with_its_own_serial() {
        // Three distinct Devices (one per managed kind), each on its own serial
        // → three reported Devices.
        let mut candidates = vec![
            candidate(FakeDevice::g915(), WIRED, 0xc33e, None),
            candidate(FakeDevice::g502x(), POWERPLAY, 0x4099, Some(1)),
            candidate(FakeDevice::pro_x(), WIRED, 0x0aba, None),
        ];
        let resolved = detect_devices(&mut candidates);
        assert_eq!(resolved.len(), 3);
        let serials: Vec<_> = resolved.iter().map(|d| d.serial.as_str()).collect();
        assert!(serials.contains(&"407CC33E"));
        assert!(serials.contains(&"7C61EB01"));
        assert!(serials.contains(&"046D0ABA"));
    }

    // --- Firmware + battery reads --------------------------------------------

    #[test]
    fn reads_firmware_on_the_live_channel() {
        // The G502 X's firmware (main application) is read on its live Channel.
        let mut candidates = vec![candidate(FakeDevice::g502x(), POWERPLAY, 0x4099, Some(1))];
        let resolved = detect_devices(&mut candidates);
        assert_eq!(
            resolved[0].firmware.as_deref(),
            Some("MPM 27.00.B0016"),
            "firmware is read via the 0x0003 main-application entity"
        );
    }

    #[test]
    fn reads_battery_on_the_live_channel_for_every_managed_kind() {
        // The battery is read on the live Channel. The test asserts presence,
        // not the exact byte codec (that is the transport's job).
        let mut g502 = vec![candidate(FakeDevice::g502x(), POWERPLAY, 0x4099, Some(1))];
        let mut g915 = vec![candidate(FakeDevice::g915(), WIRED, 0xc33e, None)];
        let mut prox = vec![candidate(FakeDevice::pro_x(), WIRED, 0x0aba, None)];
        for candidates in [&mut g502, &mut g915, &mut prox] {
            let resolved = detect_devices(candidates);
            assert!(
                resolved[0].battery.is_some(),
                "a live {} must report a battery line",
                resolved[0].kind
            );
        }
    }

    #[test]
    fn an_offline_device_reports_no_firmware_or_battery() {
        // A Device with no live Channel is not read (a dormant link would time
        // out), so its firmware/battery are absent.
        let mut candidates = vec![candidate(
            FakeDevice::g502x().online(false),
            DONGLE,
            0x4099,
            Some(1),
        )];
        let resolved = detect_devices(&mut candidates);
        assert!(!resolved[0].live);
        assert!(resolved[0].firmware.is_none());
        assert!(resolved[0].battery.is_none());
    }

    // --- Hot-plug: re-detection + re-Activation (the T4 hook) ----------------

    #[test]
    fn hot_plug_re_detects_and_fires_reactivation_for_that_device() {
        // Startup: only the G915 is present. Then the G502 X is hot-plugged onto
        // the PowerPlay → re-detection resolves it and the hook fires for the
        // G502 X (and only it).
        let nodes = MemoryNodes::new(vec![candidate(
            FakeDevice::g915(),
            WIRED,
            0xc33e,
            None,
        )]);
        let recorder = Arc::new(RecordingHook::new());
        let rec = recorder.clone();
        let mut detector = Detector::new(nodes).with_hook(move |changed| rec.record(changed));

        let first = detector.detect();
        assert_eq!(first.len(), 1);
        assert_eq!(
            recorder.last_serials(),
            vec!["407CC33E".to_string()],
            "the startup detection activates the devices present at boot"
        );

        // Hot-plug the G502 X (its node appears on the PowerPlay).
        detector
            .source
            .add(candidate(FakeDevice::g502x(), POWERPLAY, 0x4099, Some(1)));
        let second = detector.detect();
        assert_eq!(second.len(), 2, "both Devices are now reported");

        // Re-Activation fired, and only for the device whose state changed (the
        // hot-plugged G502 X) — not the unchanged G915.
        assert_eq!(
            recorder.last_serials(),
            vec!["7C61EB01".to_string()],
            "only the hot-plugged Device re-activates"
        );
    }

    #[test]
    fn one_receiver_gone_the_device_is_still_reachable_via_the_other() {
        // The G502 X is paired to the PowerPlay AND its dongle; it is live on the
        // PowerPlay. The PowerPlay is unplugged (its candidate gone) → the Device
        // is still reachable via the dongle (now its live Channel).
        let mut candidates = vec![
            candidate(FakeDevice::g502x().online(false), DONGLE, 0x4099, Some(1)),
            candidate(FakeDevice::g502x(), POWERPLAY, 0x4099, Some(1)),
        ];
        let resolved = detect_devices(&mut candidates);
        assert_eq!(resolved[0].receiver, POWERPLAY);

        // The PowerPlay candidate is gone; the dongle candidate is now the live
        // one (the mouse switched link, or the PowerPlay was removed).
        let _removed = candidates.remove(1);
        candidates[0].device = Box::new(FakeDevice::g502x()); // dongle now live
        let resolved = detect_devices(&mut candidates);
        assert_eq!(
            resolved[0].receiver,
            DONGLE,
            "with one Receiver gone the Device is still reachable via the other"
        );
        assert!(resolved[0].live);
    }

    #[test]
    fn a_channel_switch_fires_reactivation_for_that_device() {
        // The G502 X is on the PowerPlay; the PowerPlay is unplugged and the
        // device's link is now on its dongle → the Channel changed, so the hook
        // fires for the G502 X with its new Receiver.
        let nodes = MemoryNodes::new(vec![candidate(
            FakeDevice::g502x(),
            POWERPLAY,
            0x4099,
            Some(1),
        )]);
        let recorder = Arc::new(RecordingHook::new());
        let rec = recorder.clone();
        let mut detector = Detector::new(nodes).with_hook(move |changed| rec.record(changed));
        detector.detect(); // startup: G502 X on the PowerPlay.

        // PowerPlay gone; the Device is now live on its dongle.
        detector.source.set(vec![candidate(
            FakeDevice::g502x(),
            DONGLE,
            0x4099,
            Some(1),
        )]);
        let resolved = detector.detect();
        let g502 = resolved.iter().find(|d| d.serial == "7C61EB01").unwrap();
        assert_eq!(
            g502.receiver, DONGLE,
            "the Device is still reachable via its other Receiver"
        );
        assert!(g502.live);
        // Re-Activation fired for the G502 X (Channel switched PowerPlay→dongle).
        assert_eq!(
            recorder.last_serials(),
            vec!["7C61EB01".to_string()],
            "a Channel switch re-activates the affected Device"
        );
    }

    #[test]
    fn no_state_change_does_not_fire_reactivation() {
        // A re-detection that resolves the same Devices on the same Channels
        // fires the hook with an *empty* change set (no re-Activation needed).
        let nodes = MemoryNodes::new(vec![candidate(
            FakeDevice::g502x(),
            POWERPLAY,
            0x4099,
            Some(1),
        )]);
        let recorder = Arc::new(RecordingHook::new());
        let rec = recorder.clone();
        let mut detector = Detector::new(nodes).with_hook(move |changed| rec.record(changed));
        detector.detect();

        // Nothing changed (same Devices, same Channels): re-detect.
        detector.detect();
        assert!(
            recorder.last().is_some_and(|changed| changed.is_empty()),
            "an unchanged state must not re-activate"
        );
        assert_eq!(recorder.call_count(), 2);
    }

    #[test]
    fn a_hot_unplug_removes_the_device_and_does_not_reactivate_it() {
        // A Device that disappears (its node unplugged) is dropped from the
        // listing but is *not* re-activated (there is nothing to push to).
        let nodes = MemoryNodes::new(vec![
            candidate(FakeDevice::g915(), WIRED, 0xc33e, None),
            candidate(FakeDevice::g502x(), POWERPLAY, 0x4099, Some(1)),
        ]);
        let recorder = Arc::new(RecordingHook::new());
        let rec = recorder.clone();
        let mut detector = Detector::new(nodes).with_hook(move |changed| rec.record(changed));
        detector.detect(); // startup: both present.
        assert_eq!(recorder.call_count(), 1);
        assert_eq!(recorder.last_serials().len(), 2);

        // The G502 X is unplugged (its only candidate removed).
        detector
            .source
            .set(vec![candidate(FakeDevice::g915(), WIRED, 0xc33e, None)]);
        let resolved = detector.detect();
        assert_eq!(resolved.len(), 1, "only the G915 remains listed");
        assert!(
            resolved.iter().all(|d| d.serial != "7C61EB01"),
            "the unplugged Device is dropped from the listing"
        );
        // The removed Device is not re-activated; the unchanged G915 is not
        // either.
        assert!(
            recorder.last().is_some_and(|changed| changed.is_empty()),
            "a disappearance must not re-activate anything"
        );
    }
}
