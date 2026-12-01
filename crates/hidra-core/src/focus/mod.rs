//! The `FocusProvider` test seam and its in-memory fake.
//!
//! Focus tracking (ADR-0003) is: the bundled GNOME extension reports the
//! focused window's WM_CLASS over the session D-Bus (`GetFocusedWmClass` +
//! `FocusedWmClassChanged` signal), and the Core matches that id against the
//! Bindings to decide which Profile to Activate. Without the extension the Core
//! degrades to per-app switching off (spec §3).
//!
//! The seam is the surface the Core binds to: **the current focused app id and
//! a change signal**. The production backend is a zbus proxy to the extension
//! (a later ticket); tests use [`MemoryFocusProvider`], which a test can drive
//! with [`MemoryFocusProvider::set_focused`] and observe the signal from — no
//! extension, no shell.

use std::sync::Mutex;

/// Error returned by a [`FocusProvider`] read.
#[derive(Debug, thiserror::Error)]
#[error("focus provider error: {0}")]
pub struct FocusError(pub String);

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
        tx: futures::channel::mpsc::UnboundedSender<Option<String>>,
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
                tx,
            }
        }

        /// Drive a focus change: update the current id and emit the signal.
        /// This is what the real extension does when focus moves.
        pub fn set_focused(&self, id: Option<String>) {
            *self.current.lock().unwrap() = id.clone();
            // The signal carries the *new* id; a closed channel (no subscriber
            // yet) is fine — the Core subscribes before acting.
            let _ = self.tx.unbounded_send(id);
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
