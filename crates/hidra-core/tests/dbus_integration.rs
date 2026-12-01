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
use std::time::Duration;

use zbus::fdo::DBusProxy;

const BUS_NAME: &str = "net.netauratech.hidra1";

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("hidra-dbtest-{tag}-{}", std::process::id()));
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
    assert_eq!(
        profiles.len(),
        1,
        "expected the seeded Default Profile"
    );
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
