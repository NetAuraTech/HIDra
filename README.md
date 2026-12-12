# HIDra

A Linux port of **Logitech G Hub** (NetAuraTech). HIDra is a **headless Core
daemon** that drives three Logitech devices over the HID++ protocol plus
host-side input capture, and a **Tauri UI** launched on demand. It is
rootless: no setuid, no groups at runtime.

```text
G915 (keyboard) · G502 X Plus (mouse) · PRO X (headset)
```

> **Status: T1 · T2 PoC · T3 Detection engine done** (spec #11). The workspace,
> CI, and the Core's test seams + Config store are green in CI (T1, #12). The
> **T2 UBS PoC** (#13) added `hidra devices` / `hidra set-dpi` — the real-device
> read + DPI write→read round-trip. **T3** (#14) promoted the PoC's pure
> decisions into the **Detection & Channel engine** (`hidra-core::detection`):
> it resolves each Device's live Channel by pinging, dedupes by serial, reads
> firmware + battery, reacts to hot-plug (re-Activation hook for T4), and
> detects competing HID++ managers. The engine's core is unit-tested against
> in-memory `Device` fakes in CI; the real transport is proven on the host
> (the hardware gate). See `docs/spec/hidra-spec.md` for the full design and
> `docs/adr/` for the decisions; `CONTRIBUTING.md` for the host run sequence.

## The architecture in one line

The **Core** owns *all* device access (HID++ I/O, host input capture/reinject,
focus, Profile Activation) and runs as a **systemd user service**; the **UI**
is a pure D-Bus client. Everything the Core talks to sits behind one of three
**test seams**, so the whole thing runs against in-memory fakes in plain CI —
no hardware, no root. See `GLOSSARY.md` for the vocabulary (Core, UI, Profile,
Binding, Mapping, Macro, Device, Channel, Activation, Config store).

## Layout

| Crate | What it is |
|---|---|
| `crates/hidra-core` | The Core daemon: the three test seams (`Device`, `InputChannel`, `FocusProvider`), the **Config store**, the minimal D-Bus API, the watchdog, and the `hidra-core` binary. |
| `crates/hidra-hidpp` | **Thin** HID++ transport: bridges `async-hid` (hidraw) onto `openlogi-hidpp`'s `RawHidChannel`. Reuses the public crate for all framing — does **not** reimplement HID++. |
| `crates/hidra-ext` | The bundled GNOME Shell extension's D-Bus focus contract (`GetFocusedWmClass` + change signal). |
| `crates/hidra-ui` | The Tauri UI (placeholder) — pins the **client-side** proxy for the Core's D-Bus API so it can't drift. |
| `packaging/systemd/hidra-core.service` | The `Type=dbus` / `WatchdogSec` / `Restart=always` user unit. |
| `packaging/udev/70-hidra.rules` | The single-`sudo` rootless access rule. |

## Prerequisites

- **Rust** stable (spec §7 targets 1.100.x; `rust-toolchain.toml` tracks
  `stable`).
- `dbus-daemon` for the D-Bus integration test (`sudo apt-get install dbus` on
  Ubuntu/Debian). Without it the test skips.
- No C toolchain dependencies for the Core (it is pure Rust).

## Install (one sudo)

The `.deb` package installs the Core, the UI, the single-sudo udev rule, the systemd user unit, and the D-Bus activation file:

```sh
# Build the .deb (requires cargo-deb):
cargo install cargo-deb
cargo deb -p hidra-app

# Install (one sudo — the udev rule is the only privileged step):
sudo dpkg -i target/debian/hidra_0.1.0-1_amd64.deb

# The Core auto-starts at login (systemd user service + linger).
# Launch the UI on demand:
hidra-app
```

After install, the **onboarding wizard** (first launch of `hidra-app`) walks through the four checklist items (udev rule ✅, extension auto-install, linger ✅, conflict detection). The **System tab** (permanent) reports the same four states with one-click fixes.

**Uninstall** is clean: `sudo dpkg -r hidra` removes the binaries, units, udev rule, and D-Bus file; your config (`~/.config/hidra/`) and the installed GNOME extension survive.

## Run the tests

```sh
cargo build --workspace
cargo test --workspace                 # unit + the D-Bus integration test
cargo clippy --workspace --all-targets -- -D warnings
```

All tests are hardware-free: the seam fakes (`FakeDevice`, `MemoryInputChannel`,
`MemoryFocusProvider`) are fixtures modeled on the real `solaar show` dump, and
the D-Bus test runs the real server + real `hidra-ui` proxy over a **private
`dbus-daemon`**.

## Run the Core

The Core serves its D-Bus API on the session bus and claims the name
`net.netauratech.hidra1`:

```sh
# Serve (a real systemd session bus is needed for the default run):
cargo run -p hidra-core                    # == `hidra-core run`

# In another shell, query it:
cargo run -p hidra-core -- client list-profiles
cargo run -p hidra-core -- client active-profile
```

### The Detection & Channel engine (real hardware — the device-layer gate)

`hidra devices`, `hidra set-dpi <n>` and `hidra managers` are the T3 Detection
& Channel engine (built from the T2 PoC, #13): they enumerate the Logitech
Devices, resolve each one's live Channel (the G502 X is paired to two
Receivers — PowerPlay `c53a` **and** dongle `c547` — and the engine dedupes by
serial, keeping the Channel whose ping answers), read the firmware version
(`DEVICE FW VERSION 0x0003`) and battery, do a full DPI write→read round-trip,
and report the competing HID++ managers (Solaar, Piper) that are running.
**CI never runs them** (no hidraw in a container) — the detection core is
unit-tested against in-memory `Device` fakes, and the real transport is proven
on the host. See [CONTRIBUTING.md](CONTRIBUTING.md) for the full command
sequence and the expected `devices` / `set-dpi` / `managers` output.

- `HIDRA_CONFIG_ROOT=/path` points the Config store somewhere other than
  `~/.config/hidra` (useful for a scratch run).
- `DBUS_ADDRESS=…` targets a non-default bus address (the CI smoke / a private
  bus).

### As a systemd user service

The `.deb` package (above) installs the unit system-wide at `/usr/lib/systemd/user/hidra-core.service` and enables it for the installing user. For a manual install (no `.deb`):

```sh
# One-time install (see CONTRIBUTING for the full path):
sudo install -Dm 0644 packaging/systemd/hidra-core.service \
    /usr/lib/systemd/user/hidra-core.service
systemctl --user daemon-reload
systemctl --user enable --now hidra-core
loginctl enable-linger            # keep it alive headless (ADR-0006)
```

The unit is `Type=dbus`: it is "started" only once the Core owns
`net.netauratech.hidra1`. `WatchdogSec=20` + the Core's `WATCHDOG=1` pings keep
it honest; `Restart=always` covers crashes (the kernel releases evdev grabs and
closes hidraw fds on death — ADR-0001).

## The three test seams

The single most important part of T1 — the seam every later ticket tests
against. Tests observe **external behavior** (Device reads/writes, uinput
reinject, the active Profile, D-Bus returns), never internals.

| Seam | Trait | Fake | What a test observes |
|---|---|---|---|
| Device | `hidra_core::device::Device` | `FakeDevice` (G502 X / PRO X / G915 fixtures from the real dump) | a feature read, and a write's effect on a subsequent read |
| Host input | `hidra_core::input::InputChannel` | `MemoryInputChannel` | exactly which events the Core reinjects via uinput |
| Focus | `hidra_core::focus::FocusProvider` | `MemoryFocusProvider` | the focused app id + the change signal |

## The Config store

`~/.config/hidra/` — one JSON file per Profile (`profiles/<id>.json`) plus a
global `config.json`. Writes are **atomic** (temp file + `rename`), every file
carries a `schema_version`, and the store round-trips in unit tests. Types
(`Profile`, `G915Config`, `G502XConfig`, `ProXConfig`, `Binding`, `Mapping`,
`Macro`) follow spec §5.

## See also

- [`docs/spec/hidra-spec.md`](docs/spec/hidra-spec.md) — the full specification.
- [`docs/adr/`](docs/adr/) — the architectural decisions.
- [`GLOSSARY.md`](GLOSSARY.md) — the project vocabulary.
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — how to build, test, and extend.

---

Repository for the HIDra project (NetAuraTech). See
[AGENTS.md](./AGENTS.md) for agent and engineering-skill conventions.
