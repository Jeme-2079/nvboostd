# Changelog

## 0.2.0 — 2026-12-25
- Added dedicated non-blocking NVML worker thread (coalesced target slot) with `switch_last_us`, `switch_p50_us`, `switch_p95_us`, and `switch_max_us` reporting.
- Added auto VBIOS clock bound detection (`gpu_max_mhz = auto`, `mem_min_mhz = auto`, `mem_max_mhz = auto`) and PCI BDF selection (`gpu_pci`).
- Added `mode = gpu+mem` to keep both graphics and VRAM clocks (plus PCIe Gen4) locked during active boost windows without mid-session P5/810 MHz drift.
- Added hybrid Optimus / RTD3 `D3cold` guard (`rtd3_aware = true`): checks `/sys/bus/pci/devices/<bdf>/power/runtime_status` before polling NVML or boosting.
- Added dual-socket privilege split: `/run/nvboostd/boost.sock` (`0660 root:input`, accepts only `BOOST`/`KEEPALIVE`/`PING`) for isolated `nvboostd-evdev.service` (`DynamicUser=yes`, `0.8 SAFE`), keeping user sessions out of the `input` group.
- Enforced `SO_PEERCRED` `uid=0` requirement for `SLEEP` and `WAKE` on the primary control socket.
- Hardened `nvboostd.service` (`1.8 OK`, down from `8.7 EXPOSED`) with `DevicePolicy=closed` using `/proc/devices` names (`char-nvidia`, `char-nvidiactl`, `char-nvidia-modeset`, `char-nvidia-uvm`, `char-nvidia-caps`, `char-drm`).
- Filtered `/dev/input/event*` via sysfs capability bitmaps (skips lid switches, power buttons, video bus, PC speaker, and HDMI/audio jacks).
- Tuned defaults (`hold_ms = 6000`, `min_boost_ms = 1500`, `release_cooldown_ms = 300`) to eliminate reading-pause wake suppressions.
- Added `nvboostd monitor` CSV logger, fixed `bench` ramp detection, added `gpu+mem` bench step, and enriched `nvboostd probe` (driver flavor, PCI BDF, RTD3 state, filtered evdev counts, boot kernel health counters).
- Fixed repeated `evdev` permission notice log spam (now logs once).

## 0.1.0 — 2026-12-25
- Initial zero-dependency Rust prototype with runtime `dlopen("libnvidia-ml.so.1")`, deterministic governor state machine, Hyprland `socket2` + `evdev` sensor, `probe`, `bench`, and `ctl`.
