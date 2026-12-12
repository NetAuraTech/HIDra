# Observed: G502 X Plus fine-wheel mode drifts ON after re-enumeration

Date: 2026-12-01 (host machine `aymeric-fixe`, during HIDra build prep — not orb-caused; the orb container has no `/dev` access).

## Observation

After a reboot (re-enumeration at 12:55, Solaar rediscovery 13:13), the G502 X Plus
(serial `7C61EB01`, live Channel = PowerPlay `C53A`, child node `hidraw18`/`event5`)
came up with **HIRES WHEEL fine-resolution mode ON**:

```
8: HIRES WHEEL {2121} V0
   High resolution mode
   HID notification
   Résolution de la molette (saved): False
   Résolution de la molette        : True
```

- `solaar`'s stored setting (`hires-smooth-resolution: false`) ≠ live device state (`True`).
- Symptom on GNOME/libinput: wheel scrolling feels **slow/under-scrolling** — fine ticks
  (~8 per notch, `Multiplier: 8`) are attenuated by wheel acceleration, and in
  `HID notification` mode the fine deltas may not reach the host as evdev ticks at all.
- Cursor/DPI unaffected (DPI 850 saved == live) — wheel-only symptom, consistent with
  the 0x2121 state bit, not 0x2201.

## Implications for the build (T4/T9)

1. `G502XConfig.hires_wheel` should **default to false** and be part of the idempotent
   Activation push — the device drifts to its onboard state on re-enumeration /
   hibernate-wakeup / 2:1 link switch (spec open item #2), exactly like the Button-Spy
   mapping resets. Activation re-push on hot-plug (spec §5) is the structural fix.
2. The T9 G502 X tab toggle maps to 0x2121: invert bit (Direction), fine-resolution
   bit (Résolution), smooth/HID-notification behavior — keep the UI label honest about
   "smooth vs normal" and note the GNOME wheel-accel interaction in the UI hint.
3. If the bit is written off by Solaar/HIDra and comes back after a link switch or
   hibernate, that confirms the onboard-profile re-application wins the race → v1.1
   onboard-write (ADR-0005) or an Activation re-push after wakeup covers it.
4. Host-side check for "wheel feels slow": `solaar show <serial> | grep -A8 '2121'` —
   `Résolution de la molette : True` is the red flag under GNOME.
