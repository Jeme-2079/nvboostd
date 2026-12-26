# Changelog

## 0.3.1 — 2026-12-26
- Added `powermizer_idle_ms` walk-away timeout (plus optional `keepalive_gpu_pct` / `keepalive_dec_pct`, disabled in `contrib/loq-15iax9.conf` for a pure 5-minute input-idle rule with zero utilization polling): stays in `PREFER_MAX_PERF` while keyboard/mouse/trackpad are active, then drops to `adaptive` (`P8` allowed; driver scales itself for movies/games) after 5 minutes idle so fans rest.
- Skipped no-op worker dispatch in `WorkerCtx::apply` when `pm_sticky` owns PowerMizer exclusively so switch latency stats stay accurate.

## 0.3.0 — 2026-12-26
- Added `powermizer_sticky = true` (paired with `mode = powermizer`): holds native `PREFER_MAX_PERF` continuously on AC with **zero** clock locks, **zero** `SetMemoryLockedClocks` NVDEC clamp, and **zero** workload-detection heuristics — covering desktop 144Hz, 8K video, games, encode, and CUDA uniformly. Automatically drops back to `idle_powermizer` (`adaptive`, `P8`) on battery, `quiet`/`low-power`, sleep, resume guard, RTD3 `D3cold`, manual pause, or exit.
- Switched `contrib/loq-15iax9.conf` to `mode = powermizer` + `powermizer_sticky = true` (all clock locks and heuristic detectors disabled).

## 0.2.5 — 2026-12-26
- Split NVDEC video passthrough into its own fast hysteresis loop (`dec_util_threshold = 70`, `dec_enter_ms = 0`, `dec_exit_ms = 15000`, `dec_check_ms = 250`): unlocks GPU/VRAM within `≤250 ms` when resuming 8K video (down from `3–5 s`) and stays unlocked across pauses up to `15 s` to eliminate pause/resume flicker while keeping 3D game hysteresis unchanged.

## 0.2.4 — 2026-12-26
- Changed `sticky_mem_target()` so **every** pause state — including `GameAuto` (3D games and `dec_util_threshold` heavy video decode) and `GameExplicit` (`ctl game-on`) — fully unlocks VRAM (`mem_locked=off`) instead of holding `SetMemoryLockedClocks(5501, 7001)`. Fixes flickering and stutter caused by `SetMemoryLockedClocks` interacting with NVDEC during 8K YouTube playback, while keeping flat `5501–5501 MHz` smoothness on desktop.

## 0.2.3 — 2026-12-26
- Added NVDEC hardware decoder auto-passthrough (`dec_util_threshold = 80` via `nvmlDeviceGetDecoderUtilization`): when 8K60 / heavy video decode saturates NVDEC (even with low `sm` utilization like `11–21%`), `nvboostd` automatically widens `mem_flat_desktop` from `P3` (`5501 MHz` / `Video 795 MHz`) to `P0` (`5501–7001 MHz` / `Video 1020+ MHz`) and restores flat desktop when playback stops.
- Added `vid_mhz` (`NVML_CLOCK_VIDEO`) and `dec`/`util_dec` telemetry to `nvboostd ctl status` and `nvboostd monitor` CSV output.
- Added concise `INFO:` transition logs for `auto-passthrough` and `sticky_mem` state changes.

## 0.2.2 — 2026-12-26
- Added `mem_flat_desktop` option for `mem_sticky = true`: pins desktop VRAM flat at `mem_min..mem_min` (e.g. `5501–5501 MHz` + `Gen4`) on AC to prevent needless `P3 ↔ P0` (`5501 ↔ 7001 MHz`) overshoot during light scrolling (~4 W lower, smoother frame pacing), and automatically widens to `mem_min..mem_max` (`5501–7001 MHz`) during 3D games (`GameAuto` / `GameExplicit`).
- Reported `mem_locked=off|flat|full` in `nvboostd ctl status`.
- Fixed a systemd ordering cycle in `contrib/nvboostd.service` (`After=multi-user.target` conflicted with `WantedBy=multi-user.target` and `nvboostd-evdev.service`), which prevented `nvboostd-evdev.service` from starting at boot.
- Configured `contrib/loq-15iax9.conf` with `mode = gpu+mem`, `mem_sticky = true`, and `mem_flat_desktop = true`.

## 0.2.1 — 2026-12-25
- Added `mem_sticky` option (with `mem_sticky`/`mem_locked` status fields): holds `MemoryLockedClocks` (`mem_min..mem_max`, e.g. `5501–7001 MHz`) locked **once** while active on AC instead of toggling `mclk` on every idle↔boost cycle, eliminating repeated `#1248` stall storms (37–76 ms) and reducing switch latency 4.4× (`p50=8.3 ms`). Automatically resets on battery, `low-power`/`quiet`, sleep, resume-guard, RTD3, manual pause, or exit.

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
