//! The Core-side tray icon (ticket #19, spec §6): a permanent
//! StatusNotifierItem owned by the Core's D-Bus service — it **survives UI
//! close** because the Core owns it, not the window.
//!
//! The menu is the quick-switch surface: every Profile (checkmark on the
//! active one, the Default marked), the device batteries (informative
//! lines), "Open HIDra" (D-Bus activation of the UI —
//! `start_service_by_name`, the standard desktop pattern, r1-C §5.3), and
//! "Quit" (the same flag the `Quit` D-Bus method sets, so the daemon exits
//! cleanly).
//!
//! ## Degradation
//!
//! The KSNI stack needs a session bus with a `org.kde.StatusNotifierWatcher`
//! (a StatusNotifier host: GNOME's appindicator extension, KDE, …). Where
//! there is none (a headless container, a bare `dbus-daemon`), `spawn` fails
//! or the watcher never registers: the Core logs it and keeps running — the
//! tray is an affordance, never a requirement (ADR-0003's degradation
//! pattern applied to the tray). The whole module is behind the `tray`
//! feature so headless builds stay dependency-light.

use std::sync::{Arc, Mutex};

use ksni::menu::{CheckmarkItem, Disposition, StandardItem, SubMenu};
use ksni::{Icon, MenuItem, ToolTip, Tray, TrayMethods};

use crate::db::{ConflictInfo, CoreApi, DeviceInfo, ProfileInfo};

/// One Profile line in the tray's quick-switch menu.
#[derive(Debug, Clone)]
pub struct TrayProfile {
    /// Stable Profile id.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Whether this is the Default Profile.
    pub is_default: bool,
    /// Whether this is the currently active Profile.
    pub is_active: bool,
}

impl From<ProfileInfo> for TrayProfile {
    fn from(p: ProfileInfo) -> Self {
        Self {
            id: p.id,
            name: p.name,
            is_default: p.is_default,
            is_active: p.is_active,
        }
    }
}

/// The tray's state: what the menu renders, refreshed by the daemon whenever
/// the Profiles or the Device states move.
#[derive(Debug, Default, Clone)]
pub struct TrayState {
    /// Every Profile (quick-switch lines).
    pub profiles: Vec<TrayProfile>,
    /// The present Devices (battery lines).
    pub devices: Vec<DeviceInfo>,
    /// The competing managers (warning lines).
    pub conflicts: Vec<ConflictInfo>,
}

/// The Core's tray icon: profile quick-switch, device batteries, "Open
/// HIDra", "Quit" (spec §6).
pub struct CoreTray {
    /// The Core API the menu drives (quick-switch = `set_active_profile`,
    /// Quit = the shared quit flag).
    api: Arc<CoreApi>,
    state: Mutex<TrayState>,
    /// Set when the tray's Quit fires: the daemon's run loop watches it and
    /// exits cleanly (the same flag the `Quit` D-Bus method sets).
    quit: Arc<std::sync::atomic::AtomicBool>,
}

impl CoreTray {
    /// Build the tray over the Core API (the daemon owns the `Arc`).
    #[must_use]
    pub fn new(api: Arc<CoreApi>) -> Self {
        let quit = api.quit_flag();
        Self {
            api,
            state: Mutex::new(TrayState::default()),
            quit,
        }
    }

    /// Refresh the menu's data (the daemon calls this whenever the Profiles
    /// or the Device states move; the menu re-renders on the next open).
    pub fn refresh(&self, state: TrayState) {
        *self.state.lock().unwrap() = state;
    }

    /// The current state snapshot (for tests / the daemon's log).
    #[must_use]
    pub fn state(&self) -> TrayState {
        self.state.lock().unwrap().clone()
    }

    /// Run the tray service in the background. Returns `None` when no
    /// StatusNotifier host is reachable (degradation — the Core keeps
    /// running; the tray is an affordance, never a requirement).
    pub async fn spawn(self) -> Option<ksni::Handle<Self>> {
        // Assume the SNI stack may appear later (the Shell finishing its
        // startup): a failed registration routes to `watcher_offline`
        // instead of killing the Core's task.
        match self.assume_sni_available(true).spawn().await {
            Ok(handle) => Some(handle),
            Err(e) => {
                eprintln!("hidra-core: tray not shown ({e}) — the Core keeps running");
                None
            }
        }
    }

    /// Activate a Profile through the Core (the quick-switch: the push is
    /// the Core's job, ADR-0004). Used by the menu's checkmark items and by
    /// tests driving the switch without a host.
    pub async fn activate(&self, id: &str) -> Result<(), crate::db::CoreError> {
        self.api.set_active_profile(id).await
    }
}

impl Tray for CoreTray {
    fn id(&self) -> String {
        "net.netauratech.hidra1".into()
    }

    fn title(&self) -> String {
        "HIDra".into()
    }

    fn icon_name(&self) -> String {
        // A themed icon name (the fallback when no pixmap is rendered);
        // "input-mouse" is present in every standard theme.
        "input-mouse".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        // A minimal 22×22 ARGB32 icon: a filled rounded square in HIDra's
        // accent. A glyph would need a font or an asset file; the square
        // reads fine at tray size and keeps the Core asset-free.
        let size = 22i32;
        let mut data = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            for x in 0..size {
                // Rounded corners: skip the 2×2 corner blocks.
                let corner = (x < 2 || x >= size - 2) && (y < 2 || y >= size - 2);
                if corner {
                    continue;
                }
                let i = ((y * size + x) * 4) as usize;
                // ARGB32, network byte order: A=255, R=0x2E, G=0x9E, B=0xE0.
                data[i] = 0x2E;
                data[i + 1] = 0x9E;
                data[i + 2] = 0xE0;
                data[i + 3] = 0xFF;
            }
        }
        vec![Icon {
            width: size,
            height: size,
            data,
        }]
    }

    fn tool_tip(&self) -> ToolTip {
        let state = self.state.lock().unwrap();
        let active = state
            .profiles
            .iter()
            .find(|p| p.is_active)
            .map(|p| p.name.as_str())
            .unwrap_or("(none)");
        let mut desc = format!("HIDra — active Profile: {active}");
        for d in &state.devices {
            if d.online && !d.battery.is_empty() {
                desc.push_str(&format!("\n{}: {}", d.kind, d.battery));
            } else if !d.online {
                desc.push_str(&format!("\n{}: offline", d.kind));
            }
        }
        ToolTip {
            title: "HIDra".into(),
            description: desc,
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let state = self.state.lock().unwrap();
        let mut items: Vec<MenuItem<Self>> = Vec::new();

        // Profile quick-switch: one checkmark item per Profile (the active
        // one checked), the Default marked.
        if !state.profiles.is_empty() {
            let profiles: Vec<MenuItem<Self>> = state
                .profiles
                .iter()
                .map(|p| {
                    let api = Arc::clone(&self.api);
                    let id = p.id.clone();
                    let mut label = p.name.clone();
                    if p.is_default {
                        label.push_str(" (Default)");
                    }
                    MenuItem::Checkmark(CheckmarkItem {
                        label,
                        checked: p.is_active,
                        activate: Box::new(move |_this| {
                            // Quick-switch: activate through the Core (the
                            // push is the Core's job, ADR-0004). Non-blocking
                            // hand-off — the menu must not freeze.
                            let api = Arc::clone(&api);
                            let id = id.clone();
                            tokio::spawn(async move {
                                let _ = api.set_active_profile(&id).await;
                            });
                        }),
                        ..Default::default()
                    })
                })
                .collect();
            items.push(MenuItem::SubMenu(SubMenu {
                label: "Profile".into(),
                submenu: profiles,
                ..Default::default()
            }));
            items.push(MenuItem::Separator);
        }

        // Device batteries (informative lines).
        for d in &state.devices {
            let label = if d.online && !d.battery.is_empty() {
                format!("{}: {}", d.kind, d.battery)
            } else if d.online {
                format!("{}: battery unknown", d.kind)
            } else {
                format!("{}: offline", d.kind)
            };
            items.push(MenuItem::Standard(StandardItem {
                label,
                enabled: false,
                disposition: Disposition::Informative,
                ..Default::default()
            }));
        }
        if !state.devices.is_empty() {
            items.push(MenuItem::Separator);
        }

        // Conflict badge lines (read-only here; the full error states are T11).
        for c in &state.conflicts {
            items.push(MenuItem::Standard(StandardItem {
                label: format!("Conflict: {} is running ({})", c.name, c.process),
                enabled: false,
                disposition: Disposition::Warning,
                ..Default::default()
            }));
        }
        if !state.conflicts.is_empty() {
            items.push(MenuItem::Separator);
        }

        // "Open HIDra": D-Bus activation of the UI (start_service_by_name —
        // the standard desktop pattern, r1-C §5.3). The UI's own
        // single-instance plugin focuses the existing window on a second
        // launch.
        items.push(MenuItem::Standard(StandardItem {
            label: "Open HIDra".into(),
            activate: Box::new(|_this| {
                tokio::spawn(async {
                    if let Err(e) = open_ui().await {
                        eprintln!("hidra-core: cannot open the UI ({e})");
                    }
                });
            }),
            ..Default::default()
        }));

        // "Quit": the Core's own exit (clean — the connection drops,
        // systemd sees a normal exit).
        let quit = Arc::clone(&self.quit);
        items.push(MenuItem::Standard(StandardItem {
            label: "Quit".into(),
            activate: Box::new(move |_this| {
                quit.store(true, std::sync::atomic::Ordering::SeqCst);
            }),
            ..Default::default()
        }));

        items
    }
}

/// The D-Bus activation of the UI: `start_service_by_name` on the UI's bus
/// name (the `.service` file in `~/.local/share/dbus-1/services/` launches
/// it; the single-instance plugin then focuses the existing window).
async fn open_ui() -> Result<(), Box<dyn std::error::Error>> {
    use zbus::fdo::DBusProxy;
    // `Builder::session` records a missing session bus as a builder error
    // (zbus 6: the error surfaces at `build`, not at the constructor).
    let conn = zbus::connection::Builder::session().build().await?;
    let fdo = DBusProxy::new(&conn).await?;
    let name = zbus::names::WellKnownName::try_from(UI_BUS_NAME)?;
    let reply = fdo.start_service_by_name(name, 0).await?;
    // Anything but "already running / queued" is worth a log line (the UI
    // may legitimately already be up — that is the single-instance path).
    eprintln!("hidra-core: UI activation reply: {reply:?}");
    Ok(())
}
/// The UI's well-known D-Bus name (the activation contract — the
/// `packaging/dbus/net.netauratech.hidra1.ui.service` file claims it).
pub const UI_BUS_NAME: &str = "net.netauratech.hidra1.ui";

/// Build the tray state snapshot from the Core API's current data (the
/// daemon's refresh path: Profiles + devices + conflicts). The D-Bus reads
/// are best-effort: a snapshot renders whatever the API can answer right
/// now (the conflict scan is a cheap /proc walk).
pub async fn snapshot(api: &CoreApi) -> TrayState {
    let profiles = api
        .list_profiles()
        .await
        .map(|ps| ps.into_iter().map(TrayProfile::from).collect())
        .unwrap_or_default();
    let conflicts = api.get_conflicts().await.unwrap_or_else(|_| Vec::new());
    TrayState {
        profiles,
        devices: api.devices_snapshot(),
        conflicts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("hidra-tray-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn the_tray_renders_the_whole_menu_contract() {
        // The menu contract (spec §6): profile quick-switch (active
        // checked, Default marked), batteries, Open HIDra, Quit — all
        // present, in order, without a bus or a host.
        let root = tmp_root("menu");
        let api = Arc::new(CoreApi::new(&root));
        let tray = CoreTray::new(Arc::clone(&api));
        tray.refresh(TrayState {
            profiles: vec![
                TrayProfile {
                    id: "default".into(),
                    name: "Default".into(),
                    is_default: true,
                    is_active: true,
                },
                TrayProfile {
                    id: "gaming".into(),
                    name: "Gaming".into(),
                    is_default: false,
                    is_active: false,
                },
            ],
            devices: vec![DeviceInfo {
                kind: "G502 X".into(),
                serial: "7C61EB01".into(),
                online: true,
                battery: "battery 0x1004: 5600".into(),
                firmware: "MPM 27.00.B0016".into(),
                channel: "/dev/hidraw5".into(),
                receiver: "PowerPlay (c53a)".into(),
            }],
            conflicts: vec![ConflictInfo {
                name: "Solaar".into(),
                process: "solaar".into(),
            }],
        });
        let menu = tray.menu();
        // Profile submenu, separator, battery line, separator, conflict
        // line, separator, Open HIDra, Quit.
        assert!(matches!(menu[0], MenuItem::SubMenu(_)));
        assert!(matches!(menu[1], MenuItem::Separator));
        let MenuItem::Standard(battery) = &menu[2] else {
            panic!("expected the battery line")
        };
        assert!(battery.label.contains("G502 X"));
        assert!(battery.label.contains("5600"));
        assert!(matches!(menu[3], MenuItem::Separator));
        let MenuItem::Standard(conflict) = &menu[4] else {
            panic!("expected the conflict line")
        };
        assert!(conflict.label.contains("Solaar"));
        assert!(matches!(menu[5], MenuItem::Separator));
        let MenuItem::Standard(open) = &menu[6] else {
            panic!("expected Open HIDra")
        };
        assert_eq!(open.label, "Open HIDra");
        let MenuItem::Standard(quit) = &menu[7] else {
            panic!("expected Quit")
        };
        assert_eq!(quit.label, "Quit");
        // The Profile submenu carries the checkmark contract.
        let MenuItem::SubMenu(sub) = &menu[0] else {
            unreachable!()
        };
        assert_eq!(sub.submenu.len(), 2);
        let MenuItem::Checkmark(def) = &sub.submenu[0] else {
            panic!("expected a checkmark item")
        };
        assert!(def.checked, "the active Profile is checked");
        assert!(def.label.contains("(Default)"), "the Default is marked");
        let MenuItem::Checkmark(gaming) = &sub.submenu[1] else {
            panic!("expected a checkmark item")
        };
        assert!(!gaming.checked);
        // The icon is a valid 22×22 ARGB32 pixmap.
        let icons = tray.icon_pixmap();
        assert_eq!(icons.len(), 1);
        assert_eq!(icons[0].data.len(), 22 * 22 * 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn quick_switch_activates_through_the_core() {
        // The quick-switch path: activating a Profile moves the Core's
        // active id (the push itself is the runtime's job — no Devices are
        // wired here, so the push is a no-op and the state move is the
        // observable).
        let root = tmp_root("switch");
        let api = Arc::new(CoreApi::new(&root));
        {
            let manager = crate::profiles::ProfileManager::open(&root);
            manager.create("Gaming").unwrap();
        }
        let tray = CoreTray::new(Arc::clone(&api));
        tray.activate("gaming").await.unwrap();
        assert_eq!(api.get_active_profile().await.unwrap(), "gaming");
        let _ = std::fs::remove_dir_all(&root);
    }
}
