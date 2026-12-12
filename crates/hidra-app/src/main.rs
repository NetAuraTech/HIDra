//! HIDra UI — the Tauri shell binary (ticket #19).
//!
//! A **pure D-Bus client** of the Core (ADR-0001): this binary never opens
//! hidraw/evdev/uinput — every read is a D-Bus call and every edit is a D-Bus
//! call the Core executes and pushes (ADR-0004: the Core owns device-facing
//! pushes; edits land with a ~500 ms debounce in the frontend, no Apply
//! button). The D-Bus surface itself lives in [`hidra_ui`]; this binary is
//! the thin Tauri wrapper around it:
//!
//! - one `core:default`-capability window (plain HTML+JS, no bundler — spec
//!   §6 / r1-C §7 keep the stack minimal),
//! - [`hidra_ui::CoreClient`] as managed state, so each `#[tauri::command]`
//!   is a one-liner over the typed proxy,
//! - the single-instance plugin: a second launch (including the tray's
//!   "Open HIDra" D-Bus activation) focuses the existing window instead of
//!   opening a second one.
//!
//! The D-Bus activation file (`packaging/dbus/net.netauratech.hidra1.ui.service`)
//! launches this binary on `start_service_by_name(net.netauratech.hidra1.ui)`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use hidra_ui::{CoreClient, ProfileInfo, UiSnapshot};
use tauri::Manager;

/// The whole UI render state in one call (one round-trip, not seven).
#[tauri::command]
async fn snapshot(client: tauri::State<'_, CoreClient>) -> Result<UiSnapshot, String> {
    client
        .snapshot()
        .await
        .map_err(|e| format!("Core unreachable: {e}"))
}

/// The running apps the Binding editor autocompletes from (WM_CLASS list
/// via the focus extension; empty when the extension is absent).
#[tauri::command]
async fn window_list() -> Vec<String> {
    hidra_ui::window_list().await
}

/// Profiles-tab lifecycle (each edit persists through the Core's Config
/// store and pushes immediately where device-facing, ADR-0004).
#[tauri::command]
async fn create_profile(
    client: tauri::State<'_, CoreClient>,
    name: String,
) -> Result<ProfileInfo, String> {
    let proxy = client.proxy().await.map_err(fmt_err("create_profile"))?;
    proxy
        .create_profile(&name)
        .await
        .map_err(fmt_err("create_profile"))
}

#[tauri::command]
async fn rename_profile(
    client: tauri::State<'_, CoreClient>,
    id: String,
    name: String,
) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("rename_profile"))?;
    proxy
        .rename_profile(&id, &name)
        .await
        .map_err(fmt_err("rename_profile"))
}

#[tauri::command]
async fn duplicate_profile(
    client: tauri::State<'_, CoreClient>,
    id: String,
) -> Result<ProfileInfo, String> {
    let proxy = client.proxy().await.map_err(fmt_err("duplicate_profile"))?;
    proxy
        .duplicate_profile(&id)
        .await
        .map_err(fmt_err("duplicate_profile"))
}

#[tauri::command]
async fn delete_profile(client: tauri::State<'_, CoreClient>, id: String) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("delete_profile"))?;
    proxy
        .delete_profile(&id)
        .await
        .map_err(fmt_err("delete_profile"))
}

#[tauri::command]
async fn set_active_profile(
    client: tauri::State<'_, CoreClient>,
    id: String,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_active_profile"))?;
    proxy
        .set_active_profile(&id)
        .await
        .map_err(fmt_err("set_active_profile"))
}

/// The Binding editor's save (multi-app, case-insensitive; the Core refuses
/// wildcards — spec §6).
#[tauri::command]
async fn set_profile_bindings(
    client: tauri::State<'_, CoreClient>,
    profile_id: String,
    app_ids: Vec<String>,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_profile_bindings"))?;
    proxy
        .set_profile_bindings(&profile_id, app_ids)
        .await
        .map_err(fmt_err("set_profile_bindings"))
}

// ---------------------------------------------------------------- G502 X tab

// Ticket #20: the G502 X tab's edits are one-liners over the typed proxy,
// exactly like the Profiles-tab lifecycle above — the Core persists and
// pushes (ADR-0004). A failed push surfaces as an error string the frontend
// turns into a toast (spec §6: nothing crashes, nothing is silent).

/// DPI edit (400..=25600, validated by the Core): persisted + pushed, the
/// re-read confirms the device value changed.
#[tauri::command]
async fn set_dpi(client: tauri::State<'_, CoreClient>, dpi: u16) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_dpi"))?;
    proxy.set_dpi(dpi).await.map_err(fmt_err("set_dpi"))
}

/// Polling-rate edit (1..=8 ms — the 125/250/500/1000 Hz options).
#[tauri::command]
async fn set_polling_rate(client: tauri::State<'_, CoreClient>, ms: u8) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_polling_rate"))?;
    proxy
        .set_polling_rate(ms)
        .await
        .map_err(fmt_err("set_polling_rate"))
}

/// HiRes-wheel toggle ("smooth" scrolling).
#[tauri::command]
async fn set_hires_wheel(client: tauri::State<'_, CoreClient>, on: bool) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_hires_wheel"))?;
    proxy
        .set_hires_wheel(on)
        .await
        .map_err(fmt_err("set_hires_wheel"))
}

/// Firmware-button binding (Button-Spy slot 1..=16 → action).
#[tauri::command]
async fn set_button_mapping(
    client: tauri::State<'_, CoreClient>,
    slot: u16,
    kind: String,
    arg: String,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_button_mapping"))?;
    proxy
        .set_button_mapping(slot, &kind, &arg)
        .await
        .map_err(fmt_err("set_button_mapping"))
}

/// Remove a firmware button's binding (falls back to its factory button).
#[tauri::command]
async fn clear_button_mapping(
    client: tauri::State<'_, CoreClient>,
    slot: u16,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("clear_button_mapping"))?;
    proxy
        .clear_button_mapping(slot)
        .await
        .map_err(fmt_err("clear_button_mapping"))
}

/// Standard-button binding (host-side capture table; persists only — the
/// capture engine picks the table up at its next start).
#[tauri::command]
async fn set_standard_mapping(
    client: tauri::State<'_, CoreClient>,
    button: u16,
    kind: String,
    arg: String,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_standard_mapping"))?;
    proxy
        .set_standard_mapping(button, &kind, &arg)
        .await
        .map_err(fmt_err("set_standard_mapping"))
}

/// Remove a standard button's binding.
#[tauri::command]
async fn clear_standard_mapping(
    client: tauri::State<'_, CoreClient>,
    button: u16,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("clear_standard_mapping"))?;
    proxy
        .clear_standard_mapping(button)
        .await
        .map_err(fmt_err("clear_standard_mapping"))
}

/// Create an empty Macro in the active Profile; returns its id.
#[tauri::command]
async fn add_macro(client: tauri::State<'_, CoreClient>, name: String) -> Result<String, String> {
    let proxy = client.proxy().await.map_err(fmt_err("add_macro"))?;
    proxy.add_macro(&name).await.map_err(fmt_err("add_macro"))
}

/// Delete a Macro from the active Profile.
#[tauri::command]
async fn delete_macro(client: tauri::State<'_, CoreClient>, id: String) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("delete_macro"))?;
    proxy
        .delete_macro(&id)
        .await
        .map_err(fmt_err("delete_macro"))
}

/// Replace a Macro's ordered steps (add / remove / reorder all land here as
/// the full list).
#[tauri::command]
async fn set_macro_steps(
    client: tauri::State<'_, CoreClient>,
    id: String,
    steps: Vec<hidra_ui::MacroStep>,
) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_macro_steps"))?;
    proxy
        .set_macro_steps(&id, steps)
        .await
        .map_err(fmt_err("set_macro_steps"))
}

// ---------------------------------------------------------------- G915 tab

// Ticket #21: the G915 tab's edits are one-liners over the typed proxy,
// exactly like the G502 X tab above — the Core persists and pushes
// (ADR-0004). A failed push surfaces as an error string the frontend turns
// into a toast (spec §6: nothing crashes, nothing is silent).

/// LED brightness edit (0..=100, validated by the Core): persisted + pushed.
#[tauri::command]
async fn set_g915_brightness(
    client: tauri::State<'_, CoreClient>,
    level: u8,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_g915_brightness"))?;
    proxy
        .set_g915_brightness(level)
        .await
        .map_err(fmt_err("set_g915_brightness"))
}

/// Polling-rate edit (1..=8 ms).
#[tauri::command]
async fn set_g915_polling_rate(client: tauri::State<'_, CoreClient>, ms: u8) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_g915_polling_rate"))?;
    proxy
        .set_g915_polling_rate(ms)
        .await
        .map_err(fmt_err("set_g915_polling_rate"))
}

/// G-key binding (G1–G5 / M1–M3 / MR, stable indices 1..=9 → action):
/// persisted + pushed (the standing re-arm writes the device-side divert).
#[tauri::command]
async fn set_g915_gkey_mapping(
    client: tauri::State<'_, CoreClient>,
    key: u16,
    kind: String,
    arg: String,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_g915_gkey_mapping"))?;
    proxy
        .set_g915_gkey_mapping(key, &kind, &arg)
        .await
        .map_err(fmt_err("set_g915_gkey_mapping"))
}

/// Remove a G-key's binding.
#[tauri::command]
async fn clear_g915_gkey_mapping(
    client: tauri::State<'_, CoreClient>,
    key: u16,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("clear_g915_gkey_mapping"))?;
    proxy
        .clear_g915_gkey_mapping(key)
        .await
        .map_err(fmt_err("clear_g915_gkey_mapping"))
}

/// Standard-key binding (host-side capture table; persists only — the capture
/// engine picks the table up at its next start).
#[tauri::command]
async fn set_g915_key_mapping(
    client: tauri::State<'_, CoreClient>,
    key: u16,
    kind: String,
    arg: String,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("set_g915_key_mapping"))?;
    proxy
        .set_g915_key_mapping(key, &kind, &arg)
        .await
        .map_err(fmt_err("set_g915_key_mapping"))
}

/// Remove a standard key's binding.
#[tauri::command]
async fn clear_g915_key_mapping(
    client: tauri::State<'_, CoreClient>,
    key: u16,
) -> Result<(), String> {
    let proxy = client
        .proxy()
        .await
        .map_err(fmt_err("clear_g915_key_mapping"))?;
    proxy
        .clear_g915_key_mapping(key)
        .await
        .map_err(fmt_err("clear_g915_key_mapping"))
}

// ---------------------------------------------------------------- PRO X tab

/// The 10-band EQ gains edit (signed i8 dB; the full vector — the feature has
/// no per-band write): persisted + pushed (the raw V1 wire).
#[tauri::command]
async fn set_prox_eq(client: tauri::State<'_, CoreClient>, gains: Vec<i8>) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_prox_eq"))?;
    proxy
        .set_prox_eq(gains)
        .await
        .map_err(fmt_err("set_prox_eq"))
}

/// Sidetone level edit (0..=100): persisted + pushed (the echo confirms).
#[tauri::command]
async fn set_prox_sidetone(client: tauri::State<'_, CoreClient>, level: u8) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_prox_sidetone"))?;
    proxy
        .set_prox_sidetone(level)
        .await
        .map_err(fmt_err("set_prox_sidetone"))
}

// ------------------------------------------------------- System tab + wizard

// Ticket #22: the System tab's badges and the onboarding wizard's steps are
// one-liners over the typed proxy — the Core owns the fixes (ADR-0006: the
// udev install stays a user-run sudo, the extension install + the linger
// toggle run from the Core). The wizard and the System tab drive the same
// commands (one implementation, two faces).

/// The System tab + wizard's read state: the udev rule / extension / linger /
/// conflict badges, each with its exact fix command.
#[tauri::command]
async fn get_system_state(client: tauri::State<'_, CoreClient>) -> Result<hidra_ui::SystemState, String> {
    let proxy = client.proxy().await.map_err(fmt_err("get_system_state"))?;
    proxy
        .get_system_state()
        .await
        .map_err(fmt_err("get_system_state"))
}

/// The write history (device, feature, result, time).
#[tauri::command]
async fn get_write_history(
    client: tauri::State<'_, CoreClient>,
) -> Result<Vec<hidra_ui::WriteEntryInfo>, String> {
    let proxy = client.proxy().await.map_err(fmt_err("get_write_history"))?;
    proxy
        .get_write_history()
        .await
        .map_err(fmt_err("get_write_history"))
}

/// Fix the udev rule: the Core is rootless (ADR-0006) — this returns the
/// exact single-sudo command for the user to run (the UI shows it to copy).
#[tauri::command]
async fn fix_udev_rule(client: tauri::State<'_, CoreClient>) -> Result<hidra_ui::FixOutcome, String> {
    let proxy = client.proxy().await.map_err(fmt_err("fix_udev_rule"))?;
    proxy
        .fix_udev_rule()
        .await
        .map_err(fmt_err("fix_udev_rule"))
}

/// Fix the extension: re-install the bundled artifact + best-effort enable
/// it in the running Shell (a fresh install warns of the one-time Shell
/// restart).
#[tauri::command]
async fn fix_extension(client: tauri::State<'_, CoreClient>) -> Result<hidra_ui::FixOutcome, String> {
    let proxy = client.proxy().await.map_err(fmt_err("fix_extension"))?;
    proxy
        .fix_extension()
        .await
        .map_err(fmt_err("fix_extension"))
}

/// Set the user's linger state (the wizard's default-on step, checkable
/// off): `loginctl enable-linger` / `disable-linger`.
#[tauri::command]
async fn set_linger(client: tauri::State<'_, CoreClient>, enable: bool) -> Result<hidra_ui::FixOutcome, String> {
    let proxy = client.proxy().await.map_err(fmt_err("set_linger"))?;
    proxy
        .set_linger(enable)
        .await
        .map_err(fmt_err("set_linger"))
}

/// The tray's / the UI's Quit: the Core daemon exits cleanly.
#[tauri::command]
async fn quit(client: tauri::State<'_, CoreClient>) -> Result<(), String> {
    let proxy = client.proxy().await.map_err(fmt_err("quit"))?;
    proxy.quit().await.map_err(fmt_err("quit"))
}

fn fmt_err(what: &str) -> impl Fn(zbus::Error) -> String + '_ {
    move |e| format!("{what} failed: {e}")
}

fn main() {
    tauri::Builder::default()
        // Single instance over D-Bus (r1-C §5.3): a second launch — including
        // the tray's "Open HIDra" activation — focuses the existing window
        // instead of opening a second one.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .manage(CoreClient::new())
        .invoke_handler(tauri::generate_handler![
            snapshot,
            window_list,
            create_profile,
            rename_profile,
            duplicate_profile,
            delete_profile,
            set_active_profile,
            set_profile_bindings,
            set_dpi,
            set_polling_rate,
            set_hires_wheel,
            set_button_mapping,
            clear_button_mapping,
            set_standard_mapping,
            clear_standard_mapping,
            add_macro,
            delete_macro,
            set_macro_steps,
            set_g915_brightness,
            set_g915_polling_rate,
            set_g915_gkey_mapping,
            clear_g915_gkey_mapping,
            set_g915_key_mapping,
            clear_g915_key_mapping,
            set_prox_eq,
            set_prox_sidetone,
            get_system_state,
            get_write_history,
            fix_udev_rule,
            fix_extension,
            set_linger,
            quit
        ])
        .run(tauri::generate_context!())
        .expect("error while running HIDra UI");
}
