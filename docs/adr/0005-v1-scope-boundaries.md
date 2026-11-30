# v1 scope boundaries (proposed R2 prioritization, validated at G1)

v1 = **reads** (battery, brightness, polling, DPI) + **mouse DPI adjustable in the UI**
(explicit user requirement) + **G-key remap** (915, device-side) + **standard
key/button remap** (host-side, ADR-0002) + **firmware-button capture/mapping** (502 X,
button-spy 0x8110) + **simple macros** (key/click sequences + delays, triggered by a
mapping, no global hotkey, no text injection) + **per-app profiles** (bundle, ADR-0004)
+ **PRO X EQ (10-band) + sidetone**.

**Explicitly out of v1** (each with its reason, to stop re-opening):
- **PRO X mute / mix / mic volume** — hardware ceiling: these are **not in the PRO X's
  HID++ feature set** (7 features only; the `HEADSET_*`/LOGIVOICE ids belong to the
  Centurion generation, R2). Tracked for **v1.1** via the Linux audio stack
  (PipeWire) rather than HID++.
- **Onboard profile writing** — v1.1 (ADR-0004).
- **Lighting / RGB** — user-managed via Signal RGB (standing decision, out of scope).
- **WPM/keystroke stats** — feature undocumented publicly (R1-A gap).
- **Text injection, per-window (vs per-app) binding, SmartShift (absent in 502 X
  hardware), DFU/firmware updates, multi-host management** — v1.1+ candidates.

Stretch inside v1 (shipped if the build schedule allows): button-spy host mode
persisted across replug, HiRes wheel control, per-profile macro editor polish.
