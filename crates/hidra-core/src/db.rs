//! The Core's D-Bus API — the seam the UI builds on (spec §3, ADR-0001).
//!
//! The Core serves a single interface, `net.netauratech.hidra1`, on its
//! well-known bus name. The **server-side** implementation lives here
//! ([`CoreApi`]); the **client-side** proxy lives in `hidra-ui` so the two
//! cannot drift. The surface (ticket #19 — the UI shell):
//!
//! Read side (the UI renders from these):
//!
//! - `ListProfiles` / `GetActiveProfile` — every Profile, flagged default/active.
//! - `GetPerAppState` / `GetFocusedApp` — the per-app switching state (ticket #18).
//! - `GetBindings` — the Bindings (Profile ↔ app ids) of the global config.
//! - `ListDevices` — the present Devices with their live/offline state and
//!   battery (the tray's battery line + the UI's offline badge).
//! - `GetConflicts` — the competing HID++ managers currently running (the
//!   UI's conflict banner, spec §5).
//! - `GetSystemState` — the System tab + wizard's checklist state (ticket
//!   #22): the udev rule / extension / linger / conflict badges, each with
//!   its exact fix command.
//! - `GetWriteHistory` — the write history (device, feature, result, time):
//!   every attempted feature write the Activation runtime performed or
//!   attempted (the System tab's history; a failed push lands here, never
//!   silently dropped — ADR-0004).
//!
//! Edit side (the UI is a pure client — ADR-0004: the Core owns every push):
//! every edit persists through the Config store and, where it is
//! device-facing, **pushes immediately** (~500 ms debounce, no Apply
//! button):
//!
//! - `CreateProfile` / `RenameProfile` / `DuplicateProfile` / `DeleteProfile`
//!   / `SetActiveProfile` — the Profiles tab lifecycle (the Default Profile
//!   is undeletable; activating pushes the Profile to the present Devices).
//! - `SetProfileBindings` — the Binding editor's save (multi-app,
//!   case-insensitive; wildcards refused).
//! - System tab + wizard (ticket #22): `FixUdevRule` (offers the exact
//!   single sudo — the Core is rootless, ADR-0006), `FixExtension`
//!   (re-installs the bundled artifact + best-effort Shell enable, warning of
//!   the one-time Shell restart), `SetLinger` (enable/disable the user's
//!   linger through `loginctl`). The wizard and the System tab drive the same
//!   methods (one implementation, two faces).
//! - G502 X tab (ticket #20): `GetG502State` / `GetOnboardState` (the tab's
//!   reads) and `SetDpi` / `SetPollingRate` / `SetHiresWheel` /
//!   `SetButtonMapping` / `ClearButtonMapping` / `SetStandardMapping` /
//!   `ClearStandardMapping` / `AddMacro` / `DeleteMacro` / `SetMacroSteps` —
//!   each edit persists through the Config store; the device-facing ones push
//!   immediately and surface a failed push as a D-Bus error (the UI's toast),
//!   the write landing in the runtime's history either way.
//!
//! Signals: `ActiveProfileChanged` (the Profiles tab / tray follow the
//! switch), `DevicesChanged` (the battery line + offline badge follow the
//! device states), `Quit` (the tray's Quit — the daemon exits cleanly).
//!
//! [`CoreApi`] is a plain, bus-name-independent type, so it can be exercised
//! in-process (unit test) **and** served on a real bus (the integration test
//! and smoke script use [`serve`]).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zbus::{DBusError, interface};

use crate::config::{ConfigStore, GlobalConfig};
use crate::focus::{PerAppState, SharedFocusState};
use crate::profiles::{ActivationRuntime as ProfileRuntime, ProfileManager};

/// The Core's well-known D-Bus bus name (`Type=dbus` / `BusName=` contract).
pub const BUS_NAME: &str = "net.netauratech.hidra1";
/// The object path the interface is served at.
pub const OBJECT_PATH: &str = "/net/netauratech/hidra1";
/// The interface name (== bus name, per the desktop pattern).
pub const INTERFACE: &str = "net.netauratech.hidra1";

/// A Profile summary returned to the UI. Mirrors `hidra_ui::ProfileInfo`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct ProfileInfo {
    /// Stable Profile id.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Whether this is the Default Profile.
    pub is_default: bool,
    /// Whether this is the currently active Profile.
    pub is_active: bool,
}

/// Errors the D-Bus interface returns to the UI (mapped to D-Bus error names
/// under `net.netauratech.hidra1.Error`).
#[derive(Debug, DBusError)]
#[zbus(prefix = "net.netauratech.hidra1.Error")]
pub enum CoreError {
    /// A Config store operation failed (io / parse / schema / not-found).
    Config(String),
    /// A device-facing operation failed (the push itself is best-effort; this
    /// is the surface the UI's toast reads).
    Device(String),
}

impl CoreError {
    fn from_store(e: crate::config::StoreError) -> Self {
        Self::Config(e.to_string())
    }
}

/// A present Device as the UI reads it (the tray's battery line, the UI's
/// offline badge — spec §6 degradation states; the System tab's device info
/// — ticket #22: serial, firmware, live Channel, receiver).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct DeviceInfo {
    /// The Device kind, display form ("G915", "G502 X", "PRO X").
    pub kind: String,
    /// The Device serial ("" when unreadable).
    pub serial: String,
    /// Whether the Device answered a live-Channel ping (false = offline:
    /// asleep, out of range, or no live Channel — the Profile stays active,
    /// re-pushes happen on return).
    pub online: bool,
    /// The battery line read on the live Channel ("", when offline or
    /// unreadable).
    pub battery: String,
    /// The firmware version (main application) read on the live Channel
    /// ("", when offline or unreadable) — the System tab's device info.
    pub firmware: String,
    /// The live Channel's node the Device answered on ("", when offline or
    /// unreadable) — the System tab's device info.
    pub channel: String,
    /// The receiver the Device is paired to ("", when unreadable) — the
    /// System tab's device info.
    pub receiver: String,
}

/// A competing HID++ manager currently running (spec §5: startup conflict
/// detection → dismissible UI warning).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct ConflictInfo {
    /// The manager's display name ("Solaar", "Piper").
    pub name: String,
    /// The matching process name found in the process table.
    pub process: String,
}

/// One write-history entry as the System tab reads it (ticket #22): a
/// flattened [`crate::profiles::history::WriteEntry`] — the device (kind +
/// serial), the feature, the result, and the time (Unix epoch ms).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct WriteEntryInfo {
    /// The Device kind the write targeted ("G915" / "G502 X" / "PRO X" — the
    /// display form the tray's battery lines use).
    pub kind: String,
    /// The Device serial the write targeted.
    pub serial: String,
    /// The HID++ feature id written (e.g. `0x2201` ADJUSTABLE DPI).
    pub feature: u16,
    /// The result: `"ok"` or `"failed: <reason>"`.
    pub result: String,
    /// When the attempt was made (Unix epoch milliseconds).
    pub at_ms: u64,
}

/// One Binding as the UI reads it (the Binding editor's chips).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct BindingInfo {
    /// The Profile this Binding activates.
    pub profile_id: String,
    /// The WM_CLASS identities that trigger the Profile (multi-app,
    /// case-insensitive; no wildcards in v1).
    pub app_ids: Vec<String>,
}

/// One remap-table row as the G502 X tab reads it (ticket #20): an input
/// (a standard button's evdev code, or a Button-Spy slot) bound to an action.
/// Mirrors `hidra_ui::ButtonMapping`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct ButtonMapping {
    /// The input: a standard button's evdev code (`g502_x.mappings`) or a
    /// Button-Spy slot number (`g502_x.firmware_map`, 1..=16).
    pub input: u16,
    /// The action kind: `"key"` / `"click"` / `"macro"` / `"none"`.
    pub kind: String,
    /// The action's argument: the key name or evdev code (`key` / `click`),
    /// the Macro id (`macro`), or `""` (`none`).
    pub arg: String,
}

/// One entry of the learned Button-Spy slot map (ticket #20): the guided
/// discovery's `slot → evdev button code` pair. Mirrors `hidra_ui::SlotEntry`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct SlotEntry {
    /// The Button-Spy slot number (1-based).
    pub slot: u16,
    /// The evdev button code the slot is (learned by `hidra discover`).
    pub button: u16,
}

/// One Macro step as the G502 X tab's editor reads/writes it. Mirrors
/// `hidra_ui::MacroStep`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct MacroStep {
    /// `"press"` or `"release"`.
    pub kind: String,
    /// The key/button code (evdev `EV_KEY`).
    pub code: u16,
    /// Delay before this step, in milliseconds.
    pub delay_ms: u32,
}

/// One Macro of the active Profile (ticket #20 — Macros belong to the Profile).
/// Mirrors `hidra_ui::MacroInfo`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct MacroInfo {
    /// The Macro's id (the store key; a Mapping references it).
    pub id: String,
    /// The ordered steps (press/release + delay).
    pub steps: Vec<MacroStep>,
}

/// The G502 X tab's read state (ticket #20): the active Profile's stored
/// G502 X configuration. Mirrors `hidra_ui::G502State`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct G502State {
    /// The stored DPI (feature `0x2201`, 400..=25600).
    pub dpi: u16,
    /// The stored polling rate in ms (feature `0x8060`, 1..=8).
    pub report_rate_ms: u8,
    /// Whether the HiRes wheel ("smooth" scrolling) is engaged.
    pub hires_wheel: bool,
    /// The standard-button remaps (host-side capture table).
    pub standard: Vec<ButtonMapping>,
    /// The firmware-button remaps (Button-Spy slots).
    pub firmware: Vec<ButtonMapping>,
    /// The learned Button-Spy slot map (empty until `hidra discover` ran).
    pub slot_map: Vec<SlotEntry>,
    /// The active Profile's Macros.
    pub macros: Vec<MacroInfo>,
}

/// One on-board profile as the read-only panel reads it (ticket #20).
/// Mirrors `hidra_ui::OnboardProfile`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct OnboardProfile {
    /// The profile's name on the device.
    pub name: String,
    /// Whether this is the device's active on-board profile.
    pub active: bool,
}

/// The on-board profiles panel's read state (ticket #20). Read-only in v1
/// ("writable in v1.1"); the mode is Core-managed, never user-toggled.
/// Mirrors `hidra_ui::OnboardState`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct OnboardState {
    /// `"onboard"` / `"host"` / `"unknown"` (no Device wired or unreadable).
    pub mode: String,
    /// The device's on-board profile list (empty when unreadable).
    pub profiles: Vec<OnboardProfile>,
}

/// The G915 tab's read state (ticket #21): the active Profile's stored G915
/// configuration + the read-only device facts (host info, on-board panel).
/// Mirrors `hidra_ui::G915State`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct G915State {
    /// The stored LED brightness, 0..=100 (feature `0x8040`).
    pub brightness: u8,
    /// The stored report rate in ms (feature `0x8060`, 1..=8).
    pub report_rate_ms: u8,
    /// The G-key remaps (device-side divert, `0x8010`/`0x1B04`): one row per
    /// bound key (G1–G5 / M1–M3 / MR, stable indices 1..=9).
    pub gkeys: Vec<ButtonMapping>,
    /// The standard-key remaps (host-side capture table).
    pub keys: Vec<ButtonMapping>,
    /// The host info (read-only in v1): `(host_count, current_host)` —
    /// `(0, 0)` when the feature is absent or unreadable (the tab shows
    /// "unknown", never crashes).
    pub host_count: u8,
    pub current_host: u8,
    /// The on-board panel's read state (read-only in v1, "writable in v1.1").
    pub onboard: OnboardState,
}

/// The PRO X tab's read state (ticket #21): the active Profile's stored PRO X
/// configuration. Mirrors `hidra_ui::ProXState`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct ProXState {
    /// The stored 10-band EQ gains in dB (feature `0x8310`, signed i8).
    pub eq: Vec<i8>,
    /// The stored sidetone level, 0..=100 (feature `0x8300`).
    pub sidetone: u8,
}

/// The Core's D-Bus API state: the Config store plus the runtime active
/// Profile id, the focus state, the per-app switching state, and the
/// observables the UI shell reads (devices, conflicts, shutdown).
pub struct CoreApi {
    store: Mutex<ConfigStore>,
    /// The active Profile id (runtime mirror of the Config store's
    /// `active_profile` — the store is the source of truth, ticket #15).
    active: Mutex<Option<String>>,
    /// The last focused WM_CLASS the focus task saw (ticket #18 — the UI
    /// reports what per-app switching last resolved).
    focus: SharedFocusState,
    /// The per-app switching state (ticket #18, ADR-0003): `Active` while the
    /// extension is reachable, `ExtensionRequired` with its install hint when
    /// it is missing/disabled. Shared with the daemon's focus task, which
    /// moves it as the extension's reachability changes.
    per_app: Arc<Mutex<PerAppState>>,
    /// The last known present-Device states (the tray's battery line + the
    /// UI's offline badge; refreshed by the daemon's device task). Shared
    /// through an `Arc` so the daemon's scan task and the served interface —
    /// which `clone_api` hands a *copy* of this struct — read and write the
    /// same state (a plain `Mutex` would be cloned by value and diverge:
    /// the scan updated one copy while `ListDevices` read the other,
    /// permanently empty).
    devices: Arc<Mutex<Vec<DeviceInfo>>>,
    /// The shared Activation runtime the edit-side methods push through
    /// (ADR-0004: the Core owns every device-facing push; the UI only asks).
    runtime: Option<Arc<Mutex<ProfileRuntime>>>,
    /// The System tab + wizard's checklist state (ticket #22): the four
    /// badges (udev rule / extension / linger / conflict). The daemon
    /// refreshes the host facts (the udev rule's on-disk presence, the
    /// linger marker) and the fixes run through it — one implementation, two
    /// faces (the wizard and the System tab share these methods). Shared
    /// through an `Arc` so the served interface's `clone_api` copy reads the
    /// same state the daemon's refresh moves.
    checklist: Arc<Mutex<crate::system::Checklist>>,
    /// The lingering-fix command runner (ticket #22): the production backend
    /// shells out to `loginctl`; the tests inject the in-memory fake (the
    /// single test seam — observe external behavior only).
    runner: Arc<Mutex<Box<dyn crate::system::CommandRunner>>>,
    /// Set when the tray's "Quit" fires: the daemon exits cleanly (the
    /// signal's `Quit` method is the only way to stop the Core from the UI).
    quit: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the D-Bus edit side pushes over the **real transport** (a live
    /// hidraw node) instead of the Activation runtime. The runtime's `Device`
    /// seam has no production backend (only the in-memory fakes implement
    /// it), so the daemon — which knows real hardware is present — enables
    /// this so its edits reach the mouse over the same transport path the
    /// startup Activation drives. The in-process tests leave it `false` (they
    /// wire `FakeDevice`s through the runtime; the push is proven over a real
    /// bus in the integration test, not by probing hardware here).
    real_transport: Arc<std::sync::atomic::AtomicBool>,
    /// The connection `serve` handed the interface (so the plain methods can
    /// emit `ActiveProfileChanged` / `DevicesChanged` — the signal context
    /// only exists inside a served call).
    connection: Mutex<Option<zbus::Connection>>,
    /// The daemon's **running capture session** (ticket #54, ADR-0002): the
    /// host-side remap engine the `run` command starts at boot. The D-Bus
    /// edit side (the standard-mapping edits) and the Activation runtime (a
    /// Profile switch) reload it through this handle so a remap lands in
    /// real time — no restart, no re-grab. `None` when capture is degraded
    /// (no /dev/uinput / no udev rule — ADR-0006: the daemon keeps serving,
    /// the remap stays stored for when capture can run) or when no session
    /// was ever started (the in-process tests). Shared through an `Arc` so
    /// the served interface's `clone_api` copy and the daemon's wiring see
    /// the same session.
    capture: Arc<Mutex<Option<crate::capture::DaemonCapture>>>,
}

#[interface(name = "net.netauratech.hidra1")]
impl CoreApi {
    /// List every Profile in the Config store, flagged default/active.
    pub async fn list_profiles(&self) -> Result<Vec<ProfileInfo>, CoreError> {
        let (global, profiles) = {
            let store = self.store.lock().unwrap();
            let global = store.load_global().map_err(CoreError::from_store)?;
            let profiles = store.load_profiles().map_err(CoreError::from_store)?;
            (global, profiles)
        };
        let active_id = self.active_id(&global);
        Ok(profiles
            .into_values()
            .map(|p| ProfileInfo {
                id: p.id.clone(),
                name: p.name.clone(),
                is_default: p.is_default,
                is_active: p.id == active_id,
            })
            .collect())
    }

    /// The id of the active Profile.
    pub async fn get_active_profile(&self) -> Result<String, CoreError> {
        let global = {
            let store = self.store.lock().unwrap();
            store.load_global().map_err(CoreError::from_store)?
        };
        Ok(self.active_id(&global))
    }

    /// The per-app switching state (ticket #18, ADR-0003): the UI's Profiles
    /// tab shows its "extension required" banner + install button from this.
    /// `Ok(true)` = per-app switching is live; `Ok(false)` = the extension is
    /// required (the Default Profile stays active) with the install hint.
    pub async fn get_per_app_state(&self) -> Result<(bool, String), CoreError> {
        Ok(match &*self.per_app.lock().unwrap() {
            PerAppState::Active => (true, String::new()),
            PerAppState::ExtensionRequired { install_hint } => (false, install_hint.clone()),
        })
    }

    /// The last focused WM_CLASS the focus task saw (ticket #18): `""` before
    /// the first focus event or when focus was lost; the observable the
    /// end-to-end switching test re-reads after driving a focus change.
    pub async fn get_focused_app(&self) -> Result<String, CoreError> {
        Ok(self.focus.last().flatten().unwrap_or_default())
    }

    // ------------------------------------------------------------------
    // Read side (ticket #19 — the UI shell): devices, conflicts, Bindings.
    // ------------------------------------------------------------------

    /// The present Devices with their live/offline state and battery (the
    /// tray's battery line + the UI's offline badge). The daemon's device
    /// task refreshes it; an empty list means no Device was ever seen.
    pub async fn list_devices(&self) -> Result<Vec<DeviceInfo>, CoreError> {
        Ok(self.devices.lock().unwrap().clone())
    }

    /// The competing HID++ managers currently running (spec §5: the UI shows
    /// a dismissible conflict banner). A `/proc` scan — no root, no hardware.
    pub async fn get_conflicts(&self) -> Result<Vec<ConflictInfo>, CoreError> {
        use crate::detection::managers::{ProcList, active_managers};
        Ok(active_managers(&mut ProcList)
            .into_iter()
            .map(|m| ConflictInfo {
                name: m.name.to_string(),
                process: m.process,
            })
            .collect())
    }

    /// Every Binding (Profile ↔ app ids) in the global config — the Binding
    /// editor reads the chips from here.
    pub async fn get_bindings(&self) -> Result<Vec<BindingInfo>, CoreError> {
        let manager = self.manager();
        Ok(manager
            .bindings()
            .map_err(CoreError::from_store)?
            .into_iter()
            .map(|b| BindingInfo {
                profile_id: b.profile_id,
                app_ids: b.app_ids,
            })
            .collect())
    }

    // ------------------------------------------------------------------
    // System tab + onboarding wizard (ticket #22): the four checklist
    // badges and their fixes. One implementation, two faces — the wizard and
    // the System tab drive these same methods (the statuses live in the
    // shared `Checklist`, refreshed by the daemon; the fixes run through the
    // injected seams).
    // ------------------------------------------------------------------

    /// The System tab + wizard's read state (ticket #22): the udev rule /
    /// extension / linger / conflict badges, each with its exact fix command.
    /// The conflict badge reads the process table live (the `/proc` scan);
    /// the extension-reachable badge mirrors the per-app state the daemon's
    /// focus task moves.
    pub async fn get_system_state(&self) -> Result<crate::system::SystemState, CoreError> {
        let conflicts = self.get_conflicts().await?;
        let extension_reachable =
            matches!(&*self.per_app.lock().unwrap(), PerAppState::Active);
        let checklist = self.checklist.lock().unwrap();
        Ok(checklist.state(
            !conflicts.is_empty(),
            extension_reachable,
            checklist.extension_installed(),
        ))
    }

    /// The write history (ticket #22): every attempted feature write the
    /// Activation runtime performed or attempted — device (kind + serial),
    /// feature, result, time. A failed push lands here (the System tab
    /// surfaces it; the next Activation retries — ADR-0004). Empty when no
    /// push has run yet (a fresh store).
    pub async fn get_write_history(&self) -> Result<Vec<WriteEntryInfo>, CoreError> {
        let Some(runtime) = self.runtime.clone() else {
            return Ok(Vec::new()); // no runtime wired (tests / headless)
        };
        let entries = runtime.lock().unwrap().history().entries();
        Ok(entries
            .into_iter()
            .map(|e| WriteEntryInfo {
                kind: e.kind.to_string(),
                serial: e.serial,
                feature: e.feature,
                result: match e.outcome {
                    crate::profiles::Outcome::Ok => "ok".to_string(),
                    crate::profiles::Outcome::Failed(msg) => format!("failed: {msg}"),
                },
                at_ms: e.at_ms,
            })
            .collect())
    }

    /// Fix the udev rule (ticket #22, ADR-0006): the Core is **rootless**, so
    /// the privileged install is *offered* as the exact single-sudo command
    /// (the UI shows it to copy) and the intent is recorded in the global
    /// config. Returns the outcome (the command text + a replug hint).
    pub async fn fix_udev_rule(&self) -> Result<crate::system::FixOutcome, CoreError> {
        let store = self.store.lock().unwrap().clone();
        let checklist = self.checklist.lock().unwrap();
        checklist
            .fix_udev(&store)
            .map_err(|e| CoreError::Config(format!("udev fix failed: {e}")))
    }

    /// Fix the extension (ticket #22): (re-)install the bundled artifact
    /// into the user's Shell extensions dir, then best-effort enable it in
    /// the running Shell. A fresh install warns of the one-time Shell restart
    /// (spec §7 — the message carries it). The Shell-enable await runs
    /// **outside** the checklist lock (the D-Bus dispatch future must stay
    /// `Send`).
    pub async fn fix_extension(&self) -> Result<crate::system::FixOutcome, CoreError> {
        let store = self.store.lock().unwrap().clone();
        // The artifact install is synchronous (a file copy + the config
        // record); the guard is dropped before the Shell-enable await.
        let outcome = {
            let checklist = self.checklist.lock().unwrap();
            checklist.fix_extension(&store)
        };
        let mut outcome = outcome.map_err(|e| CoreError::Config(format!("extension fix failed: {e}")))?;
        if outcome.status == "installed" {
            // Best-effort activation in the running Shell; a freshly copied
            // extension is not always visible to it, hence the restart
            // warning the outcome already carries (spec §7).
            if let Err(e) = crate::focus::install::enable_in_shell(None).await {
                outcome.message = format!("{} (Shell enable skipped: {e})", outcome.message);
            }
        }
        Ok(outcome)
    }

    /// Set the user's linger state (ticket #22, ADR-0006): `enable = true`
    /// runs `loginctl enable-linger <user>` (the wizard's default-on step,
    /// checkable off), `false` disables it. The exact command rides the
    /// SystemState's `linger_fix` for the UI to show.
    pub async fn set_linger(&self, enable: bool) -> Result<crate::system::FixOutcome, CoreError> {
        let mut runner = self.runner.lock().unwrap();
        let checklist = self.checklist.lock().unwrap();
        checklist
            .fix_linger(runner.as_mut(), enable)
            .map_err(|e| CoreError::Config(format!("linger fix failed: {e}")))
    }

    // ------------------------------------------------------------------
    // Edit side (ticket #19): the Profiles tab lifecycle. Every edit
    // persists through the Config store and, where device-facing, pushes
    // immediately through the shared runtime (ADR-0004 — the Core owns the
    // push; the UI never touches devices). The daemon debounces the push at
    // ~500 ms (the central rule, spec §6).
    // ------------------------------------------------------------------

    /// Create a Profile named `name` (slug id, unique). Not device-facing:
    /// the new Profile is created inactive; the UI activates it on demand.
    pub async fn create_profile(&self, name: &str) -> Result<ProfileInfo, CoreError> {
        let manager = self.manager();
        let profile = manager.create(name).map_err(CoreError::from_store)?;
        Ok(ProfileInfo {
            id: profile.id,
            name: profile.name,
            is_default: profile.is_default,
            is_active: false,
        })
    }

    /// Rename a Profile (the display name; the stable id does not move).
    pub async fn rename_profile(&self, id: &str, name: &str) -> Result<(), CoreError> {
        let manager = self.manager();
        manager.rename(id, name).map_err(CoreError::from_store)?;
        Ok(())
    }

    /// Duplicate a Profile: a new Profile with the source's full content and
    /// a fresh id. Not device-facing (the copy is inactive).
    pub async fn duplicate_profile(&self, id: &str) -> Result<ProfileInfo, CoreError> {
        let manager = self.manager();
        let profile = manager.duplicate(id).map_err(CoreError::from_store)?;
        Ok(ProfileInfo {
            id: profile.id,
            name: profile.name,
            is_default: profile.is_default,
            is_active: false,
        })
    }

    /// Delete a Profile. The Default Profile is **undeletable**
    /// (`StoreError::DefaultProtected`). Deleting the active Profile falls
    /// the active id back to the Default and pushes it (device-facing).
    pub async fn delete_profile(&self, id: &str) -> Result<(), CoreError> {
        let manager = self.manager();
        let was_active = manager.active_id().map(|a| a == id).unwrap_or(false);
        manager.delete(id).map_err(CoreError::from_store)?;
        if was_active {
            // The active Profile is gone: fall back to the Default and push
            // it (the same path `set_active_profile` takes).
            let fallback = {
                let store = self.store.lock().unwrap();
                store.load_global().map_err(CoreError::from_store)?
            };
            self.push_profile(&fallback.default_profile).await?;
        }
        Ok(())
    }

    /// Make a Profile active: persist it (the source of truth) and **push it
    /// immediately** to the present Devices (the central rule — no Apply
    /// button). Emits `ActiveProfileChanged` so the Profiles tab / tray
    /// follow the switch.
    pub async fn set_active_profile(&self, id: &str) -> Result<(), CoreError> {
        let manager = self.manager();
        let profile = manager.set_active(id).map_err(CoreError::from_store)?;
        *self.active.lock().unwrap() = Some(profile.id.clone());
        // The device-facing push (ADR-0004): immediate, best-effort per
        // Device (the runtime records every failure in its history).
        self.push_profile(&profile.id).await?;
        // Ticket #54: the Activation moves the active Profile — the running
        // capture session reloads the new Profile's remap tables in place
        // (the host-side standard-button remap follows the switch too).
        self.reload_capture();
        self.emit_active_profile_changed(&profile.id).await;
        Ok(())
    }

    /// Replace the Bindings of one Profile (the Binding editor's save):
    /// multi-app, case-insensitive, wildcards refused. Not device-facing
    /// (a Binding decides *which* Profile activates, not what it contains).
    pub async fn set_profile_bindings(
        &self,
        profile_id: &str,
        app_ids: Vec<String>,
    ) -> Result<(), CoreError> {
        let manager = self.manager();
        manager
            .set_bindings(profile_id, &app_ids)
            .map_err(CoreError::from_store)?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // G502 X tab (ticket #20): the reads + the immediate-push edits.
    // Every device-facing edit persists through the Config store first (the
    // source of truth, ADR-0004) and then pushes through the shared runtime;
    // a failed push comes back as a `Device` error (the UI's toast) and lands
    // in the runtime's write history either way.
    // ------------------------------------------------------------------

    /// The active Profile's stored G502 X configuration — the tab's read
    /// state (DPI, polling rate, HiRes wheel, both remap tables, the learned
    /// slot map, the Profile's Macros).
    pub async fn get_g502_state(&self) -> Result<G502State, CoreError> {
        let manager = self.manager();
        let profile = manager.active().map_err(CoreError::from_store)?;
        Ok(g502_state_of(&profile))
    }

    /// The device's on-board state for the read-only panel (ticket #20): the
    /// mode (`onboard` / `host` / `unknown`) and the on-board profile list.
    /// Read from the present G502 X Device through the Activation runtime —
    /// `unknown` + an empty list when no Device is wired (the production
    /// daemon's runtime has no Devices yet; the real on-board read lands with
    /// the hardware validation, T13). The mode is Core-managed, never
    /// user-toggled; writing on-board profiles is v1.1.
    pub async fn get_onboard_state(&self) -> Result<OnboardState, CoreError> {
        Ok(self
            .onboard_state_of(crate::device::DeviceKind::G502X)
            .await)
    }

    /// Set the mouse DPI (ticket #20): validated against the ADJUSTABLE DPI
    /// range (400..=25600), persisted in the active Profile, and pushed
    /// immediately — the re-read confirms the device value changed.
    pub async fn set_dpi(&self, dpi: u16) -> Result<(), CoreError> {
        let dpi = crate::detection::validate_dpi(u32::from(dpi)).map_err(CoreError::Config)?;
        self.edit_active_g502(
            Some(crate::profiles::activate::FEATURE_ADJUSTABLE_DPI),
            move |g| {
                g.dpi = dpi;
                Ok(())
            },
        )
        .await
    }

    // ------------------------------------------------------------------
    // G915 tab (ticket #21): the reads + the immediate-push edits. Same
    // contract as the G502 X tab: every device-facing edit persists through
    // the Config store first (the source of truth, ADR-0004) and then pushes
    // through the shared runtime; a failed push comes back as a `Device`
    // error (the UI's toast) and lands in the runtime's write history either
    // way. The host-side edits (standard keys) persist only.
    // ------------------------------------------------------------------

    /// The active Profile's stored G915 configuration — the tab's read state
    /// (brightness, report rate, both remap tables) + the read-only device
    /// facts (host info, on-board panel — the G915's own 0x8100 cells).
    pub async fn get_g915_state(&self) -> Result<G915State, CoreError> {
        let manager = self.manager();
        let profile = manager.active().map_err(CoreError::from_store)?;
        let (host_count, current_host) = crate::detection::transport::read_g915_host_info()
            .await
            .unwrap_or((0, 0));
        Ok(G915State {
            brightness: profile.g915.brightness,
            report_rate_ms: profile.g915.report_rate,
            gkeys: g915_gkey_rows(&profile),
            keys: g915_key_rows(&profile),
            host_count,
            current_host,
            onboard: self.onboard_state_of(crate::device::DeviceKind::G915).await,
        })
    }

    /// Set the G915's LED brightness (feature `0x8040`, 0..=100): persisted in
    /// the active Profile and pushed immediately — the re-read confirms the
    /// device value changed.
    pub async fn set_g915_brightness(&self, level: u8) -> Result<(), CoreError> {
        if level > 100 {
            return Err(CoreError::Config(format!(
                "brightness {level} is outside the supported 0..=100"
            )));
        }
        self.edit_active_g915(|g| {
            g.brightness = level;
            Ok(())
        })
        .await
    }

    /// Set the G915's report rate (feature `0x8060`, 1..=8 ms): persisted and
    /// pushed immediately.
    pub async fn set_g915_polling_rate(&self, ms: u8) -> Result<(), CoreError> {
        if !(1..=8).contains(&ms) {
            return Err(CoreError::Config(format!(
                "report rate {ms} ms is outside the supported 1..=8 ms"
            )));
        }
        self.edit_active_g915(|g| {
            g.report_rate = ms;
            Ok(())
        })
        .await
    }

    /// Bind a G-key (G1–G5 / M1–M3 / MR, stable indices 1..=9) to an action
    /// (ticket #21): persisted in the active Profile's `gkey_mappings` and
    /// pushed immediately — the standing re-arm writes the device-side divert
    /// (the binding-gated push, `crate::remap::rearm`; the remap survives
    /// re-enumeration because every Activation re-pushes the divert).
    pub async fn set_g915_gkey_mapping(
        &self,
        key: u16,
        kind: &str,
        arg: &str,
    ) -> Result<(), CoreError> {
        if crate::remap::gkey::gkey_value(key).is_none() {
            return Err(CoreError::Config(format!(
                "G-key index {key} is out of range (1..=9: G1–G5, M1–M3, MR)"
            )));
        }
        let action = parse_mapping_action(kind, arg)?;
        self.edit_active_g915(move |g| {
            let _ = crate::remap::gkey::apply_gkey_mapping(
                g,
                &crate::remap::gkey::gkey_value(key).expect("validated above"),
                action,
            );
            Ok(())
        })
        .await
    }

    /// Remove a G-key's binding (the key falls back to its on-board macro on
    /// the next re-arm push), persisted and pushed immediately.
    pub async fn clear_g915_gkey_mapping(&self, key: u16) -> Result<(), CoreError> {
        self.edit_active_g915(move |g| {
            g.gkey_mappings
                .retain(|m| m.input != crate::config::MappingInput::Button(key));
            Ok(())
        })
        .await
    }

    /// Bind a standard key (an evdev key code) to an action in the active
    /// Profile's host-side capture table (ticket #21). Not device-facing: the
    /// `hidra capture` engine picks the table up at its next start (the same
    /// contract as the CLI's `mapping set`), so the edit only persists.
    pub async fn set_g915_key_mapping(
        &self,
        key: u16,
        kind: &str,
        arg: &str,
    ) -> Result<(), CoreError> {
        let action = parse_mapping_action(kind, arg)?;
        self.edit_active_g915(move |g| {
            g.key_mappings
                .retain(|m| m.input != crate::config::MappingInput::Key(key));
            g.key_mappings.push(crate::config::Mapping {
                input: crate::config::MappingInput::Key(key),
                action,
            });
            Ok(())
        })
        .await
    }

    /// Remove a standard key's binding from the host-side capture table (not
    /// device-facing — persists only).
    pub async fn clear_g915_key_mapping(&self, key: u16) -> Result<(), CoreError> {
        self.edit_active_g915(move |g| {
            g.key_mappings
                .retain(|m| m.input != crate::config::MappingInput::Key(key));
            Ok(())
        })
        .await
    }

    // ------------------------------------------------------------------
    // PRO X tab (ticket #21): the reads + the immediate-push edits. The EQ
    // (0x8310) goes over the raw V1 wire (the dump reports V1; openlogi's
    // typed feature is V2-only) and the sidetone (0x8300) over the typed
    // feature — both in `detection::transport`, pushed through the same
    // runtime/strict-push contract as the other tabs.
    // ------------------------------------------------------------------

    /// The active Profile's stored PRO X configuration — the tab's read state
    /// (the 10 EQ bands + the sidetone level).
    pub async fn get_prox_state(&self) -> Result<ProXState, CoreError> {
        let manager = self.manager();
        let profile = manager.active().map_err(CoreError::from_store)?;
        Ok(ProXState {
            eq: profile.prox.eq.clone(),
            sidetone: profile.prox.sidetone,
        })
    }

    /// Set the PRO X's EQ band gains (feature `0x8310`): the full 10-band
    /// vector (every band, signed i8 dB), persisted and pushed immediately —
    /// the raw V1 write carries the whole set (the feature has no per-band
    /// write). A band outside the signed range is a Config error.
    pub async fn set_prox_eq(&self, gains: Vec<i8>) -> Result<(), CoreError> {
        if gains.len() != crate::config::EQ_BANDS {
            return Err(CoreError::Config(format!(
                "the EQ edit carries {} bands, the feature has {}",
                gains.len(),
                crate::config::EQ_BANDS
            )));
        }
        self.edit_active_prox(|g| {
            g.eq = gains;
            Ok(())
        })
        .await
    }

    /// Set the PRO X's sidetone level (feature `0x8300`, 0..=100): persisted
    /// and pushed immediately — the device's echo is the confirmation.
    pub async fn set_prox_sidetone(&self, level: u8) -> Result<(), CoreError> {
        if level > 100 {
            return Err(CoreError::Config(format!(
                "sidetone {level} is outside the supported 0..=100"
            )));
        }
        self.edit_active_prox(|g| {
            g.sidetone = level;
            Ok(())
        })
        .await
    }

    /// Set the polling rate (feature `0x8060`, 1..=8 ms — the 125/250/500/
    /// 1000 Hz options), persisted and pushed immediately.
    pub async fn set_polling_rate(&self, ms: u8) -> Result<(), CoreError> {
        if !(1..=8).contains(&ms) {
            return Err(CoreError::Config(format!(
                "report rate {ms} ms is outside the supported 1..=8 ms"
            )));
        }
        self.edit_active_g502(
            Some(crate::profiles::activate::FEATURE_REPORT_RATE),
            move |g| {
                g.report_rate = ms;
                Ok(())
            },
        )
        .await
    }

    /// Toggle the HiRes wheel ("smooth" scrolling, feature `0x2121`),
    /// persisted and pushed immediately.
    pub async fn set_hires_wheel(&self, on: bool) -> Result<(), CoreError> {
        self.edit_active_g502(
            Some(crate::profiles::activate::FEATURE_HIRES_WHEEL),
            move |g| {
                g.hires_wheel = on;
                Ok(())
            },
        )
        .await
    }

    /// Bind a firmware button (Button-Spy slot `1..=16`) to an action
    /// (ticket #20): persisted in the active Profile's firmware map and pushed
    /// immediately — the standing re-arm writes the complete, factory-filled
    /// spy mapping (the binding-gated push, `crate::remap::rearm`).
    pub async fn set_button_mapping(
        &self,
        slot: u16,
        kind: &str,
        arg: &str,
    ) -> Result<(), CoreError> {
        if !(1..=crate::remap::spy::MAX_BUTTONS).contains(&slot) {
            return Err(CoreError::Config(format!(
                "Button-Spy slot {slot} is out of range (1..={})",
                crate::remap::spy::MAX_BUTTONS
            )));
        }
        let action = parse_mapping_action(kind, arg)?;
        self.edit_active_g502_rearm(move |g| {
            let _ = crate::remap::spy::apply_button_mapping(g, slot, action);
            Ok(())
        })
        .await
    }

    /// Remove a firmware button's binding (the slot falls back to its factory
    /// button on the next re-arm push), persisted and pushed immediately.
    pub async fn clear_button_mapping(&self, slot: u16) -> Result<(), CoreError> {
        self.edit_active_g502_rearm(move |g| {
            g.firmware_map
                .retain(|m| m.input != crate::config::MappingInput::Button(slot));
            Ok(())
        })
        .await
    }

    /// Bind a standard button (an evdev button code, e.g. `275` for the side
    /// button) to an action in the active Profile's host-side capture table
    /// (ticket #20). Not device-facing over HID++: the remap rides the
    /// **host-side capture engine** (ADR-0002) — the edit persists in the
    /// Config store and the daemon's running capture session reloads it
    /// immediately (ticket #54), so the remap applies in real time without a
    /// restart. With capture degraded (no /dev/uinput / no udev rule) the
    /// edit still persists and lands when capture can run (ADR-0006).
    pub async fn set_standard_mapping(
        &self,
        button: u16,
        kind: &str,
        arg: &str,
    ) -> Result<(), CoreError> {
        let action = parse_mapping_action(kind, arg)?;
        self.edit_active_profile(move |p| {
            p.g502_x
                .mappings
                .retain(|m| m.input != crate::config::MappingInput::Button(button));
            p.g502_x.mappings.push(crate::config::Mapping {
                input: crate::config::MappingInput::Button(button),
                action,
            });
            Ok(())
        })
        .await?;
        // Ticket #54: the running capture session picks the new table up in
        // place — the remap applies to the next event, no restart.
        self.reload_capture();
        Ok(())
    }

    /// Remove a standard button's binding from the host-side capture table
    /// (not device-facing over HID++): the edit persists and the daemon's
    /// running capture session reloads immediately (ticket #54) — the button
    /// reports normally again in real time.
    pub async fn clear_standard_mapping(&self, button: u16) -> Result<(), CoreError> {
        self.edit_active_profile(move |p| {
            p.g502_x
                .mappings
                .retain(|m| m.input != crate::config::MappingInput::Button(button));
            Ok(())
        })
        .await?;
        // Ticket #54: the running capture session picks the cleared table up
        // in place — no restart.
        self.reload_capture();
        Ok(())
    }

    /// Create an empty Macro in the active Profile (Macros belong to the
    /// Profile, ticket #20): the id is a slug of `name`, made unique. Returns
    /// the id. Not device-facing (persists only).
    pub async fn add_macro(&self, name: &str) -> Result<String, CoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::Config("Macro name is empty".into()));
        }
        let manager = self.manager();
        let mut profile = manager.active().map_err(CoreError::from_store)?;
        let base = crate::profiles::manage::slug(name);
        let mut id = base.clone();
        let mut n = 2;
        while profile.macros.contains_key(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        profile.macros.insert(
            id.clone(),
            crate::config::Macro {
                actions: Vec::new(),
            },
        );
        manager
            .store()
            .save_profile(&profile)
            .map_err(CoreError::from_store)?;
        Ok(id)
    }

    /// Delete a Macro from the active Profile (not device-facing; a Mapping
    /// still referencing it resolves to nothing until rebound).
    pub async fn delete_macro(&self, id: &str) -> Result<(), CoreError> {
        let id = id.to_string();
        self.edit_active_profile(move |p| {
            p.macros.remove(&id);
            Ok(())
        })
        .await?;
        Ok(())
    }

    /// Replace a Macro's ordered steps (the editor's add / remove / reorder
    /// all land here as the full list), persisted (not device-facing). The id
    /// must exist in the active Profile.
    pub async fn set_macro_steps(&self, id: &str, steps: Vec<MacroStep>) -> Result<(), CoreError> {
        let mut actions = Vec::with_capacity(steps.len());
        for s in &steps {
            let kind = match s.kind.as_str() {
                "press" => crate::config::MacroActionKind::Press,
                "release" => crate::config::MacroActionKind::Release,
                other => {
                    return Err(CoreError::Config(format!(
                        "unknown Macro step kind {other:?} (use `press` or `release`)"
                    )));
                }
            };
            actions.push(crate::config::MacroAction {
                kind,
                code: s.code,
                delay_ms: s.delay_ms,
            });
        }
        let id = id.to_string();
        self.edit_active_profile(move |p| {
            let Some(macro_) = p.macros.get_mut(&id) else {
                return Err(CoreError::Config(format!(
                    "no Macro {id:?} in the active Profile"
                )));
            };
            macro_.actions = actions;
            Ok(())
        })
        .await?;
        Ok(())
    }

    /// Quit the Core (the tray's "Quit"): sets the flag the daemon's run
    /// loop watches, so the exit is clean (the connection drops, systemd
    /// sees a normal exit). The UI then closes its own window.
    pub async fn quit(&self) -> Result<(), CoreError> {
        self.quit.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// The `ActiveProfileChanged` signal (ticket #19): emitted on every
    /// switch so the Profiles tab and the tray menu follow without polling.
    #[zbus(signal)]
    async fn active_profile_changed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        profile_id: &str,
    ) -> zbus::Result<()>;

    /// The `DevicesChanged` signal (ticket #19): emitted when the present
    /// Device states move (battery / offline), so the tray and the UI's
    /// offline badge follow without polling.
    #[zbus(signal)]
    async fn devices_changed(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
}

impl CoreApi {
    /// Build the API over a Config store rooted at `root`, seeding the Default
    /// Profile and activating it when the store is empty (first launch).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let store = ConfigStore::open(root);
        let api = Self {
            store: Mutex::new(store),
            active: Mutex::new(None),
            focus: Arc::new(crate::focus::FocusState::default()),
            per_app: Arc::new(Mutex::new(PerAppState::ExtensionRequired {
                install_hint: String::new(),
            })),
            devices: Arc::new(Mutex::new(Vec::new())),
            runtime: None,
            checklist: Arc::new(Mutex::new(crate::system::Checklist::new())),
            runner: Arc::new(Mutex::new(Box::new(crate::system::ShellRunner))),
            quit: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            real_transport: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            connection: Mutex::new(None),
            capture: Arc::new(Mutex::new(None)),
        };
        api.seed_default();
        api
    }

    /// Attach the shared Activation runtime (ticket #19): the edit-side
    /// methods push through it (ADR-0004 — the Core owns every device-facing
    /// push). The daemon wires the same runtime the focus task and the
    /// hot-plug path drive, so every trigger shares one device view.
    #[must_use]
    pub fn with_runtime(mut self, runtime: Arc<Mutex<ProfileRuntime>>) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// Attach the daemon's **running capture session** (ticket #54,
    /// ADR-0002): the host-side remap engine the `run` command started over
    /// the managed Devices' evdev nodes. The D-Bus edit side reloads it when
    /// a standard-mapping edit lands, and the Activation runtime reloads it
    /// when the active Profile changes — the remap applies in real time, no
    /// restart. `None` (the degraded state, ADR-0006) when capture could not
    /// start: the edits still persist, they just do not reach a running
    /// capture session (the System tab shows the exact fix command).
    #[must_use]
    pub fn with_capture(mut self, capture: Arc<Mutex<Option<crate::capture::DaemonCapture>>>) -> Self {
        self.capture = capture;
        self
    }

    /// Reload the running capture session from the **active** Profile
    /// (ticket #54): the standard-button remap lands in real time when an
    /// edit or an Activation moved the store. A no-op (and never an error)
    /// when capture is degraded or not started — the edit already persisted
    /// (the Config store is the source of truth), it just has no running
    /// session to reload (ADR-0006 degradation).
    fn reload_capture(&self) {
        let guard = self.capture.lock().unwrap();
        let Some(capture) = guard.as_ref() else {
            return; // degraded / not started: the remap stays stored
        };
        let manager = self.manager();
        let Ok(profile) = manager.active() else {
            return; // the store is unreadable: nothing to reload from
        };
        capture.reload(&profile);
    }

    /// The shared quit flag (ticket #19): the daemon's run loop watches it
    /// (the tray's "Quit" sets it through `Quit`); `true` = exit cleanly.
    #[must_use]
    pub fn quit_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.quit)
    }

    /// Replace the present-Device states (ticket #19): the daemon's device
    /// task refreshes them on every hot-plug / state change; `ListDevices`
    /// reports them and `DevicesChanged` fires so the tray + UI follow.
    pub fn set_devices(&self, devices: Vec<DeviceInfo>) {
        *self.devices.lock().unwrap() = devices;
    }

    /// The present-Device states snapshot (the tray's refresh path reads it
    /// synchronously; the D-Bus surface reports the same data through
    /// `ListDevices`).
    #[must_use]
    pub fn devices_snapshot(&self) -> Vec<DeviceInfo> {
        self.devices.lock().unwrap().clone()
    }

    /// Attach the connection the interface is served on (ticket #19): the
    /// plain methods emit `ActiveProfileChanged` / `DevicesChanged` through
    /// the object server's emitter, which needs the connection. The daemon
    /// calls this right after [`serve`] returns (the interface is registered
    /// by value, so the wiring happens here, not inside `serve`).
    pub fn attach_connection(&self, conn: &zbus::Connection) {
        *self.connection.lock().unwrap() = Some(conn.clone());
    }

    /// A cheap clone of the API for the daemon: the shared state (focus,
    /// per-app, devices, runtime, quit flag, connection) moves with it, so
    /// the served interface and the daemon's handle stay coherent (the
    /// store is re-opened per call — the Config store is the source of
    /// truth, ADR-0004).
    #[must_use]
    pub fn clone_api(&self) -> Self {
        Self {
            store: Mutex::new(self.store.lock().unwrap().clone()),
            active: Mutex::new(self.active.lock().unwrap().clone()),
            focus: Arc::clone(&self.focus),
            per_app: Arc::clone(&self.per_app),
            devices: Arc::clone(&self.devices),
            runtime: self.runtime.clone(),
            checklist: Arc::clone(&self.checklist),
            runner: Arc::clone(&self.runner),
            quit: Arc::clone(&self.quit),
            real_transport: Arc::clone(&self.real_transport),
            connection: Mutex::new(self.connection.lock().unwrap().clone()),
            capture: Arc::clone(&self.capture),
        }
    }

    /// Build the API over a Config store rooted at `root` **and** a shared
    /// focus state: the daemon's focus task records every focus change into
    /// it, and `GetFocusedApp` reports it (ticket #18 end-to-end observable).
    #[must_use]
    pub fn with_focus_state(root: impl Into<PathBuf>, focus: SharedFocusState) -> Self {
        let mut api = Self::new(root);
        api.focus = focus;
        api
    }

    /// The shared per-app switching state handle (ticket #18): the daemon's
    /// focus task holds it and moves it as the extension's reachability
    /// changes — `Active` once the probe succeeds, `ExtensionRequired` with
    /// its install hint when the extension is missing/disabled (ADR-0003
    /// degradation — the UI shows the install affordance).
    #[must_use]
    pub fn per_app_state(&self) -> Arc<Mutex<PerAppState>> {
        Arc::clone(&self.per_app)
    }

    /// Enable the **real-transport** push path (the daemon calls this once it
    /// knows real hardware is present): the D-Bus edit side then pushes over
    /// hidraw directly — the runtime's `Device` seam has no production
    /// backend, so without this the daemon's edits would persist but never
    /// reach the mouse. The in-process tests leave it off (hermetic).
    pub fn set_real_transport(&self, on: bool) {
        self.real_transport
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Set the per-app switching state (ticket #18): the daemon sets
    /// `Active` once the extension probe succeeds, and
    /// `ExtensionRequired { install_hint }` when it is missing/disabled
    /// (ADR-0003 degradation — the UI shows the install affordance).
    pub fn set_per_app_state(&self, state: PerAppState) {
        *self.per_app.lock().unwrap() = state;
    }

    /// The active Profile id: the Config store's persisted `active_profile`
    /// (the source of truth — it survives a Core restart, ticket #15, and it
    /// is what the Activation runtime's app-switch trigger moves on every
    /// focus change, ticket #18). The runtime mirror only stands in when the
    /// store cannot be read.
    fn active_id(&self, global: &GlobalConfig) -> String {
        // The mirror is kept coherent by `set_active`; the store wins because
        // the Activation runtime (the app-switch trigger) persists through it.
        global.active_profile.clone()
    }

    /// On first launch, persist the Default Profile if it is missing, then
    /// activate it. Idempotent.
    fn seed_default(&self) {
        let store = self.store.lock().unwrap();
        let global = match store.load_global() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("hidra: cannot seed default profile: {e}");
                return;
            }
        };
        if !store
            .profile_ids()
            .unwrap_or_default()
            .iter()
            .any(|id| id == &global.default_profile)
        {
            let _ = store
                .save_profile(&crate::config::default_profile())
                .inspect_err(|e| {
                    eprintln!("hidra: cannot persist default profile: {e}");
                });
        }
        *self.active.lock().unwrap() = Some(global.active_profile);
    }

    /// Activate a Profile by id: persist it as the active Profile in the
    /// Config store (the source of truth — it survives a Core restart) and
    /// mirror it in the runtime state so the D-Bus API reflects it immediately.
    /// The idempotent device push is the Activation engine's job (ticket #15);
    /// the caller (the CLI's `profile use`, the daemon's startup) drives it.
    pub fn set_active(&self, id: impl Into<String>) {
        let id = id.into();
        // Persist the active Profile (best-effort: a write failure is logged,
        // the runtime mirror still moves so the API stays coherent).
        {
            let store = self.store.lock().unwrap();
            if let Ok(mut global) = store.load_global() {
                global.active_profile = id.clone();
                if let Err(e) = store.save_global(&global) {
                    eprintln!("hidra: cannot persist active profile: {e}");
                }
            }
        }
        *self.active.lock().unwrap() = Some(id);
    }

    /// The on-board state of one Device kind (ticket #21): the same read the
    /// G502 X panel does, parameterized by kind so the G915 tab reads **its**
    /// Device's on-board cells (the G915 carries 0x8100 too). Lives in this
    /// plain (non-`#[interface]`) impl: its `DeviceKind` argument is not a
    /// D-Bus type, and the `#[interface]` macro generates a dispatch for
    /// **every** method of the annotated impl (a private method included —
    /// zbus 6 does not filter on visibility), which would not compile.
    async fn onboard_state_of(&self, kind: crate::device::DeviceKind) -> OnboardState {
        let unknown = || OnboardState {
            mode: "unknown".to_string(),
            profiles: Vec::new(),
        };
        let Some(runtime) = self.runtime.clone() else {
            return unknown();
        };
        let mut rt = runtime.lock().unwrap();
        let Some(device) = rt.devices_mut().iter_mut().find(|d| d.kind() == kind) else {
            return unknown();
        };
        use crate::remap::spy::{FEATURE_ONBOARD_PROFILES, MODE_HOST, MODE_ONBOARD};
        // The mode cell (0x8100 fn 0x00 info): 1 = On-Board, 2 = Host.
        let mode = match device.read(FEATURE_ONBOARD_PROFILES, 0x00) {
            Ok(bytes) if !bytes.is_empty() => match bytes[0] {
                MODE_ONBOARD => "onboard",
                MODE_HOST => "host",
                _ => "unknown",
            },
            _ => "unknown",
        };
        // The on-board profile list (0x8100 fn 0x50): the fixture encoding
        // documented on `hidra_core::device::fake::decode_onboard_profiles`.
        let profiles = match device.read(FEATURE_ONBOARD_PROFILES, 0x50) {
            Ok(bytes) => crate::device::fake::decode_onboard_profiles(&bytes)
                .unwrap_or_default()
                .into_iter()
                .map(|(name, active)| OnboardProfile { name, active })
                .collect(),
            Err(_) => Vec::new(),
        };
        OnboardState {
            mode: mode.to_string(),
            profiles,
        }
    }

    /// A [`ProfileManager`] over the same Config store root (the edit-side
    /// methods read/write through it — the store is the single source of
    /// truth, ADR-0004).
    fn manager(&self) -> ProfileManager {
        let root = self.store.lock().unwrap().root().to_path_buf();
        ProfileManager::open(root)
    }

    /// The device-facing push of one Profile (ticket #19, the central rule):
    /// through the **real transport** when the daemon enabled it (a live
    /// hidraw node is present — the production path, the same transport the
    /// startup Activation and `hidra profile use` drive); through the shared
    /// Activation runtime otherwise (the in-process tests wire `FakeDevice`s
    /// through it). Best-effort per Device: a failure is logged and retried
    /// on the next Activation (ADR-0004) — never fatal to the edit.
    async fn push_profile(&self, id: &str) -> Result<(), CoreError> {
        let profile = {
            let manager = self.manager();
            manager
                .set_active(id)
                .map_err(|e| CoreError::Device(e.to_string()))?
        };
        // The real transport when the daemon enabled it (production); the
        // runtime otherwise (tests / headless — no hidraw).
        if self
            .real_transport
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            for line in crate::profiles::real::push_profile(&profile).await {
                eprintln!("hidra-core: {line}");
            }
            return Ok(());
        }
        let Some(runtime) = self.runtime.clone() else {
            return Ok(()); // no Devices wired (tests / headless): nothing to push
        };
        let outcome = {
            let mut rt = runtime.lock().unwrap();
            rt.push_profile_now(&profile)
        };
        if !outcome.failures.is_empty() {
            // Not fatal: the history carries the failure (the System tab
            // surfaces it) and the next Activation retries.
            eprintln!(
                "hidra: push of Profile {id} had {} failure(s) (retried on the next Activation)",
                outcome.failures.len()
            );
        }
        Ok(())
    }

    /// The immediate push of one Device edit (tickets #20/#21, scoping
    /// #49): like [`Self::push_profile`] but a failed push comes back as a
    /// `Device` error — the UI's non-intrusive toast — while the edit itself
    /// is already persisted (the next Activation retries it; the write
    /// history carries the failure).
    ///
    /// `scope` restricts the push (and the reported outcome) to **one
    /// Device kind** — and, for the G502 X's value edits, to the one feature
    /// the edit touched: an edit changes one Device's values, so the other
    /// Devices' push state (and a sibling feature's failure on the same
    /// Device) must not taint this edit's result (a G502 X report-rate
    /// rejection used to surface on the PRO X EQ edit's toast, and on a
    /// G502 X DPI edit whose DPI write had landed). A not-present Device
    /// stays a skip (`Ok`), not a failure.
    async fn push_profile_strict(
        &self,
        id: &str,
        scope: crate::profiles::EditScope,
    ) -> Result<(), CoreError> {
        let profile = {
            let manager = self.manager();
            manager
                .set_active(id)
                .map_err(|e| CoreError::Device(e.to_string()))?
        };
        // The real transport when the daemon enabled it (production): the
        // per-Device outcomes decide the toast; the scope narrows the push
        // (and the reported outcome) to the edited kind — and, for the
        // G502 X's value edits, to the one feature the edit touched (the
        // per-kind helpers honour the feature granularity).
        if self
            .real_transport
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            let mut failures = Vec::new();
            for (kind, outcome) in
                crate::profiles::real::push_profile_strict(&profile, Some(scope)).await
            {
                if let crate::profiles::real::PushOutcome::Failed(reason) = outcome {
                    failures.push(format!("{kind:?}: {reason}"));
                }
            }
            if failures.is_empty() {
                return Ok(());
            }
            return Err(CoreError::Device(format!(
                "push did not reach the device ({}) — retried on the next change",
                failures.join("; ")
            )));
        }
        let Some(runtime) = self.runtime.clone() else {
            return Ok(()); // no Devices wired (tests / headless): nothing to push
        };
        let outcome = {
            let mut rt = runtime.lock().unwrap();
            rt.push_profile_scoped(scope, &profile)
        };
        if outcome.failures.is_empty() {
            return Ok(());
        }
        let detail = outcome
            .failures
            .iter()
            .map(|f| {
                let reason = match &f.outcome {
                    crate::profiles::Outcome::Ok => "ok".to_string(),
                    crate::profiles::Outcome::Failed(m) => m.clone(),
                };
                format!("{:?} {:#06x}: {reason}", f.kind, f.feature)
            })
            .collect::<Vec<_>>()
            .join("; ");
        Err(CoreError::Device(format!(
            "push did not reach the device ({detail}) — retried on the next change"
        )))
    }

    /// Edit the active Profile's G502 X configuration, persist it, and push
    /// immediately (ticket #20's device-facing edits): the edit lands in the
    /// Config store first (the source of truth), then the push runs; a failed
    /// push surfaces as a `Device` error (the toast) without undoing the edit.
    ///
    /// Ticket #49: the push is scoped to the **G502 X** and, for the value
    /// edits (`feature` = `Some`), to the one feature the edit touched — the
    /// other Devices' push state and a sibling feature's failure on the same
    /// Device (the report-rate rejection) must not taint this edit's
    /// reported result.
    async fn edit_active_g502(
        &self,
        feature: Option<u16>,
        f: impl FnOnce(&mut crate::config::G502XConfig) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let id = self.edit_active_profile(move |p| f(&mut p.g502_x)).await?;
        let scope = match feature {
            Some(feature) => {
                crate::profiles::EditScope::Feature(crate::device::DeviceKind::G502X, feature)
            }
            None => crate::profiles::EditScope::Device(crate::device::DeviceKind::G502X),
        };
        self.push_profile_strict(&id, scope).await
    }

    /// Edit the active Profile's G502 X configuration for a **firmware-button
    /// binding** (ticket #20's `SetButtonMapping` / `ClearButtonMapping`) and
    /// push the re-arm immediately: the edit's device write IS the device-side
    /// remap re-arm (the spy mapping / host mode), so the push is scoped to
    /// the re-arm only — the Profile's value writes (and a report-rate
    /// rejection among them) are unrelated to the edit and must not taint its
    /// result (ticket #49).
    async fn edit_active_g502_rearm(
        &self,
        f: impl FnOnce(&mut crate::config::G502XConfig) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let id = self.edit_active_profile(move |p| f(&mut p.g502_x)).await?;
        self.push_profile_strict(
            &id,
            crate::profiles::EditScope::Rearm(crate::device::DeviceKind::G502X),
        )
        .await
    }

    /// Edit the active Profile's G915 configuration, persist it, and push
    /// immediately (ticket #21's device-facing edits): same contract as
    /// [`Self::edit_active_g502`] — scoped to the **G915** (ticket #49; the
    /// whole-device scope: the G915's pushes are its brightness + report
    /// rate + G-key divert re-arm, all the edit's own).
    async fn edit_active_g915(
        &self,
        f: impl FnOnce(&mut crate::config::G915Config) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let id = self.edit_active_profile(move |p| f(&mut p.g915)).await?;
        self.push_profile_strict(
            &id,
            crate::profiles::EditScope::Device(crate::device::DeviceKind::G915),
        )
        .await
    }

    /// Edit the active Profile's PRO X configuration, persist it, and push
    /// immediately (ticket #21's device-facing edits): same contract as
    /// [`Self::edit_active_g502`] — scoped to the **PRO X** (ticket #49).
    async fn edit_active_prox(
        &self,
        f: impl FnOnce(&mut crate::config::ProXConfig) -> Result<(), CoreError>,
    ) -> Result<(), CoreError> {
        let id = self.edit_active_profile(move |p| f(&mut p.prox)).await?;
        self.push_profile_strict(
            &id,
            crate::profiles::EditScope::Device(crate::device::DeviceKind::ProX),
        )
        .await
    }

    /// Edit the active Profile and persist it (no device-facing push — the
    /// host-side edits: the standard-button capture table and the Macros).
    /// Returns the Profile id. The standard-mapping edits reload the
    /// daemon's running capture session right after (ticket #54); the Macro
    /// edits do not (a Macro table swap rides the next standard-mapping
    /// reload / Activation — the engines resolve ids lazily).
    async fn edit_active_profile(
        &self,
        f: impl FnOnce(&mut crate::config::Profile) -> Result<(), CoreError>,
    ) -> Result<String, CoreError> {
        let manager = self.manager();
        let mut profile = manager.active().map_err(CoreError::from_store)?;
        f(&mut profile)?;
        manager
            .store()
            .save_profile(&profile)
            .map_err(CoreError::from_store)?;
        Ok(profile.id)
    }

    /// Emit `ActiveProfileChanged` (best-effort: a UI that is not listening
    /// must never fail the edit that caused the switch). Emitted through the
    /// object server's own `SignalEmitter` for the interface's path
    /// (wire-identical to the generated signal — same path/interface/name/
    /// `(s)` payload).
    async fn emit_active_profile_changed(&self, profile_id: &str) {
        match self.emitter().await {
            Ok(emitter) => {
                if let Err(e) = emitter
                    .emit(INTERFACE, "ActiveProfileChanged", &profile_id)
                    .await
                {
                    eprintln!("hidra: cannot emit ActiveProfileChanged ({e})");
                }
            }
            Err(e) => eprintln!("hidra: cannot emit ActiveProfileChanged ({e})"),
        }
    }

    /// Emit `DevicesChanged` (same best-effort contract as
    /// [`Self::emit_active_profile_changed`]). Called by the daemon's device
    /// task after every [`Self::set_devices`] refresh.
    #[allow(dead_code)] // wired by the daemon's device task (main.rs)
    async fn emit_devices_changed(&self) {
        if let Ok(emitter) = self.emitter().await {
            let _ = emitter.emit(INTERFACE, "DevicesChanged", &()).await;
        }
    }

    /// The object server's `SignalEmitter` for this interface's path — the
    /// wire-identical emission path for the plain methods (the generated
    /// signal emitter only exists inside a served call). `Err` when the
    /// interface is not served (in-process tests: nothing to emit to).
    async fn emitter(&self) -> zbus::Result<zbus::object_server::SignalEmitter<'static>> {
        let conn = self
            .connection
            .lock()
            .unwrap()
            .clone()
            .ok_or(zbus::Error::InterfaceNotFound)?;
        conn.object_server()
            .interface::<_, CoreApi>(OBJECT_PATH)
            .await
            .map(|iface| iface.signal_emitter().clone())
    }
}

/// Serve the Core's D-Bus API, claiming `BUS_NAME`.
///
/// Connects to the **session bus** by default, or to an explicit D-Bus
/// `address` when given (used by the integration test to run a private bus).
///
/// Returns a [`zbus::Connection`]. **The `Type=dbus` contract**: `build()`
/// does not return until the well-known `BUS_NAME` is owned on the bus, so
/// anything that waits on the bus name (the systemd unit, the UI) is
/// guaranteed the interface is live. Keep the returned connection alive for
/// the interface to stay reachable.
pub async fn serve(api: CoreApi, address: Option<&str>) -> zbus::Result<zbus::Connection> {
    let builder = match address {
        Some(addr) => zbus::connection::Builder::address(addr),
        None => zbus::connection::Builder::session(),
    };
    let conn = builder
        .name(BUS_NAME)
        .serve_at(OBJECT_PATH, api)
        .build()
        .await?;
    Ok(conn)
}

/// The G502 X tab's read state from one Profile (ticket #20): the stored
/// values + both remap tables + the learned slot map + the Profile's Macros,
/// in stable (sorted) order for the UI.
fn g502_state_of(profile: &crate::config::Profile) -> G502State {
    use crate::config::{Mapping, MappingAction, MappingInput};
    let mapping_row = |m: &Mapping| {
        let input = match m.input {
            MappingInput::Key(code) | MappingInput::Button(code) => code,
        };
        let (kind, arg) = match &m.action {
            MappingAction::Key { code } => ("key", code.to_string()),
            MappingAction::Click { button } => ("click", button.to_string()),
            MappingAction::Macro { id } => ("macro", id.clone()),
            MappingAction::None => ("none", String::new()),
        };
        ButtonMapping {
            input,
            kind: kind.to_string(),
            arg,
        }
    };
    let mut standard: Vec<ButtonMapping> =
        profile.g502_x.mappings.iter().map(mapping_row).collect();
    standard.sort_by_key(|m| m.input);
    let mut firmware: Vec<ButtonMapping> = profile
        .g502_x
        .firmware_map
        .iter()
        .map(mapping_row)
        .collect();
    firmware.sort_by_key(|m| m.input);
    let mut slot_map: Vec<SlotEntry> = profile
        .g502_x
        .slot_map
        .iter()
        .map(|(&slot, &button)| SlotEntry { slot, button })
        .collect();
    slot_map.sort_by_key(|e| e.slot);
    let mut macros: Vec<MacroInfo> = profile
        .macros
        .iter()
        .map(|(id, m)| MacroInfo {
            id: id.clone(),
            steps: m
                .actions
                .iter()
                .map(|a| MacroStep {
                    kind: match a.kind {
                        crate::config::MacroActionKind::Press => "press",
                        crate::config::MacroActionKind::Release => "release",
                    }
                    .to_string(),
                    code: a.code,
                    delay_ms: a.delay_ms,
                })
                .collect(),
        })
        .collect();
    macros.sort_by(|a, b| a.id.cmp(&b.id));
    G502State {
        dpi: profile.g502_x.dpi,
        report_rate_ms: profile.g502_x.report_rate,
        hires_wheel: profile.g502_x.hires_wheel,
        standard,
        firmware,
        slot_map,
        macros,
    }
}

/// The G915 tab's G-key rows (ticket #21): the active Profile's `gkey_mappings`
/// as table rows (the stable key index as `input`, sorted), in the same
/// `ButtonMapping` shape the G502 X tables use.
fn g915_gkey_rows(profile: &crate::config::Profile) -> Vec<ButtonMapping> {
    let mut rows: Vec<ButtonMapping> = profile
        .g915
        .gkey_mappings
        .iter()
        .map(|m| {
            let input = match m.input {
                crate::config::MappingInput::Key(code)
                | crate::config::MappingInput::Button(code) => code,
            };
            let (kind, arg) = match &m.action {
                crate::config::MappingAction::Key { code } => ("key", code.to_string()),
                crate::config::MappingAction::Click { button } => ("click", button.to_string()),
                crate::config::MappingAction::Macro { id } => ("macro", id.clone()),
                crate::config::MappingAction::None => ("none", String::new()),
            };
            ButtonMapping {
                input,
                kind: kind.to_string(),
                arg,
            }
        })
        .collect();
    rows.sort_by_key(|m| m.input);
    rows
}

/// The G915 tab's standard-key rows (ticket #21): the active Profile's
/// `key_mappings` as table rows (the evdev key code as `input`, sorted).
fn g915_key_rows(profile: &crate::config::Profile) -> Vec<ButtonMapping> {
    let mut rows: Vec<ButtonMapping> = profile
        .g915
        .key_mappings
        .iter()
        .map(|m| {
            let input = match m.input {
                crate::config::MappingInput::Key(code)
                | crate::config::MappingInput::Button(code) => code,
            };
            let (kind, arg) = match &m.action {
                crate::config::MappingAction::Key { code } => ("key", code.to_string()),
                crate::config::MappingAction::Click { button } => ("click", button.to_string()),
                crate::config::MappingAction::Macro { id } => ("macro", id.clone()),
                crate::config::MappingAction::None => ("none", String::new()),
            };
            ButtonMapping {
                input,
                kind: kind.to_string(),
                arg,
            }
        })
        .collect();
    rows.sort_by_key(|m| m.input);
    rows
}

/// Parse a `(kind, arg)` action pair (the D-Bus surface's spelling of the CLI
///'s `parse_action` grammar — the same code table, `crate::config::parse`).
fn parse_mapping_action(kind: &str, arg: &str) -> Result<crate::config::MappingAction, CoreError> {
    use crate::config::MappingAction;
    match kind {
        "key" => Ok(MappingAction::Key {
            code: crate::config::parse::parse_key(arg)
                .map_err(|e| CoreError::Config(e.to_string()))?,
        }),
        "click" => Ok(MappingAction::Click {
            button: crate::config::parse::parse_key(arg)
                .map_err(|e| CoreError::Config(e.to_string()))?,
        }),
        "macro" => {
            if arg.is_empty() {
                return Err(CoreError::Config("macro action needs a Macro id".into()));
            }
            Ok(MappingAction::Macro {
                id: arg.to_string(),
            })
        }
        "none" => Ok(MappingAction::None),
        other => Err(CoreError::Config(format!(
            "unknown action kind {other:?} (use `key`, `click`, `macro`, or `none`)"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_contract_matches_the_ui_proxy() {
        // The server and client name the same bus/object/interface; if these
        // drift the UI can no longer reach the Core.
        assert_eq!(BUS_NAME, "net.netauratech.hidra1");
        assert_eq!(OBJECT_PATH, "/net/netauratech/hidra1");
        assert_eq!(INTERFACE, "net.netauratech.hidra1");
    }

    fn tmp_root(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("hidra-db-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[tokio::test]
    async fn in_process_list_profiles_and_active() {
        // The same methods the integration test calls over a real bus, run
        // in-process.
        let root = tmp_root("inproc");
        let api = CoreApi::new(&root);

        // Default Profile is seeded + active on first launch.
        let profiles = api.list_profiles().await.unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].id, "default");
        assert!(profiles[0].is_default);
        assert!(profiles[0].is_active);
        assert_eq!(api.get_active_profile().await.unwrap(), "default");

        // Add a second Profile and activate it: the active flag moves with it.
        {
            let store = api.store.lock().unwrap();
            store
                .save_profile(&crate::config::Profile::new("racing", "Racing", false))
                .unwrap();
        }
        api.set_active("racing");

        let profiles = api.list_profiles().await.unwrap();
        let by_id: std::collections::HashMap<_, _> =
            profiles.iter().map(|p| (p.id.clone(), p.clone())).collect();
        assert!(by_id["default"].is_default && !by_id["default"].is_active);
        assert!(!by_id["racing"].is_default && by_id["racing"].is_active);
        assert_eq!(api.get_active_profile().await.unwrap(), "racing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn store_error_becomes_a_dbus_error() {
        let err = CoreError::from_store(crate::config::StoreError::NotFound("x".into()));
        assert!(matches!(err, CoreError::Config(_)));
    }

    #[tokio::test]
    async fn clone_api_shares_the_device_states() {
        // Regression (host E2E, ticket #20 follow-up): `clone_api` hands the
        // served interface a *copy* of this struct. Every shared field must
        // stay shared — `devices` was cloned by value once, so the daemon's
        // scan task updated its own copy while `ListDevices` read the served
        // clone's, permanently empty (the UI showed every Device offline).
        let root = tmp_root("clone-devices");
        let api = CoreApi::new(&root);
        let served = api.clone_api();

        // The daemon's device task writes through its handle...
        api.set_devices(vec![DeviceInfo {
            kind: "G502 X".into(),
            serial: "7C61EB01".into(),
            online: true,
            battery: "79%".into(),
            firmware: "MPM 27.00.B0016".into(),
            channel: "/dev/hidraw5".into(),
            receiver: "PowerPlay (c53a)".into(),
        }]);

        // ...and the served interface (what `ListDevices` reads) sees it.
        let devices = served.list_devices().await.unwrap();
        assert_eq!(devices.len(), 1, "the clone must share the device state");
        assert_eq!(devices[0].kind, "G502 X");
        assert!(devices[0].online);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn g502_state_reflects_the_active_profile() {
        // The tab's read state comes from the active Profile's stored values
        // (the Config store is the source of truth, ADR-0004).
        let root = tmp_root("g502state");
        let api = CoreApi::new(&root);
        let state = api.get_g502_state().await.unwrap();
        assert_eq!(state.dpi, 850);
        assert_eq!(state.report_rate_ms, 1);
        assert!(!state.hires_wheel, "the default Profile scrolls normally");
        assert!(state.standard.is_empty());
        assert!(state.firmware.is_empty());
        assert!(state.slot_map.is_empty(), "no discovery has run");
        assert!(state.macros.is_empty());

        // Edit the active Profile's G502 X values + add a Macro; the read
        // state follows (sorted, stable).
        {
            let store = api.store.lock().unwrap();
            let mut p = store.load_profile("default").unwrap();
            p.g502_x.dpi = 3200;
            p.g502_x.report_rate = 2;
            p.g502_x.hires_wheel = true;
            p.g502_x.mappings.push(crate::config::Mapping {
                input: crate::config::MappingInput::Button(275),
                action: crate::config::MappingAction::Key { code: 30 },
            });
            p.g502_x.slot_map.insert(5, 275);
            p.macros.insert(
                "spam".into(),
                crate::config::Macro {
                    actions: vec![crate::config::MacroAction {
                        kind: crate::config::MacroActionKind::Press,
                        code: 30,
                        delay_ms: 0,
                    }],
                },
            );
            store.save_profile(&p).unwrap();
        }
        let state = api.get_g502_state().await.unwrap();
        assert_eq!(state.dpi, 3200);
        assert_eq!(state.report_rate_ms, 2);
        assert!(state.hires_wheel);
        assert_eq!(state.standard.len(), 1);
        assert_eq!(state.standard[0].kind, "key");
        assert_eq!(state.standard[0].arg, "30");
        assert_eq!(
            state.slot_map,
            vec![SlotEntry {
                slot: 5,
                button: 275
            }]
        );
        assert_eq!(state.macros.len(), 1);
        assert_eq!(state.macros[0].id, "spam");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn g502_edits_persist_and_validate() {
        // The edit side: each edit persists through the Config store; the
        // validation refusals come back as Config errors. No runtime is wired
        // here, so the device-facing push is a no-op (the integration test
        // proves the push over a real bus with a fake Device).
        let root = tmp_root("g502edits");
        let api = CoreApi::new(&root);

        api.set_dpi(3200).await.unwrap();
        api.set_polling_rate(4).await.unwrap();
        api.set_hires_wheel(true).await.unwrap();
        {
            let store = api.store.lock().unwrap();
            let p = store.load_profile("default").unwrap();
            assert_eq!(p.g502_x.dpi, 3200);
            assert_eq!(p.g502_x.report_rate, 4);
            assert!(p.g502_x.hires_wheel);
        }
        // Out-of-range values are refused before anything is written.
        assert!(matches!(api.set_dpi(300).await, Err(CoreError::Config(_))));
        assert!(matches!(
            api.set_polling_rate(9).await,
            Err(CoreError::Config(_))
        ));
        {
            let store = api.store.lock().unwrap();
            let p = store.load_profile("default").unwrap();
            assert_eq!(p.g502_x.dpi, 3200, "the refused edit changed nothing");
            assert_eq!(p.g502_x.report_rate, 4);
        }

        // Macros: create → id, steps → persisted, delete → gone.
        let id = api.add_macro("  Combo!  ").await.unwrap();
        assert_eq!(id, "combo", "the id is the trimmed name's slug");
        api.set_macro_steps(
            &id,
            vec![
                MacroStep {
                    kind: "press".into(),
                    code: 30,
                    delay_ms: 0,
                },
                MacroStep {
                    kind: "release".into(),
                    code: 30,
                    delay_ms: 80,
                },
            ],
        )
        .await
        .unwrap();
        let state = api.get_g502_state().await.unwrap();
        assert_eq!(state.macros.len(), 1);
        assert_eq!(state.macros[0].steps.len(), 2);
        assert_eq!(state.macros[0].steps[1].delay_ms, 80);
        // An unknown step kind / unknown Macro id is refused.
        assert!(matches!(
            api.set_macro_steps(
                &id,
                vec![MacroStep {
                    kind: "hold".into(),
                    code: 1,
                    delay_ms: 0
                }]
            )
            .await,
            Err(CoreError::Config(_))
        ));
        assert!(matches!(
            api.set_macro_steps("nope", vec![]).await,
            Err(CoreError::Config(_))
        ));
        api.delete_macro(&id).await.unwrap();
        assert!(api.get_g502_state().await.unwrap().macros.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn standard_and_firmware_mappings_persist() {
        // The remap tables: a set replaces the input's previous binding (the
        // CLI `mapping set` / `button set` pattern), a clear removes it.
        let root = tmp_root("mappings");
        let api = CoreApi::new(&root);

        api.set_standard_mapping(275, "key", "30").await.unwrap();
        api.set_standard_mapping(276, "click", "272").await.unwrap();
        // Re-setting the same button replaces (not stacks).
        api.set_standard_mapping(275, "macro", "spam")
            .await
            .unwrap();
        let state = api.get_g502_state().await.unwrap();
        assert_eq!(state.standard.len(), 2);
        let back = state.standard.iter().find(|m| m.input == 275).unwrap();
        assert_eq!(back.kind, "macro");
        assert_eq!(back.arg, "spam");
        api.clear_standard_mapping(275).await.unwrap();
        assert_eq!(api.get_g502_state().await.unwrap().standard.len(), 1);

        // Firmware buttons: slot range is validated; the binding rides the
        // firmware map (the standing re-arm pushes it — integration test).
        assert!(matches!(
            api.set_button_mapping(0, "none", "").await,
            Err(CoreError::Config(_))
        ));
        assert!(matches!(
            api.set_button_mapping(17, "none", "").await,
            Err(CoreError::Config(_))
        ));
        assert!(matches!(
            api.set_button_mapping(5, "hold", "").await,
            Err(CoreError::Config(_))
        ));
        api.set_button_mapping(5, "key", "48").await.unwrap();
        let state = api.get_g502_state().await.unwrap();
        assert_eq!(state.firmware.len(), 1);
        assert_eq!(state.firmware[0].input, 5);
        assert_eq!(state.firmware[0].kind, "key");
        api.clear_button_mapping(5).await.unwrap();
        assert!(api.get_g502_state().await.unwrap().firmware.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_standard_mapping_edit_reloads_the_running_capture_session() {
        // Ticket #54 (the host E2E defect): a `SetStandardMapping` /
        // `ClearStandardMapping` edit must reach the **running** capture
        // session in real time — the session reloads its Mapping engine from
        // the store, no restart. The observable is the in-memory
        // `InputChannel` fake (the single test seam): after the edit, a
        // simulated captured event decides with the new table.
        let root = tmp_root("capture-reload");
        // A capture session over two engines standing in for the pointer +
        // keyboard slots (the daemon's real `start` owns the evdev half —
        // hardware only; the reload half is what this test proves).
        let pointer_engine = Arc::new(crate::capture::mapping::MappingEngine::new());
        let session = crate::capture::daemon::DaemonCapture::with_slots(vec![
            (Arc::clone(&pointer_engine), false),
            (Arc::new(crate::capture::mapping::MappingEngine::new()), true),
        ]);
        let capture = Arc::new(Mutex::new(Some(session)));
        let api = CoreApi::new(&root).with_capture(Arc::clone(&capture));

        // No mapping yet: the Forward button (276) passes through.
        let ev = evdev::InputEvent::new(evdev::EventType::KEY.0, 276, 1);
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Pass(ev)
        );

        // The edit (the D-Bus surface the UI drives): persisted in the store
        // AND the running session reloaded — the next event already decides
        // with the new table (Forward 276 → Right click 273).
        api.set_standard_mapping(276, "click", "273").await.unwrap();
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                273,
                1
            )]),
            "the edit reloaded the running capture session in real time"
        );

        // The clear: the button reports normally again, in real time.
        api.clear_standard_mapping(276).await.unwrap();
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Pass(ev),
            "the clear reloaded the running capture session in real time"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn an_activation_reloads_the_running_capture_session() {
        // Ticket #54: the Activation (a Profile switch) reloads the capture
        // session's mappings for the **new** Profile — the remap follows the
        // switch without a restart.
        let root = tmp_root("capture-activation");
        // Two Profiles with distinguishable standard-button mappings.
        {
            let manager = crate::profiles::ProfileManager::open(&root);
            manager.create("Work").unwrap();
            let mut p = manager.store().load_profile("default").unwrap();
            p.g502_x.mappings.push(crate::config::Mapping {
                input: crate::config::MappingInput::Button(276),
                action: crate::config::MappingAction::Click { button: 273 },
            });
            manager.store().save_profile(&p).unwrap();
            let mut p = manager.store().load_profile("work").unwrap();
            p.g502_x.mappings.push(crate::config::Mapping {
                input: crate::config::MappingInput::Button(276),
                action: crate::config::MappingAction::Key { code: 48 },
            });
            manager.store().save_profile(&p).unwrap();
        }
        let pointer_engine = Arc::new(crate::capture::mapping::MappingEngine::new());
        let session = crate::capture::daemon::DaemonCapture::with_slots(vec![
            (Arc::clone(&pointer_engine), false),
        ]);
        let capture = Arc::new(Mutex::new(Some(session)));
        let api = CoreApi::new(&root).with_capture(Arc::clone(&capture));
        let ev = evdev::InputEvent::new(evdev::EventType::KEY.0, 276, 1);

        // The default Profile is active: its mapping (276 → click 273) is
        // what the session holds after the switch.
        api.set_active_profile("default").await.unwrap();
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                273,
                1
            )]),
            "the Activation loaded the default Profile's mapping"
        );

        // Switch to Work: the session reloads with Work's mapping
        // (276 → key 48) — the remap follows the Profile switch.
        api.set_active_profile("work").await.unwrap();
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                48,
                1
            )]),
            "the Activation reloaded the session for the new Profile"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn the_runtime_activation_reloads_the_shared_capture_session() {
        // Ticket #54 through the **Activation runtime** (the app-switch /
        // hot-plug path): a runtime wired with the shared capture handle
        // reloads the session on every push — the D-Bus edit side and the
        // focus task drive the same session.
        let root = tmp_root("capture-runtime");
        let pointer_engine = Arc::new(crate::capture::mapping::MappingEngine::new());
        let session = crate::capture::daemon::DaemonCapture::with_slots(vec![
            (Arc::clone(&pointer_engine), false),
        ]);
        let capture = Arc::new(Mutex::new(Some(session)));
        let runtime = Arc::new(Mutex::new(
            crate::profiles::ActivationRuntime::new(&root, vec![Box::new(
                crate::device::FakeDevice::g502x(),
            )])
            .with_capture(Arc::clone(&capture)),
        ));
        let ev = evdev::InputEvent::new(evdev::EventType::KEY.0, 276, 1);
        // No mapping: passthrough.
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Pass(ev)
        );
        // An edit persists + the D-Bus side reloads the session (the API
        // holds the same handle the runtime does).
        let api = CoreApi::new(&root).with_capture(Arc::clone(&capture));
        api.set_standard_mapping(276, "click", "273").await.unwrap();
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                273,
                1
            )])
        );
        // A runtime Activation (the app-switch trigger) re-pushes and
        // reloads the session again — still the same table (idempotent).
        runtime.lock().unwrap().activate_on_startup();
        assert_eq!(
            pointer_engine.on_event(&ev),
            crate::capture::mapping::EventDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                273,
                1
            )]),
            "the runtime Activation reloads the shared session (idempotent)"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn onboard_state_degrades_without_a_device() {
        // No runtime wired (the production daemon's shape today): the panel
        // reports "unknown" + an empty list — it degrades, never crashes.
        let root = tmp_root("onboard");
        let api = CoreApi::new(&root);
        let state = api.get_onboard_state().await.unwrap();
        assert_eq!(state.mode, "unknown");
        assert!(state.profiles.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A Device whose every write of one feature is rejected (the device's
    /// current state — ticket #49's G502 X report-rate rejection: `0x8060`
    /// is rejected by the Device while the sibling DPI write lands). Reads
    /// still work (the idempotence read-back and the other features).
    struct RejectingWrite {
        inner: crate::device::FakeDevice,
        rejecting_feature: u16,
    }

    impl crate::device::Device for RejectingWrite {
        fn serial(&self) -> &str {
            self.inner.serial()
        }
        fn kind(&self) -> crate::device::DeviceKind {
            self.inner.kind()
        }
        fn is_online(&self) -> bool {
            self.inner.is_online()
        }
        fn set_online(&mut self, online: bool) {
            self.inner.set_online(online)
        }
        fn read(
            &mut self,
            feature: u16,
            register: u8,
        ) -> Result<Vec<u8>, crate::device::DeviceError> {
            self.inner.read(feature, register)
        }
        fn write(
            &mut self,
            feature: u16,
            register: u8,
            data: &[u8],
        ) -> Result<(), crate::device::DeviceError> {
            if feature == self.rejecting_feature {
                return Err(crate::device::DeviceError(
                    "a HID++2.0 feature returned an error".into(),
                ));
            }
            self.inner.write(feature, register, data)
        }
    }

    #[tokio::test]
    async fn system_state_and_write_history_surface_the_system_tab_observables() {
        // Ticket #22: the System tab + wizard read the checklist state and
        // the write history over the D-Bus API. The runtime is wired over
        // fakes (the single test seam): one successful push + one offline
        // failure land in the history (device, feature, result, time); the
        // checklist state carries the exact fix commands; the conflict badge
        // follows the process table (no manager on this box → false).
        let root = tmp_root("systemstate");
        let runtime = Arc::new(Mutex::new(crate::profiles::ActivationRuntime::new(
            &root,
            vec![Box::new(crate::device::FakeDevice::g502x())],
        )));
        let api = CoreApi::new(&root).with_runtime(Arc::clone(&runtime));

        // The read state degrades honestly: no Devices were ever pushed here
        // except through the runtime, so the history is empty until an edit
        // pushes.
        let state = api.get_system_state().await.unwrap();
        assert_eq!(state.extension_version, hidra_ext::EXTENSION_VERSION);
        assert!(!state.conflict, "no competing manager runs in CI");
        // The linger fix is the exact ADR-0006 command for the current user.
        if !state.linger {
            assert!(state.linger_fix.starts_with("loginctl enable-linger"));
        } else {
            assert!(state.linger_fix.is_empty());
        }

        // A device-facing edit pushes (the fake absorbs it) and the history
        // records the attempt with its timestamp.
        api.set_dpi(3200).await.unwrap();
        let history = api.get_write_history().await.unwrap();
        assert!(!history.is_empty(), "the push landed in the write history");
        let entry = history
            .iter()
            .find(|e| e.feature == crate::profiles::activate::FEATURE_ADJUSTABLE_DPI)
            .expect("the DPI write is recorded");
        assert_eq!(entry.kind, "G502 X");
        assert_eq!(entry.result, "ok");
        assert!(entry.at_ms > 0, "the history entry carries a time");

        // An offline Device's push fails: the failure lands in the history
        // (the System tab surfaces it; the toast path is the D-Bus error).
        {
            let mut rt = runtime.lock().unwrap();
            let g502 = rt
                .devices_mut()
                .iter_mut()
                .find(|d| d.kind() == crate::device::DeviceKind::G502X)
                .unwrap();
            crate::device::Device::set_online(g502.as_mut(), false);
        }
        let err = api.set_dpi(1600).await.expect_err("the offline push fails");
        assert!(matches!(err, CoreError::Device(_)));
        let history = api.get_write_history().await.unwrap();
        assert!(
            history.iter().any(|e| e.result.starts_with("failed")),
            "the failed push is recorded, never dropped silently: {history:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A test [`CommandRunner`](crate::system::CommandRunner) that records
    /// every call into a shared log (the seam the D-Bus test drives — no
    /// system state touched).
    #[derive(Default)]
    struct RecordingRunner {
        calls: Arc<Mutex<CallLog>>,
    }

    /// One recorded `loginctl` invocation: the program and its args.
    type CallLog = Vec<(String, Vec<String>)>;

    impl crate::system::CommandRunner for RecordingRunner {
        fn run(&mut self, program: &str, args: &[&str]) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_string(), args.iter().map(|a| a.to_string()).collect()));
            Ok(())
        }
    }

    #[tokio::test]
    async fn the_linger_fix_runs_through_the_injected_runner_seam() {
        // Ticket #22: `SetLinger` runs `loginctl enable-linger <user>`
        // through the injected `CommandRunner` (the recording fake observes
        // the call — no system state touched; the single test seam).
        let root = tmp_root("linger-seam");
        let api = CoreApi::new(&root);
        let calls: Arc<Mutex<CallLog>> = Arc::new(Mutex::new(Vec::new()));
        {
            let mut runner = api.runner.lock().unwrap();
            *runner = Box::new(RecordingRunner {
                calls: Arc::clone(&calls),
            });
        }
        let outcome = api.set_linger(true).await.unwrap();
        // The marker is absent on the test box (→ the fix runs loginctl) or
        // already enabled (→ "already", no call). Either way the outcome is
        // honest and, when a change was needed, the seam saw the exact call.
        assert!(
            ["enabled", "already"].contains(&outcome.status.as_str()),
            "unexpected outcome: {outcome:?}"
        );
        let calls = calls.lock().unwrap();
        if outcome.status == "enabled" {
            assert_eq!(
                calls.len(),
                1,
                "exactly one loginctl call: {calls:?}"
            );
            assert_eq!(calls[0].0, "loginctl");
            assert_eq!(calls[0].1[0], "enable-linger");
            assert_eq!(calls[0].1[1], api_checklist_user(&api));
        } else {
            assert!(calls.is_empty(), "no call when already enabled");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The user name the API's checklist fixes linger for.
    fn api_checklist_user(api: &CoreApi) -> String {
        let checklist = api.checklist.lock().unwrap();
        checklist.user().to_string()
    }

    #[tokio::test]
    async fn a_device_edit_reports_only_its_own_device_and_feature() {
        // Ticket #49 (the cross-device error tainting): the G502 X's
        // report-rate write (0x8060) is rejected by the Device in its current
        // state (a device behaviour — the same write worked at an earlier
        // startup), while the DPI write lands. Every edit must report only
        // its own Device's (and, for the G502 X, its own feature's) outcome:
        // - the PRO X EQ edit reports success (the PRO X write landed) even
        //   though the G502 X's report rate is rejected;
        // - the G502 X DPI edit reports success (the DPI write landed) even
        //   though the report-rate write on the same Device is rejected — the
        //   DPI success is not masked;
        // - the G502 X report-rate edit reports the rejection (its own
        //   failure);
        // - the G915 brightness edit reports only the G915 outcome.
        let root = tmp_root("edit-scope");
        let g502 = RejectingWrite {
            inner: crate::device::FakeDevice::g502x(),
            rejecting_feature: crate::profiles::activate::FEATURE_REPORT_RATE,
        };
        let runtime = Arc::new(Mutex::new(crate::profiles::ActivationRuntime::new(
            &root,
            vec![
                Box::new(g502),
                Box::new(crate::device::FakeDevice::g915()),
                Box::new(crate::device::FakeDevice::pro_x()),
            ],
        )));
        let api = CoreApi::new(&root).with_runtime(runtime);

        // The PRO X EQ edit: the G502 X's report-rate rejection must not
        // surface on it (the cross-device tainting — the reported defect).
        api.set_prox_eq(vec![3, -2, 0, 1, -1, 0, 2, -3, 0, 1])
            .await
            .expect("the PRO X EQ edit reports success (no cross-device error)");

        // The G502 X DPI edit: the DPI write lands; the sibling report-rate
        // rejection on the same Device must not mask it.
        api.set_dpi(3200)
            .await
            .expect("the DPI edit reports success (the sibling rejection does not mask it)");

        // The G502 X report-rate edit: its own rejection surfaces (the
        // failure belongs to this edit — the write did not land).
        let err = api
            .set_polling_rate(4)
            .await
            .expect_err("the report-rate edit reports its own rejection");
        assert!(
            matches!(err, CoreError::Device(ref m) if m.contains("push did not reach the device")),
            "the report-rate failure surfaces as a Device error: {err}"
        );

        // The G915 brightness edit: only the G915 outcome (the G502 X's
        // rejection is irrelevant here).
        api.set_g915_brightness(80)
            .await
            .expect("the G915 brightness edit reports only the G915 outcome");

        // The edits persisted (the store is the source of truth) even where
        // the push failed (the report-rate edit).
        {
            let store = api.store.lock().unwrap();
            let p = store.load_profile("default").unwrap();
            assert_eq!(p.g502_x.dpi, 3200);
            assert_eq!(p.g502_x.report_rate, 4, "the refused push kept the edit");
            assert_eq!(p.g915.brightness, 80);
            assert_eq!(p.prox.eq, vec![3, -2, 0, 1, -1, 0, 2, -3, 0, 1]);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
