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
//! v1 surface (tickets #15 + #20): the G502 X's DPI, polling rate, and HiRes
//! wheel pushes. The remaining per-feature surface (EQ, sidetone, …) extends
//! [`push_profile`] as their transport writes land.
//!
//! Ticket #17 adds the **device-side remap re-arm**: the G915's G-key divert
//! and the G502 X's Button-Spy mapping / host mode all reset on every
//! re-enumeration, so every Activation re-pushes them (the engines are
//! [`crate::remap`]; this is the transport half that writes them on the live
//! nodes).

use crate::config::Profile;
use crate::detection::transport;
use crate::remap::rearm::{RearmPush, rearm_pushes};
use crate::remap::{real, spy};

/// Push the active Profile's values to the present Devices over the real
/// transport, best-effort per Device. Returns a human-readable summary of what
/// was pushed (one line per Device that has a v1 push surface).
///
/// A Device that is not present / not live is skipped (not an error): the
/// Activation is best-effort and the next state change retries it (ADR-0004).
pub async fn push_profile(profile: &Profile) -> Vec<String> {
    let mut summary = Vec::new();
    // G502 X: the v1 surface — DPI (the reference case, ticket #15), polling
    // rate and HiRes wheel (ticket #20). Each write runs over the transport,
    // which finds the live child node and reads the value back.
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
    match transport::set_report_rate(profile.g502_x.report_rate).await {
        Ok((written, read_back)) if written == read_back => {
            summary.push(format!(
                "G502 X: report rate {written} ms pushed (read back {read_back} ms)"
            ));
        }
        Ok((written, read_back)) => {
            summary.push(format!(
                "G502 X: report rate {written} ms written but read back {read_back} ms (mismatch)"
            ));
        }
        Err(e) => summary.push(format!("G502 X: report rate push skipped ({e})")),
    }
    match transport::set_hires_wheel(profile.g502_x.hires_wheel).await {
        Ok((written, read_back)) if written == read_back => {
            let mode = if written {
                "high (smooth)"
            } else {
                "low (normal)"
            };
            summary.push(format!("G502 X: HiRes wheel {mode} pushed (read back)"));
        }
        Ok((written, read_back)) => {
            summary.push(format!(
                "G502 X: HiRes wheel {written} written but read back {read_back} (mismatch)"
            ));
        }
        Err(e) => summary.push(format!("G502 X: HiRes wheel push skipped ({e})")),
    }
    // G915 (ticket #21): the brightness (0x8040) and the report rate (0x8060)
    // — each write reads back. The G-key divert re-arm below is the third
    // device-side push (binding-gated by the engine).
    match transport::set_g915_brightness(profile.g915.brightness).await {
        Ok((written, read_back)) if written == read_back => {
            summary.push(format!(
                "G915: brightness {written} pushed (read back {read_back})"
            ));
        }
        Ok((written, read_back)) => {
            summary.push(format!(
                "G915: brightness {written} written but read back {read_back} (mismatch)"
            ));
        }
        Err(e) => summary.push(format!("G915: brightness push skipped ({e})")),
    }
    match transport::set_g915_report_rate(profile.g915.report_rate).await {
        Ok((written, read_back)) if written == read_back => {
            summary.push(format!(
                "G915: report rate {written} ms pushed (read back {read_back} ms)"
            ));
        }
        Ok((written, read_back)) => {
            summary.push(format!(
                "G915: report rate {written} ms written but read back {read_back} ms (mismatch)"
            ));
        }
        Err(e) => summary.push(format!("G915: report rate push skipped ({e})")),
    }
    // PRO X (ticket #21): the EQ gains (0x8310, raw V1 wire) and the sidetone
    // (0x8300). The EQ write has no read-back in the push itself (the gains
    // read is a separate surface); the sidetone's echo is the confirmation.
    match transport::write_prox_eq_gains(&profile.prox.eq).await {
        Ok(()) => summary.push(format!(
            "PRO X: EQ gains pushed ({} bands)",
            profile.prox.eq.len()
        )),
        Err(e) => summary.push(format!("PRO X: EQ gains push skipped ({e})")),
    }
    match transport::set_prox_sidetone(profile.prox.sidetone).await {
        Ok(echo) => {
            summary.push(format!(
                "PRO X: sidetone {} pushed (echo {echo})",
                profile.prox.sidetone
            ));
        }
        Err(e) => summary.push(format!("PRO X: sidetone push skipped ({e})")),
    }
    // The device-side remaps (ticket #17): re-arm the G915's G-key divert and
    // — only when the Profile has an explicit firmware binding — the G502 X's
    // (complete) spy mapping / host mode on their live nodes. The divert
    // resets on every re-enumeration, so that push is unconditional; the
    // mouse pushes are gated by the engine (a learned map alone pushes
    // nothing, and never a spy start — the Button-Spy is a
    // discovery-session mechanism only; a standing spy start or an
    // incomplete standing mapping both silenced the mouse's clicks: the
    // hardware incidents — see `crate::remap::rearm`).
    if let Ok(node) = transport::find_live_node(0x4099).await {
        let pushes = rearm_pushes(crate::device::DeviceKind::G502X, profile);
        match real::rearm_node(&node, &pushes).await {
            Ok(()) if !pushes.is_empty() => {
                let mut parts = Vec::new();
                if pushes.iter().any(|p| matches!(p, RearmPush::SpyMapping(_))) {
                    parts.push("mapping");
                }
                if pushes.iter().any(|p| matches!(p, RearmPush::SpyHostMode)) {
                    parts.push("host mode");
                }
                summary.push(format!(
                    "G502 X: device-side remap re-armed ({} push(es): {})",
                    pushes.len(),
                    parts.join(", ")
                ));
            }
            Ok(()) => {} // nothing owed
            Err(e) => summary.push(format!("G502 X: device-side remap re-arm skipped ({e})")),
        }
    }
    if let Ok(node) = transport::find_live_node(0xc33e).await {
        let pushes = rearm_pushes(crate::device::DeviceKind::G915, profile);
        match real::rearm_node(&node, &pushes).await {
            Ok(()) if !pushes.is_empty() => {
                summary.push(format!(
                    "G915: G-key divert re-armed ({} push(es))",
                    pushes.len()
                ));
            }
            Ok(()) => {} // nothing owed
            Err(e) => summary.push(format!("G915: G-key divert re-arm skipped ({e})")),
        }
    }
    summary
}

/// The re-arm pushes owed by one Device kind (re-exported for the CLI's
/// listings — the same set [`push_profile`] writes).
#[must_use]
pub fn device_side_pushes(kind: crate::device::DeviceKind, profile: &Profile) -> Vec<RearmPush> {
    rearm_pushes(kind, profile)
}

/// One Device's push outcome over the real transport: `Ok` when every write
/// for that kind landed (or the Device is simply not present — a skip, not a
/// failure), `Err(reason)` when a write was attempted and did not confirm.
pub enum PushOutcome {
    /// Every write for this Device landed (or it is not present — skipped).
    Ok,
    /// A write was attempted and failed / did not read back (the toast path).
    Failed(String),
}

/// Push the active Profile over the **real transport**, returning one
/// [`PushOutcome`] per Device kind that has a v1 push surface. This is the
/// production counterpart of [`push_profile`] for the D-Bus edit side's
/// immediate push (ticket #20): unlike the best-effort summary above, the
/// caller needs to know *whether* the writes reached the device so a failed
/// push surfaces as the UI's `Device` error (the toast) while the edit stays
/// persisted (the next Activation retries it — ADR-0004).
///
/// A Device that is not present / not live yields `Ok` (a skip, not a
/// failure): the edit is stored and the next state change retries it.
pub async fn push_profile_strict(
    profile: &Profile,
) -> Vec<(crate::device::DeviceKind, PushOutcome)> {
    let mut outcomes = Vec::new();
    // G502 X: DPI, polling rate, HiRes wheel — each write reads back; a
    // mismatch or a transport error is a failure the UI must show.
    let mut g502_failures = Vec::new();
    match transport::set_dpi(profile.g502_x.dpi).await {
        Ok((written, read_back)) if written == read_back => {}
        Ok((written, read_back)) => g502_failures.push(format!(
            "DPI {written} written but read back {read_back} (mismatch)"
        )),
        Err(e) => g502_failures.push(format!("DPI push failed ({e})")),
    }
    match transport::set_report_rate(profile.g502_x.report_rate).await {
        Ok((written, read_back)) if written == read_back => {}
        Ok((written, read_back)) => g502_failures.push(format!(
            "report rate {written} ms written but read back {read_back} ms (mismatch)"
        )),
        Err(e) => g502_failures.push(format!("report rate push failed ({e})")),
    }
    match transport::set_hires_wheel(profile.g502_x.hires_wheel).await {
        Ok((written, read_back)) if written == read_back => {}
        Ok((written, read_back)) => g502_failures.push(format!(
            "HiRes wheel {written} written but read back {read_back} (mismatch)"
        )),
        Err(e) => g502_failures.push(format!("HiRes wheel push failed ({e})")),
    }
    // The device-side remaps re-arm on the same live node (gated by the
    // engine — a learned map alone pushes nothing; see `rearm`).
    #[allow(clippy::collapsible_if)]
    if g502_failures.is_empty() {
        if let Ok(node) = transport::find_live_node(0x4099).await {
            let pushes = rearm_pushes(crate::device::DeviceKind::G502X, profile);
            if let Err(e) = real::rearm_node(&node, &pushes).await {
                g502_failures.push(format!("device-side remap re-arm failed ({e})"));
            }
        }
    }
    outcomes.push((
        crate::device::DeviceKind::G502X,
        if g502_failures.is_empty() {
            PushOutcome::Ok
        } else {
            PushOutcome::Failed(g502_failures.join("; "))
        },
    ));
    // G915 (ticket #21): the brightness + report-rate pushes (each reads
    // back), then the G-key divert re-arm (unconditional — its state cannot be
    // read back). A not-present Device is a skip, not a failure: no outcome
    // is pushed when the live node cannot be found.
    if let Ok(node) = transport::find_live_node(0xc33e).await {
        let mut g915_failures = Vec::new();
        match transport::set_g915_brightness(profile.g915.brightness).await {
            Ok((written, read_back)) if written == read_back => {}
            Ok((written, read_back)) => g915_failures.push(format!(
                "brightness {written} written but read back {read_back} (mismatch)"
            )),
            Err(e) => g915_failures.push(format!("brightness push failed ({e})")),
        }
        match transport::set_g915_report_rate(profile.g915.report_rate).await {
            Ok((written, read_back)) if written == read_back => {}
            Ok((written, read_back)) => g915_failures.push(format!(
                "report rate {written} ms written but read back {read_back} ms (mismatch)"
            )),
            Err(e) => g915_failures.push(format!("report rate push failed ({e})")),
        }
        if g915_failures.is_empty() {
            let pushes = rearm_pushes(crate::device::DeviceKind::G915, profile);
            if let Err(e) = real::rearm_node(&node, &pushes).await {
                g915_failures.push(format!("G-key divert re-arm failed ({e})"));
            }
        }
        outcomes.push((
            crate::device::DeviceKind::G915,
            if g915_failures.is_empty() {
                PushOutcome::Ok
            } else {
                PushOutcome::Failed(g915_failures.join("; "))
            },
        ));
    }
    // PRO X (ticket #21): the EQ gains (raw V1 write) + the sidetone (the
    // echo is the confirmation). A not-present Device is a skip, not a
    // failure: no outcome is pushed when the live node cannot be found.
    if transport::find_live_node(0x0aba).await.is_ok() {
        let mut prox_failures = Vec::new();
        match transport::write_prox_eq_gains(&profile.prox.eq).await {
            Ok(()) => {}
            Err(e) => prox_failures.push(format!("EQ gains write failed ({e})")),
        }
        match transport::set_prox_sidetone(profile.prox.sidetone).await {
            Ok(_) => {}
            Err(e) => prox_failures.push(format!("sidetone write failed ({e})")),
        }
        outcomes.push((
            crate::device::DeviceKind::ProX,
            if prox_failures.is_empty() {
                PushOutcome::Ok
            } else {
                PushOutcome::Failed(prox_failures.join("; "))
            },
        ));
    }
    outcomes
}

/// The spy push set of the active Profile (the CLI's `hidra button list`
/// shows the device-side mapping this produces).
#[must_use]
pub fn spy_push_summary(profile: &Profile) -> spy::SpyPush {
    spy::spy_push(&profile.g502_x)
}

#[cfg(test)]
mod tests {
    // The real transport needs a hidraw node (not run in CI). The pure logic
    // it adapts (the push set, the engine) is tested in `super::activate`.
}
