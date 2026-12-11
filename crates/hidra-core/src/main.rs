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
//! - `capture` — host-side capture (ticket #16, ADR-0002): grab the managed
//!   Devices' evdev nodes and re-inject every event via uinput, applying the
//!   active Profile's Mappings. Requires `/dev/uinput` + the udev rule.
//! - `mapping set <key> <action>` / `mapping list` / `mapping remove <key>` —
//!   edit the active Profile's standard-key remap table (Config store).
//! - `macro add <id> <steps>` / `macro list` / `macro run <id>` — manage the
//!   active Profile's Macros and replay one (Core-only, no UI involved).
//! - `discover` — the guided Button-Spy discovery (ticket #17): learn the
//!   G502 X's slot↔button map on this mouse ("press the top side button
//!   now…") and store it in the Config store. Skipped when a learned map
//!   already exists (the flow is not re-run).
//! - `gkey set <G1..G5|M1..M3|MR> <action>` / `gkey list` / `gkey remove <key>`
//!   — edit the active Profile's G-key remap table (device-side divert).
//! - `button set <slot> <action>` / `button list` / `button remove <slot>` —
//!   edit the active Profile's Firmware Button (Button-Spy) remap table.
//! - `extension status` — report the bundled GNOME extension's install state
//!   (version in the global config vs the bundled artifact, presence on disk,
//!   Shell reachability) and the per-app switching state.
//! - `extension install` — (re-)install the bundled artifact now (the
//!   first-launch auto-install's manual affordance) and best-effort enable it
//!   in the running Shell.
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
//! cargo run -p hidra-core -- capture            # T5 host capture (real hardware)
//! cargo run -p hidra-core -- mapping set 30 48  # T5 remap KEY_A → KEY_B
//! cargo run -p hidra-core -- macro run spam     # T5 replay a Macro (Core-only)
//! cargo run -p hidra-core -- discover           # T6 guided Button-Spy discovery
//! cargo run -p hidra-core -- gkey set G2 key 48 # T6 G-key divert remap
//! cargo run -p hidra-core -- button set 5 key 48 # T6 Firmware Button remap
//! cargo run -p hidra-core -- extension status   # T7 focus extension state
//! ```

use std::path::PathBuf;

use futures::StreamExt as _;
use hidpp::protocol::ProtocolVersion;
use hidra_core::capture::CaptureSession;
use hidra_core::config::parse::{format_action, parse_action, parse_key};
use hidra_core::config::{Macro, MacroActionKind, Mapping, MappingInput, default_root};
use hidra_core::db::{self, CoreApi};
use hidra_core::detection::{self, transport};
use hidra_core::input::UinputChannel;
use hidra_core::profiles::ActivationRuntime as ProfileRuntime;
use hidra_core::profiles::{ProfileManager, real};
use hidra_core::remap::{
    self, DiscoverSession, GKeyValue, apply_button_mapping, apply_gkey_mapping, discovery_needed,
};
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
        // T5 — host-side capture: Mapping + Macro engines (ticket #16):
        Some("capture") => {
            if is_help_flag(args.get(1)) {
                capture_help();
                Ok(())
            } else {
                capture().await
            }
        }
        Some("mapping") => mapping(
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
            args.get(3).map(String::as_str),
        ),
        Some("macro") => macro_cmd(
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
            args.get(3).map(String::as_str),
        ),
        // T6 — device-side remap: G-keys + Button-Spy + guided discovery
        // (ticket #17):
        Some("discover") => {
            if is_help_flag(args.get(1)) {
                discover_help();
                Ok(())
            } else {
                discover().await
            }
        }
        Some("gkey") => gkey(
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
            args.get(3).map(String::as_str),
        ),
        Some("button") => button(
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
            args.get(3).map(String::as_str),
        ),
        // T7 — focus: the bundled GNOME extension + per-app Activation
        // (ticket #18):
        Some("extension") => extension(args.get(1).map(String::as_str)).await,
        Some("run") | None => run().await,
        Some(other) => anyhow::bail!(
            "unknown subcommand {other:?} (use `run`, `client <list-profiles|active-profile>`, `devices`, `set-dpi <n>`, `managers`, `profiles <create|list|set-default|delete>`, `profile <use|set-dpi>`, `capture`, `mapping <set|list|remove>`, `macro <add|list|run>`, `discover`, `gkey <set|list|remove>`, `button <set|list|remove>`, or `extension <status|install>`)"
        ),
    }
}

/// Whether an argument is a help flag (`--help` or `-h`).
fn is_help_flag(arg: Option<&String>) -> bool {
    matches!(arg.map(String::as_str), Some("--help" | "-h"))
}

/// `hidra discover --help` — the usage line of the guided discovery command.
fn discover_help() {
    println!(
        "usage: hidra discover  — learn this mouse's Button-Spy slot↔button map (interactive)"
    );
}

/// `hidra capture --help` — the usage line of the host-capture daemon command.
fn capture_help() {
    println!(
        "usage: hidra capture  — grab the Devices' evdev nodes and re-inject events via uinput (needs /dev/uinput + the udev rule)"
    );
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

    // Ticket #22 (onboarding step 4, default on): linger is enabled at the
    // same first-launch moment — the Core survives logoff / headless
    // (ADR-0006). Best-effort: a missing `loginctl` (container, CI) degrades
    // to the System tab's ⚠️ badge with the exact command; the wizard can
    // still toggle it (checkable off).
    if !hidra_core::system::Checklist::new().linger_enabled() {
        let mut runner = hidra_core::system::ShellRunner;
        let checklist = hidra_core::system::Checklist::new();
        match checklist.fix_linger(&mut runner, true) {
            Ok(outcome) => eprintln!("hidra-core: linger — {}", outcome.message),
            Err(e) => eprintln!(
                "hidra-core: linger auto-enable skipped ({e}) — the System tab shows the exact command"
            ),
        }
    }
    let focus_state: hidra_core::focus::SharedFocusState =
        std::sync::Arc::new(hidra_core::focus::FocusState::default());
    // The shared capture-session handle (ticket #54, ADR-0002): created
    // **before** the runtime + the API so both are wired with the same
    // handle from the start — the session itself is started below (once the
    // active Profile is known) and moved into the handle; every trigger
    // (the D-Bus edit side, the Activation runtime) reloads through it.
    let capture: std::sync::Arc<std::sync::Mutex<Option<hidra_core::capture::DaemonCapture>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let focus_runtime = std::sync::Arc::new(std::sync::Mutex::new(
        ProfileRuntime::new(root.clone(), Vec::new()).with_capture(std::sync::Arc::clone(&capture)),
    ));
    // The API is built first so the focus task can move its per-app state
    // (the UI reads it through `GetPerAppState`). The shared runtime is
    // attached so the D-Bus edit side pushes immediately through it
    // (ADR-0004 — the Core owns every device-facing push), and the shared
    // capture handle so the standard-mapping edits reload the running
    // capture session (ticket #54).
    let api = std::sync::Arc::new(
        CoreApi::with_focus_state(root.clone(), std::sync::Arc::clone(&focus_state))
            .with_runtime(std::sync::Arc::clone(&focus_runtime))
            .with_capture(std::sync::Arc::clone(&capture)),
    );
    // The D-Bus edit side pushes over the **real transport** when a live
    // Device is present (the runtime's `Device` seam has no production
    // backend — only the in-memory fakes implement it — so without this the
    // daemon's edits would persist but never reach the mouse). The startup
    // Activation above already proved the transport works when it pushed;
    // re-probe here so a headless / CI start (no hidraw) keeps the runtime
    // path (a no-op there) instead of opening nodes on every edit. The probe
    // covers every managed Device kind (ticket #21): the G502 X (0x4099),
    // the G915 (0xc33e) and the PRO X (0x0aba) — the headset's EQ/sidetone
    // edits must reach hardware when it is the only live Device.
    if hidra_core::detection::transport::find_live_node(0x4099)
        .await
        .is_ok()
        || hidra_core::detection::transport::find_live_node(0xc33e)
            .await
            .is_ok()
        || hidra_core::detection::transport::find_live_node(0x0aba)
            .await
            .is_ok()
    {
        api.set_real_transport(true);
        eprintln!("hidra-core: real-transport push enabled (a live Device is present)");
    }
    let per_app = api.per_app_state();
    spawn_focus_task(
        root.clone(),
        std::sync::Arc::clone(&focus_state),
        per_app,
        std::sync::Arc::clone(&focus_runtime),
    );

    // Ticket #54 (ADR-0002): start the host-side capture session — the
    // remap engine the standard-button mappings ride. The `capture`
    // subcommand is the one-shot path; the daemon's `run` command (the
    // production path) starts the same session here so a `SetStandardMapping`
    // / `ClearStandardMapping` edit (or a Profile switch) applies in real
    // time, without a restart. Degrades gracefully (ADR-0006): no
    // /dev/uinput / no udev rule → the System tab shows the exact fix
    // command (ticket #22's error state), the daemon keeps serving, and the
    // remap stays stored for when capture can run. The session is moved into
    // the shared handle the API and the Activation runtime already hold —
    // every trigger reloads through it.
    {
        let manager = ProfileManager::open(root.clone());
        match manager.active() {
            Ok(profile) => match hidra_core::capture::start_daemon_capture(&profile, |device, extra| {
                let name = device.name().unwrap_or("hidra");
                let mut keys: evdev::AttributeSet<evdev::KeyCode> = device
                    .supported_keys()
                    .map(|k| k.iter().collect())
                    .unwrap_or_default();
                for code in extra.iter() {
                    keys.insert(code);
                }
                let axes: evdev::AttributeSet<evdev::RelativeAxisCode> = device
                    .supported_relative_axes()
                    .map(|a| a.iter().collect())
                    .unwrap_or_default();
                UinputChannel::with_capabilities(&format!("hidra-{name}"), &keys, &axes)
            }) {
                Ok(Some(session)) => {
                    eprintln!(
                        "hidra-core: capture session running over {} device(s) — \
                         standard-button remaps apply in real time (ticket #54)",
                        session.len()
                    );
                    *capture.lock().unwrap() = Some(session);
                }
                Ok(None) => {
                    // Degraded (logged inside `start`): the daemon serves,
                    // the remaps stay stored (ADR-0006).
                }
                Err(e) => {
                    eprintln!("hidra-core: capture session degraded ({e})");
                }
            },
            Err(e) => {
                eprintln!("hidra-core: capture session not started ({e}) — remaps stay stored");
            }
        }
    }

    // Device states (ticket #19): the present Devices with their live/offline
    // state and battery — the tray's battery line and the UI's offline badge.
    // A low-frequency scan (the Devices sleep most of the time; a state
    // change that matters — a switch, a hot-plug — is covered by the
    // Activation triggers, this only feeds the observables).
    let api_for_devices = std::sync::Arc::clone(&api);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tick.tick().await;
            let devices = match hidra_core::detection::transport::devices().await {
                Ok(reports) => reports
                    .into_iter()
                    .map(|r| hidra_core::db::DeviceInfo {
                        kind: r.kind.to_string(),
                        serial: r.serial,
                        online: r.protocol.is_some(),
                        battery: r.battery,
                        // The System tab's device info (ticket #22): the
                        // firmware / live Channel / receiver the detection
                        // report carries (empty when the Device is offline —
                        // the read happened on the live Channel only).
                        firmware: r.firmware.unwrap_or_default(),
                        channel: r.channel_node,
                        receiver: r.receiver,
                    })
                    .collect(),
                // No hidraw (CI / container): no Devices, not an error.
                Err(_) => Vec::new(),
            };
            let changed = devices != api_for_devices.devices_snapshot();
            api_for_devices.set_devices(devices);
            if changed {
                eprintln!("hidra-core: device states refreshed (tray / UI follow)");
            }
        }
    });

    // Claim `BUS_NAME` and serve the interface. Under `Type=dbus` this does
    // not return until the name is owned — the unit's "started" point.
    let conn = db::serve(api.clone_api(), address_opt().as_deref()).await?;
    api.attach_connection(&conn);
    hidra_core::watchdog::notify_ready();
    eprintln!(
        "hidra-core: serving {INTERFACE} at {OBJECT_PATH} on bus name {BUS_NAME} (config root {root_display})",
    );

    // The Core-side tray (ticket #19): permanent, survives UI close (the
    // Core owns it). Degrades to a logged no-op where no StatusNotifier host
    // exists (headless container) — the Core keeps running either way.
    #[cfg(feature = "tray")]
    spawn_tray_task(std::sync::Arc::clone(&api));

    // Keep the process alive and, under systemd, answer the watchdog — or
    // exit cleanly when the tray's / the UI's "Quit" fires (ticket #19).
    let quit = api.quit_flag();
    loop {
        tokio::select! {
            _ = hidra_core::watchdog::watchdog_signal() => break,
            _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                if quit.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("hidra-core: quit requested (tray / UI) — shutting down");
                    break;
                }
            }
        }
    }

    eprintln!("hidra-core: shutting down");
    drop(conn);
    Ok(())
}

/// The Core-side tray task (ticket #19): spawn the StatusNotifierItem and
/// keep its menu fresh (Profiles + batteries + conflicts) on a low-frequency
/// re-snapshot. Degrades silently where no StatusNotifier host exists.
#[cfg(feature = "tray")]
fn spawn_tray_task(api: std::sync::Arc<CoreApi>) {
    tokio::spawn(async move {
        let tray = hidra_core::tray::CoreTray::new(std::sync::Arc::clone(&api));
        // Seed the first snapshot before the service starts.
        tray.refresh(hidra_core::tray::snapshot(&api).await);
        let Some(handle) = tray.spawn().await else {
            return; // degraded: no StatusNotifier host — the Core keeps running
        };
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
        loop {
            tick.tick().await;
            let state = hidra_core::tray::snapshot(&api).await;
            // Awaited: the update round-trip is what makes the menu re-render
            // (a dropped future would never notify the service).
            if handle
                .update(move |t: &mut hidra_core::tray::CoreTray| {
                    t.refresh(state);
                })
                .await
                .is_none()
            {
                break; // the tray service went away
            }
        }
    });
}

/// The daemon's focus wiring (ticket #18, ADR-0003): the first-launch
/// extension auto-install + the app-switch loop over the real D-Bus backend.
///
/// Runs on its own task so the D-Bus server comes up regardless of the
/// extension's state:
///
/// 1. **Auto-install** — copy the bundled artifact to the user's GNOME Shell
///    extensions directory when missing or version-mismatched (the version is
///    tracked in the global config), then best-effort enable it in the running
///    Shell via `org.gnome.Shell.Extensions`. A fresh install needs a one-time
///    Shell restart — the user is warned (spec §7).
/// 2. **App-switch loop** — connect the D-Bus focus backend and probe it
///    (`GetFocusedWmClass`); when reachable, the per-app state is `Active`
///    and every focus change (the initial snapshot, then each
///    `FocusedWmClassChanged` signal) resolves the Binding (case-insensitive
///    exact on the class part) and Activates the bound Profile (Default on no
///    match) through the shared Activation runtime, recording the focused id
///    into the shared state the D-Bus API reports. When not reachable, the
///    per-app state is `ExtensionRequired` with the install hint — per-app
///    switching is off (the Default Profile stays active), the Core keeps
///    running (ADR-0003 degradation).
fn spawn_focus_task(
    root: PathBuf,
    focus_state: hidra_core::focus::SharedFocusState,
    per_app: std::sync::Arc<std::sync::Mutex<hidra_core::focus::PerAppState>>,
    runtime: std::sync::Arc<std::sync::Mutex<ProfileRuntime>>,
) {
    tokio::spawn(async move {
        let store = hidra_core::config::ConfigStore::open(root.clone());
        let target = hidra_ext::extension_dir();

        // 1. First-launch auto-install (idempotent; version-tracked).
        match hidra_core::focus::install::ensure_installed(&store, &target) {
            hidra_core::focus::install::InstallOutcome::UpToDate { version } => {
                eprintln!("hidra-core: GNOME extension v{version} already installed");
            }
            hidra_core::focus::install::InstallOutcome::Installed { version } => {
                eprintln!(
                    "hidra-core: installed GNOME extension v{version} — \
                     ONE-TIME GNOME Shell restart required (log out / log in on Wayland); \
                     per-app switching activates after it"
                );
                // Best-effort activation in the running Shell; a freshly
                // copied extension is not always visible to it, hence the
                // restart warning above (spec §7).
                if let Err(e) =
                    hidra_core::focus::install::enable_in_shell(address_opt().as_deref()).await
                {
                    eprintln!("hidra-core: Shell enable skipped ({e}) — restart the Shell once");
                }
            }
            hidra_core::focus::install::InstallOutcome::Failed(e) => {
                eprintln!("hidra-core: extension install skipped ({e}) — per-app switching off");
            }
        }

        // 2. The app-switch loop over the D-Bus backend (degrading).
        let provider =
            match hidra_core::focus::dbus::DbusFocusProvider::connect(address_opt().as_deref())
                .await
            {
                Ok(p) => p,
                Err(e) => {
                    // ADR-0003 degradation: no extension, no session bus — the
                    // Core keeps running, per-app switching is off (the Default
                    // Profile stays active), and the UI-visible state reports
                    // "extension required" with the install affordance.
                    eprintln!(
                        "hidra-core: focus extension not reachable ({e}) — per-app switching off"
                    );
                    *per_app.lock().unwrap() = hidra_core::focus::PerAppState::ExtensionRequired {
                        install_hint: String::from(
                            "run `hidra extension install` (or restart the Core once)",
                        ),
                    };
                    return;
                }
            };
        // Reachable: per-app switching is live (the UI's Profiles tab stops
        // showing the "extension required" banner).
        *per_app.lock().unwrap() = hidra_core::focus::PerAppState::Active;
        eprintln!("hidra-core: focus extension reachable — per-app switching is live");

        // The loop: the initial snapshot (closes the startup race), then
        // every signal. Each change resolves the Binding and Activates the
        // bound Profile through the shared runtime.
        let state_for_loop = std::sync::Arc::clone(&focus_state);
        let rt_for_loop = std::sync::Arc::clone(&runtime);
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Option<String>>();
        let mut forward = Box::pin(provider.forward_signals(tx));
        // The snapshot first (the daemon subscribes, then reads — the same
        // ordering the fake-based tests assert).
        let initial = provider.focused_async().await;
        state_for_loop.set(initial.clone());
        {
            let mut rt = rt_for_loop.lock().unwrap();
            rt.activate_on_focus(initial.as_deref());
        }
        loop {
            tokio::select! {
                // A focus change from the extension's signal.
                Some(id) = rx.next() => {
                    state_for_loop.set(id.clone());
                    let mut rt = rt_for_loop.lock().unwrap();
                    rt.activate_on_focus(id.as_deref());
                }
                // The signal stream ended (the extension went away): the
                // loop is over; per-app switching is off until the next start.
                _ = &mut forward => break,
            }
        }
        eprintln!("hidra-core: focus signal stream ended — per-app switching off");
        *per_app.lock().unwrap() = hidra_core::focus::PerAppState::ExtensionRequired {
            install_hint: String::from("run `hidra extension install` (or restart the Core once)"),
        };
    });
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

// ---------------------------------------------------------------------------
// T5 — host-side capture: Mapping + Macro engines (ticket #16)
// ---------------------------------------------------------------------------

// The argument parsers (`parse_key`, `parse_action`, `format_action`,
// `parse_macro_steps`) live in `hidra_core::config::parse` since ticket #20 —
// the Core's D-Bus edit methods share the exact grammar the CLI accepts.

/// `hidra mapping <set|list|remove> [key] [action]` — the active Profile's
/// standard-key remap table (host-side capture, ticket #16). Stored in the
/// Config store (the single source of truth); the running capture picks the
/// new table up on its next start (the engine is built from the store at
/// capture time).
fn mapping(sub: Option<&str>, arg: Option<&str>, arg2: Option<&str>) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    match sub {
        Some("set") => {
            let (Some(key), Some(action)) = (arg, arg2) else {
                anyhow::bail!(
                    "usage: hidra mapping set <key> <action>  (action: `key <k>` | `click <b>` | `macro <id>` | `none`)"
                );
            };
            let code = parse_key(key)?;
            let action = parse_action(action)?;
            let mut profile = manager.active()?;
            // Replace an existing mapping for the same input, else append.
            profile
                .g915
                .key_mappings
                .retain(|m| m.input != MappingInput::Key(code));
            let rendered = format_action(&action);
            profile.g915.key_mappings.push(Mapping {
                input: MappingInput::Key(code),
                action,
            });
            manager.store().save_profile(&profile)?;
            println!(
                "mapping: key {} → {} (active Profile {})",
                key, rendered, profile.id
            );
        }
        Some("list") => {
            let profile = manager.active()?;
            if profile.g915.key_mappings.is_empty() {
                println!("no key mappings in Profile {}", profile.id);
            }
            for m in &profile.g915.key_mappings {
                let code = match m.input {
                    MappingInput::Key(c) | MappingInput::Button(c) => c,
                };
                println!("key {code:>3} → {}", format_action(&m.action));
            }
        }
        Some("remove") => {
            let Some(key) = arg else {
                anyhow::bail!("usage: hidra mapping remove <key>");
            };
            let code = parse_key(key)?;
            let mut profile = manager.active()?;
            let before = profile.g915.key_mappings.len();
            profile
                .g915
                .key_mappings
                .retain(|m| m.input != MappingInput::Key(code));
            if profile.g915.key_mappings.len() == before {
                anyhow::bail!("no mapping for key {key:?}");
            }
            manager.store().save_profile(&profile)?;
            println!("removed the mapping for key {key}");
        }
        other => anyhow::bail!(
            "unknown mapping subcommand {other:?} (use `set <key> <action>`, `list`, or `remove <key>`)"
        ),
    }
    Ok(())
}

/// `hidra macro <add|list|run> [id] [steps]` — the active Profile's Macros
/// (ordered press/release + delays) and their Core-only replay.
///
/// Steps are `<press|release>:<code>[@<delay-ms>]`, comma-separated, e.g.
/// `macro add spam "press:30,release:30@80,press:48,release:48@80"`.
fn macro_cmd(sub: Option<&str>, id: Option<&str>, steps: Option<&str>) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    match sub {
        Some("add") => {
            let (Some(id), Some(steps)) = (id, steps) else {
                anyhow::bail!(
                    "usage: hidra macro add <id> <steps>  (steps: `press|release:<code>[@<delay-ms>]`, comma-separated)"
                );
            };
            let actions = hidra_core::config::parse::parse_macro_steps(steps)?;
            let mut profile = manager.active()?;
            let n = actions.len();
            profile.macros.insert(id.to_string(), Macro { actions });
            manager.store().save_profile(&profile)?;
            println!("macro {id:?}: {n} actions (active Profile {})", profile.id);
        }
        Some("list") => {
            let profile = manager.active()?;
            if profile.macros.is_empty() {
                println!("no macros in Profile {}", profile.id);
            }
            let mut ids: Vec<_> = profile.macros.keys().collect();
            ids.sort();
            for id in ids {
                let m = &profile.macros[id];
                let steps: Vec<String> = m
                    .actions
                    .iter()
                    .map(|a| {
                        let kind = match a.kind {
                            MacroActionKind::Press => "press",
                            MacroActionKind::Release => "release",
                        };
                        format!("{kind}:{}@{}", a.code, a.delay_ms)
                    })
                    .collect();
                println!("{id}: {}", steps.join(","));
            }
        }
        Some("run") => {
            let Some(id) = id else {
                anyhow::bail!("usage: hidra macro run <id>");
            };
            let profile = manager.active()?;
            let macro_ = profile
                .macros
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no Macro {id:?} in Profile {}", profile.id))?;
            // Core-only replay: no UI involved — the Macro fires through
            // uinput directly (the same path the capture loop takes when a
            // Mapping triggers it). The virtual device declares every key
            // code the Macro uses (an undeclared code is dropped by the
            // kernel).
            let mut keys = evdev::AttributeSet::<evdev::KeyCode>::default();
            for action in &macro_.actions {
                keys.insert(evdev::KeyCode::new(action.code));
            }
            let mut channel = UinputChannel::keyboard_with_keys("hidra-macro", &keys)?;
            let session = CaptureSession::<UinputChannel>::new(vec![], profile.macros.clone());
            let n = session.replay_macro(&macro_, &mut channel)?;
            println!("macro {id:?}: replayed {n} actions via uinput");
        }
        other => anyhow::bail!(
            "unknown macro subcommand {other:?} (use `add <id> <steps>`, `list`, or `run <id>`)"
        ),
    }
    Ok(())
}

/// `hidra capture` — the host-side capture daemon path (ticket #16,
/// ADR-0002): grab the managed Devices' evdev nodes, re-inject every event
/// via uinput, applying the active Profile's Mappings.
///
/// Requires `/dev/uinput` and the `70-hidra.rules` uaccess ACLs (ADR-0006);
/// without them this command reports the exact fix and exits — it never
/// half-captures.
async fn capture() -> anyhow::Result<()> {
    use hidra_core::capture::{nodes, open_grabbed, session_from_profile};
    use hidra_core::input::UinputChannel;

    // The reinjection side first: without /dev/uinput there is nothing to
    // capture for (grabbing without reinjecting would swallow the input).
    if std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")
        .is_err()
    {
        anyhow::bail!(
            "cannot open /dev/uinput — install the udev rule (the single sudo):\n  \
             sudo install -Dm 0644 packaging/udev/70-hidra.rules /etc/udev/rules.d/\n  \
             sudo udevadm control --reload-rules && sudo udevadm trigger"
        );
    }

    let manager = ProfileManager::open(config_root());
    let profile = manager.active()?;

    // The capture targets: the managed Devices' event nodes (the G915's
    // keyboard — its standard keys have no HID++ remap route — and the G502
    // X's pointer node(s)).
    let found = nodes::enumerate_captured_nodes(&nodes::dev_input_dir());
    if found.is_empty() {
        anyhow::bail!(
            "no captured Logitech Devices found under /dev/input (is the udev rule installed?)"
        );
    }
    let mut devices = Vec::new();
    for node in &found {
        println!(
            "capturing {} ({}) as {}",
            node.path.display(),
            node.name,
            if node.is_keyboard {
                "keyboard"
            } else {
                "pointer"
            }
        );
        devices.push((open_grabbed(&node.path)?, node.is_keyboard));
    }

    // Each captured device gets its OWN uinput device mirroring its
    // capabilities (r1-B §2.2): a mirrored keyboard for the keyboard node, a
    // mirrored mouse for the pointer node — plus the key codes the device's
    // Mappings inject.
    let mut session = match session_from_profile(devices, &profile, |device, extra| {
        let name = device.name().unwrap_or("hidra");
        let mut keys: evdev::AttributeSet<evdev::KeyCode> = device
            .supported_keys()
            .map(|k| k.iter().collect())
            .unwrap_or_default();
        for code in extra.iter() {
            keys.insert(code);
        }
        let axes: evdev::AttributeSet<evdev::RelativeAxisCode> = device
            .supported_relative_axes()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        UinputChannel::with_capabilities(&format!("hidra-{name}"), &keys, &axes)
    }) {
        Some(s) => s,
        None => anyhow::bail!("cannot create the uinput reinjection device(s)"),
    };
    println!(
        "capture: {} Mapping(s), {} Macro(s) from Profile {} — every event is re-injected via uinput",
        profile.g915.key_mappings.len() + profile.g502_x.mappings.len(),
        profile.macros.len(),
        profile.id
    );
    // Block: the loop ends only when a device disappears or the process dies
    // (the kernel then releases the grabs — ADR-0002's crash guarantee).
    session.run()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// T6 — device-side remap: G-keys + Button-Spy + guided discovery (ticket #17)
// ---------------------------------------------------------------------------

/// `hidra discover` — the guided Button-Spy discovery (ticket #17): learn the
/// G502 X's slot↔button map on **this** mouse. There is no public slot map for
/// WPID `4099` (research r2 GAP n°2), so the flow asks the user to press one
/// firmware button at a time and records which spy slot answered.
///
/// The learned map is stored in the Config store (`g502_x.slot_map`) and the
/// flow is **not re-run** afterwards: when a learned map already exists the
/// command reports it and exits.
///
/// Discovery **learns and stores only** — it never pushes a standing spy
/// mapping: a discovered map is incomplete (only the slots the user pressed),
/// and pushing it standing silenced buttons on real hardware (host mode
/// persists device-side and its `0` slots are silent — the second hardware
/// incident, `crate::remap::rearm`). The user then decides whether to bind
/// slots (`hidra button set`); only an explicit firmware binding makes the
/// re-arm push the (complete, factory-filled) mapping.
///
/// Hardware path: the live G502 X's spy stream (`0x8110`) is started and its
/// held-slot masks fed into the pure [`DiscoverSession`] engine; the CLI owns
/// the interactive prompts.
async fn discover() -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    let profile = manager.active()?;
    if !discovery_needed(&profile.g502_x) {
        println!(
            "the slot map of this mouse is already learned ({} slot(s)) — `hidra discover` is not re-run",
            profile.g502_x.slot_map.len()
        );
        return Ok(());
    }

    // The live G502 X node + its spy stream (the stream owns the feature —
    // its listener guard — for as long as this flow runs).
    let node = find_live_g502x_node().await?;
    let mut stream = remap::real::discover_slots(&node)
        .await
        .map_err(anyhow::Error::msg)?;
    println!("Button-Spy started — press one firmware button at a time.");
    println!("(each press is reported as one held-slot mask; Ctrl-C to stop)");

    // The flow result is carried out of the loop and the spy is stopped on
    // **every** exit path (success, timeout, closed stream, bad input, or
    // Ctrl-C) — the spy must never outlive the discovery session, or the
    // mouse's buttons stay silenced (the hardware incident). Ctrl-C is
    // caught by the signal arm below and carried out as a flow error, so the
    // stop write runs before the process ends.
    let result = tokio::select! {
        result = run_discovery(&mut stream) => result,
        _ = tokio::signal::ctrl_c() => {
            println!();
            Err(anyhow::anyhow!("interrupted by Ctrl-C"))
        }
    };
    let stopped = stream.stop().await;
    match (result, stopped) {
        (Ok(()), Ok(())) => {
            println!("Button-Spy stopped — the mouse reports its buttons normally again.");
        }
        (Ok(()), Err(e)) => {
            // The flow succeeded but the stop write failed: warn loudly — a
            // spy left active silences the mouse until the next replug.
            eprintln!(
                "hidra discover: WARNING — the flow ended but the spy could not be stopped: {e}"
            );
            eprintln!(
                "  the mouse may not report its buttons normally — replug it, then run an explicit stop"
            );
        }
        (result, _) => {
            // The flow failed; report it (the spy was already stopped above).
            return result;
        }
    }
    Ok(())
}

/// The discovery read loop: feeds the spy's held-slot masks into the pure
/// [`DiscoverSession`] engine and persists every learned slot. Returns the
/// flow's result; the spy stop is the caller's job (every exit path stops it).
async fn run_discovery(stream: &mut remap::real::DiscoverStream) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    let mut session = DiscoverSession::new();
    let mut last_mask = 0u16;
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(30), stream.recv())
            .await
            .map_err(|_| anyhow::anyhow!("no button press within 30 s"))?
            .map_err(|_| anyhow::anyhow!("the spy stream closed"))?;
        let mask = match event {
            hidpp::feature::mouse_button_spy::MouseButtonSpyEvent::Buttons { mask } => mask,
            // The spy emits only Buttons events today; anything else is ignored.
            _ => continue,
        };
        if mask == last_mask {
            continue; // the same held state — not a new press
        }
        last_mask = mask;
        match session.on_mask(mask, "the button you just pressed") {
            remap::DiscoverReport::Learned { slot, prompt } => {
                println!("{prompt}");
                println!("  (slot {slot} — type the evdev button code, e.g. 275 for BTN_SIDE)");
                let line = read_line()?;
                let button: u16 = line
                    .trim()
                    .parse()
                    .map_err(|_| anyhow::anyhow!("{:?} is not a button code", line.trim()))?;
                session.name(slot, button);
                println!("  learned: slot {slot} → button {button}");
            }
            remap::DiscoverReport::Retry { slots } => {
                println!("the report held {slots} slot(s) — press ONE button only");
            }
            remap::DiscoverReport::AlreadyLearned { slot } => {
                println!("slot {slot} is already learned — press a different button");
            }
        }
        // Persist after every learned slot: an interrupted flow keeps what it
        // learned (the Config store is the single source of truth).
        if !session.learned().is_empty() {
            let mut current = manager.active()?;
            session.clone_learned_into(&mut current.g502_x);
            manager.store().save_profile(&current)?;
        }
    }
}

/// Read one line from stdin (the interactive prompts' input).
fn read_line() -> anyhow::Result<String> {
    use std::io::BufRead;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line)
}

/// The live G502 X's node (the same discovery the DPI push uses).
async fn find_live_g502x_node() -> anyhow::Result<transport::NodeAccess> {
    // The transport's `find_live_g502x` is private to the detection module;
    // the CLI reuses the public enumeration + ping path instead.
    let node = transport::find_live_node(0x4099).await?;
    Ok(node)
}

/// `hidra gkey <set|list|remove> [key] [action]` — the active Profile's
/// G-key remap table (device-side divert, ticket #17). Stored in the Config
/// store; the divert is re-pushed to the keyboard on every re-Activation
/// (the keyboard reverts to on-board mode after every re-enumeration).
fn gkey(sub: Option<&str>, key: Option<&str>, action: Option<&str>) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    match sub {
        Some("set") => {
            let (Some(key), Some(action)) = (key, action) else {
                anyhow::bail!(
                    "usage: hidra gkey set <G1..G5|M1..M3|MR> <action>  (action: `key <k>` | `click <b>` | `macro <id>` | `none`)"
                );
            };
            let key = GKeyValue::parse(key).ok_or_else(|| {
                anyhow::anyhow!("unknown G-key {key:?} (use G1..G5, M1..M3, or MR)")
            })?;
            let action = parse_action(action)?;
            let mut profile = manager.active()?;
            let _ = apply_gkey_mapping(&mut profile.g915, &key, action);
            manager.store().save_profile(&profile)?;
            println!(
                "gkey: {} → {} (active Profile {})",
                key,
                format_action(&profile.g915.gkey_mappings.last().unwrap().action),
                profile.id
            );
        }
        Some("list") => {
            let profile = manager.active()?;
            if profile.g915.gkey_mappings.is_empty() {
                println!("no G-key mappings in Profile {}", profile.id);
            }
            for m in &profile.g915.gkey_mappings {
                let MappingInput::Button(index) = m.input else {
                    continue;
                };
                let Some(key) = remap::gkey::gkey_value(index) else {
                    continue;
                };
                println!("{key:>3} → {}", format_action(&m.action));
            }
        }
        Some("remove") => {
            let Some(key) = key else {
                anyhow::bail!("usage: hidra gkey remove <G1..G5|M1..M3|MR>");
            };
            let key = GKeyValue::parse(key).ok_or_else(|| {
                anyhow::anyhow!("unknown G-key {key:?} (use G1..G5, M1..M3, or MR)")
            })?;
            let mut profile = manager.active()?;
            let index = remap::gkey::gkey_index(&key);
            let before = profile.g915.gkey_mappings.len();
            profile
                .g915
                .gkey_mappings
                .retain(|m| m.input != MappingInput::Button(index));
            if profile.g915.gkey_mappings.len() == before {
                anyhow::bail!("no mapping for {key}");
            }
            manager.store().save_profile(&profile)?;
            println!("removed the mapping for {key}");
        }
        other => anyhow::bail!(
            "unknown gkey subcommand {other:?} (use `set <key> <action>`, `list`, or `remove <key>`)"
        ),
    }
    Ok(())
}

/// `hidra button <set|list|remove> [slot] [action]` — the active Profile's
/// Firmware Button (Button-Spy) remap table (ticket #17). The slot is the
/// Button-Spy slot number learned by `hidra discover`; a binding set here is
/// what makes the standing re-arm push the (complete, factory-filled) spy
/// mapping to the mouse on every re-Activation — a learned slot map alone
/// pushes nothing standing.
fn button(sub: Option<&str>, slot: Option<&str>, action: Option<&str>) -> anyhow::Result<()> {
    let manager = ProfileManager::open(config_root());
    match sub {
        Some("set") => {
            let (Some(slot), Some(action)) = (slot, action) else {
                anyhow::bail!(
                    "usage: hidra button set <slot> <action>  (action: `key <k>` | `click <b>` | `macro <id>` | `none`)"
                );
            };
            let slot: u16 = slot
                .parse()
                .map_err(|_| anyhow::anyhow!("slot {slot:?} is not a number"))?;
            if !(1..=remap::spy::MAX_BUTTONS).contains(&slot) {
                anyhow::bail!(
                    "slot {slot} is out of range (1..={})",
                    remap::spy::MAX_BUTTONS
                );
            }
            let action = parse_action(action)?;
            let mut profile = manager.active()?;
            let _ = apply_button_mapping(&mut profile.g502_x, slot, action);
            manager.store().save_profile(&profile)?;
            println!(
                "button: slot {slot} → {} (active Profile {})",
                format_action(&profile.g502_x.firmware_map.last().unwrap().action),
                profile.id
            );
        }
        Some("list") => {
            let profile = manager.active()?;
            if profile.g502_x.firmware_map.is_empty() {
                println!("no Firmware Button mappings in Profile {}", profile.id);
            }
            for m in &profile.g502_x.firmware_map {
                let MappingInput::Button(slot) = m.input else {
                    continue;
                };
                println!("slot {slot:>2} → {}", format_action(&m.action));
            }
        }
        Some("remove") => {
            let Some(slot) = slot else {
                anyhow::bail!("usage: hidra button remove <slot>");
            };
            let slot: u16 = slot
                .parse()
                .map_err(|_| anyhow::anyhow!("slot {slot:?} is not a number"))?;
            let mut profile = manager.active()?;
            let before = profile.g502_x.firmware_map.len();
            profile
                .g502_x
                .firmware_map
                .retain(|m| m.input != MappingInput::Button(slot));
            if profile.g502_x.firmware_map.len() == before {
                anyhow::bail!("no mapping for slot {slot}");
            }
            manager.store().save_profile(&profile)?;
            println!("removed the mapping for slot {slot}");
        }
        other => anyhow::bail!(
            "unknown button subcommand {other:?} (use `set <slot> <action>`, `list`, or `remove <slot>`)"
        ),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// T7 — focus: the bundled GNOME extension + per-app Activation (ticket #18)
// ---------------------------------------------------------------------------

/// `hidra extension <status|install>` — the bundled GNOME Shell extension's
/// state and its (re-)install (ticket #18, ADR-0003).
///
/// - `status` — the version tracked in the global config vs the bundled
///   artifact, the artifact's presence on disk, and the Shell's reachability
///   (the D-Bus probe). Reports the per-app switching state the UI shows.
/// - `install` — (re-)install the artifact now (the first-launch auto-install
///   made manual) and best-effort enable it in the running Shell; a fresh
///   install warns of the one-time Shell restart (spec §7).
async fn extension(sub: Option<&str>) -> anyhow::Result<()> {
    let root = config_root();
    let store = hidra_core::config::ConfigStore::open(root.clone());
    let target = hidra_ext::extension_dir();
    match sub {
        Some("status") => {
            let global = store.load_global()?;
            let bundled = hidra_ext::EXTENSION_VERSION;
            let recorded = global.extension.version.as_deref().unwrap_or("(none)");
            let present = hidra_core::focus::install::artifact_present(&target);
            println!("bundled version : {bundled}");
            println!("installed version: {recorded}");
            println!(
                "artifact on disk  : {} ({})",
                if present { "yes" } else { "no" },
                target.display()
            );
            match hidra_core::focus::install::ensure_installed(&store, &target) {
                hidra_core::focus::install::InstallOutcome::UpToDate { .. } => {
                    println!("install state     : up to date")
                }
                hidra_core::focus::install::InstallOutcome::Installed { version } => {
                    println!("install state     : (re-)installed v{version}")
                }
                hidra_core::focus::install::InstallOutcome::Failed(e) => {
                    println!("install state     : FAILED ({e})")
                }
            }
            // Shell reachability: the D-Bus probe (the same check the daemon's
            // focus task makes). Absent = per-app switching off (ADR-0003).
            match hidra_core::focus::dbus::probe(address_opt().as_deref()).await {
                Ok(()) => println!("shell extension : reachable — per-app switching is live"),
                Err(e) => println!(
                    "shell extension : NOT reachable ({e}) — per-app switching is off \
                     (Default Profile active); run `hidra extension install`"
                ),
            }
            Ok(())
        }
        Some("install") => {
            match hidra_core::focus::install::ensure_installed(&store, &target) {
                hidra_core::focus::install::InstallOutcome::UpToDate { version } => {
                    println!("extension v{version} already installed — nothing to do");
                }
                hidra_core::focus::install::InstallOutcome::Installed { version } => {
                    println!("installed extension v{version} at {}", target.display());
                    println!(
                        "WARNING: a ONE-TIME GNOME Shell restart is required \
                         (log out / log in on Wayland) before the extension loads"
                    );
                    match hidra_core::focus::install::enable_in_shell(address_opt().as_deref())
                        .await
                    {
                        Ok(()) => println!("enabled in the running Shell"),
                        Err(e) => println!(
                            "Shell enable skipped ({e}) — the one-time restart above covers it"
                        ),
                    }
                }
                hidra_core::focus::install::InstallOutcome::Failed(e) => {
                    anyhow::bail!("extension install failed: {e}");
                }
            }
            Ok(())
        }
        other => {
            anyhow::bail!("unknown extension subcommand {other:?} (use `status` or `install`)")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{capture_help, discover_help, is_help_flag};

    /// The `--help`/`-h` arg matching for `discover`/`capture` (the flags
    /// must print usage instead of launching the real command). Pure string
    /// matching — no hardware involved.
    #[test]
    fn help_flag_matches_only_help() {
        assert!(is_help_flag(Some(&"--help".to_string())));
        assert!(is_help_flag(Some(&"-h".to_string())));
        assert!(!is_help_flag(Some(&"set".to_string())));
        assert!(!is_help_flag(Some(&"--Help".to_string())));
        assert!(!is_help_flag(None));
    }

    /// The usage printers run without panicking (no output assertion — the
    /// point is they are total and side-effect-free beyond the one line).
    #[test]
    fn usage_printers_run() {
        discover_help();
        capture_help();
    }
}
