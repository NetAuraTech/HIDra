# Rootless privileges: udev uaccess rule + user linger, with soft degradation

HIDra runs **rootless by default** (standing decision). Access to `/dev/hidraw` (046d),
`/dev/uinput`, and Logitech pointer event nodes is granted by **one udev rule
(`70-hidra.rules`, shipped by HIDra, `TAG+="uaccess"`)** installed with a single `sudo`
at setup — no setuid, no groups required for the session case. For the core to survive
logoff/headless (active-seat ACLs are reset without a seat, R1-B), install enables
**`loginctl enable-linger`** plus a fallback group rule.

**Considered Options**: a root system service owning the devices — rejected: heavier
privilege surface, worse story for a per-user config, and the session bus/D-Bus
activation model (ADR-0001) already needs the user session.

**Consequences**: if the rule is missing (fresh install, user refused sudo), the core
still starts and degrades: reads that work (e.g. via plugdev-readable nodes) continue,
capture/activation features report a **configuration state** in the UI with the exact
command to run — no crash, no silent no-op.
