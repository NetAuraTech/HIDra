//! The daemon's capture session (ticket #54): the reloadable host-side
//! capture engine the `run` command drives.
//!
//! The `capture` subcommand (ticket #16, ADR-0002) builds a
//! [`CaptureSession`](crate::capture::session::CaptureSession) from the
//! active Profile and blocks on it — the mappings are read **once**, at
//! capture time. That is correct for a one-shot command, but the daemon's
//! `run` path is the production one (spec §3, ADR-0004): the Core serves
//! edits over D-Bus for as long as it lives, and a
//! `SetStandardMapping` / `ClearStandardMapping` edit (or a Profile switch —
//! an Activation) must take effect **without a restart**.
//!
//! This module owns that wiring:
//!
//! - [`start`] grabs the managed Devices' evdev nodes (the same enumeration
//!   the `capture` subcommand uses), builds one mirrored uinput channel +
//!   one [`MappingEngine`](crate::capture::mapping::MappingEngine) per
//!   device (through [`CapturedDevice::with_engine`], the same pump the
//!   `capture` subcommand runs), spawns one pump thread per device, and
//!   returns the [`DaemonCapture`] handle the daemon wires the reload
//!   triggers into.
//! - [`DaemonCapture::reload`] swaps the active Profile's remap tables into
//!   the running engines **in place** (the engines are interiorly mutable —
//!   [`MappingEngine::reload_from`], shared with the pump threads through
//!   the `Arc`), so the next event read already decides with the new table.
//!   No re-grab, no restart, no dropped events.
//! - Graceful degradation (ADR-0006): no `/dev/uinput`, no udev rule, no
//!   capturable nodes → [`start`] logs the exact fix command (the ticket
//!   #22 error state) and returns `None` — the daemon keeps serving, the
//!   remap stays stored for when capture can run.
//!
//! The crash guarantee is unchanged (ADR-0002): the grabs are released and
//! the fds closed when the process dies, so `kill -9` can never leave a
//! keyboard dead.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::capture::mapping::MappingEngine;
use crate::capture::session::CapturedDevice;
use crate::capture::{nodes, session};
use crate::config::{Macro, Mapping, MappingAction, Profile};
use crate::input::InputChannel;

/// Why the daemon's capture could not start (the degradation states — each
/// carries the exact fix command the System tab shows, ticket #22).
#[derive(Debug, thiserror::Error)]
pub enum DaemonCaptureError {
    /// `/dev/uinput` is not openable (the udev rule is missing or the ACLs
    /// are not applied): grabbing without a reinjection path would swallow
    /// the input. The payload is the exact fix command (ADR-0006).
    #[error("cannot open /dev/uinput — install the udev rule (the single sudo):\n  {0}")]
    NoUinput(String),
    /// No managed Device's event node was found under `/dev/input` (the udev
    /// rule is not installed, or no Device is plugged in).
    #[error("no captured Logitech Devices found under /dev/input (is the udev rule installed?)")]
    NoNodes,
    /// A device could not be opened or grabbed (another client holds it —
    /// `EBUSY`; e.g. the `capture` subcommand is already running).
    #[error("cannot grab {node}: {reason}")]
    Grab { node: String, reason: String },
    /// The uinput reinjection device(s) could not be created.
    #[error("cannot create the uinput reinjection device for {node}: {reason}")]
    NoChannel { node: String, reason: String },
}

/// One captured device's reloadable half: its Mapping engine (shared with
/// the pump thread through the `Arc`) and whether the node is a keyboard (a
/// keyboard takes the Profile's `g915.key_mappings`, a pointer
/// `g502_x.mappings`).
struct EngineSlot {
    mapping: Arc<MappingEngine>,
    is_keyboard: bool,
}

/// The daemon's running capture session: the captured devices' reloadable
/// engines (the pump threads own the evdev nodes + channels) and the
/// session's Macro table. Cheap to clone; the daemon holds one and wires
/// [`Self::reload`] into the edit / Activation paths.
#[derive(Clone)]
pub struct DaemonCapture {
    slots: Arc<Vec<EngineSlot>>,
    /// The session's Macro table (the source the engines resolve
    /// `MappingAction::Macro` against) — swapped on every reload.
    macros: Arc<Mutex<HashMap<String, Macro>>>,
}

impl DaemonCapture {
    /// The number of captured devices (for logs).
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether no device is captured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// A session over the given engine slots — the reload half of the daemon
    /// capture without the hardware half (the evdev grab + uinput pump
    /// threads, which [`start`] owns on real hardware). Used by the tests
    /// (the unit + the D-Bus integration) to drive the reload contract.
    #[must_use]
    pub fn with_slots(slots: Vec<(Arc<MappingEngine>, bool)>) -> Self {
        Self {
            slots: Arc::new(
                slots
                    .into_iter()
                    .map(|(mapping, is_keyboard)| EngineSlot {
                        mapping,
                        is_keyboard,
                    })
                    .collect(),
            ),
            macros: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Reload the running session from `profile` (ticket #54): every
    /// captured device's Mapping engine swaps its active table in place —
    /// the next event read already decides with the new table. No re-grab,
    /// no restart, no dropped events. Called by the daemon on an Activation
    /// (a Profile switch) and after a `SetStandardMapping` /
    /// `ClearStandardMapping` edit lands.
    pub fn reload(&self, profile: &Profile) {
        *self.macros.lock().unwrap() = profile.macros.clone();
        for slot in self.slots.iter() {
            slot.mapping
                .reload_from(table_for(profile, slot.is_keyboard), &profile.macros);
        }
    }
}

/// The Profile's remap table for one captured node: a keyboard's standard
/// keys have no HID++ remap route (ADR-0002), so they take
/// `g915.key_mappings`; the mouse's pointer node takes `g502_x.mappings`
/// (the two host-side capture tables of spec §5).
#[must_use]
pub fn table_for(profile: &Profile, is_keyboard: bool) -> &[Mapping] {
    if is_keyboard {
        &profile.g915.key_mappings
    } else {
        &profile.g502_x.mappings
    }
}

/// Start the daemon's capture session (ticket #54): grab the managed
/// Devices' evdev nodes, build the session from the active Profile, and
/// spawn one pump thread per device. Returns `None` (with the exact fix
/// command logged) when capture cannot start — no `/dev/uinput`, no udev
/// rule, no capturable nodes — so the daemon degrades gracefully (ADR-0006)
/// and keeps serving.
///
/// The pumps outlive this call: the returned [`DaemonCapture`] handle is the
/// daemon's wiring point for the reload triggers (keeping it alive is what
/// makes the reload reachable — the pump threads run until the process
/// dies). The grabs are released and the fds closed when the process dies
/// (ADR-0002's crash guarantee).
pub fn start<C, F>(profile: &Profile, make: F) -> Result<Option<DaemonCapture>, DaemonCaptureError>
where
    C: InputChannel + Send + 'static,
    F: Fn(&evdev::Device, &evdev::AttributeSet<evdev::KeyCode>) -> std::io::Result<C>,
{
    // The reinjection side first: without /dev/uinput there is nothing to
    // capture for (grabbing without reinjecting would swallow the input).
    if std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")
        .is_err()
    {
        let e = DaemonCaptureError::NoUinput(crate::system::UDEV_INSTALL_COMMANDS.to_string());
        eprintln!("hidra-core: capture degraded — {e}");
        return Ok(None);
    }

    // The capture targets: the managed Devices' event nodes (the G915's
    // keyboard — its standard keys have no HID++ remap route — and the G502
    // X's pointer node(s)).
    let found = nodes::enumerate_captured_nodes(&nodes::dev_input_dir());
    if found.is_empty() {
        let e = DaemonCaptureError::NoNodes;
        eprintln!("hidra-core: capture degraded — {e}");
        return Ok(None);
    }

    let mut slots = Vec::new();
    for node in &found {
        let opened = match session::open_grabbed(&node.path) {
            Ok(d) => d,
            Err(e) => {
                let e = DaemonCaptureError::Grab {
                    node: node.path.display().to_string(),
                    reason: e.to_string(),
                };
                eprintln!("hidra-core: capture degraded — {e}");
                return Err(e);
            }
        };
        // The device's own uinput device mirroring its capabilities
        // (r1-B §2.2), plus the key codes the device's Mappings inject (an
        // undeclared code is dropped by the kernel).
        let extra = extra_keys(table_for(profile, node.is_keyboard), &profile.macros);
        let channel = match make(&opened, &extra) {
            Ok(c) => c,
            Err(e) => {
                let e = DaemonCaptureError::NoChannel {
                    node: node.path.display().to_string(),
                    reason: e.to_string(),
                };
                eprintln!("hidra-core: capture degraded — {e}");
                return Err(e);
            }
        };
        eprintln!(
            "hidra-core: capturing {} ({}) as {}",
            node.path.display(),
            node.name,
            if node.is_keyboard { "keyboard" } else { "pointer" }
        );
        // The engine is built once and shared: the pump thread reads
        // decisions through it, the returned handle reloads it (ticket
        // #54) — a swap is visible to the next event read, no re-grab.
        let mapping = Arc::new(MappingEngine::from_mappings(
            table_for(profile, node.is_keyboard),
            &profile.macros,
        ));
        // The pump thread owns the (device + channel) pair and reads
        // decisions through the SAME shared engine the handle reloads.
        let mut pump = CapturedDevice::with_engine(opened, channel, Arc::clone(&mapping));
        std::thread::spawn(move || {
            if let Err(e) = pump.pump() {
                eprintln!("hidra-core: capture pump ended ({e})");
            }
        });
        slots.push(EngineSlot {
            mapping,
            is_keyboard: node.is_keyboard,
        });
    }

    Ok(Some(DaemonCapture {
        slots: Arc::new(slots),
        macros: Arc::new(Mutex::new(profile.macros.clone())),
    }))
}

/// The key/button codes `mappings` inject (declared on the mirrored uinput
/// device so the injection is not dropped by the kernel).
fn extra_keys(
    mappings: &[Mapping],
    macros: &HashMap<String, Macro>,
) -> evdev::AttributeSet<evdev::KeyCode> {
    let mut extra = evdev::AttributeSet::<evdev::KeyCode>::default();
    for m in mappings {
        match &m.action {
            MappingAction::Key { code } | MappingAction::Click { button: code } => {
                extra.insert(evdev::KeyCode::new(*code));
            }
            MappingAction::Macro { id } => {
                if let Some(mac) = macros.get(id) {
                    for a in &mac.actions {
                        extra.insert(evdev::KeyCode::new(a.code));
                    }
                }
            }
            MappingAction::None => {}
        }
    }
    extra
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::mapping::EventDecision;
    use crate::config::{MacroAction, MacroActionKind, MappingInput};
    use evdev::{EventType, InputEvent};

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent::new(EventType::KEY.0, code, value)
    }

    /// A Profile with one standard-button mapping (276 → click 273) and one
    /// standard-key mapping (30 → key 48).
    fn profile_with_mappings() -> Profile {
        let mut p = Profile::new("p", "P", false);
        p.g502_x.mappings.push(Mapping {
            input: MappingInput::Button(276),
            action: MappingAction::Click { button: 273 },
        });
        p.g915.key_mappings.push(Mapping {
            input: MappingInput::Key(30),
            action: MappingAction::Key { code: 48 },
        });
        p
    }

    #[test]
    fn reload_swaps_the_active_table_in_place() {
        // The reload contract (ticket #54): the engine's active table is
        // swapped under the running pump — the next `on_event` already
        // decides with the new table, no restart, no re-grab.
        let engine = MappingEngine::from_mappings(&[], &HashMap::new());
        assert_eq!(
            engine.on_event(&key(276, 1)),
            EventDecision::Pass(key(276, 1)),
            "no mapping yet: the press passes through"
        );
        let p = profile_with_mappings();
        engine.reload_from(&p.g502_x.mappings, &p.macros);
        assert_eq!(
            engine.on_event(&key(276, 1)),
            EventDecision::Inject(vec![key(273, 1)]),
            "after the reload the press injects the mapped click"
        );
        // A clear (empty table) restores the passthrough.
        engine.reload_from(&[], &HashMap::new());
        assert_eq!(
            engine.on_event(&key(276, 1)),
            EventDecision::Pass(key(276, 1)),
            "after the clear the press passes through again"
        );
    }

    #[test]
    fn daemon_capture_reload_moves_every_slot_engine() {
        // The daemon handle's reload (ticket #54): every captured device's
        // engine swaps its table — observable on the engines themselves
        // (the fake InputChannel records what a pump would reinject).
        let p = profile_with_mappings();
        let pointer_engine = Arc::new(MappingEngine::new());
        let keyboard_engine = Arc::new(MappingEngine::new());
        let capture = DaemonCapture::with_slots(vec![
            (Arc::clone(&pointer_engine), false),
            (Arc::clone(&keyboard_engine), true),
        ]);
        capture.reload(&p);
        // The pointer slot took g502_x.mappings.
        assert_eq!(
            pointer_engine.on_event(&key(276, 1)),
            EventDecision::Inject(vec![key(273, 1)])
        );
        // The keyboard slot took g915.key_mappings.
        assert_eq!(
            keyboard_engine.on_event(&key(30, 1)),
            EventDecision::Inject(vec![key(48, 1)])
        );
        // A clear drops both (the next event passes through again).
        let mut cleared = p.clone();
        cleared.g502_x.mappings.clear();
        cleared.g915.key_mappings.clear();
        capture.reload(&cleared);
        assert_eq!(
            pointer_engine.on_event(&key(276, 1)),
            EventDecision::Pass(key(276, 1))
        );
        assert_eq!(
            keyboard_engine.on_event(&key(30, 1)),
            EventDecision::Pass(key(30, 1))
        );
    }

    #[test]
    fn table_for_routes_the_two_capture_tables() {
        // spec §5: a keyboard node takes g915.key_mappings, a pointer the
        // g502_x.mappings.
        let p = profile_with_mappings();
        assert_eq!(table_for(&p, true).len(), 1);
        assert_eq!(table_for(&p, false).len(), 1);
        assert_eq!(table_for(&p, true)[0].input, MappingInput::Key(30));
        assert_eq!(table_for(&p, false)[0].input, MappingInput::Button(276));
    }

    #[test]
    fn extra_keys_declares_the_mapped_action_codes() {
        // The mirrored uinput device must declare every code the mappings
        // inject (an undeclared code is dropped by the kernel) — including
        // the codes a Macro references.
        let mut macros = HashMap::new();
        macros.insert(
            "spam".to_string(),
            Macro {
                actions: vec![
                    MacroAction {
                        kind: MacroActionKind::Press,
                        code: 48,
                        delay_ms: 0,
                    },
                    MacroAction {
                        kind: MacroActionKind::Release,
                        code: 48,
                        delay_ms: 0,
                    },
                ],
            },
        );
        let mappings = vec![
            Mapping {
                input: MappingInput::Button(276),
                action: MappingAction::Click { button: 273 },
            },
            Mapping {
                input: MappingInput::Key(30),
                action: MappingAction::Macro {
                    id: "spam".to_string(),
                },
            },
        ];
        let extra = extra_keys(&mappings, &macros);
        assert!(extra.contains(evdev::KeyCode::new(273)));
        assert!(extra.contains(evdev::KeyCode::new(48)));
    }
}