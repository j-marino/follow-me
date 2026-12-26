#!/bin/sh
# Installs follow-me's input helper, which reads keyboards and mice and plays
# input for follow-me. follow-me asks for your password once each time it starts.
#   sudo tools/linux/install-input-helper.sh [path to follow-me-input]
# The default is the one `cargo build --release` makes. Undo it with
# uninstall-input-helper.sh.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
helper=${1:-"$here/../../target/release/follow-me-input"}
if [ "$(id -u)" -ne 0 ]; then
    echo "run it with sudo" >&2
    exit 1
fi
if [ ! -f "$helper" ]; then
    echo "no helper at $helper: build it with cargo build --release, or give its path" >&2
    exit 1
fi
if ! command -v pkexec >/dev/null 2>&1; then
    echo "pkexec isn't installed: install polkit (the package is polkit, or policykit-1 on older Debian and Ubuntu)" >&2
    exit 1
fi
if ! getent group input >/dev/null; then
    echo "there's no input group, which the helper reads devices with" >&2
    exit 1
fi

# The user it runs as after opening the virtual device. It has no home, no
# login and no password; the helper gives itself the input group as it
# switches, so the user needn't be in it.
if ! id follow-me-input >/dev/null 2>&1; then
    useradd --system --no-create-home --home-dir /nonexistent \
        --shell /usr/sbin/nologin --comment "follow-me input helper" follow-me-input
fi

install -d -o root -g root -m 0755 /usr/local/libexec
install -o root -g root -m 0755 "$helper" /usr/local/libexec/follow-me-input
install -d -o root -g root -m 0755 /usr/share/polkit-1/actions
install -o root -g root -m 0644 "$here/org.followme.input.policy" \
    /usr/share/polkit-1/actions/org.followme.input.policy

# The kernel module for virtual devices, now and at every boot.
echo uinput > /etc/modules-load.d/follow-me-input.conf
modprobe uinput || true

echo "installed. Start follow-me: it asks for your password once, and keyboard and mouse input work until it closes."
