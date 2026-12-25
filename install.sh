#!/usr/bin/env bash
set -euo pipefail

# Non-destructive installer for nvboostd (split-privilege systemd layout).
# Builds release binary if missing, installs units, and never adds your user
# session to the `input` group.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="${SCRIPT_DIR}/target/release/nvboostd"
CONF_SRC="${SCRIPT_DIR}/contrib/nvboostd.conf.example"
PREFIX="${PREFIX:-/usr/local}"
INSTALL_USER_SENSOR="${INSTALL_USER_SENSOR:-1}"

if [[ ! -x "${BIN}" ]]; then
    echo "Building nvboostd release binary..."
    if command -v cargo >/dev/null 2>&1; then
        (cd "${SCRIPT_DIR}" && cargo build --release --offline) || \
            (cd "${SCRIPT_DIR}" && cargo build --release)
    else
        echo "error: cargo not found. Install Rust (rustc + cargo) first." >&2
        exit 1
    fi
fi

# Warn about competing clock daemons without disabling them automatically.
for unit in nvidia-min-clock.service nvidia-pstated.service; do
    if systemctl is-active --quiet "${unit}" 2>/dev/null; then
        echo "WARN: ${unit} is currently active."
        echo "      Edit /etc/nvboostd.conf to mode=powermizer or mode=mem-clock to coexist,"
        echo "      or disable ${unit} before using mode=gpu-clock / mode=gpu+mem."
    fi
done

echo "Installing binary to ${PREFIX}/bin/nvboostd..."
sudo install -m 0755 "${BIN}" "${PREFIX}/bin/nvboostd"

if [[ ! -f /etc/nvboostd.conf ]]; then
    echo "Installing default config to /etc/nvboostd.conf..."
    sudo install -m 0644 "${CONF_SRC}" /etc/nvboostd.conf
else
    echo "Keeping existing /etc/nvboostd.conf (example at ${CONF_SRC})."
fi

echo "Installing hardened systemd system units and sleep hook..."
sudo install -m 0644 "${SCRIPT_DIR}/contrib/nvboostd.service" /etc/systemd/system/nvboostd.service
sudo install -m 0644 "${SCRIPT_DIR}/contrib/nvboostd-evdev.service" /etc/systemd/system/nvboostd-evdev.service
sudo install -m 0755 "${SCRIPT_DIR}/contrib/nvboostd-sleep" /usr/lib/systemd/system-sleep/nvboostd
sudo systemctl daemon-reload
sudo systemctl enable --now nvboostd.service nvboostd-evdev.service

if [[ "${INSTALL_USER_SENSOR}" == "1" ]]; then
    echo "Installing unprivileged user compositor sensor (Hyprland socket2)..."
    mkdir -p "${HOME}/.config/systemd/user"
    install -m 0644 "${SCRIPT_DIR}/contrib/nvboostd-sensor.service" \
        "${HOME}/.config/systemd/user/nvboostd-sensor.service"
    systemctl --user daemon-reload
    systemctl --user enable --now nvboostd-sensor.service
fi

echo
echo "Done! Quick checks:"
echo "  nvboostd ctl status"
echo "  systemd-analyze security nvboostd.service | tail -n 1"
echo "  systemd-analyze security nvboostd-evdev.service | tail -n 1"
