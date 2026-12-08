//! The guided discovery engine (ticket #17): learn the G502 X's Button-Spy
//! slot↔button map on the user's actual device.
//!
//! There is **no public slot map** for WPID `4099` (research r2 GAP n°2 —
//! OpenLogi ships layouts only for the G502 LIGHTSPEED and the G903), so the
//! map is learned at runtime: the user presses one firmware button at a time
//! ("press the top side button now…"), the spy reports which slot went down,
//! and the engine records `slot → evdev button` in the Config store
//! ([`G502XConfig::slot_map`](crate::config::G502XConfig::slot_map)).
//!
//! The engine is **pure**: it consumes the spy's held-slot mask stream (the
//! same reports the runtime engine decodes) and decides what to learn — no
//! HID++ I/O, no stdin. The interactive half (the prompts, the reading of the
//! live spy stream) is the CLI's; this is the learn/decide half, unit-tested
//! hardware-free.
//!
//! # Rules
//!
//! - One press at a time: a report that holds **exactly one** new slot is a
//!   learnable press; the slot is recorded against the button the user just
//!   named (the CLI asks "which button was that?").
//! - A report holding several slots at once (or zero) is **not** learnable —
//!   the flow asks the user to press one button only.
//! - The learned map is stored in the Config store and the flow is **not
//!   re-run** afterwards: [`discovery_needed`] is false once a map exists.
//! - The flow **owns the spy's lifetime**: [`run_spy_session`] wraps the
//!   interactive flow and stops the Button-Spy when it ends — success, error,
//!   or interrupt — so the device never stays in spy mode after discovery
//!   (an active spy reports button presses as HID++ events instead of normal
//!   HID reports: the mouse has no working clicks — the hardware incident).

use std::collections::HashMap;
use std::future::Future;

use crate::config::G502XConfig;

/// The spy-session seam: the two device writes a discovery session owes, in
/// the order the session owns them.
///
/// A discovery session is the **only** thing that ever starts the Button-Spy
/// (the standing re-arm never does — [`super::rearm`]), and it must stop the
/// spy when it ends: success, error, or interrupt. While the spy is active
/// the device reports button presses as HID++ events instead of normal HID
/// reports, so leaving it running leaves the mouse with no working clicks
/// (the hardware incident). This trait is the fake-testable half of that
/// contract; the real transport implements it over the typed `0x8110`
/// feature ([`super::real`]).
pub trait SpySession: Send {
    /// Start the spy (`0x8110` fn `0x01`) — the session's opening write.
    fn start(&mut self) -> impl Future<Output = Result<(), String>> + Send;

    /// Stop the spy (`0x8110` fn `0x02`) — the session's closing write, run
    /// on **every** exit path. Idempotent: calling it twice is safe.
    fn stop(&mut self) -> impl Future<Output = Result<(), String>> + Send;
}

/// An in-memory [`SpySession`] fake: records the start/stop calls in order,
/// so a test can assert the flow stopped the spy when it ended.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct FakeSpySession {
    /// The calls the session made, in order (`"start"` / `"stop"`).
    pub calls: Vec<&'static str>,
    /// Whether the spy is running (set by [`Self::start`], cleared by
    /// [`Self::stop`]) — the observable the tests assert on.
    pub running: bool,
}

#[cfg(test)]
impl SpySession for FakeSpySession {
    async fn start(&mut self) -> Result<(), String> {
        self.calls.push("start");
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), String> {
        self.calls.push("stop");
        self.running = false;
        Ok(())
    }
}

/// Run one Button-Spy session around `flow`: start the spy, run the flow,
/// and **stop the spy on every exit path** — the flow's success, its error,
/// or an interrupt carried as an error. The device never stays in spy mode
/// after discovery.
///
/// The flow's own result is returned unchanged; the stop's result is returned
/// alongside it so the caller can surface a failed stop (a spy left active
/// silences the mouse until the next replug — worth a loud warning, never
/// silent). The stop always runs after a successful start, even when the
/// flow failed.
pub async fn run_spy_session<S: SpySession, F, Fut>(
    spy: &mut S,
    flow: F,
) -> (Result<(), String>, Result<(), String>)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    if let Err(e) = spy.start().await {
        // The spy never started: the flow cannot run, and there is no spy
        // to stop.
        return (Err(e), Ok(()));
    }
    let result = flow().await;
    let stopped = spy.stop().await;
    (result, stopped)
}

/// The discovery state: what the flow has learned so far.
#[derive(Debug, Clone, Default)]
pub struct DiscoverSession {
    /// The slot→button map learned during this run (merged into the
    /// Profile's `slot_map` on [`Self::finish`]).
    learned: HashMap<u16, u16>,
    /// The slots the user has already named (re-pressing a learned slot is a
    /// no-op — the flow moves on).
    seen: Vec<u16>,
}

/// What one held-slot mask report means for the discovery flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoverReport {
    /// The report holds exactly one new slot: record it as the pressed slot.
    Learned {
        /// The 1-based slot the user just pressed.
        slot: u16,
        /// The button the flow asks the user to name for it.
        prompt: String,
    },
    /// The report is not learnable (several slots at once, or none): ask the
    /// user to press **one** button only.
    Retry {
        /// How many slots the report held.
        slots: usize,
    },
    /// The slot was already learned in this run: no-op.
    AlreadyLearned {
        /// The slot that came back.
        slot: u16,
    },
}

impl DiscoverSession {
    /// A fresh discovery session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one held-slot mask report (the spy's raw u16, bit n = slot n+1).
    ///
    /// `label` names the button the user is about to press (the CLI's prompt
    /// text, e.g. "the top side button"). A report holding exactly one
    /// *new* slot is learnable; the slot is recorded against `label`'s button
    /// once the user names it (the CLI calls [`Self::name`] — the mask alone
    /// cannot know which evdev button the slot is).
    pub fn on_mask(&mut self, mask: u16, label: &str) -> DiscoverReport {
        let held: Vec<u16> = (0..u16::BITS)
            .filter(|bit| mask & (1 << bit) != 0)
            .map(|bit| bit as u16 + 1)
            .collect();
        match held.as_slice() {
            [] => DiscoverReport::Retry { slots: 0 },
            [slot] if self.seen.contains(slot) => DiscoverReport::AlreadyLearned { slot: *slot },
            [slot] => {
                self.seen.push(*slot);
                DiscoverReport::Learned {
                    slot: *slot,
                    prompt: format!("press the {label} — which button is slot {slot}?"),
                }
            }
            _ => DiscoverReport::Retry { slots: held.len() },
        }
    }

    /// Record the evdev button code the user named for `slot`.
    pub fn name(&mut self, slot: u16, button: u16) {
        self.learned.insert(slot, button);
    }

    /// The map learned so far (slot → evdev button).
    #[must_use]
    pub fn learned(&self) -> &HashMap<u16, u16> {
        &self.learned
    }

    /// Merge the learned map into a Profile **without** consuming the session
    /// (the CLI persists after every learned slot, so an interrupted flow
    /// keeps what it learned).
    pub fn clone_learned_into(&self, profile: &mut G502XConfig) {
        for (&slot, &button) in &self.learned {
            profile.slot_map.insert(slot, button);
        }
    }

    /// Merge the learned map into the Profile's `slot_map` (the Config store
    /// is the single source of truth — the flow's result is persisted).
    pub fn finish(self, profile: &mut G502XConfig) {
        for (slot, button) in self.learned {
            profile.slot_map.insert(slot, button);
        }
    }
}

/// Whether the guided discovery still needs to run: it is **not re-run**
/// afterwards — once the Profile carries a learned slot map, the flow is done.
#[must_use]
pub fn discovery_needed(profile: &G502XConfig) -> bool {
    profile.slot_map.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_new_slot_is_learned_and_prompts_for_its_button() {
        let mut session = DiscoverSession::new();
        // Slot 5 goes down (bit 4).
        assert_eq!(
            session.on_mask(0b10000, "top side button"),
            DiscoverReport::Learned {
                slot: 5,
                prompt: "press the top side button — which button is slot 5?".into(),
            }
        );
        session.name(5, 275); // the user says it is BTN_SIDE
        assert_eq!(session.learned().get(&5), Some(&275));
    }

    #[test]
    fn a_report_holding_several_slots_is_not_learnable() {
        let mut session = DiscoverSession::new();
        // Slots 1 and 3 at once: the user must press one button only.
        assert_eq!(
            session.on_mask(0b0101, "any button"),
            DiscoverReport::Retry { slots: 2 }
        );
        // An empty report: nothing was pressed.
        assert_eq!(
            session.on_mask(0, "any button"),
            DiscoverReport::Retry { slots: 0 }
        );
        assert!(session.learned().is_empty());
    }

    #[test]
    fn an_already_learned_slot_is_a_noop() {
        let mut session = DiscoverSession::new();
        session.on_mask(0b10000, "top side");
        session.name(5, 275);
        // The same slot comes back: already learned, nothing to do.
        assert_eq!(
            session.on_mask(0b10000, "top side"),
            DiscoverReport::AlreadyLearned { slot: 5 }
        );
        assert_eq!(session.learned().len(), 1);
    }

    #[test]
    fn finish_merges_the_learned_map_into_the_profile() {
        let mut profile = G502XConfig::default();
        let mut session = DiscoverSession::new();
        session.on_mask(0b10000, "top side");
        session.name(5, 275);
        session.on_mask(0b1000000000, "dpi up");
        session.name(9, 276);
        session.finish(&mut profile);
        assert_eq!(profile.slot_map.get(&5), Some(&275));
        assert_eq!(profile.slot_map.get(&9), Some(&276));
        // The map is now learned: the flow is not re-run.
        assert!(!discovery_needed(&profile));
    }

    #[test]
    fn discovery_is_needed_only_before_a_map_exists() {
        let profile = G502XConfig::default();
        assert!(discovery_needed(&profile));
    }

    #[tokio::test]
    async fn the_spy_is_stopped_when_the_flow_ends_successfully() {
        // The hardware incident's other half: `hidra discover` starts the
        // spy, and the flow must STOP it when it ends — an active spy
        // silences the mouse's clicks. Asserted on the fake: the session's
        // calls are exactly start → stop, and the spy is not left running.
        let mut spy = FakeSpySession::default();
        let (flow, stopped) = run_spy_session(&mut spy, || async { Ok(()) }).await;
        assert_eq!(flow, Ok(()));
        assert_eq!(stopped, Ok(()));
        assert_eq!(spy.calls, vec!["start", "stop"]);
        assert!(
            !spy.running,
            "the device must not stay in spy mode after discovery"
        );
    }

    #[tokio::test]
    async fn the_spy_is_stopped_when_the_flow_ends_with_an_error() {
        // A failing flow (timeout, closed stream, bad input, Ctrl-C carried
        // as an error) still stops the spy — the stop runs on every exit
        // path, never only on success.
        let mut spy = FakeSpySession::default();
        let (flow, stopped) = run_spy_session(&mut spy, || async {
            Err(String::from("no button press within 30 s"))
        })
        .await;
        assert_eq!(flow, Err(String::from("no button press within 30 s")));
        assert_eq!(stopped, Ok(()));
        assert_eq!(spy.calls, vec!["start", "stop"]);
        assert!(
            !spy.running,
            "an errored flow must not leave the spy running"
        );
    }

    #[tokio::test]
    async fn a_failed_start_never_leaves_a_half_started_spy() {
        // When the start write itself fails there is no spy to stop: the
        // session reports the start error and does not call stop.
        struct FailingStart;
        impl SpySession for FailingStart {
            async fn start(&mut self) -> Result<(), String> {
                Err(String::from("spy start failed"))
            }
            async fn stop(&mut self) -> Result<(), String> {
                unreachable!("the stop must not run when the start failed")
            }
        }
        let mut spy = FailingStart;
        let (flow, stopped) = run_spy_session(&mut spy, || async { Ok(()) }).await;
        assert_eq!(flow, Err(String::from("spy start failed")));
        assert_eq!(stopped, Ok(()));
    }
}
