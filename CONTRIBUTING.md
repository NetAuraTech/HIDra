# Contributing to HIDra

This file tells a fresh agent or human how to **build, test, and extend** HIDra
from a clean checkout. For the architecture read [`docs/spec/hidra-spec.md`](docs/spec/hidra-spec.md)
and [`docs/adr/`](docs/adr/); for the vocabulary read [`GLOSSARY.md`](GLOSSARY.md).

## Toolchain

- **Rust stable** — `rust-toolchain.toml` pins `channel = "stable"` (spec §7
  targets 1.100.x). `rustup` auto-installs it on first `cargo` run.
- **`dbus-daemon`** — needed only by the D-Bus integration test (it runs a
  private bus and skips cleanly without it): `sudo apt-get install dbus`.
- **No C dependencies for the Core.** `async-hid`, `openlogi-hidpp`, `zbus` and
  `evdev` are pure Rust, so there is nothing to build beyond Rust itself. (The
  Tauri UI, once implemented, will add the system deps listed in the CI file.)

## The verification gate

These are the three commands that must be green (CI runs exactly these, plus
`--all-targets` on clippy):

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace -- -D warnings
```

Run `cargo clippy --workspace --all-targets -- -D warnings` locally to also
lint tests/examples (the ticket's command is the `--workspace` form; both must
pass).

## Layout quick reference

- `crates/hidra-core` — the Core. `src/` has the three test seams
  (`device/`, `input/`, `focus/`), the Config store (`config/`), the D-Bus API
  (`db.rs`), the watchdog (`watchdog.rs`), and the `hidra-core` binary
  (`main.rs`).
- `crates/hidra-hidpp` — the thin `async-hid` → `openlogi-hidpp` `RawHidChannel`
  adapter. **Do not reimplement HID++ framing here**; that crate is reused.
- `crates/hidra-ext` — the GNOME extension's focus D-Bus contract.
- `crates/hidra-ui` — the UI's D-Bus client proxy (pins the contract).
- `packaging/` — the systemd unit, the udev rule, the D-Bus activation file,
  the `.deb` maintainer scripts (`debian/`), and the package validator
  (`validate-deb.sh`). The `.deb` config lives in `crates/hidra-app/Cargo.toml`
  (`[package.metadata.deb]`); build it with `cargo deb -p hidra-app`.

## Writing tests

Tests observe **external behavior at the seams** — never internals. The seams
and their fakes:

| Seam | Trait (`hidra-core`) | Fake |
|---|---|---|
| Device | `device::Device` | `device::fake::FakeDevice` |
| Host input | `input::InputChannel` | `input::MemoryInputChannel` |
| Focus | `focus::FocusProvider` | `focus::MemoryFocusProvider` |

Conventions:

- **Fixtures are honest.** The `FakeDevice` fixtures are seeded from the real
  `solaar show` dump (research branch `research/r1-protocol-linux-stack` →
  `docs/research/assets/`): real serials (`7C61EB01`), feature ids
  (`0x1004`, `0x2201`, `0x8110`), battery/DPI values. When you add a fixture,
  keep it faithful to the dump.
- **Assert the observable.** A Device test asserts a read (and, after a write,
  the new read). An input test asserts the exact reinjected event sequence. A
  focus test asserts the id + the signal. A D-Bus test asserts the returned
  value.
- **Config store** tests cover the JSON round-trip, the atomic write (no stray
  `.tmp`, valid target), and the `schema_version` gate.
- The **D-Bus integration test** (`crates/hidra-core/tests/dbus_integration.rs`)
  runs the real server (`db::serve`, which claims the bus name — the
  `Type=dbus` contract) and the real `hidra-ui` proxy over a private
  `dbus-daemon`. It is the authoritative wire round-trip proof.

## Extending the Core

- **New device feature / read**: add it behind `device::Device` (or the
  feature layer that wraps it); drive it from the Activation engine (P3) or the
  UI via the D-Bus API. Tests go through the `Device` seam.
- **New D-Bus method**: add it to the **server** in `hidra-core/src/db.rs`
  (`#[interface]`) *and* the **client** in `hidra-ui/src/lib.rs` (`#[proxy]`),
  keeping the name/path/method identical. The in-process and integration tests
  then exercise it.
- **New Config type**: add it in `config/mod.rs` with `serde` derives, wire it
  into `Profile`/`GlobalConfig`, and add a round-trip test in `config/store.rs`.
  Bump `SCHEMA_VERSION` only on a breaking layout change.

## Running locally against a scratch config

```sh
HIDRA_CONFIG_ROOT=/tmp/hidra-scratch cargo run -p hidra-core
# (separate shell)
HIDRA_CONFIG_ROOT=/tmp/hidra-scratch cargo run -p hidra-core -- client list-profiles
```

## One-time system setup (real hardware, not CI)

The packaged install path (ticket #23) is a single sudo — the `.deb` carries
the udev rule, the systemd user unit, and the D-Bus activation file:

```sh
cargo install cargo-deb --locked
cargo deb -p hidra-app
sudo dpkg -i target/debian/hidra_*.deb
```

The postinst enables + starts the Core's user unit for the installing user and
reloads udev; the Core enables linger itself at first launch (ADR-0006). The
onboarding wizard (first `hidra-app` launch) then walks the checklist: udev
rule ✅ (the package installed it), extension (auto-installed by the Core),
linger ✅, conflict detection.

**Manual fallback** (no `.deb` — the same steps the package's scripts run):

```sh
# The single sudo — the udev rule:
sudo install -Dm 0644 packaging/udev/70-hidra.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger

# The Core's user unit (system-wide path — the .deb's placement):
sudo install -Dm 0644 packaging/systemd/hidra-core.service \
    /usr/lib/systemd/user/hidra-core.service
systemctl --user daemon-reload
systemctl --user enable --now hidra-core
loginctl enable-linger
```

## The Detection & Channel engine — the hardware gate (real machine, not CI)

The T3 Detection & Channel engine (ticket #14, promoted from the T2 PoC #13)
is the device-layer gate: against the **real** G502 X Plus it enumerates the
Devices, resolves each one's live Channel by pinging, dedupes by serial, reads
the firmware version + battery, and does a full DPI write→read round-trip;
`hidra managers` reports the competing HID++ managers running. **CI never runs
them** (a container has no hidraw); the engine's *decisions* — WPID/PID
recognition, Receiver resolution, serial dedupe, the live-Channel race, DPI
range, the re-Activation diff — are unit-tested in `hidra-core::detection`
against in-memory `Device` fakes, so a logic regression is caught before the
hardware gate. The real transport path (`hidra-hidpp` → `openlogi-hidpp`) is
exercised only here, on the host, once the udev rule from the section above is
installed.

```sh
cargo run -p hidra-core -- devices        # enumerate + firmware + battery + live channel
cargo run -p hidra-core -- set-dpi 2400   # write DPI, read it back
cargo run -p hidra-core -- set-dpi 850    # round-trip back down
cargo run -p hidra-core -- managers       # competing HID++ managers (Solaar / Piper)
```

**Expected `hidra devices` output** (mouse on the PowerPlay pad). The G502 X is
paired to **two** Receivers — its dongle `c547` **and** the PowerPlay `c53a` —
so it appears as **two child nodes with the same serial**; the engine dedupes
by serial and keeps the **live** Channel (the one whose ping answers). With
the mouse on the pad the live Receiver is the PowerPlay:

```text
G502 X   HID++ 4.2
  serial   : 7C61EB01
  wpid/pid : 0x4099
  firmware : MPM 27.00.B0016
  channel  : PowerPlay (c53a) · slot 1 (hidraw15)
  battery  : UNIFIED BATTERY 0x1004: 86%  (raw: level=0x04 status=0x00) — good/discharging
PRO X    HID++ 4.2
  serial   : 046D0ABA
  wpid/pid : 0x0aba
  firmware : U1 12.01.B0203
  channel  : wired (direct)
  battery  : ADC MEASUREMENT 0x1F20: 4032 mV
```

(The G502 X's battery value is printed **as-is** from the UNIFIED BATTERY
`0x1004` feature — the charge percent, level byte and status byte it reports —
not an invented percentage. If the mouse were on its dongle instead, the
`channel` line would read `dongle (c547) · slot 1`.)

**The round-trip proof** — `set-dpi` writes the value on the live G502 X
Channel (feature `0x2201`, V2 — the X/Y sensitivity register) and re-reads it;
the value must come back unchanged. `850 → 2400 → 850` is the proof:

```text
$ cargo run -p hidra-core -- set-dpi 2400
wrote    : 2400
read back: 2400
round-trip OK (2400 -> 2400)
$ cargo run -p hidra-core -- set-dpi 850
wrote    : 850
read back: 850
round-trip OK (850 -> 850)
```

If the round-trip does **not** pass, that is the gate failing — stop and report
(do not proceed to T3+). DPI is validated to the G502 X's supported span
`400..=25600`; a value outside it is rejected before anything is written.
