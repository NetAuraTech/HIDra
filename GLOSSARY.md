# HIDra

Vocabulary of the HIDra project. Entries are added here as terms crystallise during design, review, and discussion (maintained by the `domain-modeling` skill).

## Language

### Runtime

**Core**:
The headless daemon that owns all device access (HID++ I/O, input capture, reinjection,
profile activation). Runs as a systemd user service, alive with or without the UI.
_Avoid_: daemon, agent, service, background process

**UI**:
The Tauri client of the Core, launched on demand; it configures and displays but never
talks to devices directly.
_Avoid_: frontend, app, window

### Profiles

**Profile**:
A named, multi-device bundle of device configuration (keyboard + mouse + headset) with
exactly one active at a time; switching it pushes its values to the devices.
_Avoid_: preset, configuration, mode, layout

**Default Profile**:
The Profile used whenever the focused application matches no Binding. Always defined.
_Avoid_: fallback, base profile, global profile

**Binding**:
The association of a Profile with a list of application identities (WM_CLASS) that
activate it when focused.
_Avoid_: rule, trigger, shortcut

### Remapping

**Mapping**:
One entry of a Profile's remap table: an input (key or button) bound to an action
(new key/click, a Macro, or no-op).
_Avoid_: remap, reassignment, shortcut (a Mapping is the data; "remapping" is the act)

**Macro**:
An ordered list of key/click actions with delays, triggered by a Mapping.
_Avoid_: script, sequence (a sequence is one part of a Macro)

**G-key**:
A G915 key (G1–G5, M1–M3, MR) remapped device-side via HID++ (feature 0x8010 divert +
0x1B04 notifications), not through the host-side capture.
_Avoid_: G-keys on host, macro key

**Firmware Button**:
A G502 X button that emits no standard input event and is reachable only through the
device-side Button-Spy (feature 0x8110).
_Avoid_: extra button, side button (those may be standard)

**Button-Spy**:
The device-side mechanism (HID++ 0x8110) that reports firmware-button presses as HID++
events so the Core can map them; requires host mode of the on-board profile feature to
silence unmapped buttons, and its mapping resets on replug.
_Avoid_: button capture, spy mode

### Devices & channels

**Device**:
One of the three HIDra-managed Logitech units (G915, G502 X, PRO X), identified by
serial, reachable over one or more channels.
_Avoid_: peripheral, hardware

**Receiver**:
A Lightspeed USB endpoint (dongle or PowerPlay) carrying one or more paired Devices over
HID++; a Device is addressed through its child node (WPID), not through the receiver.
_Avoid_: dongle (a dongle is a kind of Receiver), hub

**Channel**:
The live link between a Device and a Receiver (one active at a time; e.g. the G502 X on
its dongle vs on the PowerPlay).
_Avoid_: connection, link state

**Activation**:
The (idempotent) push of the active Profile's values to its devices, run at startup, on
app switch, and on hot-plug.
_Avoid_: apply, refresh, sync

### Persistence

**Config store**:
The `~/.config/hidra/` JSON layout (one file per Profile + a global `config.json`) — the
source of truth for all Profile content (ADR-0004).
_Avoid_: database, save file
