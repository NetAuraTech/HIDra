# Host-side capture: permanent exclusive evdev grab + uinput reinjection

Standard key/button remapping is **not possible over HID++** (R2: no reprogrammable
control feature for standard keys on G915/G502 X; only G-keys and firmware mouse buttons
are device-reportable). To deliver G-Hub-style remapping of arbitrary keys, HIDra decided
on **option (b): the core exclusively grabs the keyboard/mouse evdev nodes**
(`EVIOCGRAB`) and **re-injects every event via uinput**, modifying only the ones covered
by an active mapping. System keys (Super, lock, etc.) pass through untouched.

**Considered Options**:
- (a) Device-side only (HID++ divert / button-spy) — zero risk but leaves standard keys
  unremappable; rejected as the default because remapping arbitrary keys was an explicit
  requirement.
- (b) **Permanent exclusive grab + uinput reinjection** — chosen: full remap + host-side
  macros, matches G HUB behaviour; this is what input-remapper and OpenLogi do on Linux.
- (c) Hybrid (device-side by default, capture mode opt-in) — rejected for v1: two code
  paths for the same feature, and the "capture mode" would be the one users actually want.

**Consequences** (the risk that justified the trade-off):
- While HIDra holds a grab, the OS pipeline no longer sees that device — a crash must not
  leave the keyboard dead. Mitigations relied on: the kernel **releases the grab and
  closes fds when the process dies** (no user-space cleanup needed), systemd `WatchdogSec`
  + `Restart=always` for hangs, and `EVIOCGRAB(0)` on clean shutdown.
- On **Wayland the compositor owns the input nodes**; the grab is taken from a logged-in
  user session (the core runs in the session bus environment), not headless.
- The udev rule granting access to Logitech pointer event nodes is only installed when
  this capture path is active, and is scoped to pointer nodes (a keyboard's keystrokes
  must never become readable session-wide) — pattern from OpenLogi's 70-openlogi.rules.
- G-keys (915) and firmware-only mouse buttons (502 X) are **not** routed through the
  grab: they use the HID++ paths (divert 0x8010→0x1B04 / button-spy 0x8110) because they
  emit no standard input events at all.
