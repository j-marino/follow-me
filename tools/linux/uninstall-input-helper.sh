#!/bin/sh
# Removes exactly what install-input-helper.sh added.
#   sudo tools/linux/uninstall-input-helper.sh
set -eu
if [ "$(id -u)" -ne 0 ]; then
    echo "run it with sudo" >&2
    exit 1
fi
rm -f /usr/local/libexec/follow-me-input \
    /usr/share/polkit-1/actions/org.followme.input.policy \
    /etc/modules-load.d/follow-me-input.conf
if id follow-me-input >/dev/null 2>&1; then
    userdel follow-me-input
fi
echo "removed the input helper"
