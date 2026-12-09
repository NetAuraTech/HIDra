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
            quit
        ])
        .run(tauri::generate_context!())
        .expect("error while running HIDra UI");
}
