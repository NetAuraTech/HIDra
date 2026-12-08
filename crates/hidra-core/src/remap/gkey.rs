//! The G-key divert engine (ticket #17): the G915's G1–G5 / M1–M3 / MR keys,
//! remapped device-side.
//!
//! # Mechanism (research r1-A §1.2, Solaar `DivertGkeys`)
//!
//! The G915's G-keys run their on-board macros by default. Writing feature
//! GKEY (`0x8010`) fn `0x20` with `0x01` puts them in **divert mode**: each
//! G/M/MR press then reports on the device's HID++ event stream instead of
//! firing its on-board macro, and the Core re-injects the mapped action via
//! the T5 uinput path. `0x00` returns the keyboard to on-board mode.
//!
//! ⚠️ The keyboard **returns to on-board mode after every USB
//! re-enumeration** (Solaar: no way to read the divert state back), so the
//! divert is re-pushed unconditionally on every re-Activation — the same
//! constraint the Button-Spy mapping and the host mode share
//! ([`rearm_device_side`](super::rearm)).
//!
//! # Notification shape (flagged in the PR)
//!
//! The ticket/spec route the G-key reports through `0x1B04` (Reprog Controls)
//! notifications, but the primary sources disagree: Solaar's `diversion.py`
//! handles GKEY (`0x8010`), MKEYS (`0x8020`) and MR (`0x8030`) reports
//! **directly on those features** (u32/u8 held-key bitmasks), and `0x1B04`
//! on the G915 exposes only the two Host Switch controls (r1-A §1.1). This
//! engine therefore follows the sources; the discrepancy is called out in the
//! PR body. The decode is a pure mask-diff — the same shape as the Button-Spy
//! engine — so it is unit-tested hardware-free.
//!
//! # The seam
//!
//! The divert write itself goes through the [`Device`](crate::device::Device)
//! seam (feature `0x8010`, register `0x20`, value `0x01`/`0x00`), so the
//! in-memory fake observes it exactly like the DPI push; the held-key reports
//! arrive as raw masks the pure decoder consumes.

use crate::config::{G915Config, Mapping, MappingAction, MappingInput};

/// GKEY (G915): the divert write's feature.
pub const FEATURE_GKEY: u16 = 0x8010;
/// MKEYS (G915): the M1–M3 held-key reports' feature.
pub const FEATURE_MKEYS: u16 = 0x8020;
/// MR (G915): the macro-record key's held-state feature.
pub const FEATURE_MR: u16 = 0x8030;

/// GKEY fn 0x20 (the divert write — Solaar `DivertGkeys`, `write_fnid=0x20`).
pub const FN_DIVERT: u8 = 0x20;
/// The divert value that puts the G-keys in software (diverted) mode.
pub const DIVERT_ON: u8 = 0x01;
/// The divert value that returns the G-keys to on-board mode.
pub const DIVERT_OFF: u8 = 0x00;

/// The G-keys the divert covers, in report order: G1–G5, M1–M3, MR.
///
/// GKEY (`0x8010`) reports a u32 LE bitmask of the held G-keys (bit i =
/// G(i+1), Solaar `diversion.py`); MKEYS (`0x8020`) a u8 bitmask (bits 0..7 =
/// M1..M8); MR (`0x8030`) a single byte. The three streams are decoded into
/// one key space so a Profile's `gkey_mappings` can address any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GKeyValue {
    /// G1–G5 (feature `0x8010`).
    G(u8),
    /// M1–M3 (feature `0x8020`).
    M(u8),
    /// MR (feature `0x8030`).
    Mr,
}

impl GKeyValue {
    /// The held-key bitmask value of this key (bit index within its stream).
    #[must_use]
    pub fn bit(&self) -> u32 {
        match self {
            Self::G(n) => 1 << (n - 1),
            Self::M(n) => 1 << (n - 1),
            Self::Mr => 1,
        }
    }

    /// Parse a key name (`G1`..`G5`, `M1`..`M3`, `MR`) — the CLI's input.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let upper = name.to_ascii_uppercase();
        if upper == "MR" {
            return Some(Self::Mr);
        }
        let mut chars = upper.chars();
        let prefix = chars.next()?;
        let number: u8 = chars.as_str().parse().ok()?;
        match prefix {
            'G' if (1..=5).contains(&number) => Some(Self::G(number)),
            'M' if (1..=3).contains(&number) => Some(Self::M(number)),
            _ => None,
        }
    }
}

impl std::fmt::Display for GKeyValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::G(n) => write!(f, "G{n}"),
            Self::M(n) => write!(f, "M{n}"),
            Self::Mr => write!(f, "MR"),
        }
    }
}

/// Decode one held-key report (a feature's bitmask payload) into the key
/// events it announces, by diffing against the previously seen mask of that
/// stream. Several keys may change within one report.
///
/// `previous`/`current` are the raw bitmask bytes of the *same* feature's
/// stream (GKEY u32 LE, MKEYS u8, MR u8); the returned keys carry their bit
/// positions so the caller maps them onto [`GKeyValue`]s.
#[must_use]
pub fn decode_gkey_edges(previous: u32, current: u32) -> Vec<(u32, bool)> {
    let mut edges = Vec::new();
    // Every bit in order: set-and-was-not = press, cleared-and-was = release.
    for bit in 0..32 {
        let mask = 1u32 << bit;
        let was = previous & mask != 0;
        let is = current & mask != 0;
        if is && !was {
            edges.push((mask, true)); // press
        } else if was && !is {
            edges.push((mask, false)); // release
        }
    }
    edges
}

/// The G-key divert engine: the divert push state + the held-key decoder.
///
/// The engine owns the three streams' last-seen masks (GKEY, MKEYS, MR) and
/// the Profile's `gkey_mappings` table (keyed by [`GKeyValue`] via the
/// mapping's `Button(code)` input, where `code` is the key's stable index
/// within its stream: G1 = 1..G5 = 5, M1 = 6..M3 = 8, MR = 9).
#[derive(Debug, Clone, Default)]
pub struct GKeyEngine {
    /// The Profile's gkey table: stable key index → action.
    table: Vec<(u16, MappingAction)>,
    /// The Profile's Macros (resolved for `MappingAction::Macro`).
    macros: std::collections::HashMap<String, crate::config::Macro>,
    /// Last-seen held-key mask per stream (GKEY, MKEYS, MR).
    previous: [u32; 3],
}

/// The stable index of a G-key value within the unified key space the
/// Profile's `gkey_mappings` address (`Button(code)` inputs).
#[must_use]
pub fn gkey_index(key: &GKeyValue) -> u16 {
    match key {
        GKeyValue::G(n) => u16::from(*n),
        GKeyValue::M(n) => 5 + u16::from(*n),
        GKeyValue::Mr => 9,
    }
}

/// The G-key value a stable index denotes (the inverse of [`gkey_index`]).
#[must_use]
pub fn gkey_value(index: u16) -> Option<GKeyValue> {
    match index {
        1..=5 => Some(GKeyValue::G(index as u8)),
        6..=8 => Some(GKeyValue::M((index - 5) as u8)),
        9 => Some(GKeyValue::Mr),
        _ => None,
    }
}

impl GKeyEngine {
    /// An engine with no mappings (no divert needed).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the engine from the active Profile's G915 config.
    #[must_use]
    pub fn from_profile(
        profile: &G915Config,
        macros: &std::collections::HashMap<String, crate::config::Macro>,
    ) -> Self {
        let table = profile
            .gkey_mappings
            .iter()
            .filter_map(|m| {
                let MappingInput::Button(index) = m.input else {
                    return None;
                };
                gkey_value(index).map(|_| (index, m.action.clone()))
            })
            .collect();
        Self {
            table,
            macros: macros.clone(),
            previous: [0; 3],
        }
    }

    /// Whether the Profile asks for the divert (any gkey mapping bound to a
    /// non-None action — a `None` binding still needs the divert to swallow
    /// the on-board macro, so any mapping at all diverts).
    #[must_use]
    pub fn wants_divert(&self) -> bool {
        !self.table.is_empty()
    }

    /// Feed one held-key report of stream `stream` (0 = GKEY, 1 = MKEYS,
    /// 2 = MR) with its raw bitmask; returns the decisions for the edges it
    /// produced.
    pub fn on_report(&mut self, stream: usize, mask: u32) -> Vec<GKeyDecision> {
        let edges = decode_gkey_edges(self.previous[stream], mask);
        self.previous[stream] = mask;
        edges
            .into_iter()
            .map(|(bit, pressed)| self.decide(stream, bit, pressed))
            .collect()
    }

    fn decide(&self, stream: usize, bit: u32, pressed: bool) -> GKeyDecision {
        let index = match stream {
            0 => bit.trailing_zeros() as u16 + 1,     // G1..G5
            1 => 5 + bit.trailing_zeros() as u16 + 1, // M1..M3
            _ => 9,                                   // MR
        };
        let Some(action) = self.table.iter().find(|(i, _)| *i == index).map(|(_, a)| a) else {
            return GKeyDecision::Drop;
        };
        let value = if pressed { 1 } else { 0 };
        match action {
            MappingAction::Key { code } | MappingAction::Click { button: code } => {
                GKeyDecision::Inject(vec![evdev::InputEvent::new(
                    evdev::EventType::KEY.0,
                    *code,
                    value,
                )])
            }
            MappingAction::Macro { id } => match value {
                1 => match self.macros.get(id) {
                    Some(macro_) => GKeyDecision::ReplayMacro(
                        crate::capture::macro_engine::MacroEngine::new().sequence(macro_),
                    ),
                    None => GKeyDecision::Drop,
                },
                _ => GKeyDecision::Drop,
            },
            MappingAction::None => GKeyDecision::Drop,
        }
    }
}

/// One decision the G-key engine made about a held-key edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GKeyDecision {
    /// Inject these `EV_KEY` events (the mapped action's press/release).
    Inject(Vec<evdev::InputEvent>),
    /// Replay this Macro (the Macro engine's ordered sequence).
    ReplayMacro(Vec<crate::capture::macro_engine::MacroStep>),
    /// The edge produced no output (an unmapped key, or a Macro whose id is
    /// unknown — the on-board macro is already diverted away, so the key is
    /// simply swallowed).
    Drop,
}

/// The `hidra gkey set/list/remove` edit: bind a G-key to an action in the
/// active Profile's `gkey_mappings` (replacing any previous binding for the
/// same key).
#[must_use]
pub fn apply_gkey_mapping(
    profile: &mut G915Config,
    key: &GKeyValue,
    action: MappingAction,
) -> Mapping {
    let index = gkey_index(key);
    profile
        .gkey_mappings
        .retain(|m| m.input != MappingInput::Button(index));
    let mapping = Mapping {
        input: MappingInput::Button(index),
        action: action.clone(),
    };
    profile.gkey_mappings.push(mapping.clone());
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
    fn gkey_names_parse_and_display() {
        assert_eq!(GKeyValue::parse("g1"), Some(GKeyValue::G(1)));
        assert_eq!(GKeyValue::parse("G5"), Some(GKeyValue::G(5)));
        assert_eq!(GKeyValue::parse("m3"), Some(GKeyValue::M(3)));
        assert_eq!(GKeyValue::parse("MR"), Some(GKeyValue::Mr));
        assert_eq!(GKeyValue::parse("G6"), None, "the G915 has G1–G5 only");
        assert_eq!(GKeyValue::parse("M4"), None, "M1–M3 only");
        assert_eq!(GKeyValue::Mr.to_string(), "MR");
        assert_eq!(GKeyValue::G(3).to_string(), "G3");
    }

    #[test]
    fn held_key_mask_diff_decodes_press_and_release() {
        // G2 (bit 1) goes down.
        assert_eq!(decode_gkey_edges(0, 0b0010), vec![(0b0010, true)]);
        // G2 goes up.
        assert_eq!(decode_gkey_edges(0b0010, 0), vec![(0b0010, false)]);
        // Two keys change in one report, in bit order: G1 released (bit 0),
        // G3 pressed (bit 2).
        assert_eq!(
            decode_gkey_edges(0b0001, 0b0100),
            vec![(0b0001, false), (0b0100, true)]
        );
        // Unchanged: no edges.
        assert!(decode_gkey_edges(0b0011, 0b0011).is_empty());
    }

    #[test]
    fn a_diverted_gkey_press_injects_the_mapped_action() {
        let mut profile = G915Config::default();
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::G(2),
            MappingAction::Key { code: 48 },
        );
        let mut engine = GKeyEngine::from_profile(&profile, &macros());
        assert!(engine.wants_divert());
        // GKEY report: G2 held (u32 LE bitmask, bit 1).
        assert_eq!(
            engine.on_report(0, 0b0010),
            vec![GKeyDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                48,
                1
            )])]
        );
        // Released.
        assert_eq!(
            engine.on_report(0, 0),
            vec![GKeyDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                48,
                0
            )])]
        );
    }

    #[test]
    fn an_mkey_and_mr_are_decoded_on_their_own_streams() {
        let mut profile = G915Config::default();
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::M(1),
            MappingAction::Key { code: 46 },
        );
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::Mr,
            MappingAction::Click { button: 272 },
        );
        let mut engine = GKeyEngine::from_profile(&profile, &macros());
        // MKEYS stream: M1 held (bit 0).
        assert_eq!(
            engine.on_report(1, 0b01),
            vec![GKeyDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                46,
                1
            )])]
        );
        // MR stream: MR held (the single byte).
        assert_eq!(
            engine.on_report(2, 0b01),
            vec![GKeyDecision::Inject(vec![evdev::InputEvent::new(
                evdev::EventType::KEY.0,
                272,
                1
            )])]
        );
    }

    #[test]
    fn a_gkey_bound_to_a_macro_replays_the_full_sequence_on_press() {
        let mut profile = G915Config::default();
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::G(1),
            MappingAction::Macro { id: "spam".into() },
        );
        let mut engine = GKeyEngine::from_profile(&profile, &macros());
        match engine.on_report(0, 0b01).as_slice() {
            [GKeyDecision::ReplayMacro(steps)] => {
                assert_eq!(steps.len(), 2);
                assert_eq!(steps[0].event.code(), 30);
                assert_eq!(steps[1].delay_ms, 80);
            }
            other => panic!("expected a Macro replay, got {other:?}"),
        }
        // The release injects nothing (the sequence already ran).
        assert_eq!(engine.on_report(0, 0), vec![GKeyDecision::Drop]);
    }

    #[test]
    fn an_unmapped_key_is_swallowed_but_still_diverted() {
        let mut profile = G915Config::default();
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::G(1),
            MappingAction::Key { code: 48 },
        );
        let mut engine = GKeyEngine::from_profile(&profile, &macros());
        // G3 (bit 2) is held but unmapped: the on-board macro is diverted
        // away (the divert is on), and the key produces no injection.
        assert_eq!(engine.on_report(0, 0b0100), vec![GKeyDecision::Drop]);
    }

    #[test]
    fn no_mapping_means_no_divert() {
        let profile = G915Config::default();
        let engine = GKeyEngine::from_profile(&profile, &macros());
        assert!(!engine.wants_divert());
    }

    #[test]
    fn apply_gkey_mapping_replaces_the_key_previous_binding() {
        let mut profile = G915Config::default();
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::G(1),
            MappingAction::Key { code: 48 },
        );
        let _ = apply_gkey_mapping(
            &mut profile,
            &GKeyValue::G(1),
            MappingAction::Key { code: 46 },
        );
        assert_eq!(profile.gkey_mappings.len(), 1);
        assert_eq!(
            profile.gkey_mappings[0].action,
            MappingAction::Key { code: 46 }
        );
    }

    #[test]
    fn the_gkey_index_space_is_stable_and_reversible() {
        assert_eq!(gkey_index(&GKeyValue::G(1)), 1);
        assert_eq!(gkey_index(&GKeyValue::G(5)), 5);
        assert_eq!(gkey_index(&GKeyValue::M(1)), 6);
        assert_eq!(gkey_index(&GKeyValue::M(3)), 8);
        assert_eq!(gkey_index(&GKeyValue::Mr), 9);
        assert_eq!(gkey_value(1), Some(GKeyValue::G(1)));
        assert_eq!(gkey_value(6), Some(GKeyValue::M(1)));
        assert_eq!(gkey_value(9), Some(GKeyValue::Mr));
        assert_eq!(gkey_value(10), None);
    }
}
