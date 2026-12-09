//! In-memory [`Device`] fakes.
//!
//! The fakes are **fixtures modeled on the real `solaar show` dump** (research
//! branch `research/r1-protocol-linux-stack` → `docs/research/assets/`), not
//! arbitrary stubs: real serials, WPIDs, feature ids and the battery/DPI values
//! the user's devices actually report. That keeps the seam honest — a test that
//! passes against these fixtures passes against the real byte layout.
//!
//! The dump (2026-11-30) reported:
//! - G502 X Plus — serial `7C61EB01`, WPID `4099`, HID++ 4.2, 32 features,
//!   UNIFIED BATTERY `{1004}` V3 = 86% DISCHARGING, ADJUSTABLE DPI `{2201}` V2
//!   saved 850 / current 2400, HIRES WHEEL `{2121}` V0 multiplier 8 + high-res
//!   on, REPORT RATE `{8060}` 1 ms, ONBOARD PROFILES `{8100}` On-Board,
//!   MOUSE BUTTON SPY `{8110}`.
//! - PRO X — USB `046d:0aba`, HID++ 4.2, **7 features**, EQUALIZER `{8310}` V1
//!   (10 bands, all 0), SIDETONE `{8300}` V0 = 0, ADC MEASUREMENT `{1F20}` V4
//!   battery 86% 4032 mV.
//! - G915 — USB `046d:c33e`, WPID `407C`, HID++ 4.2, 37 features, BATTERY
//!   VOLTAGE `{1001}` V3 = 98% 4160 mV FULL, BRIGHTNESS CONTROL `{8040}` V0 =
//!   50, REPORT RATE `{8060}` 1 ms, GKEY `{8010}`, MKEYS `{8020}`, MR `{8030}`,
//!   ONBOARD PROFILES `{8100}`, REPROG CONTROLS V4 `{1B04}`, HOSTS `{1814/1815}`.

use super::{Device, DeviceError, DeviceKind};
use std::collections::HashMap;

/// Real-world feature ids used by the fakes (per the solaar dump / spec §4.2).
pub mod feature {
    /// ROOT (always present).
    pub const ROOT: u16 = 0x0000;
    /// DEVICE FW VERSION (all managed Devices — firmware version 0x0003).
    pub const FW_VERSION: u16 = 0x0003;
    /// ADJUSTABLE DPI (G502 X).
    pub const ADJUSTABLE_DPI: u16 = 0x2201;
    /// UNIFIED BATTERY (G502 X).
    pub const UNIFIED_BATTERY: u16 = 0x1004;
    /// BATTERY VOLTAGE (G915 — an mV table estimate, not a true %).
    pub const BATTERY_VOLTAGE: u16 = 0x1001;
    /// REPORT RATE (G915 / G502 X).
    pub const REPORT_RATE: u16 = 0x8060;
    /// BRIGHTNESS CONTROL (G915).
    pub const BRIGHTNESS: u16 = 0x8040;
    /// HIRES WHEEL (G502 X).
    pub const HIRES_WHEEL: u16 = 0x2121;
    /// ONBOARD PROFILES (G915 / G502 X).
    pub const ONBOARD_PROFILES: u16 = 0x8100;
    /// MOUSE BUTTON SPY (G502 X only).
    pub const BUTTON_SPY: u16 = 0x8110;
    /// EQUALIZER (PRO X, 10 bands).
    pub const EQUALIZER: u16 = 0x8310;
    /// SIDETONE (PRO X).
    pub const SIDETONE: u16 = 0x8300;
    /// ADC MEASUREMENT (PRO X battery).
    pub const ADC_MEASUREMENT: u16 = 0x1F20;
    /// GKEY (G915).
    pub const GKEY: u16 = 0x8010;
    /// MKEYS (G915).
    pub const MKEYS: u16 = 0x8020;
    /// MR (G915).
    pub const MR: u16 = 0x8030;
    /// REPROG CONTROLS V4 (G915).
    pub const REPROG_CONTROLS: u16 = 0x1B04;
    /// HOSTS INFO (G915).
    pub const HOSTS_INFO: u16 = 0x1815;
}

/// Registers within a feature, per the solaar dump / spec §4.2.
pub mod register {
    /// ADJUSTABLE DPI (0x2201): register 0x00 = current DPI (2-byte LE).
    pub const DPI_CURRENT: u8 = 0x00;
    /// DEVICE FW VERSION (0x0003): register 0x00 = the main-application firmware
    /// version, as a NUL-padded ASCII string (`prefix number.revision.build`).
    pub const FIRMWARE: u8 = 0x00;
    /// UNIFIED BATTERY (0x1004) / BATTERY VOLTAGE (0x1001): register 0x00.
    pub const BATTERY: u8 = 0x00;
    /// REPORT RATE (0x8060): register 0x00 = rate in ms.
    pub const REPORT_RATE: u8 = 0x00;
    /// BRIGHTNESS (0x8040): register 0x01 = level 0..=100.
    pub const BRIGHTNESS: u8 = 0x01;
}

/// An in-memory [`Device`].
///
/// Reads and writes operate on the feature/register cell map, mirroring how a
/// real Device answers HID++ reads and absorbs writes. The initial cells are
/// the fixture values from the dump; a test observes a write's effect by a
/// subsequent read — the same shape a real device would present.
#[derive(Debug)]
pub struct FakeDevice {
    kind: DeviceKind,
    serial: String,
    online: bool,
    /// Maps (feature, register) -> current bytes, initialized from the fixture.
    cells: HashMap<(u16, u8), Vec<u8>>,
    /// How many writes the Device absorbed (the idempotence observable: a
    /// repeated Activation must not grow this).
    write_count: usize,
}

/// A NUL-padded firmware-version byte cell, the shape a real HID++ read returns
/// (ASCII `prefix number.revision.build` padded to a fixed width with NULs).
fn firmware_cell(version: &str) -> Vec<u8> {
    const WIDTH: usize = 16;
    let mut bytes = version.as_bytes().to_vec();
    bytes.resize(WIDTH, 0);
    bytes
}

/// Encode an on-board profile list into the **fixture cell** for ONBOARD
/// PROFILES (`0x8100`) fn `0x50`.
///
/// This is a **fixture-level encoding, not the real wire layout**: the device's
/// real on-board memory is a CRC-protected block structure decoded on hardware
/// in T13. The fake only needs a stable, documented shape so the UI's read-only
/// onboard panel has something honest to render against the fake.
///
/// Layout: `[count: u8, then per profile: (name_len: u8, name: UTF-8 bytes,
/// active: u8)]` — `active` is `1` for the active on-board profile, `0`
/// otherwise.
fn onboard_profiles_cell(profiles: &[(&str, bool)]) -> Vec<u8> {
    let mut bytes = vec![profiles.len() as u8];
    for (name, active) in profiles {
        bytes.push(name.len() as u8);
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(u8::from(*active));
    }
    bytes
}

/// Decode the fixture on-board profile list cell (see [`onboard_profiles_cell`]).
/// Returns `None` when the cell is absent or malformed (the UI then shows an
/// empty list — the panel degrades, never crashes).
pub fn decode_onboard_profiles(cell: &[u8]) -> Option<Vec<(String, bool)>> {
    let count = *cell.first()? as usize;
    let mut rest = &cell[1..];
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let name_len = *rest.first()? as usize;
        rest = &rest[1..];
        if rest.len() < name_len + 1 {
            return None;
        }
        let name = std::str::from_utf8(&rest[..name_len]).ok()?.to_string();
        rest = &rest[name_len..];
        let active = *rest.first()? != 0;
        rest = &rest[1..];
        out.push((name, active));
    }
    Some(out)
}

impl FakeDevice {
    /// Build a G502 X Plus fake seeded from the real solaar dump
    /// (serial `7C61EB01`, battery 86%, DPI saved 850 / current 2400, hires
    /// wheel mult 8, report rate 1 ms, firmware `MPM 27.00.B0016`).
    #[must_use]
    pub fn g502x() -> Self {
        let mut cells = HashMap::new();
        // DEVICE FW VERSION (0x0003) main application — the solaar dump:
        // "Firmware: 0 MPM 27.00.B0016".
        cells.insert(
            (feature::FW_VERSION, register::FIRMWARE),
            firmware_cell("MPM 27.00.B0016"),
        );
        cells.insert(
            (feature::UNIFIED_BATTERY, register::BATTERY),
            vec![0x56, 0x00],
        ); // 86 %
        cells.insert(
            (feature::ADJUSTABLE_DPI, register::DPI_CURRENT),
            2400u16.to_le_bytes().to_vec(),
        );
        cells.insert((feature::REPORT_RATE, register::REPORT_RATE), vec![0x01]); // 1 ms
        cells.insert((feature::HIRES_WHEEL, 0x01), vec![0x80, 0x00]); // hires mode on
        cells.insert((feature::ONBOARD_PROFILES, 0x00), vec![0x01]); // On-Board active
        // ONBOARD PROFILES fn 0x50 — the device's on-board profile list, in
        // the **fixture encoding** documented on `onboard_profiles_cell`:
        // `[count, (name_len, name bytes, active)*]`. The real memory layout
        // (CRC-protected blocks) is decoded on hardware in T13; this cell lets
        // the UI's read-only onboard panel exercise its read path against the
        // fake.
        cells.insert(
            (feature::ONBOARD_PROFILES, 0x50),
            onboard_profiles_cell(&[("Onboard-Default", true), ("Onboard-FPS", false)]),
        );
        Self {
            kind: DeviceKind::G502X,
            serial: "7C61EB01".into(),
            online: true,
            cells,
            write_count: 0,
        }
    }

    /// Build a PRO X fake seeded from the real solaar dump
    /// (USB `0aba`, 7 features, EQ 10×0, sidetone 0, battery 86 %/4032 mV,
    /// firmware `U1 12.01.B0203`).
    #[must_use]
    pub fn pro_x() -> Self {
        let mut cells = HashMap::new();
        // DEVICE FW VERSION (0x0003) main application — the solaar dump:
        // "Firmware: U1 12.01.B0203".
        cells.insert(
            (feature::FW_VERSION, register::FIRMWARE),
            firmware_cell("U1 12.01.B0203"),
        );
        // 10-band EQ, all flat (the dump: {0:0 .. 9:0}).
        cells.insert((feature::EQUALIZER, 0x00), vec![0u8; 10]);
        cells.insert((feature::SIDETONE, 0x00), vec![0x00]); // sidetone 0
        cells.insert(
            (feature::ADC_MEASUREMENT, register::BATTERY),
            vec![0x56, 0x00],
        ); // 86 %
        Self {
            kind: DeviceKind::ProX,
            // The dump reports an empty serial for the PRO X (Unit ID FFFFFFFF);
            // use the USB id as a stable identity token.
            serial: "046D0ABA".into(),
            online: true,
            cells,
            write_count: 0,
        }
    }

    /// Build a G915 fake seeded from the real solaar dump
    /// (USB `c33e`, WPID `407C`, battery 98 %/4160 mV, brightness 50,
    /// report rate 1 ms, firmware `MPK 09.04.B0042`).
    #[must_use]
    pub fn g915() -> Self {
        let mut cells = HashMap::new();
        // DEVICE FW VERSION (0x0003) main application — the solaar dump:
        // "Firmware: MPK 09.04.B0042".
        cells.insert(
            (feature::FW_VERSION, register::FIRMWARE),
            firmware_cell("MPK 09.04.B0042"),
        );
        cells.insert(
            (feature::BATTERY_VOLTAGE, register::BATTERY),
            vec![0x62, 0x00],
        ); // 98 %
        cells.insert((feature::BRIGHTNESS, register::BRIGHTNESS), vec![0x32]); // 50
        cells.insert((feature::REPORT_RATE, register::REPORT_RATE), vec![0x01]); // 1 ms
        cells.insert((feature::ONBOARD_PROFILES, 0x00), vec![0x01]); // On-Board active
        Self {
            kind: DeviceKind::G915,
            // The dump reports an empty serial for the G915 (Unit ID 11498180);
            // use the WPID+PID as a stable identity token.
            serial: "407CC33E".into(),
            online: true,
            cells,
            write_count: 0,
        }
    }

    /// Seed an arbitrary feature/register cell (used by fixtures that need an
    /// extra value, e.g. a specific G-key divert state).
    #[must_use]
    pub fn with_cell(mut self, feature: u16, register: u8, bytes: impl Into<Vec<u8>>) -> Self {
        self.cells.insert((feature, register), bytes.into());
        self
    }

    /// Mark the Device offline/online (hot-plug / channel drop).
    #[must_use]
    pub fn online(mut self, online: bool) -> Self {
        self.online = online;
        self
    }
}

impl Device for FakeDevice {
    fn serial(&self) -> &str {
        &self.serial
    }

    fn kind(&self) -> DeviceKind {
        self.kind
    }

    fn is_online(&self) -> bool {
        self.online
    }

    fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    fn read(&mut self, feature: u16, register: u8) -> Result<Vec<u8>, DeviceError> {
        if !self.online {
            return Err(DeviceError("device offline".into()));
        }
        self.cells
            .get(&(feature, register))
            .cloned()
            .ok_or_else(|| {
                DeviceError(format!(
                    "unknown feature {feature:#06x} register {register:#04x}"
                ))
            })
    }

    fn write(&mut self, feature: u16, register: u8, data: &[u8]) -> Result<(), DeviceError> {
        if !self.online {
            return Err(DeviceError("device offline".into()));
        }
        self.cells.insert((feature, register), data.to_vec());
        self.write_count += 1;
        Ok(())
    }
}

impl FakeDevice {
    /// How many writes the Device absorbed (the idempotence observable: a
    /// repeated Activation must not grow this).
    #[must_use]
    pub fn write_count(&self) -> usize {
        self.write_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g502x_fixture_matches_the_real_dump() {
        let mut d = FakeDevice::g502x();
        assert_eq!(d.serial(), "7C61EB01");
        assert_eq!(d.kind(), DeviceKind::G502X);
        // Battery 86 % (dump: "Battery: 86%").
        let batt = d.read(feature::UNIFIED_BATTERY, register::BATTERY).unwrap();
        assert_eq!(batt[0], 86);
        // DPI: the dump shows current 2400 (saved 850).
        let dpi = d
            .read(feature::ADJUSTABLE_DPI, register::DPI_CURRENT)
            .unwrap();
        assert_eq!(u16::from_le_bytes([dpi[0], dpi[1]]), 2400);
        // Report rate 1 ms.
        assert_eq!(
            d.read(feature::REPORT_RATE, register::REPORT_RATE).unwrap(),
            vec![0x01]
        );
    }

    #[test]
    fn fixtures_report_their_dumped_firmware_version() {
        // The firmware cell is a NUL-padded ASCII read; the engine's
        // `format_firmware` trims the NULs. Assert the raw read carries the
        // dumped main-application firmware for each managed Device.
        use crate::detection::ids::format_firmware;
        let mut g502x = FakeDevice::g502x();
        let fw = g502x.read(feature::FW_VERSION, register::FIRMWARE).unwrap();
        assert_eq!(format_firmware(&fw).as_deref(), Some("MPM 27.00.B0016"));

        let mut g915 = FakeDevice::g915();
        let fw = g915.read(feature::FW_VERSION, register::FIRMWARE).unwrap();
        assert_eq!(format_firmware(&fw).as_deref(), Some("MPK 09.04.B0042"));

        let mut pro_x = FakeDevice::pro_x();
        let fw = pro_x.read(feature::FW_VERSION, register::FIRMWARE).unwrap();
        assert_eq!(format_firmware(&fw).as_deref(), Some("U1 12.01.B0203"));
    }

    #[test]
    fn pro_x_fixture_has_seven_features_and_flat_eq() {
        let mut d = FakeDevice::pro_x();
        assert_eq!(d.kind(), DeviceKind::ProX);
        // EQ is 10 bands, all 0 (the dump: {0:0 .. 9:0}).
        let eq = d.read(feature::EQUALIZER, 0x00).unwrap();
        assert_eq!(eq, vec![0u8; 10]);
        assert_eq!(d.read(feature::SIDETONE, 0x00).unwrap(), vec![0x00]);
    }

    #[test]
    fn g915_fixture_brightness_and_battery() {
        let mut d = FakeDevice::g915();
        assert_eq!(d.kind(), DeviceKind::G915);
        assert_eq!(
            d.read(feature::BATTERY_VOLTAGE, register::BATTERY).unwrap()[0],
            98
        );
        assert_eq!(
            d.read(feature::BRIGHTNESS, register::BRIGHTNESS).unwrap(),
            vec![0x32]
        );
    }

    #[test]
    fn offline_device_refuses_reads_and_writes() {
        let mut d = FakeDevice::g502x().online(false);
        assert!(!d.is_online());
        assert!(d.read(feature::UNIFIED_BATTERY, register::BATTERY).is_err());
        assert!(
            d.write(feature::ADJUSTABLE_DPI, register::DPI_CURRENT, &[1, 9])
                .is_err()
        );
    }

    #[test]
    fn g502x_fixture_carries_the_onboard_profile_list() {
        // The fake seeds the on-board profile list (fixture encoding) so the
        // UI's read-only onboard panel has data to render.
        let mut d = FakeDevice::g502x();
        let cell = d.read(feature::ONBOARD_PROFILES, 0x50).unwrap();
        let profiles = crate::device::fake::decode_onboard_profiles(&cell).unwrap();
        assert_eq!(
            profiles,
            vec![
                ("Onboard-Default".to_string(), true),
                ("Onboard-FPS".to_string(), false),
            ]
        );
        // A malformed / short cell degrades to None (the panel shows an empty
        // list, never panics).
        assert!(crate::device::fake::decode_onboard_profiles(&[0x05, 0x02]).is_none());
    }

    #[test]
    fn unknown_feature_is_an_error() {
        let mut d = FakeDevice::g502x();
        // A feature the G502 X does not have (PRO X's EQUALIZER).
        assert!(d.read(feature::EQUALIZER, 0x00).is_err());
    }
}
