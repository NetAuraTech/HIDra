# PRO X classified "offline": the channel hard-coded both HID++ report widths

Date: 2026-12-02 (host machine, during T3 host verification — ticket #14).

## Symptom

`hidra devices` listed the G502 X (via PowerPlay) but classified the **PRO X**
as offline / "no live Channel": no firmware, no battery. Solaar read the same
PRO X fine (firmware, battery, features) on the **same hidraw node**. So the
device was present and responding, but our transport failed to establish the
HID++ channel on it.

## Root cause (proven on the wire)

HID++ messages travel as one of two report widths, by report id:

- **short** — report id `0x10`, 7 bytes
- **long** — report id `0x11`, 20 bytes

The kernel (`hidraw` write path) **rejects a write whose report id is not
declared in the node's report descriptor** with `EPIPE` (os error 32) — the
byte is refused at the USB layer before it reaches the device.

Raw writes to the PRO X node (`hidraw10`, the device's own USB HID interface,
`hid-generic`) settle it:

| write to PRO X node | result |
|---|---|
| short `0x10` (7 B) | **EPIPE — refused** |
| long  `0x11` (20 B) | accepted, answered |

The PRO X's report descriptor declares **only the long report** (id `0x11`).
By contrast the G502 X child node (synthesised by `hid-logitech-dj`) declares
**both** `0x10` and `0x11`, which is why the mouse worked out of the box.

The defect: `hidra-hidpp`'s `AsyncHidChannel::supports_short_long_hidpp`
**hard-coded** `Some((true, true))` — "this node accepts both widths" — instead
of reading the node's real descriptor. So `openlogi-hidpp` sent the short
(`0x10`) HID++ 2.0 pings; the PRO X node refused every one with EPIPE; the
channel never came up; detection classified the device offline.

The fix had to *say the widths the node actually accepts*, not assume both:
`openlogi-hidpp` already knows how to cope once told — its
`HidppChannel::normalize_outgoing` **widens a short message to long** when
`supports_short == false && supports_long == true`. Stating `(false, true)` for
the PRO X is therefore sufficient and correct.

## Why the protocol crate's own descriptor probe was not usable

`openlogi-hidpp` will, if `supports_short_long_hidpp()` returns `None`, read the
raw descriptor and decide via `declares_report(descriptor, id, usage)` — which
requires the report to be an **input report** whose first field is an array
covering vendor usage `0xff00:0x0002` (short) / `0xff00:0x0001` (… actually
`0xff00:0x0002` long). That **usage-based** probe does not generalise to
directly-connected Logitech devices:

| node | long report `0x11` declared under |
|---|---|
| G502 X child (`hidraw14`, `hid-logitech-dj`) | vendor page **`0xff00`**, usage **`0x0002`** ✓ |
| PRO X direct (`hidraw10`, raw USB descriptor) | vendor page **`0xff43`**, usage **`0x0202`** ✗ |

A usage-keyed probe would call the PRO X "not HID++" and leave it offline. The
stable, kernel-enforced fact is the **report id** (`0x10`/`0x11`), not the
usage it sits under — so the fix detects support by report-id presence and
reports it directly from `supports_short_long_hidpp`, instead of deferring to
the usage-based parser.

## The fix

`crates/hidra-hidpp/src/lib.rs`:

- `hidpp_report_support(&[u8]) -> (bool, bool)` — a small, hardware-free report
  descriptor walker that returns which of the two HID++ report **ids** the
  descriptor declares. (Only report ids are read, not the per-report field
  layout — exactly the fact the kernel enforces and the protocol crate acts on.)
- `probe_report_support(&DeviceId) -> Option<(bool, bool)>` — Linux: `async-hid`
  exposes the descriptor only indirectly, so this reads the kernel's sysfs copy
  directly (`DeviceId::DevPath` is the node's sysfs device dir; the descriptor
  is at `<sysfs>/device/report_descriptor`). Non-Linux: `None`.
- `AsyncHidChannel` now stores `report_support: (bool, bool)`, resolved once in
  `from_device` (degrading to "both widths" if the descriptor can't be read —
  the receiver child-node case, so a missing descriptor never takes a device
  offline). `supports_short_long_hidpp` returns that stored value.
- Unit-tested against the **two real captured descriptors** (PRO X long-only,
  G502 child short+long) plus minimal hand-built ones — so the parser is pinned
  to the exact bytes the kernel exposes, with no hardware in CI.

Result on host — `hidra devices` now:

```
PRO X HID++ 4.2
  serial   : wpid-0x0aba
  firmware : U1  12.01.B00cb
  channel  : wired (direct) (hidraw10)
  battery  : ADC MEASUREMENT 0x1F20: 3832 mV
```

## Physical-connection findings (reconciles "all 3 are on")

The user reports all three devices are on, wireless via their dongles. One of
them needs a note about what the node actually is:

1. **PRO X: the `0x0aba` node is the headset's USB presentation; it is running
   wireless.** `lsusb -t` shows the PRO X (`046d:0aba`, `Dev 018`) exposes
   **4 interfaces: 3× Audio (UAC, `snd-usb-audio`) + 1× HID**. The UAC
   interfaces are *not* evidence of a physical cable: a wireless headset's USB
   bridge re-exposes its RF audio as UAC, so UAC is fully consistent with — and
   expected for — the wireless link (the user confirms the headset is on its
   dongle). So `hidra` sees the headset's direct USB node, but the link behind
   it is wireless. (There is no separate PRO X receiver node in sysfs; the only
   dongles present are PowerPlay `c53a` and the G915's `c541`.) The detection
   fix is identical either way — the node simply declares only the long report.
   *Display nuance:* `hidra devices` labels this "wired (direct)", which only
   means "not a `hid-logitech-dj` child node"; it is a naming artifact, not a
   link-type determination. A later ticket can refine that label.

2. **G915 is not bound to its receiver (gap R3, pre-existing).** The G915's
   Lightspeed receiver `c541` is present (`hidraw11/12/13`, its own 3
   interfaces, `usbhid`), but `hid-logitech-dj` made **no paired-device child
   node** for it — whereas PowerPlay `c53a` did make one (`hidraw14` = G502 X).
   So the G915 keyboard is not enumerated on this host. This is the known R3
   research gap (the receiver is not claimed by dj), recorded per ticket #14's
   "wired fallback / record if it blocks"; it is independent of the PRO X fix.

## Cosmetic: firmware build number differs from Solaar

Both tools read the same `DEVICE FW VERSION` (`0x0003`) entity 0; prefix (`U1`)
and version (`12.01`) agree. Only the 2-byte **build** field renders
differently: Solaar shows `B0203`, HIDra shows `B00cb`. Cause: HIDra uses the
`openlogi-hidpp` crate (the spec's mandated reference crate), which
**BCD-decodes** the build field, while Solaar prints the raw bytes as hex.
Not a detection defect — flagging for a later display-fidelity decision if the
build string is ever shown to users.
