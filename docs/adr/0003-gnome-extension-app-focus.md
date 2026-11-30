# Per-app focus detection via a bundled GNOME Shell extension

Profile-per-app switching needs the WM_CLASS of the focused window. On the target
(GNOME/Wayland), R1-B tested the alternatives on the actual machine: **AT-SPI2 is not
reliable** (no app reports ACTIVE, only gnome-shell is FOCUSED, no `get_focused_object`),
**X11/XWayland `_NET_ACTIVE_WINDOW` is limited** for Wayland-native apps (window id with
no WM_CLASS/PID), and the wlroots `foreign-toplevel-management` protocol is **not
implemented by mutter**. We decided to **bundle a small GNOME Shell extension**
installed by HIDra (D-Bus `GetFocusedWmClass` + change signal — the OpenLogi pattern),
**auto-installed and activated at first launch** if missing (single one-time Shell
restart), with graceful degradation: without the extension, profiles still work but
per-app switching is off (default profile active, "install extension" button in the UI).

**Consequences**: the extension is a shipped artifact with its own update path (versioned
in `config.json`); WM_CLASS matching is case-insensitive exact-match on the class part,
no wildcards in v1 (a Binding lists app ids; v1.1 candidate: wildcards).
