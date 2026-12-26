# Real-World Hardware Benchmarks

All measurements below were captured directly on live hardware using `nvboostd bench`, `nvboostd monitor`, and `nvboostd ctl status`. Note that NVML caches clock and power snapshots internally (~100–200 ms), so async ramp times reflect the first observed checkpoint.

## Reference System — Lenovo LOQ 15IAX9 (`GA107BM`, `10de:25ec`)

- **GPU:** NVIDIA GeForce RTX 3050 6GB Laptop GPU (`0000:01:00.0`, dGPU-only MUX, `1920x1080@144Hz`, non-VRR)
- **Driver:** `nvidia-open` `620.85.02` (`Dual MIT/GPL`, mandatory GSP `gsp_ga10x.bin`)
- **Kernel / DE:** Linux `7.4.0-cachyos` / Fedora 44 / Hyprland (Wayland)
- **Clock Tiers:** `405 MHz` (P8, Gfx capped `420 MHz`), `810 MHz` (P5), `5501 MHz` (P3), `7001 MHz` (P0)

### 1. Cold `P8` Ramp-Curve Benchmark (`sudo nvboostd bench --duration 3`)

| Mode | NVML Call | Observed Ramp | Settled State | Power / Temp |
| :--- | :---: | :---: | :--- | :---: |
| **Cold Idle** | — | — | `P8 \| 210 MHz \| 405 MHz \| Gen1` | `5.66 W / 45°C` |
| **`powermizer`** (`PREFER_MAX_PERF`) | `18.52 ms` (`0.36 ms` restore) | **`400–800 ms`** *(still `P8` at `+400 ms`)* | `P0 \| 1492 MHz \| 7001 MHz \| Gen4` | `9.03–10.80 W / 47°C` |
| **`mem-clock`** (`5501–7001`) | `29.73 ms` (`24.88 ms` reset) | **`~100–200 ms`** | `P3 \| 300–360 MHz \| 5501 MHz \| Gen4` | `7.64–7.84 W / 46°C` |
| **`gpu-clock`** (`900–2100`) | **`16.55 ms`** | **`~100–200 ms`** | `P3 \| 900–990 MHz \| 5501 MHz \| Gen4` | `7.43–8.28 W / 46°C` |

> Live `nvboostd monitor` also caught the classic Wayland idle-trap (`open-gpu-kernel-modules#1251`): `P8 | 247–255 MHz | 405 MHz | Gen1` while GPU utilization hit `36–44%` (`mem 33–60%`).

### 2. Live Head-to-Head: `gpu-clock` vs `gpu+mem` (`v0.2.0` → `v0.2.2`)

| Metric | `gpu-clock` (`900–2100`) | `gpu+mem` (`v0.2.0`, toggling `mclk`) | `gpu+mem` (`v0.2.1`, `mem_sticky=true`) | `gpu+mem` (`v0.2.2`, `+mem_flat_desktop=true`) |
| :--- | :--- | :--- | :--- | :--- |
| **NVML Switch Latency** | `9.9–39.7 ms` (`21.2 ms` sample) | `p50=36.9 / p95=61.9 / max=75.9 ms` | **`p50=8.3 / p95=14.6 / max=25.2 ms`** *(4.4× faster)* | **`p50=7.6–8.7 ms`** *(flat desktop; widens cleanly on game)* |
| **Active State Hold** | Can drift down to `P5 \| 900 \| 810 \| Gen2` | Locked `P3 \| 900 \| 5501 \| Gen4` | `P3 \| 900 \| 5501` — can overshoot to **`P0 \| 1492 \| 7001`** at `3–14%` util | **Flat `P3 \| 900 \| 5501 \| Gen4`** *(auto `5501–7001` in games)* |
| **Light Active Power** | `6.74–8.52 W` (bursts `11.99 W` in `P0`) | `7.67–8.01 W` | `7.65–7.94 W` (`10.77–11.77 W` during `P0` overshoot) | **`7.02–7.60 W`** *(steady)* |
| **Temperature** | `46–47°C` | `46°C` | `46–47°C` | `44–46°C` |
| **Coalescing Observed** | `216` events → `1` boost (`0` suppressed) | `442` events → `1` boost | `6,762` events → `28` boosts (`27` releases) | `1,863`+ events coalesced cleanly |
| **Known Risk** | Safest universal default | Repeated `mclk` transitions (`#1248` stall risk) | `P3 ↔ P0` (`5501 ↔ 7001 MHz`) bounce during light scrolling | Use `ctl game-on` for CPU-bound games below `game_util_threshold` |

> **Why `mem_flat_desktop = true` (`v0.2.2`) feels smoother:** In a 5-second `nvboostd monitor --interval-ms 50` scroll capture under `v0.2.1`, NVIDIA's `adaptive` driver jumped to **`P0 | 1492 MHz Gfx | 7001 MHz Mem | 10.77–11.77 W`** at only **`3–14%` GPU / `2–8%` mem utilization**, then dropped back to `P3 | 900 | 5501` at `~1.87 s`. Pinning desktop VRAM flat at `5501–5501 MHz` stops both `405 ↔ 5501` and `5501 ↔ 7001` transitions on AC desktop, then auto-widens to `5501–7001 MHz` during 3D games (`GameAuto` / `GameExplicit`).

> **Clean Zero-Lock Solution (`v0.3.0` — `powermizer_sticky = true`):** Live 25-second test with **zero clock locks** (`PREFER_MAX_PERF` on AC, `ADAPTIVE` on battery/quiet/sleep/RTD3) held rock-solid **`P0 | 1492 MHz Gfx | 7001 MHz Mem | Gen4 | 10–12 W | 47–48°C`** with zero `P8↔P0`/`P3↔P0` bouncing, zero `SetMemoryLockedClocks` Video-clock clamp, and zero workload detectors.

> **8K YouTube NVDEC Fix (`v0.2.3` → `v0.2.4`):** Live capture proved a major `SetMemoryLockedClocks` side effect on `nvidia-open 620.85.02` (`GA107BM`): **any active VRAM clock lock clamps the `NVDEC` Video clock domain**, even when `mem_max = 7001`.
>
> | `nvboostd` Lock State | P-State | Gfx / Mem | **Video (`NVDEC`) Clock** | **`dec %`** | Power | Result |
> | :--- | :---: | :---: | :---: | :---: | :---: | :--- |
> | `mem_locked=flat` (`5501–5501`) | `P3` | `1672 / 5501 MHz` | **`795 MHz`** | `99%` | `23.92 W` | Stutter + flicker |
> | `mem_locked=full` (`5501–7001`) | `P0` | `1537 / 7001 MHz` | **`1020 MHz`** | `99–100%` | `17.18 W` | Still clamped (-42%), flicker |
> | **`mem_locked=off` (`v0.2.4` auto)** | **`P0`** | **`1635–1987 / 7001 MHz`** | **`1440–1747 MHz`** *(2.2×)* | **`66%`** | **`18.55–20.00 W`** | **Smooth, zero flicker** |
>
> Starting in **`v0.2.4`**, `GameAuto` (`gpu >= 75%` or `dec >= 70%`) and `GameExplicit` (`ctl game-on`) reset **both** GPU and VRAM locks completely (`mem_locked=off`), then re-apply flat `5501–5501 MHz` when returning to desktop. In **`v0.2.5`**, NVDEC polling moved to an independent `250 ms` loop (`dec_enter_ms = 0`, `dec_exit_ms = 15000`), cutting resume unlock latency from `3–5 s` to `≤250 ms` and keeping unlocked across short pauses.

### 3. Systemd Hardening & Resource Footprint (`v0.2.0`)

| Unit | Exposure Score (`systemd-analyze security`) | RSS | CPU |
| :--- | :---: | :---: | :---: |
| `nvboostd.service` | **`1.8 OK`** *(down from `8.7 EXPOSED`)* | `~30 MB` (loads `libnvidia-ml.so.1`) | `~0.3%` |
| `nvboostd-evdev.service` | **`0.8 SAFE`** (`DynamicUser`, 9/23 filtered devs) | `~2.4 MB` | `~0.1%` |
| `nvboostd-sensor.service` | user session (Hyprland `socket2`, no `input` group) | `~2.4 MB` | `0.0%` |

## Submit Your GPU!

Please open a **Benchmark Report** issue with the output of `nvboostd probe` and `sudo nvboostd bench --duration 3` so we can build a community matrix across Turing, Ampere, Ada, and Blackwell (desktop & laptop, hybrid & MUX).
