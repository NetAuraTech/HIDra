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
//! Opening a channel requires a real hidraw node, so this crate is exercised
//! against fixtures in [`hidra_core`] (the `Device` test seam), not in-process
//! here. The tests in this crate are hardware-free: they prove the adapter is a
//! valid [`RawHidChannel`] and that the report descriptor probe is bypassed.

pub use hidpp;

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_hid::{AsyncHidRead, AsyncHidWrite, DeviceInfo, HidBackend, HidError};
use futures::{lock::Mutex, StreamExt};
use hidpp::channel::{RawHidChannel, SHORT_REPORT_ID};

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
        Self::Io(std::io::Error::new(std::io::ErrorKind::Other, value))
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
}

/// The read half of an async-hid endpoint, abstracted so the channel does not
/// have to name the concrete backend handle.
trait ReadEnd: Send + Sync {
    fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> futures::future::BoxFuture<'a, Result<usize, HidError>>;
}

/// The write half of an async-hid endpoint, likewise abstracted.
trait WriteEnd: Send + Sync {
    fn write<'a>(&'a mut self, report: &'a [u8]) -> futures::future::BoxFuture<'a, Result<(), HidError>>;
}

struct ReaderHandle(async_hid::DeviceReader);
struct WriterHandle(async_hid::DeviceWriter);

impl ReadEnd for ReaderHandle {
    fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> futures::future::BoxFuture<'a, Result<usize, HidError>> {
        Box::pin(async move { self.0.read_input_report(buf).await })
    }
}

impl WriteEnd for WriterHandle {
    fn write<'a>(&'a mut self, report: &'a [u8]) -> futures::future::BoxFuture<'a, Result<(), HidError>> {
        Box::pin(async move {
            self.0.write_output_report(report).await?;
            Ok(())
        })
    }
}

impl AsyncHidChannel {
    /// Open the first device matching the given vendor/product id, using the
    /// default (hidraw) backend.
    ///
    /// The [`hidpp::channel::HidppChannel`] built on this result must be the
    /// sole consumer of the node: a second manager (Solaar, another instance)
    /// on the same hidraw would conflict — see spec §5 "Concurrency".
    pub async fn open_by_vid_pid(vid: u16, pid: u16) -> Result<Self, TransportError> {
        let backend = HidBackend::default();
        let mut stream = backend.enumerate().await.map_err(TransportError::Enumerate)?;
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
        let writer = device.open_writeable().await.map_err(TransportError::Open)?;
        let info = device.to_device_info();
        Ok(Self {
            info,
            reader: Arc::new(Mutex::new(ReaderHandle(reader))),
            writer: Arc::new(Mutex::new(WriterHandle(writer))),
            connected: Arc::new(AtomicBool::new(true)),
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

    async fn write_report(
        &self,
        report: &[u8],
    ) -> Result<usize, Box<dyn Error + Sync + Send>> {
        let mut writer = self.writer.lock().await;
        writer
            .write(report)
            .await
            .map_err(|e: HidError| -> Box<dyn Error + Sync + Send> {
                Box::new(TransportError::from(e))
            })?;
        Ok(report.len())
    }

    async fn read_report(
        &self,
        buf: &mut [u8],
    ) -> Result<usize, Box<dyn Error + Sync + Send>> {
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
        // Logitech child nodes (the hidraw nodes `hid-logitech-dj` creates for
        // a paired device) declare both the short (0x10, 7 B) and long (0x11,
        // 20 B) HID++ reports. Stating this directly lets the protocol crate
        // skip reading the HID report descriptor, which `async-hid` 0.5.3 does
        // not expose on hidraw (see the upstream tracking issue).
        Some((SHORT_REPORT_ID == 0x10, true))
    }

    async fn get_report_descriptor(
        &self,
        _buf: &mut [u8],
    ) -> Result<usize, Box<dyn Error + Sync + Send>> {
        // Unreachable on hidraw: [`Self::supports_short_long_hidpp`] answers
        // `Some`, so the protocol crate never probes the descriptor. Kept as a
        // hard error so a future caller cannot silently get a bogus read.
        Err(Box::new(TransportError::NoDevice) as Box<dyn Error + Sync + Send>)
    }
}
