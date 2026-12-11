//! The Activation **runtime**: the startup / hot-plug / app-switch triggers
//! that drive the [`Activate`] engine against the present Devices.
//!
//! The engine itself (`activate.rs`) is a pure push; this module wires the
//! three triggers the GLOSSARY names:
//!
//! - **Startup** — re-run Activation on the active Profile when the Core
//!   (re)starts (the active Profile survives the restart in the Config store).
//! - **Hot-plug** — re-run Activation when a Device appears or changes Channel
//!   (the `Detector`'s re-Activation hook fires with the changed Devices).
//! - **App switch** — re-run Activation when the focused application changes,
//!   resolved through the Bindings to a Profile.
//!
//! The runtime holds the **present Devices** (the hot-plug surface) and the
//! active Profile (read from the Config store — the source of truth), and
//! re-Activates on each trigger. It is device-agnostic: it drives
//! [`Activate`] over whatever `Box<dyn Device>` set the detector resolved.

use std::sync::Arc;

use crate::config::Profile;
use crate::detection::DetectedDevice;
use crate::device::{Device, DeviceKind};
use crate::remap::rearm::rearm_device_side;

use super::activate::{Activate, ActivationOutcome, EditScope};
use super::history::WriteHistory;
use super::manage::ProfileManager;

/// The Activation runtime: the triggers + the push engine, over the present
/// Devices and the Config store.
pub struct ActivationRuntime {
    manager: ProfileManager,
    history: Arc<WriteHistory>,
    /// The present Devices (the hot-plug surface). A hot-plug replaces or
    /// extends this set; the runtime re-Activates against it.
    devices: Vec<Box<dyn Device>>,
    /// The daemon's running capture session (ticket #54, ADR-0002): the
    /// host-side remap engine every Activation reloads — a Profile switch
    /// (the app-switch trigger, the D-Bus activation, a hot-plug re-
    /// Activation) moves the active Profile, and the capture session must
    /// follow it in place (no restart, no re-grab). `None` when capture is
    /// degraded or not started (the in-process tests); the reload is then a
    /// no-op. Shared through an `Arc` so the D-Bus API's edit side and this
    /// runtime reload the **same** session.
    capture: Option<Arc<std::sync::Mutex<Option<crate::capture::DaemonCapture>>>>,
}

impl ActivationRuntime {
    /// A runtime over the Config store rooted at `root`, with the given
    /// present Devices (may be empty — nothing to push yet).
    #[must_use]
    pub fn new(root: impl Into<std::path::PathBuf>, devices: Vec<Box<dyn Device>>) -> Self {
        Self {
            manager: ProfileManager::open(root),
            history: Arc::new(WriteHistory::new()),
            devices,
            capture: None,
        }
    }

    /// Attach the daemon's running capture session (ticket #54, ADR-0002):
    /// every Activation (startup, hot-plug, app switch, the D-Bus edit-side
    /// push) reloads the session's remap tables in place afterwards — the
    /// host-side standard-button remap follows the active Profile without a
    /// restart. `None` (the degraded state, ADR-0006) when capture could not
    /// start: the reload is a no-op and the remap stays stored.
    #[must_use]
    pub fn with_capture(
        mut self,
        capture: Arc<std::sync::Mutex<Option<crate::capture::DaemonCapture>>>,
    ) -> Self {
        self.capture = Some(capture);
        self
    }

    /// The write history (the UI's System tab reads it).
    #[must_use]
    pub fn history(&self) -> &Arc<WriteHistory> {
        &self.history
    }

    /// The present Devices' kinds (for logging / the UI).
    #[must_use]
    pub fn present_kinds(&self) -> Vec<DeviceKind> {
        self.devices.iter().map(|d| d.kind()).collect()
    }

    /// The present Devices (mutable view — the integration tests re-read a
    /// pushed value through them; the runtime remains the only writer).
    #[must_use]
    pub fn devices_mut(&mut self) -> &mut [Box<dyn Device>] {
        &mut self.devices
    }

    /// **Startup trigger**: re-run Activation on the active Profile against
    /// the present Devices. Called once when the Core starts (the active
    /// Profile is read from the Config store — it survives the restart).
    pub fn activate_on_startup(&mut self) -> ActivationOutcome {
        self.run_active()
    }

    /// **App-switch trigger**: resolve the Profile for the focused app (via
    /// the Bindings), make it active, and push it.
    pub fn activate_on_focus(&mut self, focused: Option<&str>) -> ActivationOutcome {
        match self.manager.resolve_for_focus(focused) {
            Ok(profile) => {
                let _ = self.manager.set_active(&profile.id);
                self.push(&profile)
            }
            Err(_) => self.run_active(), // fall back to the active Profile
        }
    }

    /// **Hot-plug trigger**: re-run Activation when a Device's state changed
    /// (appeared / went online / switched Channel). The `changed` set is the
    /// detector's diff; the runtime re-Activates the active Profile against
    /// the whole present set (a Device that came back may hold drifted state).
    pub fn activate_on_hotplug(&mut self, changed: &[DetectedDevice]) -> ActivationOutcome {
        if changed.is_empty() {
            // Nothing changed: no re-Activation (idempotence — the detector
            // fires the hook even on an unchanged state; skip the push).
            return ActivationOutcome {
                profile_id: self.manager.active_id().unwrap_or_default(),
                devices_considered: Vec::new(),
                writes_attempted: Vec::new(),
                failures: Vec::new(),
            };
        }
        self.run_active()
    }

    /// Push **one given Profile** to the present Devices (ticket #19 — the
    /// D-Bus edit side's immediate push, the central rule: no Apply button).
    /// Unlike [`Self::activate_on_startup`] this does not re-read the active
    /// Profile — the caller (the Core's D-Bus API) already persisted and
    /// resolved it, and the push is the same idempotent engine run.
    pub fn push_profile_now(&mut self, profile: &Profile) -> ActivationOutcome {
        self.push(profile)
    }

    /// Push **one Device kind's slice of the Profile** (ticket #49 — the
    /// edit side's scoped immediate push): the same idempotent engine run as
    /// [`Self::push_profile_now`], but only the Devices of `scope`'s kind are
    /// considered and (for a [`EditScope::Feature`] scope) only that
    /// feature's value is pushed — an edit changes one Device's values, so
    /// the other Devices' push state must not surface on this edit. The
    /// device-side remap re-arm rides only the whole-`Device` scope (the
    /// G915's G-key divert and the G502 X's Button-Spy mapping / host mode
    /// all reset on every re-enumeration; a feature-scoped value edit owes
    /// no remap re-push — the next Activation re-arms). A kind with no
    /// present Device is a skip (nothing to push, nothing to fail — the "not
    /// present stays `Ok`" contract).
    pub fn push_profile_scoped(
        &mut self,
        scope: EditScope,
        profile: &Profile,
    ) -> ActivationOutcome {
        let kind = scope.kind();
        let devices: Vec<&mut dyn Device> = self
            .devices
            .iter_mut()
            .filter(|d| d.kind() == kind)
            .map(|b| b.as_mut())
            .collect();
        let mut engine = Activate::new(devices, self.history.clone());
        let outcome = engine.run_scoped(scope, profile);
        // The device-side remaps (ticket #17): the re-arm the whole-profile
        // push runs, scoped to this kind — the G915's G-key divert and the
        // G502 X's Button-Spy mapping / host mode all reset on every
        // re-enumeration, and the firmware-button edits change exactly the
        // state this re-arm writes. Best-effort per Device, like the
        // profile push itself (the failures are logged, never part of the
        // edit's toast — the toast carries the feature-write outcome).
        if scope.pushes_rearm() {
            let rearm = rearm_device_side(
                &mut self
                    .devices
                    .iter_mut()
                    .filter(|d| d.kind() == kind)
                    .map(|b| b.as_mut())
                    .collect::<Vec<_>>(),
                profile,
            );
            for (kind, error) in &rearm.failures {
                eprintln!("hidra-core: device-side re-arm skipped for {kind} ({error})");
            }
        }
        // Ticket #54 (ADR-0002): the scoped push does not re-read the active
        // Profile, so the capture reload rides it explicitly — the edited
        // Profile's standard-button tables swap into the running engines.
        self.reload_capture(profile);
        outcome
    }

    /// Replace the present Devices (a hot-plug / hot-unplug) and re-Activate.
    pub fn set_devices(&mut self, devices: Vec<Box<dyn Device>>) -> ActivationOutcome {
        self.devices = devices;
        self.run_active()
    }

    /// Run Activation on the active Profile (read fresh from the store).
    fn run_active(&mut self) -> ActivationOutcome {
        match self.manager.active() {
            Ok(profile) => self.push(&profile),
            Err(_) => ActivationOutcome {
                profile_id: String::new(),
                devices_considered: Vec::new(),
                writes_attempted: Vec::new(),
                failures: Vec::new(),
            },
        }
    }

    /// Push one Profile to the present Devices through the engine.
    fn push(&mut self, profile: &Profile) -> ActivationOutcome {
        let mut engine = Activate::new(
            self.devices.iter_mut().map(|b| b.as_mut()).collect(),
            self.history.clone(),
        );
        let outcome = engine.run(profile);
        // The device-side remaps (ticket #17): the G-key divert, the
        // Button-Spy mapping and the host mode all **reset on every
        // re-enumeration**, so every re-Activation re-pushes them — the
        // divert unconditionally (its state cannot be read back); the spy
        // mapping (complete, factory-filled — never 0) and the mode only when
        // the Profile has an explicit firmware binding (host mode persists
        // device-side, so an incomplete standing map would silence buttons —
        // the hardware incident, `crate::remap::rearm`). Best-effort per
        // Device, like the profile push itself.
        let rearm = rearm_device_side(
            &mut self
                .devices
                .iter_mut()
                .map(|b| b.as_mut())
                .collect::<Vec<_>>(),
            profile,
        );
        for (kind, error) in &rearm.failures {
            eprintln!("hidra-core: device-side re-arm skipped for {kind} ({error})");
        }
        // Ticket #54 (ADR-0002): the host-side capture session follows the
        // Activation — the pushed Profile's standard-button remap tables
        // swap into the running engines in place, so the remap applies in
        // real time (no restart, no re-grab). A no-op when capture is
        // degraded / not started.
        self.reload_capture(profile);
        outcome
    }

    /// Reload the running capture session from `profile` (the companion of
    /// the push paths — [`Self::push`] and [`Self::push_profile_scoped`]):
    /// the daemon's capture session (ticket #54) swaps the Profile's
    /// standard-button remap tables into its running engines, so the remap
    /// follows every Activation without a restart.
    fn reload_capture(&self, profile: &Profile) {
        let Some(capture) = self.capture.as_ref() else {
            return; // degraded / not started (tests, headless)
        };
        if let Some(session) = capture.lock().unwrap().as_ref() {
            session.reload(profile);
        }
    }
}

/// The runtime does not own a [`NodeSource`](crate::detection::NodeSource):
/// the production hot-plug path drives `activate_on_hotplug` from the
/// detector's re-Activation hook (T3), and the tests drive `set_devices`
/// directly. This marker documents that the runtime is the *consumer* of
/// detection events, not their source.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::G502XConfig;
    use crate::device::FakeDevice;

    fn tmp_root(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("hidra-runtime-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn startup_trigger_re_activates_the_active_profile() {
        // The active Profile survives the restart (the Config store is the
        // source of truth); the startup trigger pushes it to the present
        // Devices.
        let root = tmp_root("startup");
        let manager = ProfileManager::open(&root);
        manager.create("Gaming").unwrap();
        manager.set_active("gaming").unwrap();
        // A Gaming Profile with a DPI of 1600.
        let mut p = manager.store().load_profile("gaming").unwrap();
        p.g502_x = G502XConfig {
            dpi: 1600,
            ..Default::default()
        };
        manager.store().save_profile(&p).unwrap();
        drop(manager);

        // "Restart" the Core: a fresh runtime over the same root, one Device.
        let g502 = FakeDevice::g502x(); // fixture holds 2400
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g502)]);
        let outcome = rt.activate_on_startup();
        assert!(outcome.all_succeeded());
        assert_eq!(outcome.profile_id, "gaming");
        // Re-read the Device: the pushed value is there.
        let g502 = rt.devices[0].as_mut();
        let bytes = g502.read(0x2201, 0x00).unwrap();
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 1600);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hotplug_trigger_re_activates_when_a_device_changes() {
        let root = tmp_root("hotplug");
        let manager = ProfileManager::open(&root);
        manager.create("Work").unwrap();
        manager.set_active("work").unwrap();
        let mut p = manager.store().load_profile("work").unwrap();
        p.g502_x = G502XConfig {
            dpi: 4000,
            ..Default::default()
        };
        manager.store().save_profile(&p).unwrap();
        drop(manager);

        let g502 = FakeDevice::g502x(); // fixture holds 2400
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g502)]);

        // A hot-plug: the detector fired with one changed Device.
        let changed = vec![DetectedDevice {
            serial: "7C61EB01".into(),
            kind: DeviceKind::G502X,
            wpid: 0x4099,
            receiver: "PowerPlay (c53a)".into(),
            slot: Some(1),
            live: true,
            firmware: Some("MPM 27.00.B0016".into()),
            battery: Some("battery 0x1004: 5600".into()),
        }];
        let outcome = rt.activate_on_hotplug(&changed);
        assert!(outcome.all_succeeded());
        let g502 = rt.devices[0].as_mut();
        let bytes = g502.read(0x2201, 0x00).unwrap();
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 4000);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hotplug_with_no_change_is_a_noop() {
        let root = tmp_root("nochange");
        let g502 = FakeDevice::g502x();
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g502)]);
        let outcome = rt.activate_on_hotplug(&[]);
        assert!(outcome.writes_attempted.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn app_switch_trigger_activates_the_bound_profile() {
        let root = tmp_root("appswitch");
        let manager = ProfileManager::open(&root);
        manager.create("Gaming").unwrap();
        {
            let mut global = manager.store().load_global().unwrap();
            global.bindings.push(crate::config::Binding {
                profile_id: "gaming".into(),
                app_ids: vec!["steam".into()],
            });
            manager.store().save_global(&global).unwrap();
        }
        let mut p = manager.store().load_profile("gaming").unwrap();
        p.g502_x = G502XConfig {
            dpi: 8000,
            ..Default::default()
        };
        manager.store().save_profile(&p).unwrap();
        drop(manager);

        let g502 = FakeDevice::g502x();
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g502)]);
        // Focus "steam" → the Gaming Profile activates.
        let outcome = rt.activate_on_focus(Some("steam"));
        assert!(outcome.all_succeeded());
        assert_eq!(outcome.profile_id, "gaming");
        let g502 = rt.devices[0].as_mut();
        let bytes = g502.read(0x2201, 0x00).unwrap();
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 8000);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_devices_replaces_the_present_set_and_re_activates() {
        let root = tmp_root("setdevices");
        let manager = ProfileManager::open(&root);
        manager.create("Test").unwrap();
        manager.set_active("test").unwrap();
        let mut p = manager.store().load_profile("test").unwrap();
        p.g502_x = G502XConfig {
            dpi: 1234,
            ..Default::default()
        };
        manager.store().save_profile(&p).unwrap();
        drop(manager);

        let g502a = FakeDevice::g502x();
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g502a)]);
        // Replace with a new Device.
        let g502b = FakeDevice::g502x();
        let outcome = rt.set_devices(vec![Box::new(g502b)]);
        assert!(outcome.all_succeeded());
        let g502 = rt.devices[0].as_mut();
        let bytes = g502.read(0x2201, 0x00).unwrap();
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 1234);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detector_hook_drives_reactivation_on_hotplug_end_to_end() {
        // The full path: a `Detector` (T3) over in-memory nodes fires its
        // re-Activation hook when a Device is hot-plugged; the hook drives the
        // runtime, which re-pushes the active Profile to the present Devices.
        // This is the acceptance criterion "Activation re-runs on hot-plug".
        let root = tmp_root("detector");
        let manager = ProfileManager::open(&root);
        manager.create("Hot").unwrap();
        manager.set_active("hot").unwrap();
        let mut p = manager.store().load_profile("hot").unwrap();
        p.g502_x = G502XConfig {
            dpi: 6400,
            ..Default::default()
        };
        manager.store().save_profile(&p).unwrap();
        drop(manager);

        // The present Devices: one G502 X (the hot-plug surface). The runtime
        // is shared with the detector's hook (Arc<Mutex<…>>: the hook is
        // Send+Sync, the runtime is Send).
        let g502 = FakeDevice::g502x(); // fixture holds 2400
        let rt = std::sync::Arc::new(std::sync::Mutex::new(ActivationRuntime::new(
            &root,
            vec![Box::new(g502)],
        )));
        let hook_rt = std::sync::Arc::clone(&rt);
        let mut nodes = crate::detection::fakes::MemoryNodes::empty();
        nodes.add(crate::detection::Candidate {
            device: Box::new(FakeDevice::g502x()),
            receiver: "PowerPlay (c53a)".into(),
            wpid: 0x4099,
            slot: Some(1),
        });
        let mut detector = crate::detection::Detector::new(nodes).with_hook(move |changed| {
            // The daemon's wiring: the hook re-Activates the runtime against
            // the changed Devices.
            hook_rt.lock().unwrap().activate_on_hotplug(changed);
        });
        detector.detect(); // the hot-plugged Device is resolved → the hook fires

        // The push landed: re-read the Device through the shared runtime.
        let mut rt = rt.lock().unwrap();
        let g502 = rt.devices[0].as_mut();
        let bytes = g502.read(0x2201, 0x00).unwrap();
        assert_eq!(
            u16::from_le_bytes([bytes[0], bytes[1]]),
            6400,
            "the hot-plug re-Activation pushed the active Profile's DPI"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reactivation_re_pushes_the_device_side_remaps_after_a_reenumeration() {
        // Ticket #17: the G-key divert and the learned Button-Spy mapping
        // reset on every re-enumeration, so a re-Activation (the hot-plug
        // path) must re-push them — observable on the fake's cells. The
        // standing re-arm must **never** start the Button-Spy (the hardware
        // incident: an active spy silences the mouse's clicks), so the fn
        // 0x01 register stays untouched even with a learned slot map.
        let root = tmp_root("rearm");
        let manager = ProfileManager::open(&root);
        manager.create("Remap").unwrap();
        manager.set_active("remap").unwrap();
        {
            let mut p = manager.store().load_profile("remap").unwrap();
            // A G-key binding (the G915 owes its divert) and a learned spy
            // slot map + firmware binding + host mode (the G502 X owes its
            // mapping re-push + mode — but no spy start).
            p.g915.gkey_mappings.push(crate::config::Mapping {
                input: crate::config::MappingInput::Button(1), // G1
                action: crate::config::MappingAction::Key { code: 48 },
            });
            p.g502_x.slot_map.insert(5, 275);
            p.g502_x.firmware_map.push(crate::config::Mapping {
                input: crate::config::MappingInput::Button(5),
                action: crate::config::MappingAction::Key { code: 48 },
            });
            p.g502_x.spy_host_mode = true;
            manager.store().save_profile(&p).unwrap();
        }
        drop(manager);

        // The present Devices: a G915 and a G502 X.
        let g915 = FakeDevice::g915();
        let g502 = FakeDevice::g502x();
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g915), Box::new(g502)]);
        let outcome = rt.activate_on_startup();
        assert!(outcome.all_succeeded());

        // Re-read the device-side cells through the runtime's Devices.
        let g915 = rt.devices[0].as_mut();
        assert_eq!(
            g915.read(0x8010, 0x20).unwrap(),
            vec![0x01],
            "the G-key divert was re-pushed (0x8010 fn 0x20 = 1)"
        );
        let g502 = rt.devices[1].as_mut();
        assert!(
            g502.read(0x8110, 0x01).is_err(),
            "the standing re-Activation never starts the spy (no 0x8110 fn 0x01 write) — \
             an active Button-Spy silences the mouse's clicks (hardware incident)"
        );
        assert_eq!(
            g502.read(0x8110, 0x04).unwrap(),
            vec![1, 2, 3, 4, 4],
            "the spy mapping was re-pushed complete (slot 5 → HID button 4, slots 1-4 \
             factory-filled — a 0 slot would be silenced in host mode)"
        );
        assert_eq!(
            g502.read(0x8100, 0x10).unwrap(),
            vec![0x02],
            "host mode was re-pushed (0x8100 fn 0x10 = 2) — explicitly configured, \
             with a learned mapping for it to apply"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_profile_without_device_side_remaps_pushes_nothing_extra() {
        // The default Profile binds no G-key and learned no slot: the
        // re-Activation performs the plain DPI/brightness pushes only — the
        // divert / spy cells stay untouched.
        let root = tmp_root("norearm");
        // The manager seeds the store (the default Profile is active); the
        // runtime reads it back.
        let _manager = ProfileManager::open(&root);
        let g915 = FakeDevice::g915();
        let g502 = FakeDevice::g502x();
        let mut rt = ActivationRuntime::new(&root, vec![Box::new(g915), Box::new(g502)]);
        let outcome = rt.activate_on_startup();
        assert!(outcome.all_succeeded());
        let g915 = rt.devices[0].as_mut();
        assert!(
            g915.read(0x8010, 0x20).is_err(),
            "no divert write without a G-key binding"
        );
        let g502 = rt.devices[1].as_mut();
        assert!(
            g502.read(0x8110, 0x04).is_err(),
            "no spy mapping write without a learned slot map"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
