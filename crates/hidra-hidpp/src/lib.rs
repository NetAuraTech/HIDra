//! HIDra's HID++ transport layer.
//!
//! This crate is **deliberately thin**. All HID++ 1.0/2.0 framing, the feature
//! registry, and the request/response channel are provided by the public,
//! maintained [`openlogi-hidpp`] crate (a 0BSD hard fork of the upstream
//! `hidpp` crate that OpenLogi runs in production against these exact devices).
//! HIDra does **not** reimplement HID++ framing here.
//!
//! What this crate adds is the one piece `openlogi-hidpp` leaves to the caller:
//! an implementation of its [`RawHidChannel`] transport trait, backed by
//! [`async-hid`] (hidraw on Linux). That is the seam between "the device speaks
//! HID over hidraw" and "the protocol crate drives a channel".
//!
//! See `docs/spec/hidra-spec.md` §4.2 for why reuse — not reimplementation — is
//! the standing decision.
//!
//! # Hardware
//!
//! Opening a channel requires a real hidraw node, so the *device-facing* half of
//! this crate is exercised against fixtures in [`hidra_core`] (the `Device` test
//! seam), not in-process here. What is unit-tested in this crate, hardware-free,
//! is the report-descriptor probe in [`hidpp_report_support`]: it decides, from
//! the descriptor the kernel exposes, which HID++ report widths a node accepts —
//! the exact distinction (long-only directly-connected devices vs short+long
//! receiver child nodes) that was previously hardcoded.

pub use hidpp;

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_hid::{AsyncHidRead, AsyncHidWrite, DeviceId, DeviceInfo, HidBackend, HidError};
use futures::{StreamExt, lock::Mutex};
use hidpp::channel::{LONG_REPORT_ID, RawHidChannel, SHORT_REPORT_ID};

/// Errors surfaced by the transport layer.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("no hid device matched")]
    NoDevice,
    #[error("enumerating hid devices: {0}")]
    Enumerate(HidError),
    #[error("opening hid device: {0}")]
    Open(HidError),
    #[error("io on hid device: {0}")]
    Io(std::io::Error),
}

impl From<HidError> for TransportError {
    fn from(value: HidError) -> Self {
        Self::Io(std::io::Error::other(value))
    }
}

/// A concrete [`RawHidChannel`] that reads and writes a single hidraw node
/// through [`async-hid`].
///
/// HID++ framing itself is **not** here — the [`hidpp::channel::HidppChannel`]
/// built on top of this is responsible for report `0x10`/`0x11`
/// encoding/decoding and request/response matching. This type only moves raw
/// bytes between the kernel and the protocol crate.
#[derive(Clone)]
pub struct AsyncHidChannel {
    info: DeviceInfo,
    /// `async-hid` read/write methods take `&mut self`, so each endpoint is
    /// held in a futures [`Mutex`] to give [`RawHidChannel`]'s `&self` methods
    /// exclusive access per call. Reader and writer are separate hidraw
    /// endpoints (read and write may proceed independently).
    reader: Arc<Mutex<dyn ReadEnd + Send + Sync>>,
    writer: Arc<Mutex<dyn WriteEnd + Send + Sync>>,
    connected: Arc<AtomicBool>,
    /// The HID++ report widths this node accepts, resolved once at open time
    /// from the node's real report descriptor ([`hidpp_report_support`]):
    /// `(supports_short /* report id 0x10 */, supports_long /* 0x11 */)`.
    ///
    /// Stating the *actual* widths is what makes directly-connected devices
    /// (which expose only the long report) usable: the protocol crate widens
    /// outgoing short messages to long on our behalf, and never sends a short
    /// report the kernel would reject. See [`Self::supports_short_long_hidpp`].
    report_support: (bool, bool),
}

/// The read half of an async-hid endpoint, abstracted so the channel does not
/// have to name the concrete backend handle.
trait ReadEnd: Send + Sync {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> futures::future::BoxFuture<'a, Result<usize, HidError>>;
}

/// The write half of an async-hid endpoint, likewise abstracted.
trait WriteEnd: Send + Sync {
    fn write<'a>(
        &'a mut self,
        report: &'a [u8],
    ) -> futures::future::BoxFuture<'a, Result<(), HidError>>;
}

struct ReaderHandle(async_hid::DeviceReader);
struct WriterHandle(async_hid::DeviceWriter);

impl ReadEnd for ReaderHandle {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> futures::future::BoxFuture<'a, Result<usize, HidError>> {
        Box::pin(async move { self.0.read_input_report(buf).await })
    }
}

impl WriteEnd for WriterHandle {
    fn write<'a>(
        &'a mut self,
        report: &'a [u8],
    ) -> futures::future::BoxFuture<'a, Result<(), HidError>> {
        Box::pin(async move {
            self.0.write_output_report(report).await?;
            Ok(())
        })
    }
}

/// Walk a HID report descriptor and report which HID++ report ids it declares.
///
/// Returns `(has_short, has_long)`, where `has_short` means a report of id
/// [`SHORT_REPORT_ID`] is declared and `has_long` means id [`LONG_REPORT_ID`].
/// This is the probe [`AsyncHidChannel`] uses to learn the widths a node
/// actually accepts, instead of assuming both.
///
/// Only the report **ids** are read (not the per-report field layout), which is
/// exactly the fact the kernel enforces and the protocol crate acts on: it
/// refuses to *send* a report the device will reject, and silently widens a
/// short message to long when only long is available.
///
/// The descriptor is a sequence of items. Each item starts with a prefix byte:
/// the high nibble is the item *tag*, bits `[3:2]` the item *type*
/// (`0`=main, `1`=global, `2`=local), and the low two bits the encoded data
/// length (`0,1,2,4` bytes — `3` encodes `4`). A report id is the *global*
/// item with tag `0x08` (Report ID) and one data byte. Long items — prefix
/// `0x00`, followed by a length byte, a tag/type byte, then that many data
/// bytes — carry the string descriptors and are skipped whole; their length
/// byte is the first byte after the `0x00`.
///
/// (The protocol crate's own descriptor probe instead keys on the vendor *usage*
/// `0xff00:0x0002`. That does not generalise: a directly-connected Logitech
/// device — e.g. the PRO X — declares its long report under page `0xff43`, so a
/// usage-based probe would call it "not HID++" and it would stay offline. The
/// report **id** is the stable convention both the kernel and the protocol
/// framing rely on.)
fn hidpp_report_support(descriptor: &[u8]) -> (bool, bool) {
    const REPORT_ID_TAG: u8 = 0x08;
    const GLOBAL: u8 = 0b01;
    const SHORT_ITEM_SIZES: [usize; 4] = [0, 1, 2, 4];

    let mut has_short = false;
    let mut has_long = false;
    let mut i = 0usize;
    while i < descriptor.len() {
        let prefix = descriptor[i];
        if prefix == 0x00 {
            // Long item: `0x00`, length, tag/type, <length> data bytes.
            let Some(&len) = descriptor.get(i + 1) else {
                break;
            };
            i += 3 + len as usize;
            continue;
        }
        let size = SHORT_ITEM_SIZES[(prefix & 0b11) as usize];
        let (tag, typ) = ((prefix >> 4) & 0x0F, (prefix >> 2) & 0b11);
        let Some(&id) = descriptor.get(i + 1) else {
            break;
        };
        if typ == GLOBAL && tag == REPORT_ID_TAG {
            if id == SHORT_REPORT_ID {
                has_short = true;
            } else if id == LONG_REPORT_ID {
                has_long = true;
            }
        }
        i += 1 + size;
    }
    (has_short, has_long)
}

/// The HID++ report widths a hidraw node accepts, resolved from its report
/// descriptor at open time — `None` when the descriptor cannot be read.
///
/// `async-hid` 0.5.3 exposes the descriptor only indirectly (it reads it while
/// building [`DeviceInfo`]), so we read the kernel's sysfs copy directly:
/// [`DeviceId::DevPath`] on Linux is the node's sysfs device directory, and the
/// descriptor lives at `<sysfs>/device/report_descriptor`.
///
/// The resolution degrades safely: any device whose descriptor can't be read
/// falls back to "both widths" (the receiver child-node case, which is
/// correct), so a missing descriptor never takes a device offline.
#[cfg(target_os = "linux")]
fn probe_report_support(id: &DeviceId) -> Option<(bool, bool)> {
    use std::fs;
    use std::path::Path;

    let DeviceId::DevPath(syspath) = id else {
        return None;
    };
    let descriptor = fs::read(Path::new(syspath).join("device").join("report_descriptor")).ok()?;
    Some(hidpp_report_support(&descriptor))
}

/// Non-Linux backends have no sysfs descriptor: keep the historical assumption
/// that the node accepts both HID++ widths.
#[cfg(not(target_os = "linux"))]
fn probe_report_support(_id: &DeviceId) -> Option<(bool, bool)> {
    None
}

/// A descriptor whose report ids could not be resolved: both HID++ widths.
///
/// Receiver child nodes (`hid-logitech-dj`) declare both the short and the long
/// report, so this is the correct default whenever the probe is unavailable.
const UNSUPPORTED_DESCRIPTOR: (bool, bool) = (true, true);

impl AsyncHidChannel {
    /// Open the first device matching the given vendor/product id, using the
    /// default (hidraw) backend.
    ///
    /// The [`hidpp::channel::HidppChannel`] built on this result must be the
    /// sole consumer of the node: a second manager (Solaar, another instance)
    /// on the same hidraw would conflict — see spec §5 "Concurrency".
    pub async fn open_by_vid_pid(vid: u16, pid: u16) -> Result<Self, TransportError> {
        let backend = HidBackend::default();
        let mut stream = backend
            .enumerate()
            .await
            .map_err(TransportError::Enumerate)?;
        while let Some(device) = stream.next().await {
            if device.vendor_id == vid && device.product_id == pid {
                return Self::from_device(device).await;
            }
        }
        Err(TransportError::NoDevice)
    }

    /// Open a channel from an already-resolved device (the result of an
    /// enumeration the caller performed, e.g. after dedupe by serial).
    pub async fn from_device(device: async_hid::Device) -> Result<Self, TransportError> {
        // Open the two endpoints first (they borrow the device), then take the
        // device identity — `to_device_info` consumes the device.
        let reader = device.open_readable().await.map_err(TransportError::Open)?;
        let writer = device
            .open_writeable()
            .await
            .map_err(TransportError::Open)?;
        let info = device.to_device_info();
        let report_support = probe_report_support(&info.id).unwrap_or(UNSUPPORTED_DESCRIPTOR);
        Ok(Self {
            info,
            reader: Arc::new(Mutex::new(ReaderHandle(reader))),
            writer: Arc::new(Mutex::new(WriterHandle(writer))),
            connected: Arc::new(AtomicBool::new(true)),
            report_support,
        })
    }

    /// The device identity this channel is bound to.
    #[must_use]
    pub fn device_info(&self) -> &DeviceInfo {
        &self.info
    }

    /// The vendor id of the bound device.
    #[must_use]
    pub fn vendor_id(&self) -> u16 {
        self.info.vendor_id
    }

    /// The product id of the bound device.
    #[must_use]
    pub fn product_id(&self) -> u16 {
        self.info.product_id
    }
}

#[async_trait::async_trait]
impl RawHidChannel for AsyncHidChannel {
    fn vendor_id(&self) -> u16 {
        self.info.vendor_id
    }

    fn product_id(&self) -> u16 {
        self.info.product_id
    }

    async fn write_report(&self, report: &[u8]) -> Result<usize, Box<dyn Error + Sync + Send>> {
        let mut writer = self.writer.lock().await;
        writer
            .write(report)
            .await
            .map_err(|e: HidError| -> Box<dyn Error + Sync + Send> {
                Box::new(TransportError::from(e))
            })?;
        Ok(report.len())
    }

    async fn read_report(&self, buf: &mut [u8]) -> Result<usize, Box<dyn Error + Sync + Send>> {
        let mut reader = self.reader.lock().await;
        match reader.read(buf).await {
            Ok(n) => Ok(n),
            Err(e) => {
                // Mark the link down; the channel's read loop races this
                // against the close signal and consults [`Self::is_connected`].
                self.connected.store(false, Ordering::Relaxed);
                Err(Box::new(TransportError::from(e)) as Box<dyn Error + Sync + Send>)
            }
        }
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    fn supports_short_long_hidpp(&self) -> Option<(bool, bool)> {
        // The widths this node actually accepts, resolved from its report
        // descriptor in [`Self::from_device`]. Answering from real data (rather
        // than assuming both) is what makes directly-connected devices work:
        // the PRO X, for example, exposes only the long report — the kernel
        // rejects a short report with EPIPE — and the protocol crate widens
        // outgoing short messages to long on our behalf once we say so.
        Some(self.report_support)
    }

    async fn get_report_descriptor(
        &self,
        _buf: &mut [u8],
    ) -> Result<usize, Box<dyn Error + Sync + Send>> {
        // Unreachable: [`Self::supports_short_long_hidpp`] answers `Some` (the
        // widths the descriptor declares), so the protocol crate never asks
        // for the raw descriptor here — it was already read once at open time
        // in [`probe_report_support`]. Kept as a hard error so a future caller
        // cannot silently get a bogus read.
        Err(Box::new(TransportError::NoDevice) as Box<dyn Error + Sync + Send>)
    }
}

// ---- Hardware-free tests ------------------------------------------------
//
// These exercise the report-descriptor probe that decides which HID++ report
// widths a node accepts. The two large fixtures are the *real* descriptors
// captured from the user's devices, so a regression in the parser is caught
// against the exact bytes the kernel exposes — no hardware needed in CI:
//
// * `PROX_DESCRIPTOR` — the PRO X, connected directly (its own USB HID
//   interface under `hid-generic`). It declares the long report (0x11) but not
//   the short (0x10): the kernel rejects a short write with EPIPE. The channel
//   must advertise long-only so the protocol crate widens outgoing short
//   messages — the fix for the PRO X being classified offline.
// * `G502_DESCRIPTOR` — the G502 X receiver child node (synthesised by
//   `hid-logitech-dj`), which declares both widths.
#[cfg(test)]
mod tests {
    use super::*;

    /// Real PRO X report descriptor (long-only HID++), 384 bytes from the
    /// directly-connected headset node.
    const PROX_DESCRIPTOR: &[u8] = &[
        5, 12, 9, 1, 161, 1, 133, 1, 9, 233, 9, 234, 117, 1, 149, 2, 21, 0, 37, 1, 129, 2, 117, 6,
        149, 1, 129, 3, 117, 24, 129, 3, 192, 6, 67, 255, 10, 2, 2, 161, 1, 133, 17, 149, 19, 117,
        8, 38, 255, 0, 9, 2, 129, 0, 9, 2, 145, 0, 192, 6, 0, 255, 9, 1, 161, 1, 9, 10, 161, 2,
        133, 255, 149, 1, 117, 32, 9, 11, 23, 1, 0, 0, 128, 39, 255, 255, 255, 127, 129, 2, 192, 9,
        34, 161, 2, 133, 144, 9, 51, 117, 8, 21, 0, 38, 255, 0, 129, 2, 9, 52, 129, 2, 5, 1, 9, 59,
        117, 16, 39, 255, 255, 0, 0, 129, 2, 6, 0, 255, 9, 10, 161, 2, 5, 10, 25, 1, 41, 10, 149,
        10, 117, 8, 38, 255, 0, 129, 2, 192, 192, 6, 0, 255, 9, 34, 161, 2, 133, 144, 9, 51, 149,
        1, 145, 2, 9, 52, 145, 2, 5, 1, 9, 59, 117, 16, 39, 255, 255, 0, 0, 145, 2, 6, 0, 255, 9,
        10, 161, 2, 5, 10, 25, 1, 41, 10, 149, 10, 117, 8, 38, 255, 0, 145, 2, 192, 192, 6, 0, 255,
        9, 34, 161, 2, 133, 196, 9, 51, 149, 1, 129, 2, 9, 52, 129, 2, 5, 1, 9, 59, 117, 16, 39,
        255, 255, 0, 0, 129, 2, 6, 0, 255, 9, 10, 161, 2, 5, 10, 25, 1, 41, 59, 149, 59, 117, 8,
        38, 255, 0, 129, 2, 192, 192, 6, 0, 255, 9, 34, 161, 2, 133, 196, 9, 51, 149, 1, 145, 2, 9,
        52, 145, 2, 5, 1, 9, 59, 117, 16, 39, 255, 255, 0, 0, 145, 2, 6, 0, 255, 9, 10, 161, 2, 5,
        10, 25, 1, 41, 59, 149, 59, 117, 8, 38, 255, 0, 145, 2, 192, 192, 6, 0, 255, 9, 12, 161, 2,
        133, 255, 5, 1, 9, 59, 149, 1, 177, 2, 9, 58, 161, 2, 5, 10, 25, 1, 41, 62, 149, 62, 177,
        2, 192, 192, 6, 0, 255, 9, 12, 161, 2, 133, 226, 5, 1, 9, 59, 149, 1, 129, 2, 9, 58, 161,
        2, 5, 10, 25, 1, 41, 62, 149, 62, 129, 2, 192, 192, 192,
    ];

    /// Real G502 X receiver child-node report descriptor (short+long HID++).
    const G502_DESCRIPTOR: &[u8] = &[
        5, 1, 9, 6, 161, 1, 133, 1, 149, 8, 117, 1, 21, 0, 37, 1, 5, 7, 25, 224, 41, 231, 129, 2,
        149, 6, 117, 8, 21, 0, 38, 255, 0, 5, 7, 25, 0, 42, 255, 0, 129, 0, 133, 14, 5, 8, 149, 5,
        117, 1, 21, 0, 37, 1, 25, 1, 41, 5, 145, 2, 149, 1, 117, 3, 145, 1, 192, 5, 1, 9, 2, 161,
        1, 133, 2, 9, 1, 161, 0, 5, 9, 25, 1, 41, 16, 21, 0, 37, 1, 149, 16, 117, 1, 129, 2, 5, 1,
        22, 1, 128, 38, 255, 127, 117, 16, 149, 2, 9, 48, 9, 49, 129, 6, 21, 129, 37, 127, 117, 8,
        149, 1, 9, 56, 129, 6, 5, 12, 10, 56, 2, 149, 1, 129, 6, 192, 192, 5, 12, 9, 1, 161, 1,
        133, 3, 117, 16, 149, 2, 21, 1, 38, 255, 2, 25, 1, 42, 255, 2, 129, 0, 192, 6, 0, 255, 9,
        1, 161, 1, 133, 16, 117, 8, 149, 6, 21, 0, 38, 255, 0, 9, 1, 129, 0, 9, 1, 145, 0, 192, 6,
        0, 255, 9, 2, 161, 1, 133, 17, 117, 8, 149, 19, 21, 0, 38, 255, 0, 9, 2, 129, 0, 9, 2, 145,
        0, 192, 6, 0, 255, 9, 4, 161, 1, 133, 32, 117, 8, 149, 14, 21, 0, 38, 255, 0, 9, 65, 129,
        0, 9, 65, 145, 0, 133, 33, 149, 31, 21, 0, 38, 255, 0, 9, 66, 129, 0, 9, 66, 145, 0, 192,
    ];

    /// A report-id global item (`0x85`, id) under a vendor usage page
    /// (`0x06 0x00ff`), so the parser sees a single declared report id.
    const fn rid_page_item(id: u8) -> [u8; 5] {
        [0x06, 0x00, 0xff, 0x85, id]
    }

    #[test]
    fn real_prox_descriptor_is_long_only() {
        // The bug this fixes: a directly-connected device exposes only the
        // long report.
        assert_eq!(hidpp_report_support(PROX_DESCRIPTOR), (false, true));
    }

    #[test]
    fn real_g502_child_descriptor_is_short_and_long() {
        // A receiver child node declares both widths.
        assert_eq!(hidpp_report_support(G502_DESCRIPTOR), (true, true));
    }

    #[test]
    fn descriptor_with_only_long_id_reports_long_only() {
        assert_eq!(
            hidpp_report_support(&rid_page_item(LONG_REPORT_ID)),
            (false, true)
        );
    }

    #[test]
    fn descriptor_with_both_ids_reports_both() {
        let both = [
            rid_page_item(SHORT_REPORT_ID),
            rid_page_item(LONG_REPORT_ID),
        ]
        .concat();
        assert_eq!(hidpp_report_support(&both), (true, true));
    }

    #[test]
    fn descriptor_with_other_ids_only_reports_neither() {
        // A report id that is not one of the HID++ ids is ignored.
        assert_eq!(hidpp_report_support(&rid_page_item(0x01)), (false, false));
    }

    #[test]
    fn empty_descriptor_reports_neither() {
        assert_eq!(hidpp_report_support(&[]), (false, false));
    }

    /// `probe_report_support` reads the descriptor from the sysfs path behind
    /// `DeviceId::DevPath`; an absent file degrades to `None` (the caller then
    /// falls back to "both widths"). Only meaningful where `DevPath` exists.
    #[cfg(target_os = "linux")]
    #[test]
    fn probe_report_support_reads_from_sysfs_path() {
        use async_hid::DeviceId;

        let dir = std::env::temp_dir().join(format!("hidra-hidpp-test-{}", std::process::id()));
        let devdir = dir.join("device");
        std::fs::create_dir_all(&devdir).unwrap();
        std::fs::write(devdir.join("report_descriptor"), PROX_DESCRIPTOR).unwrap();
        let id = DeviceId::DevPath(dir.clone());

        // The Linux implementation reads the descriptor from the sysfs path.
        assert_eq!(probe_report_support(&id), Some((false, true)));

        let missing = dir.join("does-not-exist");
        assert_eq!(probe_report_support(&DeviceId::DevPath(missing)), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
