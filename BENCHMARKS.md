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

### 2. Live Head-to-Head: `gpu-clock` vs `gpu+mem` (`v0.2.0`)

| Metric | `gpu-clock` (`900–2100`) | `gpu+mem` (`900–2100` + `5501–7001`) |
| :--- | :--- | :--- |
| **NVML Switch Latency** | `9.9–39.7 ms` (`21.2 ms` sample) | `67.5 ms` (2 sequential NVML calls, off IPC thread) |
| **Active State Hold** | Can drift down to `P5 \| 900 \| 810 \| Gen2` during light use | **Locked `P3 \| 900 \| 5501 \| Gen4`** across entire boost window |
| **Light Active Power** | `6.74–8.52 W` (bursts `11.99 W` in `P0`) | `7.67–8.01 W` (steady) |
| **Temperature** | `46–47°C` | `46°C` |
| **Coalescing Observed** | `216` events → `1` boost (`0` suppressed) | `442` events → `1` boost (`0` suppressed) |
| **Known Risk** | Safest universal default | Check for `#1391` screen blink or `#1248` audio pop on `mclk` switches |

### 3. Systemd Hardening & Resource Footprint (`v0.2.0`)

| Unit | Exposure Score (`systemd-analyze security`) | RSS | CPU |
| :--- | :---: | :---: | :---: |
| `nvboostd.service` | **`1.8 OK`** *(down from `8.7 EXPOSED`)* | `~30 MB` (loads `libnvidia-ml.so.1`) | `~0.3%` |
| `nvboostd-evdev.service` | **`0.8 SAFE`** (`DynamicUser`, 9/23 filtered devs) | `~2.4 MB` | `~0.1%` |
| `nvboostd-sensor.service` | user session (Hyprland `socket2`, no `input` group) | `~2.4 MB` | `0.0%` |

## Submit Your GPU!

Please open a **Benchmark Report** issue with the output of `nvboostd probe` and `sudo nvboostd bench --duration 3` so we can build a community matrix across Turing, Ampere, Ada, and Blackwell (desktop & laptop, hybrid & MUX).
