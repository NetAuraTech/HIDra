//! Finding the captured devices: which `/dev/input/event*` nodes belong to the
//! managed Logitech Devices (ticket #16).
//!
//! The capture path grabs the **standard-input** event nodes of the managed
//! Devices: the G915's keyboard node (its standard keys have no HID++ remap
//! route — ADR-0002) and the G502 X's pointer node(s). Nodes are matched by
//! their kernel `input_id` (bus/vendor/product), the same identifiers the
//! Detection engine matches on the hidraw side (spec §2).
//!
//! This is hardware-only code (it reads `/sys/class/input`); CI never runs it.

use std::path::Path;

use evdev::{Device, InputId};

/// The managed Logitech USB product ids that carry standard input (spec §2):
/// the G915 keyboard (`c33e` wired / `407C` wireless) and the G502 X mouse
/// (`c095` wired / `4099` wireless). The PRO X is a headset — no input node.
const CAPTURED_PIDS: &[u16] = &[0xc33e, 0x407c, 0xc095, 0x4099];

/// The Logitech USB vendor id.
const LOGITECH_VID: u16 = 0x046d;

/// One event node found for a captured device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedNode {
    /// The `/dev/input/eventN` path to open and grab.
    pub path: std::path::PathBuf,
    /// The device name as the kernel reports it (e.g. "Logitech G915 ...").
    pub name: String,
    /// Whether the node is a keyboard (`ID_INPUT_KEYBOARD` semantics: it
    /// declares `EV_KEY` codes below the mouse button range).
    pub is_keyboard: bool,
    /// The kernel product id the node reports.
    pub product: u16,
}

impl CapturedNode {
    /// Whether this node's input_id belongs to a captured Logitech device.
    fn matches(input_id: &InputId) -> bool {
        input_id.vendor() == LOGITECH_VID && CAPTURED_PIDS.contains(&input_id.product())
    }
}

/// Enumerate the managed Devices' event nodes under `/dev/input` by opening
/// each node and reading its `input_id` (the only reliable way to know a
/// node's vendor/product without parsing sysfs by hand).
///
/// Non-Logitech nodes are skipped silently (opening them may fail — that is
/// fine, they are not ours). Nodes that fail to open are skipped too.
pub fn enumerate_captured_nodes(dev_input: &Path) -> Vec<CapturedNode> {
    let mut nodes = Vec::new();
    let Ok(entries) = std::fs::read_dir(dev_input) else {
        return nodes;
    };
    let mut paths: Vec<_> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort(); // stable order (event0, event1, …)
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("event") {
            continue;
        }
        let Ok(device) = Device::open(&path) else {
            continue; // not ours / not accessible
        };
        let input_id = device.input_id();
        if !CapturedNode::matches(&input_id) {
            continue;
        }
        // Keyboard vs pointer: the kernel's own classification — a node that
        // declares the mouse-relative axes (REL_X/REL_Y) is a pointer; a node
        // that declares keys but no relative axes is a keyboard.
        let is_pointer = device
            .supported_relative_axes()
            .is_some_and(|axes| axes.contains(evdev::RelativeAxisCode::REL_X));
        nodes.push(CapturedNode {
            path,
            name: device.name().unwrap_or("unknown").to_string(),
            is_keyboard: !is_pointer,
            product: input_id.product(),
        });
    }
    nodes
}

/// The default `/dev/input` directory.
#[must_use]
pub fn dev_input_dir() -> std::path::PathBuf {
    Path::new("/dev/input").to_path_buf()
}
