# Contributing to nvboostd

Contributions are very welcome — especially hardware benchmark data and compositor sensor adapters!

## High-Impact Ways to Help
1. **Submit GPU benchmark data**: run `nvboostd probe` and `sudo nvboostd bench --duration 3`, then open a *Benchmark Report* issue (see [`BENCHMARKS.md`](BENCHMARKS.md)).
2. **Compositor sensor adapters**: help add optional, zero-dependency adapters for Sway/wlroots, Niri (`NIRI_SOCKET`), KDE KWin, GNOME Mutter, or X11.
3. **Packaging**: RPM spec, Arch AUR `PKGBUILD`, NixOS module, or immutable distro recipes.
4. **Core improvements**: event-driven `platform_profile` (`POLLPRI`) / AC uevent monitoring, multi-GPU coordination, and test coverage.

## Development Rules
- **Zero external Rust crate dependencies** — keep `nvboostd` offline-buildable, tiny, and easy to audit as a privileged daemon.
- **Security first**: never recommend adding a user's desktop session to the `input` group; keep `nvboostd-evdev.service` isolated behind the boost-only socket.
- **Respect hardware safety**: never break RTD3 `D3cold` sleep on hybrid laptops, preserve suspend/resume guards (`#1473`), and keep anti-thrash dwell/cooldown logic (`#1248`).

## Local Checks
```bash
cargo test --offline
cargo build --release --offline
./target/release/nvboostd probe
```
*(If `rustfmt` and `clippy` are installed, please also run `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.)*
