#!/usr/bin/env bash
set -euo pipefail

KEEP_CONFIG="${KEEP_CONFIG:-0}"

if systemctl --user list-unit-files nvboostd-sensor.service >/dev/null 2>&1; then
    systemctl --user disable --now nvboostd-sensor.service || true
fi
rm -f "${HOME}/.config/systemd/user/nvboostd-sensor.service"
systemctl --user daemon-reload || true

sudo systemctl disable --now nvboostd-evdev.service nvboostd.service || true
sudo rm -f /etc/systemd/system/nvboostd.service \
           /etc/systemd/system/nvboostd-evdev.service \
           /usr/lib/systemd/system-sleep/nvboostd \
           /usr/local/bin/nvboostd

if [[ "${KEEP_CONFIG}" != "1" ]]; then
    sudo rm -f /etc/nvboostd.conf
fi

sudo systemctl daemon-reload
echo "nvboostd uninstalled."
