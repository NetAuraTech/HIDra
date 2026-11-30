# Headless core as systemd user service, Tauri UI on demand over D-Bus

HIDra's device work (HID++ I/O, input capture, macro replay, per-app profile switching,
device reads) must keep running while the UI is closed, and it must start at login.
We decided: the core is a **systemd user service** (`Type=dbus`, bus name claimed before
"started", watchdog) that owns **all** device access; the Tauri UI is a **client launched
on demand** (tray icon / activation) that talks to the core over the **session D-Bus**.
No other component touches the devices.

**Considered Options**: (a) core + UI as one Tauri app — rejected: the app would have to
stay resident to keep the grab alive, and a Tauri webview is the wrong shape for a 24/7
daemon; (b) local Unix socket instead of D-Bus — workable, but D-Bus gives service
activation, peer credentials, and the standard desktop integration for free (pattern
validated by OpenLogi).

**Consequences**:
- The core must be robust to `kill -9` (kernel releases evdev grabs and closes hidraw fds
  on process death — relied upon, not guarded); systemd watchdog + `Restart=` cover hangs.
- Headless operation (no active seat) requires `loginctl enable-linger`; the udev
  `uaccess` ACL only applies with an active seat, so the install guide enables linger.
- Another HID++ manager (Solaar, etc.) can open the same hidraw concurrently; HIDra does
  **not** block, it **warns** in the UI at startup (conflict detection, no lock).
