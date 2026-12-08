//! The `FocusProvider` test seam, its in-memory fake, and the production
//! backends (ticket #18).
//!
//! Focus tracking (ADR-0003) is: the bundled GNOME extension reports the
//! focused window's WM_CLASS over the session D-Bus (`GetFocusedWmClass` +
//! `FocusedWmClassChanged` signal), and the Core matches that id against the
//! Bindings to decide which Profile to Activate. Without the extension the Core
//! degrades to per-app switching off (spec §3).
//!
//! The seam is the surface the Core binds to: **the current focused app id and
//! a change signal**. Tests use [`MemoryFocusProvider`], which a test can drive
//! with [`MemoryFocusProvider::set_focused`] and observe the signal from — no
//! extension, no shell. Production wires the same seam to
//! [`dbus::DbusFocusProvider`], the D-Bus backend that talks to the bundled
//! extension (`hidra-ext`), and [`install`] owns the first-launch
//! auto-install + version tracking.

pub mod dbus;
pub mod install;

use std::sync::Mutex;

/// Error returned by a [`FocusProvider`] read.
#[derive(Debug, thiserror::Error)]
#[error("focus provider error: {0}")]
pub struct FocusError(pub String);

impl From<zbus::Error> for FocusError {
    fn from(e: zbus::Error) -> Self {
        Self(e.to_string())
    }
}

/// A subscription to focus-change events: a stream of the new focused id (or
/// `None`) on every focus change. The Core drives it with `StreamExt`.
pub type FocusChangeSubscription = futures::channel::mpsc::UnboundedReceiver<Option<String>>;

/// Reports the focused application identity and emits a change signal.
///
/// The Core subscribes to the signal and, on each change, matches the id
/// against the Bindings (case-insensitive exact on the class part) to pick the
/// Profile to Activate.
pub trait FocusProvider: Send {
    /// The currently focused application id (a WM_CLASS), or `None` when there
    /// is no focused window (e.g. the shell is focused).
    fn focused(&self) -> Option<String>;

    /// Subscribe to focus-change events (the *signal*). The first subscriber
    /// owns the stream (the Core runs a single focus task); later subscribers
    /// get an empty stream.
    fn subscribe(&self) -> FocusChangeSubscription;
}

// A shared provider is a provider: the daemon holds the backend behind an
// `Arc` (the focus task and the D-Bus API share it), and the tests drive the
// fake through an `Arc` the same way.
impl<T: FocusProvider + Sync + ?Sized> FocusProvider for std::sync::Arc<T> {
    fn focused(&self) -> Option<String> {
        (**self).focused()
    }

    fn subscribe(&self) -> FocusChangeSubscription {
        (**self).subscribe()
    }
}

mod fake {
    use super::*;

    /// In-memory [`FocusProvider`] a test can drive.
    ///
    /// Tests call [`Self::set_focused`] (as the extension would, on a real
    /// focus change) and observe both [`FocusProvider::focused`] and the
    /// subscription — the two halves of the "focused app id + change signal"
    /// contract.
    #[derive(Debug)]
    pub struct MemoryFocusProvider {
        current: Mutex<Option<String>>,
        /// The change stream, single-consumer: the first
        /// [`FocusProvider::subscribe`] takes it; later subscribers get an
        /// empty (closed) stream.
        rx: Mutex<Option<futures::channel::mpsc::UnboundedReceiver<Option<String>>>>,
        /// The sender side, behind a lock so [`Self::close`] can drop it (the
        /// "extension went away" scenario: dropping the sender closes every
        /// subscriber's stream).
        tx: Mutex<Option<futures::channel::mpsc::UnboundedSender<Option<String>>>>,
    }

    impl Default for MemoryFocusProvider {
        fn default() -> Self {
            Self::new(None)
        }
    }

    impl MemoryFocusProvider {
        /// A provider with an initial focused id.
        #[must_use]
        pub fn new(initial: Option<String>) -> Self {
            let (tx, rx) = futures::channel::mpsc::unbounded();
            Self {
                current: Mutex::new(initial),
                rx: Mutex::new(Some(rx)),
                tx: Mutex::new(Some(tx)),
            }
        }

        /// Drive a focus change: update the current id and emit the signal.
        /// This is what the real extension does when focus moves.
        pub fn set_focused(&self, id: Option<String>) {
            *self.current.lock().unwrap() = id.clone();
            // The signal carries the *new* id; a closed channel (no subscriber
            // yet, or after `close`) is fine — the Core subscribes before acting.
            if let Some(tx) = &*self.tx.lock().unwrap() {
                let _ = tx.unbounded_send(id);
            }
        }

        /// Close the change stream — the "the extension went away" scenario:
        /// every subscriber's stream ends and a running app-switch loop
        /// returns. The current id stays readable.
        pub fn close(&self) {
            *self.tx.lock().unwrap() = None;
        }
    }

    impl FocusProvider for MemoryFocusProvider {
        fn focused(&self) -> Option<String> {
            self.current.lock().unwrap().clone()
        }

        fn subscribe(&self) -> FocusChangeSubscription {
            self.rx
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| futures::channel::mpsc::unbounded().1)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use futures::StreamExt;

        #[tokio::test]
        async fn reports_initial_focus_and_no_focus() {
            let provider = MemoryFocusProvider::new(Some("firefox".into()));
            assert_eq!(provider.focused(), Some("firefox".into()));

            let none = MemoryFocusProvider::new(None);
            assert_eq!(none.focused(), None);
        }

        #[tokio::test]
        async fn set_focused_updates_current_and_emits_signal() {
            let provider = MemoryFocusProvider::new(Some("firefox".into()));
            // The Core subscribes *before* it sees the first change (the
            // signal is the trigger, not a pre-read of state).
            let mut sub = provider.subscribe();
            provider.set_focused(Some("code".into()));
            assert_eq!(provider.focused(), Some("code".into()));
            // The signal delivered the new focused id.
            assert_eq!(sub.next().await, Some(Some("code".into())));
        }

        #[tokio::test]
        async fn focus_loss_is_signaled_as_none() {
            let provider = MemoryFocusProvider::new(Some("code".into()));
            let mut sub = provider.subscribe();
            provider.set_focused(None); // shell focused, no app
            assert_eq!(provider.focused(), None);
            assert_eq!(sub.next().await, Some(None));
        }
    }
}

pub use fake::MemoryFocusProvider;

// ---------------------------------------------------------------------------
// Per-app switching: the FocusProvider seam drives the Activation runtime.
// ---------------------------------------------------------------------------

use std::sync::Arc;

use futures::StreamExt;

/// The per-app switching state the Core's UI-visible surface reports
/// (ADR-0003 degradation): per-app Profiles are live only while the bundled
/// GNOME extension is present and reachable; without it the Default Profile
/// stays active and the UI shows the "extension required" state with its
/// install affordance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PerAppState {
    /// The extension is reachable: focus changes activate the bound Profile.
    Active,
    /// The extension is missing/disabled: per-app switching is off (the
    /// Default Profile is active); `install_hint` carries the exact fix the
    /// UI's install button runs (spec §6 degradation states).
    ExtensionRequired {
        /// The command/affordance the UI surfaces to install the extension.
        install_hint: String,
    },
}

/// Run the app-switch loop over one [`FocusProvider`] seam (the wiring the
/// daemon's focus task performs, generic over the seam so the tests drive it
/// with [`MemoryFocusProvider`]):
///
/// 1. Read the **initial snapshot** (`FocusProvider::focused`) and resolve it
///    once — the startup race is closed by the snapshot, not by a signal the
///    extension may have emitted before the subscription existed.
/// 2. On every [`FocusProvider::subscribe`] signal, re-resolve and push
///    (`on_focus(id)` — the daemon hands this to
///    [`ActivationRuntime::activate_on_focus`](crate::profiles::ActivationRuntime::activate_on_focus),
///    which resolves the Binding — case-insensitive exact on the class part —
///    and falls back to the Default Profile on no match).
///
/// Returns when the signal stream ends (the provider went away). `on_focus`
/// receives the new focused id (`None` = nothing focused → the runtime
/// resolves the Default Profile).
pub async fn run_app_switch_loop<P: FocusProvider, F>(provider: &P, mut on_focus: F)
where
    F: FnMut(Option<String>),
{
    // The initial snapshot (a real backend reads D-Bus; the fake reads its
    // cell). One resolve, before any signal can arrive.
    on_focus(provider.focused());
    let mut stream = provider.subscribe();
    while let Some(focused) = stream.next().await {
        on_focus(focused);
    }
}

/// The shared handle the daemon gives the focus task and the D-Bus API: the
/// last resolved focus state, so the UI can report what per-app switching
/// last saw without racing the focus task.
#[derive(Debug, Default)]
pub struct FocusState {
    last: Mutex<Option<Option<String>>>,
}

impl FocusState {
    /// Record the last focused id seen by the focus task.
    pub fn set(&self, focused: Option<String>) {
        *self.last.lock().unwrap() = Some(focused);
    }

    /// The last focused id seen (`None` before the first focus event;
    /// `Some(None)` when focus was lost).
    #[must_use]
    pub fn last(&self) -> Option<Option<String>> {
        self.last.lock().unwrap().clone()
    }
}

/// The Arc'd shared handle (the daemon shares it between the focus task and
/// the D-Bus API).
pub type SharedFocusState = Arc<FocusState>;

#[cfg(test)]
mod app_switch_tests {
    use super::*;

    /// Collect the ids the loop hands to `on_focus`.
    #[tokio::test]
    async fn the_loop_resolves_the_initial_snapshot_then_every_signal() {
        // The daemon's shape: the provider is shared (Arc) and the loop runs
        // on its own task; the test drives it through the fake's API.
        let provider = Arc::new(MemoryFocusProvider::new(Some("firefox".into())));
        let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let task_provider = Arc::clone(&provider);
        let task = tokio::spawn(async move {
            run_app_switch_loop(&task_provider, move |id| {
                sink.lock().unwrap().push(id);
            })
            .await;
        });
        // Give the loop a moment to read the snapshot and subscribe.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        provider.set_focused(Some("code".into()));
        provider.set_focused(None);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        provider.close(); // the extension goes away → the loop returns
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .expect("the loop ends when the stream closes")
            .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Some("firefox".to_string()), Some("code".to_string()), None,],
            "initial snapshot first, then every signal in order"
        );
    }

    #[tokio::test]
    async fn the_loop_ends_when_the_provider_stream_closes() {
        // The daemon's contract: the loop returns when the provider goes away
        // (per-app switching stops; it does not spin or panic).
        let provider = Arc::new(MemoryFocusProvider::new(None));
        let task_provider = Arc::clone(&provider);
        let task = tokio::spawn(async move {
            run_app_switch_loop(&task_provider, |_| {}).await;
        });
        provider.close();
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .expect("the loop ends when the stream closes")
            .unwrap();
    }

    #[test]
    fn the_focus_state_reports_the_last_seen_id() {
        let state = FocusState::default();
        assert_eq!(state.last(), None);
        state.set(Some("steam".into()));
        assert_eq!(state.last(), Some(Some("steam".into())));
        state.set(None);
        assert_eq!(state.last(), Some(None));
    }

    // ------------------------------------------------------------------
    // The ticket's unit-test list, driven through the in-memory
    // FocusProvider fake into the T4 ActivationRuntime (the profiles tests
    // are the model): Binding match, no-match → Default, multi-app Binding,
    // case-insensitivity.
    // ------------------------------------------------------------------

    fn tmp_root(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "hidra-focus-switch-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    /// The store + runtime fixture: two Profiles bound to apps, each with a
    /// distinguishable DPI the fake Device shows.
    fn switch_fixture(
        tag: &str,
    ) -> (
        std::path::PathBuf,
        Arc<std::sync::Mutex<crate::profiles::ActivationRuntime>>,
    ) {
        let root = tmp_root(tag);
        let manager = crate::profiles::ProfileManager::open(&root);
        manager.create("Gaming").unwrap();
        manager.create("Work").unwrap();
        {
            let mut global = manager.store().load_global().unwrap();
            // A multi-app Binding: two apps on one Profile.
            global.bindings.push(crate::config::Binding {
                profile_id: "gaming".into(),
                app_ids: vec!["steam".into(), "Citra".into()],
            });
            global.bindings.push(crate::config::Binding {
                profile_id: "work".into(),
                app_ids: vec!["firefox".into()],
            });
            manager.store().save_global(&global).unwrap();
        }
        let mut p = manager.store().load_profile("gaming").unwrap();
        p.g502_x.dpi = 8000;
        manager.store().save_profile(&p).unwrap();
        let mut p = manager.store().load_profile("work").unwrap();
        p.g502_x.dpi = 1600;
        manager.store().save_profile(&p).unwrap();
        drop(manager);
        let g502 = crate::device::FakeDevice::g502x(); // fixture holds 2400
        let runtime = Arc::new(std::sync::Mutex::new(
            crate::profiles::ActivationRuntime::new(&root, vec![Box::new(g502)]),
        ));
        (root, runtime)
    }

    /// Drive one focus change through the loop's `on_focus` wiring.
    fn activate(
        runtime: &Arc<std::sync::Mutex<crate::profiles::ActivationRuntime>>,
        focused: Option<&str>,
    ) {
        let mut rt = runtime.lock().unwrap();
        rt.activate_on_focus(focused);
    }

    /// Read the G502 X's DPI back through the runtime's Device (the re-read
    /// of a pushed value — no further Activation).
    fn read_dpi(runtime: &Arc<std::sync::Mutex<crate::profiles::ActivationRuntime>>) -> u16 {
        let mut rt = runtime.lock().unwrap();
        let g502 = rt
            .devices_mut()
            .iter_mut()
            .find(|d| d.kind() == crate::device::DeviceKind::G502X)
            .expect("the G502 X fake is present");
        let bytes = g502.read(0x2201, 0x00).unwrap();
        u16::from_le_bytes([bytes[0], bytes[1]])
    }

    #[tokio::test]
    async fn binding_match_activates_the_bound_profile() {
        // Focus "steam" (a Binding's app id) → the Gaming Profile activates
        // (its DPI 8000 lands on the Device). The loop's initial snapshot is
        // the focused app; the fake's `close()` ends the loop afterwards.
        let (root, runtime) = switch_fixture("match");
        let provider = Arc::new(MemoryFocusProvider::new(Some("steam".into())));
        let task_provider = Arc::clone(&provider);
        let rt_for_loop = Arc::clone(&runtime);
        let task = tokio::spawn(async move {
            run_app_switch_loop(&task_provider, move |id| {
                let mut rt = rt_for_loop.lock().unwrap();
                rt.activate_on_focus(id.as_deref());
            })
            .await;
        });
        // The loop reads the snapshot ("steam") and resolves it; the task
        // ends when the stream closes.
        provider.close();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
        assert_eq!(read_dpi(&runtime), 8000);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn no_match_activates_the_default_profile() {
        // Focus an app no Binding lists → the Default Profile (its DPI is the
        // default 850).
        let (root, runtime) = switch_fixture("nomatch");
        let provider = Arc::new(MemoryFocusProvider::new(Some("gedit".into())));
        let task_provider = Arc::clone(&provider);
        let rt_for_loop = Arc::clone(&runtime);
        let task = tokio::spawn(async move {
            run_app_switch_loop(&task_provider, move |id| {
                let mut rt = rt_for_loop.lock().unwrap();
                rt.activate_on_focus(id.as_deref());
            })
            .await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        provider.close();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
        assert_eq!(read_dpi(&runtime), 850);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_multi_app_binding_activates_its_profile_for_every_app() {
        // One Binding lists two apps ("steam", "Citra"): either focused app
        // activates the same Profile.
        let (root, runtime) = switch_fixture("multi");
        for app in ["steam", "CITRA"] {
            activate(&runtime, Some(app));
            assert_eq!(read_dpi(&runtime), 8000, "{app} activates Gaming");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn binding_match_is_case_insensitive_on_the_class_part() {
        // "STEAM" and "citra.emulator" (class part) match the Binding's
        // "steam" / "Citra" case-insensitively.
        let (root, runtime) = switch_fixture("case");
        activate(&runtime, Some("STEAM"));
        assert_eq!(read_dpi(&runtime), 8000);
        activate(&runtime, Some("citra.emulator"));
        assert_eq!(read_dpi(&runtime), 8000);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn focus_loss_falls_back_to_the_default_profile() {
        // The shell focused (no app) → the Default Profile (no match).
        let (root, runtime) = switch_fixture("loss");
        activate(&runtime, Some("steam"));
        assert_eq!(read_dpi(&runtime), 8000);
        activate(&runtime, None);
        assert_eq!(read_dpi(&runtime), 850);
        let _ = std::fs::remove_dir_all(root);
    }
}
