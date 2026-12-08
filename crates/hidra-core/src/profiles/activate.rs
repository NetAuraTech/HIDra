//! The **Activation** engine: the idempotent push of the active Profile's
//! values to the present Devices (GLOSSARY, ADR-0004).
//!
//! Activation runs at **startup**, on **app switch**, and on **hot-plug** of a
//! Device. It is **idempotent**: running it twice with the same Profile and
//! the same Device state performs the same *effective* device state — the
//! engine reads each feature back before writing and skips a write whose value
//! the Device already holds, so a re-run after a success pushes nothing.
//!
//! Pushes are **best-effort per feature**: a failed write (device asleep, link
//! inactive) does not abort the Activation and is not fatal — it is recorded
//! in the [`WriteHistory`] and retried on the next Activation.
//!
//! # Device-agnostic by construction
//!
//! The engine talks to hardware only through the [`Device`](crate::device::Device)
//! seam. The reference write is the mouse DPI (`0x2201` ADJUSTABLE DPI — the
//! path T3 already proved on hardware via `set-dpi`); the per-feature surface
//! of T5–T10 hangs off [`push_device`] as their feature tables land.
//!
//! # The push set
//!
//! A [`Push`] is one value the active Profile asks of one Device: the feature
//! id, its register, and the encoded bytes. [`device_pushes`] builds the push
//! set from a [`Profile`](crate::config::Profile) for a Device kind; an empty
//! set means "this Profile asks nothing of this Device" and the Device is
//! skipped (nothing to push, nothing to fail).

use std::sync::Arc;

use crate::config::Profile;
use crate::device::{Device, DeviceError, DeviceKind};

use super::history::{Outcome, WriteEntry, WriteHistory};

/// ADJUSTABLE DPI (the G502 X's mouse-sensitivity feature).
pub const FEATURE_ADJUSTABLE_DPI: u16 = 0x2201;
/// BRIGHTNESS CONTROL (the G915's LED brightness).
pub const FEATURE_BRIGHTNESS: u16 = 0x8040;

/// The register of the current-DPI cell of ADJUSTABLE DPI (2 bytes, LE).
pub const REG_DPI_CURRENT: u8 = 0x00;
/// The register of the brightness level of BRIGHTNESS CONTROL (0..=100).
pub const REG_BRIGHTNESS: u8 = 0x01;

/// One value the Profile asks of one Device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Push {
    /// The HID++ feature id.
    pub feature: u16,
    /// The feature register.
    pub register: u8,
    /// The value's encoded bytes (what a successful write leaves on the Device).
    pub value: Vec<u8>,
}

/// The push set the active Profile asks of one Device, by kind.
///
/// v1 reference surface (ticket #15): the mouse DPI — the path the transport
/// already proves on hardware (`hidra set-dpi`). The G915 brightness rides
/// along as the second reference case so the engine is exercised on two
/// Devices; the remaining per-feature writes (report rate, EQ, sidetone, …)
/// land in T5–T10 and extend this mapping.
#[must_use]
pub fn device_pushes(kind: DeviceKind, profile: &Profile) -> Vec<Push> {
    match kind {
        DeviceKind::G502X => vec![Push {
            feature: FEATURE_ADJUSTABLE_DPI,
            register: REG_DPI_CURRENT,
            value: profile.g502_x.dpi.to_le_bytes().to_vec(),
        }],
        DeviceKind::G915 => vec![Push {
            feature: FEATURE_BRIGHTNESS,
            register: REG_BRIGHTNESS,
            value: vec![profile.g915.brightness],
        }],
        // PRO X: EQ (0x8310) + sidetone (0x8300) writes land in T7; no push
        // yet, so the headset is skipped rather than half-pushed.
        DeviceKind::ProX => Vec::new(),
    }
}

/// The result of one Activation run: what was attempted, what reached the
/// Devices, and what failed (to be retried on the next state change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationOutcome {
    /// The Profile that was pushed.
    pub profile_id: String,
    /// Devices considered (every present Device is considered, online or not).
    pub devices_considered: Vec<DeviceKind>,
    /// Feature writes attempted (one per push, on devices with a push set).
    pub writes_attempted: Vec<WriteEntry>,
    /// The attempted writes whose failure is retried on the next Activation.
    pub failures: Vec<WriteEntry>,
}

impl ActivationOutcome {
    /// Whether every attempted write reached its Device.
    #[must_use]
    pub fn all_succeeded(&self) -> bool {
        self.failures.is_empty()
    }
}

/// The Activation engine: pushes a Profile to the present Devices through the
/// [`Device`] seam, idempotently and best-effort.
///
/// `D` is the concrete Device type (or `dyn Device` for a heterogeneous set —
/// the blanket impl makes `&mut dyn Device` a `Device` too).
pub struct Activate<'a, D: Device + ?Sized> {
    devices: Vec<&'a mut D>,
    history: Arc<WriteHistory>,
}

impl<'a, D: Device + ?Sized> Activate<'a, D> {
    /// An engine over the given present Devices, recording into `history`.
    #[must_use]
    pub fn new(devices: Vec<&'a mut D>, history: Arc<WriteHistory>) -> Self {
        Self { devices, history }
    }

    /// Push `profile` to every Device: for each Device, build its push set
    /// from the Profile and write each value, skipping the writes the Device
    /// already holds (idempotence by read-back) and recording every attempt
    /// in the history (best-effort — a failure is recorded, never fatal).
    pub fn run(&mut self, profile: &Profile) -> ActivationOutcome {
        let mut outcome = ActivationOutcome {
            profile_id: profile.id.clone(),
            devices_considered: Vec::new(),
            writes_attempted: Vec::new(),
            failures: Vec::new(),
        };
        for device in &mut self.devices {
            let kind = device.kind();
            outcome.devices_considered.push(kind);
            for push in device_pushes(kind, profile) {
                let entry = push_one(device, kind, &push, &self.history);
                if let Outcome::Failed(_) = &entry.outcome {
                    outcome.failures.push(entry.clone());
                }
                outcome.writes_attempted.push(entry);
            }
        }
        outcome
    }
}

/// Write one value to one Device: read it back first, skip when it already
/// holds the value (idempotence), otherwise write — and record the attempt.
fn push_one<D: Device + ?Sized>(
    device: &mut D,
    kind: DeviceKind,
    push: &Push,
    history: &WriteHistory,
) -> WriteEntry {
    fn entry<D: Device + ?Sized>(
        device: &D,
        kind: DeviceKind,
        push: &Push,
        outcome: Outcome,
    ) -> WriteEntry {
        WriteEntry {
            kind,
            serial: device.serial().to_string(),
            feature: push.feature,
            register: push.register,
            value: push.value.clone(),
            outcome,
        }
    }
    // An offline Device (asleep, link inactive) cannot be read or written:
    // record the failure (the next Activation retries it).
    if !device.is_online() {
        let e = entry(device, kind, push, Outcome::Failed("device offline".into()));
        history.record(e.clone());
        return e;
    }
    // Idempotence: when the Device already holds the Profile's value, the
    // push is a no-op — recorded as a success, without touching the wire.
    if let Ok(current) = device.read(push.feature, push.register)
        && current == push.value
    {
        let e = entry(device, kind, push, Outcome::Ok);
        history.record(e.clone());
        return e;
    }
    let outcome = match device.write(push.feature, push.register, &push.value) {
        Ok(()) => Outcome::Ok,
        Err(DeviceError(msg)) => Outcome::Failed(msg),
    };
    let e = entry(device, kind, push, outcome);
    history.record(e.clone());
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::G502XConfig;
    use crate::device::FakeDevice;

    /// The in-memory harness: the active Profile + the present Devices, driven
    /// exactly like the daemon drives it (a fresh engine per Activation).
    struct Harness {
        root: std::path::PathBuf,
        manager: crate::profiles::manage::ProfileManager,
        history: Arc<WriteHistory>,
    }

    impl Harness {
        fn new(tag: &str) -> Self {
            let mut root = std::env::temp_dir();
            root.push(format!("hidra-activate-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let manager = crate::profiles::manage::ProfileManager::open(&root);
            Self {
                root,
                manager,
                history: Arc::new(WriteHistory::new()),
            }
        }

        fn cleanup(&self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn read_dpi(device: &mut dyn Device) -> u16 {
        let bytes = device
            .read(FEATURE_ADJUSTABLE_DPI, REG_DPI_CURRENT)
            .unwrap();
        u16::from_le_bytes([bytes[0], bytes[1]])
    }

    #[test]
    fn push_is_verifiable_by_re_read() {
        // The acceptance case: change the mouse DPI via the active Profile,
        // then re-read the Device and see the pushed value.
        let h = Harness::new("rereread");
        let profile = h.manager.active().unwrap();
        assert_eq!(profile.g502_x.dpi, 850); // the default Profile's value
        let mut g502 = FakeDevice::g502x(); // fixture holds 2400
        assert_eq!(read_dpi(&mut g502), 2400);

        let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert!(outcome.all_succeeded());
        // Re-read the Device: the pushed value is there.
        assert_eq!(read_dpi(&mut g502), 850);
        assert_eq!(
            h.history.failures().len(),
            0,
            "a successful push leaves no failure to retry"
        );
        h.cleanup();
    }

    #[test]
    fn changing_the_profile_and_activating_again_pushes_the_new_value() {
        let h = Harness::new("switch");
        h.manager.create("High DPI").unwrap();
        {
            // Give "high-dpi" a DPI of 3200 and make it active.
            let mut p = h.manager.store().load_profile("high-dpi").unwrap();
            p.g502_x = G502XConfig {
                dpi: 3200,
                ..Default::default()
            };
            h.manager.store().save_profile(&p).unwrap();
            h.manager.set_active("high-dpi").unwrap();
        }
        let mut g502 = FakeDevice::g502x();
        let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&h.manager.active().unwrap());
        assert!(outcome.all_succeeded());
        assert_eq!(read_dpi(&mut g502), 3200);
        h.cleanup();
    }

    #[test]
    fn activation_is_idempotent_running_twice_pushes_once_effectively() {
        // The first run writes the value; the second run reads it back, sees
        // the Device already holds it, and performs no further write. The
        // observable is the Device's absorbed-write count: it grows by exactly
        // one across both runs (one effective push).
        let h = Harness::new("idempotent");
        let profile = h.manager.active().unwrap();
        let mut g502 = FakeDevice::g502x();
        let history = h.history.clone();

        {
            let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], history.clone());
            let first = engine.run(&profile);
            assert!(first.all_succeeded());
        }
        assert_eq!(read_dpi(&mut g502), 850);
        assert_eq!(g502.write_count(), 1, "the first run pushed once");

        {
            let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], history.clone());
            let second = engine.run(&profile);
            assert!(second.all_succeeded());
        }
        assert_eq!(read_dpi(&mut g502), 850, "the value is unchanged");
        assert_eq!(
            g502.write_count(),
            1,
            "the second Activation performed no new write (idempotent)"
        );
        // The history still records the second run's attempt (the read-back
        // verification), so the audit trail shows both runs.
        assert_eq!(history.len(), 2);
        h.cleanup();
    }

    #[test]
    fn per_feature_best_effort_one_device_failing_does_not_stop_the_others() {
        // The G502 X is asleep (offline) while the G915 is live: the G915's
        // brightness push still reaches its Device, and the G502 X failure is
        // recorded, not fatal.
        let h = Harness::new("besteffort");
        let profile = h.manager.active().unwrap();
        let mut asleep = FakeDevice::g502x().online(false);
        let mut live = FakeDevice::g915();
        let mut engine = Activate::new(
            vec![&mut asleep as &mut dyn Device, &mut live],
            h.history.clone(),
        );
        let outcome = engine.run(&profile);
        assert!(!outcome.all_succeeded(), "the offline Device's push failed");
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].kind, DeviceKind::G502X);
        // The G915's brightness (default 50) was pushed — the fake starts at
        // 50, so the push is the idempotent no-op success.
        let brightness = live.read(FEATURE_BRIGHTNESS, REG_BRIGHTNESS).unwrap();
        assert_eq!(brightness, vec![50]);
        h.cleanup();
    }

    #[test]
    fn failed_push_is_retried_on_the_next_state_change() {
        // The mouse is asleep at startup: the DPI push fails (recorded, not
        // fatal). The mouse wakes (the next state change) → the next
        // Activation retries and succeeds.
        let h = Harness::new("retry");
        let profile = h.manager.active().unwrap();
        let mut g502 = FakeDevice::g502x().online(false);
        let history = h.history.clone();

        let first = {
            let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], history.clone());
            engine.run(&profile)
        };
        assert!(!first.all_succeeded());
        assert_eq!(first.failures.len(), 1);
        assert!(matches!(
            &first.failures[0].outcome,
            Outcome::Failed(msg) if msg == "device offline"
        ));
        assert_eq!(g502.write_count(), 0, "the failed push reached nothing");

        // The Device wakes up (hot-plug / channel back) → re-Activation.
        g502.set_online(true);
        assert_eq!(read_dpi(&mut g502), 2400, "the failed push changed nothing");
        let second = {
            let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], history.clone());
            engine.run(&profile)
        };
        assert!(second.all_succeeded(), "the retry reached the awake Device");
        assert_eq!(read_dpi(&mut g502), 850, "the retried push landed");
        assert_eq!(g502.write_count(), 1, "exactly one effective write");
        // The history carries both attempts: the failure and the retry.
        assert_eq!(history.len(), 2);
        assert_eq!(history.failures().len(), 1);
        h.cleanup();
    }

    #[test]
    fn a_device_with_no_push_set_is_skipped() {
        // The PRO X has no v1 push surface yet: present, online, and still
        // produces no write and no failure.
        let h = Harness::new("skipped");
        let profile = h.manager.active().unwrap();
        let mut prox = FakeDevice::pro_x();
        let mut engine = Activate::new(vec![&mut prox as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert_eq!(outcome.devices_considered, vec![DeviceKind::ProX]);
        assert!(outcome.writes_attempted.is_empty());
        assert!(h.history.is_empty());
        h.cleanup();
    }

    #[test]
    fn every_present_device_is_considered_not_only_the_changed_one() {
        let h = Harness::new("alldevices");
        let profile = h.manager.active().unwrap();
        let mut g502 = FakeDevice::g502x();
        let mut g915 = FakeDevice::g915();
        let mut engine = Activate::new(
            vec![&mut g502 as &mut dyn Device, &mut g915],
            h.history.clone(),
        );
        let outcome = engine.run(&profile);
        assert_eq!(
            outcome.devices_considered,
            vec![DeviceKind::G502X, DeviceKind::G915]
        );
        assert_eq!(outcome.writes_attempted.len(), 2);
        h.cleanup();
    }
}
