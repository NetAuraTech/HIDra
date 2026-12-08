//! The device-side re-push engine (ticket #17): re-arm the divert, the
//! Button-Spy mapping and the host mode after every re-enumeration.
//!
//! Three pieces of device state **reset on every re-enumeration** (research
//! r1-A §1.2, r2 §2.3):
//!
//! - the G915's G-key **divert** — the keyboard returns to on-board mode by
//!   itself after every USB re-enumeration, and the divert state cannot be
//!   read back, so it is re-pushed unconditionally;
//! - the G502 X's **Button-Spy mapping** — fn 0x03 reads zeros after a replug;
//! - the G502 X's **host mode** — the spy's mapping only applies in host mode.
//!
//! The engine is pure: it turns a Profile into the list of device writes the
//! re-arm owes, and the re-enumeration trigger (the Activation runtime's
//! hot-plug path) calls it on every re-Activation. Unit-tested hardware-free
//! against the in-memory [`Device`](crate::device::Device) fake; the real
//! transport performs the writes (verified on the host).

use crate::config::Profile;
use crate::device::{Device, DeviceError, DeviceKind};

use super::gkey::{DIVERT_ON, FEATURE_GKEY, FN_DIVERT};
use super::spy::{FEATURE_ONBOARD_PROFILES, FN_SET_MODE, MODE_HOST, spy_push};

/// One device-side write the re-arm owes one Device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RearmPush {
    /// GKEY (`0x8010`) fn `0x20` ← `0x01` — the G-key divert, re-pushed
    /// unconditionally (the state cannot be read back; the keyboard always
    /// reverts to on-board mode after re-enumeration).
    GkeyDivert,
    /// ONBOARD PROFILES (`0x8100`) fn `0x10` ← `0x02` — host mode, so the
    /// spy's mapping applies and unmapped buttons stay silent.
    SpyHostMode,
    /// MOUSE BUTTON SPY (`0x8110`) fn `0x01` — start the spy (the mapping
    /// resets on replug; the start re-arms the stream).
    SpyStart,
    /// MOUSE BUTTON SPY (`0x8110`) fn `0x04` ← the mapping bytes — the
    /// learned slot→button map, re-pushed after replug (the device resets it).
    SpyMapping(Vec<u8>),
}

/// The device-side re-push set for one Device kind: what the re-arm owes it
/// given the active Profile.
///
/// - **G915**: the G-key divert, whenever the Profile binds any G-key (the
///   divert swallows the on-board macro so the Core can re-inject).
/// - **G502 X**: the spy start + the mapping re-push + host mode, whenever the
///   Profile learned a slot map or bound a firmware button.
/// - **PRO X**: nothing (no device-side remap surface in v1).
#[must_use]
pub fn rearm_pushes(kind: DeviceKind, profile: &Profile) -> Vec<RearmPush> {
    match kind {
        DeviceKind::G915 => {
            if profile.g915.gkey_mappings.is_empty() {
                Vec::new()
            } else {
                vec![RearmPush::GkeyDivert]
            }
        }
        DeviceKind::G502X => {
            if profile.g502_x.slot_map.is_empty() && profile.g502_x.firmware_map.is_empty() {
                return Vec::new();
            }
            let mut pushes = vec![RearmPush::SpyStart];
            let push = spy_push(&profile.g502_x);
            pushes.push(RearmPush::SpyMapping(push.mapping));
            if push.host_mode {
                pushes.push(RearmPush::SpyHostMode);
            }
            pushes
        }
        DeviceKind::ProX => Vec::new(),
    }
}

/// The result of one re-arm: the pushes attempted and the ones that failed
/// (best-effort per Device — a failure is retried on the next re-Activation,
/// never fatal).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RearmOutcome {
    /// The Device kinds considered.
    pub devices_considered: Vec<DeviceKind>,
    /// The re-arm pushes attempted (one per owed write).
    pub writes_attempted: usize,
    /// The attempted writes that failed (retried on the next re-Activation).
    pub failures: Vec<(DeviceKind, DeviceError)>,
}

impl RearmOutcome {
    /// Whether every owed write reached its Device.
    #[must_use]
    pub fn all_succeeded(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Re-arm the device-side remaps of every present Device: write the
/// Profile's owed pushes (divert, spy mapping, host mode) through the
/// [`Device`] seam.
///
/// Called from the Activation runtime's **hot-plug** path — every re-Activation
/// re-pushes, because all three pieces of state reset on re-enumeration. The
/// writes are unconditional (no read-back skip): the divert state cannot be
/// read back, and the spy/host-mode cells hold no meaningful value after a
/// replug.
#[must_use]
pub fn rearm_device_side<D: Device + ?Sized>(
    devices: &mut [&mut D],
    profile: &Profile,
) -> RearmOutcome {
    let mut outcome = RearmOutcome::default();
    for device in devices.iter_mut() {
        let kind = device.kind();
        outcome.devices_considered.push(kind);
        for push in rearm_pushes(kind, profile) {
            outcome.writes_attempted += 1;
            let result = write_rearm(device, &push);
            if let Err(e) = result {
                outcome.failures.push((kind, e));
            }
        }
    }
    outcome
}

/// Write one owed re-arm push to one Device through the [`Device`] seam.
fn write_rearm<D: Device + ?Sized>(device: &mut D, push: &RearmPush) -> Result<(), DeviceError> {
    match push {
        // The GKEY divert: feature 0x8010, fn 0x20, value 0x01. The seam
        // carries (feature, register, data) — the divert's register is the
        // fn id (the raw transport maps it onto fn 0x20 of the feature).
        RearmPush::GkeyDivert => device.write(FEATURE_GKEY, FN_DIVERT, &[DIVERT_ON]),
        // Host mode: feature 0x8100, fn 0x10, value 0x02.
        RearmPush::SpyHostMode => device.write(FEATURE_ONBOARD_PROFILES, FN_SET_MODE, &[MODE_HOST]),
        // The spy start is a bare fn 0x01 call (no payload); the seam models
        // it as a zero-length write to the feature's fn register.
        RearmPush::SpyStart => device.write(
            super::spy::FEATURE_BUTTON_SPY,
            super::spy::FN_START_SPY,
            &[],
        ),
        // The spy mapping: feature 0x8110, fn 0x04, the mapping bytes.
        RearmPush::SpyMapping(mapping) => device.write(
            super::spy::FEATURE_BUTTON_SPY,
            super::spy::FN_SET_MAPPING,
            mapping,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{G502XConfig, Mapping, MappingAction, MappingInput};
    use crate::device::FakeDevice;
    use crate::device::fake::feature;

    fn profile_with_gkey() -> Profile {
        let mut profile = Profile::new("gaming", "Gaming", false);
        profile.g915.gkey_mappings.push(Mapping {
            input: MappingInput::Button(1), // G1
            action: MappingAction::Key { code: 48 },
        });
        profile
    }

    fn profile_with_spy() -> Profile {
        let mut profile = Profile::new("gaming", "Gaming", false);
        profile.g502_x.slot_map.insert(5, 275);
        profile.g502_x.firmware_map.push(Mapping {
            input: MappingInput::Button(5),
            action: MappingAction::Key { code: 48 },
        });
        profile
    }

    #[test]
    fn the_g915_owes_its_divert_only_when_a_gkey_is_bound() {
        let plain = Profile::new("p", "P", false);
        assert!(rearm_pushes(DeviceKind::G915, &plain).is_empty());
        assert_eq!(
            rearm_pushes(DeviceKind::G915, &profile_with_gkey()),
            vec![RearmPush::GkeyDivert]
        );
    }

    #[test]
    fn the_g502x_owes_spy_start_mapping_and_host_mode_when_asked() {
        let plain = Profile::new("p", "P", false);
        assert!(rearm_pushes(DeviceKind::G502X, &plain).is_empty());
        let mut profile = profile_with_spy();
        // Host mode off: start + mapping only.
        assert_eq!(
            rearm_pushes(DeviceKind::G502X, &profile),
            vec![
                RearmPush::SpyStart,
                RearmPush::SpyMapping(vec![0, 0, 0, 0, 4]),
            ]
        );
        // Host mode on: the mode write rides along.
        profile.g502_x = G502XConfig {
            spy_host_mode: true,
            ..profile.g502_x.clone()
        };
        assert_eq!(
            rearm_pushes(DeviceKind::G502X, &profile),
            vec![
                RearmPush::SpyStart,
                RearmPush::SpyMapping(vec![0, 0, 0, 0, 4]),
                RearmPush::SpyHostMode,
            ]
        );
    }

    #[test]
    fn the_prox_owes_nothing() {
        let profile = profile_with_gkey();
        assert!(rearm_pushes(DeviceKind::ProX, &profile).is_empty());
    }

    #[test]
    fn rearm_writes_the_divert_and_the_spy_state_through_the_seam() {
        // The acceptance case: after a re-enumeration the divert, the spy
        // start and the spy mapping are re-pushed — observable on the fake.
        let profile = {
            let mut p = profile_with_gkey();
            p.g502_x = profile_with_spy().g502_x;
            p
        };
        let mut g915 = FakeDevice::g915();
        let mut g502 = FakeDevice::g502x();
        let mut devices: Vec<&mut dyn Device> = vec![&mut g915, &mut g502];
        let outcome = rearm_device_side(&mut devices, &profile);
        assert!(outcome.all_succeeded(), "{:?}", outcome.failures);
        // The G915 owes the divert; the G502 X owes the spy start + mapping
        // (host mode is off by default, so no mode write).
        assert_eq!(outcome.writes_attempted, 3);
        // Re-read the cells the writes landed on.
        assert_eq!(g915.read(feature::GKEY, 0x20).unwrap(), vec![0x01]);
        assert_eq!(
            g502.read(feature::BUTTON_SPY, 0x01).unwrap(),
            Vec::<u8>::new()
        );
        assert_eq!(
            g502.read(feature::BUTTON_SPY, 0x04).unwrap(),
            vec![0, 0, 0, 0, 4]
        );
    }

    #[test]
    fn a_rearm_failure_is_recorded_not_fatal() {
        // The G915 is offline at re-arm time (asleep): the failure is recorded
        // (retried on the next re-Activation) and the G502 X still gets its pushes.
        let profile = {
            let mut p = profile_with_gkey();
            p.g502_x = profile_with_spy().g502_x;
            p
        };
        let mut g915 = FakeDevice::g915().online(false);
        let mut g502 = FakeDevice::g502x();
        let mut devices: Vec<&mut dyn Device> = vec![&mut g915, &mut g502];
        let outcome = rearm_device_side(&mut devices, &profile);
        assert!(!outcome.all_succeeded());
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].0, DeviceKind::G915);
        // The G502 X's pushes still landed.
        assert_eq!(
            g502.read(feature::BUTTON_SPY, 0x04).unwrap(),
            vec![0, 0, 0, 0, 4]
        );
    }
}
