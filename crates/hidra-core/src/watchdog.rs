//! The systemd watchdog loop (sd_notify over `$NOTIFY_SOCKET`).
//!
//! zbus 6 has no built-in watchdog, so this implements the standard systemd
//! contract directly — no C `libsystemd` dependency, keeping the whole Core
//! pure-Rust:
//!
//! - `sd_notify("READY=1")` — tell systemd the unit is ready. Under
//!   `Type=dbus` this is informational (readiness is *defined* by owning the
//!   bus name, which the Core does in `db::serve`); it is harmless and
//!   future-proofs the unit if it ever moves to `Type=notify`.
//! - `sd_notify("WATCHDOG=1")` — the periodic keep-alive. systemd
//!   (`WatchdogSec=`) sets `WATCHDOG_USEC` = 2× the timeout; the loop pings at
//!   half that so a ping always lands inside the window. Without systemd
//!   (no `NOTIFY_SOCKET` — e.g. a plain `cargo run`) every call is a no-op and
//!   the loop still keeps the process alive.
//!
//! `sd_notify` sends a datagram to `$NOTIFY_SOCKET` (a Unix datagram socket).
//! systemd passes it as an abstract `@name`, a filesystem path, or fd `3`; the
//! notifier handles the abstract and path forms (the raw `sendto` on a
//! `sockaddr_un`) and is a no-op for the fd form, which needs SCM right
//! machinery.

use std::time::Duration;

/// Send one sd_notify payload to `$NOTIFY_SOCKET` (no-op when absent).
///
/// A fast, non-blocking datagram send; called from [`watchdog_loop`] (and once
/// at startup for `READY=1`).
pub fn sd_notify(payload: &str) {
    let mut sa: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    sa.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let path_len = match std::env::var_os("NOTIFY_SOCKET") {
        Some(raw) => {
            if raw == "3" {
                // systemd handed us the socket as fd 3; this simple notifier
                // does not consume SCM right-passing fds.
                return;
            }
            let b = match raw.to_str() {
                Some(s) => s.as_bytes(),
                None => return,
            };
            if b.first() == Some(&b'@') {
                // Abstract socket: the kernel address is `\0name` (the `@`
                // prefixes systemd's naming, not the kernel address).
                let name = &b[1..];
                if name.len() + 1 > sa.sun_path.len() {
                    return;
                }
                let name: &[i8] =
                    unsafe { std::slice::from_raw_parts(name.as_ptr() as *const i8, name.len()) };
                sa.sun_path[0] = 0;
                sa.sun_path[1..name.len() + 1].copy_from_slice(name);
                name.len() + 1
            } else {
                // Filesystem path socket.
                let n = b.len().min(sa.sun_path.len() - 1);
                let path: &[i8] = unsafe { std::slice::from_raw_parts(b.as_ptr() as *const i8, n) };
                sa.sun_path[..n].copy_from_slice(path);
                sa.sun_path[n] = 0;
                n + 1
            }
        }
        None => return,
    };
    let socklen = std::mem::size_of::<libc::sa_family_t>() + path_len;

    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return;
    }
    let bytes = format!("{payload}\n");
    let _ = unsafe {
        libc::sendto(
            fd,
            bytes.as_ptr() as *const libc::c_void,
            bytes.len(),
            0,
            &sa as *const libc::sockaddr_un as *const libc::sockaddr,
            socklen as libc::socklen_t,
        )
    };
    unsafe { libc::close(fd) };
}

/// Tell systemd the unit is ready.
pub fn notify_ready() {
    sd_notify("READY=1");
}

/// The interval at which the watchdog pings systemd: half of
/// `WATCHDOG_USEC` (the keep-alive budget), or a 10 s default (matching a
/// `WatchdogSec=20` unit) when systemd did not set it.
#[must_use]
pub fn watchdog_interval() -> Duration {
    let usec = std::env::var("WATCHDOG_USEC")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&usec| usec > 0);
    interval_from_usec(usec)
}

/// Pure form of [`watchdog_interval`] (no env access) — the seam the unit test
/// exercises.
#[must_use]
pub fn interval_from_usec(usec: Option<u64>) -> Duration {
    usec.filter(|&usec| usec > 0)
        .map(|usec| Duration::from_micros(usec / 2))
        .unwrap_or_else(|| Duration::from_secs(10))
}

/// The keep-alive loop: ping systemd every [`watchdog_interval`] until the
/// process is asked to stop (SIGINT/SIGTERM). Keeps the daemon alive and, under
/// `systemd` with `WatchdogSec=`, proves it is responsive (a hung Core is
/// killed and restarted by `Restart=always`).
pub async fn watchdog_loop() {
    let mut tick = tokio::time::interval(watchdog_interval());
    // Consume the immediate first tick so the first real ping is a full
    // interval away.
    tick.tick().await;
    loop {
        tokio::select! {
            _ = watchdog_signal() => break,
            _ = tick.tick() => sd_notify("WATCHDOG=1\n"),
        }
    }
}

/// The stop signal: SIGINT (Ctrl-C from a plain shell). The tray's / the
/// UI's "Quit" (ticket #19) is a separate flag the daemon's run loop polls —
/// systemd's stop path stays `Restart=`-safe.
pub async fn watchdog_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_defaults_to_ten_seconds_when_unset() {
        // Without WATCHDOG_USEC (systemd absent), the loop keeps a sane cadence
        // that matches a `WatchdogSec=20` unit (ping at half the 20 s budget).
        assert_eq!(interval_from_usec(None), Duration::from_secs(10));
        assert_eq!(interval_from_usec(Some(0)), Duration::from_secs(10));
    }

    #[test]
    fn interval_is_half_the_systemd_budget() {
        // systemd sets WATCHDOG_USEC = 2 × WatchdogSec; we ping at half, i.e.
        // once per WatchdogSec, so a ping always lands inside the window.
        assert_eq!(
            interval_from_usec(Some(20_000_000)),
            Duration::from_secs(10)
        );
        assert_eq!(
            interval_from_usec(Some(30_000_000)),
            Duration::from_secs(15)
        );
    }

    #[test]
    fn sd_notify_is_a_noop_without_a_notify_socket() {
        // Must not panic (or block) when systemd is not present. `NOTIFY_SOCKET`
        // is absent in the test environment, so this is a no-op.
        sd_notify("WATCHDOG=1");
    }
}
