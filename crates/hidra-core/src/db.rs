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
use std::sync::Mutex;

use zbus::{DBusError, interface};

use crate::config::{ConfigStore, GlobalConfig};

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
/// Profile id.
pub struct CoreApi {
    store: Mutex<ConfigStore>,
    /// The active Profile id (runtime mirror of the Config store's
    /// `active_profile` — the store is the source of truth, ticket #15).
    active: Mutex<Option<String>>,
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
        };
        api.seed_default();
        api
    }

    /// The active Profile id: the runtime mirror when set, else the Config
    /// store's persisted `active_profile` (the source of truth — it survives a
    /// Core restart, ticket #15), else the Default Profile.
    fn active_id(&self, global: &GlobalConfig) -> String {
        self.active
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| global.active_profile.clone())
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
