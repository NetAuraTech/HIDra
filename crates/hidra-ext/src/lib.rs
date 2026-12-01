//! The bundled GNOME Shell extension and the focus D-Bus contract it exposes.
//!
//! GNOME (Mutter) on Wayland does not let ordinary clients see which window is
//! focused, and it implements neither `wlr-foreign-toplevel` nor a
//! focused-window portal (research r1-C §3.6). The only way to read the focused
//! window there is a **privileged GNOME Shell extension**. This crate owns:
//!
//! 1. The D-Bus contract the extension advertises ([`FOCUS_BUS_NAME`],
//!    [`FOCUS_OBJECT_PATH`], the `GetFocusedWmClass` method and the
//!    `FocusedWmClassChanged` signal) — the stable seam the Core's
//!    [`hidra_core::focus::FocusProvider`] backend binds to.
//! 2. The extension artifact itself (`metadata.json`, `extension.js`,
//!    `service file`) that is auto-installed at first launch (spec §7).
//!
//! ## Degradation
//!
//! Without the extension the Core degrades to per-app switching off while
//! everything else still works (spec §3, ADR-0003). The Core never crashes for
//! a missing extension; it reports the install state in the UI.
//!
//! The extension JS is a v1 placeholder that is wired to the contract below;
//! it runs in the GNOME Shell process and is not executed in CI.

use std::fmt::Write as _;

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

/// The signal emitted whenever the focused WM_CLASS changes (payload: the new
/// WM_CLASS).
pub const FOCUS_CHANGED_SIGNAL: &str = "FocusedWmClassChanged";

/// The extension's D-Bus service activation file, as installed to
/// `~/.local/share/dbus-1/services/`. Lets a client `start_service_by_name` the
/// extension's bus name.
#[must_use]
pub fn focus_service_file() -> String {
    format!(
        "[D-Bus]\nName={FOCUS_BUS_NAME}\nExec=\n"
    )
}

/// The GNOME extension `metadata.json`. The shell-version range tracks the
/// supported GNOME releases (r1-C §3.6: the OpenLogi model uses 45..=50).
#[must_use]
pub fn extension_metadata() -> String {
    let mut shell_versions = String::new();
    for v in 45..=52 {
        let _ = write!(shell_versions, "{v:?}, ");
    }
    shell_versions.pop();
    shell_versions.pop();

    format!(
        r#"{{
  "uuid": "hidra-focus@netauratech.net",
  "name": "HIDra Focus",
  "description": "Exposes the focused window's WM_CLASS over D-Bus ({FOCUS_BUS_NAME}) for HIDra.",
  "version": "0.1.0",
  "shell-version": ["45", "46", "47", "48", "49", "50", "51", "52"],
  "main": "extension.js"
}}"#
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
        assert_eq!(FOCUS_CHANGED_SIGNAL, "FocusedWmClassChanged");
    }

    #[test]
    fn service_file_names_the_focus_bus_name() {
        let svc = focus_service_file();
        assert!(svc.starts_with("[D-Bus]"));
        assert!(svc.contains(&format!("Name={FOCUS_BUS_NAME}")));
    }

    #[test]
    fn extension_metadata_is_valid_json_and_names_the_uuid() {
        let meta = extension_metadata();
        let v: serde_json::Value = serde_json::from_str(&meta).expect("metadata is valid JSON");
        assert_eq!(v["uuid"], "hidra-focus@netauratech.net");
        assert_eq!(v["main"], "extension.js");
        assert!(!v["shell-version"].as_array().unwrap().is_empty());
    }
}
