//! The host-side capture session (ticket #16, ADR-0002): the real evdev
//! grab + uinput reinjection loop.
//!
//! [`CaptureSession`] owns the captured devices and their decision state:
//! for each device it **exclusively grabs** the evdev node (`EVIOCGRAB`),
//! reads **every** event, and re-injects it via that device's own
//! [`InputChannel`] — a uinput virtual device **mirroring the captured
//! device's capabilities** (r1-B §2.2: the reinjector mimes the physical
//! device, so libinput/compositor see a faithful keyboard or mouse). Events
//! are modified only where an active [`MappingEngine`] says so, and replayed
//! as the Macro's action sequence where a Mapping triggers one.
//!
//! The loop is sync and blocking: each grabbed device is pumped on **its own
//! thread** (one blocking read loop per node, each writing to its own
//! mirrored uinput device), so grabbing a keyboard *and* a mouse never
//! starves either. The crash guarantee is the kernel's: the grab is released
//! and the fds closed when the process dies (r1-B §2.1/§2.4), so `kill -9`
//! can never leave the keyboard dead — which is exactly what the
//! spawned-helper integration test asserts.
//!
//! This module is the **hardware half** — it opens real `/dev/input/event*`
//! nodes and requires `/dev/uinput`. It is therefore never exercised against
//! real hardware in `cargo test` (the engine logic is unit-tested against the
//! in-memory `InputChannel` fake; the crash guarantee is asserted by the
//! `crash_safety` integration test, which skips cleanly without `/dev/uinput`).

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

use evdev::{Device, InputEvent};

use crate::capture::macro_engine::{MacroEngine, MacroStep};
use crate::capture::mapping::{EventDecision, MappingEngine};
use crate::config::{Macro, Mapping, MappingAction, Profile};
use crate::input::InputChannel;

/// Why a capture session could not start (or kept running).
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// The evdev node could not be opened/read, or the grab failed (e.g.
    /// another client already holds it — `EBUSY`).
    #[error("capture: {0}")]
    Io(#[from] io::Error),
    /// A Mapping references a Macro id the active Profile does not define.
    #[error("unknown Macro id {0:?} referenced by a Mapping")]
    UnknownMacro(String),
    /// The reinjection into the uinput channel failed.
    #[error("reinject: {0}")]
    Reinject(#[from] crate::input::InputChannelError),
}

/// One captured device: its evdev node, its own reinjection channel, and the
/// Mapping engine that decides what to reinject for it.
///
/// The engine is held behind an `Arc` (ticket #54): the daemon's capture
/// session shares it with its reload handle, so an edit / Activation swaps
/// the active table **under a running pump** — no restart, no re-grab. The
/// one-shot `capture` subcommand builds it immutably through
/// [`session_from_profile`].
pub struct CapturedDevice<C: InputChannel> {
    /// The evdev device (opened; grabbed by [`CaptureSession::run`]).
    device: Device,
    /// The device's own uinput channel (mirrors this device's capabilities).
    channel: C,
    /// The Mapping engine for this device's remap table (shared with the
    /// daemon's reload handle — see the struct docs).
    mapping: Arc<MappingEngine>,
}

impl<C: InputChannel> CapturedDevice<C> {
    /// Build a captured device from an opened evdev node, its reinjection
    /// channel, the device's remap table, and the Macro table those mappings
    /// may reference.
    #[must_use]
    pub fn new(
        device: Device,
        channel: C,
        mappings: &[Mapping],
        macros: &HashMap<String, Macro>,
    ) -> Self {
        Self::with_engine(
            device,
            channel,
            Arc::new(MappingEngine::from_mappings(mappings, macros)),
        )
    }

    /// Build a captured device over an **already-shared** Mapping engine —
    /// the daemon's capture session (ticket #54) shares the engine with its
    /// reload handle, so the pump reads decisions through the same engine the
    /// edit / Activation paths reload.
    #[must_use]
    pub fn with_engine(device: Device, channel: C, mapping: Arc<MappingEngine>) -> Self {
        Self {
            device,
            channel,
            mapping,
        }
    }

    /// The device's name (for logs).
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.device.name()
    }

    /// The underlying evdev device (the grab/release integration test drives
    /// it directly).
    pub fn device_mut(&mut self) -> &mut Device {
        &mut self.device
    }

    /// The reinjection channel (tests read it back).
    #[must_use]
    pub fn channel(&self) -> &C {
        &self.channel
    }

    /// The device's Mapping engine (the daemon's reload handle holds the
    /// same `Arc` — ticket #54).
    #[must_use]
    pub fn mapping(&self) -> &Arc<MappingEngine> {
        &self.mapping
    }

    /// The Mapping engine's decision for one event, applied to the channel
    /// (see [`apply_decision`] — the decision → reinjection wiring).
    /// A `ReplayMacro` decision replays the Macro's full ordered sequence on
    /// the channel, honouring each step's delay (Core-only: no UI involved).
    pub fn apply(&mut self, event: InputEvent) -> Result<(), crate::input::InputChannelError> {
        apply_decision(self.mapping.on_event(&event), &mut self.channel)
    }

    /// This device's read loop (one per grabbed node, each on its own
    /// thread): read every event until the device disappears, applying the
    /// Mapping engine's decision to each. A `NotFound` read error is a
    /// clean unplug — the loop simply ends.
    pub fn pump(&mut self) -> Result<(), CaptureError> {
        loop {
            let batch = match self.device.fetch_events() {
                Ok(events) => events.collect::<Vec<_>>(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            for event in batch {
                self.apply(event)?;
            }
        }
    }
}

/// A capture session: the captured devices (each with its own channel) and
/// the active Profile's Macro table.
pub struct CaptureSession<C: InputChannel> {
    devices: Vec<CapturedDevice<C>>,
    /// The active Profile's Macros (the source the Mapping engine resolves
    /// `MappingAction::Macro` against, and the CLI replays from).
    macros: HashMap<String, Macro>,
    macro_engine: MacroEngine,
}

impl<C: InputChannel> CaptureSession<C> {
    /// A session over the given captured devices and Macro table.
    #[must_use]
    pub fn new(devices: Vec<CapturedDevice<C>>, macros: HashMap<String, Macro>) -> Self {
        Self {
            devices,
            macros,
            macro_engine: MacroEngine::new(),
        }
    }

    /// Resolve a Macro id against the session's Macro table.
    pub fn resolve_macro(&self, id: &str) -> Result<Macro, CaptureError> {
        self.macros
            .get(id)
            .cloned()
            .ok_or_else(|| CaptureError::UnknownMacro(id.to_string()))
    }

    /// The replay sequence of a Macro (the uinput action sequence with its
    /// declared delays, per the Macro engine).
    #[must_use]
    pub fn macro_sequence(&self, macro_: &Macro) -> Vec<MacroStep> {
        self.macro_engine.sequence(macro_)
    }

    /// Replay a Macro on `channel` — **Core-only**: the UI is never involved,
    /// so a Macro assigned to a key fires with the UI closed. The replay is
    /// deliberately synchronous (the per-step delays are honoured with
    /// `sleep`), so a Macro's timing is exact regardless of what else the
    /// process does. Returns the number of events reinjected.
    pub fn replay_macro<C2: InputChannel>(
        &self,
        macro_: &Macro,
        channel: &mut C2,
    ) -> Result<usize, crate::input::InputChannelError> {
        let steps = self.macro_engine.sequence(macro_);
        for step in &steps {
            if step.delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(u64::from(step.delay_ms)));
            }
            channel.reinject(&step.event)?;
        }
        Ok(steps.len())
    }

    /// Grab every device and pump events until every device's loop ends (all
    /// devices gone, or a fatal read error). A **partial** grab is impossible:
    /// every device is grabbed before any event is read.
    ///
    /// Each device is pumped on **its own thread** (one blocking read loop
    /// per grabbed node, each writing to its own channel): a keyboard and a
    /// mouse must not starve each other, and the loops are independent — one
    /// device unplugging ends its thread, not the others'.
    ///
    /// There is no explicit `EVIOCGRAB(0)` teardown: dropping the session
    /// closes the fds, and the kernel releases the grabs on fd close — the
    /// same guarantee that makes `kill -9` safe (ADR-0002).
    pub fn run(&mut self) -> Result<(), CaptureError>
    where
        C: Send + 'static,
    {
        for d in &mut self.devices {
            d.device.grab()?;
        }
        // Split the devices so each pump thread owns one (device + channel)
        // pair; the Mapping engine and Macro table move with it (the engine
        // is immutable per device, the Macro table is cloned per trigger).
        let devices = std::mem::take(&mut self.devices);
        let mut handles = Vec::new();
        for mut device in devices {
            handles.push(std::thread::spawn(move || device.pump()));
        }
        let mut errors = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => errors.push(e),
                Err(_) => errors.push(CaptureError::Io(io::Error::other(
                    "a capture thread panicked",
                ))),
            }
        }
        errors.into_iter().next().map_or(Ok(()), Err)
    }
}

/// Apply one [`EventDecision`] to a channel: passthrough, injected events, or
/// a Macro replay (the ordered sequence with its declared delays — the
/// Macro engine's sequence, fired Core-only).
pub fn apply_decision<C: InputChannel>(
    decision: EventDecision,
    channel: &mut C,
) -> Result<(), crate::input::InputChannelError> {
    match decision {
        EventDecision::Pass(ev) => channel.reinject(&ev),
        EventDecision::Inject(events) => {
            for ev in events {
                channel.reinject(&ev)?;
            }
            Ok(())
        }
        EventDecision::ReplayMacro(steps) => {
            for step in &steps {
                if step.delay_ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(u64::from(step.delay_ms)));
                }
                channel.reinject(&step.event)?;
            }
            Ok(())
        }
        EventDecision::Drop => Ok(()),
    }
}

/// Open and grab the evdev node at `path` (the capture entry point for one
/// device): the node is opened **and exclusively grabbed** here, so a second
/// opener fails with `EBUSY` for as long as the returned device lives.
pub fn open_grabbed(path: &Path) -> Result<Device, CaptureError> {
    let mut device = Device::open(path)?;
    device.grab()?;
    Ok(device)
}

/// Build the session from the active Profile: one captured device per node,
/// keyboard nodes taking the Profile's `g915.key_mappings` and pointer nodes
/// the `g502_x.mappings` (the two remap tables of spec §5). `make` builds each
/// device's own reinjection channel from the device and the **extra key codes
/// the device's Mappings inject** (an undeclared code is dropped by the
/// kernel, so the action codes are unioned into the mirrored key set).
#[must_use]
pub fn session_from_profile<C, F>(
    devices: Vec<(Device, bool)>,
    profile: &Profile,
    make: F,
) -> Option<CaptureSession<C>>
where
    C: InputChannel,
    F: Fn(&Device, &evdev::AttributeSet<evdev::KeyCode>) -> io::Result<C>,
{
    let mut captured = Vec::new();
    for (device, is_keyboard) in devices {
        let mappings: &[Mapping] = if is_keyboard {
            &profile.g915.key_mappings
        } else {
            &profile.g502_x.mappings
        };
        // The key codes the device's own Mappings inject — declared on the
        // mirrored device so the injection is not dropped.
        let mut extra = evdev::AttributeSet::<evdev::KeyCode>::default();
        for m in mappings {
            match &m.action {
                MappingAction::Key { code } | MappingAction::Click { button: code } => {
                    extra.insert(evdev::KeyCode::new(*code));
                }
                MappingAction::Macro { id } => {
                    if let Some(mac) = profile.macros.get(id) {
                        for a in &mac.actions {
                            extra.insert(evdev::KeyCode::new(a.code));
                        }
                    }
                }
                MappingAction::None => {}
            }
        }
        let channel = make(&device, &extra).ok()?;
        captured.push(CapturedDevice::new(
            device,
            channel,
            mappings,
            &profile.macros,
        ));
    }
    Some(CaptureSession::new(captured, profile.macros.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MacroAction, MacroActionKind};
    use crate::input::MemoryInputChannel;
    use evdev::EventType;

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent::new(EventType::KEY.0, code, value)
    }

    fn ab_macro() -> Macro {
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
                    delay_ms: 0,
                },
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
        }
    }

    #[test]
    fn replay_macro_injects_the_full_sequence_in_order() {
        // A→B Macro: the replay injects exactly the Macro's action sequence
        // (ordered press/release), on the in-memory channel.
        let session = CaptureSession::<MemoryInputChannel>::new(vec![], HashMap::new());
        let macro_ = ab_macro();
        let mut chan = MemoryInputChannel::new();
        let n = session.replay_macro(&macro_, &mut chan).unwrap();
        assert_eq!(n, 4);
        assert_eq!(
            chan.reinjected(),
            [key(30, 1), key(30, 0), key(48, 1), key(48, 0)]
        );
    }

    #[test]
    fn replay_macro_with_delays_still_injects_every_step() {
        let macro_ = Macro {
            actions: vec![
                MacroAction {
                    kind: MacroActionKind::Press,
                    code: 30,
                    delay_ms: 10,
                },
                MacroAction {
                    kind: MacroActionKind::Release,
                    code: 30,
                    delay_ms: 10,
                },
            ],
        };
        let session = CaptureSession::<MemoryInputChannel>::new(vec![], HashMap::new());
        let mut chan = MemoryInputChannel::new();
        session.replay_macro(&macro_, &mut chan).unwrap();
        assert_eq!(chan.reinjected().len(), 2);
    }

    #[test]
    fn unknown_macro_id_is_an_error_not_a_panic() {
        let session = CaptureSession::<MemoryInputChannel>::new(vec![], HashMap::new());
        let err = session.resolve_macro("nope").unwrap_err();
        assert!(matches!(err, CaptureError::UnknownMacro(_)));
    }

    #[test]
    fn macro_sequence_carries_the_declared_delays() {
        let session = CaptureSession::<MemoryInputChannel>::new(vec![], HashMap::new());
        let macro_ = Macro {
            actions: vec![
                MacroAction {
                    kind: MacroActionKind::Press,
                    code: 30,
                    delay_ms: 0,
                },
                MacroAction {
                    kind: MacroActionKind::Release,
                    code: 30,
                    delay_ms: 120,
                },
            ],
        };
        let steps = session.macro_sequence(&macro_);
        assert_eq!(steps[0].delay_ms, 0);
        assert_eq!(steps[1].delay_ms, 120);
    }

    #[test]
    fn decision_wiring_maps_a_key_and_replays_a_macro_on_the_channel() {
        // The full decision → reinjection wiring on the in-memory fake:
        // a mapped key is injected as its action, an unmapped key passes
        // through, and a Macro mapping replays its full sequence.
        use crate::capture::mapping::MappingEngine;
        use crate::config::{Mapping, MappingAction, MappingInput};

        let mut macros = HashMap::new();
        macros.insert(
            "spam".into(),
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
                input: MappingInput::Key(30),
                action: MappingAction::Key { code: 46 },
            },
            Mapping {
                input: MappingInput::Key(57),
                action: MappingAction::Macro { id: "spam".into() },
            },
        ];
        let engine = MappingEngine::from_mappings(&mappings, &macros);
        let mut chan = MemoryInputChannel::new();

        // Mapped press A (30) → inject C (46) press.
        apply_decision(engine.on_event(&key(30, 1)), &mut chan).unwrap();
        // Unmapped key B (48) → passthrough.
        apply_decision(engine.on_event(&key(48, 1)), &mut chan).unwrap();
        // Mapped press SPACE (57) → the Macro's full sequence (B press + release).
        apply_decision(engine.on_event(&key(57, 1)), &mut chan).unwrap();

        assert_eq!(
            chan.reinjected(),
            [key(46, 1), key(48, 1), key(48, 1), key(48, 0)]
        );
        // System key (Super) passes through untouched.
        let mut chan2 = MemoryInputChannel::new();
        apply_decision(engine.on_event(&key(125, 1)), &mut chan2).unwrap();
        assert_eq!(chan2.reinjected(), [key(125, 1)]);
    }
}
