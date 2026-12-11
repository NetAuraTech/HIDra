//! The Mapping engine: a captured input event → what the Core reinjects
//! (ticket #16, ADR-0002).
//!
//! The engine is the **decision half** of host-side capture, deliberately free
//! of any evdev I/O so it runs on the in-memory
//! [`InputChannel`](crate::input::InputChannel) fake:
//!
//! - an event whose `EV_KEY` code matches an active [`MappingInput`] is
//!   **not** forwarded: its press injects the action (a key press, a click
//!   press, or — for `Macro` — the Macro's **full action sequence**, delays
//!   included) and its release injects the action's release;
//! - every other event (motion, wheel, unmapped keys, **system keys** — Super,
//!   lock, power …) is **re-injected untouched**: the Core never drops an
//!   event, so the OS pipeline sees the device exactly as it would without
//!   HIDra, minus the remaps.
//!
//! Repeated `EV_KEY` value 2 (key autorepeat) of a mapped input is swallowed
//! (the action's key is already held down by the first press).

use evdev::{EventType, InputEvent};

use crate::capture::macro_engine::MacroStep;
use crate::config::{Macro, Mapping, MappingAction, MappingInput};

/// What the engine decided to do with one captured event — the observable a
/// test (or the capture loop) reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventDecision {
    /// Re-inject the event exactly as captured (the event passed through).
    Pass(InputEvent),
    /// Inject these events instead of the captured one (a remapped key press
    /// or release).
    Inject(Vec<InputEvent>),
    /// Replay this Macro instead of the captured one (a Mapping whose action
    /// is a Macro): the ordered press/release steps with their delays — the
    /// Macro engine's sequence, fired on the press.
    ReplayMacro(Vec<MacroStep>),
    /// Swallow the event: it produced no output (an autorepeat of a mapped
    /// input, a mapped press whose Macro is unknown, or a mapped release of
    /// a Macro action — the sequence already ran on the press).
    Drop,
}

/// The Mapping engine over one device's active remap table.
///
/// Built from the active Profile's `key_mappings` (G915) / `mappings`
/// (G502 X) and its `macros` map; the capture loop feeds it every captured
/// event and reinjects the decisions on the [`InputChannel`](crate::input::InputChannel).
///
/// Interiorly mutable (ticket #54): the daemon's capture session
/// ([`crate::capture::daemon`]) **swaps the active table in place** when the
/// active Profile changes (an Activation) or a standard-mapping edit lands —
/// a rebuild on the fly, no restart and no re-grab. Every other consumer
/// keeps the immutable `from_mappings` contract.
#[derive(Debug)]
pub struct MappingEngine {
    /// The remap table: input code → action. Swapped in place by the
    /// daemon's capture session on an edit / Activation (ticket #54).
    table: std::sync::RwLock<Vec<(u16, MappingAction)>>,
    /// The Profile's Macros, keyed by id (resolved for `MappingAction::Macro`).
    macros: std::sync::RwLock<std::collections::HashMap<String, Macro>>,
}

impl Default for MappingEngine {
    fn default() -> Self {
        Self {
            table: std::sync::RwLock::new(Vec::new()),
            macros: std::sync::RwLock::new(std::collections::HashMap::new()),
        }
    }
}

impl MappingEngine {
    /// An engine with no mappings (everything passes through).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the engine from a list of Mappings and the Macro table they may
    /// reference. A duplicate input code keeps the **last** Mapping (the
    /// later table entry wins — mirrors the Config store's list semantics).
    #[must_use]
    pub fn from_mappings(
        mappings: &[Mapping],
        macros: &std::collections::HashMap<String, Macro>,
    ) -> Self {
        let table = mappings
            .iter()
            .map(|m| (input_code(&m.input), m.action.clone()))
            .collect();
        Self {
            table: std::sync::RwLock::new(table),
            macros: std::sync::RwLock::new(macros.clone()),
        }
    }

    /// Swap this engine's active table + Macro set for another Profile's, in
    /// place (ticket #54): the daemon's capture session rebuilds the engines
    /// on an Activation / standard-mapping edit while the pump threads keep
    /// reading events through the same handles — no restart, no re-grab.
    pub fn reload_from(
        &self,
        mappings: &[Mapping],
        macros: &std::collections::HashMap<String, Macro>,
    ) {
        let table: Vec<(u16, MappingAction)> = mappings
            .iter()
            .map(|m| (input_code(&m.input), m.action.clone()))
            .collect();
        *self.table.write().unwrap() = table;
        *self.macros.write().unwrap() = macros.clone();
    }

    /// The code of a Mapping's input (a key and a button share the `EV_KEY`
    /// space; only the semantic role differs).
    #[must_use]
    pub fn mappings(&self) -> Vec<(u16, MappingAction)> {
        self.table.read().unwrap().clone()
    }

    /// Decide what to do with one captured event.
    pub fn on_event(&self, event: &InputEvent) -> EventDecision {
        // Only EV_KEY events can be mapped (inputs are key/button codes).
        if event.event_type() != EventType::KEY {
            return EventDecision::Pass(*event);
        }
        // The action is cloned out under the read lock (a reload may swap the
        // table at any moment — ticket #54); the decision is then built on
        // the owned copy, never holding the lock across the match.
        let action = self
            .table
            .read()
            .unwrap()
            .iter()
            .find(|(code, _)| *code == event.code())
            .map(|(_, action)| action.clone());
        let Some(action) = action else {
            return EventDecision::Pass(*event);
        };
        // value: 1 = press, 2 = autorepeat, 0 = release.
        match event.value() {
            0 => match action {
                // A Macro's full sequence ran on the press; the release has
                // nothing left to inject.
                MappingAction::Macro { .. } | MappingAction::None => EventDecision::Drop,
                other => EventDecision::Inject(vec![key_event(action_code(&other), 0)]),
            },
            1 => match action {
                MappingAction::Key { code } | MappingAction::Click { button: code } => {
                    EventDecision::Inject(vec![key_event(code, 1)])
                }
                MappingAction::Macro { id } => {
                    let macro_ = self.macros.read().unwrap().get(&id).cloned();
                    match macro_ {
                        // The Macro's full action sequence (ordered
                        // press/release + delays) — fired on the press,
                        // Core-only.
                        Some(macro_) => EventDecision::ReplayMacro(
                            crate::capture::macro_engine::MacroEngine::new().sequence(&macro_),
                        ),
                        None => EventDecision::Drop,
                    }
                }
                MappingAction::None => EventDecision::Drop,
            },
            _ => EventDecision::Drop, // autorepeat of a mapped input
        }
    }
}

/// The evdev code of a [`MappingInput`] (keys and buttons share `EV_KEY`).
fn input_code(input: &MappingInput) -> u16 {
    match input {
        MappingInput::Key(code) | MappingInput::Button(code) => *code,
    }
}

/// The key/button code an action injects (for the release edge).
fn action_code(action: &MappingAction) -> u16 {
    match action {
        MappingAction::Key { code } | MappingAction::Click { button: code } => *code,
        MappingAction::Macro { .. } | MappingAction::None => 0,
    }
}

/// Build a raw `EV_KEY` event (a `0` timestamp — uinput re-stamps it).
fn key_event(code: u16, value: i32) -> InputEvent {
    InputEvent::new(EventType::KEY.0, code, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::macro_engine::MacroStep;
    use crate::config::{Macro, MacroAction, MacroActionKind};

    fn macros() -> std::collections::HashMap<String, Macro> {
        let mut m = std::collections::HashMap::new();
        m.insert(
            "spam".into(),
            Macro {
                actions: vec![
                    MacroAction {
                        kind: MacroActionKind::Press,
                        code: 30,
                        delay_ms: 0,
                    },
                    MacroAction {
                        kind: MacroActionKind::Release,
                        code: 30,
                        delay_ms: 80,
                    },
                ],
            },
        );
        m
    }

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent::new(EventType::KEY.0, code, value)
    }

    fn rel(x: i32) -> InputEvent {
        InputEvent::new(EventType::RELATIVE.0, 0, x)
    }

    #[test]
    fn unmapped_key_passes_through_untouched() {
        let engine = MappingEngine::from_mappings(&[], &macros());
        let ev = key(48, 1); // KEY_B, unmapped
        assert_eq!(engine.on_event(&ev), EventDecision::Pass(ev));
    }

    #[test]
    fn mapped_key_press_injects_the_action_key() {
        // Press A (30) → inject B (48) press.
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Key { code: 48 },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        assert_eq!(
            engine.on_event(&key(30, 1)),
            EventDecision::Inject(vec![key(48, 1)])
        );
        assert_eq!(
            engine.on_event(&key(30, 0)),
            EventDecision::Inject(vec![key(48, 0)])
        );
    }

    #[test]
    fn mapped_button_click_injects_the_click() {
        // Button 275 (G-shift) → inject BTN_LEFT (272) click.
        let mappings = vec![Mapping {
            input: MappingInput::Button(275),
            action: MappingAction::Click { button: 272 },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        assert_eq!(
            engine.on_event(&key(275, 1)),
            EventDecision::Inject(vec![key(272, 1)])
        );
        assert_eq!(
            engine.on_event(&key(275, 0)),
            EventDecision::Inject(vec![key(272, 0)])
        );
    }

    #[test]
    fn mapped_action_none_swallows_both_edges() {
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::None,
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        assert_eq!(engine.on_event(&key(30, 1)), EventDecision::Drop);
        assert_eq!(engine.on_event(&key(30, 0)), EventDecision::Drop);
    }

    #[test]
    fn system_keys_pass_through_untouched() {
        // Super (KEY_LEFTMETA), power, sleep: never mapped here → passthrough,
        // byte-identical (ADR-0002: system keys pass through untouched).
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Key { code: 48 },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        for code in [125u16, 116, 142] {
            let ev = key(code, 1);
            assert_eq!(engine.on_event(&ev), EventDecision::Pass(ev));
        }
    }

    #[test]
    fn non_key_events_always_pass_through() {
        // Motion and wheel events are never remapped (only EV_KEY inputs are).
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Key { code: 48 },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        let ev = rel(12);
        assert_eq!(engine.on_event(&ev), EventDecision::Pass(ev));
    }

    #[test]
    fn autorepeat_of_a_mapped_input_is_dropped() {
        // Value 2 (autorepeat) of a mapped input: no extra injection — the
        // action's key is already held down by the first press.
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Key { code: 48 },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        assert_eq!(engine.on_event(&key(30, 2)), EventDecision::Drop);
    }

    #[test]
    fn macro_mapping_press_replays_the_full_macro_sequence() {
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Macro { id: "spam".into() },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        // The press fires the Macro's FULL ordered sequence (press + release
        // with the declared delay) — not just the first event.
        assert_eq!(
            engine.on_event(&key(30, 1)),
            EventDecision::ReplayMacro(vec![
                MacroStep {
                    delay_ms: 0,
                    event: key(30, 1),
                },
                MacroStep {
                    delay_ms: 80,
                    event: key(30, 0),
                },
            ]),
            "the press replays the Macro's full action sequence with delays"
        );
        assert_eq!(
            engine.on_event(&key(30, 0)),
            EventDecision::Drop,
            "the release injects nothing (the Macro sequence already ran)"
        );
    }

    #[test]
    fn unknown_macro_id_drops_the_press() {
        let mappings = vec![Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Macro { id: "nope".into() },
        }];
        let engine = MappingEngine::from_mappings(&mappings, &macros());
        assert_eq!(engine.on_event(&key(30, 1)), EventDecision::Drop);
    }
}
