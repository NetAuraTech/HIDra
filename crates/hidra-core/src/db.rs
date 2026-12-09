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
/// offline badge — spec §6 degradation states).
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

/// One Binding as the UI reads it (the Binding editor's chips).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct BindingInfo {
    /// The Profile this Binding activates.
    pub profile_id: String,
    /// The WM_CLASS identities that trigger the Profile (multi-app,
    /// case-insensitive; no wildcards in v1).
    pub app_ids: Vec<String>,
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
    /// UI's offline badge; refreshed by the daemon's device task).
    devices: Mutex<Vec<DeviceInfo>>,
    /// The shared Activation runtime the edit-side methods push through
    /// (ADR-0004: the Core owns every device-facing push; the UI only asks).
    runtime: Option<Arc<Mutex<ProfileRuntime>>>,
    /// Set when the tray's "Quit" fires: the daemon exits cleanly (the
    /// signal's `Quit` method is the only way to stop the Core from the UI).
    quit: Arc<std::sync::atomic::AtomicBool>,
    /// The connection `serve` handed the interface (so the plain methods can
    /// emit `ActiveProfileChanged` / `DevicesChanged` — the signal context
    /// only exists inside a served call).
    connection: Mutex<Option<zbus::Connection>>,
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
    async fn get_per_app_state(&self) -> Result<(bool, String), CoreError> {
        Ok(match &*self.per_app.lock().unwrap() {
            PerAppState::Active => (true, String::new()),
            PerAppState::ExtensionRequired { install_hint } => (false, install_hint.clone()),
        })
    }

    /// The last focused WM_CLASS the focus task saw (ticket #18): `""` before
    /// the first focus event or when focus was lost; the observable the
    /// end-to-end switching test re-reads after driving a focus change.
    async fn get_focused_app(&self) -> Result<String, CoreError> {
        Ok(self.focus.last().flatten().unwrap_or_default())
    }

    // ------------------------------------------------------------------
    // Read side (ticket #19 — the UI shell): devices, conflicts, Bindings.
    // ------------------------------------------------------------------

    /// The present Devices with their live/offline state and battery (the
    /// tray's battery line + the UI's offline badge). The daemon's device
    /// task refreshes it; an empty list means no Device was ever seen.
    async fn list_devices(&self) -> Result<Vec<DeviceInfo>, CoreError> {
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
    async fn get_bindings(&self) -> Result<Vec<BindingInfo>, CoreError> {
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
    // Edit side (ticket #19): the Profiles tab lifecycle. Every edit
    // persists through the Config store and, where device-facing, pushes
    // immediately through the shared runtime (ADR-0004 — the Core owns the
    // push; the UI never touches devices). The daemon debounces the push at
    // ~500 ms (the central rule, spec §6).
    // ------------------------------------------------------------------

    /// Create a Profile named `name` (slug id, unique). Not device-facing:
    /// the new Profile is created inactive; the UI activates it on demand.
    async fn create_profile(&self, name: &str) -> Result<ProfileInfo, CoreError> {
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
    async fn rename_profile(&self, id: &str, name: &str) -> Result<(), CoreError> {
        let manager = self.manager();
        manager.rename(id, name).map_err(CoreError::from_store)?;
        Ok(())
    }

    /// Duplicate a Profile: a new Profile with the source's full content and
    /// a fresh id. Not device-facing (the copy is inactive).
    async fn duplicate_profile(&self, id: &str) -> Result<ProfileInfo, CoreError> {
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
    async fn delete_profile(&self, id: &str) -> Result<(), CoreError> {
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
        self.emit_active_profile_changed(&profile.id).await;
        Ok(())
    }

    /// Replace the Bindings of one Profile (the Binding editor's save):
    /// multi-app, case-insensitive, wildcards refused. Not device-facing
    /// (a Binding decides *which* Profile activates, not what it contains).
    async fn set_profile_bindings(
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

    /// Quit the Core (the tray's "Quit"): sets the flag the daemon's run
    /// loop watches, so the exit is clean (the connection drops, systemd
    /// sees a normal exit). The UI then closes its own window.
    async fn quit(&self) -> Result<(), CoreError> {
        self.quit
            .store(true, std::sync::atomic::Ordering::SeqCst);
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
            devices: Mutex::new(Vec::new()),
            runtime: None,
            quit: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            connection: Mutex::new(None),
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
            devices: Mutex::new(self.devices.lock().unwrap().clone()),
            runtime: self.runtime.clone(),
            quit: Arc::clone(&self.quit),
            connection: Mutex::new(self.connection.lock().unwrap().clone()),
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

    /// A [`ProfileManager`] over the same Config store root (the edit-side
    /// methods read/write through it — the store is the single source of
    /// truth, ADR-0004).
    fn manager(&self) -> ProfileManager {
        let root = self.store.lock().unwrap().root().to_path_buf();
        ProfileManager::open(root)
    }

    /// The device-facing push of one Profile (ticket #19, the central rule):
    /// through the shared Activation runtime when the daemon wired one
    /// (the real path — every trigger shares one device view); a no-op
    /// otherwise (the in-process tests have no Devices to push to). Best-
    /// effort per Device: a failure is recorded in the runtime's history and
    /// retried on the next Activation (ADR-0004) — never fatal to the edit.
    async fn push_profile(&self, id: &str) -> Result<(), CoreError> {
        let Some(runtime) = self.runtime.clone() else {
            return Ok(()); // no Devices wired (tests / headless): nothing to push
        };
        // The push is synchronous device I/O; keep it off the D-Bus worker
        // thread's critical path but still awaited (the UI's ~500 ms
        // debounce means the next edit lands after this one).
        let profile = {
            let manager = self.manager();
            manager
                .set_active(id)
                .map_err(|e| CoreError::Device(e.to_string()))?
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
}
