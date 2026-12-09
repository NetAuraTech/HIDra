//! The Button-Spy decode engine (ticket #17): held-slot mask → press/release,
//! and the device-side push set for the G502 X's firmware buttons.
//!
//! The G502 X exposes **no** Reprog Controls (`0x1B0x`) feature — its
//! firmware-only buttons (DPI shift, profile cycle, DPI up/down, …) emit
//! nothing on evdev, and the only channel that makes them visible to a Linux
//! host is the MOUSE BUTTON SPY feature (`0x8110`) (research r2 §2.3). The
//! feature streams a **u16 big-endian mask of the physically held slots**
//! (bit `n` = slot `n+1`); diffing consecutive masks yields press/release
//! edges. The engine here is the pure decode half — no HID++ I/O — so it is
//! unit-tested hardware-free against the in-memory [`Device`](crate::device::Device)
//! fake, exactly like the T5 capture engines.
//!
//! # What lands on the device (the push set)
//!
//! - **fn 0x03 get mapping** reads one byte per slot (`0` = disabled,
//!   `1..=16` = the HID button number the slot emits in host mode).
//! - **fn 0x04 set mapping** writes that table back. The wire payload carries
//!   Logitech's **HID button numbers** (bit index + 1), not evdev codes — the
//!   learned slot→button map lives in the Config store
//!   ([`G502XConfig::slot_map`](crate::config::G502XConfig::slot_map)) as
//!   evdev codes and is translated at the transport edge
//!   ([`spy_push_bytes`]). A pushed mapping is **complete**: every covered
//!   slot carries its learned binding or the factory value (slot `N` → `N`),
//!   never `0` — in host mode a `0` slot is silenced, and host mode persists
//!   device-side across Core restarts (the dead-buttons hardware incident —
//!   [`super::rearm`]).
//! - **host mode** (`0x8100` fn `0x10 = 2`) is what silences the *unmapped*
//!   buttons: in on-board mode the firmware keeps executing its own actions
//!   (the spy is a tap); in host mode the spy mapping applies instead. It is
//!   pushed only when the Profile explicitly sets `spy_host_mode` **and** an
//!   explicit firmware binding exists.
//! - **the mapping resets on replug** — the re-push after re-enumeration is
//!   the transport's job, driven from the Activation runtime
//!   ([`rearm_device_side`](super::rearm)), and is owed only when the Profile
//!   has an explicit firmware binding (a learned map alone pushes nothing).
//!
//! # Protocol note (flagged in the PR)
//!
//! The ticket and spec route G-key presses through `0x1B04` notifications,
//! but the primary sources (Solaar `diversion.py`, r1-A) show G/M/MR keys
//! reporting on their **own features** (`0x8010` GKEY, `0x8020` MKEYS,
//! `0x8030` MR), while `0x1B04` on the G915 exposes only the two Host Switch
//! controls. The G-key decode here therefore follows the sources
//! ([`super::gkey`]); the `0x1B04` wording is called out in the PR.

use crate::config::{G502XConfig, Mapping, MappingAction, MappingInput};

/// MOUSE BUTTON SPY (G502 X).
pub const FEATURE_BUTTON_SPY: u16 = 0x8110;
/// ONBOARD PROFILES (G502 X / G915).
pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;

/// ONBOARD PROFILES fn 0x10 (set mode) / 0x20 (get mode).
pub const FN_SET_MODE: u8 = 0x10;
/// ONBOARD PROFILES mode values (`OnboardMode`, per openlogi-hidpp).
pub const MODE_ONBOARD: u8 = 1;
pub const MODE_HOST: u8 = 2;

/// MOUSE BUTTON SPY function ids (fn 0 count / 1 start / 2 stop /
/// 3 get mapping / 4 set mapping — research r2 §2.3).
pub const FN_GET_COUNT: u8 = 0x00;
pub const FN_START_SPY: u8 = 0x01;
pub const FN_STOP_SPY: u8 = 0x02;
pub const FN_GET_MAPPING: u8 = 0x03;
pub const FN_SET_MAPPING: u8 = 0x04;

/// The most button slots the spy streams (the u16 mask is 16 bits; the
/// feature's own `count` caps it at 16 — openlogi-hidpp `MAX_BUTTONS`).
pub const MAX_BUTTONS: u16 = 16;

/// One press/release edge decoded from the spy's held-slot mask stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpyEdge {
    /// Slot `slot` (1-based) went down.
    Press {
        /// The 1-based slot number.
        slot: u16,
    },
    /// Slot `slot` (1-based) went up.
    Release {
        /// The 1-based slot number.
        slot: u16,
    },
}

/// Decode one held-slot mask report into press/release edges by diffing it
/// against the previously seen mask. Bit `n` of the mask is slot `n+1`
/// (1-based); several slots may change within one report (research r2 §2.3).
///
/// The first report after (re)arm diffs against zero, so every held slot is
/// a press — the state the device presents at boot.
#[must_use]
pub fn decode_spy_edges(previous: u16, current: u16) -> Vec<SpyEdge> {
    let mut edges = Vec::new();
    // Every slot in bit order: a slot that went down (in current, not in
    // previous) is a press, one that went up (in previous, not in current)
    // is a release. A report where slot 1 is released while slot 3 is pressed
    // therefore emits the press first (bit order), matching the wire's
    // single-report multi-change shape.
    for slot in 0..u16::BITS {
        let bit = 1 << slot;
        let was = previous & bit != 0;
        let is = current & bit != 0;
        if is && !was {
            edges.push(SpyEdge::Press {
                slot: slot as u16 + 1,
            });
        } else if was && !is {
            edges.push(SpyEdge::Release {
                slot: slot as u16 + 1,
            });
        }
    }
    edges
}

/// The spy state machine: feeds held-slot masks, emits the press/release
/// edges of the slots a Profile's firmware map covers.
///
/// Built from the active Profile's `g502_x.firmware_map` (keyed by the
/// learned slot number via `slot_map` — an unlearned slot produces no edges,
/// it is simply not mapped yet) and the Profile's Macro table (a mapping
/// whose action is a Macro resolves against it).
#[derive(Debug, Clone, Default)]
pub struct SpyEngine {
    /// slot (1-based) → action, from the learned slot map + firmware map.
    table: Vec<(u16, MappingAction)>,
    /// The Profile's Macros (resolved for `MappingAction::Macro`).
    macros: std::collections::HashMap<String, crate::config::Macro>,
    /// The last held-slot mask seen.
    previous: u16,
}

/// One decision the engine made about a spy edge: what the Core reinjects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpyDecision {
    /// Inject these `EV_KEY` events (the mapped action's press/release).
    Inject(Vec<evdev::InputEvent>),
    /// Replay this Macro (the Macro engine's ordered sequence).
    ReplayMacro(Vec<crate::capture::macro_engine::MacroStep>),
    /// The edge produced no output (an unmapped slot, or a Macro whose id is
    /// unknown — swallowed, the input never reaches the host).
    Drop,
}

impl SpyEngine {
    /// An engine with no mappings (every slot is unmapped).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the engine from the active Profile: the learned slot→button map
    /// translates each `firmware_map` entry's `Button(slot)` input into the
    /// action that fires for that slot.
    #[must_use]
    pub fn from_profile(
        profile: &G502XConfig,
        macros: &std::collections::HashMap<String, crate::config::Macro>,
    ) -> Self {
        let table = profile
            .firmware_map
            .iter()
            .filter_map(|m| {
                let MappingInput::Button(slot) = m.input else {
                    return None; // a firmware mapping is always a slot
                };
                profile
                    .slot_map
                    .get(&slot)
                    .map(|_| (slot, m.action.clone()))
            })
            .collect();
        Self {
            table,
            macros: macros.clone(),
            previous: 0,
        }
    }

    /// Feed one held-slot mask report; returns the decisions for the edges it
    /// produced (empty when nothing changed).
    pub fn on_mask(&mut self, mask: u16) -> Vec<SpyDecision> {
        let edges = decode_spy_edges(self.previous, mask);
        self.previous = mask;
        edges.into_iter().map(|edge| self.decide(edge)).collect()
    }

    /// The action bound to a slot, if any.
    #[must_use]
    pub fn action_for(&self, slot: u16) -> Option<&MappingAction> {
        self.table
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, action)| action)
    }

    fn decide(&self, edge: SpyEdge) -> SpyDecision {
        let slot = match edge {
            SpyEdge::Press { slot } | SpyEdge::Release { slot } => slot,
        };
        let Some(action) = self.action_for(slot) else {
            return SpyDecision::Drop;
        };
        let value = match edge {
            SpyEdge::Press { .. } => 1,
            SpyEdge::Release { .. } => 0,
        };
        match action {
            MappingAction::Key { code } | MappingAction::Click { button: code } => {
                SpyDecision::Inject(vec![evdev::InputEvent::new(
                    evdev::EventType::KEY.0,
                    *code,
                    value,
                )])
            }
            MappingAction::Macro { id } => match value {
                // The Macro fires on the press — its full ordered sequence.
                1 => match self.macros.get(id) {
                    Some(macro_) => SpyDecision::ReplayMacro(
                        crate::capture::macro_engine::MacroEngine::new().sequence(macro_),
                    ),
                    None => SpyDecision::Drop,
                },
                // The Macro's sequence already ran; the release injects nothing.
                _ => SpyDecision::Drop,
            },
            MappingAction::None => SpyDecision::Drop,
        }
    }
}

/// Encode one spy fn 0x04 mapping payload for the device: **every slot
/// covered, never `0`** — one byte per slot, Logitech's HID button number.
///
/// The payload is **complete by construction**: slot `N` always carries at
/// least its factory value (`N` — the device's factory button, so a slot the
/// user never configured keeps emitting its own HID button), and a slot the
/// Profile bound through `hidra button set` carries the HID button its
/// learned `slot_map` entry maps to (evdev button code − 272 + 1; BTN_LEFT =
/// 272 → HID 1). An out-of-range learned code falls back to the slot's
/// factory value — never `0`.
///
/// This is the hardware-incident rule: in host mode the device emits **only**
/// what the mapping says, and every `0` slot is **silenced**. A payload
/// carrying `0`s (as an incomplete map produces) left the device with dead
/// buttons on real hardware (the trapped `[6,0,0,4,5,3,0,0,0,1,2]` case — see
/// [`super::rearm`]). No standing push may ever carry a `0`.
///
/// The translation is deliberately at the transport edge: the Config store
/// keeps evdev codes (what the Core injects), the wire carries Logitech's
/// button numbers (what `0x8110` fn 0x04 accepts).
#[must_use]
pub fn spy_push_bytes(profile: &G502XConfig) -> Vec<u8> {
    // The payload covers the highest valid slot any input touches (a learned
    // slot or a bound slot, 1..=MAX_BUTTONS), so a map whose top slot is 11
    // carries 11 bytes — every slot up to it is either bound or
    // factory-filled. Codes outside the slot range are not slots (a stale or
    // foreign entry) and never widen the payload.
    let top = profile
        .slot_map
        .keys()
        .copied()
        .chain(profile.firmware_map.iter().filter_map(|m| match m.input {
            MappingInput::Button(slot) if (1..=MAX_BUTTONS).contains(&slot) => Some(slot),
            _ => None,
        }))
        .max()
        .unwrap_or(0) as usize;
    let mut payload: Vec<u8> = (1..=top).map(|n| n as u8).collect(); // factory fill: slot N → N
    for (&slot, &button) in &profile.slot_map {
        if (1..=top as u16).contains(&slot) {
            // Logitech's HID button number = evdev button code − 272 + 1
            // (BTN_LEFT = 272 → HID 1). A code outside the button space keeps
            // the slot's factory value — never 0 (a 0 would silence the slot).
            if let Some(n) = button
                .checked_sub(272)
                .and_then(|n| u8::try_from(n + 1).ok())
            {
                payload[slot as usize - 1] = n;
            }
        }
    }
    payload
}

/// The device-side push set for the G502 X's firmware buttons: the mapping
/// bytes (fn 0x04) and the host-mode flag (fn 0x10 = 2 when set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpyPush {
    /// The fn 0x04 mapping payload (one byte per slot, HID button numbers).
    pub mapping: Vec<u8>,
    /// Whether the Profile asks for host mode (silences unmapped buttons).
    pub host_mode: bool,
}

/// Build the spy push set from the active Profile.
#[must_use]
pub fn spy_push(profile: &G502XConfig) -> SpyPush {
    SpyPush {
        mapping: spy_push_bytes(profile),
        host_mode: profile.spy_host_mode,
    }
}

/// The `hidra button set/list/remove` edit: bind a learned slot to an action
/// in the active Profile's firmware map (replacing any previous binding for
/// the same slot). Returns the updated Profile.
#[must_use]
pub fn apply_button_mapping(
    profile: &mut G502XConfig,
    slot: u16,
    action: MappingAction,
) -> Mapping {
    profile
        .firmware_map
        .retain(|m| m.input != MappingInput::Button(slot));
    let mapping = Mapping {
        input: MappingInput::Button(slot),
        action: action.clone(),
    };
    profile.firmware_map.push(mapping.clone());
    mapping
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn mask_diff_decodes_press_and_release_per_slot() {
        // Bit n = slot n+1. Slot 2 goes down, slot 1 stays up.
        assert_eq!(
            decode_spy_edges(0b0000, 0b0010),
            vec![SpyEdge::Press { slot: 2 }]
        );
        // Slot 2 goes up.
        assert_eq!(
            decode_spy_edges(0b0010, 0b0000),
            vec![SpyEdge::Release { slot: 2 }]
        );
        // Several slots change within one report, in bit order: slot 1 is
        // released (bit 0) and slot 3 pressed (bit 2) — bit 0 emits first.
        assert_eq!(
            decode_spy_edges(0b0001, 0b0100),
            vec![SpyEdge::Release { slot: 1 }, SpyEdge::Press { slot: 3 }]
        );
        // An unchanged mask produces no edges.
        assert!(decode_spy_edges(0b0011, 0b0011).is_empty());
    }

    #[test]
    fn the_first_mask_after_rearm_presses_every_held_slot() {
        // The device presents its held slots at boot; diffing against zero
        // turns them into presses (the state the spy starts from).
        assert_eq!(
            decode_spy_edges(0, 0b1001),
            vec![SpyEdge::Press { slot: 1 }, SpyEdge::Press { slot: 4 }]
        );
    }

    #[test]
    fn mapped_slot_edges_inject_the_action() {
        let mut profile = G502XConfig::default();
        // Slot 5 learned as BTN_SIDE (275); bound to KEY_B (48).
        profile.slot_map.insert(5, 275);
        profile.firmware_map.push(Mapping {
            input: MappingInput::Button(5),
            action: MappingAction::Key { code: 48 },
        });
        let mut engine = SpyEngine::from_profile(&profile, &macros());
        assert_eq!(
            engine.on_mask(0b10000), // slot 5 down
            vec![SpyDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                48,
                1
            )])]
        );
        assert_eq!(
            engine.on_mask(0), // slot 5 up
            vec![SpyDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                48,
                0
            )])]
        );
    }

    #[test]
    fn an_unlearned_or_unmapped_slot_produces_no_injection() {
        let profile = G502XConfig::default();
        let mut engine = SpyEngine::from_profile(&profile, &macros());
        // No slot map, no firmware map: every slot is unmapped.
        assert_eq!(engine.on_mask(0b10000), vec![SpyDecision::Drop]);
    }

    #[test]
    fn a_macro_bound_slot_replays_the_full_macro_sequence_on_press() {
        let mut profile = G502XConfig::default();
        profile.slot_map.insert(9, 276);
        profile.firmware_map.push(Mapping {
            input: MappingInput::Button(9),
            action: MappingAction::Macro { id: "spam".into() },
        });
        let mut engine = SpyEngine::from_profile(&profile, &macros());
        match engine.on_mask(0b100000000).as_slice() {
            [SpyDecision::ReplayMacro(steps)] => {
                assert_eq!(steps.len(), 2);
                assert_eq!(steps[0].event.code(), 30);
                assert_eq!(steps[1].delay_ms, 80);
            }
            other => panic!("expected a Macro replay, got {other:?}"),
        }
        // The release injects nothing (the sequence already ran).
        assert_eq!(engine.on_mask(0), vec![SpyDecision::Drop]);
    }

    #[test]
    fn spy_push_bytes_encode_a_complete_factory_filled_mapping() {
        let mut profile = G502XConfig::default();
        profile.slot_map.insert(1, 272); // BTN_LEFT → HID button 1
        profile.slot_map.insert(5, 275); // BTN_SIDE → HID button 4
        profile.slot_map.insert(9, 276); // BTN_EXTRA → HID button 5
        let push = spy_push(&profile);
        // Every covered slot carries its learned binding or the factory
        // value (slot N → HID button N) — never 0: in host mode (which
        // persists device-side) a 0 slot is silenced, and an incomplete
        // standing map is the dead-buttons hardware incident.
        assert_eq!(push.mapping, vec![1, 2, 3, 4, 4, 6, 7, 8, 5]);
        assert!(
            !push.mapping.contains(&0),
            "a standing mapping must never carry 0 (a silenced slot)"
        );
        assert!(!push.host_mode, "host mode is off by default");
    }

    #[test]
    fn spy_push_bytes_never_silence_a_slot_with_a_bad_learned_code() {
        // An evdev code outside the button space falls back to the slot's
        // factory value rather than a 0 (a 0 would silence the slot).
        let mut profile = G502XConfig::default();
        profile.slot_map.insert(3, 100); // not a button code → factory 3
        profile.slot_map.insert(3, u16::MAX); // still not → factory 3
        assert_eq!(spy_push(&profile).mapping, vec![1, 2, 3]);
    }

    #[test]
    fn apply_button_mapping_replaces_the_slot_previous_binding() {
        let mut profile = G502XConfig::default();
        let _ = apply_button_mapping(&mut profile, 5, MappingAction::Key { code: 48 });
        let _ = apply_button_mapping(&mut profile, 5, MappingAction::Key { code: 46 });
        assert_eq!(profile.firmware_map.len(), 1);
        assert_eq!(
            profile.firmware_map[0].action,
            MappingAction::Key { code: 46 }
        );
    }
}
