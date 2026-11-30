# Profile is a multi-device bundle; HIDra owns state and pushes on activation

A **Profile** is a single named unit holding the per-device configuration of the G915,
the G502 X, and the PRO X together (bundle, not independent per-device profiles):
exactly one profile is active, and switching apps switches the whole bundle.

On state: **HIDra is the source of truth** — profile values live in
`~/.config/hidra/` (JSON), and when a profile becomes active (app switch, device
hot-plug, or startup) the core **pushes the values to the concerned devices** over
HID++ (DPI, polling, remap table, EQ, sidetone, …). Out-of-band changes (e.g. the
physical DPI button) may drift until the next activation, which re-pushes the profile.

**Considered Options**: write-through with the device as source of truth — rejected: a
per-app bundle is incoherent if each device keeps its own truth, and the whole point is
"switch app → whole setup follows".

**Consequences**:
- Activation is an **idempotent state, not a one-shot event**: it runs at startup, on
  every app switch, and on hot-plug of a device that belongs to the active profile.
- Pushes are best-effort per feature; a failed write (device asleep, link inactive) is
  retried on the next state change and surfaced in the UI, not fatal.
- Onboard profiles (feature 0x8100, device flash memory) are **read in v1**; **writing
  them is v1.1** (flash write + exact format 3-vs-5 to validate on hardware — R2 gaps).
  The data model already stores per-device onboard-profile references so v1.1 is additive.
