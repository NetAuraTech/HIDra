//! The **real-hardware** device-side remap transport (ticket #17): the raw
//! GKEY divert write, the typed Button-Spy / Onboard-Profiles features, and
//! the live spy event stream.
//!
//! This is the hardware half of [`super`]: it opens real hidraw nodes through
//! the [`transport`](crate::detection::transport) `NodeAccess` seam and is
//! **not** exercised in CI (no hidraw in a container) — the decode engines it
//! drives are unit-tested against the in-memory `Device` fake, and this
//! adapter is verified on the host (`hidra gkey …`, `hidra button …`,
//! `hidra discover`).
//!
//! # Why two paths
//!
//! - The **GKEY divert** (`0x8010` fn `0x20`) has **no typed feature** in
//!   openlogi-hidpp's registry (`0x8010 "GamingGKeys"` is name-only), so it
//!   goes through the raw `HidppChannel::send_v20` path — the same way Solaar
//!   writes it (`write_fnid=0x20`, value `0x01`/`0x00`).
//! - The **Button-Spy** (`0x8110`) and **Onboard Profiles** (`0x8100`) have
//!   typed implementations (`MouseButtonSpyFeature`, `OnboardProfilesFeature`)
//!   reachable via the root feature lookup, so they use the typed API — and
//!   the spy's event stream rides the feature's own `EmittingFeature::listen()`
//!   receiver.

use std::sync::Arc;

use hidpp::feature::EmittingFeature;
use hidpp::feature::mouse_button_spy::{MouseButtonSpyEvent, MouseButtonSpyFeature};
use hidpp::feature::onboard_profiles::{OnboardMode, OnboardProfilesFeature};
use hidpp::nibble::U4;
use hidpp::protocol::v20::{Message, MessageHeader};

use crate::detection::transport::NodeAccess;

use super::gkey::{DIVERT_ON, FN_DIVERT};
use super::rearm::RearmPush;
use super::spy::{FEATURE_BUTTON_SPY, FEATURE_ONBOARD_PROFILES};

/// The GKEY feature id (name-only in openlogi-hidpp's registry — the raw path).
pub const GKEY_FEATURE: u16 = 0x8010;

/// Resolve the feature-table index of feature id `id` on a node (the root
/// lookup — feature indexes are firmware-dependent, never hardcoded).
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

/// Write the GKEY divert (`0x8010` fn `0x20` ← `value`) through the raw
/// channel path — no typed feature exists for `0x8010` in openlogi-hidpp.
pub async fn write_gkey_divert(node: &NodeAccess, value: u8) -> Result<(), String> {
    let index = feature_index(node, GKEY_FEATURE)
        .await
        .ok_or_else(|| format!("GKEY {GKEY_FEATURE:#06x} not present on the node"))?;
    let header = MessageHeader {
        device_index: node.device_index,
        feature_index: index,
        function_id: U4::from_lo(FN_DIVERT),
        software_id: node.channel().get_sw_id(),
    };
    node.channel()
        .send_v20(Message::Short(header, [value, 0, 0]))
        .await
        .map(|_| ())
        .map_err(|e| format!("GKEY divert write failed: {e}"))
}

/// The `0x8110` MOUSE BUTTON SPY feature instance on a node, if present.
pub async fn button_spy(node: &NodeAccess) -> Option<Arc<MouseButtonSpyFeature>> {
    node.feature::<MouseButtonSpyFeature>().await
}

/// The `0x8100` ONBOARD PROFILES feature instance on a node, if present.
pub async fn onboard_profiles(node: &NodeAccess) -> Option<Arc<OnboardProfilesFeature>> {
    node.feature::<OnboardProfilesFeature>().await
}

/// Re-arm one Device's device-side remaps over the real transport: the owed
/// pushes (divert / spy mapping / host mode) written on the node's live
/// Channel.
///
/// The divert write rides the raw `send_v20` path (no typed `0x8010`
/// feature); the spy mapping and the mode write use the typed features. The
/// divert write is **unconditional** — the divert state resets on every
/// re-enumeration (research r1-A §1.2, r2 §2.3) and cannot be read back; the
/// spy pushes are only ever owed when a mapping was learned (the engine
/// decides, [`super::rearm::rearm_pushes`]). There is **no spy-start push**:
/// starting the Button-Spy while the mouse is a standing input device silences
/// its clicks (the hardware incident — see the `rearm` module docs).
pub async fn rearm_node(node: &NodeAccess, pushes: &[RearmPush]) -> Result<(), String> {
    for push in pushes {
        match push {
            RearmPush::GkeyDivert => write_gkey_divert(node, DIVERT_ON).await?,
            RearmPush::SpyMapping(mapping) => {
                let spy = button_spy(node)
                    .await
                    .ok_or_else(|| format!("BUTTON SPY {FEATURE_BUTTON_SPY:#06x} not present"))?;
                spy.set_mapping(mapping)
                    .await
                    .map_err(|e| format!("spy mapping write failed: {e}"))?;
            }
            RearmPush::SpyHostMode => {
                let onboard = onboard_profiles(node).await.ok_or_else(|| {
                    format!("ONBOARD PROFILES {FEATURE_ONBOARD_PROFILES:#06x} not present")
                })?;
                onboard
                    .set_mode(OnboardMode::Host)
                    .await
                    .map_err(|e| format!("host-mode write failed: {e}"))?;
            }
        }
    }
    Ok(())
}

/// The live spy event stream of one `hidra discover` run: the feature's
/// receiver **plus** the `Arc<MouseButtonSpyFeature>` that owns it.
///
/// The feature's `EventSource` holds a `MessageListenerGuard` that keeps the
/// report listener registered on the channel — while it lives. Dropping the
/// feature unregisters the listener and every receiver it handed out goes
/// silent, so the stream and the feature must die together. Owning both in one
/// struct makes that pairing a compile-time guarantee: no caller can hold the
/// receiver without keeping the listener (and its guard) alive.
pub struct DiscoverStream {
    events: async_channel::Receiver<MouseButtonSpyEvent>,
    /// Keeps the listener guard (and the feature's cache entry) alive for as
    /// long as `events` is usable. Field name marks it as a lifetime anchor.
    _spy: Arc<MouseButtonSpyFeature>,
    /// Whether the flow has already stopped the spy on the device (the
    /// device-side stop is what keeps the mouse's buttons working after the
    /// flow — see [`Self::stop`]).
    stopped: bool,
}

impl DiscoverStream {
    /// Receive the next decoded spy event (same semantics as
    /// [`async_channel::Receiver::recv`]: errors once every sender is gone).
    pub fn recv(&self) -> async_channel::Recv<'_, MouseButtonSpyEvent> {
        self.events.recv()
    }

    /// Stop the spy on the device (`0x8110` fn `0x02`), so the mouse reports
    /// its buttons normally again the moment the discovery flow ends.
    ///
    /// The standing re-arm never starts the spy, but this flow does — and a
    /// Button-Spy left active silences the mouse's clicks (the hardware
    /// incident). Every flow exit (success, error, Ctrl-C) must therefore
    /// call this before the stream drops; it is idempotent (a second call is
    /// a no-op), and dropping the stream without stopping leaves the device
    /// in spy mode until the next replug.
    pub async fn stop(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        self._spy
            .stop_spy()
            .await
            .map_err(|e| format!("spy stop failed: {e}"))
    }
}

/// The `hidra discover` guided flow over the real transport: start the spy,
/// read the held-slot masks the user produces, and learn the slot↔button map
/// of **this** mouse (the engine half is [`super::discover`], unit-tested).
///
/// Returns the live spy event stream (a [`DiscoverStream`] that keeps the
/// feature — and thus its listener guard — alive); the interactive prompts
/// live in the CLI (`hidra discover`), which feeds each mask into the pure
/// engine. The caller **must** call [`DiscoverStream::stop`] when the flow
/// ends (success, error, or Ctrl-C): the spy started here is the only place
/// the spy ever runs, and leaving it active silences the mouse's clicks.
///
/// # Why the stream owns the feature
///
/// [`NodeAccess::feature`] builds the typed instance on a throwaway
/// `hidpp::device::Device`, whose feature cache dies with it — the returned
/// `Arc` is the only thing keeping the instance (and its
/// `MessageListenerGuard`) registered. Returning only the receiver used to
/// drop that `Arc` here, unregistering the listener at once: the returned
/// receiver never saw a single event and `hidra discover` failed with "the spy
/// stream closed" on real hardware. The write paths ([`rearm_node`]) are not
/// affected — they finish their writes before the feature drops.
pub async fn discover_slots(node: &NodeAccess) -> Result<DiscoverStream, String> {
    let spy = button_spy(node)
        .await
        .ok_or_else(|| format!("BUTTON SPY {FEATURE_BUTTON_SPY:#06x} not present"))?;
    spy.start_spy()
        .await
        .map_err(|e| format!("spy start failed: {e}"))?;
    Ok(DiscoverStream {
        events: spy.listen(),
        _spy: spy,
        stopped: false,
    })
}

/// Read the spy's current mapping (fn 0x03) — the device's own slot table
/// (one byte per slot, `0` = disabled). After a replug this reads zeros: the
/// mapping resets, which is why the re-arm re-pushes it unconditionally.
pub async fn read_spy_mapping(node: &NodeAccess) -> Result<Vec<u8>, String> {
    let spy = button_spy(node)
        .await
        .ok_or_else(|| format!("BUTTON SPY {FEATURE_BUTTON_SPY:#06x} not present"))?;
    let count = spy
        .get_button_count()
        .await
        .map_err(|e| format!("spy count read failed: {e}"))?;
    spy.get_mapping(count)
        .await
        .map_err(|e| format!("spy mapping read failed: {e}"))
}
