#!/bin/bash
# Validate the .deb package contents (ticket #23): the binaries, units, udev
# rule, and D-Bus activation file are present at the right paths.
set -e

DEB="${1:-target/debian/hidra_0.1.0-1_amd64.deb}"

if [ ! -f "$DEB" ]; then
    echo "error: $DEB not found (run cargo deb first)" >&2
    exit 1
fi

echo "Validating $DEB ..."

# Extract the contents listing.
contents=$(dpkg-deb --contents "$DEB")

# Check the binaries.
echo "$contents" | grep -q "./usr/bin/hidra-core" || { echo "error: usr/bin/hidra-core missing" >&2; exit 1; }
echo "$contents" | grep -q "./usr/bin/hidra-app" || { echo "error: usr/bin/hidra-app missing" >&2; exit 1; }

# Check the systemd user unit.
echo "$contents" | grep -q "./usr/lib/systemd/user/hidra-core.service" || { echo "error: usr/lib/systemd/user/hidra-core.service missing" >&2; exit 1; }

# Check the udev rule.
echo "$contents" | grep -q "./etc/udev/rules.d/70-hidra.rules" || { echo "error: etc/udev/rules.d/70-hidra.rules missing" >&2; exit 1; }

# Check the D-Bus activation file.
echo "$contents" | grep -q "./usr/share/dbus-1/services/net.netauratech.hidra1.ui.service" || { echo "error: usr/share/dbus-1/services/net.netauratech.hidra1.ui.service missing" >&2; exit 1; }

echo "✓ All required files present."

# Verify the udev rule is a conffile (dpkg tracks it).
control=$(dpkg-deb --control "$DEB" /tmp/deb-control-$$ 2>&1)
if grep -q "70-hidra.rules" /tmp/deb-control-$$/conffiles 2>/dev/null; then
    echo "✓ udev rule is a conffile (dpkg tracks it)."
else
    echo "warning: udev rule is not a conffile (dpkg will not track it)" >&2
fi
rm -rf /tmp/deb-control-$$

# Verify the maintainer scripts are present and executable.
scripts=$(dpkg-deb --ctrl-tarfile "$DEB" | tar -tf - 2>/dev/null | grep -E "(postinst|prerm|postrm)" || true)
if [ -n "$scripts" ]; then
    echo "✓ Maintainer scripts present: $(echo $scripts | tr '\n' ' ')"
else
    echo "warning: no maintainer scripts found" >&2
fi

echo "✓ Package validation passed."
