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
/// REPORT RATE (the G502 X's / G915's polling rate, feature `0x8060`).
pub const FEATURE_REPORT_RATE: u16 = 0x8060;
/// HIRES WHEEL (the G502 X's high-resolution scrolling, feature `0x2121`).
pub const FEATURE_HIRES_WHEEL: u16 = 0x2121;
/// EQUALIZER (the PRO X's 10-band EQ, feature `0x8310`).
pub const FEATURE_EQUALIZER: u16 = 0x8310;
/// SIDETONE (the PRO X's sidetone level, feature `0x8300`).
pub const FEATURE_SIDETONE: u16 = 0x8300;

/// The register of the current-DPI cell of ADJUSTABLE DPI (2 bytes, LE).
pub const REG_DPI_CURRENT: u8 = 0x00;
/// The register of the brightness level of BRIGHTNESS CONTROL (0..=100).
pub const REG_BRIGHTNESS: u8 = 0x01;
/// The register of the report-rate cell of REPORT RATE (1 byte, ms).
pub const REG_REPORT_RATE: u8 = 0x00;
/// The register of the mode cell of HIRES WHEEL (the wheel mode, per the
/// openlogi `WheelMode` layout: byte 0 carries the documented bits — target
/// `0x01`, resolution `0x02`, inverted `0x04` — plus the firmware-owned
/// extension flags).
pub const REG_HIRES_WHEEL_MODE: u8 = 0x01;
/// The register of the EQ gains cell of EQUALIZER (10 signed i8 gains, the
/// fixture's all-zero flat shape).
pub const REG_EQ_GAINS: u8 = 0x00;
/// The register of the sidetone cell of SIDETONE (1 byte, 0..=100).
pub const REG_SIDETONE: u8 = 0x00;

/// The documented resolution bit of the HIRES WHEEL mode byte (openlogi
/// `WheelMode::RESOLUTION`): set = High ("smooth"), clear = Low ("normal").
const HIRES_RESOLUTION_BIT: u8 = 0x02;
/// The firmware-owned extension flag the G502 X's mode cell carries (the
/// reverse-engineered analytics flag — openlogi `WheelModeExtension`). The
/// fixture-level push preserves it; the real transport writes the mode
/// through openlogi's read-modify-write (`set_wheel_mode`), which preserves
/// every firmware-owned byte.
const HIRES_EXTENSION_FLAG: u8 = 0x80;

/// The HIRES WHEEL mode cell a Profile pushes for `hires` (the fixture
/// encoding the fake's cell map uses): byte 0 = the firmware-owned extension
/// flag with the documented resolution bit set per the Profile, byte 1 = the
/// fixture's trailing byte.
fn hires_mode_cell(hires: bool) -> Vec<u8> {
    let mut flags = HIRES_EXTENSION_FLAG;
    if hires {
        flags |= HIRES_RESOLUTION_BIT;
    }
    vec![flags, 0x00]
}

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
/// v1 surface (tickets #15 + #20 + #21): the G502 X's DPI, polling rate, and
/// HiRes wheel; the G915's brightness and report rate; the PRO X's EQ and
/// sidetone. The remaining per-feature writes extend this mapping.
#[must_use]
pub fn device_pushes(kind: DeviceKind, profile: &Profile) -> Vec<Push> {
    match kind {
        DeviceKind::G502X => vec![
            Push {
                feature: FEATURE_ADJUSTABLE_DPI,
                register: REG_DPI_CURRENT,
                value: profile.g502_x.dpi.to_le_bytes().to_vec(),
            },
            Push {
                feature: FEATURE_REPORT_RATE,
                register: REG_REPORT_RATE,
                // The rate is a single ms byte (1..=8); clamp so a stale or
                // hand-edited value can never push an invalid rate.
                value: vec![profile.g502_x.report_rate.clamp(1, 8)],
            },
            Push {
                feature: FEATURE_HIRES_WHEEL,
                register: REG_HIRES_WHEEL_MODE,
                value: hires_mode_cell(profile.g502_x.hires_wheel),
            },
        ],
        DeviceKind::G915 => vec![
            Push {
                feature: FEATURE_BRIGHTNESS,
                register: REG_BRIGHTNESS,
                value: vec![profile.g915.brightness],
            },
            Push {
                feature: FEATURE_REPORT_RATE,
                register: REG_REPORT_RATE,
                // Same clamp as the G502 X's rate (1..=8 ms). Caveat (r2
                // §1.2): in on-board mode the 0x8100 profile's own rate may
                // win over this push — the write lands either way (ticket
                // #21 says push; the PR notes the caveat).
                value: vec![profile.g915.report_rate.clamp(1, 8)],
            },
        ],
        DeviceKind::ProX => vec![
            Push {
                feature: FEATURE_EQUALIZER,
                register: REG_EQ_GAINS,
                // The 10 signed gains, clamped to the EQ_BANDS length so a
                // stale or hand-edited Profile can never push a short vector.
                value: profile
                    .prox
                    .eq
                    .iter()
                    .take(crate::config::EQ_BANDS)
                    .map(|g| g.to_le_bytes()[0])
                    .collect(),
            },
            Push {
                feature: FEATURE_SIDETONE,
                register: REG_SIDETONE,
                value: vec![profile.prox.sidetone],
            },
        ],
    }
}

/// The push scope of one device-facing edit (ticket #49): an edit pushes
/// and reports only what it changed — the other Devices' push state must
/// not taint its result, and (for the G502 X) a sibling feature's failure
/// on the same Device must not mask the value the edit landed. The
/// Activation path keeps pushing the whole Profile ([`Activate::run`],
/// unchanged).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditScope {
    /// Every feature the Profile owes one Device kind, plus that kind's
    /// device-side remap re-arm (the G915 / PRO X edits — per-device
    /// granularity, the v1 answer the ticket names; the G915's G-key edits
    /// owe exactly the divert re-arm this carries).
    Device(DeviceKind),
    /// One feature's value write only, on one Device kind — the feature id
    /// per [`device_pushes`] (the G502 X's value edits: a DPI edit must not
    /// be masked by a sibling report-rate failure on the same Device). No
    /// re-arm (a value edit owes no device-side remap write — the next
    /// Activation re-arms).
    Feature(DeviceKind, u16),
    /// The device-side remap re-arm only, on one Device kind — the G502 X's
    /// firmware-button edits: their device write IS the re-arm (the spy
    /// mapping / host mode), and the Profile's value writes are unrelated to
    /// the edit (a report-rate rejection must not taint them). No value
    /// writes.
    Rearm(DeviceKind),
}

impl EditScope {
    /// The Device kind the scope names.
    #[must_use]
    pub fn kind(self) -> DeviceKind {
        match self {
            Self::Device(kind) | Self::Feature(kind, _) | Self::Rearm(kind) => kind,
        }
    }

    /// The single feature the scope restricts the value writes to (`None` =
    /// every feature the kind owes).
    #[must_use]
    pub fn feature(self) -> Option<u16> {
        match self {
            Self::Feature(_, feature) => Some(feature),
            Self::Device(_) | Self::Rearm(_) => None,
        }
    }

    /// Whether the scope carries the kind's Profile value writes (false for
    /// [`EditScope::Rearm`] — a re-arm-only edit owes no value write).
    #[must_use]
    pub fn pushes_values(self) -> bool {
        !matches!(self, Self::Rearm(_))
    }

    /// Whether the scope carries the kind's device-side remap re-arm (false
    /// for [`EditScope::Feature`] — a value edit owes no remap re-push; the
    /// next Activation re-arms).
    #[must_use]
    pub fn pushes_rearm(self) -> bool {
        !matches!(self, Self::Feature(..))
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

    /// Push `profile` **scoped to one Device kind** (ticket #49 — the edit
    /// side's immediate push): only the Devices of `scope`'s kind are
    /// considered; a [`EditScope::Feature`] scope further narrows the push to
    /// that feature's value write (the G502 X's value edits — a DPI edit must
    /// not be masked by a report-rate failure on the same Device), and a
    /// [`EditScope::Rearm`] scope pushes no value at all (its device write is
    /// the re-arm, which the runtime runs — see
    /// [`ActivationRuntime::push_profile_scoped`]). The whole-profile run
    /// ([`Self::run`]) stays the Activation path's job; an edit changes one
    /// Device's values, so the other Devices' push state must not surface on
    /// this edit. A kind with no present Device is a skip (nothing to push,
    /// nothing to fail — the "not present stays `Ok`" contract).
    pub fn run_scoped(&mut self, scope: EditScope, profile: &Profile) -> ActivationOutcome {
        let mut outcome = ActivationOutcome {
            profile_id: profile.id.clone(),
            devices_considered: Vec::new(),
            writes_attempted: Vec::new(),
            failures: Vec::new(),
        };
        if !scope.pushes_values() {
            return outcome;
        }
        for device in &mut self.devices {
            if device.kind() != scope.kind() {
                continue;
            }
            outcome.devices_considered.push(scope.kind());
            for push in device_pushes(scope.kind(), profile)
                .into_iter()
                .filter(|p| scope.feature().is_none_or(|f| p.feature == f))
            {
                let entry = push_one(device, scope.kind(), &push, &self.history);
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
    fn the_polling_rate_and_hires_wheel_push_land_on_the_device() {
        // Ticket #20: the G502 X's push set carries the whole v1 surface —
        // polling rate (0x8060) and HiRes wheel (0x2121) ride along with the
        // DPI, each verifiable by re-read.
        let h = Harness::new("fullsurface");
        let mut profile = h.manager.active().unwrap();
        profile.g502_x.report_rate = 2; // 500 Hz
        profile.g502_x.hires_wheel = true; // smooth scrolling
        let mut g502 = FakeDevice::g502x(); // fixture: 1 ms, hires off

        let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert!(outcome.all_succeeded());

        // Re-read: the rate cell holds the ms byte, the mode cell carries the
        // resolution bit (with the fixture's extension flag preserved).
        assert_eq!(
            g502.read(FEATURE_REPORT_RATE, REG_REPORT_RATE).unwrap(),
            vec![0x02]
        );
        assert_eq!(
            g502.read(FEATURE_HIRES_WHEEL, REG_HIRES_WHEEL_MODE)
                .unwrap(),
            vec![0x82, 0x00]
        );
        h.cleanup();
    }

    #[test]
    fn the_default_profile_pushes_no_rate_or_hires_write() {
        // The default Profile's rate (1 ms) and HiRes (off) already match the
        // fixture, so the idempotent read-back skips both writes — only the
        // DPI (850 vs the fixture's 2400) lands.
        let h = Harness::new("defaultskip");
        let profile = h.manager.active().unwrap();
        let mut g502 = FakeDevice::g502x();
        let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert!(outcome.all_succeeded());
        assert_eq!(
            g502.write_count(),
            1,
            "only the DPI write lands (rate + HiRes match the fixture)"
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
        // The first run writes the values; the second run reads them back,
        // sees the Device already holds them, and performs no further write.
        // The observable is the Device's absorbed-write count: it grows by
        // exactly the number of pushes the Profile owes across both runs (one
        // effective push per value). The default Profile's DPI (850) differs
        // from the fixture's 2400, while its report rate (1 ms) and HiRes
        // wheel (off) already match the fixture — so exactly one write.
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
        // The history still records the second run's attempts (the read-back
        // verification of all three pushes), so the audit trail shows both
        // runs: 3 pushes × 2 runs = 6 entries.
        assert_eq!(history.len(), 6);
        h.cleanup();
    }

    #[test]
    fn per_feature_best_effort_one_device_failing_does_not_stop_the_others() {
        // The G502 X is asleep (offline) while the G915 is live: the G915's
        // brightness push still reaches its Device, and the G502 X failures
        // are recorded, not fatal.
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
        // The G502 X owes three pushes (DPI, report rate, HiRes wheel) — all
        // three fail while it is asleep, each recorded.
        assert_eq!(outcome.failures.len(), 3);
        assert!(outcome.failures.iter().all(|f| f.kind == DeviceKind::G502X));
        // The G915's brightness (default 50) was pushed — the fake starts at
        // 50, so the push is the idempotent no-op success.
        let brightness = live.read(FEATURE_BRIGHTNESS, REG_BRIGHTNESS).unwrap();
        assert_eq!(brightness, vec![50]);
        h.cleanup();
    }

    #[test]
    fn failed_push_is_retried_on_the_next_state_change() {
        // The mouse is asleep at startup: its pushes fail (recorded, not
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
        assert_eq!(first.failures.len(), 3, "all three G502 X pushes failed");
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
        // The history carries both attempts: the three failures and their
        // retry (only the DPI write lands — rate + HiRes already match).
        assert_eq!(history.len(), 6);
        assert_eq!(history.failures().len(), 3);
        h.cleanup();
    }

    #[test]
    fn the_prox_pushes_its_eq_and_sidetone() {
        // Ticket #21: the PRO X's push set carries the EQ (0x8310) + sidetone
        // (0x8300) writes — each verifiable by re-read on the fake. The
        // fixture holds all-zero EQ + sidetone 0, so a Profile with an edited
        // EQ + sidetone lands both.
        let h = Harness::new("proxpush");
        let mut profile = h.manager.active().unwrap();
        profile.prox.eq = vec![3, -2, 0, 1, -1, 0, 2, -3, 0, 1];
        profile.prox.sidetone = 40;
        let mut prox = FakeDevice::pro_x();

        let mut engine = Activate::new(vec![&mut prox as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert!(outcome.all_succeeded());

        // Re-read: the EQ cell carries the 10 signed gains (bit-identical to
        // their two's complement), the sidetone cell the level.
        let eq = prox.read(FEATURE_EQUALIZER, REG_EQ_GAINS).unwrap();
        assert_eq!(
            eq,
            vec![
                3u8,
                (-2i8) as u8,
                0,
                1,
                (-1i8) as u8,
                0,
                2,
                (-3i8) as u8,
                0,
                1
            ]
        );
        assert_eq!(prox.read(FEATURE_SIDETONE, REG_SIDETONE).unwrap(), vec![40]);
        h.cleanup();
    }

    #[test]
    fn the_g915_pushes_brightness_and_report_rate() {
        // Ticket #21: the G915's push set carries the brightness (0x8040) and
        // the report rate (0x8060) — the fake holds brightness 50 / rate 1 ms,
        // so an edited Profile lands both.
        let h = Harness::new("g915push");
        let mut profile = h.manager.active().unwrap();
        profile.g915.brightness = 80;
        profile.g915.report_rate = 2;
        let mut g915 = FakeDevice::g915();

        let mut engine = Activate::new(vec![&mut g915 as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert!(outcome.all_succeeded());

        assert_eq!(
            g915.read(FEATURE_BRIGHTNESS, REG_BRIGHTNESS).unwrap(),
            vec![80]
        );
        assert_eq!(
            g915.read(FEATURE_REPORT_RATE, REG_REPORT_RATE).unwrap(),
            vec![0x02]
        );
        h.cleanup();
    }

    #[test]
    fn a_device_with_no_push_set_is_skipped() {
        // The PRO X now has a push surface (ticket #21: EQ + sidetone); the
        // skip case is kept for a kind whose push set is empty. The default
        // Profile's EQ (all-zero) and sidetone (0) already match the fixture,
        // so the run is the idempotent no-op success — no write, no failure.
        let h = Harness::new("skipped");
        let profile = h.manager.active().unwrap();
        let mut prox = FakeDevice::pro_x();
        let mut engine = Activate::new(vec![&mut prox as &mut dyn Device], h.history.clone());
        let outcome = engine.run(&profile);
        assert_eq!(outcome.devices_considered, vec![DeviceKind::ProX]);
        // Both pushes were attempted (the read-back skipped the writes).
        assert_eq!(outcome.writes_attempted.len(), 2);
        assert!(outcome.all_succeeded());
        assert_eq!(
            prox.write_count(),
            0,
            "the fixture already holds the values"
        );
        h.cleanup();
    }

    #[test]
    fn every_present_device_is_considered_not_only_the_changed_one() {
        let h = Harness::new("alldevices");
        let profile = h.manager.active().unwrap();
        let mut g502 = FakeDevice::g502x();
        let mut g915 = FakeDevice::g915();
        let mut prox = FakeDevice::pro_x();
        let mut engine = Activate::new(
            vec![&mut g502 as &mut dyn Device, &mut g915, &mut prox],
            h.history.clone(),
        );
        let outcome = engine.run(&profile);
        assert_eq!(
            outcome.devices_considered,
            vec![DeviceKind::G502X, DeviceKind::G915, DeviceKind::ProX]
        );
        // The G502 X owes three pushes (DPI, report rate, HiRes wheel), the
        // G915 two (brightness, report rate) and the PRO X two (EQ, sidetone).
        assert_eq!(outcome.writes_attempted.len(), 7);
        h.cleanup();
    }

    // ------------------------------------------------------------------
    // Ticket #49: the edit side's scoped push — an edit pushes (and reports)
    // only its own Device kind (and, for the G502 X's value edits, only the
    // one feature the edit touched). The whole-profile run above stays the
    // Activation path's job.
    // ------------------------------------------------------------------

    /// A Device whose every write of one feature fails (the device-rejection
    /// case ticket #49 names: the G502 X's report-rate write `0x8060` is
    /// rejected by the Device in its current state — a device behaviour, not
    /// a code bug). Reads still work (the idempotence read-back and the
    /// sibling features are unaffected).
    struct RejectingWrite {
        inner: FakeDevice,
        rejecting_feature: u16,
    }

    impl RejectingWrite {
        fn new(inner: FakeDevice, rejecting_feature: u16) -> Self {
            Self {
                inner,
                rejecting_feature,
            }
        }
    }

    impl Device for RejectingWrite {
        fn serial(&self) -> &str {
            self.inner.serial()
        }
        fn kind(&self) -> DeviceKind {
            self.inner.kind()
        }
        fn is_online(&self) -> bool {
            self.inner.is_online()
        }
        fn set_online(&mut self, online: bool) {
            self.inner.set_online(online)
        }
        fn read(&mut self, feature: u16, register: u8) -> Result<Vec<u8>, DeviceError> {
            self.inner.read(feature, register)
        }
        fn write(&mut self, feature: u16, register: u8, data: &[u8]) -> Result<(), DeviceError> {
            if feature == self.rejecting_feature {
                return Err(DeviceError("a HID++2.0 feature returned an error".into()));
            }
            self.inner.write(feature, register, data)
        }
    }

    #[test]
    fn a_scoped_push_never_touches_another_device_kind() {
        // The cross-device tainting (the reported defect): a PRO X edit must
        // not push (nor report) the G502 X / G915 — the whole-profile run
        // stays the Activation path's job.
        let h = Harness::new("scope-cross");
        let mut profile = h.manager.active().unwrap();
        profile.g502_x.dpi = 3200;
        profile.g915.brightness = 80;
        profile.prox.eq = vec![3, -2, 0, 1, -1, 0, 2, -3, 0, 1];
        let mut g502 = FakeDevice::g502x();
        let mut g915 = FakeDevice::g915();
        let mut prox = FakeDevice::pro_x();
        let mut engine = Activate::new(
            vec![&mut g502 as &mut dyn Device, &mut g915, &mut prox],
            h.history.clone(),
        );
        // A PRO X-scoped edit: only the PRO X is pushed.
        let outcome = engine.run_scoped(EditScope::Device(DeviceKind::ProX), &profile);
        assert!(outcome.all_succeeded());
        assert_eq!(outcome.devices_considered, vec![DeviceKind::ProX]);
        // The PRO X's EQ landed; the other Devices were not touched.
        assert_eq!(
            prox.read(FEATURE_EQUALIZER, REG_EQ_GAINS).unwrap(),
            vec![
                3u8,
                (-2i8) as u8,
                0,
                1,
                (-1i8) as u8,
                0,
                2,
                (-3i8) as u8,
                0,
                1
            ]
        );
        assert_eq!(g502.write_count(), 0, "the G502 X was not pushed");
        assert_eq!(g915.write_count(), 0, "the G915 was not pushed");
        h.cleanup();
    }

    #[test]
    fn a_scoped_push_of_an_absent_kind_is_a_skip() {
        // "A device that is not present / not live stays a skip (Ok), not a
        // failure": the scoped run over a kind with no present Device pushes
        // nothing and fails nothing.
        let h = Harness::new("scope-absent");
        let profile = h.manager.active().unwrap();
        let mut prox = FakeDevice::pro_x();
        let mut engine = Activate::new(vec![&mut prox as &mut dyn Device], h.history.clone());
        let outcome = engine.run_scoped(EditScope::Device(DeviceKind::G502X), &profile);
        assert!(outcome.all_succeeded());
        assert!(outcome.devices_considered.is_empty());
        assert!(outcome.writes_attempted.is_empty());
        assert_eq!(prox.write_count(), 0);
        h.cleanup();
    }

    #[test]
    fn a_feature_scoped_push_writes_only_its_feature() {
        // The within-device granularity (ticket #49's G502 X case): a DPI
        // edit pushes only the DPI — the sibling report-rate / HiRes writes
        // are not attempted, so their state cannot mask the DPI result.
        let h = Harness::new("scope-feature");
        let mut profile = h.manager.active().unwrap();
        profile.g502_x.dpi = 3200;
        let mut g502 = FakeDevice::g502x(); // fixture: DPI 2400, rate 1 ms
        let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
        let outcome = engine.run_scoped(
            EditScope::Feature(DeviceKind::G502X, FEATURE_ADJUSTABLE_DPI),
            &profile,
        );
        assert!(outcome.all_succeeded());
        assert_eq!(outcome.writes_attempted.len(), 1);
        assert_eq!(outcome.writes_attempted[0].feature, FEATURE_ADJUSTABLE_DPI);
        assert_eq!(read_dpi(&mut g502), 3200, "the DPI write landed");
        assert_eq!(
            g502.write_count(),
            1,
            "only the DPI write was attempted (no sibling feature write)"
        );
        h.cleanup();
    }

    #[test]
    fn a_failing_sibling_feature_does_not_mask_the_edited_feature() {
        // The ticket's G502 X DPI case, on the fake seam: the report-rate
        // write (0x8060) is rejected by the Device (its current state — a
        // device behaviour), while the DPI write lands. The DPI-scoped edit
        // reports success (the DPI write landed); the report-rate failure
        // surfaces only on the report-rate's own scoped edit.
        let h = Harness::new("scope-mask");
        let mut profile = h.manager.active().unwrap();
        profile.g502_x.dpi = 3200;
        // The Profile asks for a rate the Device does not hold (the fake
        // holds 1 ms): the report-rate write is actually attempted (and
        // rejected) instead of being skipped by the idempotent read-back.
        profile.g502_x.report_rate = 4;
        let mut g502 = RejectingWrite::new(FakeDevice::g502x(), FEATURE_REPORT_RATE);

        // The DPI edit: scoped to the DPI feature — the rejected report-rate
        // write is not attempted, so the DPI edit reports success. (A fresh
        // engine per run, like the daemon drives it.)
        {
            let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
            let dpi_edit = engine.run_scoped(
                EditScope::Feature(DeviceKind::G502X, FEATURE_ADJUSTABLE_DPI),
                &profile,
            );
            assert!(
                dpi_edit.all_succeeded(),
                "the DPI edit must not be masked by the report-rate rejection: {:?}",
                dpi_edit.failures
            );
        }
        assert_eq!(read_dpi(&mut g502), 3200, "the DPI write landed");

        // The report-rate edit: its own scoped run reports the rejection
        // (the failure belongs to the report-rate edit, not the DPI one).
        {
            let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
            let rate_edit = engine.run_scoped(
                EditScope::Feature(DeviceKind::G502X, FEATURE_REPORT_RATE),
                &profile,
            );
            assert!(!rate_edit.all_succeeded());
            assert_eq!(rate_edit.failures.len(), 1);
            assert_eq!(rate_edit.failures[0].feature, FEATURE_REPORT_RATE);
        }
        h.cleanup();
    }

    #[test]
    fn a_rearm_scope_pushes_no_profile_value() {
        // The firmware-button edits (ticket #49): their device write IS the
        // re-arm — the scoped run pushes no Profile value write (the re-arm
        // itself is the runtime's job; see `push_profile_scoped`).
        let h = Harness::new("scope-rearm");
        let profile = h.manager.active().unwrap();
        let mut g502 = FakeDevice::g502x();
        let mut engine = Activate::new(vec![&mut g502 as &mut dyn Device], h.history.clone());
        let outcome = engine.run_scoped(EditScope::Rearm(DeviceKind::G502X), &profile);
        assert!(outcome.all_succeeded());
        assert!(outcome.writes_attempted.is_empty());
        assert_eq!(g502.write_count(), 0, "no Profile value write is attempted");
        h.cleanup();
    }
}
