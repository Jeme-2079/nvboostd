//! Read-only `probe`, live CSV `monitor`, and reversible `bench` commands.

use crate::nvml::{Nvml, NvmlDevice, PowerMizerMode, NVML_ERROR_NO_PERMISSION};
use crate::sysinfo;
use std::time::{Duration, Instant};

fn fmt_pm_mask(mask: u32) -> String {
    let mut names = Vec::new();
    for m in [
        PowerMizerMode::Adaptive,
        PowerMizerMode::PreferMaxPerf,
        PowerMizerMode::Auto,
        PowerMizerMode::PreferConsistentPerf,
    ] {
        if (mask & m.bit()) != 0 {
            names.push(m.as_str());
        }
    }
    if names.is_empty() {
        "none".into()
    } else {
        names.join(", ")
    }
}

fn select_dev(nvml: &Nvml, gpu_index: u32, gpu_pci: Option<&str>) -> Result<NvmlDevice, String> {
    match gpu_pci {
        Some(bdf) => nvml.device_by_pci(bdf).map_err(|e| e.to_string()),
        None => nvml.device_by_index(gpu_index).map_err(|e| e.to_string()),
    }
}

pub fn probe(gpu_index: u32, gpu_pci: Option<&str>) -> Result<(), String> {
    let bdfs = sysinfo::find_nvidia_pci_bdfs();
    println!("=== nvboostd v{} probe (read-only) ===", env!("CARGO_PKG_VERSION"));
    println!("Kernel mod:   {}", sysinfo::nvidia_module_flavor());
    if !bdfs.is_empty() {
        println!(
            "PCI GPUs:     {}",
            bdfs.iter()
                .map(|b| format!("{b} ({})", sysinfo::pci_runtime_status(b).unwrap_or_else(|| "?".into())))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let nvml = Nvml::open().map_err(|e| e.to_string())?;
    let drv = nvml.driver_version().unwrap_or_else(|| "unknown".into());
    let count = nvml.device_count().map_err(|e| e.to_string())?;
    let dev = select_dev(&nvml, gpu_index, gpu_pci)?;
    let name = nvml.device_name(dev).unwrap_or_else(|| "unknown".into());
    let pci_bdf = nvml.pci_info(dev).map(|i| i.sysfs_bdf());
    let tel = nvml.telemetry(dev);
    let bounds = nvml.auto_clock_bounds(dev, 900);

    println!("Driver:       {drv} ({count} GPU(s) visible)");
    println!(
        "GPU:          {name} [{}]",
        pci_bdf.as_deref().unwrap_or("?")
    );
    if let Some(bdf) = pci_bdf.as_deref() {
        println!(
            "RTD3 status:  {}",
            sysinfo::pci_runtime_status(bdf).unwrap_or_else(|| "unknown".into())
        );
    }
    println!(
        "State:        P{} | Gfx {} MHz | Mem {} MHz | {} W | {} C | Util {}% (mem {}%)",
        tel.pstate.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.graphics_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.mem_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.power_mw
            .map(|v| format!("{:.2}", v as f64 / 1000.0))
            .unwrap_or_else(|| "?".into()),
        tel.temp_c.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.gpu_util.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.mem_util.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
    );
    println!(
        "PCIe Link:    Gen{} / max Gen{} (x{})",
        tel.pcie_gen.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.pcie_max_gen.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.pcie_width.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
    );
    match (tel.powermizer_current, tel.powermizer_supported) {
        (Some(cur), Some(mask)) => {
            let cur_name = PowerMizerMode::from_u32(cur)
                .map(PowerMizerMode::as_str)
                .unwrap_or("unknown");
            println!(
                "PowerMizer:   current={cur_name} ({cur}) | supported=0x{mask:x} [{list}]",
                list = fmt_pm_mask(mask)
            );
        }
        _ => println!("PowerMizer:   unavailable"),
    }
    println!(
        "NVML APIs:    powermizer={} gpu_lock={} mem_lock={}",
        nvml.has_powermizer_api(),
        nvml.has_gpu_lock_api(),
        nvml.has_mem_lock_api()
    );
    println!(
        "Auto bounds:  gpu={}-{} MHz | mem={}-{} MHz",
        bounds.gpu_min_mhz, bounds.gpu_max_mhz, bounds.mem_min_mhz, bounds.mem_max_mhz
    );

    println!("\nMemory / Graphics Clock Tiers:");
    for tier in nvml.memory_tiers(dev) {
        println!(
            "  Mem {:>4} MHz -> Gfx {:>4}..{:>4} MHz ({} steps)",
            tier.mem_mhz, tier.gfx_min_mhz, tier.gfx_max_mhz, tier.steps
        );
    }

    println!("\nEnvironment:");
    println!(
        "  AC mains:         {}",
        sysinfo::is_on_ac()
            .map(|b| if b { "online (AC)" } else { "offline (battery)" })
            .unwrap_or("none / desktop")
    );
    println!(
        "  platform_profile: {}",
        sysinfo::platform_profile().unwrap_or_else(|| "none".into())
    );
    println!(
        "  Hyprland socket2: {}",
        sysinfo::find_hyprland_socket2().unwrap_or_else(|| "not detected".into())
    );
    let (ev_ok, ev_int, ev_tot) = sysinfo::count_evdev_summary();
    println!(
        "  evdev devices:    {ev_ok}/{ev_int} interactive readable ({ev_tot} total nodes, non-interactive filtered out)"
    );

    if let Some((sbios, flips)) = sysinfo::kernel_health_counts() {
        println!("  kernel health:    SBIOS_0x25={sbios}  DRM_flip_timeouts={flips} (current boot)");
    }

    let conflicts = sysinfo::detect_conflicting_services();
    if conflicts.is_empty() {
        println!("  conflicts:        none detected");
    } else {
        println!("  conflicts:        {:?}", conflicts);
    }
    Ok(())
}

/// Live CSV logger (zero-root, respects RTD3 if suspended).
pub fn monitor(
    gpu_index: u32,
    gpu_pci: Option<&str>,
    interval_ms: u64,
    count: Option<u64>,
) -> Result<(), String> {
    let nvml = Nvml::open().map_err(|e| e.to_string())?;
    let dev = select_dev(&nvml, gpu_index, gpu_pci)?;
    let pci_bdf = nvml.pci_info(dev).map(|i| i.sysfs_bdf());
    println!("elapsed_ms,pstate,gr_mhz,mem_mhz,vid_mhz,power_w,temp_c,util_gpu,util_mem,util_dec,pcie_gen,powermizer");
    let start = Instant::now();
    let mut n = 0u64;
    loop {
        let ms = start.elapsed().as_millis() as u64;
        if pci_bdf
            .as_deref()
            .map(sysinfo::is_pci_suspended)
            .unwrap_or(false)
        {
            println!("{ms},D3cold,0,0,0,0.00,?,0,0,0,off,?");
        } else {
            let tel = nvml.telemetry(dev);
            println!(
                "{ms},P{},{},{},{},{},{},{},{},{},{},{}",
                tel.pstate.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.graphics_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.mem_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.video_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.power_mw
                    .map(|v| format!("{:.2}", v as f64 / 1000.0))
                    .unwrap_or_else(|| "?".into()),
                tel.temp_c.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.gpu_util.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.mem_util.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.dec_util.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.pcie_gen.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                tel.powermizer_current
                    .and_then(PowerMizerMode::from_u32)
                    .map(PowerMizerMode::as_str)
                    .unwrap_or("?"),
            );
        }
        n += 1;
        if count.map(|c| n >= c).unwrap_or(false) {
            break;
        }
        std::thread::sleep(Duration::from_millis(interval_ms.max(50)));
    }
    Ok(())
}

fn sample_line(label: &str, nvml: &Nvml, dev: NvmlDevice, switch_ms: Option<f64>) {
    let tel = nvml.telemetry(dev);
    let sw = switch_ms
        .map(|v| format!("switch={v:.2}ms | "))
        .unwrap_or_default();
    println!(
        "  [{label:<22}] {sw}P{} | Gfx {:>4} MHz | Mem {:>4} MHz | {:>5} W | {:>2} C | PCIe Gen{} | PM={}",
        tel.pstate.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.graphics_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.mem_mhz.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.power_mw
            .map(|v| format!("{:.2}", v as f64 / 1000.0))
            .unwrap_or_else(|| "?".into()),
        tel.temp_c.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.pcie_gen.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        tel.powermizer_current
            .and_then(PowerMizerMode::from_u32)
            .map(PowerMizerMode::as_str)
            .unwrap_or("?"),
    );
}

fn sample_ramp(
    label: &str,
    nvml: &Nvml,
    dev: NvmlDevice,
    t_call: Instant,
    baseline_pstate: Option<u32>,
    target_gfx_min: Option<u32>,
    target_mem_min: Option<u32>,
    settle_secs: u64,
) {
    let checkpoints_ms: &[u64] = &[25, 50, 100, 200, 400, 800];
    let mut reached_ms: Option<f64> = None;
    for &cp in checkpoints_ms {
        let elapsed = t_call.elapsed();
        let target = Duration::from_millis(cp);
        if target > elapsed {
            std::thread::sleep(target - elapsed);
        }
        let tel = nvml.telemetry(dev);
        let p_improved = match (baseline_pstate, tel.pstate) {
            (Some(b), Some(cur)) => cur < b,
            _ => false,
        };
        let g_ok = target_gfx_min
            .map(|tg| tel.graphics_mhz.map(|g| g >= tg).unwrap_or(false))
            .unwrap_or(true);
        let m_ok = target_mem_min
            .map(|tm| tel.mem_mhz.map(|m| m >= tm).unwrap_or(false))
            .unwrap_or(true);
        if reached_ms.is_none() && g_ok && m_ok && (p_improved || target_gfx_min.is_some() || target_mem_min.is_some()) {
            reached_ms = Some(t_call.elapsed().as_secs_f64() * 1000.0);
        }
        sample_line(&format!("{label} (+{cp}ms)"), nvml, dev, None);
    }
    let rem = Duration::from_secs(settle_secs).saturating_sub(t_call.elapsed());
    if !rem.is_zero() {
        std::thread::sleep(rem);
    }
    sample_line(&format!("{label} (settled)"), nvml, dev, None);
    if let Some(ms) = reached_ms {
        println!("    -> reached target asynchronously in ~{ms:.0} ms (NVML caches telemetry ~100-200 ms)");
    } else {
        println!("    -> did not reach target within first 800 ms (check settled line above)");
    }
}

fn wait_for_idle(label: &str, nvml: &Nvml, dev: NvmlDevice, switch_ms: Option<f64>) {
    let start = Instant::now();
    let max_wait = Duration::from_secs(6);
    while start.elapsed() < max_wait {
        std::thread::sleep(Duration::from_millis(500));
        if nvml.telemetry(dev).pstate.map(|p| p >= 5).unwrap_or(false) {
            break;
        }
    }
    sample_line(label, nvml, dev, switch_ms);
}

pub fn bench(
    gpu_index: u32,
    gpu_pci: Option<&str>,
    settle_secs: u64,
    force_gpu_reset: bool,
) -> Result<(), String> {
    let nvml = Nvml::open().map_err(|e| e.to_string())?;
    let dev = select_dev(&nvml, gpu_index, gpu_pci)?;
    let min_clock_active = sysinfo::nvidia_min_clock_active();
    let orig_pm = nvml
        .get_powermizer(dev)
        .ok()
        .and_then(|p| PowerMizerMode::from_u32(p.current_mode));
    let bounds = nvml.auto_clock_bounds(dev, 900);

    println!("=== nvboostd v{} bench (settle={settle_secs}s, auto bounds gpu={}-{} / mem={}-{} MHz) ===",
        env!("CARGO_PKG_VERSION"), bounds.gpu_min_mhz, bounds.gpu_max_mhz, bounds.mem_min_mhz, bounds.mem_max_mhz);
    println!("Note: NVML snapshots power/clock telemetry roughly every ~100-200 ms.");
    if min_clock_active {
        println!("NOTE: nvidia-min-clock.service is active — GPU clock lock tests skipped unless --force-gpu-reset.");
    }
    sample_line("baseline", &nvml, dev, None);

    // 1) PowerMizerMode_v1 = PREFER_MAX_PERF
    let base_p = nvml.telemetry(dev).pstate;
    println!("\n1) Testing PowerMizerMode_v1(PREFER_MAX_PERF)...");
    let t0 = Instant::now();
    match nvml.set_powermizer(dev, PowerMizerMode::PreferMaxPerf) {
        Ok(()) => {
            let sw = t0.elapsed().as_secs_f64() * 1000.0;
            sample_line("pm-max (t=0)", &nvml, dev, Some(sw));
            sample_ramp("pm-max", &nvml, dev, t0, base_p, None, Some(bounds.mem_max_mhz), settle_secs);
            let t1 = Instant::now();
            let _ = nvml.set_powermizer(dev, orig_pm.unwrap_or(PowerMizerMode::Adaptive));
            let swr = t1.elapsed().as_secs_f64() * 1000.0;
            wait_for_idle("pm-restored", &nvml, dev, Some(swr));
        }
        Err(e) if e.code == Some(NVML_ERROR_NO_PERMISSION) => {
            println!("  NO_PERMISSION — re-run with: sudo nvboostd bench");
            return Ok(());
        }
        Err(e) => println!("  UNSUPPORTED / ERROR: {e}"),
    }

    // 2) Memory locked clocks
    let base_p = nvml.telemetry(dev).pstate;
    println!("\n2) Testing MemoryLockedClocks({}, {})...", bounds.mem_min_mhz, bounds.mem_max_mhz);
    let t0 = Instant::now();
    match nvml.set_mem_locked_clocks(dev, bounds.mem_min_mhz, bounds.mem_max_mhz) {
        Ok(()) => {
            let sw = t0.elapsed().as_secs_f64() * 1000.0;
            sample_line("mem-lock (t=0)", &nvml, dev, Some(sw));
            sample_ramp("mem-lock", &nvml, dev, t0, base_p, None, Some(bounds.mem_min_mhz), settle_secs);
            let t1 = Instant::now();
            let _ = nvml.reset_mem_locked_clocks(dev);
            let swr = t1.elapsed().as_secs_f64() * 1000.0;
            wait_for_idle("mem-reset", &nvml, dev, Some(swr));
        }
        Err(e) => println!("  UNSUPPORTED / ERROR: {e}"),
    }

    // 3) GPU locked clocks
    println!("\n3) Testing GpuLockedClocks({}, {})...", bounds.gpu_min_mhz, bounds.gpu_max_mhz);
    if min_clock_active && !force_gpu_reset {
        println!("  SKIPPED (nvidia-min-clock.service active; pass --force-gpu-reset to test).");
    } else {
        let base_p = nvml.telemetry(dev).pstate;
        let t0 = Instant::now();
        match nvml.set_gpu_locked_clocks(dev, bounds.gpu_min_mhz, bounds.gpu_max_mhz) {
            Ok(()) => {
                let sw = t0.elapsed().as_secs_f64() * 1000.0;
                sample_line("gpu-lock (t=0)", &nvml, dev, Some(sw));
                sample_ramp("gpu-lock", &nvml, dev, t0, base_p, Some(bounds.gpu_min_mhz), Some(bounds.mem_min_mhz), settle_secs);
                let t1 = Instant::now();
                let _ = nvml.reset_gpu_locked_clocks(dev);
                let swr = t1.elapsed().as_secs_f64() * 1000.0;
                wait_for_idle("gpu-reset", &nvml, dev, Some(swr));
            }
            Err(e) => println!("  UNSUPPORTED / ERROR: {e}"),
        }
    }

    // 4) gpu+mem locked clocks (prevents P5/810MHz drift during long sessions)
    println!(
        "\n4) Testing gpu+mem (Gfx {}-{} + Mem {}-{})...",
        bounds.gpu_min_mhz, bounds.gpu_max_mhz, bounds.mem_min_mhz, bounds.mem_max_mhz
    );
    if min_clock_active && !force_gpu_reset {
        println!("  SKIPPED (nvidia-min-clock.service active; pass --force-gpu-reset to test).");
    } else {
        let base_p = nvml.telemetry(dev).pstate;
        let t0 = Instant::now();
        let g = nvml.set_gpu_locked_clocks(dev, bounds.gpu_min_mhz, bounds.gpu_max_mhz);
        let m = nvml.set_mem_locked_clocks(dev, bounds.mem_min_mhz, bounds.mem_max_mhz);
        match (g, m) {
            (Ok(()), Ok(())) => {
                let sw = t0.elapsed().as_secs_f64() * 1000.0;
                sample_line("gpu+mem (t=0)", &nvml, dev, Some(sw));
                sample_ramp("gpu+mem", &nvml, dev, t0, base_p, Some(bounds.gpu_min_mhz), Some(bounds.mem_min_mhz), settle_secs);
                let t1 = Instant::now();
                let _ = nvml.reset_mem_locked_clocks(dev);
                let _ = nvml.reset_gpu_locked_clocks(dev);
                let swr = t1.elapsed().as_secs_f64() * 1000.0;
                wait_for_idle("gpu+mem-reset", &nvml, dev, Some(swr));
            }
            (gr, mr) => {
                let _ = nvml.reset_mem_locked_clocks(dev);
                let _ = nvml.reset_gpu_locked_clocks(dev);
                println!("  UNSUPPORTED / ERROR: gpu={gr:?} mem={mr:?}");
            }
        }
    }

    println!("\nBench complete; original state restored.");
    Ok(())
}
