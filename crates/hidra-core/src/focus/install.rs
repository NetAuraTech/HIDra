//! The bundled GNOME Shell extension: first-launch auto-install, version
//! tracking, and Shell activation (ticket #18, ADR-0003).
//!
//! The artifact (`hidra_ext::{extension_metadata, extension_js}`) ships in the
//! repo with its own version ([`hidra_ext::EXTENSION_VERSION`]). At first
//! launch the Core copies it to the user's GNOME Shell extensions directory
//! and records `extension.version` in the global config; a **mismatch** between
//! the recorded version and the bundled one (or a missing artifact on disk)
//! triggers a **re-install**. Activating it in the running Shell goes through
//! D-Bus `org.gnome.Shell.Extensions` — best-effort, because activating a
//! freshly copied extension needs a one-time Shell restart the user is warned
//! of (spec §7).
//!
//! Everything here degrades gracefully: a failed install (no `~/.local`, a
//! read-only home, no Shell at all) is an [`InstallOutcome::Failed`], never a
//! crash — the Core keeps running with per-app switching off (ADR-0003).

use std::path::Path;

use crate::config::{ConfigStore, StoreError};

/// The D-Bus service the running GNOME Shell exposes to install/enable
/// extensions (spec §7: "copy + D-Bus `org.gnome.Shell.Extensions` activate").
pub const SHELL_EXTENSIONS_BUS: &str = "org.gnome.Shell.Extensions";
/// The object path of that service.
pub const SHELL_EXTENSIONS_PATH: &str = "/org/gnome/Shell/Extensions";
/// The interface name of that service.
pub const SHELL_EXTENSIONS_INTERFACE: &str = "org.gnome.Shell.Extensions";

/// What a first-launch (or re-)install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The installed artifact already matches the bundled version.
    UpToDate {
        /// The version both sides carry.
        version: String,
    },
    /// The artifact was (re-)installed — the user must restart GNOME Shell
    /// **once** before the extension loads (spec §7).
    Installed {
        /// The version now installed.
        version: String,
    },
    /// The install could not complete (no writable extensions directory,
    /// …). Per-app switching stays off; the Core keeps running.
    Failed(String),
}

impl InstallOutcome {
    /// Whether the install (re-)wrote the artifact and thus owes the user a
    /// one-time Shell restart.
    #[must_use]
    pub fn needs_shell_restart(&self) -> bool {
        matches!(self, Self::Installed { .. })
    }
}

/// Whether the bundled artifact is present on disk at `target` (both files).
#[must_use]
pub fn artifact_present(target: &Path) -> bool {
    target.join("metadata.json").is_file() && target.join("extension.js").is_file()
}

/// Copy the bundled artifact (metadata.json + extension.js) into `target`.
/// Creates the directory when needed. Pure file operation — no Shell involved.
pub fn write_artifact(target: &Path) -> Result<(), StoreError> {
    std::fs::create_dir_all(target)?;
    std::fs::write(
        target.join("metadata.json"),
        hidra_ext::extension_metadata(),
    )?;
    std::fs::write(target.join("extension.js"), hidra_ext::extension_js())?;
    Ok(())
}

/// The first-launch ensure-installed: compare the config's recorded
/// `extension.version` against the bundled [`hidra_ext::EXTENSION_VERSION`]
/// and the artifact on disk; re-install on any mismatch or absence, and record
/// the new version in the global config.
///
/// Idempotent: when the installed version matches and the artifact is present
/// this is an [`InstallOutcome::UpToDate`] and writes nothing.
pub fn ensure_installed(store: &ConfigStore, target: &Path) -> InstallOutcome {
    let bundled = hidra_ext::EXTENSION_VERSION;
    let mut global = match store.load_global() {
        Ok(g) => g,
        Err(e) => return InstallOutcome::Failed(e.to_string()),
    };
    let recorded = global.extension.version.as_deref();
    let needs_install = recorded != Some(bundled) || !artifact_present(target);
    if !needs_install {
        return InstallOutcome::UpToDate {
            version: bundled.to_string(),
        };
    }
    if let Err(e) = write_artifact(target) {
        return InstallOutcome::Failed(format!("cannot write the extension artifact: {e}"));
    }
    global.extension.installed = true;
    global.extension.version = Some(bundled.to_string());
    if let Err(e) = store.save_global(&global) {
        // The artifact is on disk but the config could not record it: report
        // the failure (the next launch re-installs — harmless, idempotent).
        return InstallOutcome::Failed(format!("cannot record the extension version: {e}"));
    }
    InstallOutcome::Installed {
        version: bundled.to_string(),
    }
}

/// Best-effort activation of the extension in the **running** GNOME Shell via
/// D-Bus `org.gnome.Shell.Extensions` (`EnableExtension`).
///
/// Connects to the session bus (or the explicit `address` — the CI smoke /
/// private-bus path) and asks the Shell to enable the UUID. A freshly copied
/// extension is not always visible to the running Shell, so this can fail even
/// when the install succeeded — that is exactly why the user is warned of the
/// one-time Shell restart (spec §7). Returns `Ok(())` only when the Shell
/// acknowledged the call.
pub async fn enable_in_shell(address: Option<&str>) -> Result<(), String> {
    let builder = match address {
        Some(addr) => zbus::connection::Builder::address(addr),
        None => zbus::connection::Builder::session(),
    };
    let conn = builder
        .method_timeout(std::time::Duration::from_secs(5))
        .build()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;
    conn.call_method(
        // The Shell's own service: org.gnome.Shell owns the
        // org.gnome.Shell.Extensions interface at SHELL_EXTENSIONS_PATH.
        Some(SHELL_EXTENSIONS_BUS),
        SHELL_EXTENSIONS_PATH,
        Some(SHELL_EXTENSIONS_INTERFACE),
        "EnableExtension",
        &(hidra_ext::EXTENSION_UUID,),
    )
    .await
    .map_err(|e| format!("Shell refused to enable the extension: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "hidra-extinstall-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn first_launch_installs_the_artifact_and_records_the_version() {
        let root = tmp_root("first");
        let target = root.join("ext");
        let store = ConfigStore::open(&root);
        let outcome = ensure_installed(&store, &target);
        assert_eq!(
            outcome,
            InstallOutcome::Installed {
                version: hidra_ext::EXTENSION_VERSION.to_string()
            },
            "the first launch installs the bundled artifact"
        );
        assert!(
            outcome.needs_shell_restart(),
            "a fresh install owes the restart"
        );
        // The artifact is on disk, complete.
        assert!(target.join("metadata.json").is_file());
        assert!(target.join("extension.js").is_file());
        // The version is tracked in the global config.
        let global = store.load_global().unwrap();
        assert!(global.extension.installed);
        assert_eq!(
            global.extension.version.as_deref(),
            Some(hidra_ext::EXTENSION_VERSION)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_second_launch_is_up_to_date_and_writes_nothing() {
        let root = tmp_root("second");
        let target = root.join("ext");
        let store = ConfigStore::open(&root);
        ensure_installed(&store, &target);
        let outcome = ensure_installed(&store, &target);
        assert_eq!(
            outcome,
            InstallOutcome::UpToDate {
                version: hidra_ext::EXTENSION_VERSION.to_string()
            }
        );
        assert!(!outcome.needs_shell_restart());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_version_mismatch_triggers_a_reinstall() {
        // The bundled version moved (a Core upgrade): the recorded version no
        // longer matches → re-install, even though an artifact is present.
        let root = tmp_root("mismatch");
        let target = root.join("ext");
        let store = ConfigStore::open(&root);
        ensure_installed(&store, &target);
        {
            let mut global = store.load_global().unwrap();
            global.extension.version = Some("0.0.1".into()); // an old install
            store.save_global(&global).unwrap();
        }
        let outcome = ensure_installed(&store, &target);
        assert!(
            matches!(outcome, InstallOutcome::Installed { .. }),
            "a version mismatch re-installs: {outcome:?}"
        );
        let global = store.load_global().unwrap();
        assert_eq!(
            global.extension.version.as_deref(),
            Some(hidra_ext::EXTENSION_VERSION),
            "the re-install records the new version"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_artifact_is_reinstalled_even_when_the_version_matches() {
        // The user deleted the extension directory: the config still says
        // installed, but the artifact is gone → re-install.
        let root = tmp_root("missing");
        let target = root.join("ext");
        let store = ConfigStore::open(&root);
        ensure_installed(&store, &target);
        std::fs::remove_dir_all(&target).unwrap();
        let outcome = ensure_installed(&store, &target);
        assert!(matches!(outcome, InstallOutcome::Installed { .. }));
        assert!(artifact_present(&target));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_installed_artifact_carries_the_contract() {
        // The copied files are the real artifact: metadata.json names the
        // UUID + version, extension.js implements the D-Bus contract.
        let root = tmp_root("artifact");
        let target = root.join("ext");
        let store = ConfigStore::open(&root);
        ensure_installed(&store, &target);
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(target.join("metadata.json")).unwrap())
                .unwrap();
        assert_eq!(meta["uuid"], hidra_ext::EXTENSION_UUID);
        assert_eq!(meta["version"], hidra_ext::EXTENSION_VERSION);
        let js = std::fs::read_to_string(target.join("extension.js")).unwrap();
        assert!(js.contains(hidra_ext::FOCUS_BUS_NAME));
        assert!(js.contains(hidra_ext::FOCUS_GET_METHOD));
        assert!(js.contains(hidra_ext::FOCUS_CHANGED_SIGNAL));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unwritable_target_fails_without_panicking() {
        // Degradation: a target that cannot be written (a file in its place)
        // is a Failed outcome — the Core keeps running (ADR-0003).
        let root = tmp_root("unwritable");
        std::fs::create_dir_all(&root).unwrap();
        let blocker = root.join("blocked");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let store = ConfigStore::open(&root);
        let outcome = ensure_installed(&store, &blocker.join("ext"));
        assert!(matches!(outcome, InstallOutcome::Failed(_)), "{outcome:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
