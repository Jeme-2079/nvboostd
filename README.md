# nvboostd — Event-Driven NVIDIA GSP Pre-Boost Daemon

<p align="center">
  <strong>Stop idle wake-up lag, choppy Wayland animations, and scroll stutter on NVIDIA Linux — without pinning your GPU at max power 24/7 or exposing your desktop session to the <code>input</code> group.</strong>
</p>

<p align="center">
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-Edition_2021-black?style=for-the-badge&logo=rust" alt="Rust" /></a>
  <a href="https://www.kernel.org"><img src="https://img.shields.io/badge/Linux-Wayland_/_Hyprland-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux" /></a>
  <a href="https://developer.nvidia.com/management-library-nvml"><img src="https://img.shields.io/badge/NVIDIA-NVML_/_GSP-76B900?style=for-the-badge&logo=nvidia&logoColor=white" alt="NVIDIA NVML" /></a>
  <a href="https://systemd.io"><img src="https://img.shields.io/badge/systemd-Hardened_1.8_OK-2C2D30?style=for-the-badge&logo=systemd&logoColor=white" alt="systemd" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-3178C6?style=for-the-badge" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/Dependencies-Zero_Crates-00B386?style=for-the-badge" alt="Zero Dependencies" />
</p>

---

## 🌟 Overview

### In Simple Language
When you stop moving your mouse or stop scrolling for a few seconds on Linux, your NVIDIA GPU drops into a deep sleep state to save power. The moment you switch a workspace, open a launcher, or scroll a chat window, the GPU wakes up **too slowly** — causing visible lag and choppy first frames, even on a fast 144Hz screen.

**`nvboostd` wakes your GPU up *before* the animation starts.** The instant you touch your keyboard, mouse, touchpad, or trigger a Hyprland window animation, it nudges the GPU out of deep sleep, keeps it smooth while you read or scroll, and lets it go back to sleep automatically when you stop (or immediately on battery / quiet mode).

### Under the Hood (Technical)
On Turing, Ampere, Ada, and Blackwell GPUs, P-state arbitration (`P8` ↔ `P5` ↔ `P3` ↔ `P0`), utilization sampling, boost hysteresis, and memory-clock (`mclk`) transitions execute entirely inside NVIDIA's closed, RSA-3K-signed RISC-V **GSP-RM firmware** (`gsp_ga10x.bin`). Because retail silicon enforces BootROM PKC signature checks against fused keys, modifying the clock governor inside GSP firmware — or switching to `Nouveau`, `Nova`, or `QuixiAI/nvdriver` — does **not** escape GSP-RM on Turing+ GPUs.

As of driver **`620.85.02`**, idle-to-active stutter remains unfixed upstream across Wayland compositors (`open-gpu-kernel-modules` [`#693`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/693), [`#777`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/777), [`#1248`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1248), [`#1251`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1251), [`#1391`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1391), [`#1473`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1473), [`#1614`](https://github.com/NVIDIA/open-gpu-kernel-modules/issues/1614)). `nvboostd` solves the UX problem cleanly in userspace using a single persistent `dlopen("libnvidia-ml.so.1")` handle, event-driven pre-boost edges, and split-privilege `systemd` isolation.

---

## ✨ Key Features

### ⚡ Instant Pre-Boost on Real Activity
- **Simple:** Your GPU wakes up the moment you scroll, type, move the mouse, or switch workspaces — so animations feel smooth from the very first moment.
- **Technical:** Watches Hyprland `.socket2.sock` (workspaces, window focus/open/close/move, layers, fullscreen, special workspaces) and Linux `evdev` (`EV_REL`, `EV_ABS`, `EV_KEY`) with `50 ms` burst coalescing and immediate zero-debounce attack after genuine idle.

### 🧠 Smart Sleep, Anti-Thrash & Suspend Protection
- **Simple:** Stays smooth while you pause to read, drops back to low power when you walk away, and never spams your GPU right after waking your laptop from sleep.
- **Technical:** Deterministic state machine ([`src/governor.rs`](src/governor.rs)) enforcing `hold_ms = 6000`, `min_boost_ms = 1500`, and `release_cooldown_ms = 300` (prevents `#1248` `mclk` stall storms & PipeWire audio dropouts). Releases locks pre-sleep and enforces `resume_guard_ms = 4000` (`#1473` global RM lock guard) via both a `systemd-sleep` hook and automatic `CLOCK_BOOTTIME - CLOCK_MONOTONIC` jump detection.

### 🔒 Split-Privilege Security (No `input` Group on Your User!)
- **Simple:** Your browser, chat apps, and terminal never get permission to read your keyboard — only one tiny locked-down helper can feel input activity, and all it can say is "wake the GPU."
- **Technical:** Three-process privilege boundary:
  - `nvboostd.service` (**`1.8 OK`** in `systemd-analyze security`): `PrivateNetwork=true`, `RestrictAddressFamilies=AF_UNIX`, `DevicePolicy=closed` (`char-nvidia`, `char-nvidiactl`, `char-nvidia-modeset`, `char-nvidia-uvm`, `char-nvidia-caps`, `char-drm`). Enforces `SO_PEERCRED` `uid=0` for `SLEEP`/`WAKE`.
  - `nvboostd-evdev.service` (**`0.8 SAFE`**): `DynamicUser=yes` + `SupplementaryGroups=input`, talking to `/run/nvboostd/boost.sock` (`0660 root:input`), which **rejects everything except `BOOST`, `KEEPALIVE`, and `PING`**.
  - `nvboostd-sensor.service`: unprivileged user unit running `--no-evdev` for Hyprland `socket2`.

### 🔋 Laptop Battery, Quiet Mode & Hybrid `D3cold` Aware
- **Simple:** Automatically backs off when you unplug your laptop, switch to Quiet/Power-Saver mode, or launch a heavy 3D game — so it never drains your battery or fights game performance.
- **Technical:** Monitors `/sys/class/power_supply/*/online` (`on_battery = pause | tight | allow`) and `/sys/firmware/acpi/platform_profile` (`low-power`/`quiet`). Resolves the PCI BDF via `nvmlDeviceGetPciInfo_v3` and checks `/sys/bus/pci/devices/<bdf>/power/runtime_status` before polling NVML so sleeping hybrid Optimus dGPUs stay in `D3cold`. Auto-releases clock floors during sustained high utilization (`≥75%` for `3s`) so Dynamic Boost / `nvidia-powerd` owns full TDP.

### 🎯 Zero-Config Clock Detection & Noise-Free Input Filtering
- **Simple:** Works across RTX 20, 30, 40, and 50 cards without manually typing MHz limits, and ignores lid switches, power buttons, and headphone jacks.
- **Technical:** Setting `gpu_max_mhz`, `mem_min_mhz`, or `mem_max_mhz` to `auto` (`0`) derives bounds straight from the GPU's VBIOS supported clock table. Reads `/sys/class/input/eventN/device/capabilities/{ev,rel,abs,key}` bitmaps to watch only real mice, touchpads, touchscreens, and keyboards (e.g., `9` interactive devices out of `23` event nodes on the reference laptop).

### 🪶 Zero Dependencies & Non-Blocking Worker Thread
- **Simple:** Builds offline in seconds, uses almost no CPU, and never slows down your system by repeatedly launching `nvidia-smi`.
- **Technical:** Pure Rust `std` + glibc `dlopen("libnvidia-ml.so.1")` — zero external crates, zero `nvml.h` or CUDA SDK headers. Offloads `Set*`/`Reset*` NVML calls to a coalesced target-state worker thread (`Mutex + Condvar`) so IPC stays `<0.1 ms`, tracking `switch_last_us`, `switch_p50_us`, `switch_p95_us`, and `switch_max_us`.

---

## 🏗️ Architecture

```mermaid
flowchart LR
    EV["evdev mice / keyboards / touchpads\n(capability-filtered)"] --> E["nvboostd-evdev.service\nDynamicUser + input | 0.8 SAFE"]
    HY["Hyprland socket2\n(workspaces, windows, layers)"] --> S["nvboostd-sensor.service\nunprivileged user | no input group"]
    E -->|"BOOST / KEEPALIVE / PING only\n/run/nvboostd/boost.sock (root:input 0660)"| D["nvboostd.service\n1.8 OK | AF_UNIX only | DevicePolicy=closed"]
    S -->|"control socket\n/run/nvboostd/nvboostd.sock (root:wheel 0660)"| D
    D -->|"non-blocking NVML worker thread\nauto VBIOS clocks + RTD3 guard"| G["libnvidia-ml.so.1 → GSP-RM"]
```

---

## 📊 Real-World Results

**Simple summary:** On a real 144Hz laptop (`RTX 3050 6GB`, `nvidia-open 620.85.02`), asking the driver's own PowerMizer to wake up took nearly **half a second to 0.8 seconds** (`P8 → P0`). Locking the core (or core + VRAM) via `nvboostd` woke up **2–4× faster** while adding only **~2 W / +1°C** above idle — and completely eliminated desktop chop.

**Technical measurements** (full ramp curves in [`BENCHMARKS.md`](BENCHMARKS.md)):

| State / Mode | Clocks / PCIe Link | Power / Temp | Latency / Notes |
| :--- | :--- | :---: | :--- |
| **Cold Idle (`P8`)** | `210 MHz / 405 MHz / Gen1` | `5.66 W / 45°C` | Caught stuck in `P8` even at `36–44%` util (`#1251`) |
| **`powermizer`** (`PREFER_MAX_PERF`) | `1492 MHz / 7001 MHz / Gen4` | `9.03–10.80 W / 47°C` | `18.52 ms` call; **`400–800 ms`** async ramp from `P8` |
| **`mem-clock`** (`5501–7001`) | `300–360 MHz / 5501 MHz / Gen4` | `7.64–7.84 W / 46°C` | `29.73 ms` call; `~100–200 ms` ramp |
| **`gpu-clock`** (`900–auto`) | `900–1095 MHz / 5501 MHz / Gen4` | `7.43–8.52 W / 46°C` | **`16.55 ms` call**; safest default (may relax to `P5/810`) |
| **`gpu+mem`** (`900–auto` + `auto`, `mem_sticky=true`, `mem_flat_desktop=true`) | **`900 MHz / 5501 MHz / Gen4`** | **`7.02–7.60 W / 44–46°C`** | **`p50=7.6–8.7 ms`**; zero `405↔5501` or `5501↔7001` desktop jumps (auto `5501–7001` in games) |

Live efficiency & hardening (`v0.2.0`):
- **Coalescing:** `442` input/compositor events → **`1`** NVML boost (`0` suppressed bounces).
- **`nvboostd.service`:** **`1.8 OK`** *(down from `8.7 EXPOSED`)* · `~30 MB` RSS (NVML loaded) · `~0.3%` CPU.
- **`nvboostd-evdev.service`:** **`0.8 SAFE`** · `~2.4 MB` RSS · `~0.1%` CPU · `9/23` filtered devices.
- **`nvboostd-sensor.service`:** unprivileged user session · `~2.4 MB` RSS · `0.0%` CPU.

---

## 🔍 Why Not Switch to Nouveau, Nova, or NVdriver?

**Simple answer:** Because NVIDIA locks the GPU's power controller with cryptographic signatures, **every** Linux driver on modern RTX cards still has to run NVIDIA's exact same closed power firmware underneath. Switching away today loses gaming speed and battery life without fixing the power-wake controller.

**Technical comparison (RTX 20–50 / Ampere GA107 on Wayland 144Hz, late 2026):**

| Driver Stack | Escapes Closed GSP-RM? | Desktop Latency Control | Daily-Driver Status |
| :--- | :---: | :--- | :--- |
| **`nvidia-open` (`R580–R620`)** | No (open KMD only) | Full NVML clock & PowerMizer API | **Best** — full FPS, DLSS, RT, NVENC/NVDEC, CUDA |
| **`Nouveau + GSP + NVK`** | No (same signed GSP-RM) | Fewer tuning knobs than `nvidia-open` | ~50–90% raster FPS, WIP RT/encode, no CUDA |
| **`Nova + NVK` (Linux 7.4)** | No (same signed GSP-RM) | Not ready yet | Early bring-up; no KMS/display output yet |
| **`QuixiAI/nvdriver`** | No (Ampere+ uses GSP-RM) | Unlocks vendor limits, same GSP-RM | Experimental; display issues in early testing |

---

## 🛠️ Tech Stack

| Category | Technology |
| :--- | :--- |
| **Language** | Rust (Edition 2021, zero external crates) |
| **GPU Interface** | Runtime `dlopen("libnvidia-ml.so.1")` (NVML v1 PowerMizer, Locked Clocks, PCI Info) |
| **Compositor IPC** | Hyprland `.socket2.sock` (pure `std::os::unix::net::UnixStream`) |
| **Input Capture** | Linux `evdev` (`/dev/input/event*` + sysfs capability bitmap filtering) |
| **Power / Hardware** | Linux `sysfs` (`power_supply`, `platform_profile`, PCI `runtime_status`, `CLOCK_BOOTTIME`) |
| **Privilege Model** | `systemd` hardened units, `DynamicUser=yes`, `AF_UNIX`, `SO_PEERCRED` |
| **CI** | GitHub Actions (`rustfmt`, `clippy`, `cargo test`, release build, `systemd-analyze verify`) |

---

## 📂 Project Structure

```text
nvboostd/
├── .github/
│   ├── ISSUE_TEMPLATE/
│   │   └── benchmark-report.yml   # Structured community GPU benchmark form
│   └── workflows/
│       └── ci.yml                 # Format, clippy, tests, release build, unit verify
├── contrib/
│   ├── loq-15iax9.conf            # Reference preset (RTX 3050 6GB Laptop)
│   ├── nvboostd.conf.example      # Annotated default config template
│   ├── nvboostd.service           # Hardened root NVML actuator (1.8 OK)
│   ├── nvboostd-evdev.service     # Isolated DynamicUser evdev sensor (0.8 SAFE)
│   ├── nvboostd-sensor.service    # Unprivileged Hyprland socket2 user unit
│   └── nvboostd-sleep             # Optional systemd-sleep pre/post hook
├── src/
│   ├── bench.rs                   # probe, monitor (CSV logger), and ramp-curve bench
│   ├── config.rs                  # Zero-dependency key=value config parser & validation
│   ├── daemon.rs                  # Dual-socket server, SO_PEERCRED, NVML worker thread
│   ├── governor.rs                # Pure unit-tested state machine (hysteresis/RTD3/guards)
│   ├── main.rs                    # CLI argument parsing and subcommand dispatch
│   ├── nvml.rs                    # Runtime dlopen wrapper & VBIOS auto clock bounds
│   ├── sensor.rs                  # Hyprland socket2 + capability-filtered evdev reader
│   └── sysinfo.rs                 # sysfs, PCI RTD3, group lookup, peer UID, health checks
├── BENCHMARKS.md                  # Real hardware measurements & submission guide
├── CHANGELOG.md                   # Release history (0.1.0 → 0.2.0)
├── CONTRIBUTING.md                # Contribution rules & development checks
├── Cargo.toml                     # Zero external dependencies, LTO + stripped release
├── install.sh                     # Non-destructive split-privilege installer
├── uninstall.sh                   # Clean uninstaller
├── LICENSE                        # MIT License
└── README.md
```

---

## 🚀 Getting Started

### Prerequisites
- Linux with `systemd` and NVIDIA driver (`libnvidia-ml.so.1`)
- `rustc` + `cargo` (Edition 2021) — **no `nvml.h`, no CUDA SDK, no `libinput-devel` needed**

### 1. Clone the Repository
```bash
git clone https://github.com/Jeme-2079/nvboostd.git
cd nvboostd
```

### 2. Build & Run Unit Tests
```bash
cargo test --offline
cargo build --release --offline
```

### 3. Inspect Your GPU (Read-Only)
```bash
./target/release/nvboostd probe
```

### 4. Benchmark Your Hardware (Reversible)
```bash
sudo ./target/release/nvboostd bench --duration 3
```
Tests `powermizer`, `mem-clock`, `gpu-clock`, and `gpu+mem`, printing NVML call latency, async ramp checkpoints, Watt draw, temperature, and PCIe link generation — then restores your original state.

### 5. Install Split-Privilege Services
```bash
./install.sh
```
*(Warns if competing services like `nvidia-min-clock.service` or `nvidia-pstated.service` are active, and never adds your user session to the `input` group.)*

### Uninstall
```bash
./uninstall.sh
```

---

## ⚙️ Commands & Configuration

### CLI Reference

| Command | Description |
| :--- | :--- |
| `nvboostd probe [--gpu N] [--pci BDF]` | Read-only check: driver flavor, clock tiers, auto bounds, RTD3, filtered evdev, boot health |
| `nvboostd monitor [--interval-ms MS] [--count N]` | Zero-root live CSV telemetry logger for reproducing stutter |
| `sudo nvboostd bench [--duration SECS]` | Reversible ramp-curve and idle-wattage benchmark across all modes |
| `nvboostd daemon [--config PATH] [--dry-run]` | Run the actuator daemon (supports `--socket`, `--boost-socket`, `--mode`) |
| `nvboostd sensor [--no-hyprland\|--no-evdev]` | Run the event sensor (`--scroll-only`, `--coalesce-ms`, `--quiet`) |
| `nvboostd ctl <cmd>` | Control/inspect daemon: `status`, `ping`, `boost`, `keepalive [MS]`, `game-on/off`, `pause/resume`, `sleep/wake` |

### Choosing Your Mode (`/etc/nvboostd.conf`)
- **`mode = powermizer` + `powermizer_sticky = true` + `powermizer_idle_ms = 300000`** *(recommended on AC)* — **zero clock locks**, **zero NVDEC clamp**, **zero utilization polling**. Holds native `PREFER_MAX_PERF` (`P0 | 1492–2100 MHz | 7001 MHz | Gen4`) while keyboard/mouse/trackpad are active; after 5 min with no input (or immediately on battery, quiet/low-power, sleep, RTD3, pause, or exit), drops to `adaptive` so the GPU rests in `P8` or scales itself for movies/games.
- **`mode = gpu-clock`** — safest event-boosted lower-power option; fastest standalone NVML call (`~10–21 ms`) with zero `SetMemoryLockedClocks` requirement.
- **`mode = gpu+mem` + `mem_sticky = true` + `mem_flat_desktop = true`** — pins desktop VRAM flat at `mem_min..mem_min` (e.g. `5501–5501 MHz` + `Gen4`) on AC (`p50 = 7.6–8.7 ms`), stopping both `405 ↔ 5501` wake stalls and needless `P3 ↔ P0` (`5501 ↔ 7001 MHz`) scroll overshoot (`~4 W` cooler than `P0`). Automatically **unlocks both GPU and VRAM completely** (`mem_locked=off`) during 3D games (`game_util_threshold = 75`), heavy 8K video decode (`dec_util_threshold = 70`, `≤250 ms` enter, `15 s` pause hold), `ctl game-on`, battery, sleep, quiet/low-power, RTD3, pause, or exit.
- **`mode = powermizer`** — toggles `ADAPTIVE ↔ PREFER_MAX_PERF` cleanly alongside an existing graphics clock floor daemon.
- **`gpu_max_mhz` / `mem_min_mhz` / `mem_max_mhz = auto`** — auto-detected from your GPU's VBIOS table.
- **`hold_ms = 6000` / `release_cooldown_ms = 300`** — tuned so brief reading pauses never trigger a wake delay while guarding against rapid thrashing.

---

## 🗺️ Roadmap
- Sway / wlroots IPC sensor adapter
- Niri (`NIRI_SOCKET`) event-stream adapter
- Optional KDE KWin & GNOME Mutter adapters
- Event-driven `platform_profile` (`POLLPRI`) and AC uevent monitoring
- Crowd-sourced benchmark matrix across RTX 20 / 30 / 40 / 50 (desktop & laptop, hybrid & MUX)

---

## 🤝 Contributing

Contributions are welcome — especially **GPU benchmark reports**!
Open a **Benchmark Report** issue with your `nvboostd probe` and `sudo nvboostd bench --duration 3` output, or see [`CONTRIBUTING.md`](CONTRIBUTING.md) for development rules.

---

## 📄 License

Released under the [MIT License](LICENSE) © 2026 **Jeme-2079** and `nvboostd` contributors.
