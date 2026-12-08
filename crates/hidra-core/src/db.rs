//! The Core's D-Bus API — the seam the UI builds on (spec §3, ADR-0001).
//!
//! The Core serves a single interface, `net.netauratech.hidra1`, on its
//! well-known bus name. The **server-side** implementation lives here
//! ([`CoreApi`]); the **client-side** proxy lives in `hidra-ui` so the two
//! cannot drift. The minimal v1 surface (the seam every later UI ticket builds
//! on) is:
//!
//! - `ListProfiles` — every Profile, flagged default/active (Profiles tab).
//! - `GetActiveProfile` — the id of the active Profile.
//!
//! [`CoreApi`] is a plain, bus-name-independent type, so it can be exercised
//! in-process (unit test) **and** served on a real bus (the integration test
//! and smoke script use [`serve`]).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zbus::{DBusError, interface};

use crate::config::{ConfigStore, GlobalConfig};
use crate::focus::{PerAppState, SharedFocusState};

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
}

impl CoreError {
    fn from_store(e: crate::config::StoreError) -> Self {
        Self::Config(e.to_string())
    }
}

/// The Core's D-Bus API state: the Config store plus the runtime active
/// Profile id, the focus state, and the per-app switching state.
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
}

#[interface(name = "net.netauratech.hidra1")]
impl CoreApi {
    /// List every Profile in the Config store, flagged default/active.
    async fn list_profiles(&self) -> Result<Vec<ProfileInfo>, CoreError> {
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
    async fn get_active_profile(&self) -> Result<String, CoreError> {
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
        };
        api.seed_default();
        api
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
    builder
        .name(BUS_NAME)
        .serve_at(OBJECT_PATH, api)
        .build()
        .await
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
