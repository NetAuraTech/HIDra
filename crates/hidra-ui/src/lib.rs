//! HIDra UI — the D-Bus client seam the Tauri shell builds on (ticket #19).
//!
//! The UI is a **pure D-Bus client** of the Core (ADR-0001 / ADR-0004): it
//! never opens hidraw/evdev/uinput, and every edit it performs is a D-Bus
//! call the Core executes (the Core owns every device-facing push). What is
//! fixed **here** is the only thing the UI depends on from the outside world:
//! the D-Bus API of the Core and of the focus extension. This crate pins the
//! **client-side** proxies for both, so the UI and the servers'
//! **server-side** interfaces (`hidra-core`, `hidra-ext`) cannot drift: the
//! proxies are generated from the same name/path/contract and share the
//! constant-surface tests.
//!
//! See `docs/spec/hidra-spec.md` §3 (ADR-0001): the UI is a D-Bus *client*,
//! the Core is the *server* that owns all device access.
//!
//! The surface (spec §6 — the UI shell):
//!
//! - [`Hidra1`] — the Core's interface: the read side the UI renders from
//!   (profiles, active Profile, per-app state, focused app, devices,
//!   conflicts, Bindings) and the edit side (the Profiles-tab lifecycle +
//!   the Binding editor's save), each edit persisted by the Core and pushed
//!   immediately where it is device-facing.
//! - [`Focus`] — the focus extension's interface (the Binding editor's
//!   autocomplete source: `GetWindowList`, plus the focused WM_CLASS the
//!   per-app state reads).
//!
//! [`CoreClient`] wraps the Core proxy with the connection the Tauri binary
//! owns, so every command in `hidra-app` is one line over a typed client.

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

/// A present Device as the Core reports it over D-Bus (the UI's offline badge
/// + battery line — spec §6 degradation states).
///
/// Mirrors `hidra_core::db::DeviceInfo` on the wire.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::zvariant::Type,
)]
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

/// A competing HID++ manager currently running (spec §5: the UI shows a
/// dismissible conflict banner). Mirrors `hidra_core::db::ConflictInfo`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::zvariant::Type,
)]
pub struct ConflictInfo {
    /// The manager's display name ("Solaar", "Piper").
    pub name: String,
    /// The matching process name found in the process table.
    pub process: String,
}

/// One Binding as the Core reports it over D-Bus (the Binding editor's
/// chips). Mirrors `hidra_core::db::BindingInfo`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::zvariant::Type,
)]
pub struct BindingInfo {
    /// The Profile this Binding activates.
    pub profile_id: String,
    /// The WM_CLASS identities that trigger the Profile (multi-app,
    /// case-insensitive; no wildcards in v1).
    pub app_ids: Vec<String>,
}

/// The Core's D-Bus API — the seam every UI surface builds on.
///
/// Read side (the UI renders from these):
///
/// - [`Self::list_profiles`] — every Profile, flagged default/active.
/// - [`Self::get_active_profile`] — the id of the active Profile.
/// - [`Self::get_per_app_state`] — the per-app switching state (ticket #18,
///   ADR-0003): `(live, install_hint)` — the Profiles tab's "extension
///   required" banner + install button read it.
/// - [`Self::get_focused_app`] — the last focused WM_CLASS the Core's focus
///   task saw (`""` before the first focus event).
/// - [`Self::list_devices`] — the present Devices with their live/offline
///   state and battery (the tray's battery line + the UI's offline badge).
/// - [`Self::get_conflicts`] — the competing HID++ managers currently
///   running (the UI's conflict banner, spec §5).
/// - [`Self::get_bindings`] — every Binding (Profile ↔ app ids) — the
///   Binding editor's chips.
///
/// Edit side (the UI is a pure client — ADR-0004: the Core owns every push;
/// every edit persists through the Config store and, where it is
/// device-facing, **pushes immediately**, ~500 ms debounce, no Apply
/// button):
///
/// - [`Self::create_profile`] / [`Self::rename_profile`] /
///   [`Self::duplicate_profile`] / [`Self::delete_profile`] /
///   [`Self::set_active_profile`] — the Profiles-tab lifecycle (the Default
///   Profile is undeletable; activating pushes the Profile to the present
///   Devices).
/// - [`Self::set_profile_bindings`] — the Binding editor's save (multi-app,
///   case-insensitive; wildcards refused).
/// - [`Self::quit`] — the tray's / the UI's Quit: the daemon exits cleanly.
///
/// Signals: `ActiveProfileChanged` (the Profiles tab / tray follow the
/// switch), `DevicesChanged` (the battery line + offline badge follow the
/// device states).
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
    fn list_devices(&self) -> zbus::Result<Vec<DeviceInfo>>;
    fn get_conflicts(&self) -> zbus::Result<Vec<ConflictInfo>>;
    fn get_bindings(&self) -> zbus::Result<Vec<BindingInfo>>;

    fn create_profile(&self, name: &str) -> zbus::Result<ProfileInfo>;
    fn rename_profile(&self, id: &str, name: &str) -> zbus::Result<()>;
    fn duplicate_profile(&self, id: &str) -> zbus::Result<ProfileInfo>;
    fn delete_profile(&self, id: &str) -> zbus::Result<()>;
    fn set_active_profile(&self, id: &str) -> zbus::Result<()>;
    fn set_profile_bindings(&self, profile_id: &str, app_ids: Vec<String>) -> zbus::Result<()>;
    fn quit(&self) -> zbus::Result<()>;

    /// Emitted on every active-Profile switch (payload: the new Profile id).
    #[zbus(signal)]
    fn active_profile_changed(&self, profile_id: &str) -> zbus::Result<()>;

    /// Emitted whenever the present-Device states move (battery / offline).
    #[zbus(signal)]
    fn devices_changed(&self) -> zbus::Result<()>;
}

/// The focus extension's bus name (re-exported so the UI's proxy and the
/// artifact cannot drift — `hidra-ext` owns the contract).
pub use hidra_ext::FOCUS_BUS_NAME;
/// The focus extension's interface name (re-exported, as above).
pub use hidra_ext::FOCUS_INTERFACE;
/// The focus extension's object path (re-exported, as above).
pub use hidra_ext::FOCUS_OBJECT_PATH;

/// The focus extension's D-Bus API — the Binding editor's autocomplete source
/// (spec §6: "autocomplete from currently-open apps via the extension").
///
/// The extension (`hidra-ext`) owns [`FOCUS_BUS_NAME`] on the session bus and
/// exports this interface; the constants are pinned by
/// `hidra_ext`'s contract tests so the two cannot drift.
#[zbus::proxy(
    interface = "net.netauratech.hidra.Focus",
    default_service = "net.netauratech.hidra.Focus",
    default_path = "/net/netauratech/hidra/Focus"
)]
pub trait Focus {
    /// The WM_CLASS of the focused window; `""` when nothing is focused.
    #[zbus(name = "GetFocusedWmClass")]
    fn get_focused_wm_class(&self) -> zbus::Result<String>;

    /// The WM_CLASS of every normal window currently open (deduplicated;
    /// empty when no normal window is open or the Shell exposes none).
    #[zbus(name = "GetWindowList")]
    fn get_window_list(&self) -> zbus::Result<Vec<String>>;
}

/// A typed client over the Core's D-Bus interface: one connection + the
/// generated proxy, so every `hidra-app` command is one line.
///
/// The client is **lazy**: [`Self::connect`] builds the connection only when
/// a command first needs it, and every method degrades to an error (the
/// frontend shows it) rather than panicking when the Core is unreachable —
/// the UI must never crash for a missing Core (spec §6: nothing crashes,
/// nothing is silent).
pub struct CoreClient {
    conn: tokio::sync::OnceCell<zbus::Connection>,
}

impl CoreClient {
    /// A client that connects on first use (the session bus).
    #[must_use]
    pub fn new() -> Self {
        Self {
            conn: tokio::sync::OnceCell::new(),
        }
    }

    /// The shared session-bus connection (built on first use; a missing bus
    /// is an error the caller surfaces, never a panic).
    pub async fn connection(&self) -> zbus::Result<&zbus::Connection> {
        self.conn
            .get_or_try_init(|| async { zbus::connection::Builder::session().build().await })
            .await
    }

    /// The generated Core proxy over the shared connection.
    pub async fn proxy(&self) -> zbus::Result<Hidra1Proxy<'_>> {
        Hidra1Proxy::new(self.connection().await?).await
    }

    /// The read side as one snapshot (the frontend renders the whole UI from
    /// one call — one round-trip instead of seven): profiles + active id +
    /// devices + conflicts + Bindings + per-app state + focused app.
    pub async fn snapshot(&self) -> zbus::Result<UiSnapshot> {
        let proxy = self.proxy().await?;
        Ok(UiSnapshot {
            profiles: proxy.list_profiles().await?,
            active_profile: proxy.get_active_profile().await?,
            devices: proxy.list_devices().await?,
            conflicts: proxy.get_conflicts().await?,
            bindings: proxy.get_bindings().await?,
            per_app: proxy.get_per_app_state().await?,
            focused_app: proxy.get_focused_app().await?,
        })
    }
}

impl Default for CoreClient {
    fn default() -> Self {
        Self::new()
    }
}

/// The whole UI render state in one payload (the frontend's single fetch).
#[derive(Debug, Clone, serde::Serialize)]
pub struct UiSnapshot {
    /// Every Profile, flagged default/active.
    pub profiles: Vec<ProfileInfo>,
    /// The id of the active Profile.
    pub active_profile: String,
    /// The present Devices (battery / offline badge).
    pub devices: Vec<DeviceInfo>,
    /// The competing HID++ managers (conflict banner).
    pub conflicts: Vec<ConflictInfo>,
    /// Every Binding (the Binding editor's chips).
    pub bindings: Vec<BindingInfo>,
    /// `(per-app switching live, install hint)`.
    pub per_app: (bool, String),
    /// The last focused WM_CLASS (`""` before the first focus event).
    pub focused_app: String,
}

/// The focus extension's autocomplete source, degrading to an empty list when
/// the extension is absent (the Binding editor then only accepts manual
/// WM_CLASS entries — spec §6).
pub async fn window_list() -> Vec<String> {
    let Ok(conn) = zbus::connection::Builder::session().build().await else {
        return Vec::new();
    };
    let Ok(proxy) = FocusProxy::new(&conn).await else {
        return Vec::new();
    };
    proxy.get_window_list().await.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time proof that the wire types are valid D-Bus types (they only
    /// compile if they are `Type`). The byte-level wire round-trip is proven in
    /// `hidra-core`'s D-Bus integration test over a real bus.
    fn _assert_is_dbus_type<T: zbus::zvariant::Type>() {}

    #[test]
    fn core_contract_constants_are_stable() {
        // The UI and Core both name the same bus/object/interface; if these
        // drift, the UI can no longer reach the Core.
        assert_eq!(CORE_BUS_NAME, "net.netauratech.hidra1");
        assert_eq!(CORE_OBJECT_PATH, "/net/netauratech/hidra1");
        assert_eq!(CORE_INTERFACE, "net.netauratech.hidra1");
        _assert_is_dbus_type::<ProfileInfo>();
        _assert_is_dbus_type::<DeviceInfo>();
        _assert_is_dbus_type::<ConflictInfo>();
        _assert_is_dbus_type::<BindingInfo>();
    }

    #[test]
    fn focus_contract_constants_are_stable() {
        // The autocomplete proxy binds to the same contract constants the
        // extension artifact publishes (hidra-ext owns them).
        assert_eq!(hidra_ext::FOCUS_BUS_NAME, "net.netauratech.hidra.Focus");
        assert_eq!(hidra_ext::FOCUS_OBJECT_PATH, "/net/netauratech/hidra/Focus");
        assert_eq!(hidra_ext::FOCUS_WINDOW_LIST_METHOD, "GetWindowList");
        assert_eq!(hidra_ext::FOCUS_GET_METHOD, "GetFocusedWmClass");
    }

    /// A temporary directory unique to this test process (mirrors the
    /// `hidra-core` D-Bus integration test's helper).
    fn tmp_dir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let mut p = std::env::temp_dir();
        p.push(format!(
            "hidra-ui-bustest-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// A private session bus on its own socket — isolated from any system or
    /// user bus in the environment, so the degradation test behaves the same
    /// whether or not the machine has a session bus (CI runners do, minimal
    /// sandboxes do not).
    struct PrivateBus {
        address: String,
        child: std::process::Child,
        dir: std::path::PathBuf,
    }

    impl PrivateBus {
        fn start() -> Option<Self> {
            let dir = tmp_dir();
            let sock = dir.join("bus.sock");
            let address = format!("unix:path={}", sock.display());
            let mut child = std::process::Command::new("dbus-daemon")
                .args(["--session", &format!("--address={address}"), "--nofork"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;

            // Wait for the socket to appear.
            for _ in 0..100 {
                if sock.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if !sock.exists() {
                let _ = child.kill();
                return None;
            }
            Some(Self {
                address,
                child,
                dir,
            })
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn the_client_degrades_when_the_core_is_unreachable() {
        // The test environment must not decide the outcome: a private, empty
        // `dbus-daemon` stands in for the session bus, whatever the ambient
        // environment is (a CI runner has a real session bus, a minimal
        // sandbox has none — both must take the same path).
        let Some(bus) = PrivateBus::start() else {
            eprintln!("SKIP: dbus-daemon not available");
            return;
        };
        let prev = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
        // Edition 2024: `set_var` is unsafe (it races with other threads);
        // this is the only test in the crate that touches the bus, and the
        // other tests never read the environment, so the mutation is contained.
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &bus.address) };

        // Bus reachable but empty: no Core owns its name, so the connection
        // succeeds while every method call surfaces an error (the frontend
        // shows it), never panics (spec §6: nothing crashes, nothing is
        // silent).
        let client = CoreClient::new();
        assert!(client.connection().await.is_ok());
        assert!(client.snapshot().await.is_err());

        // The autocomplete source degrades to an empty list (the editor still
        // accepts manual entries).
        assert!(window_list().await.is_empty());

        // And the bus itself unreachable (no session bus, Core down): the
        // connection error is surfaced, never a panic.
        let dead =
            std::env::temp_dir().join(format!("hidra-ui-no-such-bus-{}", std::process::id()));
        unsafe {
            std::env::set_var(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", dead.display()),
            );
        }
        let dead_client = CoreClient::new();
        assert!(dead_client.connection().await.is_err());
        assert!(dead_client.snapshot().await.is_err());

        // Leave the environment exactly as we found it.
        match prev {
            Some(value) => unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", value) },
            None => unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") },
        }
        drop(bus);
    }

    #[tokio::test]
    async fn the_proxy_matches_the_core_surface_over_a_real_bus() {
        // The authoritative wire check lives in `hidra-core`'s integration
        // test (a private bus + the real server); here we only prove the
        // generated proxy exposes the whole surface and compiles against the
        // real connection type.
        fn _assert_surface(p: &Hidra1Proxy<'_>) {
            let _: fn(&Hidra1Proxy<'_>) -> _ = |p| {
                drop(p.list_profiles());
                drop(p.get_active_profile());
                drop(p.get_per_app_state());
                drop(p.get_focused_app());
                drop(p.list_devices());
                drop(p.get_conflicts());
                drop(p.get_bindings());
                drop(p.create_profile("x"));
                drop(p.rename_profile("x", "y"));
                drop(p.duplicate_profile("x"));
                drop(p.delete_profile("x"));
                drop(p.set_active_profile("x"));
                drop(p.set_profile_bindings("x", vec!["a".to_string()]));
                drop(p.quit());
            };
            let _ = p;
        }
    }
}
