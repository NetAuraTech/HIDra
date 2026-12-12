//! Crash safety (the load-bearing test of ticket #16, ADR-0002):
//! `kill -9` the Core while it holds an exclusive evdev grab → the kernel
//! releases the grab (and destroys the uinput device) when the process dies,
//! so the input nodes are usable again **immediately** — no user-space
//! cleanup, no dead keyboard.
//!
//! Mechanism (r1-B §2.1/§2.4, kernel sources cited there):
//! - `EVIOCGRAB(1)` makes the grab **exclusive** — a second grab from another
//!   client fails with `EBUSY` while it is held;
//! - the grab is released on **fd close**, and a killed process has all its
//!   fds closed by the kernel (`evdev_release` → `evdev_ungrab`);
//! - the uinput virtual device is destroyed on fd close
//!   (`uinput_release` → `uinput_destroy_device`).
//!
//! The test spawns a **helper process** (this same binary, the
//! [`hold_grab_and_block`] ignored test) that creates a synthetic uinput
//! device, grabs its event node, and blocks. The parent then:
//!
//! 1. verifies the grab is really held (a second grab fails `EBUSY`);
//! 2. `kill -9`s the helper;
//! 3. asserts the node is usable again **immediately**: a fresh grab of a
//!    newly-created synthetic device succeeds, and (when
//!    `$HIDRA_TEST_EVENT_NODE` names a real evdev node — the hardware
//!    validation path) that exact node can be grabbed again at once.
//!
//! **Skips cleanly with a loud message when `/dev/uinput` is not available**
//! (plain CI containers): the crash guarantee is a kernel property; this test
//! proves it wherever the kernel exposes uinput.
//!
//! Run the hardware variant against a real node you may grab:
//!
//! ```sh
//! HIDRA_TEST_EVENT_NODE=/dev/input/eventX cargo test -p hidra-core \
//!     --test crash_safety -- --nocapture
//! ```

use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use evdev::{AttributeSet, Device, KeyCode, RelativeAxisCode};

/// Whether `/dev/uinput` is usable right now (writable for this process).
fn uinput_available() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")
        .is_ok()
}

/// A synthetic input device the test owns (keys + relative axes declared, so
/// its event node is a full-featured evdev device).
fn make_virtual_device(name: &str) -> evdev::uinput::VirtualDevice {
    let mut keys = AttributeSet::default();
    keys.insert(KeyCode::KEY_A);
    keys.insert(KeyCode::KEY_B);
    let mut axes = AttributeSet::default();
    axes.insert(RelativeAxisCode::REL_X);
    axes.insert(RelativeAxisCode::REL_Y);
    evdev::uinput::VirtualDevice::builder()
        .unwrap()
        .name(name)
        .with_keys(&keys)
        .unwrap()
        .with_relative_axes(&axes)
        .unwrap()
        .build()
        .unwrap()
}

/// Find the `/dev/input/eventN` node of a virtual device by its name.
fn event_node_of(device_name: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir("/dev/input").ok()?;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !file_name.starts_with("event") {
            continue;
        }
        let Ok(device) = Device::open(&path) else {
            continue; // not accessible — not ours to judge
        };
        if device.name() == Some(device_name) {
            return Some(path);
        }
    }
    None
}

/// Wait until `probe` returns `Some`, or time out.
fn wait_for<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(v) = probe() {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// The helper's job: create a synthetic uinput device, **grab** its event
/// node, print the node path, and block forever (until killed).
///
/// Spawned by [`grab_is_released_when_the_grabbing_process_is_killed`] via
/// `--ignored --exact`; runs as a normal test when invoked that way, and is
/// `#[ignore]`d so `cargo test` never blocks on it.
#[test]
#[ignore]
fn hold_grab_and_block() {
    // Only the spawned helper runs this; a plain `cargo test -- --ignored`
    // without the env marker exits instead of blocking a CI job.
    if std::env::var_os("HIDRA_GRAB_PROBE").is_none() {
        eprintln!("SKIP: hold_grab_and_block runs only as the crash-safety helper");
        return;
    }
    let _device = make_virtual_device("hidra-grab-probe");
    let node = wait_for(Duration::from_secs(5), || event_node_of("hidra-grab-probe")).expect(
        "the virtual device's event node appears \
             (if it does not, the user cannot open event nodes — run as a user \
             in the `input` group)",
    );
    let mut device = Device::open(&node).expect("open the event node");
    device.grab().expect("EVIOCGRAB(1)");
    // Report the grabbed node to the parent, then hold it until killed.
    println!("GRABBED {}", node.display());
    loop {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whether a **synthetic uinput device's** event node would be openable by
/// this process. The node is created by devtmpfs/udev as `root:input` with
/// no uaccess ACL (a virtual input device has no logind seat), so on a host
/// where the user is not in the `input` group the node exists but cannot be
/// opened — even though the HIDra udev rule makes the *physical* Logitech
/// nodes openable. The production path never re-opens its own uinput node
/// (the held fd is enough to inject), so this only limits the test: degrade
/// to a loud skip in that case (same spirit as the `/dev/uinput` check).
fn synthetic_event_node_openable() -> bool {
    let _device = make_virtual_device("hidra-crash-safety-probe");
    wait_for(Duration::from_secs(3), || {
        event_node_of("hidra-crash-safety-probe")
    })
    .map(|node| Device::open(&node).is_ok())
    .unwrap_or(false)
}

#[test]
fn grab_is_released_when_the_grabbing_process_is_killed() {
    if !uinput_available() {
        eprintln!(
            "SKIP (loud): /dev/uinput is not available in this environment — \
             the crash-safety test needs a kernel with uinput (CONFIG_INPUT_UINPUT) \
             and write access to /dev/uinput. The grab-release-on-process-death \
             guarantee (ADR-0002, r1-B §2.1) is a kernel property; run this test \
             on hardware or in a container with --device /dev/uinput to prove it."
        );
        return;
    }
    if !synthetic_event_node_openable() {
        eprintln!(
            "SKIP (loud): /dev/uinput is writable but no /dev/input/event* node \
             is openable by this user — the synthetic device's node is created \
             root:input with no uaccess ACL (a virtual input device has no logind \
             seat). Run this test as a user in the `input` group, or on hardware \
             with HIDRA_TEST_EVENT_NODE, to prove the grab-release-on-process-death \
             guarantee (ADR-0002, r1-B §2.1)."
        );
        return;
    }

    // 1. Spawn the helper: it creates a synthetic device, grabs its event
    //    node, and blocks.
    let exe = std::env::current_exe().expect("the test binary");
    let mut child: Child = Command::new(exe)
        .args(["--ignored", "--exact", "hold_grab_and_block", "--nocapture"])
        .env("HIDRA_GRAB_PROBE", "1")
        .stdout(Stdio::piped())
        // The helper's stderr is kept (not nulled) so a panic in the helper
        // is diagnosable instead of being swallowed.
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the grab helper");

    // Wait for the helper to report the node it grabbed (read raw bytes with
    // a deadline — a blocking line iterator could hang the test forever if
    // the helper dies early).
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut buf = Vec::new();
    let grabbed = wait_for(Duration::from_secs(10), || {
        let mut byte = [0u8; 1];
        match stdout.read(&mut byte) {
            Ok(0) | Err(_) => None,
            Ok(_) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' {
                    let line = String::from_utf8_lossy(&buf).trim().to_string();
                    buf.clear();
                    line.strip_prefix("GRABBED ").map(String::from)
                } else {
                    None
                }
            }
        }
    });
    let Some(node) = grabbed else {
        let mut helper_msg = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut helper_msg);
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!(
            "the grab helper never reported a grabbed node (helper stderr: {})",
            if helper_msg.trim().is_empty() {
                "<empty>".to_string()
            } else {
                helper_msg
            }
        );
    };
    let node = std::path::Path::new(&node);

    // 2. The grab is really held: a second exclusive grab from this process
    //    fails (EBUSY) while the helper lives. (If the node cannot even be
    //    opened here, the helper still holds *a* grab until it dies — the
    //    EBUSY check below covers the case where it can.)
    if let Ok(mut d) = Device::open(node) {
        match d.grab() {
            Ok(()) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "a second grab succeeded while the helper held one — the grab is not exclusive"
                );
            }
            Err(e) => assert_eq!(
                e.raw_os_error(),
                Some(libc_ebusy()),
                "the second grab must fail with EBUSY (got {e:?})"
            ),
        }
    }

    // 3. kill -9 the Core-equivalent: the kernel closes its fds, releasing
    //    the grab and destroying the uinput device.
    child.kill().expect("kill -9 the helper");
    child.wait().expect("reap the helper");

    // 4. The node is usable again **immediately**: the synthetic device was
    //    destroyed with the helper (its node is gone), and — the load-bearing
    //    part — the input subsystem accepts a fresh grab at once. When
    //    $HIDRA_TEST_EVENT_NODE names a real node (hardware validation), that
    //    exact node must be grabbable again right now.
    if let Ok(real_node) = std::env::var("HIDRA_TEST_EVENT_NODE") {
        let real_node = std::path::Path::new(&real_node);
        let mut device = wait_for(Duration::from_secs(2), || Device::open(real_node).ok())
            .unwrap_or_else(|| {
                panic!("{real_node:?} must be usable again immediately after the kill -9")
            });
        device.grab().unwrap_or_else(|e| {
            panic!("the real node must be grabbable again immediately (got {e:?})")
        });
        device.ungrab().expect("ungrab the real node");
    } else {
        // Synthetic path: a brand-new uinput device + grab must succeed at
        // once — proof the kernel tore the grabbed device down with the
        // process and nothing is blocked.
        let _device = make_virtual_device("hidra-after-kill");
        let node2 = wait_for(Duration::from_secs(5), || event_node_of("hidra-after-kill"))
            .expect("a fresh uinput device appears after the kill -9");
        let mut device = Device::open(&node2).expect("open the fresh node");
        device
            .grab()
            .expect("the input subsystem accepts a fresh grab immediately after the kill -9");
        device.ungrab().expect("ungrab");
    }

    // The grabbed node is gone (the uinput device was destroyed with the
    // helper) — no orphan device, no dead node left behind.
    assert!(
        wait_for(Duration::from_secs(2), || {
            if node.exists() { None } else { Some(()) }
        })
        .is_some(),
        "the grabbed uinput device must be destroyed when its process dies"
    );
}

/// `EBUSY` as a raw OS error number (the errno a second `EVIOCGRAB` hits
/// while the grab is held — r1-B §2.1).
#[cfg(target_os = "linux")]
fn libc_ebusy() -> i32 {
    libc::EBUSY
}

#[cfg(not(target_os = "linux"))]
fn libc_ebusy() -> i32 {
    unreachable!("this test only runs on Linux")
}
