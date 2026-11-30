# HIDra — Specification v1

Status: **final** (2026-11-30). This document, together with `docs/adr/` (6 ADRs) and
`GLOSSARY.md`, is the complete hand-off for the build effort. No open decision remains;
what is left is build-phase validation (section 10), not design.

Terminology follows `GLOSSARY.md` (Core, UI, Profile, Binding, Mapping, Macro, G-key,
Firmware Button, Button-Spy, Device, Receiver, Channel, Activation, Config store).

## 1. Purpose & scope

HIDra is a Linux port of Logitech G Hub: a headless Core daemon that drives the user's
three Logitech devices over the **HID++ 1.0/2.0** protocol (raw HID — the G Hub SDK does
not exist on Linux) plus host-side input capture, and a Tauri UI launched on demand.

**v1 in** (decisions validated at G1, ADR-0005): reads (battery/brightness/polling/DPI),
**mouse DPI adjustable from the UI**, G-key remap (device-side), standard key/button
remap (host-side capture), Firmware Button capture + mapping (Button-Spy), simple
macros (key/click sequences + delays), **per-app Profiles** (bundle), PRO X EQ + sidetone.

**v1 out** (each with its standing reason — do not re-open without a new decision):
RGB/lighting (user runs Signal RGB), PRO X mute/mix/mic-volume (hardware ceiling → v1.1
via Linux audio stack), onboard profile **writing** (v1.1, flash validation pending),
WPM stats (undocumented), text injection, per-window binding, SmartShift (absent in
hardware), DFU/firmware updates, multi-host management, other devices.

## 2. Target devices & topology (established facts)

| Device | ID (wired) | WPID (wireless) | Channel on the target machine | Notes |
|---|---|---|---|---|
| G915 | `046d:c33e` | `407C` | wired (dongle `c541` present, 1/2 paired) | ⚠️ `c541` not claimed by `hid-logitech-dj` on this machine (R3 gap) — G915 wireless needs attention |
| G502 X Plus | `046d:c095` (expected) | `4099` | **paired to two Receivers**: dongle `c547` **and** PowerPlay `c53a`; live Channel = PowerPlay (mouse on pad) | serial `7C61EB01`; HID++ 4.2; 32 features |
| PRO X Wireless | `046d:0aba` | — (wired) | wired; its dongle not plugged | HID++ 4.2; **7 features only** |
| PowerPlay | `046d:c53a` | companion node `405F` ("Candy") | — | **full bidirectional HID++ Receiver + charger** (write proven); child nodes: `4099` + `405F` |

Key topology rules (R3):

- Wireless Devices are **addressed through their child node** (kernel `hid-logitech-dj`
  creates one child HID node per (Receiver, slot); the child's virtual pid = the WPID).
  The Core opens the child's hidraw and speaks plain HID++ — **no Receiver bookkeeping**.
- A Device paired to N Receivers yields N child nodes (same serial) → **dedupe by
  serial** in the Core and consume only one input path.
- Config lives **onboard** in the mouse (on-board mode 0x8100) → coherent across
  Channels; one RF Channel active at a time.
- Detection rule: `SUBSYSTEM=="hidraw", KERNELS=="0003:046D:4099*"` (by ancestor,
  Receiver-independent; **not** `by-path`).

## 3. Architecture (ADR-0001 … 0006)

```text
┌────────────────────────── user session ──────────────────────────┐
│  Core (systemd user service, Type=dbus, watchdog, Restart=)      │
│  ┌────────────┐ ┌──────────────┐ ┌────────────┐ ┌─────────────┐  │
│  │ device     │ │ capture      │ │ focus      │ │ activation  │  │
│  │ layer      │ │ (grab+uinput)│ │ (extension)│ │ engine      │  │
│  │ (HID++)    │ │              │ │            │ │ (Profile    │  │
│  │            │ │              │ │            │ │  pushes)    │  │
│  └─────┬──────┘ └──────┬───────┘ └─────┬──────┘ └──────┬──────┘  │
│        │               │               │               │         │
│  hidraw child nodes   evdev/uinput    D-Bus ext.      Config     │
│  (046d)  udev uaccess (046d)          GetFocusedWmClass store    │
├──────────────────────────────────────────────────────────────────┤
│  UI (Tauri, launched on demand) ── session D-Bus ──▶ Core        │
│  tray icon + window; English; 5 tabs                             │
└──────────────────────────────────────────────────────────────────┘
```

- **Core owns all device access**; nothing else touches devices (ADR-0001). IPC =
  session D-Bus (zbus 6); UI is a client; Core claims its bus name before "started".
- **Host capture** (ADR-0002): Core exclusively grabs the keyboard/mouse evdev nodes
  (`EVIOCGRAB`) and re-injects every event via uinput, modifying only mapped ones;
  system keys pass through. Crash safety = kernel releases grabs on process death +
  systemd watchdog. G-keys and Firmware Buttons do **not** go through the grab
  (device-side HID++ paths, §4.3).
- **Focus** (ADR-0003): bundled GNOME Shell extension (D-Bus `GetFocusedWmClass` +
  change signal); **auto-installed & activated at first launch** (one-time Shell
  restart); degradation without it = per-app switching off, everything else works.
- **Profiles** (ADR-0004): bundle; **Core is the source of truth**; Activation is an
  idempotent push run at startup, on app switch, and on hot-plug. Out-of-band device
  changes (e.g. physical DPI button) drift until the next Activation.
- **Rootless** (ADR-0006): one `sudo` at install (`70-hidra.rules`, `uaccess`) +
  `loginctl enable-linger`; missing rights → soft degradation (UI shows the exact
  command), never a crash.

## 4. Device layer

### 4.1 Detection & channels
udev rule tags Logitech child nodes + Receiver control interfaces; Core enumerates
hidraws, reads the HID++ feature set per node (root ping → FEATURE SET), matches known
WPIDs (`407C`, `4099`) / wired USB PIDs (`c33e`, `c095`, `0aba`), dedupes by serial,
resolves the live Channel by pinging. Hot-plug events re-run detection and re-trigger
Activation for the affected device.

### 4.2 Protocol
HID++ 1.0/2.0 over hidraw: report `0x10` short (7 B) / `0x11` long (20 B); pairing via
HID++ 1.0 registers on Receiver control interfaces; features addressed per spec.
Recommended reuse: **`openlogi-hidpp` 0.9.0** (public crate) + `async-hid` 0.5.3
(R1-C). Full per-device feature tables and sources: research branch
`research/r1-protocol-linux-stack` → `docs/research/r1-A-ubs-protocol.md`.

**Per-device v1 surface** (R2):
- **G915**: battery 0x1001 (⚠️ % estimated from mV table), brightness 0x8040, report
  rate 0x8060, hosts 0x1814/0x1815, G-key divert 0x8010 fn 0x20 → notifications 0x1B04
  (4 CIDs) → uinput; **re-push the divert on every re-enumeration** (resets). Standard
  keys: **no HID++ path** → host capture.
- **G502 X Plus**: DPI 0x2201 V2 (⚠️ temporary in on-board mode), report rate 0x8060,
  battery 0x1004, HiRes wheel 0x2121, onboard profiles 0x8100 (read v1 / write v1.1;
  ⚠️ format 3-vs-5 resolved at runtime), **Firmware Buttons only via 0x8110 Button-Spy**:
  fn 0 count / 1 start / 2 stop / 3 get mapping / 4 set mapping; event = u16 BE mask of
  held slots (diff = press/release); **host mode** (0x8100 fn 0x10 = 2) silences
  unmapped buttons; **mapping resets on replug → Core re-pushes it on re-enumeration**.
- **PRO X**: EQ 0x8310 (10-band) + sidetone 0x8300 + battery 0x1F20. **That is the
  ceiling** — no volume/mix/mute/mic in HID++ (Centurion-generation features).

### 4.3 Capture & injection
- Standard keys/buttons: evdev grab + uinput reinjection (ADR-0002). udev rule grants
  the Core access to Logitech **pointer** event nodes only (never the keyboard's
  keystrokes session-wide — pattern from OpenLogi).
- G-keys: device-side (divert → notifications → uinput inject from Core).
- Firmware Buttons: Button-Spy (device-side); **guided discovery** learns the
  slot↔button map on first use and stores it in the Config store (R2 gap: no public
  slot map for 4099).

### 4.4 Focus
Extension (D-Bus) → WM_CLASS of focused window → Binding match (case-insensitive
exact on the class part) → Activation of the bound Profile; no match → Default
Profile. X11-native apps: extension still reports WM_CLASS (XWayland passthrough);
no separate X11 path in v1.

## 5. Domain model & persistence

```text
Profile {
  id, name, is_default: bool
  g915   : G915Config  { brightness, report_rate, gkey_mappings[], key_mappings[], host }
  g502x  : G502XConfig { dpi, report_rate, hires_wheel, mappings[], firmware_map[], spy_host_mode }
  prox   : ProXConfig  { eq[10], sidetone }
  macros : { id → Macro }
}
Binding  { profile_id, app_ids: [WM_CLASS] }
Mapping  { input: Key|Button, action: Key|Click|Macro|None }
Macro    { actions: [ { type: press|release, code, delay_ms } ] }
Config store (global) { schema_version, default_profile, bindings[], extension: {installed, version}, udev_rule: installed }
```

- **Config store**: `~/.config/hidra/` — one JSON per Profile (`profiles/<id>.json`) +
  `config.json` global; atomic writes (tmp+rename); `schema_version` for migrations.
  Macros live in the Profile file.
- **Activation semantics**: idempotent; per-feature best-effort pushes; failure =
  retry next state change + surface in UI history (not fatal).
- **Concurrency**: no device blocking; startup conflict detection (known HID++
  managers) → dismissible UI warning.

## 6. UI (G2 decisions — English)

- **Shape**: permanent **tray icon** (menu: profile list = quick switch, battery, open
  app, quit) + **main window on demand** (tray click / D-Bus activation).
- **Window = 5 tabs**: Profiles · G915 · G502 X · PRO X · System.
  - **Central rule**: device tabs **edit the active Profile**; changes **push
    immediately** (~500 ms debounce, no "apply" button).
  - **Profiles**: list (active highlighted, default marked), create/duplicate/delete;
    per-profile **Apps** section (Binding editor: autocomplete from currently-open
    apps via the extension + manual WM_CLASS; removable chips; no wildcards v1).
  - **G915**: battery, brightness slider, polling, **G-keys table** (G1–G5/M1–M3/MR →
    action), **standard-key remap table** (capture-to-bind), onboard-profiles panel,
    host info.
  - **G502 X**: battery, **DPI slider 400–25600 + presets** (v1 requirement), polling,
    HiRes wheel toggle, **standard-button remap**, **13-button firmware table** (fed by
    guided discovery), onboard-profiles panel.
  - **PRO X**: battery, **10-band EQ + presets** (Flat/Vocal/Bass/Treble/Custom),
    sidetone slider, badge "volume/mix/mic → v1.1 (Linux audio stack)".
  - **System**: badges (udev rule / extension / linger / conflict) each with a **fix**
    button (runs/commands the exact fix), write history, device info (serial, firmware,
    live Channel).
- **Onboarding wizard** (first launch, ~1 min): 1 device detection → 2 udev rule
  (the single sudo) → 3 GNOME extension auto-install (warns: one-time Shell restart) →
  4 linger (default on). The System tab is the permanent, always-available version of
  the same checklist.
- **Error & degradation states**: device offline → greyed tab + "offline" badge,
  profile stays active, re-pushes on return; missing rights → red banner + exact
  command; extension missing → banner in Profiles tab + install button; manager
  conflict → dismissible orange banner; device write failure → non-intrusive toast +
  System history entry. Nothing crashes, nothing is silent.
- **Macro editor v1**: row list (key/click press-release + delay ms),
  add/remove/reorder; per-profile. No text/conditions/loops (v1.1+).
- **Onboard profiles panel v1 (read-only)**: mode (On-Board active/inactive), device
  profile list (name/active), "writable in v1.1" badge; mode is Core-managed (forces
  On-Board for persistence), not user-toggled.
- **Language**: English. No i18n infra in v1 (structured for it).
- **Stack**: Tauri 2.13 (`tray-icon`, `linux-ksni`), `tauri-plugin-single-instance`,
  `tauri-plugin-autostart` (fallback only — autostart of the Core is the systemd unit);
  avoid `tauri-plugin-global-shortcut` (X11-only). R1-C for the full crate table.

## 7. System integration

- `hidra-core.service` (user, `Type=dbus`, `BusName=`, `WatchdogSec=`,
  `Restart=always`, `After=graphical-session.target`); `hidra-ui.service` (`BindsTo=`
  core, launched on demand; needs `WAYLAND_DISPLAY`).
- D-Bus activation file in `~/.local/share/dbus-1/services/` for the UI (standard
  `[D-Bus]` unit pattern — no official Tauri activator plugin; prototype at build).
- `70-hidra.rules` (shipped, installed with the single sudo): `uaccess` on hidraw 046d
  (USB + uhid matchers), uinput (builtin — node always present), Logitech pointer
  event nodes (scoped, only when capture is active). Full text in R1-B §1.4.
- `loginctl enable-linger` (install step; headless = group fallback, R1-B §1.2).
- Extension: shipped artifact, versioned in `config.json`, auto-installed at first
  launch (copy + D-Bus `org.gnome.Shell.Extensions` activate → one Shell restart).
- Packaging: `.deb` (user installs with one sudo) or install script; Rust stable
  1.100.x, Node LTS only if a JS framework is chosen (Vite + Tauri default).

## 8. v1.1+ candidates (explicit list — do not silently pull into v1)

PRO X volume/mix/mute/mic via PipeWire · onboard profile **write** (after flash
validation) · Button-Spy full host-mode persistence polish · HiRes wheel advanced
controls · text injection · per-window binding · wildcards in Bindings · multi-host
management & receiver pairing UI · WPM stats (if documented) · i18n (French) · other
Logitech devices (architecture is extensible: WPID-driven device registry).

## 9. Build roadmap (the map's hand-off; PoC first)

- **P0 — Toolchain & scaffold**: rustup 1.100.x, apt deps (R1-C §6), Cargo workspace
  (`hidra-core`, `hidra-ui`, `hidra-hidpp` reuse, `hidra-ext` GNOME extension), CI.
- **P1 — UBS PoC (the first build ticket)**: read battery + DPI of the G502 X through
  its child node, and **write DPI 850→2400→850** (round-trip) — proves the whole
  device layer's riskiest assumption (async-hid + HID++ framing + permissions).
- **P2 — Detection & channels**: udev rule, enumeration, WPID/serial dedupe, Channel
  resolution, hot-plug (R3 rules).
- **P3 — Config store + Activation engine**: JSON layout, migrations, idempotent
  pushes, failure handling.
- **P4 — Host capture**: grab + uinput reinjection, system-key passthrough,
  crash/watchdog guarantees, Mapping engine + macros (uinput sequences).
- **P5 — Device-side remap**: G-key divert + re-push; Button-Spy + guided discovery UI
  flow; slot map persistence.
- **P6 — Focus**: GNOME extension (build, auto-install, D-Bus), Binding match,
  per-app Activation, degradation mode.
- **P7 — UI**: Tauri app, 5 tabs, tray, onboarding wizard, immediate-push UX,
  error states (G2 §6 spec is the screen-by-screen contract).
- **P8 — Packaging & install**: .deb, udev install, linger, D-Bus activation,
  extension bundling, first-launch flow E2E.
- **P9 — Hardening**: conflict detection, System tab history, crash-loop tests,
  headless test pass.

## 10. Open items for the build phase (validation, not design)

Numbered from the research (see branch docs for context):
1. 2:1 link-switch mechanism (R3) — observe, don't design around it.
2. Hot-write to a Channel that went inactive (timeout vs ack) (R3).
3. Per-feature write surface via PowerPlay (channel proven; individual writes untested) (R3).
4. ⚠️ `c541` not claimed by `hid-logitech-dj` on this machine → G915 wireless path (R3).
5. Button-Spy slot map for `4099` — produced by guided discovery (R2).
6. Button-Spy start required at boot? (divergent sources — default: yes, re-arm) (R2).
7. Onboard profile write on our C33E (validate during v1.1 work) (R2).
8. Onboard profile format 3-vs-5 — resolved at runtime by feature version (R2).
9. EQ V1 (machine) vs V2 (OpenLogi, adds mic noise reduction) — probe (R2).
10. G915 battery = mV table estimate, not a true % (R2).
11. D-Bus-activation Tauri pattern — no official plugin; prototype (R1-C).
12. WebKitGTK 2.52 on Resolute — validate at P0 (R1-C).
13. systemd user + lingering + session bus behavior — validate at P0/P8 (R1-C).
14. Exclusive hidraw open between Core and other clients — test on hardware (R1-C).
15. KWin focus (if ever supported) — out of v1 (GNOME target), noted (R1-B/R1-C).

## 11. References

- **ADRs** (this repo, main): `docs/adr/0001`…`0006` — the why behind every
  architectural choice.
- **Glossary** (this repo, main): `GLOSSARY.md`.
- **Research** (pushed throwaway branches — never merged, permanent reference, read
  via git):
  - `research/r1-protocol-linux-stack` → `docs/research/r1-A-ubs-protocol.md`
    (protocol + per-device coverage), `r1-B-linux-rootless-input.md` (rootless,
    grab/uinput, focus, autostart — incl. deliverable udev text §1.4),
    `r1-C-rust-tauri-foundation.md` (crate table, Tauri 2, apt deps, versions),
    `r2-feature-map.md` (per-device feature map, G Hub reference, v1 prioritization,
    button-spy mechanics, 10 numbered gaps),
    `docs/research/assets/` (solaar show dump, OpenLogi udev rule + agent logs).
  - branch `research/r3-receiver-powerplay-channel` → `docs/research/r3-receiver-powerplay-channel.md`
    (Receiver/PowerPlay channel, WPID addressing, dual pairing, detection rule).
- **Wayfinder map**: issue #2 (decision index). Ticket resolutions #3, #4, #5, #6, #7,
  #8 carry the decision narratives.
