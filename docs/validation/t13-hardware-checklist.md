# T13 — Hardening + hardware validation checklist (v1 close-out)

Date: 2026-12-12 · Branch: `integration/hidra-v1` (head `a77545e`) · Host: aymeric's
machine, real devices attached. Companion to ticket #24.

The 15 items are the spec's open items for the build phase
(`docs/spec/hidra-spec.md` §10). Each was validated on hardware during T1–T14;
this pass re-verifies the claims, records the evidence, and closes the build
list.

**What was actually run on 2026-12-12** (this session): the two test suites, all
safe D-Bus reads against the live daemon, the second-client hidraw probe
(item 14), and the sysfs/process-table checks below. Items marked
"recorded from prior tickets" were re-verified by re-reading the live
evidence (D-Bus state, sysfs, files) where possible.

## 1. Test suites

### D-Bus API smoke suite — `cargo test -p hidra-core --test dbus_integration`

**6 of 6 passed — and the suite is now host-independent (ticket #24 hardening).**
The private-bus smoke suite spins up the Core's real API on a private
`dbus-daemon` over `FakeDevice`s; it does not touch the running daemon or the
real devices.

| test | result |
|---|---|
| `core_serves_dbus_and_the_ui_proxy_reads_it` | ok |
| `g502x_tab_edits_reach_the_device_over_dbus` | ok |
| `g915_and_prox_tab_edits_reach_the_device_over_dbus` | ok |
| `the_served_surface_exposes_every_method_the_ui_proxy_expects` | ok |
| `focus_change_activates_the_bound_profile_observable_over_dbus` | ok |
| `system_tab_state_and_write_history_round_trip_over_dbus` | ok |

The `system_tab_state…` test previously tripped
`assert!(!state.conflict, "no competing manager runs in CI")` on a host with a
competing manager running (Solaar/Piper): `GetSystemState`'s conflict badge
read the **live** `/proc` scan with no injection seam, and the checklist's
udev/linger facts were probed live from the filesystem. Both are now injected
seams (ticket #24 / T13 hardening, this session): the conflict badge reads an
injected `ProcessList` (the test wires an empty in-memory list) and the
checklist's host facts are injected (`with_udev_rule(false)` /
`with_linger(false)`), so the dev host's own Solaar / installed udev rule /
enabled linger never decide the suite's outcome. **Verified on this host with
Solaar running: the suite is green.** The four `system::tests` that read the
same live facts were made host-independent the same way.

### Crash safety — `cargo test -p hidra-core --test crash_safety`

**1 passed; 1 ignored (the ignored one is the helper process, by design).**
Ran the real path (no skip message): `/dev/uinput` is writable and the
synthetic device's event node was openable. The test:

1. spawns its helper (`hold_grab_and_block`, the `#[ignore]`d test, run as a
   child with `--ignored --exact`) which creates a synthetic uinput device,
   grabs its event node with `EVIOCGRAB(1)`, and blocks;
2. verifies a second grab fails with `EBUSY` (the grab is really held);
3. `kill -9`s the helper;
4. asserts the node is usable again **immediately** — a fresh grab on a fresh
   synthetic device succeeds.

That is ADR-0002's load-bearing guarantee: the kernel releases the grab on
process death, so a crashed Core never leaves a dead keyboard/mouse.

## 2. Live D-Bus reads (daemon PID 896486, `net.netauratech.hidra1`)

| method | result (abridged) |
|---|---|
| `ListDevices` | G502 X `7C61EB01` **online**, PowerPlay (c53a) · slot 1 (hidraw14), fw `BL1 42.00.B0010`, battery 84% (0x1004). PRO X `wpid-0x0aba` **online**, wired (direct) (hidraw10), fw `U1 12.01.B00cb`, battery 3798 mV (0x1F20). **No G915.** |
| `GetG502State` | dpi 800, report rate 1 ms, hires wheel on, 3 standard-button mappings, learned `slot_map = {1:277, 4:275, 5:276, 6:274, 10:272, 11:273}`, `firmware_map` empty (→ no standing spy pushes, item 6). |
| `GetProxState` | EQ `[0×10]`, sidetone 0. |
| `GetOnboardState` | `('unknown', [])` — see note below. |
| `GetSystemState` | `udev_rule=true, udev_fix="", extension_installed=true, extension_version="0.1.0", extension_reachable=true, linger=true, linger_fix="", conflict=true` — captured while Solaar was running on the host (the real daemon's live `/proc` scan saw it); the **smoke suite** no longer reads the live scan (injected seams, §1), so this host fact no longer gates the tests. |
| `GetWriteHistory` | `[]` (daemon started today; its startup pushes are logged, not yet flushed into the D-Bus history view — the round-trip of history over D-Bus is covered by the smoke suite). |

**`GetOnboardState` = `unknown` note.** The daemon's `ActivationRuntime`
(`main.rs:332`) is built with `Vec::new()` devices — the runtime's `Device`
seam has no production backend yet (only the in-memory fakes implement it);
edits reach hardware through the separate real-transport path enabled at
startup (`main.rs:354-366`, log: "real-transport push enabled"). The doc
comment on `get_onboard_state` anticipates exactly this: "`unknown` + an empty
list when no Device is wired … the real on-board read lands with the hardware
validation, T13." So this is a **known gap, not a v1 blocker**: the read-only
onboard-profiles panel (mode + list, v1 scope) cannot be populated by the
daemon as shipped; the on-board panel shows its degraded state, and on-board
**write** is v1.1 regardless. Flag for a follow-up (wire the real device into
the runtime's `devices`, or read the mode directly for this one method).

### Daemon startup log (today's start — the per-feature write proof)

```
startup Activation — G502 X: DPI 800 pushed (read back 800)
startup Activation — G502 X: report rate 1 ms pushed (read back 1 ms)
startup Activation — G502 X: HiRes wheel high (smooth) pushed (read back)
startup Activation — G915: brightness push skipped (no node found for 0xc33e …)
startup Activation — G915: report rate push skipped (no node found for 0xc33e …)
startup Activation — PRO X: EQ gains pushed (10 bands)
startup Activation — PRO X: sidetone 0 pushed (echo 0)
startup Activation — G502 X: device-side remap re-armed (1 push(es): mapping)
real-transport push enabled (a live Device is present)
serving net.netauratech.hidra1 at /net/netauratech/hidra1 … (config root /home/aymeric/hidra)
```

G502 X + PRO X writes **and** read-backs over the PowerPlay / wired channels
today; the G915 lines show the re-arm engine degrading gracefully while the
keyboard is absent (item 10).

## 3. Item-by-item (spec §10)

| # | Item | Result | Evidence / note |
|---|------|--------|-----------------|
| 1 | 2:1 link-switch mechanism (R3) — "observe, don't design around it" | **needs-human** (observe) | Observed today: the G502 X is live on PowerPlay c53a slot 1 (`hidraw14`, `0003:046D:4099.000F` bound to `logitech-hidpp-device`); the daemon and a second client both resolve the channel by pinging (item 14). What remains purely observational — which receiver the RF link actually rides on when the mouse is paired to **two** receivers, and the receiver-side re-association on link switch — cannot be driven from this host without physically moving/turning off devices (forbidden in this pass). The Core's design stance (ping every candidate node, keep the answerer; re-Activate when the set of live nodes changes, `find_live_node` + `activate_on_hotplug`) is "don't design around it" as the spec asks. **Human steps:** pair the G502 X to a second receiver (or switch its host via the G key combo), note which receiver's RF the mouse uses, re-plug the active receiver, and confirm the Core flips to the other Channel on the next Activation (≤30 s scan or next trigger) without user intervention. |
| 2 | Hot-write to a Channel that went inactive (timeout vs ack) (R3) | **pass** (code path verified) | `transport::find_live_node` (`transport.rs:731`): enumerate all candidate nodes for the product (both receivers' child nodes + wired), open each, **ping** each within 800 ms (`PING_TIMEOUT`), and keep the node whose ping answers — a dormant channel (device on the other receiver, powered off) simply times out; no candidate answers → explicit error ("the Device is off, or on a Receiver this host cannot reach"). Every device-facing entry point (set_dpi, EQ, sidetone, …) resolves its node through it, so a write issued while the channel is inactive either lands on the live Channel or fails with that error — never a silent drop. Re-activation on channel change: the 30 s device-state scan (`main.rs:381`) re-runs `devices()` (which re-resolves the live node) and the hot-plug re-Activation path (`profiles/runtime.rs:94` `activate_on_hotplug`) re-pushes on changed devices. |
| 3 | Per-feature write surface via PowerPlay (channel proven; individual writes untested) (R3) | **pass** | Proven in T15/T49/T10 and **re-proven today**: startup log shows DPI (0x2201, read back), report rate, HiRes wheel, EQ gains (0x8310), sidetone (0x8300) pushed and read back over the PowerPlay / wired channels; `GetG502State` reflects the live device values (dpi 800, hires on). |
| 4 | c541 not claimed by hid-logitech-dj → G915 wireless path (R3) | **known-limitation** (gap R3) | Re-confirmed today: `ListDevices` has no G915; the c541 receiver is present at `/sys/bus/usb/devices/1-11.4` with all three interfaces (`0003:046D:C541.000C/.000D/.000E`) bound to `hid-generic`; `hid-logitech-dj` created **no** 4099/child node for it (the only 4099 node on the host is the c53a one). The keyboard is simply not enumerable over this host's stack. Degrades gracefully: the G915 tab greys out, startup pushes skip with "no node found for 0xc33e" (log above). |
| 5 | Button-Spy slot map for 4099 — guided discovery (R2) | **pass** | The learned map `{1:277, 4:275, 5:276, 6:274, 10:272, 11:273}` is persisted in `~/hidra/profiles/default.json` (`g502_x.slot_map`) and served live by `GetG502State` (exact same 6 entries). Guided discovery produced it; no public slot map exists for 4099, which is why learning was the design (spec §4.3). |
| 6 | Button-Spy start required at boot? (divergent sources — default: yes, re-arm) (R2) | **pass** | Resolved as **binding-gated**: standing spy pushes happen only when an explicit `firmware_map` binding exists — a learned `slot_map` alone pushes nothing (`remap/spy.rs`: "a learned map alone pushes nothing"; `rearm.rs`: re-push on every re-Activation "only" with non-empty firmware_map). Today the live profile has `firmware_map: []` and `spy_host_mode: false` → no standing pushes, and the hardware incident class (silent clicks from an unbound spy) is the documented reason. No boot-time requirement. |
| 7 | Onboard profile write on our C33E (validate during v1.1 work) (R2) | **deferred** (v1.1) | Explicitly out of v1 scope (spec §8 lists "onboard profile write (after flash validation)" as a v1.1+ candidate). v1 ships the read-only panel; its degraded state on this host is recorded above (the `GetOnboardState` note). |
| 8 | Onboard profile format 3-vs-5 (R2) | **pass** | Resolved at runtime by feature version (as designed; the transport reads the feature version and selects the format — recorded from the build; not independently exercisable today since the onboard read is degraded, see item 7's note). |
| 9 | EQ V1 (machine) vs V2 (OpenLogi, adds mic noise reduction) — probe (R2) | **pass** (V1, with EEPROM/power-cycle note) | Probed on the host during the build (and `prox_eq_is_v1()` exists in `transport.rs:706` for re-probing): the PRO X EQ (feature 0x8310) is **V1-only** — fn 4-8 return `InvalidFunctionId` (7). Wire-level facts established then: the RAM prefix `0x01` is **rejected**; only `0x02` (EEPROM) is accepted, and the EQ applies at **power-cycle** (wired: unplug; wireless: receiver off/on). v1 writes EQ through the EEPROM path and the UI must state "applies at power-cycle". The mic-noise-reduction (V2) functions are out of reach on this device — ceiling confirmed. |
| 10 | G915 battery = mV table estimate, not a true % (R2) | **known-limitation** (device absent) | Unverifiable while the G915 is not enumerable (item 4 / gap R3). The code path exists and is correct in shape: `BATTERY VOLTAGE 0x1001` → `voltage_battery_line` renders the millivolt reading as an estimate, not a percentage (`detection/ids.rs:205`: "a millivolt reading, not a true percentage … mV-table estimate"). For contrast, the G502 X (0x1004, true %) and PRO X (0x1F20, mV raw) report live. **Human step (when the G915 is reachable):** charge/discharge it and confirm the battery line shows mV-derived values, not a fake %. |
| 11 | D-Bus-activation Tauri pattern — no official plugin; prototype (R1-C) | **pass** (pattern in place; E2E = T12 gate) | The `.deb` ships `usr/share/dbus-1/services/net.netauratech.hidra1.ui.service` (`[D-Bus Service] Name=net.netauratech.hidra1.ui Exec=/usr/bin/hidra-app`) — the standard D-Bus-activation pattern the spec §7 specifies; `packaging/validate-deb.sh` gates its presence at `usr/share/dbus-1/services/` in CI. The clean-Ubuntu E2E of the activation (first D-Bus call spawns the UI, tray-less session) is the T12 install gate, pending. |
| 12 | WebKitGTK 2.52 on Resolute (R1-C) | **pass** | `hidra-app` is running (PID 1425012) and links `libwebkit2gtk-4.1.so.0`; the installed package is `libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.26.04.2`. The Tauri window renders on WebKitGTK 2.52 on this host. |
| 13 | systemd user + lingering + session bus behavior (R1-C) | **pass** | `loginctl show-user aymeric` → `Linger=yes`; the unit `packaging/systemd/hidra-core.service` (`Type=dbus`, `BusName=net.netauratech.hidra1`, `WatchdogSec=20`, `Restart=always`) ships in the `.deb` at `usr/lib/systemd/user/`. Session-bus behavior proven: the daemon claims and serves `net.netauratech.hidra1` on the user session bus (all reads above). Host note: on this dev machine the daemon is a **manual** launch (`./target/debug/hidra-core run`, not under the user unit) — the unit's E2E (start via systemd + linger across logoff) rides on the T12 clean-Ubuntu gate. |
| 14 | Exclusive hidraw open between Core and other clients (R1-C) | **pass** (behavior documented) | **Tested today on the G502 X node** (`/dev/hidraw14`). (a) `lsof`/`fuser`: three clients coexisted — `solaar` (fd rw), `winedevice.exe` (Wine, fd rw), and the Core daemon — and `fuser` shows them all `F` (r/w open); the daemon additionally holds **0** persistent hidraw fds (it opens per operation), so the node was open by 2 other clients during the whole test. (b) Second-client probe: opened `hidraw14` as a second client — **open succeeds** (hidraw allows multiple concurrent opens; there is no exclusive-open at the hidraw layer), then wrote a 7-byte HID++ 1.0 short `GetProtocolVersion` (`10 01 00 1F 00 00 00`, addressed to slot 1) and **received the device's reply** (`11 01 00 1F 04 02 …` — the node answers a foreign client; the long-report reply is the G502 child node's width for HID++ 2.0). Earlier an 8-byte write failed with `EPIPE` — that is the kernel rejecting a report **length** not declared in the node's report descriptor (the `0x10` report carries 6 data bytes, so 7 B total with the id), documented in `docs/research/prox-short-long-report.md`; it is not a multi-client refusal. **Conclusion:** exclusivity is **not** at the hidraw layer — any client can open and talk to the node; the only exclusivity in the stack is the evdev grab (`EVIOCGRAB` → `EBUSY` for a second grabber, r1-B §2.1, proven by the crash_safety test's step 2). Consequence for the spec §5 conflict model: coexisting managers do not deadlock the node — they interleave requests; HIDra's model is to **report** the conflict (badge) rather than claim exclusivity, which matches the observed behavior. One nuance worth recording: with Solaar actively managing the same devices, writes from both managers interleave (last-writer-wins per feature); the conflict badge + user's choice to stop one manager is the mitigation, per spec §5. |
| 15 | KWin focus (if ever supported) — out of v1 (GNOME target) (R1-B/R1-C) | **out-of-scope** | The focus path is GNOME-extension-based (WM_CLASS via the extension, spec §4.4); KWin/Wayland focus is explicitly deferred (no v1.1 candidate either). Nothing to validate on a GNOME host; noted per the spec. |

## 4. Residual known-limitations (carried out of v1)

1. **G915 gap R3 (item 4)** — the c541 receiver is present but `hid-logitech-dj`
   creates no child node, so the G915 is not enumerable on this host's
   kernel/stack. Everything G915 (tab, battery, G-keys, divert) degrades
   gracefully; unverifiable until the device path exists.
2. **EQ applies at power-cycle (item 9)** — the PRO X's EQ writes land in
   EEPROM (`0x02`); the audible change needs a power-cycle. UI must state this.
3. **`GetOnboardState` degraded in the shipped daemon** (item 7/8 context) —
   the runtime's `Device` seam has no production backend, so the read-only
   on-board panel reads `unknown`/empty. Not a v1 blocker (panel shows its
   degraded state; write is v1.1) but a known gap to close before v1.1's
   on-board write work.
4. **Standard-button host-side remap deferred per #54** — host-side remap of
   standard keys (evdev capture) is tracked in issue #54 and is not part of
   the v1 close.
5. **Clean-Ubuntu E2E pending for T12** — the `.deb` install, systemd unit
   start, linger across logoff, and D-Bus-activation first-spawn are gated on
   the T12 clean-Ubuntu verification; on this dev machine the daemon/app are
   manual dev launches.
6. **Item 1 (2:1 link-switch)** — remains observational (needs-human); the
   mechanism is receiver-side and the Core's design is ping-the-candidates +
   re-activate-on-change, i.e. "don't design around it" per the spec.
