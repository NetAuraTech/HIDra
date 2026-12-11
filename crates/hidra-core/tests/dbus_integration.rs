//! D-Bus integration test — the authoritative proof of the Core's D-Bus seam.
//!
//! Runs the real server ([`hidra_core::db::serve`], which claims the bus name
//! — the `Type=dbus` contract) and a real client (the **actual `hidra_ui`
//! proxy**) over a **private `dbus-daemon`**, then verifies:
//!
//! 1. The Core owns `net.netauratech.hidra1` before the interface is usable.
//! 2. `ListProfiles` / `GetActiveProfile` return correct values over the wire.
//! 3. The `ProfileInfo` struct survives a true cross-crate D-Bus wire
//!    round-trip (server `hidra_core::db::ProfileInfo` → client
//!    `hidra_ui::ProfileInfo`).
//!
//! This is the wire round-trip the pure unit tests (which run the interface
//! in-process) cannot show, and it exercises the exact seam the UI builds on.
//! Skipped if `dbus-daemon` is not installed.

use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use zbus::fdo::DBusProxy;

const BUS_NAME: &str = "net.netauratech.hidra1";

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let mut p = std::env::temp_dir();
    p.push(format!(
        "hidra-dbtest-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// A private session bus on its own socket — isolated from any system or user
/// bus in the environment (the test must not depend on one existing).
struct PrivateBus {
    address: String,
    child: Child,
    dir: std::path::PathBuf,
}

impl PrivateBus {
    fn start() -> Option<Self> {
        let dir = tmp_dir("bus");
        let sock = dir.join("bus.sock");
        let address = format!("unix:path={}", sock.display());
        let mut child = Command::new("dbus-daemon")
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
            std::thread::sleep(Duration::from_millis(50));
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
async fn core_serves_dbus_and_the_ui_proxy_reads_it() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    // Server: serve the Core API on the private bus. `serve` returns only once
    // the well-known name is claimed — the `Type=dbus` readiness contract.
    let server_addr = bus.address.clone();
    let cfg_root = tmp_dir("cfg");
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::new(&cfg_root);
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        // Hold the connection open for the duration of the test.
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    // Client: a fresh connection to the same private bus.
    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");

    // 1. The Core owns its well-known name before the interface is usable.
    let fdo = DBusProxy::new(&client).await.expect("fdo proxy");
    let make_name = || zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if fdo.name_has_owner(make_name()).await.unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fdo.name_has_owner(make_name()).await.unwrap(),
        "Core did not claim {BUS_NAME} (the Type=dbus contract)"
    );

    // 2 + 3. Drive the REAL UI proxy (hidra_ui::Hidra1) against the Core.
    let proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");

    // First launch: the Default Profile is seeded + active.
    let profiles = proxy.list_profiles().await.expect("ListProfiles");
    assert_eq!(profiles.len(), 1, "expected the seeded Default Profile");
    let def = &profiles[0];
    assert_eq!(def.id, "default");
    assert!(def.is_default, "Default Profile is flagged");
    assert!(def.is_active, "Default Profile is active on first launch");

    // The struct round-tripped over the wire (server → D-Bus → client) matches
    // what the Core holds.
    assert_eq!(
        def,
        &hidra_ui::ProfileInfo {
            id: "default".into(),
            name: "Default".into(),
            is_default: true,
            is_active: true,
        }
    );

    assert_eq!(
        proxy.get_active_profile().await.expect("GetActiveProfile"),
        "default"
    );

    drop(proxy);
    drop(client);
    server.abort();
}

/// End-to-end per-app switching (ticket #18, issue #18 acceptance):
/// **focus app X → Profile X active, observable via the D-Bus API**; focus
/// app Y → Profile Y. The Core serves its real D-Bus API on a private bus
/// with a real `ActivationRuntime` over `FakeDevice`s; the focus side is
/// driven through the in-memory `FocusProvider` fake (the seam — no Shell,
/// no hardware), exactly as the daemon's focus task drives it.
#[tokio::test]
async fn focus_change_activates_the_bound_profile_observable_over_dbus() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    // The Config store: two Profiles bound to two apps, each with a
    // distinguishable DPI the fake Device can show.
    let cfg_root = tmp_dir("focus-cfg");
    {
        let manager = hidra_core::profiles::ProfileManager::open(&cfg_root);
        manager.create("Gaming").unwrap();
        manager.create("Work").unwrap();
        {
            let mut global = manager.store().load_global().unwrap();
            global.bindings.push(hidra_core::config::Binding {
                profile_id: "gaming".into(),
                app_ids: vec!["steam".into()],
            });
            global.bindings.push(hidra_core::config::Binding {
                profile_id: "work".into(),
                app_ids: vec!["firefox".into()],
            });
            manager.store().save_global(&global).unwrap();
        }
        let mut p = manager.store().load_profile("gaming").unwrap();
        p.g502_x.dpi = 8000;
        manager.store().save_profile(&p).unwrap();
        let mut p = manager.store().load_profile("work").unwrap();
        p.g502_x.dpi = 1600;
        manager.store().save_profile(&p).unwrap();
    }

    // The focus seam: the in-memory provider (the extension's stand-in) and
    // the shared state the D-Bus API reports.
    let focus = Arc::new(hidra_core::focus::MemoryFocusProvider::new(None));
    let shared: hidra_core::focus::SharedFocusState =
        Arc::new(hidra_core::focus::FocusState::default());

    // The activation side: a runtime over fake Devices (the push surface).
    // The fake holds the G502 X's DPI at 2400 (the dump value) — every
    // switch must move it to the bound Profile's value. The runtime shares
    // the CoreApi's Config store root, and the push it performs is observed
    // through the fake Device (the re-read) and through the active Profile
    // the D-Bus API reports.
    let g502 = hidra_core::device::FakeDevice::g502x();
    let runtime = Arc::new(std::sync::Mutex::new(
        hidra_core::profiles::ActivationRuntime::new(&cfg_root, vec![Box::new(g502)]),
    ));

    // The daemon's wiring, in the shape the real focus task runs it: the
    // app-switch loop over the FocusProvider seam, each change resolving the
    // Binding and pushing through the runtime, and recording the focused id
    // into the shared state the D-Bus API reads. The runtime's manager and
    // the CoreApi share the same Config store root, so `set_active` inside
    // `activate_on_focus` is what the D-Bus API reads back.
    let rt_for_task = Arc::clone(&runtime);
    let shared_for_task = Arc::clone(&shared);
    let provider_for_loop = Arc::clone(&focus);
    let focus_task = tokio::spawn(async move {
        hidra_core::focus::run_app_switch_loop(&provider_for_loop, move |id| {
            // The daemon's per-change wiring: record + resolve + push.
            shared_for_task.set(id.clone());
            let mut rt = rt_for_task.lock().unwrap();
            rt.activate_on_focus(id.as_deref());
        })
        .await;
    });

    // Server: serve the Core API on the private bus, with the shared focus
    // state and the per-app state the extension probe would set.
    let server_addr = bus.address.clone();
    let cfg_for_server = cfg_root.clone();
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::with_focus_state(&cfg_for_server, Arc::clone(&shared));
        api.set_per_app_state(hidra_core::focus::PerAppState::Active);
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    // Client: the REAL UI proxy against the Core.
    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");
    let proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");

    // Wait for the focus task to subscribe (the daemon subscribes before
    // acting — the same ordering the test asserts on the fake).
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Focus app X (steam) → the Gaming Profile activates, DPI 8000.
    focus.set_focused(Some("steam".into()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        proxy.get_active_profile().await.expect("GetActiveProfile"),
        "gaming",
        "focus app X → Profile X active (observable via the D-Bus API)"
    );
    assert_eq!(
        proxy.get_focused_app().await.expect("GetFocusedApp"),
        "steam"
    );
    assert_device_dpi(&runtime, 8000);

    // Focus app Y (firefox) → the Work Profile activates, DPI 1600.
    focus.set_focused(Some("firefox".into()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        proxy.get_active_profile().await.expect("GetActiveProfile"),
        "work",
        "focus app Y → Profile Y"
    );
    assert_device_dpi(&runtime, 1600);

    // Focus an unbound app → the Default Profile (no match → Default).
    focus.set_focused(Some("gedit".into()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        proxy.get_active_profile().await.expect("GetActiveProfile"),
        "default"
    );
    assert_device_dpi(&runtime, 850);

    // The per-app state the UI reads: live (the extension is "reachable").
    let (live, hint) = proxy.get_per_app_state().await.expect("GetPerAppState");
    assert!(live, "per-app switching is live");
    assert!(hint.is_empty());

    focus.close();
    drop(proxy);
    drop(client);
    server.abort();
    focus_task.abort();
    let _ = std::fs::remove_dir_all(&cfg_root);
}

/// The full method surface the `hidra_ui::Hidra1` proxy declares (the
/// contract): zbus maps each snake_case proxy method to the CamelCase wire
/// name, so this is the exact list every served interface must expose.
/// Pinned here so the surface can never drift between the proxy and the
/// server without this test failing.
const EXPECTED_PROXY_METHODS: &[&str] = &[
    "ListProfiles",
    "GetActiveProfile",
    "GetPerAppState",
    "GetFocusedApp",
    "ListDevices",
    "GetConflicts",
    "GetBindings",
    "GetG502State",
    "GetOnboardState",
    "GetG915State",
    "GetProxState",
    "GetSystemState",
    "GetWriteHistory",
    "CreateProfile",
    "RenameProfile",
    "DuplicateProfile",
    "DeleteProfile",
    "SetActiveProfile",
    "SetProfileBindings",
    "SetDpi",
    "SetPollingRate",
    "SetHiresWheel",
    "SetButtonMapping",
    "ClearButtonMapping",
    "SetStandardMapping",
    "ClearStandardMapping",
    "AddMacro",
    "DeleteMacro",
    "SetMacroSteps",
    "SetG915Brightness",
    "SetG915PollingRate",
    "SetG915GkeyMapping",
    "ClearG915GkeyMapping",
    "SetG915KeyMapping",
    "ClearG915KeyMapping",
    "SetProxEq",
    "SetProxSidetone",
    "FixUdevRule",
    "FixExtension",
    "SetLinger",
    "Quit",
];

/// The regression gate for the D-Bus surface (found on the host: the UI
/// showed "Core unreachable: UnknownMethod 'ListDevices'"): zbus's
/// `#[interface]` macro only exposes **public** methods, so a private
/// `async fn` inside `impl CoreApi` silently vanishes from the served
/// introspection XML while the proxy still calls it. Introspect the served
/// object over a real bus and assert **every** method the `Hidra1` proxy
/// expects is present — the wire-level proof that the surface cannot drift.
#[tokio::test]
async fn the_served_surface_exposes_every_method_the_ui_proxy_expects() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    // Server: the real Core API on the private bus (same path as the other
    // tests here — `serve` claims the name before returning).
    let server_addr = bus.address.clone();
    let cfg_root = tmp_dir("surface-cfg");
    let cfg_for_server = cfg_root.clone();
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::new(&cfg_for_server);
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    // Client: introspect the served object directly (the well-known name is
    // the destination; the path is the one the interface is served at).
    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");
    // Wait for the server task to claim the bus name (the `Type=dbus`
    // contract — `serve` returns only once the name is owned; the introspect
    // below must not race that).
    let fdo = DBusProxy::new(&client).await.expect("fdo proxy");
    let make_name = || zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if fdo.name_has_owner(make_name()).await.unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fdo.name_has_owner(make_name()).await.unwrap(),
        "Core did not claim {BUS_NAME}"
    );

    let proxy = zbus::fdo::IntrospectableProxy::builder(&client)
        .destination(BUS_NAME)
        .path(hidra_core::db::OBJECT_PATH)
        .build()
        .await
        .expect("introspect proxy");
    let xml = proxy
        .introspect()
        .await
        .expect("Introspect on the served object");

    for expected in EXPECTED_PROXY_METHODS {
        // zbus introspects methods with an XML `<method name="...">` node;
        // substring match on the exact attribute form is robust against
        // ordering/attribute formatting differences in the generated XML.
        let needle = format!(r#"name="{expected}""#);
        assert!(
            xml.contains(&needle),
            "the served interface is missing method {expected} — every method \
             of the #[interface] impl must be `pub` (zbus only exposes public \
             methods); introspection XML:\n{xml}"
        );
    }

    // And the signals ride along (the UI subscribes to both).
    for signal in ["ActiveProfileChanged", "DevicesChanged"] {
        assert!(
            xml.contains(&format!(r#"name="{signal}""#)),
            "the served interface is missing signal {signal}"
        );
    }

    // Cross-check through the generated proxy itself: the wire names the
    // proxy actually calls resolve on the server (the UnknownMethod path the
    // host saw is gone for the whole surface, not just the read side).
    let core_proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");
    // Read side: plain calls succeed (each returns its zero value on a fresh
    // store — a success here proves the method is wired, not just named).
    assert!(
        !core_proxy
            .list_profiles()
            .await
            .expect("ListProfiles")
            .is_empty()
    );
    core_proxy
        .get_active_profile()
        .await
        .expect("GetActiveProfile");
    core_proxy
        .get_per_app_state()
        .await
        .expect("GetPerAppState");
    core_proxy.get_focused_app().await.expect("GetFocusedApp");
    core_proxy.list_devices().await.expect("ListDevices");
    core_proxy.get_conflicts().await.expect("GetConflicts");
    core_proxy.get_bindings().await.expect("GetBindings");
    core_proxy.get_g502_state().await.expect("GetG502State");
    core_proxy
        .get_onboard_state()
        .await
        .expect("GetOnboardState");
    core_proxy.get_g915_state().await.expect("GetG915State");
    core_proxy.get_prox_state().await.expect("GetProxState");
    // The System tab + wizard's reads (ticket #22): the checklist state +
    // the write history (empty on a fresh store — the call succeeding
    // proves the methods are wired).
    core_proxy
        .get_system_state()
        .await
        .expect("GetSystemState");
    core_proxy
        .get_write_history()
        .await
        .expect("GetWriteHistory");
    // Edit side: exercise one lifecycle call (CreateProfile) and one G502 X
    // edit (SetDpi) so both edit families are proven over the wire too; the
    // rest are asserted by name in the introspection above.
    core_proxy
        .create_profile("Surface")
        .await
        .expect("CreateProfile");
    // SetDpi on a store with no Devices wired: the push is a no-op (nothing
    // to push to) — the call succeeding proves the edit method is wired.
    core_proxy.set_dpi(3200).await.expect("SetDpi");
    // Last: Quit — the one method whose effect is observable (the exit is
    // the daemon's contract; here only the successful call is checked).
    core_proxy.quit().await.expect("Quit");

    drop(core_proxy);
    drop(client);
    server.abort();
    let _ = std::fs::remove_dir_all(&cfg_root);
}

/// The System tab + wizard's D-Bus surface (ticket #22, issue #22): the
/// checklist state (`GetSystemState`) round-trips over the wire with its
/// exact fix commands, and a device-facing push over the wire lands in the
/// write history (`GetWriteHistory` — device, feature, result, time). The
/// Core serves its real API on a private bus wired over `FakeDevice`s through
/// the shared `ActivationRuntime` — the same seam the daemon's edit side
/// pushes through (ADR-0004).
#[tokio::test]
async fn system_tab_state_and_write_history_round_trip_over_dbus() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    let cfg_root = tmp_dir("system-cfg");
    let runtime = Arc::new(std::sync::Mutex::new(
        hidra_core::profiles::ActivationRuntime::new(
            &cfg_root,
            vec![Box::new(hidra_core::device::FakeDevice::g502x())],
        ),
    ));

    let server_addr = bus.address.clone();
    let cfg_for_server = cfg_root.clone();
    let runtime_for_server = Arc::clone(&runtime);
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::new(&cfg_for_server).with_runtime(runtime_for_server);
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");
    let fdo = DBusProxy::new(&client).await.expect("fdo proxy");
    let make_name = || zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if fdo.name_has_owner(make_name()).await.unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fdo.name_has_owner(make_name()).await.unwrap(),
        "Core did not claim {BUS_NAME}"
    );
    let proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");

    // ---- The checklist state round-trips with its exact fix commands.
    let state = proxy.get_system_state().await.expect("GetSystemState");
    assert_eq!(state.extension_version, hidra_ext::EXTENSION_VERSION);
    // The conflict badge follows the process table (no manager in CI).
    assert!(!state.conflict, "no competing manager runs in CI");
    // The linger fix is the exact ADR-0006 command (or empty when already
    // enabled — the host's state must not decide the test).
    if state.linger {
        assert!(state.linger_fix.is_empty());
    } else {
        assert!(
            state.linger_fix.starts_with("loginctl enable-linger"),
            "the linger fix is the exact command: {}",
            state.linger_fix
        );
    }
    // The udev fix carries the single sudo (or is empty when installed).
    if !state.udev_rule {
        assert!(state.udev_fix.contains("sudo install"));
        assert!(state.udev_fix.contains("udevadm"));
    } else {
        assert!(state.udev_fix.is_empty());
    }

    // ---- The write history: a device-facing push over the wire lands in
    // the history (device, feature, result, time).
    let before = proxy.get_write_history().await.expect("GetWriteHistory");
    proxy.set_dpi(3200).await.expect("SetDpi");
    let after = proxy.get_write_history().await.expect("GetWriteHistory");
    assert!(
        after.len() > before.len(),
        "the push landed in the write history: {} → {}",
        before.len(),
        after.len()
    );
    let entry = after
        .iter()
        .find(|e| e.feature == 0x2201)
        .expect("the DPI write is recorded");
    assert_eq!(entry.kind, "G502 X");
    assert_eq!(entry.result, "ok");
    assert!(entry.at_ms > 0, "the history entry carries a time");

    // ---- An offline Device's push fails: the failure lands in the history
    // (never dropped silently — ADR-0004) and surfaces as the D-Bus error
    // the UI's toast reads.
    {
        let mut rt = runtime.lock().unwrap();
        let g502 = rt
            .devices_mut()
            .iter_mut()
            .find(|d| d.kind() == hidra_core::device::DeviceKind::G502X)
            .unwrap();
        hidra_core::device::Device::set_online(g502.as_mut(), false);
    }
    let err = proxy
        .set_dpi(1600)
        .await
        .expect_err("the offline push fails");
    assert!(
        err.to_string().contains("push did not reach the device"),
        "the offline failure surfaces as a Device error: {err}"
    );
    let after = proxy.get_write_history().await.expect("GetWriteHistory");
    assert!(
        after.iter().any(|e| e.result.starts_with("failed")),
        "the failed push is recorded, never dropped silently: {after:?}"
    );

    drop(proxy);
    drop(client);
    server.abort();
    let _ = std::fs::remove_dir_all(&cfg_root);
}

/// End-to-end G915 + PRO X tabs (ticket #21, issue #21 acceptance): every
/// device-facing edit the tabs perform over the wire **lands on the Device**
/// (re-read of the fakes' cells), the G-key binding rides the standing re-arm
/// (the divert write lands on the fake — the re-enumeration guarantee, T6),
/// the read-only panels report the fixture's state, and an **offline Device**
/// turns a device-facing edit into an error (the UI's toast path — the edit
/// persists, the push fails). The Core serves its real D-Bus API on a private
/// bus wired over `FakeDevice`s through the shared `ActivationRuntime` — the
/// same seam the daemon's edit-side methods push through (ADR-0004).
#[tokio::test]
async fn g915_and_prox_tab_edits_reach_the_device_over_dbus() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    // The Config store + the runtime over a G915 and a PRO X fake (the push
    // surface; the fixtures hold brightness 50 / rate 1 ms / EQ flat /
    // sidetone 0, and the G915's on-board mode cell).
    let cfg_root = tmp_dir("g915prox-cfg");
    let runtime = Arc::new(std::sync::Mutex::new(
        hidra_core::profiles::ActivationRuntime::new(
            &cfg_root,
            vec![
                Box::new(hidra_core::device::FakeDevice::g915()),
                Box::new(hidra_core::device::FakeDevice::pro_x()),
            ],
        ),
    ));

    // Server: the Core API wired through the runtime, served on the private
    // bus (`serve` claims the name before returning).
    let server_addr = bus.address.clone();
    let cfg_for_server = cfg_root.clone();
    let runtime_for_server = Arc::clone(&runtime);
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::new(&cfg_for_server).with_runtime(runtime_for_server);
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    // Client: the REAL UI proxy against the Core.
    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");
    let fdo = DBusProxy::new(&client).await.expect("fdo proxy");
    let make_name = || zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if fdo.name_has_owner(make_name()).await.unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fdo.name_has_owner(make_name()).await.unwrap(),
        "Core did not claim {BUS_NAME}"
    );
    let proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");

    // ---- G915 tab: the read side over the wire (Default Profile seeded:
    // brightness 50 / rate 1 ms / empty tables; the host info degrades to
    // (0, 0) with no runtime Device of that kind read — the fixture's cell
    // map has no host-info cell, so the read is "(0, 0)").
    let g915 = proxy.get_g915_state().await.expect("GetG915State");
    assert_eq!(
        g915.brightness, 50,
        "the stored brightness reads over the wire"
    );
    assert_eq!(g915.report_rate_ms, 1);
    assert!(g915.gkeys.is_empty());
    assert!(g915.keys.is_empty());
    assert_eq!(g915.host_count, 0, "the host info degrades without a read");
    assert_eq!(g915.current_host, 0);

    // ---- G915 device-facing edits: brightness + polling rate land on the
    // fake's cells (the re-read), and the read side echoes them back.
    proxy
        .set_g915_brightness(80)
        .await
        .expect("SetG915Brightness");
    let brightness = fake_cell(&runtime, hidra_core::device::DeviceKind::G915, 0x8040, 0x01);
    assert_eq!(brightness, vec![80], "the brightness write landed");

    proxy
        .set_g915_polling_rate(2)
        .await
        .expect("SetG915PollingRate");
    let rate = fake_cell(&runtime, hidra_core::device::DeviceKind::G915, 0x8060, 0x00);
    assert_eq!(rate, vec![0x02], "the polling-rate write landed");

    let g915 = proxy.get_g915_state().await.expect("GetG915State");
    assert_eq!(g915.brightness, 80);
    assert_eq!(g915.report_rate_ms, 2);

    // ---- G915 G-key binding: persists + rides the standing re-arm (the
    // divert write lands on the fake — the re-enumeration guarantee, T6).
    proxy
        .set_g915_gkey_mapping(1, "key", "A")
        .await
        .expect("SetG915GkeyMapping");
    let divert = fake_cell(&runtime, hidra_core::device::DeviceKind::G915, 0x8010, 0x20);
    assert_eq!(
        divert,
        vec![0x01],
        "the G-key binding re-armed the divert (0x8010 fn 0x20 = 1) — \
         the remap survives re-enumeration (T6 guarantee)"
    );
    let g915 = proxy.get_g915_state().await.expect("GetG915State");
    assert_eq!(g915.gkeys.len(), 1);
    assert_eq!(g915.gkeys[0].input, 1, "G1 = stable index 1");
    assert_eq!(g915.gkeys[0].kind, "key");
    assert_eq!(g915.gkeys[0].arg, "30", "the key name parsed to its code");
    // Clearing the binding removes it (the next re-arm pushes nothing).
    proxy
        .clear_g915_gkey_mapping(1)
        .await
        .expect("ClearG915GkeyMapping");
    let g915 = proxy.get_g915_state().await.expect("GetG915State");
    assert!(g915.gkeys.is_empty());

    // ---- G915 standard-key mapping: host-side, persists only (no push).
    proxy
        .set_g915_key_mapping(30, "key", "48")
        .await
        .expect("SetG915KeyMapping");
    let g915 = proxy.get_g915_state().await.expect("GetG915State");
    assert_eq!(g915.keys.len(), 1);
    assert_eq!(g915.keys[0].input, 30);
    assert_eq!(g915.keys[0].kind, "key");
    assert_eq!(g915.keys[0].arg, "48");
    proxy
        .clear_g915_key_mapping(30)
        .await
        .expect("ClearG915KeyMapping");
    assert!(
        proxy
            .get_g915_state()
            .await
            .expect("GetG915State")
            .keys
            .is_empty()
    );

    // ---- PRO X tab: the read side (Default Profile seeded: flat EQ,
    // sidetone 0).
    let prox = proxy.get_prox_state().await.expect("GetProxState");
    assert_eq!(prox.eq, vec![0; 10], "the flat EQ reads over the wire");
    assert_eq!(prox.sidetone, 0);

    // ---- PRO X device-facing edits: the EQ gains + the sidetone land on
    // the fake's cells (the re-read), and the read side echoes them back.
    let gains: Vec<i8> = vec![3, -2, 0, 1, -1, 0, 2, -3, 0, 1];
    proxy.set_prox_eq(gains.clone()).await.expect("SetProxEq");
    let eq = fake_cell(&runtime, hidra_core::device::DeviceKind::ProX, 0x8310, 0x00);
    assert_eq!(
        eq,
        gains
            .iter()
            .map(|g| g.to_le_bytes()[0])
            .collect::<Vec<u8>>(),
        "the EQ gains write landed (signed i8, bit-identical on the wire)"
    );

    proxy.set_prox_sidetone(40).await.expect("SetProxSidetone");
    let sidetone = fake_cell(&runtime, hidra_core::device::DeviceKind::ProX, 0x8300, 0x00);
    assert_eq!(sidetone, vec![40], "the sidetone write landed");

    let prox = proxy.get_prox_state().await.expect("GetProxState");
    assert_eq!(prox.eq, gains);
    assert_eq!(prox.sidetone, 40);

    // ---- Offline: a device-facing edit's push fails — the error comes back
    // (the UI's toast path) while the edit itself persisted.
    offline(&runtime, hidra_core::device::DeviceKind::ProX);
    let err = proxy
        .set_prox_sidetone(60)
        .await
        .expect_err("the push failed (offline)");
    assert!(
        err.to_string().contains("push did not reach the device"),
        "the offline failure surfaces as a Device error: {err}"
    );
    let prox = proxy.get_prox_state().await.expect("GetProxState");
    assert_eq!(
        prox.sidetone, 60,
        "the edit persisted despite the failed push"
    );

    drop(proxy);
    drop(client);
    server.abort();
    let _ = std::fs::remove_dir_all(&cfg_root);
}

/// The host-side capture reload over the wire (ticket #54, the host E2E
/// defect): a `SetStandardMapping` / `ClearStandardMapping` edit driven over
/// a **real bus** reloads the Core's running capture session — the session's
/// Mapping engine decides with the new table on the next event, no restart.
/// The session is built from engine slots (the reload half; the evdev grab +
/// uinput pump are hardware-only, driven by the host E2E), and the observable
/// is the engine's decision on a simulated captured event — the same
/// in-memory seam the unit tests use.
#[tokio::test]
async fn standard_mapping_edit_reloads_the_capture_session_over_dbus() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    let cfg_root = tmp_dir("capture-cfg");
    // The reloadable session over one pointer-slot engine (the observable).
    let pointer_engine = Arc::new(hidra_core::capture::mapping::MappingEngine::new());
    let session = hidra_core::capture::daemon::DaemonCapture::with_slots(vec![(
        Arc::clone(&pointer_engine),
        false,
    )]);
    let capture = Arc::new(std::sync::Mutex::new(Some(session)));
    let capture_for_server = Arc::clone(&capture);

    let server_addr = bus.address.clone();
    let cfg_for_server = cfg_root.clone();
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::new(&cfg_for_server)
            .with_capture(Arc::clone(&capture_for_server));
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");
    let fdo = DBusProxy::new(&client).await.expect("fdo proxy");
    let make_name = || zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if fdo.name_has_owner(make_name()).await.unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(fdo.name_has_owner(make_name()).await.unwrap());
    let proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");

    // A simulated captured event: the Forward button (276) press. No
    // mapping yet → it passes through untouched.
    let forward_press = evdev::InputEvent::new(evdev::EventType::KEY.0, 276, 1);
    assert_eq!(
        pointer_engine.on_event(&forward_press),
        hidra_core::capture::mapping::EventDecision::Pass(forward_press),
        "no mapping: the Forward button passes through"
    );

    // The edit over the wire (the UI's toast path): persisted AND the
    // running capture session reloaded — the next event already decides
    // with the new table (Forward 276 → Right click 273), in real time.
    proxy
        .set_standard_mapping(276, "click", "273")
        .await
        .expect("SetStandardMapping");
    assert_eq!(
        pointer_engine.on_event(&forward_press),
        hidra_core::capture::mapping::EventDecision::Inject(vec![
            evdev::InputEvent::new(evdev::EventType::KEY.0, 273, 1)
        ]),
        "the edit reloaded the running capture session over the wire (ticket #54)"
    );

    // The clear over the wire: the button reports normally again, in real
    // time — no restart.
    proxy
        .clear_standard_mapping(276)
        .await
        .expect("ClearStandardMapping");
    assert_eq!(
        pointer_engine.on_event(&forward_press),
        hidra_core::capture::mapping::EventDecision::Pass(forward_press),
        "the clear reloaded the running capture session over the wire"
    );

    drop(proxy);
    drop(client);
    server.abort();
    let _ = std::fs::remove_dir_all(&cfg_root);
}

/// Read the G502 X's DPI back through the runtime's Device (the re-read of a
/// pushed value — the observable the acceptance criterion names).
fn assert_device_dpi(
    runtime: &Arc<std::sync::Mutex<hidra_core::profiles::ActivationRuntime>>,
    expected: u16,
) {
    let mut rt = runtime.lock().unwrap();
    let g502 = rt
        .devices_mut()
        .iter_mut()
        .find(|d| d.kind() == hidra_core::device::DeviceKind::G502X)
        .expect("the G502 X fake is present");
    let bytes = g502
        .read(0x2201, 0x00)
        .expect("the DPI cell reads on the live fake");
    assert_eq!(
        u16::from_le_bytes([bytes[0], bytes[1]]),
        expected,
        "the pushed DPI landed on the Device"
    );
}

/// End-to-end G502 X tab (ticket #20, issue #20 acceptance): every edit the
/// tab performs over the wire **lands on the Device** (re-read of the fake's
/// cells), the **read-only on-board panel** reports the fixture's mode +
/// profile list, and an **offline Device** turns a device-facing edit into an
/// error (the UI's toast path — the edit persists, the push fails). The Core
/// serves its real D-Bus API on a private bus wired over `FakeDevice`s
/// through the shared `ActivationRuntime` — the same seam the daemon's
/// edit-side methods push through (ADR-0004).
#[tokio::test]
async fn g502x_tab_edits_reach_the_device_over_dbus() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("SKIP: dbus-daemon not available");
        return;
    };

    // The Config store + the runtime over one G502 X fake (the push surface;
    // the fixture holds DPI 2400 / rate 1 ms / hires on / On-Board mode).
    let cfg_root = tmp_dir("g502-cfg");
    let runtime = Arc::new(std::sync::Mutex::new(
        hidra_core::profiles::ActivationRuntime::new(
            &cfg_root,
            vec![Box::new(hidra_core::device::FakeDevice::g502x())],
        ),
    ));

    // Server: the Core API wired through the runtime, served on the private
    // bus (`serve` claims the name before returning).
    let server_addr = bus.address.clone();
    let cfg_for_server = cfg_root.clone();
    let runtime_for_server = Arc::clone(&runtime);
    let server = tokio::spawn(async move {
        let api = hidra_core::db::CoreApi::new(&cfg_for_server).with_runtime(runtime_for_server);
        let conn = hidra_core::db::serve(api, Some(&server_addr))
            .await
            .expect("serve claims the bus name");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(conn);
    });

    // Client: the REAL UI proxy against the Core.
    let client = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .expect("client connection");
    // Wait for the server task to claim the bus name (the `Type=dbus`
    // contract — `serve` returns only once the name is owned; the first
    // method call below must not race that).
    let fdo = DBusProxy::new(&client).await.expect("fdo proxy");
    let make_name = || zbus::names::BusName::try_from(BUS_NAME).unwrap();
    for _ in 0..100 {
        if fdo.name_has_owner(make_name()).await.unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fdo.name_has_owner(make_name()).await.unwrap(),
        "Core did not claim {BUS_NAME}"
    );
    let proxy = hidra_ui::Hidra1Proxy::new(&client)
        .await
        .expect("Hidra1 proxy");

    // The read side over the wire: the tab's state (Default Profile seeded:
    // DPI 850 / 1 ms / hires off / empty tables) + the on-board panel
    // (fixture: On-Board mode, two named profiles).
    let g502 = proxy.get_g502_state().await.expect("GetG502State");
    assert_eq!(g502.dpi, 850, "the stored DPI reads over the wire");
    assert_eq!(g502.report_rate_ms, 1);
    assert!(!g502.hires_wheel);
    assert!(g502.macros.is_empty());
    let onboard = proxy.get_onboard_state().await.expect("GetOnboardState");
    assert_eq!(onboard.mode, "onboard", "the mode cell decodes to On-Board");
    assert_eq!(onboard.profiles.len(), 2);
    assert_eq!(onboard.profiles[0].name, "Onboard-Default");
    assert!(onboard.profiles[0].active);
    assert_eq!(onboard.profiles[1].name, "Onboard-FPS");
    assert!(!onboard.profiles[1].active);

    // The device-facing edits: each persists through the Config store and
    // pushes immediately — the fake's cells carry the re-read.
    proxy.set_dpi(3200).await.expect("SetDpi");
    assert_device_dpi(&runtime, 3200);

    proxy.set_polling_rate(2).await.expect("SetPollingRate");
    let rate = fake_cell(
        &runtime,
        hidra_core::device::DeviceKind::G502X,
        0x8060,
        0x00,
    );
    assert_eq!(rate, vec![0x02], "the polling-rate write landed");

    proxy.set_hires_wheel(true).await.expect("SetHiresWheel");
    let mode = fake_cell(
        &runtime,
        hidra_core::device::DeviceKind::G502X,
        0x2121,
        0x01,
    );
    assert_eq!(
        mode,
        vec![0x82, 0x00],
        "the HiRes wheel write landed (extension flag preserved, resolution bit set)"
    );

    // The read side confirms the edits round-tripped through the store.
    let g502 = proxy.get_g502_state().await.expect("GetG502State");
    assert_eq!(g502.dpi, 3200);
    assert_eq!(g502.report_rate_ms, 2);
    assert!(g502.hires_wheel);

    // The firmware-button binding rides the standing re-arm (binding-gated):
    // the spy mapping write lands on the fake, and the read side echoes the
    // binding back.
    proxy
        .set_button_mapping(1, "key", "A")
        .await
        .expect("SetButtonMapping");
    let g502 = proxy.get_g502_state().await.expect("GetG502State");
    assert_eq!(g502.firmware.len(), 1);
    assert_eq!(g502.firmware[0].input, 1);
    assert_eq!(g502.firmware[0].kind, "key");
    assert_eq!(g502.firmware[0].arg, "30");

    // The host-side edits persist only (no push): the standard table and the
    // Macro round-trip through the store.
    proxy
        .set_standard_mapping(275, "key", "B")
        .await
        .expect("SetStandardMapping");
    let g502 = proxy.get_g502_state().await.expect("GetG502State");
    assert_eq!(g502.standard.len(), 1);
    assert_eq!(g502.standard[0].input, 275);
    assert_eq!(g502.standard[0].arg, "48");

    let macro_id = proxy.add_macro("Copy Paste").await.expect("AddMacro");
    assert_eq!(macro_id, "copy-paste");
    proxy
        .set_macro_steps(
            &macro_id,
            vec![
                hidra_ui::MacroStep {
                    kind: "press".into(),
                    code: 46,
                    delay_ms: 0,
                },
                hidra_ui::MacroStep {
                    kind: "release".into(),
                    code: 46,
                    delay_ms: 80,
                },
            ],
        )
        .await
        .expect("SetMacroSteps");
    let g502 = proxy.get_g502_state().await.expect("GetG502State");
    assert_eq!(g502.macros.len(), 1);
    assert_eq!(g502.macros[0].id, "copy-paste");
    assert_eq!(g502.macros[0].steps.len(), 2);
    assert_eq!(g502.macros[0].steps[0].kind, "press");
    assert_eq!(g502.macros[0].steps[1].delay_ms, 80);

    // Offline: a device-facing edit's push fails — the error comes back
    // (the UI's toast path) while the edit itself persisted.
    offline(&runtime, hidra_core::device::DeviceKind::G502X);
    let err = proxy
        .set_dpi(1600)
        .await
        .expect_err("the push failed (offline)");
    assert!(
        err.to_string().contains("push did not reach the device"),
        "the offline failure surfaces as a Device error: {err}"
    );
    let g502 = proxy.get_g502_state().await.expect("GetG502State");
    assert_eq!(g502.dpi, 1600, "the edit persisted despite the failed push");

    drop(proxy);
    drop(client);
    server.abort();
    let _ = std::fs::remove_dir_all(&cfg_root);
}

/// Read one cell of the runtime's fake of one Device kind (the re-read of a
/// pushed write — same observable shape as [`assert_device_dpi`], for the
/// other feature cells and the other Device kinds).
fn fake_cell(
    runtime: &Arc<std::sync::Mutex<hidra_core::profiles::ActivationRuntime>>,
    kind: hidra_core::device::DeviceKind,
    feature: u16,
    register: u8,
) -> Vec<u8> {
    let mut rt = runtime.lock().unwrap();
    let device = rt
        .devices_mut()
        .iter_mut()
        .find(|d| d.kind() == kind)
        .unwrap_or_else(|| panic!("the {kind:?} fake is present"));
    device
        .read(feature, register)
        .unwrap_or_else(|e| panic!("the cell ({feature:#06x}, {register:#04x}) reads: {e}"))
}

/// Take the runtime's fake of one Device kind offline (the hot-unplug /
/// asleep path).
fn offline(
    runtime: &Arc<std::sync::Mutex<hidra_core::profiles::ActivationRuntime>>,
    kind: hidra_core::device::DeviceKind,
) {
    let mut rt = runtime.lock().unwrap();
    let device = rt
        .devices_mut()
        .iter_mut()
        .find(|d| d.kind() == kind)
        .unwrap_or_else(|| panic!("the {kind:?} fake is present"));
    hidra_core::device::Device::set_online(device.as_mut(), false);
}
