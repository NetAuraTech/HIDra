//! The **real-hardware** Activation push: the transport-backed path the CLI's
//! `profile use` drives when real Devices are present.
//!
//! The Activation engine (`super::activate`) is device-agnostic and tested
//! against in-memory fakes; this module is its production adapter — the one
//! place that opens real hidraw nodes and pushes through the `hidra-hidpp`
//! transport. It is **not** exercised in CI (no hidraw in a container); the
//! engine's logic is proven by the fake-based unit tests, and this adapter is
//! verified on the host.
//!
//! v1 reference surface (ticket #15): the mouse DPI push — the path T3 already
//! proved on hardware via `hidra set-dpi`. The per-feature surface of T5–T10
//! extends [`push_profile`] as their transport writes land.

use crate::config::Profile;
use crate::detection::transport;

/// Push the active Profile's values to the present Devices over the real
/// transport, best-effort per Device. Returns a human-readable summary of what
/// was pushed (one line per Device that has a v1 push surface).
///
/// A Device that is not present / not live is skipped (not an error): the
/// Activation is best-effort and the next state change retries it (ADR-0004).
pub async fn push_profile(profile: &Profile) -> Vec<String> {
    let mut summary = Vec::new();
    // G502 X: the DPI push (the reference case). The transport finds the live
    // child node and writes + reads back the DPI.
    match transport::set_dpi(profile.g502_x.dpi).await {
        Ok((written, read_back)) if written == read_back => {
            summary.push(format!(
                "G502 X: DPI {} pushed (read back {read_back})",
                profile.g502_x.dpi
            ));
        }
        Ok((written, read_back)) => {
            summary.push(format!(
                "G502 X: DPI {written} written but read back {read_back} (mismatch)"
            ));
        }
        Err(e) => {
            // Not present / not live / no feature: best-effort, not fatal.
            summary.push(format!("G502 X: DPI push skipped ({e})"));
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    // The real transport needs a hidraw node (not run in CI). The pure logic
    // it adapts (the push set, the engine) is tested in `super::activate`.
}
