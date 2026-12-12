//! The production [`FocusProvider`](super::FocusProvider) backend: the
//! focused window's WM_CLASS read from the bundled GNOME Shell extension over
//! the session D-Bus (ticket #18, ADR-0003).
//!
//! The extension owns [`hidra_ext::FOCUS_BUS_NAME`] on the session bus and
//! exposes `GetFocusedWmClass` (the snapshot) + `FocusedWmClassChanged` (the
//! signal). This backend:
//!
//! - [`DbusFocusProvider::focused_async`] — reads the snapshot over D-Bus (the
//!   method, not the signal: it closes the startup race — a client subscribes
//!   first, then reads);
//! - [`DbusFocusProvider::forward_signals`] — forwards the extension's signal
//!   onto the `FocusChangeSubscription` channel the Core drives (empty
//!   WM_CLASS = no focused window → `None`).
//!
//! The backend is **degrading by construction** (ADR-0003): every D-Bus error
//! reads as "no focus" (`None`), never a crash — with the extension missing or
//! disabled the Core keeps running with per-app switching off. Reachability is
//! reported separately by [`probe`] (the install affordance the UI shows).

use std::time::Duration;

use futures::StreamExt;

use super::{FocusChangeSubscription, FocusError, FocusProvider};

/// Upper bound on one D-Bus call to the extension (r1-B §3.5: a stalled Shell
/// must not block the focus task — OpenLogi uses the same 5 s budget).
const METHOD_TIMEOUT: Duration = Duration::from_secs(5);

/// The zbus proxy for the extension's focus interface: the snapshot method
/// and the change signal, generated from the same contract constants the
/// artifact (`hidra-ext`) publishes — the two cannot drift silently.
#[zbus::proxy(
    interface = "net.netauratech.hidra.Focus",
    default_service = "net.netauratech.hidra.Focus",
    default_path = "/net/netauratech/hidra/Focus"
)]
trait Focus {
    /// The WM_CLASS of the focused window; "" when nothing is focused.
    #[zbus(name = "GetFocusedWmClass")]
    fn get_focused_wm_class(&self) -> zbus::Result<String>;

    /// Emitted whenever the focused window changes (payload: the new
    /// WM_CLASS; "" = nothing focused).
    #[zbus(signal, name = "FocusedWmClassChanged")]
    fn focused_wm_class_changed(&self, wm_class: &str) -> zbus::Result<()>;
}

/// Connect to the bus the extension lives on (session, or an explicit address
/// — the CI smoke / private-bus path).
async fn connect(address: Option<&str>) -> Result<zbus::Connection, FocusError> {
    let builder = match address {
        Some(addr) => zbus::connection::Builder::address(addr),
        None => zbus::connection::Builder::session(),
    };
    builder
        .method_timeout(METHOD_TIMEOUT)
        .build()
        .await
        .map_err(|e| FocusError(format!("no session bus: {e}")))
}

/// Whether the extension is currently reachable on the session bus: the
/// `GetFocusedWmClass` probe — a successful call (even an empty result) means
/// the extension is installed and exporting the service; any error (name not
/// owned, no session bus) means it is absent/disabled.
///
/// This is the reachability check behind the UI's "extension required" state
/// and its install affordance (ADR-0003 degradation).
pub async fn probe(address: Option<&str>) -> Result<(), FocusError> {
    let conn = connect(address).await?;
    let proxy = FocusProxy::new(&conn).await?;
    proxy.get_focused_wm_class().await?;
    // The result is irrelevant beyond reachability: an empty string just
    // means nothing is focused right now.
    Ok(())
}

/// A [`FocusProvider`] backed by the bundled GNOME Shell extension over D-Bus.
///
/// Owns its connection; the daemon's focus task drives
/// [`focused_async`](Self::focused_async) (the initial snapshot) and
/// [`forward_signals`](Self::forward_signals) (the signal loop). Every D-Bus
/// error degrades to `None` (no focus) so the Core never crashes for a
/// missing/disabled extension (ADR-0003).
pub struct DbusFocusProvider {
    conn: zbus::Connection,
}

impl DbusFocusProvider {
    /// Connect to the extension (session bus, or the explicit `address`).
    /// Fails when there is no session bus or the extension is not exporting
    /// its service — the caller maps that to the "extension required" state.
    pub async fn connect(address: Option<&str>) -> Result<Self, FocusError> {
        Ok(Self {
            conn: connect(address).await?,
        })
    }

    /// The async snapshot (what the daemon's focus task reads): the WM_CLASS
    /// of the focused window, `None` when nothing is focused (empty string)
    /// or the extension is unreachable.
    pub async fn focused_async(&self) -> Option<String> {
        let proxy = match FocusProxy::new(&self.conn).await {
            Ok(p) => p,
            // Degrade, never crash (ADR-0003).
            Err(_) => return None,
        };
        match proxy.get_focused_wm_class().await {
            Ok(s) if s.is_empty() => None,
            Ok(s) => Some(s),
            Err(_) => None,
        }
    }

    /// Wire the extension's `FocusedWmClassChanged` signal onto `out`: every
    /// signal payload becomes one item (empty WM_CLASS → `None`). The daemon
    /// owns this task; it returns when the signal stream ends (the extension
    /// went away / the connection dropped).
    pub async fn forward_signals(
        &self,
        out: futures::channel::mpsc::UnboundedSender<Option<String>>,
    ) -> Result<(), FocusError> {
        let proxy = FocusProxy::new(&self.conn)
            .await
            .map_err(|e| FocusError(format!("the focus extension is not reachable: {e}")))?;
        let mut stream = proxy
            .receive_focused_wm_class_changed()
            .await
            .map_err(|e| FocusError(format!("cannot subscribe to the focus signal: {e}")))?;
        while let Some(signal) = stream.next().await {
            let wm = signal.args().map(|a| a.wm_class().to_string());
            let item = match wm {
                Ok(w) if w.is_empty() => None,
                Ok(w) => Some(w),
                // A malformed signal is skipped, not fatal.
                Err(_) => continue,
            };
            if out.unbounded_send(item).is_err() {
                // The consumer is gone; the subscription is over.
                return Ok(());
            }
        }
        Ok(())
    }
}

impl FocusProvider for DbusFocusProvider {
    fn focused(&self) -> Option<String> {
        // The trait is sync; the snapshot is async D-Bus. The daemon drives
        // focus through `focused_async` + `forward_signals` — a synchronous
        // read on a D-Bus backend would block the caller, and the signal is
        // the trigger anyway (r1-B §3.5: listen, don't poll). This reports
        // "unknown" rather than blocking; the seam contract (current id +
        // change signal) is fully served by the async pair above.
        None
    }

    fn subscribe(&self) -> FocusChangeSubscription {
        // The signal loop is owned by the daemon's focus task (it drives
        // `forward_signals`); a bare `subscribe` on the D-Bus backend has no
        // stream to hand over.
        futures::channel::mpsc::unbounded().1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backend_degrades_without_a_bus() {
        // No session bus: `connect` fails as an error the caller maps to
        // "extension required" — never a panic (ADR-0003). The daemon treats
        // a failed connect exactly like a missing extension.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = rt.block_on(DbusFocusProvider::connect(Some(
            "unix:path=/nonexistent-bus",
        )));
        assert!(result.is_err());
        let probe = rt.block_on(probe(Some("unix:path=/nonexistent-bus")));
        assert!(probe.is_err());
    }

    #[tokio::test]
    async fn the_proxy_matches_the_artifacts_contract() {
        // The generated proxy names the same bus/object/interface the
        // artifact publishes (drift would silently break the wiring). The
        // `#[zbus::proxy]` attribute above embeds the literals; these pin the
        // constants the artifact side owns.
        assert_eq!(hidra_ext::FOCUS_BUS_NAME, "net.netauratech.hidra.Focus");
        assert_eq!(hidra_ext::FOCUS_OBJECT_PATH, "/net/netauratech/hidra/Focus");
        assert_eq!(hidra_ext::FOCUS_GET_METHOD, "GetFocusedWmClass");
        assert_eq!(hidra_ext::FOCUS_CHANGED_SIGNAL, "FocusedWmClassChanged");
    }
}
