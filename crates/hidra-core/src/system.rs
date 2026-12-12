//! The System tab + onboarding wizard's backend (ticket #22): the four
//! checklist states (udev rule / GNOME extension / linger / competing manager)
//! and the fixes the System tab's buttons run.
//!
//! One implementation, two faces (ticket #22): the onboarding wizard and the
//! permanent System tab both drive the same Core D-Bus methods, which all
//! land here — no status logic is duplicated.
//!
//! The statuses are **injected facts**, not probes run inside a D-Bus call
//! (the same shape as [`crate::focus::PerAppState`] — the daemon's device
//! task moves it, the interface reads it):
//!
//! - the udev rule + linger states are filesystem facts the daemon refreshes
//!   (a fresh probe on every read would be cheap today, but the injected
//!   state keeps the D-Bus surface hermetic and testable through the seams);
//! - the extension's Shell reachability is the daemon's focus task's
//!   verdict, mirrored into the per-app state;
//! - the conflict check reads the process table through the
//!   [`ProcessList`](crate::detection::managers::ProcessList) seam (the
//!   in-memory fake drives it in tests);
//! - the linger fix runs `loginctl` through the [`CommandRunner`] seam.
//!
//! Fixes (ADR-0006 — the single sudo, the exact command the UI shows):
//!
//! - **udev rule** — install `packaging/udev/70-hidra.rules` into
//!   `/etc/udev/rules.d/` and reload/trigger udev. The install step needs a
//!   `sudo` (the Core is rootless), so [`SystemStatus::fix_udev`] reports the
//!   exact command for the user to run rather than attempting a privileged
//!   write.
//! - **extension** — copy the bundled artifact into the user's GNOME Shell
//!   extensions dir (no root) and best-effort enable it in the running Shell
//!   (`focus::install::ensure_installed` + `enable_in_shell`).
//! - **linger** — `loginctl enable-linger` / `disable-linger` (no root for
//!   the user's own linger).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::config::ConfigStore;

/// The udev rule the deliverable ships (ADR-0006; the file header carries the
/// same install commands).
pub const UDEV_RULE_NAME: &str = "70-hidra.rules";

/// The udev rule's installed location.
pub const UDEV_RULE_DIR: &str = "/etc/udev/rules.d";

/// The exact single-sudo install commands (ADR-0006; the same text the
/// capture path and the rule's header print — the System tab's red banner
/// shows this verbatim to copy).
pub const UDEV_INSTALL_COMMANDS: &str = "sudo install -Dm 0644 packaging/udev/70-hidra.rules /etc/udev/rules.d/\nsudo udevadm control --reload-rules && sudo udevadm trigger";

/// The exact linger-enable command (`loginctl enable-linger <user>` — ADR-0006
/// / spec §7: the Core survives logoff / headless).
pub fn linger_enable_command(user: &str) -> String {
    format!("loginctl enable-linger {user}")
}

/// The exact linger-disable command.
pub fn linger_disable_command(user: &str) -> String {
    format!("loginctl disable-linger {user}")
}

/// The directory systemd-logind drops the linger marker in
/// (`/var/lib/systemd/linger/<user>`).
pub const LINGER_DIR: &str = "/var/lib/systemd/linger";

/// The process-table seam the conflict check reads (the same trait
/// `detection::managers` defines — the detection module owns the /proc scan).
pub use crate::detection::managers::ProcessList;

/// The commands the fixes run. The production backend shells out; the tests
/// wire an in-memory fake (the single test seam — observe external behavior
/// only, never mock internals).
pub trait CommandRunner: Send + Sync {
    /// Run one command (args only, no shell). `Ok(())` when it exits 0.
    fn run(&mut self, program: &str, args: &[&str]) -> Result<(), String>;
}

/// The production [`CommandRunner`]: `std::process::Command`.
#[derive(Debug, Default)]
pub struct ShellRunner;

impl CommandRunner for ShellRunner {
    fn run(&mut self, program: &str, args: &[&str]) -> Result<(), String> {
        let status = std::process::Command::new(program)
            .args(args)
            .status()
            .map_err(|e| format!("{program}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program} exited with {status}"))
        }
    }
}

/// The System tab + wizard's read state: the four checklist badges, each with
/// its exact fix (the UI renders a ✅/⚠️ badge per field and a **Fix** button
/// carrying `*_fix` when the state is ⚠️).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct SystemState {
    /// Whether `/etc/udev/rules.d/70-hidra.rules` is installed.
    pub udev_rule: bool,
    /// The udev rule's exact fix (the single sudo — ADR-0006; `""` when the
    /// rule is installed).
    pub udev_fix: String,
    /// Whether the bundled GNOME extension artifact is on disk.
    pub extension_installed: bool,
    /// The bundled extension's version (the UI's label).
    pub extension_version: String,
    /// Whether the focus extension is reachable in the running Shell
    /// (per-app switching live — mirrors the per-app state).
    pub extension_reachable: bool,
    /// Whether linger is enabled for the current user.
    pub linger: bool,
    /// The exact linger fix command (`""` when linger is already enabled).
    pub linger_fix: String,
    /// Whether a competing HID++ manager is running.
    pub conflict: bool,
}

/// One fix outcome as the D-Bus surface reports it to the UI.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, zbus::Type)]
pub struct FixOutcome {
    /// What happened: `"installed"` / `"enabled"` / `"disabled"` /
    /// `"already"` (nothing had to change) / `"command"` (the fix is a
    /// command the user must run — the udev sudo).
    pub status: String,
    /// The follow-up the user must do (e.g. the one-time Shell restart
    /// warning, `""` when none).
    pub message: String,
}

/// The shared, injected checklist state (the daemon holds it; the D-Bus
/// interface and the fixes read it). The host facts (the udev rule, the
/// linger marker) are **injected facts** (ticket #24 / T13): the two bools are
/// probed live from the filesystem at construction (the production path) and
/// the tests inject them through the setters, so the host's own linger / udev
/// state never decides a test's outcome — the same seam reasoning as the
/// [`ProcessList`] / [`CommandRunner`] seams.
pub struct Checklist {
    /// The current user whose linger state is read / fixed (`loginctl`'s
    /// argument).
    user: String,
    /// Where the bundled extension artifact is checked / installed.
    ext_target: PathBuf,
    /// The udev rule's on-disk presence (injected fact — see the struct docs).
    udev_rule: bool,
    /// The linger state of `user` (injected fact — see the struct docs).
    linger: bool,
}

impl Checklist {
    /// A fresh checklist over the production seams: the user is `$USER`
    /// (or `"root"`), the extension target is the user's GNOME Shell
    /// extensions dir, and the host facts are probed live from the filesystem
    /// (the production path). The tests build over [`Self::with_udev_rule`] /
    /// [`Self::with_linger`] instead.
    #[must_use]
    pub fn new() -> Self {
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_else(|_| "root".to_string());
        let udev_rule = std::path::Path::new(UDEV_RULE_DIR)
            .join(UDEV_RULE_NAME)
            .exists();
        let linger = std::path::Path::new(LINGER_DIR).join(&user).exists();
        Self {
            user,
            ext_target: hidra_ext::extension_dir(),
            udev_rule,
            linger,
        }
    }

    /// A checklist over an explicit user + extension target (tests).
    #[must_use]
    pub fn with_user(mut self, user: impl Into<String>) -> Self {
        self.user = user.into();
        self
    }

    /// A checklist with an explicit extension target (tests).
    #[must_use]
    pub fn with_ext_target(mut self, target: impl Into<PathBuf>) -> Self {
        self.ext_target = target.into();
        self
    }

    /// Inject the udev rule's presence (ticket #24 / T13): the D-Bus + lib
    /// tests wire an explicit value so the dev host's installed rule never
    /// decides a test's outcome. The daemon leaves the live probe.
    #[must_use]
    pub fn with_udev_rule(mut self, installed: bool) -> Self {
        self.udev_rule = installed;
        self
    }

    /// Inject the linger state (ticket #24 / T13): the D-Bus + lib tests wire
    /// an explicit value so the dev host's enabled linger never decides a
    /// test's outcome. The daemon leaves the live probe.
    #[must_use]
    pub fn with_linger(mut self, enabled: bool) -> Self {
        self.linger = enabled;
        self
    }

    /// The udev rule's on-disk presence (the injected fact).
    #[must_use]
    pub fn udev_rule_installed(&self) -> bool {
        self.udev_rule
    }

    /// The linger state of `self.user` (the injected fact).
    #[must_use]
    pub fn linger_enabled(&self) -> bool {
        self.linger
    }

    /// The current user's name (the linger fix's argument).
    #[must_use]
    pub fn user(&self) -> &str {
        &self.user
    }

    /// Whether the bundled extension artifact is on disk.
    #[must_use]
    pub fn extension_installed(&self) -> bool {
        crate::focus::install::artifact_present(&self.ext_target)
    }

    /// The extension target directory (the fixes install into it).
    #[must_use]
    pub fn ext_target(&self) -> &std::path::Path {
        &self.ext_target
    }

    /// The full read state over the injected checklist + the probed conflict
    /// set + the per-app (extension reachability) verdict.
    pub fn state(
        &self,
        conflict: bool,
        extension_reachable: bool,
        extension_installed: bool,
    ) -> SystemState {
        SystemState {
            udev_rule: self.udev_rule_installed(),
            udev_fix: if self.udev_rule_installed() {
                String::new()
            } else {
                UDEV_INSTALL_COMMANDS.to_string()
            },
            extension_installed,
            extension_version: hidra_ext::EXTENSION_VERSION.to_string(),
            extension_reachable,
            linger: self.linger_enabled(),
            linger_fix: if self.linger_enabled() {
                String::new()
            } else {
                linger_enable_command(self.user())
            },
            conflict,
        }
    }

    /// Fix the udev rule: **offer** the exact single-sudo command (the Core
    /// is rootless — ADR-0006 keeps the privileged write with the user).
    pub fn fix_udev(&self, store: &ConfigStore) -> Result<FixOutcome, String> {
        if self.udev_rule_installed() {
            return Ok(FixOutcome {
                status: "already".to_string(),
                message: "The udev rule is installed.".to_string(),
            });
        }
        // Record the intent in the global config (best-effort: the disk probe
        // stays the truth; the flag only feeds the UI's hint).
        if let Ok(mut global) = store.load_global() {
            global.udev_rule = true;
            let _ = store.save_global(&global);
        }
        Ok(FixOutcome {
            status: "command".to_string(),
            message: format!(
                "Run the single sudo, then replug the Devices:\n{UDEV_INSTALL_COMMANDS}"
            ),
        })
    }

    /// Fix the extension: (re-)install the bundled artifact and best-effort
    /// enable it in the running Shell (no root — the user's extensions dir).
    /// A fresh install warns of the one-time Shell restart (spec §7).
    ///
    /// The Shell-enable await runs **outside** this call (the D-Bus
    /// dispatch future must stay `Send`): the caller ([`CoreApi::fix_extension`])
    /// drops the checklist guard and awaits `enable_in_shell` itself.
    pub fn fix_extension(&self, store: &ConfigStore) -> Result<FixOutcome, String> {
        match crate::focus::install::ensure_installed(store, &self.ext_target) {
            crate::focus::install::InstallOutcome::UpToDate { version } => Ok(FixOutcome {
                status: "already".to_string(),
                message: format!("Extension v{version} is already installed."),
            }),
            crate::focus::install::InstallOutcome::Installed { version } => Ok(FixOutcome {
                status: "installed".to_string(),
                message: format!(
                    "Installed extension v{version} — a ONE-TIME GNOME Shell restart is \
                     required (log out / log in on Wayland) before it loads."
                ),
            }),
            crate::focus::install::InstallOutcome::Failed(e) => {
                Err(format!("extension install failed: {e}"))
            }
        }
    }

    /// Fix the linger state: enable (or, with `enable = false`, disable) the
    /// user's linger through `loginctl`.
    pub fn fix_linger(
        &self,
        runner: &mut dyn CommandRunner,
        enable: bool,
    ) -> Result<FixOutcome, String> {
        if self.linger_enabled() == enable {
            return Ok(FixOutcome {
                status: "already".to_string(),
                message: if enable {
                    "Linger is already enabled.".to_string()
                } else {
                    "Linger is already disabled.".to_string()
                },
            });
        }
        let verb = if enable { "enable-linger" } else { "disable-linger" };
        runner.run("loginctl", &[verb, self.user()])?;
        Ok(FixOutcome {
            status: if enable { "enabled" } else { "disabled" }.to_string(),
            message: format!("Linger {verb} for {}.", self.user()),
        })
    }
}

impl Default for Checklist {
    /// The production checklist: the live filesystem probes (`Checklist::new`).
    fn default() -> Self {
        Self::new()
    }
}

/// The shared checklist handle (the daemon holds it, the D-Bus API reads it;
/// `Arc<Mutex<…>>` so both see the same state — the `PerAppState` pattern).
pub type SharedChecklist = Arc<Mutex<Checklist>>;

#[cfg(test)]
pub mod fakes {
    use super::CommandRunner;

    /// A [`CommandRunner`] that records every call and succeeds (or fails on
    /// a configured program) without touching the system.
    #[derive(Debug, Default)]
    pub struct MemoryRunner {
        /// Every `(program, args)` the fixes ran, in order.
        pub calls: Vec<(String, Vec<String>)>,
        /// Programs that must fail.
        pub failing: Vec<String>,
    }

    impl MemoryRunner {
        /// A runner where every command succeeds.
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }
    }

    impl CommandRunner for MemoryRunner {
        fn run(&mut self, program: &str, args: &[&str]) -> Result<(), String> {
            self.calls
                .push((program.to_string(), args.iter().map(|a| a.to_string()).collect()));
            if self.failing.iter().any(|f| f == program) {
                return Err(format!("{program} failed (fake)"));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detection::managers::fakes::MemoryProcessList;

    /// A temp dir that does not exist yet (the udev-rule probe reads a path
    /// that must be absent or present — never half-built).
    fn tmp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let mut p = std::env::temp_dir();
        p.push(format!(
            "hidra-system-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn linger_fix_runs_loginctl_with_the_users_name() {
        // The seam contract: the fix runs `loginctl enable-linger <user>` and
        // reports what it did (the in-memory runner observes the call — no
        // system state touched). Linger is injected absent so the dev host's
        // enabled linger never decides the outcome (ticket #24 / T13).
        let dir = tmp_dir("linger");
        let checklist = Checklist::new()
            .with_user("aymeric")
            .with_ext_target(&dir)
            .with_linger(false);
        let mut runner = fakes::MemoryRunner::new();
        let outcome = checklist.fix_linger(&mut runner, true).unwrap();
        assert_eq!(outcome.status, "enabled");
        assert_eq!(
            runner.calls,
            vec![(
                "loginctl".to_string(),
                vec!["enable-linger".to_string(), "aymeric".to_string()]
            )]
        );
        assert!(outcome.message.contains("aymeric"));
    }

    #[test]
    fn linger_fix_is_idempotent_when_the_state_matches() {
        // The marker is absent and the user asks to disable: "already" —
        // loginctl is never run (the runner records nothing). Linger is
        // injected absent so the dev host's state never decides the outcome.
        let dir = tmp_dir("linger-already");
        let checklist = Checklist::new()
            .with_user("aymeric")
            .with_ext_target(&dir)
            .with_linger(false);
        let mut runner = fakes::MemoryRunner::new();
        let outcome = checklist.fix_linger(&mut runner, false).unwrap();
        assert_eq!(outcome.status, "already");
        assert!(runner.calls.is_empty());
    }

    #[test]
    fn linger_fix_reports_a_failing_loginctl() {
        let dir = tmp_dir("linger-fail");
        let checklist = Checklist::new()
            .with_user("aymeric")
            .with_ext_target(&dir)
            .with_linger(false);
        let mut runner = fakes::MemoryRunner::new();
        runner.failing.push("loginctl".to_string());
        let err = checklist.fix_linger(&mut runner, true).unwrap_err();
        assert!(err.contains("loginctl"), "the failure names the program: {err}");
    }

    #[test]
    fn udev_fix_offers_the_exact_single_sudo_commands() {
        // The udev rule is injected absent (the dev host may already have it
        // installed — ticket #24 / T13): the fix offers the exact commands
        // from ADR-0006 and records the intent in the global config.
        let root = tmp_dir("udev");
        std::fs::create_dir_all(&root).unwrap();
        let store = ConfigStore::open(&root);
        let checklist = Checklist::new().with_udev_rule(false);
        let outcome = checklist.fix_udev(&store).unwrap();
        assert_eq!(outcome.status, "command");
        assert!(outcome.message.contains("sudo install"));
        assert!(outcome.message.contains("udevadm control --reload-rules"));
        // The intent is recorded (best-effort) in the global config.
        let global = store.load_global().unwrap();
        assert!(global.udev_rule);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_state_carries_the_exact_fix_commands() {
        // Both host facts are injected (ticket #24 / T13) so the dev host's
        // own linger / udev state never decides the assertions.
        let checklist = Checklist::new()
            .with_user("aymeric")
            .with_udev_rule(false)
            .with_linger(false);
        let state = checklist.state(false, false, false);
        assert_eq!(state.linger_fix, "loginctl enable-linger aymeric");
        if !state.udev_rule {
            assert!(state.udev_fix.contains("sudo install"));
            assert!(state.udev_fix.contains("udevadm"));
        } else {
            assert!(state.udev_fix.is_empty(), "an installed rule has no fix");
        }
        assert_eq!(state.extension_version, hidra_ext::EXTENSION_VERSION);
        assert!(!state.conflict);
    }

    #[test]
    fn conflict_reflects_the_process_table_seam() {
        // The conflict state comes from the injected ProcessList fake (the
        // single seam — no /proc read inside the logic).
        let mut procs = MemoryProcessList::new(["bash", "solaar"]);
        assert!(!crate::detection::managers::active_managers(&mut procs).is_empty());
        let mut clean = MemoryProcessList::new(["bash", "gnome-shell"]);
        assert!(crate::detection::managers::active_managers(&mut clean).is_empty());
    }
}