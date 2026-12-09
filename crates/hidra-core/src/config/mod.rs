//! The **Config store** domain types (spec §5) and their JSON persistence.
//!
//! The Config store is the single source of truth for all Profile content
//! (ADR-0004): one JSON file per Profile (`profiles/<id>.json`) plus one global
//! `config.json` under `~/.config/hidra/`. All writes are atomic (write to a
//! temp file in the same directory, then `rename`), and every file carries a
//! `schema_version` for migrations.
//!
//! The types here mirror the spec §5 shape exactly:
//!
//! ```text
//! Profile { id, name, is_default,
//!           g915: G915Config, g502x: G502XConfig, prox: ProXConfig,
//!           macros: { id → Macro } }
//! G915Config  { brightness, report_rate, gkey_mappings[], key_mappings[], host }
//! G502XConfig { dpi, report_rate, hires_wheel, mappings[], firmware_map[], slot_map, spy_host_mode }
//! ProXConfig  { eq[10], sidetone }
//! Binding  { profile_id, app_ids: [WM_CLASS] }
//! Mapping  { input: Key|Button, action: Key|Click|Macro|None }
//! Macro    { actions: [ { type: press|release, code, delay_ms } ] }
//! Global   { schema_version, default_profile, active_profile, bindings[], extension {installed, version}, udev_rule }
//! ```

use std::collections::HashMap;
use std::path::PathBuf;

pub mod parse;
pub mod store;
pub use store::{ConfigStore, StoreError};

/// The Config store schema version. Bumped on any breaking layout change; the
/// store refuses (rather than misreads) files it does not understand.
pub const SCHEMA_VERSION: u32 = 1;

/// Number of EQ bands on the PRO X (feature `0x8310`), per spec §4.2.
pub const EQ_BANDS: usize = 10;

/// A single Profile — a named, multi-device bundle with exactly one active at
/// a time (GLOSSARY).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Profile {
    /// Stable id; also the `profiles/<id>.json` file name.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Whether this is the Default Profile (used when no Binding matches).
    pub is_default: bool,
    /// G915 configuration.
    pub g915: G915Config,
    /// G502 X Plus configuration.
    pub g502_x: G502XConfig,
    /// PRO X configuration.
    pub prox: ProXConfig,
    /// Macros in this Profile, keyed by id.
    #[serde(default)]
    pub macros: HashMap<String, Macro>,
}

impl Profile {
    /// A blank, valid Profile (used as the seed for the Default Profile on
    /// first launch). The name is trimmed and stored as-is.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, is_default: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into().trim().to_string(),
            is_default,
            g915: G915Config::default(),
            g502_x: G502XConfig::default(),
            prox: ProXConfig::default(),
            macros: HashMap::new(),
        }
    }
}

/// G915 (keyboard) configuration (spec §5 / §4.2).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct G915Config {
    /// RGB brightness, 0..=100 (feature `0x8040`). The dump shows 50.
    pub brightness: u8,
    /// Report rate in ms (feature `0x8060`). The dump shows 1 ms.
    pub report_rate: u8,
    /// G-key remaps (device-side divert, `0x8010`/`0x1B04`).
    #[serde(default)]
    pub gkey_mappings: Vec<Mapping>,
    /// Standard-key remaps (host-side capture).
    #[serde(default)]
    pub key_mappings: Vec<Mapping>,
    /// Active host slot (feature `0x1814/0x1815`). 0 = first host.
    pub host: u8,
}

impl Default for G915Config {
    fn default() -> Self {
        Self {
            brightness: 50,
            report_rate: 1,
            gkey_mappings: Vec::new(),
            key_mappings: Vec::new(),
            host: 0,
        }
    }
}

/// G502 X Plus (mouse) configuration (spec §5 / §4.2).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct G502XConfig {
    /// Sensitivity / DPI (feature `0x2201`, 400..=25600). The dump shows saved
    /// 850 / current 2400.
    pub dpi: u16,
    /// Report rate in ms (feature `0x8060`).
    pub report_rate: u8,
    /// Hi-res wheel engaged (feature `0x2121`): the "smooth" scrolling mode.
    /// Defaults to off — the device drifts to its on-board state on every
    /// re-enumeration, so the Profile's value (re-pushed by every Activation)
    /// is what the wheel actually runs; "normal" is the safe default and
    /// smooth scrolling is the user's choice (ticket #20).
    pub hires_wheel: bool,
    /// Standard-button remaps (host-side capture).
    #[serde(default)]
    pub mappings: Vec<Mapping>,
    /// Firmware-button remaps via Button-Spy (`0x8110`).
    #[serde(default)]
    pub firmware_map: Vec<Mapping>,
    /// The guided-discovery slot↔button map (`slot` → button code). The R2 gap:
    /// there is no public slot map for `4099`, so this is learned and stored.
    #[serde(default)]
    pub slot_map: HashMap<u16, u16>,
    /// Button-Spy host mode (silences unmapped firmware buttons; `0x8100` fn
    /// `0x10 = 2`).
    pub spy_host_mode: bool,
}

impl Default for G502XConfig {
    fn default() -> Self {
        Self {
            dpi: 850,
            report_rate: 1,
            // "Normal" scrolling is the safe default; smooth (HiRes) is the
            // user's choice (ticket #20 — see the field doc).
            hires_wheel: false,
            mappings: Vec::new(),
            firmware_map: Vec::new(),
            slot_map: HashMap::new(),
            spy_host_mode: false,
        }
    }
}

/// PRO X (headset) configuration (spec §5 / §4.2).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProXConfig {
    /// 10-band EQ in dB offsets (feature `0x8310`). Always `EQ_BANDS` entries.
    /// The dump shows all-zero (flat).
    pub eq: Vec<i8>,
    /// Sidetone level 0..=100 (feature `0x8300`).
    pub sidetone: u8,
}

impl Default for ProXConfig {
    fn default() -> Self {
        Self {
            eq: vec![0; EQ_BANDS],
            sidetone: 0,
        }
    }
}

impl ProXConfig {
    /// A flat (all-zero) EQ of `EQ_BANDS` bands.
    #[must_use]
    pub fn flat_eq() -> Vec<i8> {
        vec![0; EQ_BANDS]
    }
}

/// The association of a Profile with the application identities (WM_CLASS) that
/// activate it when focused (GLOSSARY).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Binding {
    /// The Profile this Binding activates.
    pub profile_id: String,
    /// WM_CLASS identities that trigger the Profile (case-insensitive exact on
    /// the class part; no wildcards in v1).
    #[serde(default)]
    pub app_ids: Vec<String>,
}

/// One entry of a Profile's remap table: an input bound to an action
/// (GLOSSARY).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Mapping {
    /// The input this Mapping captures.
    pub input: MappingInput,
    /// The action to perform (or no-op).
    pub action: MappingAction,
}

/// The input half of a [`Mapping`]: a key or a button, identified by its
/// Linux input event code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "code", rename_all = "snake_case")]
pub enum MappingInput {
    /// A keyboard key (evdev `EV_KEY` code).
    Key(u16),
    /// A mouse button (evdev `EV_KEY` button code).
    Button(u16),
}

/// The action half of a [`Mapping`]: what the captured input does (or
/// nothing). Internally tagged (`"type"` field) so the unit `None` variant
/// round-trips unambiguously through JSON.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum MappingAction {
    /// Emit a key (evdev `EV_KEY` code).
    Key { code: u16 },
    /// Emit a mouse click (evdev `EV_KEY` button code).
    Click { button: u16 },
    /// Trigger a Macro by id (resolved within the owning Profile).
    Macro { id: String },
    /// No-op: the input is captured but produces nothing.
    None,
}

/// An ordered list of key/click actions with delays, triggered by a Mapping
/// (GLOSSARY).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Macro {
    /// The ordered actions.
    pub actions: Vec<MacroAction>,
}

/// One step of a [`Macro`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MacroAction {
    /// Whether the step is a press or a release.
    #[serde(rename = "type")]
    pub kind: MacroActionKind,
    /// The key/button code (evdev `EV_KEY`).
    pub code: u16,
    /// Delay before this step, in milliseconds.
    pub delay_ms: u32,
}

/// The press/release direction of a [`MacroAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroActionKind {
    Press,
    Release,
}

/// The install state of the bundled GNOME extension (spec §7: versioned in
/// `config.json`).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct ExtensionState {
    /// Whether the extension is installed.
    pub installed: bool,
    /// The installed extension version, if any.
    #[serde(default)]
    pub version: Option<String>,
}

/// The global Config store file (`config.json`) (spec §5).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GlobalConfig {
    /// Schema version of this file (migrations gate on it).
    pub schema_version: u32,
    /// The Default Profile id.
    pub default_profile: String,
    /// The currently **active** Profile id. The Config store is the single
    /// source of truth (ADR-0004), so the active Profile survives a Core
    /// restart: the daemon reads it back at startup and re-Activation runs
    /// against it (ticket #15).
    #[serde(default = "default_active_profile")]
    pub active_profile: String,
    /// All Bindings (Profile ↔ app ids).
    #[serde(default)]
    pub bindings: Vec<Binding>,
    /// The GNOME extension install state.
    #[serde(default)]
    pub extension: ExtensionState,
    /// Whether the `70-hidra.rules` udev rule is installed (ADR-0006).
    #[serde(default)]
    pub udev_rule: bool,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            default_profile: DEFAULT_PROFILE_ID.into(),
            active_profile: DEFAULT_PROFILE_ID.into(),
            bindings: Vec::new(),
            extension: ExtensionState::default(),
            udev_rule: false,
        }
    }
}

/// The serde fallback for a `config.json` written before `active_profile`
/// existed: the Default Profile is active until one is explicitly chosen.
fn default_active_profile() -> String {
    DEFAULT_PROFILE_ID.to_string()
}

/// The well-known Default Profile id.
pub const DEFAULT_PROFILE_ID: &str = "default";

/// Build a fresh Default Profile (used to seed an empty store on first launch).
#[must_use]
pub fn default_profile() -> Profile {
    Profile::new(DEFAULT_PROFILE_ID, "Default", true)
}

/// The root directory of the Config store: `~/.config/hidra` (or
/// `$XDG_CONFIG_HOME/hidra`).
#[must_use]
pub fn default_root() -> PathBuf {
    let home = std::env::var_os("XDG_CONFIG_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("hidra")
}
