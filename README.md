# nvboostd

**Event-driven NVIDIA GSP / PowerMizer pre-boost daemon for Linux Wayland** — built in zero-dependency Rust (`std` + runtime `dlopen("libnvidia-ml.so.1")` + Hyprland `socket2` + capability-filtered Linux `evdev`).

Eliminates idle-to-active animation chop and scroll stutter caused by `P8`/`P5` clock-ramp latency on Turing, Ampere, Ada, and Blackwell GPUs — **without pinning your GPU at max clocks 24/7 or putting your user account in the `input` group.**

---

## Why This Exists

On Turing+ GPUs, **every** Linux kernel driver (`nvidia-open`, `Nouveau`, `Nova`, and `QuixiAI/nvdriver`) boots NVIDIA's closed, RSA-3K-signed RISC-V GSP firmware (`gsp_ga10x.bin`). P-state switching (`P8` ↔ `P5` ↔ `P3` ↔ `P0`), utilization sampling, boost hysteresis, and memory-clock (`mclk`) transitions all live inside that signed firmware.

| Stack (Late 2026) | Escapes Closed GSP-RM on Turing+? | Daily-Driver Status |
| :--- | :---: | :--- |
| `nvidia-open` (`R580–R620`) | No (open KMD only) | Best performance, Wayland, DLSS, RT, NVENC/CUDA |
| `Nouveau + GSP + NVK` | No (same signed GSP-RM) | ~50–90% raster FPS, WIP RT/encode, no CUDA |
| `Nova + NVK` (Linux 7.4) | No (same signed GSP-RM) | Early bring-up, no KMS/display yet |
| `QuixiAI/nvdriver` | No (Ampere+ still uses GSP-RM) | Experimental; display issues in early testing |

As of `620.85.02`, idle-to-active stutter remains unfixed upstream (`open-gpu-kernel-modules` [`#693`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/693), [`#777`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/777), [`#1248`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1248), [`#1251`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1251), [`#1391`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1391), [`#1473`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1473), [`#1614`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1614)).

**Instead of burning watts permanently or maintaining fragile out-of-tree KMD patches**, `nvboostd` pre-boosts on input and compositor events *before* frames miss a 144Hz (`6.94 ms`) deadline, holds smoothly through reading/scrolling pauses, and releases back to idle automatically.

---

## Architecture (Split-Privilege, Zero External Crates)

```mermaid
flowchart LR
    EV["evdev keyboards / mice / touchpads\n(capability-filtered)"] --> E["nvboostd-evdev.service\nDynamicUser + input | 0.8 SAFE"]
    HY["Hyprland socket2\n(workspaces, windows, layers)"] --> S["nvboostd-sensor.service\nunprivileged user | no input group"]
    E -->|"BOOST/KEEPALIVE/PING only\n/run/nvboostd/boost.sock (root:input 0660)"| D["nvboostd.service\n1.8 OK | AF_UNIX only | DevicePolicy=closed"]
    S -->|"control socket\n/run/nvboostd/nvboostd.sock (root:wheel 0660)"| D
    D -->|"dedicated NVML worker thread\nauto VBIOS clocks + RTD3 guard"| G["libnvidia-ml.so.1 -> GSP-RM"]
```

### Key Features
- **Zero `nvidia-smi` subprocess spawns** — persistent in-process NVML handle (avoids ~17 ms forks and `#777` RPC storms).
- **Non-blocking NVML worker thread** — coalesces rapid transitions and reports `switch_last_us`, `switch_p50_us`, `switch_p95_us`, and `switch_max_us`.
- **Auto VBIOS clock bounds** — `auto` (`0`) queries supported graphics/memory clock tiers per GPU (works across RTX 20/30/40/50 without hardcoded `2100`/`7001 MHz`).
- **Multiple actuation modes** — `gpu-clock`, `gpu+mem`, `mem-clock`, `powermizer`, `powermizer+mem`, `combo`, and `auto`.
- **Anti-thrash hysteresis (`#1248` guard)** — immediate idle→boost attack, coalesced hold deadlines (`hold_ms = 6000`), `min_boost_ms = 1500`, and `release_cooldown_ms = 300`.
- **Suspend/resume guard (`#1473` guard)** — releases locks before sleep and suppresses boosts for `resume_guard_ms = 4000` (via `systemd-sleep` hook **and** automatic `CLOCK_BOOTTIME - CLOCK_MONOTONIC` jump detection).
- **Hybrid Optimus / RTD3 `D3cold` aware** — checks `/sys/bus/pci/devices/<bdf>/power/runtime_status` before polling NVML so sleeping laptop dGPUs are never woken.
- **Laptop power aware** — respects ACPI `platform_profile` (`low-power`/`quiet`), pauses on battery (`on_battery = pause`), and auto-releases for sustained 3D games.
- **Isolated `evdev` security** — keeps your desktop account completely out of the `input` group.
- **Capability-filtered `evdev`** — reads `/sys/class/input/eventN/device/capabilities/*` and skips lid switches, power buttons, video bus, PC speaker, and HDMI/audio jacks.

---

## Real-World Results (`RTX 3050 6GB Laptop`, `620.85.02`, 144Hz)

See [`BENCHMARKS.md`](BENCHMARKS.md) for full ramp curves and telemetry.

| State / Mode | Clocks / PCIe | Power / Temp | Notes |
| :--- | :--- | :---: | :--- |
| Cold Idle (`P8`) | `210 MHz / 405 MHz / Gen1` | `5.66 W / 45°C` | Observed stuck in `P8` even at `36–44%` util |
| `powermizer` (`PREFER_MAX_PERF`) | `1492 MHz / 7001 MHz / Gen4` | `9.03–10.80 W / 47°C` | `400–800 ms` async ramp from `P8` |
| `mem-clock` (`5501–7001`) | `300–360 MHz / 5501 MHz / Gen4` | `7.64–7.84 W / 46°C` | `~100–200 ms` ramp (`29.7 ms` call) |
| **`gpu-clock`** (`900–auto`) | `900–1095 MHz / 5501 MHz / Gen4` | `7.43–8.52 W / 46°C` | Safest default; may relax to `P5/810` mid-session |
| **`gpu+mem`** (`900–auto` + `auto`) | **`900 MHz / 5501 MHz / Gen4`** | **`7.67–8.01 W / 46°C`** | Zero mid-session VRAM drift; check for `#1391`/`#1248` |

Hardening: `nvboostd.service` **`1.8 OK`**, `nvboostd-evdev.service` **`0.8 SAFE`** (`systemd-analyze security`).

---

## Quickstart

Requires Linux with `rustc`/`cargo` (edition 2021), `systemd`, and NVIDIA's `libnvidia-ml.so.1` (no `nvml.h`, CUDA SDK, or external crates required).

```bash
# 1. Build & test
cargo test --offline
cargo build --release --offline

# 2. Read-only hardware probe (driver flavor, clock tiers, RTD3, evdev filter, kernel health)
./target/release/nvboostd probe

# 3. Reversible benchmark (measures call latency, ramp curve, and wattage)
sudo ./target/release/nvboostd bench --duration 3

# 4. Install split-privilege services (does NOT add your user to `input`)
./install.sh

# 5. Inspect live state & CSV telemetry
nvboostd ctl status
nvboostd monitor --interval-ms 250 --count 40
```

Preset configs live in [`contrib/`](contrib/), including [`contrib/nvboostd.conf.example`](contrib/nvboostd.conf.example) and [`contrib/loq-15iax9.conf`](contrib/loq-15iax9.conf).

### Uninstall
```bash
./uninstall.sh
```

---

## CLI Reference

```text
nvboostd probe [--gpu N] [--pci BDF]
nvboostd monitor [--gpu N] [--pci BDF] [--interval-ms MS] [--count N]
nvboostd bench [--gpu N] [--pci BDF] [--duration SECS] [--force-gpu-reset]
nvboostd daemon [--config PATH] [--socket PATH] [--boost-socket PATH] [--mode MODE] [--dry-run]
nvboostd sensor [--socket PATH] [--no-hyprland] [--no-evdev] [--scroll-only] [--coalesce-ms MS] [--quiet]
nvboostd ctl <boost|keepalive [MS]|game-on|game-off|sleep|wake|pause|resume|status|ping> [--socket PATH]
```

## Roadmap
- Sway / wlroots IPC sensor adapter
- Niri (`NIRI_SOCKET`) event-stream adapter
- KDE KWin & GNOME Mutter optional adapters
- Event-driven `platform_profile` (`POLLPRI`) and AC uevent monitoring
- Community benchmark matrix across RTX 20/30/40/50 GPUs (PRs and *Benchmark Report* issues welcome!)

## License
[MIT](LICENSE)
