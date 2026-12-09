//! The bundled GNOME Shell extension and the focus D-Bus contract it exposes.
//!
//! GNOME (Mutter) on Wayland does not let ordinary clients see which window is
//! focused, and it implements neither `wlr-foreign-toplevel` nor a
//! focused-window portal (research r1-B §3). The only way to read the focused
//! window there is a **privileged GNOME Shell extension**. This crate owns:
//!
//! 1. The extension artifact itself — `metadata.json` and `extension.js`,
//!    the files the Core copies to `~/.local/share/gnome-shell/extensions/`
//!    at first launch (spec §7, ADR-0003). The JS follows the OpenLogi
//!    pattern: a `Gio.DBusExportedObject` on the session bus, driven by
//!    `global.display`'s `notify::focus-window`, publishing
//!    `Meta.Window.get_wm_class()` — which is the same identifier X11 and
//!    XWayland report, so a Binding works across session types.
//! 2. The D-Bus contract the artifact advertises ([`FOCUS_BUS_NAME`],
//!    [`FOCUS_OBJECT_PATH`, the `GetFocusedWmClass` method and the
//!    `FocusedWmClassChanged` signal) — the stable seam the Core's
//!    `hidra_core::focus::FocusProvider` backend binds to, and the
//!    `org.gnome.Shell.Extensions` coordinates the Core uses to install +
//!    enable the extension (`ExtensionUuid`, [`extension_dir`]).
//!
//! ## Degradation
//!
//! Without the extension the Core degrades to per-app switching off while
//! everything else still works (spec §3, ADR-0003). The Core never crashes for
//! a missing extension; it reports the install state in the UI.

use std::fmt::Write as _;

/// The extension's UUID — its directory name under
/// `~/.local/share/gnome-shell/extensions/` and the identity `org.gnome.Shell.Extensions`
/// enables.
pub const EXTENSION_UUID: &str = "hidra-focus@netauratech.net";

/// The artifact's own version, tracked in the global config (`extension.version`):
/// a mismatch against the installed copy triggers a re-install (spec §7).
/// Bump together with [`extension_metadata`]'s `version` field.
pub const EXTENSION_VERSION: &str = "0.1.0";

/// The GNOME Shell releases this artifact declares support for (spec: 45+).
pub const SHELL_VERSIONS: &str = "45..=52";

/// The well-known D-Bus bus name the extension owns while active.
pub const FOCUS_BUS_NAME: &str = "net.netauratech.hidra.Focus";

/// The object path the focus interface is served at.
pub const FOCUS_OBJECT_PATH: &str = "/net/netauratech/hidra/Focus";

/// The D-Bus interface name (equal to the bus name, per the desktop pattern).
pub const FOCUS_INTERFACE: &str = "net.netauratech.hidra.Focus";

/// The method that returns the focused window's WM_CLASS.
///
/// Returns the WM_CLASS string, or an empty string when no window is focused.
pub const FOCUS_GET_METHOD: &str = "GetFocusedWmClass";

/// The method that returns the WM_CLASS of every normal window currently
/// open (the Binding editor's autocomplete source — spec §6: "autocomplete
/// from currently-open apps via the extension").
///
/// Returns the array of WM_CLASS strings (deduplicated, may be empty when no
/// normal window is open or the Shell exposes none).
pub const FOCUS_WINDOW_LIST_METHOD: &str = "GetWindowList";

/// The signal emitted whenever the focused WM_CLASS changes (payload: the new
/// WM_CLASS; empty string = nothing focused).
pub const FOCUS_CHANGED_SIGNAL: &str = "FocusedWmClassChanged";

/// The per-user GNOME Shell extensions directory the Core installs the
/// artifact into.
#[must_use]
pub fn extension_dir() -> std::path::PathBuf {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    home.join(".local/share/gnome-shell/extensions")
        .join(EXTENSION_UUID)
}

/// The GNOME extension `metadata.json`. The shell-version range tracks the
/// supported GNOME releases (r1-B §3: the OpenLogi model uses 45..=50).
#[must_use]
pub fn extension_metadata() -> String {
    let mut shell_versions = String::new();
    let (lo, hi) = SHELL_VERSIONS
        .split_once("..=")
        .map(|(lo, hi)| (lo.trim_start_matches('>'), hi))
        .unwrap_or(("45", "52"));
    let lo: u32 = lo.parse().unwrap_or(45);
    let hi: u32 = hi.parse().unwrap_or(52);
    for v in lo..=hi {
        let _ = write!(shell_versions, "\"{v}\", ");
    }
    // Drop the trailing ", " so the JSON array is well-formed.
    shell_versions.truncate(shell_versions.len().saturating_sub(2));

    format!(
        r#"{{
  "uuid": "{EXTENSION_UUID}",
  "name": "HIDra Focus",
  "description": "Exposes the focused window's WM_CLASS over D-Bus ({FOCUS_BUS_NAME}) for HIDra per-app Profiles.",
  "version": "{EXTENSION_VERSION}",
  "shell-version": [{shell_versions}]
}}"#
    )
}

/// The extension's `extension.js` — the whole GNOME Shell side of the
/// contract. ESM module style; targets GNOME Shell 45+.
///
/// The pattern is the OpenLogi one (r1-B §3.2b):
/// - export a `Gio.DBusExportedObject` on the session bus at [`FOCUS_OBJECT_PATH`];
/// - own the [`FOCUS_BUS_NAME`] well-known name;
/// - on `global.display`'s `notify::focus-window`, read the focused window's
///   WM_CLASS and emit [`FOCUS_CHANGED_SIGNAL`];
/// - answer [`FOCUS_GET_METHOD`] with the current WM_CLASS (empty = nothing
///   focused), which closes the startup race (a client subscribes, then reads
///   the snapshot).
#[must_use]
pub fn extension_js() -> String {
    format!(
        r#"// HIDra Focus — bundled GNOME Shell extension (HIDra ticket #18, ADR-0003).
//
// Exports the focused window's WM_CLASS over the session D-Bus and signals
// every focus change, so HIDra's Core can Activate the bound Profile per
// application on GNOME Wayland — where the focused window is otherwise not
// visible to ordinary clients (Mutter implements neither wlr-foreign-toplevel
// nor a focused-window portal, and org.gnome.Shell.Eval is disabled by
// default).
//
// WM_CLASS — not the .desktop id — so the identifier matches X11 and XWayland
// (XWayland apps keep their WM_CLASS through the passthrough), keeping one
// Binding key across session types. No window titles, contents, or input are
// read. ESM module style; targets GNOME Shell 45+.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {{Extension}} from 'resource:///org/gnome/shell/extensions/extension.js';

const DBUS_NAME = '{FOCUS_BUS_NAME}';
const DBUS_PATH = '{FOCUS_OBJECT_PATH}';
const DBUS_INTERFACE = `
<node>
  <interface name="{FOCUS_INTERFACE}">
    <method name="{FOCUS_GET_METHOD}">
      <arg type="s" direction="out" name="wmClass"/>
    </method>
    <method name="{FOCUS_WINDOW_LIST_METHOD}">
      <arg type="as" direction="out" name="wmClasses"/>
    </method>
    <signal name="{FOCUS_CHANGED_SIGNAL}">
      <arg type="s" name="wmClass"/>
    </signal>
  </interface>
</node>`;

export default class HidraFocusExtension extends Extension {{
    enable() {{
        this._dbus = Gio.DBusExportedObject.wrapJSObject(DBUS_INTERFACE, this);
        this._dbus.export(Gio.DBus.session, DBUS_PATH);
        this._nameId = Gio.bus_own_name_on_connection(
            Gio.DBus.session,
            DBUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null,
            null);
        this._focusChangedId = global.display.connect(
            'notify::focus-window',
            () => this._emitFocusedWmClassChanged());
        // Publish the current focus immediately: a client that subscribed
        // before the extension enabled gets the state without waiting for the
        // next transition.
        this._emitFocusedWmClassChanged();
    }}

    disable() {{
        if (this._focusChangedId) {{
            global.display.disconnect(this._focusChangedId);
            this._focusChangedId = 0;
        }}
        if (this._nameId) {{
            Gio.bus_unown_name(this._nameId);
            this._nameId = 0;
        }}
        if (this._dbus) {{
            this._dbus.unexport();
            this._dbus = null;
        }}
    }}

    // D-Bus method {FOCUS_GET_METHOD}.
    {FOCUS_GET_METHOD}() {{
        const win = global.display.focus_window;
        if (!win)
            return '';
        return win.get_wm_class() || '';
    }}

    // D-Bus method {FOCUS_WINDOW_LIST_METHOD} — the WM_CLASS of every normal
    // window currently open (deduplicated; the Binding editor's autocomplete
    // source, spec §6). The Shell's window list is read defensively: a null
    // result (an unsupported Mutter version) reads as an empty list.
    {FOCUS_WINDOW_LIST_METHOD}() {{
        try {{
            const wins = global.display.get_window_list().filter(
                (w) => w && w.get_window_type() === Meta.WindowType.NORMAL);
            const seen = new Set();
            const out = [];
            for (const w of wins) {{
                const id = w.get_wm_class();
                if (id && !seen.has(id)) {{
                    seen.add(id);
                    out.push(id);
                }}
            }}
            return out;
        }} catch (e) {{
            return [];
        }}
    }}

    _emitFocusedWmClassChanged() {{
        if (this._dbus) {{
            this._dbus.emit_signal(
                '{FOCUS_CHANGED_SIGNAL}',
                new GLib.Variant('(s)', [this.{FOCUS_GET_METHOD}()]));
        }}
    }}
}}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_contract_is_stable_and_well_formed() {
        // The contract is the seam the Core's FocusProvider binds to; these
        // constants must not drift silently.
        assert_eq!(FOCUS_BUS_NAME, "net.netauratech.hidra.Focus");
        assert_eq!(FOCUS_OBJECT_PATH, "/net/netauratech/hidra/Focus");
        assert_eq!(FOCUS_GET_METHOD, "GetFocusedWmClass");
        assert_eq!(FOCUS_WINDOW_LIST_METHOD, "GetWindowList");
        assert_eq!(FOCUS_CHANGED_SIGNAL, "FocusedWmClassChanged");
        assert_eq!(EXTENSION_UUID, "hidra-focus@netauratech.net");
    }

    #[test]
    fn extension_metadata_is_valid_json_and_names_the_uuid() {
        let meta = extension_metadata();
        let v: serde_json::Value = serde_json::from_str(&meta).expect("metadata is valid JSON");
        assert_eq!(v["uuid"], EXTENSION_UUID);
        assert_eq!(v["version"], EXTENSION_VERSION);
        let shells = v["shell-version"].as_array().unwrap();
        assert!(!shells.is_empty());
        // The declared range starts at 45 (the spec's floor) and its last
        // entry is the upper bound.
        assert_eq!(shells[0], "45");
        assert!(shells.contains(&serde_json::json!("45")));
        assert!(shells.contains(&serde_json::json!("50")));
    }

    #[test]
    fn extension_js_implements_the_whole_contract() {
        // The artifact must publish every piece of the contract on the bus:
        // the bus name, the object path, the interface, the method and the
        // signal — plus the focus hook that drives it.
        let js = extension_js();
        assert!(js.contains(&format!("const DBUS_NAME = '{FOCUS_BUS_NAME}';")));
        assert!(js.contains(&format!("const DBUS_PATH = '{FOCUS_OBJECT_PATH}';")));
        assert!(js.contains(&format!("<interface name=\"{FOCUS_INTERFACE}\">")));
        assert!(js.contains(&format!("<method name=\"{FOCUS_GET_METHOD}\">")));
        assert!(js.contains(&format!("<method name=\"{FOCUS_WINDOW_LIST_METHOD}\">")));
        assert!(js.contains(&format!("<signal name=\"{FOCUS_CHANGED_SIGNAL}\">")));
        assert!(
            js.contains("get_window_list()"),
            "the window-list method reads the Shell's window list"
        );
        assert!(js.contains("notify::focus-window"));
        assert!(js.contains("get_wm_class()"));
        assert!(js.contains("Gio.DBusExportedObject.wrapJSObject"));
        assert!(js.contains("bus_own_name_on_connection"));
        // The ESM extension entry point GNOME Shell loads.
        assert!(js.contains("export default class HidraFocusExtension extends Extension"));
    }

    #[test]
    fn extension_dir_is_under_the_user_extensions_root() {
        let dir = extension_dir();
        assert!(dir.ends_with(
            std::path::Path::new(".local/share/gnome-shell/extensions").join(EXTENSION_UUID)
        ));
    }
}
