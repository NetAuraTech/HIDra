//! The device-side re-push engine (ticket #17): re-arm the divert and, only
//! when legitimately learned, the Button-Spy mapping / host mode after every
//! re-enumeration.
//!
//! Two pieces of device state **reset on every re-enumeration** (research
//! r1-A §1.2, r2 §2.3):
//!
//! - the G915's G-key **divert** — the keyboard returns to on-board mode by
//!   itself after every USB re-enumeration, and the divert state cannot be
//!   read back, so it is re-pushed unconditionally;
//! - the G502 X's **Button-Spy mapping** — fn 0x03 reads zeros after a replug;
//!   the host mode the mapping applies in resets with it.
//!
//! # What the standing re-arm must NEVER do: start the Button-Spy
//!
//! Hardware incident (proven on the user's G502 X, fixed on this branch):
//! while the Button-Spy is active the device reports its button presses as
//! HID++ events instead of normal HID reports — a Core that wrote BUTTON SPY
//! start (`0x8110` fn `0x01`) on every startup left the mouse with **no
//! working clicks** until a power-cycle (the device-side mapping resets to
//! factory on replug) plus an explicit stop. The spy is therefore a
//! **session** mechanism — it exists for `hidra discover` and the capture of
//! firmware-button presses, which start and stop it around the session
//! (`DiscoverStream::stop` in [`super::real`], driven by the CLI at flow end
//! — success, error, or Ctrl-C) — and never a standing state. This module's
//! [`RearmPush`] has **no spy-start variant at all**, so no re-arm path can
//! write fn `0x01`: the guarantee is structural, not conventional.
//!
//! The G502 X's standing pushes are gated accordingly, so the standing state
//! always leaves the mouse reporting every button normally:
//!
//! - **no explicit firmware binding** (empty `firmware_map`): no push at all,
//!   even when a slot map was learned. `hidra discover` only **learns and
//!   stores** the map — the user then decides (via `hidra button set`) whether
//!   to bind slots. A learned map alone must never ride a standing push.
//! - **an explicit firmware binding** (the Profile's `firmware_map` is
//!   non-empty — set by `hidra button set`): the spy mapping is re-pushed, and
//!   it is **complete** — every covered slot carries either its learned
//!   binding or the device's factory button (slot `N` → HID button `N`), and
//!   **no slot ever carries `0`** (see [`spy::spy_push_bytes`]). Host mode is
//!   pushed too when the Profile explicitly sets `spy_host_mode`.
//!
//! # Why the mapping push is NOT inert (the second hardware incident)
//!
//! The earlier code assumed a spy-mapping write was "inert while the device
//! is in on-board mode" (the mapping applies in host mode only). That is
//! **wrong about the device state**: host mode (`0x8100` fn `0x10 = 2`)
//! **persists device-side across Core restarts and power states** — the
//! device is NOT necessarily in on-board mode when the re-arm runs. In host
//! mode the device emits **only** what the spy mapping says, and every slot
//! carrying `0` is **silenced**. Proven on real hardware (dead clicks, twice,
//! recovered only by a factory mapping write `[1..11]` + on-board mode): an
//! incomplete map `[6,0,0,4,5,3,0,0,0,1,2]` pushed standing left 5 of the
//! mouse's buttons dead through 3 Core start/restart cycles — the trapped
//! state survived because the Core re-pushed the same incomplete map every
//! time and never repaired it.
//!
//! Hence the two rules the standing G502 X pushes obey: **binding-gated** (a
//! learned map alone never triggers a push) and **complete** (uncovered slots
//! carry the factory value, never `0`), so even a device left in host mode by
//! a previous run recovers its buttons on the first re-push.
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
///
/// There is deliberately **no spy-start variant**: the Button-Spy must never
/// be a standing state (see the module docs — the hardware incident). The
/// spy is started and stopped around the discovery session only
/// ([`discover_slots`](super::real::discover_slots) + `DiscoverStream::stop`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RearmPush {
    /// GKEY (`0x8010`) fn `0x20` ← `0x01` — the G-key divert, re-pushed
    /// unconditionally (the state cannot be read back; the keyboard always
    /// reverts to on-board mode after re-enumeration).
    GkeyDivert,
    /// ONBOARD PROFILES (`0x8100`) fn `0x10` ← `0x02` — host mode, so the
    /// spy mapping applies and unmapped buttons stay silent. Only owed when
    /// the Profile explicitly configures it **and** an explicit firmware
    /// binding exists (host mode is the silencing switch; it never rides with
    /// a mere learned map — see the module docs).
    SpyHostMode,
    /// MOUSE BUTTON SPY (`0x8110`) fn `0x04` ← the mapping bytes — the
    /// **complete** slot→button table, re-pushed after replug (the device
    /// resets it). Every covered slot carries its learned binding or the
    /// factory value (slot `N` → HID button `N`), never `0`: host mode
    /// persists device-side across Core restarts, so the device is NOT
    /// necessarily in on-board mode when this lands, and in host mode every
    /// `0` slot is silenced (the hardware incident — module docs). Only owed
    /// when the Profile has an explicit firmware binding.
    SpyMapping(Vec<u8>),
}

/// The device-side re-push set for one Device kind: what the re-arm owes it
/// given the active Profile.
///
/// - **G915**: the G-key divert, whenever the Profile binds any G-key (the
///   divert swallows the on-board macro so the Core can re-inject).
/// - **G502 X**: the spy mapping (complete, factory-filled — never `0`) and
///   (explicitly configured) host mode, **only when the Profile has an
///   explicit firmware binding** (`firmware_map` non-empty, i.e. the user ran
///   `hidra button set`). A learned `slot_map` alone (from `hidra discover`)
///   produces **no** standing push: discovery learns and stores, the user
///   decides whether to bind. Never a spy start (the module docs).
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
            // Binding-gated: the standing spy pushes are owed ONLY when the
            // user explicitly configured a firmware-button binding
            // (`hidra button set`). A learned slot_map alone — what
            // `hidra discover` stores — must NOT trigger any standing push:
            // pushing a discovered map standing is what silenced buttons on
            // real hardware (the second incident — the module docs: host mode
            // persists device-side, and an incomplete map's `0` slots are
            // silenced in it). No binding → no push at all.
            if profile.g502_x.firmware_map.is_empty() {
                return Vec::new();
            }
            // An explicit binding exists: build the push set. The mapping is
            // complete (every covered slot carries its learned binding or the
            // factory value, never 0 — `spy::spy_push_bytes`), so even a
            // device left in host mode by a previous run recovers every
            // unbound button on this re-push.
            let push = spy_push(&profile.g502_x);
            let mut pushes = Vec::new();
            if !push.mapping.is_empty() {
                pushes.push(RearmPush::SpyMapping(push.mapping));
            }
            // Host mode (the silencing switch) is pushed only when the
            // Profile explicitly sets `spy_host_mode` AND a binding exists to
            // apply it to — never with a bare learned map.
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
/// Profile's owed pushes (divert, and — only when legitimately learned — the
/// spy mapping / host mode) through the [`Device`] seam.
///
/// Called from the Activation runtime's **hot-plug** path — every re-Activation
/// re-pushes, because the state resets on re-enumeration (and host mode
/// *persists* device-side across Core restarts, so the re-push must also be
/// able to repair a trapped host-mode state — which the complete,
/// factory-filled mapping does). The writes are unconditional (no read-back
/// skip): the divert state cannot be read back, and the spy/host-mode cells
/// hold no meaningful value after a replug.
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
        // The spy mapping: feature 0x8110, fn 0x04, the mapping bytes. The
        // fn 0x01 start is deliberately absent — the standing re-arm must
        // never start the Button-Spy (see the module docs).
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
    fn a_normal_g502x_startup_never_owes_a_spy_start() {
        // The hardware incident (ticket #17 fix): while the Button-Spy is
        // active the device reports button presses as HID++ events instead of
        // normal HID reports, so a standing "spy start" push left the mouse
        // with no working clicks. The owed pushes for a G502 X with no spy
        // session must therefore never contain a spy start — asserted
        // structurally: `RearmPush` has no spy-start variant at all, and the
        // computed sets never write the fn 0x01 register.
        let plain = Profile::new("p", "P", false);
        assert!(rearm_pushes(DeviceKind::G502X, &plain).is_empty());
        let profile = profile_with_spy();
        for push in rearm_pushes(DeviceKind::G502X, &profile) {
            match push {
                RearmPush::SpyMapping(mapping) => {
                    assert!(!mapping.is_empty());
                }
                RearmPush::SpyHostMode | RearmPush::GkeyDivert => {}
            }
        }
        // And the fn 0x01 register is never written by a standing re-arm: run
        // the re-arm over the fake and re-read it.
        let mut g502 = FakeDevice::g502x();
        let mut devices: Vec<&mut dyn Device> = vec![&mut g502];
        let outcome = rearm_device_side(&mut devices, &profile);
        assert!(outcome.all_succeeded(), "{:?}", outcome.failures);
        assert!(
            g502.read(feature::BUTTON_SPY, crate::remap::spy::FN_START_SPY)
                .is_err(),
            "a normal startup / re-Activation must never write BUTTON SPY start (0x8110 fn 0x01)"
        );
    }

    #[test]
    fn the_g502x_owes_nothing_without_an_explicit_firmware_binding() {
        // Binding-gated (the second hardware incident): a learned slot_map
        // alone — what `hidra discover` stores — must produce NO standing
        // spy push. Pushing a discovered (incomplete) map standing silenced
        // buttons on real hardware: host mode persists device-side, and in
        // host mode every 0 slot of an incomplete map is silenced.
        let plain = Profile::new("p", "P", false);
        assert!(rearm_pushes(DeviceKind::G502X, &plain).is_empty());
        // A learned slot map with NO firmware binding: still a no-op —
        // discovery learns and stores; the user decides (via
        // `hidra button set`) whether to bind slots.
        let mut learned_only = Profile::new("p", "P", false);
        learned_only.g502_x.slot_map.insert(5, 275);
        learned_only.g502_x.slot_map.insert(9, 276);
        assert!(
            rearm_pushes(DeviceKind::G502X, &learned_only).is_empty(),
            "a learned slot map alone must never trigger a standing spy push"
        );
        // Host mode requested without a binding: still a no-op.
        let mut host_only = Profile::new("p", "P", false);
        host_only.g502_x.spy_host_mode = true;
        host_only.g502_x.slot_map.insert(5, 275);
        assert!(rearm_pushes(DeviceKind::G502X, &host_only).is_empty());
    }

    #[test]
    fn the_g502x_owes_a_complete_mapping_only_with_an_explicit_binding() {
        // An explicit firmware binding exists: the owed mapping covers every
        // slot — learned slots carry their binding, the others the factory
        // value (slot N → HID button N), and NO slot carries 0 (an incomplete
        // map silences its 0 slots in host mode, which persists device-side).
        let profile = profile_with_spy(); // slot 5 learned (275 → HID 4), bound
        assert_eq!(
            rearm_pushes(DeviceKind::G502X, &profile),
            vec![RearmPush::SpyMapping(vec![1, 2, 3, 4, 4])],
            "slots 1-4 and none beyond the top bound slot carry the factory value"
        );
        for push in rearm_pushes(DeviceKind::G502X, &profile) {
            if let RearmPush::SpyMapping(mapping) = push {
                assert!(
                    !mapping.contains(&0),
                    "a standing mapping must never carry 0 (a silenced slot)"
                );
            }
        }
        // The trapped-state shape from the hardware incident: a profile with
        // bindings across the map re-encodes complete — the factory slots are
        // repaired, never left 0.
        let mut spread = Profile::new("p", "P", false);
        for slot in [1u16, 4, 5, 6, 10, 11] {
            spread.g502_x.slot_map.insert(slot, 271 + slot);
            spread.g502_x.firmware_map.push(Mapping {
                input: MappingInput::Button(slot),
                action: MappingAction::Key { code: 48 },
            });
        }
        match rearm_pushes(DeviceKind::G502X, &spread).as_slice() {
            [RearmPush::SpyMapping(mapping)] => {
                assert_eq!(mapping, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
            }
            other => panic!("expected exactly one complete mapping push, got {other:?}"),
        }
        // Host mode explicitly on: the mode write rides along — but only
        // because an explicit binding exists to apply it to.
        let mut host = profile_with_spy();
        host.g502_x = G502XConfig {
            spy_host_mode: true,
            ..host.g502_x.clone()
        };
        assert_eq!(
            rearm_pushes(DeviceKind::G502X, &host),
            vec![
                RearmPush::SpyMapping(vec![1, 2, 3, 4, 4]),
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
    fn rearm_writes_the_divert_and_the_learned_spy_mapping_through_the_seam() {
        // The acceptance case: after a re-enumeration the divert and the
        // learned spy mapping are re-pushed — observable on the fake. The fn
        // 0x01 register (spy start) stays untouched.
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
        // The G915 owes the divert; the G502 X owes the mapping re-push
        // (host mode is off by default, so no mode write).
        assert_eq!(outcome.writes_attempted, 2);
        // Re-read the cells the writes landed on.
        assert_eq!(g915.read(feature::GKEY, 0x20).unwrap(), vec![0x01]);
        assert!(
            g502.read(feature::BUTTON_SPY, crate::remap::spy::FN_START_SPY)
                .is_err(),
            "the standing re-arm never starts the spy (no fn 0x01 write)"
        );
        // The owed mapping is complete (factory-filled, never 0): slot 5's
        // binding (HID 4) with slots 1-4 at their factory values.
        assert_eq!(
            g502.read(feature::BUTTON_SPY, 0x04).unwrap(),
            vec![1, 2, 3, 4, 4]
        );
    }

    #[test]
    fn a_rearm_failure_is_recorded_not_fatal() {
        // The G915 is offline at re-arm time (asleep): the failure is recorded
        // (retried on the next re-Activation) and the G502 X still gets its
        // pushes.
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
        // The G502 X's mapping push still landed — complete, factory-filled.
        assert_eq!(
            g502.read(feature::BUTTON_SPY, 0x04).unwrap(),
            vec![1, 2, 3, 4, 4]
        );
    }
}
