//! `hidra-core` — the headless Core daemon (systemd user service).
//!
//! Subcommands:
//! - `run` (default) — serve the D-Bus API, answer the systemd watchdog, run
//!   until signalled. This is what the `hidra-core.service` unit executes.
//! - `client <method>` — a tiny D-Bus client (the smoke path the README/CI
//!   smoke test use): `list-profiles` or `active-profile`.
//!
//! Run it from a normal shell (no systemd) for a quick check:
//! ```sh
//! cargo run -p hidra-core                      # serve on the session bus
//! cargo run -p hidra-core -- client list-profiles
//! ```

use std::path::PathBuf;

use hidra_core::config::default_root;
use hidra_core::db::{self, CoreApi};
use zbus::proxy;

/// The D-Bus coordinates the Core serves (re-used by the `client` subcommand;
/// defined in `hidra_core::db` so the server and these constants can't drift).
const BUS_NAME: &str = hidra_core::db::BUS_NAME;
const OBJECT_PATH: &str = hidra_core::db::OBJECT_PATH;
const INTERFACE: &str = hidra_core::db::INTERFACE;

/// A Profile as the Core returns it to a client. Mirrors `db::ProfileInfo` and
/// `hidra_ui::ProfileInfo`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::zvariant::Type,
)]
struct ProfileInfo {
    id: String,
    name: String,
    is_default: bool,
    is_active: bool,
}

/// Client-side proxy for the Core's D-Bus API (the smoke path). The literals
/// mirror `hidra_core::db::{BUS_NAME,OBJECT_PATH,INTERFACE}` (the drift check
/// lives in the tests); `zbus::proxy` needs them as literals.
#[proxy(
    interface = "net.netauratech.hidra1",
    default_service = "net.netauratech.hidra1",
    default_path = "/net/netauratech/hidra1",
)]
trait Hidra1Client {
    fn list_profiles(&self) -> zbus::Result<Vec<ProfileInfo>>;
    fn get_active_profile(&self) -> zbus::Result<String>;
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("client") => {
            client(args.get(1).map(String::as_str).unwrap_or("list-profiles")).await
        }
        Some("run") | None => run().await,
        Some(other) => anyhow::bail!(
            "unknown subcommand {other:?} (use `run` or `client <list-profiles|active-profile>`)"
        ),
    }
}

/// The D-Bus address to use: `$DBUS_ADDRESS` when set (CI smoke / a private
/// bus), otherwise the session bus.
fn address_opt() -> Option<String> {
    std::env::var("DBUS_ADDRESS").ok()
}

async fn run() -> anyhow::Result<()> {
    let root = std::env::var("HIDRA_CONFIG_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_root());
    let root_display = root.display().to_string();
    let api = CoreApi::new(root);

    // Claim `BUS_NAME` and serve the interface. Under `Type=dbus` this does
    // not return until the name is owned — the unit's "started" point.
    let conn = db::serve(api, address_opt().as_deref()).await?;
    hidra_core::watchdog::notify_ready();
    eprintln!(
        "hidra-core: serving {INTERFACE} at {OBJECT_PATH} on bus name {BUS_NAME} (config root {root_display})",
    );

    // Keep the process alive and, under systemd, answer the watchdog.
    hidra_core::watchdog::watchdog_loop().await;

    eprintln!("hidra-core: shutting down");
    drop(conn);
    Ok(())
}

async fn client(method: &str) -> anyhow::Result<()> {
    let builder = match address_opt().as_deref() {
        Some(addr) => zbus::connection::Builder::address(addr),
        None => zbus::connection::Builder::session(),
    };
    let conn = builder.build().await?;
    let proxy = Hidra1ClientProxy::new(&conn).await?;
    match method {
        "list-profiles" => {
            let profiles = proxy.list_profiles().await?;
            println!("{}", serde_json::to_string_pretty(&profiles)?);
        }
        "active-profile" => {
            println!("{}", proxy.get_active_profile().await?);
        }
        other => anyhow::bail!("unknown client method {other:?}"),
    }
    Ok(())
}
