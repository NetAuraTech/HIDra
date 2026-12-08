//! The Macro engine: replay a [`Macro`] as an ordered sequence of uinput
//! actions with delays (ticket #16, ADR-0002).
//!
//! A Macro (GLOSSARY) is an ordered list of press/release actions with
//! per-step delays. The engine turns it into the exact [`InputEvent`]
//! sequence the Core reinjects on the [`InputChannel`](crate::input::InputChannel)
//! — the uinput action sequence the ticket asks the unit tests to assert —
//! and the capture loop drives the real replay (Core-only: the UI is never
//! involved, so a Macro fires with the UI closed).
//!
//! The engine is device-agnostic and sync: delays are *declared* in the
//! sequence (each step carries its `delay_ms`); whoever replays it decides
//! how to wait (the capture loop sleeps between steps; a test reads the
//! declared delays off the sequence).

use evdev::{EventType, InputEvent};

use crate::config::{Macro, MacroAction, MacroActionKind};

/// One step of the replay sequence the Macro engine produces: a delay to
/// honour *before* the action, and the event to reinject for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroStep {
    /// Delay before this step, in milliseconds (from the Macro's `delay_ms`).
    pub delay_ms: u32,
    /// The event to reinject (an `EV_KEY` press or release).
    pub event: InputEvent,
}

impl MacroStep {
    /// The key code of this step's event.
    #[must_use]
    pub fn code(&self) -> u16 {
        self.event.code()
    }

    /// The value of this step's event (1 = press, 0 = release).
    #[must_use]
    pub fn value(&self) -> i32 {
        self.event.value()
    }

    /// Whether this step presses a key/button.
    #[must_use]
    pub fn is_press(&self) -> bool {
        self.value() != 0
    }
}

/// The Macro engine: resolve a [`Macro`] into its uinput action sequence.
#[derive(Debug, Clone, Default)]
pub struct MacroEngine;

impl MacroEngine {
    /// A Macro engine.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// The replay sequence for `macro`: one step per action, in order, each
    /// carrying its delay and its press/release event. An empty Macro yields
    /// an empty sequence (nothing to inject).
    #[must_use]
    pub fn sequence(&self, macro_: &Macro) -> Vec<MacroStep> {
        macro_
            .actions
            .iter()
            .map(|action| MacroStep {
                delay_ms: action.delay_ms,
                event: key_event(action),
            })
            .collect()
    }

    /// The raw event sequence (what a reinjection loop writes, delays aside).
    #[must_use]
    pub fn events(&self, macro_: &Macro) -> Vec<InputEvent> {
        self.sequence(macro_)
            .into_iter()
            .map(|step| step.event)
            .collect()
    }
}

/// Build the `EV_KEY` event of one Macro action.
fn key_event(action: &MacroAction) -> InputEvent {
    let value = match action.kind {
        MacroActionKind::Press => 1,
        MacroActionKind::Release => 0,
    };
    InputEvent::new(EventType::KEY.0, action.code, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Macro;

    fn a(kind: MacroActionKind, code: u16, delay_ms: u32) -> MacroAction {
        MacroAction {
            kind,
            code,
            delay_ms,
        }
    }

    #[test]
    fn sequence_is_the_ordered_press_release_steps_with_their_delays() {
        // A→B typed as a Macro: A press, A release, delay, B press, B release.
        let macro_ = Macro {
            actions: vec![
                a(MacroActionKind::Press, 30, 0),
                a(MacroActionKind::Release, 30, 50),
                a(MacroActionKind::Press, 48, 80),
                a(MacroActionKind::Release, 48, 50),
            ],
        };
        let engine = MacroEngine::new();
        let steps = engine.sequence(&macro_);
        assert_eq!(steps.len(), 4);
        // Ordered actions, each with its own delay.
        let delays: Vec<u32> = steps.iter().map(|s| s.delay_ms).collect();
        assert_eq!(delays, [0, 50, 80, 50]);
        // Press/release edges in order.
        let events: Vec<(u16, i32)> = steps.iter().map(|s| (s.code(), s.value())).collect();
        assert_eq!(events, [(30, 1), (30, 0), (48, 1), (48, 0)]);
    }

    #[test]
    fn events_are_ev_key_events_reinjectable_on_the_channel() {
        let macro_ = Macro {
            actions: vec![
                a(MacroActionKind::Press, 272, 0),
                a(MacroActionKind::Release, 272, 0),
            ],
        };
        let engine = MacroEngine::new();
        let events = engine.events(&macro_);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type(), EventType::KEY);
        assert_eq!(events[1].event_type(), EventType::KEY);
        assert_eq!(events[0].value(), 1);
        assert_eq!(events[1].value(), 0);
    }

    #[test]
    fn an_empty_macro_yields_an_empty_sequence() {
        let macro_ = Macro { actions: vec![] };
        let engine = MacroEngine::new();
        assert!(engine.sequence(&macro_).is_empty());
        assert!(engine.events(&macro_).is_empty());
    }

    #[test]
    fn a_click_macro_is_press_then_release_of_the_button() {
        // A Macro that is a plain click: BTN_LEFT press + release.
        let macro_ = Macro {
            actions: vec![
                a(MacroActionKind::Press, 272, 0),
                a(MacroActionKind::Release, 272, 120),
            ],
        };
        let steps = MacroEngine::new().sequence(&macro_);
        assert!(steps[0].is_press());
        assert!(!steps[1].is_press());
        assert_eq!(steps[1].delay_ms, 120);
    }
}
