//! HIDra UI — placeholder for the Tauri client.
//!
//! The real UI (tray icon + 5-tab window, spec §6) is a later ticket. What is
//! fixed **now** is the only thing the UI depends on from the Core: the D-Bus
//! API. This crate pins the **client-side** proxy for it, so the UI and the
//! Core's **server-side** interface (`hidra-core`) cannot drift: both are
//! generated from the same name/path/contract and share one test that asserts
//! the constant surface.
//!
//! See `docs/spec/hidra-spec.md` §3 (ADR-0001): the UI is a D-Bus *client*, the
//! Core is the *server* that owns all device access.

/// The Core's well-known D-Bus bus name (the `Type=dbus` / `BusName=` contract).
pub const CORE_BUS_NAME: &str = "net.netauratech.hidra1";
/// The object path the Core serves its interface at.
pub const CORE_OBJECT_PATH: &str = "/net/netauratech/hidra1";
/// The interface name (equal to the bus name, per the desktop pattern).
pub const CORE_INTERFACE: &str = "net.netauratech.hidra1";

/// A Profile summary as the Core reports it over D-Bus.
///
/// Serialized as the D-Bus struct `(id, name, is_default, is_active)`. Both
/// `Serialize` (to a `Variant` when nesting) and `Deserialize` (the proxy
/// reads method results) are needed, as is `Type`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::zvariant::Type,
)]
pub struct ProfileInfo {
    /// Stable Profile id (matches the Config store file name).
    pub id: String,
    /// Human-readable Profile name.
    pub name: String,
    /// Whether this is the Default Profile.
    pub is_default: bool,
    /// Whether this is the currently active Profile.
    pub is_active: bool,
}

/// The minimal Core D-Bus API the UI builds on.
///
/// Methods (the seam every later UI ticket builds on):
/// - [`Self::list_profiles`] — every Profile, flagged default/active.
/// - [`Self::get_active_profile`] — the id of the active Profile.
/// - [`Self::get_per_app_state`] — the per-app switching state (ticket #18,
///   ADR-0003): `(live, install_hint)` — the Profiles tab's "extension
///   required" banner + install button read it.
/// - [`Self::get_focused_app`] — the last focused WM_CLASS the Core's focus
///   task saw (`""` before the first focus event).
#[zbus::proxy(
    interface = "net.netauratech.hidra1",
    default_service = "net.netauratech.hidra1",
    default_path = "/net/netauratech/hidra1"
)]
pub trait Hidra1 {
    fn list_profiles(&self) -> zbus::Result<Vec<ProfileInfo>>;
    fn get_active_profile(&self) -> zbus::Result<String>;
    fn get_per_app_state(&self) -> zbus::Result<(bool, String)>;
    fn get_focused_app(&self) -> zbus::Result<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time proof that `ProfileInfo` is a valid D-Bus type (it only
    /// compiles if `ProfileInfo: Type`). The byte-level wire round-trip is
    /// proven in `hidra-core`'s D-Bus integration test over a real bus.
    fn _assert_is_dbus_type<T: zbus::zvariant::Type>() {}

    #[test]
    fn core_contract_constants_are_stable() {
        // The UI and Core both name the same bus/object/interface; if these
        // drift, the UI can no longer reach the Core.
        assert_eq!(CORE_BUS_NAME, "net.netauratech.hidra1");
        assert_eq!(CORE_OBJECT_PATH, "/net/netauratech/hidra1");
        assert_eq!(CORE_INTERFACE, "net.netauratech.hidra1");
        _assert_is_dbus_type::<ProfileInfo>();
    }
}
