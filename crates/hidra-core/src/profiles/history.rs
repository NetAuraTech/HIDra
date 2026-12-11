//! The write history — the log of every feature write Activation performed
//! (or attempted), surfaced in the UI's System tab (spec §6) and the visible
//! half of "a failed push is not fatal" (ADR-0004: a failed write is retried
//! on the next state change **and surfaced**, never dropped silently).
//!
//! The history is in-memory runtime state (the Config store stays the single
//! source of truth for Profile *content*; the history is observability, not
//! configuration). It records one entry per attempted write:
//!
//! - [`Outcome::Ok`] — the write reached the Device and was absorbed.
//! - [`Outcome::Failed`] — the write did **not** reach the Device (asleep,
//!   link inactive, unknown feature). The entry names the failure so a retry
//!   on the next Activation can be diagnosed.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// What happened to one attempted feature write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The write reached the Device.
    Ok,
    /// The write did not reach the Device; carries the failure message.
    Failed(String),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ok => write!(f, "ok"),
            Self::Failed(msg) => write!(f, "failed: {msg}"),
        }
    }
}

/// One attempted feature write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteEntry {
    /// The logical Device kind the write targeted (G915 / G502 X / PRO X).
    pub kind: crate::device::DeviceKind,
    /// The Device serial the write targeted.
    pub serial: String,
    /// The HID++ feature id written (e.g. `0x2201` ADJUSTABLE DPI).
    pub feature: u16,
    /// The feature register written.
    pub register: u8,
    /// The raw bytes the write carried (the Profile's value, encoded).
    pub value: Vec<u8>,
    /// Whether the write reached the Device.
    pub outcome: Outcome,
    /// When the attempt was made (Unix epoch milliseconds — the System tab's
    /// history rows carry a "time" column, spec §6; the ticket's "write
    /// history (device, feature, result, time)").
    pub at_ms: u64,
}

impl WriteEntry {
    /// One attempted feature write, timestamped now (the normal recording
    /// path — [`WriteHistory::record`]).
    #[must_use]
    pub fn new(
        kind: crate::device::DeviceKind,
        serial: impl Into<String>,
        feature: u16,
        register: u8,
        value: Vec<u8>,
        outcome: Outcome,
    ) -> Self {
        Self {
            kind,
            serial: serial.into(),
            feature,
            register,
            value,
            outcome,
            at_ms: now_ms(),
        }
    }
}

/// The current wall-clock time in Unix epoch milliseconds (0 on a clock
/// before the epoch — a history timestamp degrades to the start of time,
/// never to a panic).
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The write history: an append-only log of every attempted write.
///
/// The UI's System tab reads it to surface push results ("write history",
/// spec §6); tests assert on it to prove a failed push is recorded (and not
/// fatal) and a retried push is recorded again.
#[derive(Debug, Default)]
pub struct WriteHistory {
    entries: std::sync::Mutex<Vec<WriteEntry>>,
}

impl WriteHistory {
    /// An empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one attempted write.
    pub fn record(&self, entry: WriteEntry) {
        self.entries.lock().unwrap().push(entry);
    }

    /// Every recorded entry, oldest first.
    #[must_use]
    pub fn entries(&self) -> Vec<WriteEntry> {
        self.entries.lock().unwrap().clone()
    }

    /// The number of recorded entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    /// Whether nothing has been recorded yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The entries whose write did **not** reach the Device — the pushes the
    /// next Activation retries.
    #[must_use]
    pub fn failures(&self) -> Vec<WriteEntry> {
        self.entries()
            .into_iter()
            .filter(|e| matches!(e.outcome, Outcome::Failed(_)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::DeviceKind;

    #[test]
    fn records_ok_and_failed_writes() {
        let history = WriteHistory::new();
        history.record(WriteEntry::new(
            DeviceKind::G502X,
            "7C61EB01",
            0x2201,
            0x00,
            vec![0x50, 0x09],
            Outcome::Ok,
        ));
        history.record(WriteEntry::new(
            DeviceKind::G502X,
            "7C61EB01",
            0x2201,
            0x00,
            vec![0x50, 0x09],
            Outcome::Failed("device offline".into()),
        ));
        assert_eq!(history.len(), 2);
        assert_eq!(history.failures().len(), 1);
        assert_eq!(history.entries()[0].outcome, Outcome::Ok);
        assert!(matches!(
            history.entries()[1].outcome,
            Outcome::Failed(ref msg) if msg == "device offline"
        ));
        assert!(
            history.entries()[0].at_ms > 0,
            "every entry carries a timestamp (the System tab's time column)"
        );
    }

    #[test]
    fn empty_history_has_no_failures() {
        let history = WriteHistory::new();
        assert!(history.is_empty());
        assert!(history.failures().is_empty());
    }
}
