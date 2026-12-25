mod bench;
mod config;
mod daemon;
mod governor;
mod nvml;
mod sensor;
mod sysinfo;

use config::{ActuationMode, Config, DEFAULT_CONFIG_PATH, DEFAULT_SOCKET_PATH};
use std::path::Path;

fn print_help() {
    println!(
        "\
nvboostd {} — Event-driven NVIDIA GSP/PowerMizer pre-boost daemon

USAGE:
  nvboostd probe [--gpu N] [--pci BDF]
  nvboostd monitor [--gpu N] [--pci BDF] [--interval-ms MS] [--count N]
  nvboostd bench [--gpu N] [--pci BDF] [--duration SECS] [--force-gpu-reset]
  nvboostd daemon [--config PATH] [--socket PATH] [--boost-socket PATH] [--mode MODE] [--dry-run]
  nvboostd sensor [--socket PATH] [--no-hyprland] [--no-evdev] [--scroll-only] [--coalesce-ms MS] [--quiet]
  nvboostd ctl <boost|keepalive [MS]|game-on|game-off|sleep|wake|pause|resume|status|ping> [--socket PATH]

MODES:
  auto | powermizer | gpu-clock | mem-clock | gpu+mem | powermizer+mem | combo

EXAMPLES:
  nvboostd probe
  nvboostd monitor --interval-ms 250 --count 40
  sudo nvboostd bench --duration 3
  nvboostd daemon --dry-run --socket /tmp/nvboostd.sock
  nvboostd sensor --no-evdev --socket /run/nvboostd/nvboostd.sock
",
        env!("CARGO_PKG_VERSION")
    );
}

fn next_arg(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value after {flag}"))
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        print_help();
        return Ok(());
    };

    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        "probe" => {
            let mut gpu = 0u32;
            let mut pci: Option<String> = None;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--gpu" => gpu = next_arg(&mut args, "--gpu")?.parse().map_err(|_| "bad --gpu")?,
                    "--pci" => pci = Some(next_arg(&mut args, "--pci")?),
                    other => return Err(format!("unknown probe flag: {other}")),
                }
            }
            bench::probe(gpu, pci.as_deref())
        }
        "monitor" => {
            let mut gpu = 0u32;
            let mut pci: Option<String> = None;
            let mut interval_ms = 250u64;
            let mut count: Option<u64> = None;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--gpu" => gpu = next_arg(&mut args, "--gpu")?.parse().map_err(|_| "bad --gpu")?,
                    "--pci" => pci = Some(next_arg(&mut args, "--pci")?),
                    "--interval-ms" => {
                        interval_ms = next_arg(&mut args, "--interval-ms")?
                            .parse()
                            .map_err(|_| "bad --interval-ms")?
                    }
                    "--count" => {
                        count = Some(
                            next_arg(&mut args, "--count")?
                                .parse()
                                .map_err(|_| "bad --count")?,
                        )
                    }
                    other => return Err(format!("unknown monitor flag: {other}")),
                }
            }
            bench::monitor(gpu, pci.as_deref(), interval_ms, count)
        }
        "bench" => {
            let mut gpu = 0u32;
            let mut pci: Option<String> = None;
            let mut secs = 3u64;
            let mut force_gpu_reset = false;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--gpu" => gpu = next_arg(&mut args, "--gpu")?.parse().map_err(|_| "bad --gpu")?,
                    "--pci" => pci = Some(next_arg(&mut args, "--pci")?),
                    "--duration" => {
                        secs = next_arg(&mut args, "--duration")?
                            .parse()
                            .map_err(|_| "bad --duration")?
                    }
                    "--force-gpu-reset" => force_gpu_reset = true,
                    other => return Err(format!("unknown bench flag: {other}")),
                }
            }
            bench::bench(gpu, pci.as_deref(), secs, force_gpu_reset)
        }
        "daemon" => {
            let mut config_path: Option<String> = None;
            let mut socket_override: Option<String> = None;
            let mut boost_socket_override: Option<String> = None;
            let mut mode_override: Option<ActuationMode> = None;
            let mut dry_run = false;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--config" => config_path = Some(next_arg(&mut args, "--config")?),
                    "--socket" => socket_override = Some(next_arg(&mut args, "--socket")?),
                    "--boost-socket" => {
                        boost_socket_override = Some(next_arg(&mut args, "--boost-socket")?)
                    }
                    "--mode" => {
                        let m = next_arg(&mut args, "--mode")?;
                        mode_override = Some(
                            ActuationMode::from_str(&m)
                                .ok_or_else(|| format!("invalid --mode '{m}'"))?,
                        );
                    }
                    "--dry-run" => dry_run = true,
                    other => return Err(format!("unknown daemon flag: {other}")),
                }
            }
            let mut cfg = match config_path {
                Some(p) => Config::load(Path::new(&p))?,
                None if Path::new(DEFAULT_CONFIG_PATH).exists() => {
                    Config::load(Path::new(DEFAULT_CONFIG_PATH))?
                }
                None => Config::default(),
            };
            if let Some(s) = socket_override {
                cfg.socket_path = s;
            }
            if let Some(bs) = boost_socket_override {
                cfg.boost_socket_path = Some(bs);
            }
            if let Some(m) = mode_override {
                cfg.mode = m;
            }
            cfg.validate()?;
            daemon::run(cfg, dry_run)
        }
        "sensor" => {
            let mut opts = sensor::SensorOptions {
                socket_path: DEFAULT_SOCKET_PATH.to_string(),
                enable_hyprland: true,
                enable_evdev: true,
                scroll_only: false,
                coalesce_ms: 50,
                quiet: false,
            };
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--socket" => opts.socket_path = next_arg(&mut args, "--socket")?,
                    "--no-hyprland" => opts.enable_hyprland = false,
                    "--no-evdev" => opts.enable_evdev = false,
                    "--scroll-only" => opts.scroll_only = true,
                    "--coalesce-ms" => {
                        opts.coalesce_ms = next_arg(&mut args, "--coalesce-ms")?
                            .parse()
                            .map_err(|_| "bad --coalesce-ms")?
                    }
                    "--quiet" => opts.quiet = true,
                    other => return Err(format!("unknown sensor flag: {other}")),
                }
            }
            sensor::run(opts)
        }
        "ctl" => {
            let mut socket = DEFAULT_SOCKET_PATH.to_string();
            let mut words = Vec::new();
            while let Some(a) = args.next() {
                if a == "--socket" {
                    socket = next_arg(&mut args, "--socket")?;
                } else {
                    words.push(a);
                }
            }
            if words.is_empty() {
                return Err("usage: nvboostd ctl <command> [--socket PATH]".into());
            }
            let verb = words[0].to_ascii_uppercase().replace('-', "_");
            let cmd_line = if words.len() > 1 {
                format!("{verb} {}", words[1..].join(" "))
            } else {
                verb
            };
            let reply = daemon::send_command(&socket, &cmd_line)?;
            println!("{reply}");
            Ok(())
        }
        other => Err(format!("unknown command '{other}' (run `nvboostd --help`)")),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
