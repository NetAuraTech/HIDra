//! `hidra-core` — the headless Core daemon (systemd user service).
//!
//! Subcommands:
//! - `run` (default) — serve the D-Bus API, answer the systemd watchdog, run
//!   until signalled. This is what the `hidra-core.service` unit executes.
//! - `client <method>` — a tiny D-Bus client (the smoke path the README/CI
//!   smoke test use): `list-profiles` or `active-profile`.
//! - `devices` — the Detection & Channel engine (T3): enumerate the Logitech
//!   Devices, resolve each one's live Channel, print serial / firmware /
//!   battery / receiver.
//! - `set-dpi <n>` — write the G502 X's DPI on its live Channel and read it back.
//! - `managers` — list the competing HID++ managers currently running (feeds the
//!   UI conflict badge).
//! - `profiles create <name>` — create a Profile (Config store).
//! - `profiles list` — list every Profile (default/active flags).
//! - `profiles set-default <id>` — make a Profile the Default.
//! - `profiles delete <id>` — delete a Profile (the Default cannot be deleted).
//! - `profile use <id>` — make a Profile active and **push** it to the present
//!   Devices (idempotent Activation, ticket #15).
//! - `profile set-dpi <n>` — set the active Profile's mouse DPI and push it.
//!
//! These hardware commands open real hidraw nodes and are not run in CI.
//!
//! Run it from a normal shell (no systemd) for a quick check:
//! ```sh
//! cargo run -p hidra-core                      # serve on the session bus
//! cargo run -p hidra-core -- client list-profiles
//! cargo run -p hidra-core -- devices            # T3 Detection engine (real hardware)
//! cargo run -p hidra-core -- set-dpi 2400       # T3 DPI write (real hardware)
//! cargo run -p hidra-core -- managers           # T3 competing-manager detection
//! cargo run -p hidra-core -- profiles list      # T4 Profile management
//! cargo run -p hidra-core -- profile use racing # T4 Activation (real hardware)
//! ```

use std::path::PathBuf;

use hidpp::protocol::ProtocolVersion;
use hidra_core::config::default_root;
use hidra_core::db::{self, CoreApi};
use hidra_core::detection::{self, transport};
use hidra_core::profiles::{ProfileManager, real};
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
    default_path = "/net/netauratech/hidra1"
)]
trait Hidra1Client {
    fn list_profiles(&self) -> zbus::Result<Vec<ProfileInfo>>;
    fn get_active_profile(&self) -> zbus::Result<String>;
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("client") => client(args.get(1).map(String::as_str).unwrap_or("list-profiles")).await,
        // The T3 Detection & Channel engine — real-hardware commands (not run in CI):
        Some("devices") => devices().await,
        Some("set-dpi") => set_dpi(args.get(1).map(String::as_str)).await,
        Some("managers") => managers().await,
        // T4 — Profile management + Activation (ticket #15):
        Some("profiles") => profiles(
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
        ),
        Some("profile") => {
            profile(
                args.get(1).map(String::as_str),
                args.get(2).map(String::as_str),
            )
            .await
        }
        Some("run") | None => run().await,
        Some(other) => anyhow::bail!(
            "unknown subcommand {other:?} (use `run`, `client <list-profiles|active-profile>`, `devices`, `set-dpi <n>`, `managers`, `profiles <create|list|set-default|delete>`, or `profile <use|set-dpi>`)"
        ),
    }
}

/// `hidra devices` — enumerate the Logitech Devices, resolve each one's live
/// Channel, and print its serial / firmware / battery / receiver.
async fn devices() -> anyhow::Result<()> {
    match transport::devices().await {
        Ok(reports) if reports.is_empty() => {
            println!("no Logitech Devices found");
            Ok(())
        }
        Ok(reports) => {
            for report in &reports {
                let protocol = match report.protocol {
                    Some(version) => format!("HID++ {}", protocol_version(&version)),
                    None => String::from("offline (no live Channel)"),
                };
                println!("{:<8} {}", report.kind, protocol);
                println!("  serial   : {}", report.serial);
                println!("  wpid/pid : {:#06x}", report.wpid);
                println!(
                    "  firmware : {}",
                    report.firmware.as_deref().unwrap_or("(unreadable)")
                );
                println!("  channel  : {}", report.channel_node);
                println!("  battery  : {}", report.battery);
            }
            Ok(())
        }
        Err(e) => {
            eprintln!("hidra devices: {e}");
            Err(e)
        }
    }
}

/// `hidra set-dpi <n>` — write the G502 X's DPI on its live Channel and read
/// it back (the round-trip proof).
async fn set_dpi(arg: Option<&str>) -> anyhow::Result<()> {
    let Some(arg) = arg else {
        anyhow::bail!("usage: hidra set-dpi <n>  (400..=25600)");
    };
    let n: u32 = arg
        .parse()
        .map_err(|_| anyhow::anyhow!("DPI value {arg:?} is not a number"))?;
    let n = detection::validate_dpi(n).map_err(|e| anyhow::anyhow!("{e}"))?;
    let (written, read_back) = transport::set_dpi(n).await?;
    println!("wrote    : {written}");
    println!("read back: {read_back}");
    if written == read_back {
        println!("round-trip OK ({written} -> {read_back})");
    } else {
        println!("round-trip MISMATCH (wrote {written}, read {read_back})");
    }
    Ok(())
}

/// `hidra managers` — report the competing HID++ managers (Solaar, Piper) that
/// are currently running, so the UI can show its conflict badge.
async fn managers() -> anyhow::Result<()> {
    use detection::managers::{ProcList, active_managers};

    let active = active_managers(&mut ProcList);
    if active.is_empty() {
        println!("no competing HID++ managers running");
    } else {
        for manager in &active {
            println!("{} (process: {})", manager.name, manager.process);
        }
    }
    Ok(())
}

/// Render a [`ProtocolVersion`] as `4.2` (the form the solaar dumps and the
/// research notes use).
fn protocol_version(version: &ProtocolVersion) -> String {
    match version {
        ProtocolVersion::V10 => String::from("1.0"),
        ProtocolVersion::V20 {
            protocol_num,
            target_sw,
        } => format!("{protocol_num}.{target_sw}"),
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
    let api = CoreApi::new(root.clone());

    // Startup Activation (ticket #15): re-push the active Profile (persisted
    // in the Config store — it survives the restart) to the present Devices.
    // Best-effort: a Device that is not present / not live is skipped (the
    // next state change retries it). The push runs on the real transport; in
    // CI (no hidraw) it finds no Devices and is a no-op.
    match startup_activation(&root).await {
        Ok(lines) if lines.is_empty() => {
            eprintln!("hidra-core: startup Activation — no Devices present");
        }
        Ok(lines) => {
            for line in &lines {
                eprintln!("hidra-core: startup Activation — {line}");
            }
        }
        Err(e) => {
            // Never fatal: the Config store is the source of truth; the
            // Activation retries on the next state change (ADR-0004).
            eprintln!("hidra-core: startup Activation skipped ({e})");
        }
    }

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

/// The startup Activation: read the active Profile from the Config store and
/// push it to the present Devices over the real transport. Returns one summary
/// line per Device with a v1 push surface (empty when no Device is present).
async fn startup_activation(root: &std::path::Path) -> anyhow::Result<Vec<String>> {
    let manager = ProfileManager::open(root.to_path_buf());
    let profile = manager.active()?;
    Ok(real::push_profile(&profile).await)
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

/// The Config store root for the CLI commands (`$HIDRA_CONFIG_ROOT` or the
/// default `~/.config/hidra`).
fn config_root() -> PathBuf {
    std::env::var("HIDRA_CONFIG_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_root())
}

/// `hidra profiles <create|list|set-default|delete> [name]` — Profile
/// management in the Config store (ticket #15). The Default Profile always
/// exists and cannot be deleted.
fn profiles(sub: Option<&str>, arg: Option<&str>) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    match sub {
        Some("create") => {
            let Some(name) = arg else {
                anyhow::bail!("usage: hidra profiles create <name>");
            };
            let profile = manager.create(name)?;
            println!("created Profile {} ({})", profile.name, profile.id);
        }
        Some("list") => {
            for info in manager.list()? {
                let mut marks = Vec::new();
                if info.is_default {
                    marks.push("default");
                }
                if info.is_active {
                    marks.push("active");
                }
                let marks = if marks.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", marks.join(", "))
                };
                println!("{:<16} {}{}", info.id, info.name, marks);
            }
        }
        Some("set-default") => {
            let Some(id) = arg else {
                anyhow::bail!("usage: hidra profiles set-default <id>");
            };
            let profile = manager.set_default(id)?;
            println!("Default Profile is now {} ({})", profile.name, profile.id);
        }
        Some("delete") => {
            let Some(id) = arg else {
                anyhow::bail!("usage: hidra profiles delete <id>");
            };
            manager.delete(id)?;
            println!("deleted Profile {id}");
        }
        other => anyhow::bail!(
            "unknown profiles subcommand {other:?} (use `create <name>`, `list`, `set-default <id>`, or `delete <id>`)"
        ),
    }
    Ok(())
}

/// `hidra profile <use|set-dpi> [id|n]` — Activation (ticket #15): make a
/// Profile active and push it to the present Devices; or set the active
/// Profile's mouse DPI and push it.
async fn profile(sub: Option<&str>, arg: Option<&str>) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    match sub {
        Some("use") => {
            let Some(id) = arg else {
                anyhow::bail!("usage: hidra profile use <id>");
            };
            let profile = manager.set_active(id)?;
            println!("active Profile: {} ({})", profile.name, profile.id);
            // The idempotent Activation: push the active Profile's values to
            // the present Devices (real hardware; best-effort per Device).
            for line in real::push_profile(&profile).await {
                println!("{line}");
            }
        }
        Some("set-dpi") => {
            let Some(arg) = arg else {
                anyhow::bail!("usage: hidra profile set-dpi <n>  (400..=25600)");
            };
            let n: u32 = arg
                .parse()
                .map_err(|_| anyhow::anyhow!("DPI value {arg:?} is not a number"))?;
            let n = detection::validate_dpi(n).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut profile = manager.active()?;
            profile.g502_x.dpi = n as u16;
            manager.store().save_profile(&profile)?;
            println!("active Profile {} DPI set to {n}", profile.id);
            for line in real::push_profile(&profile).await {
                println!("{line}");
            }
        }
        other => {
            anyhow::bail!("unknown profile subcommand {other:?} (use `use <id>` or `set-dpi <n>`)")
        }
    }
    Ok(())
}
