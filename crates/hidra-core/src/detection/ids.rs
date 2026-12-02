//! Pure, hardware-free decision logic for the Detection & Channel engine —
//! everything that does **not** open a real hidraw node lives here so it is
//! unit-testable in plain CI.
//!
//! The transport layer ([`super::transport`]) — enumeration over real hidraw
//! nodes, pinging, and the reads of firmware/battery — is async and
//! hardware-only, and is deliberately **not** exercised in CI (no hidraw in a
//! container). What *is* exercised in CI is this module: the recognition,
//! addressing, serial-dedupe, DPI-validation, and value-formatting decisions
//! the engine makes, so a logic regression is caught before the hardware gate.
//!
//! Promoted from the T2 UBS PoC (`poc/ids`); the PoC's transport half became
//! [`super::transport`]. Facts are sourced from the research branches
//! `research/r1-protocol-linux-stack` (r1-A) and
//! `research/r3-receiver-powerplay-channel` (r3); the GLOSSARY.md vocabulary
//! (Device, Receiver, Channel, WPID) is used throughout.

use crate::device::DeviceKind;

/// The USB vendor id for Logitech.
pub const LOGITECH_VID: u16 = 0x046d;

/// A directly-connected (wired) device — and a Receiver's own control node — is
/// addressed at HID++ device index `0xFF` (the "receiver index"). A Device
/// paired to a Receiver is instead addressed at its **slot** (1..=7) on its
/// child node, which the `hid-logitech-dj` kernel driver rewrites into byte 1 of
/// every frame (r3 §2.3). The channel matches a response on `(device_index,
/// feature, function)`, so the request's `device_index` must equal what the
/// reply carries: the slot for a child node, `0xFF` for a wired device.
pub const DIRECT_DEVICE_INDEX: u8 = 0xff;

/// The G502 X, recognized by its WPID (the `pid` its wireless **child node**
/// reports) `0x4099` or its wired USB PID `0xc095`.
pub const G502X_PIDS: &[u16] = &[0x4099, 0xc095];

/// The G915, recognized by its wired USB PID `0xc33e` or its WPID `0x407c`
/// (the wireless child node, should the keyboard be used over the dongle).
pub const G915_PIDS: &[u16] = &[0xc33e, 0x407c];

/// The PRO X, recognized by its wired USB PID `0x0aba`.
pub const PROX_PIDS: &[u16] = &[0x0aba];

/// Recognize a Device by the product/WPID id its hidraw node reports.
///
/// A paired device's child node reports the **WPID** as its product id; a
/// wired device reports its **USB PID**. The same Device can therefore appear
/// under two ids (e.g. the G502 X as `0x4099` on its Receiver and `0xc095`
/// wired), and both must map to the same [`DeviceKind`].
#[must_use]
pub fn kind_for_id(id: u16) -> Option<DeviceKind> {
    if G502X_PIDS.contains(&id) {
        Some(DeviceKind::G502X)
    } else if G915_PIDS.contains(&id) {
        Some(DeviceKind::G915)
    } else if PROX_PIDS.contains(&id) {
        Some(DeviceKind::ProX)
    } else {
        None
    }
}

/// The HID++ `device_index` to address a node at: its DJ **slot** when `phys`
/// identifies a paired child node, else [`DIRECT_DEVICE_INDEX`] (`0xFF`).
#[must_use]
pub fn device_index(phys: &str) -> u8 {
    dj_slot(phys).unwrap_or(DIRECT_DEVICE_INDEX)
}

/// Parse the DJ slot (1..=7) from a child node's `HID_PHYS` — the trailing
/// `:<slot>` the `hid-logitech-dj` driver appends (r3 §2.2) — or `None` when
/// `phys` is a wired device's / a Receiver's USB-interface phys (which ends in
/// a dotted `:<bus>:<dev>:<iface>` and so does not parse as a bare slot).
#[must_use]
pub fn dj_slot(phys: &str) -> Option<u8> {
    phys.rsplit(':')
        .next()
        .and_then(|s| s.parse::<u8>().ok())
        .filter(|&s| (1..=7).contains(&s))
}

/// The Receiver (carrier) of a node, labelled from its parent HID node id
/// `0003:046D:<C5xx>.0000`. A node with no Receiver parent (a wired device) is
/// labelled `wired (direct)`.
#[must_use]
pub fn receiver_label(parent_hid_id: Option<&str>) -> String {
    match parent_hid_id.and_then(receiver_pid) {
        Some(0xc53a) => "PowerPlay (c53a)".to_string(),
        Some(0xc547) => "dongle (c547)".to_string(),
        Some(other) => format!("receiver (c{other:04x})"),
        None => "wired (direct)".to_string(),
    }
}

/// The Receiver WPID from a parent HID node id `0003:046D:C5xx.0000`
/// (e.g. `0003:046D:C53A.000E` → `0xc53a`).
#[must_use]
pub fn receiver_pid(parent_hid_id: &str) -> Option<u16> {
    let field = parent_hid_id.split(':').nth(2)?;
    let pid = field.split('.').next()?;
    u16::from_str_radix(pid, 16).ok()
}

/// The inclusive DPI range `set-dpi` accepts, the G502 X's supported span.
pub const DPI_RANGE: std::ops::RangeInclusive<u32> = 400..=25_600;

/// Validate a `set-dpi` value against [`DPI_RANGE`].
pub fn validate_dpi(n: u32) -> Result<u16, String> {
    match DPI_RANGE.contains(&n) {
        true => Ok(n as u16),
        false => Err(format!("DPI {n} out of range ({})", range_display())),
    }
}

/// `400..=25600` rendered for error messages (avoids the verbose range Debug).
const fn range_display() -> &'static str {
    "400..=25600"
}

/// Normalize a Device serial to the project's canonical form — 8 uppercase
/// hex digits, no separators.
///
/// The kernel's `HID_UNIQ` for a paired Device is the `%4phD` form (each byte
/// as two lowercase hex digits, hyphen-separated, e.g. `7c-61-eb-01`); the
/// research notes, the solaar dumps, and the `FakeDevice` fixtures use the
/// compact form (`7C61EB01`). Both describe the same Device, so serial dedupe
/// and display run on the compact form. Non-hex or empty input is returned
/// unchanged (a wired Device's `HID_UNIQ` may be absent or not this shape).
#[must_use]
pub fn normalize_serial(raw: &str) -> String {
    let hex: String = raw.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() == 8 {
        hex.to_ascii_uppercase()
    } else {
        raw.to_string()
    }
}

/// One discovered node before dedupe, filled in by the async discovery pass.
/// A Device paired to N Receivers yields N such hits (same serial, one per
/// Receiver's child node); exactly one carries `live = true` — the Receiver
/// whose RF Channel is active (the other(s) answer `UNKNOWN_DEVICE` to a ping,
/// r3 §3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeHit {
    /// The Device's physical serial (`7C61EB01`) — the dedupe key.
    pub serial: String,
    /// The logical Device kind.
    pub kind: DeviceKind,
    /// The product/WPID id the node reports (`0x4099` for a G502 X child node).
    pub wpid: u16,
    /// The DJ slot of this child node, if it is a paired node.
    pub slot: Option<u8>,
    /// The Receiver (carrier) label — see [`receiver_label`].
    pub receiver: String,
    /// Whether this node's ping answered (its Channel is live).
    pub live: bool,
}

/// Dedupe the hits of one Device by serial, keeping its **live** node.
///
/// The winning node is the first live hit in `hits` — the one whose ping
/// answered first, which for a Device paired to two Receivers is the Receiver
/// whose Channel is active (only one RF link is live at a time, r3 §3.2). When
/// no hit is live (the Device is off, or on a Receiver HIDra cannot reach) the
/// first hit is kept with `live = false` so the Device is still reported.
///
/// `None` only when `hits` is empty; a serial group is always non-empty (it is
/// formed from at least one node).
#[must_use]
pub fn dedupe_by_serial(hits: Vec<NodeHit>) -> Option<NodeHit> {
    let first = hits.first()?.clone();
    hits.into_iter().find(|h| h.live).or(Some(first))
}

/// Format a firmware version read from DEVICE FW VERSION (`0x0003`) into its
/// display string, or `None` when the device reported no firmware.
///
/// The value is a firmware entity's `prefix number.revision.build` (e.g.
/// `MPM 27.00.B0016` for the G502 X's main application), carried as ASCII
/// bytes. A HID++ read is NUL-padded to a fixed width, so trailing NULs are
/// trimmed before the value is returned. The production transport produces the
/// same `prefix number.revision.build` shape (from the `0x0003` entity fields),
/// so this single formatter serves both the fake and the real read.
#[must_use]
pub fn format_firmware(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().rposition(|b| *b != 0)?;
    let s = std::str::from_utf8(&bytes[..=end]).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// The battery value "as-is" for a G502 X: the raw wire fields its UNIFIED
/// BATTERY feature (`0x1004`) reports — charge percent, level byte, status
/// byte — plus the decoded level/status names. No invented conversion: these
/// are the feature's own fields.
#[must_use]
pub fn unified_battery_line(pct: u8, level: u8, status: u8) -> String {
    format!(
        "UNIFIED BATTERY 0x1004: {pct}%  (raw: level={level:#04x} status={status:#04x}) — {}/{}",
        level_name(level),
        status_name(status),
    )
}

/// The BATTERY VOLTAGE (`0x1001`) line for the G915: a millivolt reading, not a
/// true percentage (r1-A §1.1 notes it is an mV-table estimate).
#[must_use]
pub fn voltage_battery_line(mv: u16) -> String {
    format!("BATTERY VOLTAGE 0x1001: {mv} mV (mV-table estimate, not a true %)")
}

/// The ADC MEASUREMENT (`0x1F20`) line for the PRO X.
#[must_use]
pub fn adc_battery_line(mv: u16) -> String {
    format!("ADC MEASUREMENT 0x1F20: {mv} mV")
}

/// A `0x1004` level byte → name (mirrors `BatteryLevel`'s `#[repr(u8)]` bit
/// flags: Critical=1, Low=2, Good=4, Full=8).
fn level_name(level: u8) -> &'static str {
    match level {
        1 => "critical",
        2 => "low",
        4 => "good",
        8 => "full",
        _ => "unknown",
    }
}

/// A `0x1004` status byte → name (mirrors `BatteryStatus`'s `#[repr(u8)]`).
fn status_name(status: u8) -> &'static str {
    match status {
        0 => "discharging",
        1 => "charging",
        2 => "charging (nearly full)",
        3 => "full",
        4 => "charging (slow)",
        5 => "invalid battery",
        6 => "thermal error",
        7 => "charging error",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_the_managed_devices_by_wpid_and_pid() {
        assert_eq!(kind_for_id(0x4099), Some(DeviceKind::G502X)); // G502 X WPID (child node)
        assert_eq!(kind_for_id(0xc095), Some(DeviceKind::G502X)); // G502 X wired
        assert_eq!(kind_for_id(0xc33e), Some(DeviceKind::G915)); // G915 wired
        assert_eq!(kind_for_id(0x407c), Some(DeviceKind::G915)); // G915 WPID
        assert_eq!(kind_for_id(0x0aba), Some(DeviceKind::ProX)); // PRO X wired
    }

    #[test]
    fn does_not_recognize_receivers_or_the_powerplay_candy_node() {
        // Receivers and the PowerPlay's companion "Candy" node are not managed
        // Devices and must not be listed as such.
        assert_eq!(kind_for_id(0xc53a), None); // PowerPlay
        assert_eq!(kind_for_id(0xc547), None); // dongle
        assert_eq!(kind_for_id(0xc541), None); // G915 dongle
        assert_eq!(kind_for_id(0x405f), None); // PowerPlay "Candy"
    }

    #[test]
    fn dj_slot_reads_the_trailing_slot_of_a_child_node_phys() {
        // r3: child HID_PHYS = <receiver phys> + ":<slot>".
        assert_eq!(dj_slot("…11.1/input2:1"), Some(1));
        assert_eq!(
            dj_slot("/sys/devices/usb1/1-9/1-9.1/1-9.1:1.2/input2:3"),
            Some(3)
        );
    }

    #[test]
    fn dj_slot_is_none_for_wired_and_receiver_phys() {
        // Wired devices and Receiver control nodes end in a dotted USB
        // interface (`:<bus>:<dev>:<iface>`), which is not a bare slot.
        assert_eq!(dj_slot("usb1/1-9/1-9.1/1-9.1:2.0"), None);
        assert_eq!(dj_slot("usb1/1-11/1-11.1/1-11.1:1.2"), None);
        assert_eq!(dj_slot(""), None);
    }

    #[test]
    fn device_index_maps_slot_for_children_and_0xff_elsewhere() {
        assert_eq!(device_index("…11.1/input2:1"), 1);
        assert_eq!(
            device_index("usb1/1-9/1-9.1/1-9.1:2.0"),
            DIRECT_DEVICE_INDEX
        );
        assert_eq!(device_index(""), DIRECT_DEVICE_INDEX);
    }

    #[test]
    fn receiver_pid_and_label_parse_the_carrier() {
        assert_eq!(receiver_pid("0003:046D:C53A.000E"), Some(0xc53a));
        assert_eq!(receiver_pid("0003:046D:C547.000B"), Some(0xc547));
        assert_eq!(
            receiver_label(Some("0003:046D:C53A.000E")),
            "PowerPlay (c53a)"
        );
        assert_eq!(receiver_label(Some("0003:046D:C547.000B")), "dongle (c547)");
        assert_eq!(receiver_label(None), "wired (direct)");
    }

    #[test]
    fn dedupe_keeps_the_live_node_of_a_dually_paired_device() {
        // The G502 X is paired to the PowerPlay (c53a) AND its dongle (c547):
        // two child nodes, same serial. Only the live Channel answers a ping.
        let hits = vec![
            NodeHit {
                serial: "7C61EB01".into(),
                kind: DeviceKind::G502X,
                wpid: 0x4099,
                slot: Some(1),
                receiver: receiver_label(Some("0003:046D:C547.000B")),
                live: false, // dongle link dormant
            },
            NodeHit {
                serial: "7C61EB01".into(),
                kind: DeviceKind::G502X,
                wpid: 0x4099,
                slot: Some(1),
                receiver: receiver_label(Some("0003:046D:C53A.000E")),
                live: true, // on the PowerPlay pad
            },
        ];
        let live = dedupe_by_serial(hits).expect("a dually-paired group is non-empty");
        assert_eq!(live.receiver, "PowerPlay (c53a)");
        assert!(live.live);
    }

    #[test]
    fn dedupe_keeps_first_hit_when_no_channel_is_live() {
        let hits = vec![NodeHit {
            serial: "7C61EB01".into(),
            kind: DeviceKind::G502X,
            wpid: 0x4099,
            slot: Some(1),
            receiver: "dongle (c547)".into(),
            live: false,
        }];
        let kept = dedupe_by_serial(hits).expect("a single-hit group is non-empty");
        assert!(!kept.live);
    }

    #[test]
    fn dedupe_of_an_empty_group_is_none() {
        assert!(dedupe_by_serial(Vec::new()).is_none());
    }

    #[test]
    fn validate_dpi_bounds() {
        assert_eq!(validate_dpi(850), Ok(850));
        assert_eq!(validate_dpi(2400), Ok(2400));
        assert_eq!(validate_dpi(400), Ok(400)); // low bound inclusive
        assert_eq!(validate_dpi(25_600), Ok(25_600)); // high bound inclusive
        assert!(validate_dpi(399).is_err());
        assert!(validate_dpi(25_601).is_err());
        assert!(validate_dpi(0).is_err());
    }

    #[test]
    fn normalize_serial_compacts_the_kernel_form() {
        // The kernel's %4phD HID_UNIQ form → the project's canonical form.
        assert_eq!(normalize_serial("7c-61-eb-01"), "7C61EB01");
        assert_eq!(normalize_serial("ADB8900B"), "ADB8900B"); // already compact
        assert_eq!(normalize_serial("11498180"), "11498180");
        // A wired Device with no serial: empty / non-hex passes through.
        assert_eq!(normalize_serial(""), "");
        assert_eq!(normalize_serial("046D0ABA"), "046D0ABA");
        // Wrong length → returned unchanged (not a 4-byte serial).
        assert_eq!(normalize_serial("7c-61-eb"), "7c-61-eb");
    }

    #[test]
    fn battery_lines_render_the_raw_fields() {
        // 86 % / level good (0x04) / discharging (0x00) — the dump value.
        assert_eq!(
            unified_battery_line(86, 0x04, 0x00),
            "UNIFIED BATTERY 0x1004: 86%  (raw: level=0x04 status=0x00) — good/discharging"
        );
        assert_eq!(
            voltage_battery_line(4160),
            "BATTERY VOLTAGE 0x1001: 4160 mV (mV-table estimate, not a true %)"
        );
        assert_eq!(adc_battery_line(4032), "ADC MEASUREMENT 0x1F20: 4032 mV");
    }

    #[test]
    fn format_firmware_trims_nul_padding() {
        // A HID++ read is NUL-padded; the formatter trims it to the version.
        let padded = format!("{}{}", "MPM 27.00.B0016", "\0\0\0");
        assert_eq!(
            format_firmware(padded.as_bytes()).as_deref(),
            Some("MPM 27.00.B0016")
        );
        // An all-NUL / empty read yields no firmware.
        assert_eq!(format_firmware(&[0, 0, 0]), None);
        assert_eq!(format_firmware(&[]), None);
    }
}
