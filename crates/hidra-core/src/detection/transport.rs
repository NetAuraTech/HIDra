//! The Detection & Channel engine's **real** device path: enumerate hidraw,
//! ping each managed Device's child node to find the live Channel, read the
//! firmware version (`DEVICE FW VERSION 0x0003`), the battery (and feature
//! set), and write + read back DPI — all over the [`hidra_hidpp`] transport
//! (the `RawHidChannel` `hidra-hidpp` provides on `async-hid`) and the public
//! `openlogi-hidpp` feature types. No HID++ framing is reimplemented here.
//!
//! This is the async, hardware-only half of the Detection engine ([`super`]):
//! it is the one place that opens real hidraw nodes, so it is **not**
//! exercised in CI (no hidraw in a container) — real-device enumeration is
//! verified on the host afterwards. The *decisions* it makes (recognition,
//! addressing, serial dedupe, value formatting) live in [`super::ids`] and the
//! sync core in [`super::detect_devices`] / [`super::Detector`], and are
//! unit-tested against in-memory `Device` fakes. Entry points:
//!
//! - [`devices`] — the `hidra devices` command (lists every present Device with
//!   serial, firmware version, and its resolved live Channel).
//! - [`set_dpi`] — the `hidra set-dpi <n>` command.
//!
//! # Addressing (r3 §2.3)
//!
//! A Device paired to a Receiver is addressed on its **child node** at its DJ
//! **slot**: the `hid-logitech-dj` kernel driver rewrites byte 1 of every frame
//! to the slot before routing it to the Receiver. The channel matches a
//! response on `(device_index, feature, function)`, so every request this
//! module sends uses `device_index = slot` (a wired device uses `0xFF`). The
//! live Receiver is whichever child node answers a ping first — the Device's
//! active RF Channel; the dormant sibling(s) time out and are dropped by the
//! serial dedupe.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::device::DeviceKind;
use async_hid::HidBackend;
use futures::StreamExt;
use hidpp::channel::HidppChannel;
use hidpp::feature::adc_measurement::{AdcMeasurement, AdcMeasurementFeature};
use hidpp::feature::adjustable_dpi::AdjustableDpiFeature;
use hidpp::feature::battery_voltage::BatteryVoltageFeature;
use hidpp::feature::brightness_control::BrightnessControlFeature;
use hidpp::feature::change_host::ChangeHostFeature;
use hidpp::feature::device_information::DeviceInformationFeature;
use hidpp::feature::hires_wheel::HiResWheelFeature;
use hidpp::feature::report_rate::ReportRateFeature;
use hidpp::feature::sidetone::SidetoneFeature;
use hidpp::feature::unified_battery::UnifiedBatteryFeature;
use hidpp::nibble::U4;
use hidpp::protocol::ProtocolVersion;
use hidpp::protocol::v20::{ErrorType, Hidpp20Error, Message, MessageHeader};
use hidra_hidpp::AsyncHidChannel;

use super::ids::{
    LOGITECH_VID, NodeHit, dedupe_by_serial, device_index, dj_slot, kind_for_id, normalize_serial,
    receiver_label,
};

/// Ping budget per candidate node. A live node answers in milliseconds; a
/// dormant one (the Device on another Receiver's Channel) neither answers nor
/// errors, so it runs the full budget. The live-Channel race is: the live
/// node's ping wins, the dormant one(s) time out (r3 §5.3).
const PING_TIMEOUT: Duration = Duration::from_millis(800);
/// Budget for the follow-up reads (battery, DPI) on a node known to be live.
const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// sysfs facts about one hidraw node, resolved by walking its path — never a
/// HID++ read, so it is available for the *dormant* nodes too (the ones a ping
/// cannot reach, but which `hidra devices` still has to report and dedupe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysfsMeta {
    /// The node's `HID_ID` (`0003:046D:4099.0013` for a G502 X child node).
    pub hid_id: String,
    /// The node's `HID_PHYS`, if it is a DJ child node (`…input2:1`).
    pub phys: Option<String>,
    /// The node's `HID_UNIQ` — the Device's physical serial (`7C61EB01`).
    pub serial: Option<String>,
    /// The parent (Receiver) node's `HID_ID`, if this node is a child node.
    pub parent_hid_id: Option<String>,
}

/// Read a `KEY=value` property from a sysfs `uevent` file.
fn uevent_property(path: &Path, key: &str) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    content
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(k, v)| (k == key).then(|| v.to_string()))
}

/// Resolve a hidraw node's [`SysfsMeta`] from its sysfs path. In production the
/// path is the canonicalized `/sys/class/hidraw/hidrawN` (async-hid resolves
/// the symlink to `…/<WPID>.nnnn/hidraw/hidrawN`); the node's own HID
/// properties live in `path/device/uevent` (where `device` links up to the
/// child HID device), exactly where `async-hid` reads them.
///
/// The **Receiver** is the nearest *ancestor* HID node whose `HID_ID` differs
/// from the node's own: a paired Device's child HID device (e.g. `…4099.0013`)
/// carries the Device's WPID, and it sits directly under the Receiver's HID
/// node (`…C53A.000E` / `…C547.000B`). A wired Device has no Receiver HID
/// ancestor, so `parent_hid_id` is `None`.
pub fn sysfs_meta(path: &Path) -> Option<SysfsMeta> {
    let own_uevent = path.join("device").join("uevent");
    let hid_id = uevent_property(&own_uevent, "HID_ID")?;

    let mut parent_hid_id = None;
    let mut dir = path;
    while let Some(ancestor) = dir.parent() {
        if let Some(pid) = uevent_property(&ancestor.join("uevent"), "HID_ID")
            && pid != hid_id
        {
            parent_hid_id = Some(pid);
            break;
        }
        dir = ancestor;
    }

    Some(SysfsMeta {
        hid_id,
        phys: uevent_property(&own_uevent, "HID_PHYS"),
        // The kernel's `%4phD` form (`7c-61-eb-01`) normalized to the
        // project's canonical `7C61EB01` (see `ids::normalize_serial`).
        serial: uevent_property(&own_uevent, "HID_UNIQ")
            .filter(|s| !s.is_empty())
            .map(|s| normalize_serial(&s)),
        parent_hid_id,
    })
}

/// One opened node: its HID++ channel plus the addressing facts every request
/// needs. `Clone` (the channel is `Arc`-shared) so the live-Channel race can
/// ping each candidate on its own task.
#[derive(Clone)]
pub struct NodeAccess {
    channel: Arc<HidppChannel>,
    pub meta: SysfsMeta,
    pub node_id: u16,
    pub device_index: u8,
    /// The node's sysfs path (from the `DeviceId::DevPath` the channel was
    /// built from) — kept so the reports can show *which* hidraw was used.
    pub dev_path: Option<PathBuf>,
}

impl NodeAccess {
    /// The managed Device kind this node is, if any (recognition by the id the
    /// node reports — WPID for a child node, USB PID for a wired device).
    #[must_use]
    fn kind(&self) -> Option<DeviceKind> {
        kind_for_id(self.node_id)
    }

    /// Open the node's hidraw and bring up its HID++ channel. The channel's
    /// read thread starts now; it is joined (and the hidraw closed) when the
    /// last clone of this `NodeAccess` drops.
    pub async fn open(dev: async_hid::Device, device_index: u8) -> anyhow::Result<Self> {
        let raw = AsyncHidChannel::from_device(dev).await?;
        // Capture the identity the raw channel carries before it is moved into
        // the HID++ channel (whose `Arc` keeps no separate handle to it).
        let node_id = raw.product_id();
        let dev_path = match &raw.device_info().id {
            async_hid::DeviceId::DevPath(p) => Some(p.clone()),
            _ => None,
        };
        let channel = Arc::new(HidppChannel::from_raw_channel(raw).await?);
        let meta = dev_path
            .as_deref()
            .and_then(sysfs_meta)
            .ok_or_else(|| anyhow::anyhow!("node {node_id:#06x} has no hidraw sysfs path"))?;
        Ok(Self {
            node_id,
            device_index,
            meta,
            dev_path,
            channel,
        })
    }

    /// The node's HID++ channel (shared — the clone keeps the read thread
    /// alive for as long as any user of this node lives).
    #[must_use]
    pub fn channel(&self) -> &Arc<HidppChannel> {
        &self.channel
    }

    /// Ping the node (HID++ 2.0 `GetProtocolVersion`) within [`PING_TIMEOUT`].
    /// `Ok(Some(version))` when it answers (live), `Ok(None)` when dormant or
    /// gone; a transport error also reads as "not live" (a Device on a dead
    /// Channel is simply not reported).
    pub async fn ping(&self) -> Option<ProtocolVersion> {
        let device = match tokio::time::timeout(
            PING_TIMEOUT,
            hidpp::device::Device::new(Arc::clone(&self.channel), self.device_index),
        )
        .await
        {
            Ok(Ok(device)) => device,
            _ => return None,
        };
        Some(device.protocol_version)
    }

    /// The concrete `CreatableFeature` `F` on this node, from a single root
    /// lookup that resolves its table index and builds the instance there —
    /// `None` when the node does not expose it.
    pub async fn feature<F>(&self) -> Option<Arc<F>>
    where
        F: hidpp::feature::CreatableFeature + 'static,
    {
        let mut device = hidpp::device::Device::new(Arc::clone(&self.channel), self.device_index)
            .await
            .ok()?;
        if let Some(existing) = device.get_feature::<F>() {
            return Some(existing);
        }
        let index = device
            .root()
            .get_feature(F::ID)
            .await
            .ok()?
            .map(|i| i.index)?;
        Some(device.add_feature::<F>(index))
    }
}

/// The sysfs path of an `async_hid::Device`, if it is a hidraw node.
fn dev_path_of(id: &async_hid::DeviceId) -> Option<&Path> {
    match id {
        async_hid::DeviceId::DevPath(p) => Some(p),
        _ => None,
    }
}

/// One Device as `hidra devices` reports it (after serial dedupe).
pub struct DeviceReport {
    pub serial: String,
    pub kind: DeviceKind,
    pub wpid: u16,
    pub receiver: String,
    pub channel_node: String,
    /// The firmware version (main application) read on the live Channel, if
    /// readable (e.g. `MPM 27.00.B0016`).
    pub firmware: Option<String>,
    pub battery: String,
    pub protocol: Option<ProtocolVersion>,
}

/// The `hidra devices` command body.
pub async fn devices() -> anyhow::Result<Vec<DeviceReport>> {
    let candidates = open_managed_nodes().await?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    // Ping every candidate in parallel (the live-Channel race: the live node
    // answers in milliseconds, the dormant siblings run the full ping budget).
    let liveness: Vec<Option<ProtocolVersion>> =
        futures::future::join_all(candidates.iter().map(|c| c.ping())).await;

    // One NodeHit per candidate, grouped by serial — a Device paired to N
    // Receivers yields N child nodes with the same serial, one per Receiver.
    let mut by_serial: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, access) in candidates.iter().enumerate() {
        let serial = access
            .meta
            .serial
            .clone()
            .unwrap_or_else(|| format!("wpid-{:#06x}", access.node_id));
        by_serial.entry(serial).or_default().push(i);
    }

    // Dedupe each serial to its live node (the tested `dedupe_by_serial`),
    // then read the battery on the winning candidate's Channel.
    let mut reports = Vec::new();
    for (serial, indices) in by_serial {
        // The per-candidate hits, in the same order as `indices` (a Device's
        // children differ by Receiver, so the receiver labels are distinct
        // within one group).
        let hits: Vec<NodeHit> = indices
            .iter()
            .map(|&i| {
                let access = &candidates[i];
                NodeHit {
                    serial: access
                        .meta
                        .serial
                        .clone()
                        .unwrap_or_else(|| format!("wpid-{:#06x}", access.node_id)),
                    kind: access.kind().unwrap_or(DeviceKind::G502X),
                    wpid: access.node_id,
                    slot: access.meta.phys.as_deref().and_then(dj_slot),
                    receiver: receiver_label(access.meta.parent_hid_id.as_deref()),
                    live: liveness[i].is_some(),
                }
            })
            .collect();
        let Some(winner) = dedupe_by_serial(hits) else {
            continue;
        };
        // Map the winner back to its candidate index by Receiver (distinct
        // within one serial group); fall back to the first candidate if the
        // label is somehow shared.
        let pos = indices
            .iter()
            .position(|&i| {
                receiver_label(candidates[i].meta.parent_hid_id.as_deref()) == winner.receiver
            })
            .unwrap_or(0);
        let chosen = indices[pos];
        let access = &candidates[chosen];
        // Firmware + battery are read on the *live* Channel. A Device with no
        // live Channel (dormant everywhere) is reported as offline and not read
        // (a dormant link would time out) — mirroring the tested core.
        let (firmware, battery) = if winner.live {
            (
                read_firmware(access).await,
                match winner.kind {
                    DeviceKind::G502X => read_unified_battery(access).await,
                    DeviceKind::G915 => read_voltage_battery(access).await,
                    DeviceKind::ProX => read_adc_battery(access).await,
                },
            )
        } else {
            (None, String::from("(offline — no live Channel)"))
        };
        let node_path = access
            .dev_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(String::new, |f| format!(" ({})", f.to_string_lossy()));
        let channel_node = match winner.slot {
            Some(slot) => format!("{} · slot {slot}{node_path}", winner.receiver),
            None => format!("{}{node_path}", winner.receiver),
        };
        reports.push(DeviceReport {
            serial,
            kind: winner.kind,
            wpid: winner.wpid,
            receiver: winner.receiver,
            channel_node,
            firmware,
            battery,
            protocol: liveness[chosen],
        });
    }
    Ok(reports)
}

/// Enumerate every Logitech hidraw node that is one of the managed Devices and
/// open its channel — the "enumerate + recognize" half, shared by both
/// commands. Recognition is by the id the node reports (WPID for a child node,
/// USB PID for a wired device); the Receiver / the PowerPlay's Candy node and
/// any non-Logitech hidraw are skipped.
async fn open_managed_nodes() -> anyhow::Result<Vec<NodeAccess>> {
    let backend = HidBackend::default();
    let mut stream = backend.enumerate().await?;
    let mut nodes = Vec::new();
    while let Some(device) = stream.next().await {
        if device.vendor_id != LOGITECH_VID || kind_for_id(device.product_id).is_none() {
            continue;
        }
        let index = device_index(
            dev_path_of(&device.id)
                .and_then(sysfs_meta)
                .and_then(|m| m.phys)
                .as_deref()
                .unwrap_or(""),
        );
        match NodeAccess::open(device, index).await {
            Ok(access) => nodes.push(access),
            Err(e) => eprintln!("hidra: skipping unreachable node: {e}"),
        }
    }
    Ok(nodes)
}

/// Read the G502 X's UNIFIED BATTERY (`0x1004`) and print the feature's own
/// fields as-is (charge percent, level, status) — no invented conversion.
async fn read_unified_battery(access: &NodeAccess) -> String {
    let Some(battery) = access.feature::<UnifiedBatteryFeature>().await else {
        return "UNIFIED BATTERY 0x1004: (feature not present)".to_string();
    };
    let info = match tokio::time::timeout(READ_TIMEOUT, battery.get_battery_info()).await {
        Ok(Ok(info)) => info,
        _ => return "UNIFIED BATTERY 0x1004: (read failed)".to_string(),
    };
    super::ids::unified_battery_line(
        info.charging_percentage,
        u8::from(info.level),
        u8::from(info.status),
    )
}

/// Read the G915's BATTERY VOLTAGE (`0x1001`) — an mV reading (not a true %).
async fn read_voltage_battery(access: &NodeAccess) -> String {
    let Some(battery) = access.feature::<BatteryVoltageFeature>().await else {
        return "BATTERY VOLTAGE 0x1001: (feature not present)".to_string();
    };
    match tokio::time::timeout(READ_TIMEOUT, battery.get_battery_info()).await {
        Ok(Ok(info)) => super::ids::voltage_battery_line(info.voltage_mv),
        _ => "BATTERY VOLTAGE 0x1001: (read failed)".to_string(),
    }
}

/// Read the PRO X's ADC MEASUREMENT (`0x1F20`).
async fn read_adc_battery(access: &NodeAccess) -> String {
    let Some(battery) = access.feature::<AdcMeasurementFeature>().await else {
        return "ADC MEASUREMENT 0x1F20: (feature not present)".to_string();
    };
    match tokio::time::timeout(READ_TIMEOUT, battery.get_adc_measurement()).await {
        Ok(Ok(AdcMeasurement::Unlinked)) => "ADC MEASUREMENT 0x1F20: (unlinked)".to_string(),
        Ok(Ok(AdcMeasurement::Linked { voltage_mv, .. })) => {
            super::ids::adc_battery_line(voltage_mv)
        }
        _ => "ADC MEASUREMENT 0x1F20: (read failed)".to_string(),
    }
}

/// Read the DEVICE FW VERSION (`0x0003`) main-application firmware on the node
/// and format it for display (e.g. `MPM 27.00.B0016` for the G502 X).
///
/// The main application is firmware entity `0` (the responding entity); the
/// prefix/number/revision/build fields are the wire's own fields, formatted the
/// way the solaar dumps render them.
async fn read_firmware(access: &NodeAccess) -> Option<String> {
    let fw = access.feature::<DeviceInformationFeature>().await?;
    let info = match tokio::time::timeout(READ_TIMEOUT, fw.get_device_info()).await {
        Ok(Ok(info)) => info,
        _ => return None,
    };
    if info.entity_count == 0 {
        return None;
    }
    let entity = match tokio::time::timeout(READ_TIMEOUT, fw.get_fw_info(0)).await {
        Ok(Ok(entity)) => entity,
        _ => return None,
    };
    Some(format!(
        "{} {:02}.{:02}.B{:04x}",
        entity.firmware_prefix, entity.firmware_number, entity.revision, entity.build
    ))
}

/// The `hidra set-dpi <n>` command body: write sensor 0's DPI on the live G502
/// X Channel, then read it back. Returns (written, read-back).
pub async fn set_dpi(n: u16) -> anyhow::Result<(u16, u16)> {
    let target = find_live_g502x().await?;
    let Some(dpi) = target.feature::<AdjustableDpiFeature>().await else {
        let feature_id = 0x2201u16;
        anyhow::bail!("the live G502 X does not expose ADJUSTABLE DPI {feature_id:#06x}");
    };
    let written = n;
    dpi.set_sensor_dpi(0, written).await?;
    let read_back = dpi.get_sensor_dpi(0).await?;
    Ok((written, read_back))
}

/// Write the G502 X's report rate (polling, `0x8060`) on its live Channel, then
/// read it back. Returns (written ms, read-back ms).
///
/// The openlogi `ReportRateFeature` accepts 1..=8 ms and rejects anything else
/// before it is sent; the read-back confirms the device absorbed the write.
pub async fn set_report_rate(ms: u8) -> anyhow::Result<(u8, u8)> {
    let target = find_live_g502x().await?;
    let Some(rate) = target.feature::<ReportRateFeature>().await else {
        let feature_id = 0x8060u16;
        anyhow::bail!("the live G502 X does not expose REPORT RATE {feature_id:#06x}");
    };
    rate.set_report_rate(ms).await?;
    let read_back = rate.get_report_rate().await?;
    Ok((ms, read_back))
}

/// Write the G502 X's HiRes wheel resolution (`0x2121`) on its live Channel,
/// then read it back. Returns (written, read-back): `true` = high-resolution
/// ("smooth"), `false` = low-resolution ("normal").
///
/// `set_wheel_mode` replaces the whole three-byte mode, so the current mode is
/// read first and only the resolution bit is edited — every firmware-owned
/// field (the reverse-engineered extension bytes) is written back unchanged
/// (openlogi `WheelMode`).
pub async fn set_hires_wheel(high: bool) -> anyhow::Result<(bool, bool)> {
    use hidpp::feature::hires_wheel::WheelResolution;
    let target = find_live_g502x().await?;
    let Some(wheel) = target.feature::<HiResWheelFeature>().await else {
        let feature_id = 0x2121u16;
        anyhow::bail!("the live G502 X does not expose HIRES WHEEL {feature_id:#06x}");
    };
    let mut mode = wheel.get_wheel_mode().await?;
    mode.resolution = if high {
        WheelResolution::High
    } else {
        WheelResolution::Low
    };
    wheel.set_wheel_mode(mode).await?;
    let read_back = wheel.get_wheel_mode().await?;
    Ok((high, read_back.resolution == WheelResolution::High))
}

// ---------------------------------------------------------------------------
// G915 (ticket #21): brightness (0x8040) + report rate (0x8060) over the live
// child node, both typed openlogi features with the read-back shape the G502 X
// writers use.
// ---------------------------------------------------------------------------

/// Write the G915's LED brightness (`0x8040` fn 2) on its live Channel, then
/// read it back. Returns (written, read-back), both 0..=100.
///
/// The typed `BrightnessControlFeature` declares version 1 while the G915
/// reports the feature at version 0 — openlogi's `add_feature` does not enforce
/// the declared version ("the caller is responsible"), and fn 1/2 carry the
/// same wire semantics on both versions, so the typed path is correct here.
pub async fn set_g915_brightness(level: u8) -> anyhow::Result<(u8, u8)> {
    let target = find_live_node(0xc33e).await?;
    let Some(brightness) = target.feature::<BrightnessControlFeature>().await else {
        anyhow::bail!("the live G915 does not expose BRIGHTNESS CONTROL 0x8040");
    };
    let written = u16::from(level);
    brightness.set_brightness(written).await?;
    let read_back = brightness.get_brightness().await?;
    Ok((level, u8::try_from(read_back).unwrap_or(0)))
}

/// Write the G915's report rate (polling, `0x8060` fn 2) on its live Channel,
/// then read it back. Returns (written ms, read-back ms).
///
/// Same feature as the G502 X's polling rate (1..=8 ms); the openlogi feature
/// rejects an out-of-range value before it is sent.
pub async fn set_g915_report_rate(ms: u8) -> anyhow::Result<(u8, u8)> {
    let target = find_live_node(0xc33e).await?;
    let Some(rate) = target.feature::<ReportRateFeature>().await else {
        anyhow::bail!("the live G915 does not expose REPORT RATE 0x8060");
    };
    rate.set_report_rate(ms).await?;
    let read_back = rate.get_report_rate().await?;
    Ok((ms, read_back))
}

/// The G915's host state (ticket #21, read-only in v1): the host count and the
/// current host index from CHANGE HOST (`0x1814` fn 0). `None` when the feature
/// is not present or the read fails — the tab shows "unknown", never crashes.
pub async fn read_g915_host_info() -> Option<(u8, u8)> {
    let target = find_live_node(0xc33e).await.ok()?;
    let host = target.feature::<ChangeHostFeature>().await?;
    match tokio::time::timeout(READ_TIMEOUT, host.get_host_info()).await {
        Ok(Ok(info)) => Some((info.host_count, info.current_host)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// PRO X (ticket #21): sidetone (0x8300, typed) + the EQ (0x8310) over the raw
// `send_v20` path — the dump reports the feature at **V1** while openlogi's
// typed `EqualizerFeature` is V2-only (its fn 3/4/5 carry a different wire
// semantics plus the mic-noise-reduction functions), so the V1 wire goes
// through the same raw channel path as the GKEY divert (`remap::real`).
// ---------------------------------------------------------------------------

/// Write the PRO X's sidetone level (`0x8300` fn 1, 0..=100) on its live
/// Channel; the device's echo is the confirmation (the openlogi feature
/// returns it).
pub async fn set_prox_sidetone(level: u8) -> anyhow::Result<u8> {
    let target = find_live_node(0x0aba).await?;
    let Some(sidetone) = target.feature::<SidetoneFeature>().await else {
        anyhow::bail!("the live PRO X does not expose SIDETONE 0x8300");
    };
    // The openlogi feature rejects > 100 before it is sent; the echo is the
    // read-back confirmation.
    sidetone.set_sidetone_level(level).await.map_err(Into::into)
}

/// The PRO X's EQ state (ticket #21): `(gains, frequencies)` — the 10 signed
/// dB gains and the 10 band frequencies in Hz, read over the raw V1 wire
/// (Solaar `settings_templates.py::Equalizer`: fn 0 info `!BBBBB` =
/// count/dbRange/caps/dbMin/dbMax, fn 1 frequencies per 7-band page (u16 BE at
/// `payload[2b+1..2b+3]`), fn 2 gains with read prefix `0x00` (signed i8 from
/// response byte 0 when `rsbc = 0`)). `None` when the node/feature is absent
/// or a read fails — the tab degrades to "EQ unavailable", never crashes.
pub async fn read_prox_eq() -> Option<(Vec<i8>, Vec<u16>)> {
    let target = find_live_node(0x0aba).await.ok()?;
    let index = feature_index(&target, FEATURE_EQUALIZER).await?;
    // fn 0 — info: count + range (dbMin/dbMax 0 means ±dbRange, Solaar's rule).
    let info = eq_request(&target, index, 0, &[]).await?;
    let count = *info.first()? as usize;
    let db_range = *info.get(1)? as i8;
    let _caps = info.get(2).copied().unwrap_or(0);
    let _db_min = {
        let raw = *info.get(3)?;
        if raw == 0 { -db_range } else { raw as i8 }
    };
    let _db_max = {
        let raw = *info.get(4)?;
        if raw == 0 { db_range } else { raw as i8 }
    };
    // fn 1 — frequencies, 7 bands per page (the PRO X has 10 → 2 pages).
    let pages = count.div_ceil(7);
    let mut frequencies = Vec::with_capacity(count);
    for page in 0..pages {
        let reply = eq_request(&target, index, 1, &[u8::try_from(page * 7).ok()?]).await?;
        for b in 0..7 {
            if page * 7 + b >= count {
                break;
            }
            let at = 2 * b + 1;
            frequencies.push(u16::from_be_bytes([*reply.get(at)?, *reply.get(at + 1)?]));
        }
    }
    // fn 2 — gains: read prefix 0x00, signed i8 gains from response byte 0
    // (Solaar `PackedRangeValidator` with `rsbc = 0`).
    let gains_reply = eq_request(&target, index, 2, &[0x00]).await?;
    let gains: Vec<i8> = gains_reply.iter().take(count).map(|&b| b as i8).collect();
    if gains.len() != count {
        return None;
    }
    Some((gains, frequencies))
}

/// Write the PRO X's 10-band EQ gains (`0x8310` fn 3, V1 wire): prefix `0x02`
/// followed by the signed i8 gains. The payload is 11 bytes (prefix + 10
/// gains) — past the 3-byte short payload — so the write goes out as
/// `Message::Long` explicitly (the PRO X is long-only, report id `0x11`;
/// `normalize_outgoing` auto-widens a Short, but an 11-byte payload needs the
/// Long shape anyway).
///
/// The full vector lands in one write (the feature has no per-band write).
pub async fn write_prox_eq_gains(gains: &[i8]) -> anyhow::Result<()> {
    if gains.len() != crate::config::EQ_BANDS {
        anyhow::bail!(
            "the EQ write carries {} gains, the feature has {}",
            gains.len(),
            crate::config::EQ_BANDS
        );
    }
    let target = find_live_node(0x0aba).await?;
    let index = feature_index(&target, FEATURE_EQUALIZER)
        .await
        .ok_or_else(|| anyhow::anyhow!("the live PRO X does not expose EQUALIZER 0x8310"))?;
    let header = MessageHeader {
        device_index: target.device_index,
        feature_index: index,
        function_id: U4::from_lo(FN_EQ_WRITE_GAINS),
        software_id: target.channel().get_sw_id(),
    };
    let mut payload = [0u8; 16];
    // Solaar's write_prefix_bytes, decoded: the prefix's first byte is the
    // GainPersistence flag — 0x02 = NonVolatileOnly (gains land in EEPROM
    // only, applied at the next power-cycle). The PRO X V1 wire rejects
    // 0x01 (host-proven), so 0x02 is the only working prefix here.
    payload[0] = 0x02;
    for (i, gain) in gains.iter().enumerate() {
        payload[1 + i] = gain.to_le_bytes()[0]; // i8 is bit-identical to its two's complement
    }
    target
        .channel()
        .send_v20(Message::Long(header, payload))
        .await
        .map(|_| ())
        .map_err(Into::into)
}

/// One raw EQ request (the V1 fn set): `fnid` + `args`, on the feature at
/// table index `index` of `node`'s channel. The response's payload is returned.
async fn eq_request(node: &NodeAccess, index: u8, function: u8, args: &[u8]) -> Option<Vec<u8>> {
    let header = MessageHeader {
        device_index: node.device_index,
        feature_index: index,
        function_id: U4::from_lo(function),
        software_id: node.channel().get_sw_id(),
    };
    let mut payload = [0u8; 3];
    payload[..args.len().min(3)].copy_from_slice(&args[..args.len().min(3)]);
    let reply = node
        .channel()
        .send_v20(Message::Short(header, payload))
        .await
        .ok()?;
    Some(reply.extend_payload().to_vec())
}

/// Resolve the feature-table index of feature id `id` on a node (the root
/// lookup — feature indexes are firmware-dependent, never hardcoded; the same
/// shape as `remap::real::feature_index`).
async fn feature_index(node: &NodeAccess, id: u16) -> Option<u8> {
    let device = hidpp::device::Device::new(Arc::clone(node.channel()), node.device_index)
        .await
        .ok()?;
    device
        .root()
        .get_feature(id)
        .await
        .ok()
        .flatten()
        .map(|info| info.index)
}

/// The EQUALIZER feature id (the raw V1 path — the typed feature is V2-only).
const FEATURE_EQUALIZER: u16 = 0x8310;
/// The EQ V1 write-gains function (`0x30` fnid = fn 3; Solaar's
/// `write_fnid = 0x30`, prefix `0x02`).
const FN_EQ_WRITE_GAINS: u8 = 3;

/// Probe whether the PRO X's EQ carries the V2 mic-noise-reduction functions
/// (fn 4/5): `InvalidFunctionId` (7) = the V1-only wire this module implements.
/// Informational (the tab does not gate on it — the dump says V1); kept as the
/// spec #11 §10 item 9 build-time probe, exposed for the host verification.
pub async fn prox_eq_is_v1() -> Option<bool> {
    let target = find_live_node(0x0aba).await.ok()?;
    let index = feature_index(&target, FEATURE_EQUALIZER).await?;
    let header = MessageHeader {
        device_index: target.device_index,
        feature_index: index,
        function_id: U4::from_lo(4),
        software_id: target.channel().get_sw_id(),
    };
    match target
        .channel()
        .send_v20(Message::Short(header, [0; 3]))
        .await
    {
        // fn 4 answering = V2 (mic noise reduction present); InvalidFunctionId
        // (or any other feature error) = the V1-only wire.
        Ok(_) => Some(false),
        Err(Hidpp20Error::Feature(ErrorType::InvalidFunctionId)) => Some(true),
        Err(_) => None,
    }
}

/// Find the **live** node of a Logitech product (`product_id`: the WPID for a
/// paired child node, the USB PID for a wired device): enumerate its candidate
/// nodes and keep the one whose ping answers (the live Channel).
pub async fn find_live_node(product_id: u16) -> anyhow::Result<NodeAccess> {
    let backend = HidBackend::default();
    let mut stream = backend.enumerate().await?;
    let mut candidates = Vec::new();
    while let Some(device) = stream.next().await {
        if device.vendor_id != LOGITECH_VID || device.product_id != product_id {
            continue;
        }
        let index = device_index(
            dev_path_of(&device.id)
                .and_then(sysfs_meta)
                .and_then(|m| m.phys)
                .as_deref()
                .unwrap_or(""),
        );
        if let Ok(access) = NodeAccess::open(device, index).await {
            candidates.push(access);
        }
    }
    if candidates.is_empty() {
        anyhow::bail!("no node found for {product_id:#06x} (is the Device paired and present?)");
    }
    let live = futures::future::join_all(candidates.iter().map(|c| c.ping())).await;
    live.iter()
        .position(|p| p.is_some())
        .map(|i| candidates.swap_remove(i))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no Channel is live for {product_id:#06x} (the Device is off, or on a Receiver this host cannot reach)"
            )
        })
}

/// Find the G502 X's **live** child node: enumerate, open its (up to two)
/// child nodes — one per Receiver it is paired to — and keep the one whose ping
/// answers (the live Channel).
async fn find_live_g502x() -> anyhow::Result<NodeAccess> {
    find_live_node(0x4099).await
}

#[cfg(test)]
mod tests {
    // Pure, hardware-free guards on the sysfs meta parsing that feeds
    // `super::ids`; the transport itself needs a real node (not run in CI).
    use super::*;

    fn write_child_node(base: &Path, hid_id: &str, phys: &str, uniq: &str) {
        let dev = base.join("device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(
            dev.join("uevent"),
            format!("HID_ID={hid_id}\nHID_PHYS={phys}\nHID_UNIQ={uniq}\n"),
        )
        .unwrap();
    }

    #[test]
    fn sysfs_meta_resolves_a_child_node_under_its_receiver() {
        let tmp = std::env::temp_dir().join(format!("hidra-poc-child-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Receiver HID node (the parent), then the G502 X child node beneath
        // it. The serial is the kernel's raw `%4phD` form, as found on the
        // machine.
        std::fs::write(tmp.join("uevent"), "HID_ID=0003:046D:C53A.000E\n").unwrap();
        let child = tmp.join("0003:046D:4099.0013");
        write_child_node(
            &child,
            "0003:046D:4099.0013",
            "…11.1/input2:1",
            "7c-61-eb-01",
        );

        let meta = sysfs_meta(&child).unwrap();
        assert_eq!(meta.hid_id, "0003:046D:4099.0013");
        // The kernel's `7c-61-eb-01` is normalized to the canonical `7C61EB01`.
        assert_eq!(meta.serial.as_deref(), Some("7C61EB01"));
        assert_eq!(meta.phys.as_deref(), Some("…11.1/input2:1"));
        assert_eq!(meta.parent_hid_id.as_deref(), Some("0003:046D:C53A.000E"));
        // The receiver label + slot the PoC derives from these facts.
        assert_eq!(
            receiver_label(meta.parent_hid_id.as_deref()),
            "PowerPlay (c53a)"
        );
        assert_eq!(dj_slot(meta.phys.as_deref().unwrap()), Some(1));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sysfs_meta_on_a_wired_node_has_no_receiver_and_is_addressed_directly() {
        let tmp = std::env::temp_dir().join(format!("hidra-poc-wired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        write_child_node(&tmp, "0003:046D:C33E.0021", "…1-4/1-4.1/1-4.1:2.0", "");
        // A wired node's parent is a USB interface (no HID_ID property).
        let meta = sysfs_meta(&tmp).unwrap();
        assert_eq!(meta.hid_id, "0003:046D:C33E.0021");
        assert_eq!(meta.parent_hid_id, None);
        // A wired HID_PHYS ends in a dotted USB interface (`:<bus>:<dev>:<iface>`),
        // not a bare DJ slot — so it is addressed at 0xFF.
        assert_eq!(dj_slot(meta.phys.as_deref().unwrap()), None);
        assert_eq!(device_index(meta.phys.as_deref().unwrap()), 0xff);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
