//! Configuration parser (`key = value`, `#` comments, zero external deps).

use crate::nvml::PowerMizerMode;
use std::fs;
use std::path::Path;

pub const DEFAULT_SOCKET_PATH: &str = "/run/nvboostd/nvboostd.sock";
pub const DEFAULT_CONFIG_PATH: &str = "/etc/nvboostd.conf";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActuationMode {
    /// Automatically pick `powermizer` if supported, else `gpu-clock`.
    Auto,
    /// Toggle NVML PowerMizer mode (ADAPTIVE/AUTO <-> PREFER_MAX_PERF).
    PowerMizer,
    /// Toggle NVML graphics locked clocks (`gpu_min_mhz..gpu_max_mhz` <-> reset).
    GpuClock,
    /// Toggle NVML memory locked clocks (`mem_min_mhz..mem_max_mhz` <-> reset).
    MemClock,
    /// Toggle graphics AND memory clock floors together (prevents P5/810MHz drift).
    GpuAndMem,
    /// Toggle PowerMizer AND memory clock floor together.
    PowerMizerAndMem,
    /// Toggle PowerMizer AND graphics clock floor together.
    Combo,
}

impl ActuationMode {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "powermizer" | "pm" => Some(Self::PowerMizer),
            "gpu-clock" | "gpu_clock" | "lgc" => Some(Self::GpuClock),
            "mem-clock" | "mem_clock" | "lmc" => Some(Self::MemClock),
            "gpu+mem" | "gpu_mem" | "lgc+lmc" => Some(Self::GpuAndMem),
            "powermizer+mem" | "pm+mem" | "pm_mem" => Some(Self::PowerMizerAndMem),
            "combo" | "powermizer+gpu" | "pm+gpu" => Some(Self::Combo),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryPolicy {
    Pause,
    Tight,
    Allow,
}

impl BatteryPolicy {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pause" | "off" | "disable" => Some(Self::Pause),
            "tight" | "short" => Some(Self::Tight),
            "allow" | "on" => Some(Self::Allow),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Tight => "tight",
            Self::Allow => "allow",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub gpu_index: u32,
    pub gpu_pci: Option<String>,
    pub socket_path: String,
    pub socket_mode: u32,
    /// Optional boost-only socket (`BOOST`, `KEEPALIVE`, `PING` only) for
    /// isolated `DynamicUser` `nvboostd-evdev.service` in group `input`.
    pub boost_socket_path: Option<String>,
    pub boost_socket_group: Option<String>,
    pub mode: ActuationMode,
    pub idle_powermizer: PowerMizerMode,
    /// Hold PowerMizer at `prefer-max-perf` continuously on AC (zero clock locks,
    /// zero NVDEC clamp, zero workload detectors). Drops back to `idle_powermizer`
    /// (`adaptive`) on battery, quiet/low-power, sleep, RTD3, manual pause, or exit.
    pub powermizer_sticky: bool,
    /// When `powermizer_sticky = true`, drop back to `idle_powermizer` (`adaptive`,
    /// `P8`) after this many ms with no input AND idle GPU/video (`0` = always on AC).
    pub powermizer_idle_ms: u64,
    /// Activity keepalive thresholds (polled every 2 s while awake) so movies,
    /// games, and compute jobs stay in `prefer-max-perf` without touching input.
    pub keepalive_gpu_pct: u32,
    pub keepalive_dec_pct: u32,
    /// `0` = auto-detect from GPU's VBIOS supported clock table.
    pub gpu_min_mhz: u32,
    pub gpu_max_mhz: u32,
    pub mem_min_mhz: u32,
    pub mem_max_mhz: u32,
    /// Keep the VRAM clock lock held continuously on AC (not paused/battery/sleep)
    /// to avoid repeated `mclk` transition stalls (#1248).
    /// Resets cleanly on battery, quiet/low-power, sleep, RTD3, manual pause, or exit.
    pub mem_sticky: bool,
    /// When `mem_sticky = true`, pin desktop VRAM flat at `mem_min..mem_min` (e.g.
    /// `5501..5501`) to stop needless `P3 <-> P0` (`5501 <-> 7001 MHz`) overshoot
    /// during light scrolling. All locks reset completely during 3D games and
    /// heavy NVDEC video decode (`GameAuto`/`GameExplicit`).
    pub mem_flat_desktop: bool,
    pub hold_ms: u64,
    pub battery_hold_ms: u64,
    pub min_boost_ms: u64,
    pub release_cooldown_ms: u64,
    pub resume_guard_ms: u64,
    pub respect_platform_profile: bool,
    pub rtd3_aware: bool,
    pub on_battery: BatteryPolicy,
    pub game_util_threshold: u32,
    /// NVDEC hardware decoder utilization % that triggers auto-passthrough
    /// (releases all GPU and VRAM locks so GSP-RM runs 8K60 / heavy video decode
    /// unconstrained). Set `0` to disable.
    pub dec_util_threshold: u32,
    pub dec_enter_ms: u64,
    pub dec_exit_ms: u64,
    pub dec_check_ms: u64,
    pub game_enter_ms: u64,
    pub game_exit_threshold: u32,
    pub game_exit_ms: u64,
    pub game_check_ms: u64,
    pub ignore_conflicts: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gpu_index: 0,
            gpu_pci: None,
            socket_path: DEFAULT_SOCKET_PATH.to_string(),
            socket_mode: 0o660,
            boost_socket_path: None,
            boost_socket_group: Some("input".to_string()),
            mode: ActuationMode::Auto,
            idle_powermizer: PowerMizerMode::Adaptive,
            powermizer_sticky: false,
            powermizer_idle_ms: 0,
            keepalive_gpu_pct: 15,
            keepalive_dec_pct: 5,
            gpu_min_mhz: 900,
            gpu_max_mhz: 0,
            mem_min_mhz: 0,
            mem_max_mhz: 0,
            mem_sticky: false,
            mem_flat_desktop: false,
            hold_ms: 6000,
            battery_hold_ms: 600,
            min_boost_ms: 1500,
            release_cooldown_ms: 300,
            resume_guard_ms: 4000,
            respect_platform_profile: true,
            rtd3_aware: true,
            on_battery: BatteryPolicy::Pause,
            game_util_threshold: 75,
            dec_util_threshold: 70,
            dec_enter_ms: 0,
            dec_exit_ms: 15000,
            dec_check_ms: 250,
            game_enter_ms: 3000,
            game_exit_threshold: 30,
            game_exit_ms: 2500,
            game_check_ms: 2000,
            ignore_conflicts: false,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("failed to read config {}: {e}", path.display()))?;
        Self::parse(&content)
    }

    pub fn parse(content: &str) -> Result<Self, String> {
        let mut cfg = Self::default();
        for (idx, raw) in content.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
                continue;
            }
            let (k, v) = line
                .split_once('=')
                .ok_or_else(|| format!("line {line_no}: expected key = value"))?;
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            match key {
                "gpu_index" => cfg.gpu_index = parse_u32(line_no, key, val)?,
                "gpu_pci" => {
                    cfg.gpu_pci = if val.is_empty() || val.eq_ignore_ascii_case("auto") {
                        None
                    } else {
                        Some(val.to_string())
                    };
                }
                "socket_path" => cfg.socket_path = val.to_string(),
                "socket_mode" => {
                    cfg.socket_mode = u32::from_str_radix(val.trim_start_matches("0o"), 8)
                        .map_err(|_| format!("line {line_no}: invalid octal {key}={val}"))?;
                }
                "boost_socket_path" => {
                    cfg.boost_socket_path = if val.is_empty() || val.eq_ignore_ascii_case("none") {
                        None
                    } else {
                        Some(val.to_string())
                    };
                }
                "boost_socket_group" => {
                    cfg.boost_socket_group = if val.is_empty() || val.eq_ignore_ascii_case("none") {
                        None
                    } else {
                        Some(val.to_string())
                    };
                }
                "mode" => {
                    cfg.mode = ActuationMode::from_str(val)
                        .ok_or_else(|| format!("line {line_no}: invalid mode '{val}'"))?;
                }
                "idle_powermizer" => {
                    cfg.idle_powermizer = PowerMizerMode::from_name(val)
                        .ok_or_else(|| format!("line {line_no}: invalid {key} '{val}'"))?;
                }
                "powermizer_sticky" => cfg.powermizer_sticky = parse_bool(line_no, key, val)?,
                "powermizer_idle_ms" => cfg.powermizer_idle_ms = parse_u64(line_no, key, val)?,
                "keepalive_gpu_pct" => cfg.keepalive_gpu_pct = parse_u32(line_no, key, val)?,
                "keepalive_dec_pct" => cfg.keepalive_dec_pct = parse_u32(line_no, key, val)?,
                "gpu_min_mhz" => cfg.gpu_min_mhz = parse_auto_u32(line_no, key, val)?,
                "gpu_max_mhz" => cfg.gpu_max_mhz = parse_auto_u32(line_no, key, val)?,
                "mem_min_mhz" => cfg.mem_min_mhz = parse_auto_u32(line_no, key, val)?,
                "mem_max_mhz" => cfg.mem_max_mhz = parse_auto_u32(line_no, key, val)?,
                "mem_sticky" => cfg.mem_sticky = parse_bool(line_no, key, val)?,
                "mem_flat_desktop" => cfg.mem_flat_desktop = parse_bool(line_no, key, val)?,
                "hold_ms" => cfg.hold_ms = parse_u64(line_no, key, val)?,
                "battery_hold_ms" => cfg.battery_hold_ms = parse_u64(line_no, key, val)?,
                "min_boost_ms" => cfg.min_boost_ms = parse_u64(line_no, key, val)?,
                "release_cooldown_ms" => cfg.release_cooldown_ms = parse_u64(line_no, key, val)?,
                "resume_guard_ms" => cfg.resume_guard_ms = parse_u64(line_no, key, val)?,
                "respect_platform_profile" => {
                    cfg.respect_platform_profile = parse_bool(line_no, key, val)?;
                }
                "rtd3_aware" => cfg.rtd3_aware = parse_bool(line_no, key, val)?,
                "on_battery" => {
                    cfg.on_battery = BatteryPolicy::from_str(val)
                        .ok_or_else(|| format!("line {line_no}: invalid {key} '{val}'"))?;
                }
                "game_util_threshold" => cfg.game_util_threshold = parse_u32(line_no, key, val)?,
                "dec_util_threshold" => cfg.dec_util_threshold = parse_u32(line_no, key, val)?,
                "dec_enter_ms" => cfg.dec_enter_ms = parse_u64(line_no, key, val)?,
                "dec_exit_ms" => cfg.dec_exit_ms = parse_u64(line_no, key, val)?,
                "dec_check_ms" => cfg.dec_check_ms = parse_u64(line_no, key, val)?,
                "game_enter_ms" => cfg.game_enter_ms = parse_u64(line_no, key, val)?,
                "game_exit_threshold" => cfg.game_exit_threshold = parse_u32(line_no, key, val)?,
                "game_exit_ms" => cfg.game_exit_ms = parse_u64(line_no, key, val)?,
                "game_check_ms" => cfg.game_check_ms = parse_u64(line_no, key, val)?,
                "ignore_conflicts" => cfg.ignore_conflicts = parse_bool(line_no, key, val)?,
                other => return Err(format!("line {line_no}: unknown config key '{other}'")),
            }
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.gpu_max_mhz != 0 && self.gpu_min_mhz > self.gpu_max_mhz {
            return Err("gpu_min_mhz cannot exceed gpu_max_mhz".into());
        }
        if self.mem_max_mhz != 0 && self.mem_min_mhz > self.mem_max_mhz {
            return Err("mem_min_mhz cannot exceed mem_max_mhz".into());
        }
        if self.socket_path.is_empty() {
            return Err("socket_path cannot be empty".into());
        }
        Ok(())
    }
}

fn parse_u32(line_no: usize, key: &str, val: &str) -> Result<u32, String> {
    val.parse::<u32>()
        .map_err(|_| format!("line {line_no}: invalid integer for {key}: '{val}'"))
}

fn parse_auto_u32(line_no: usize, key: &str, val: &str) -> Result<u32, String> {
    if val.eq_ignore_ascii_case("auto") {
        Ok(0)
    } else {
        parse_u32(line_no, key, val)
    }
}

fn parse_u64(line_no: usize, key: &str, val: &str) -> Result<u64, String> {
    val.parse::<u64>()
        .map_err(|_| format!("line {line_no}: invalid integer for {key}: '{val}'"))
}

fn parse_bool(line_no: usize, key: &str, val: &str) -> Result<bool, String> {
    match val.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("line {line_no}: invalid bool for {key}: '{val}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_v02_config_with_auto_clocks() {
        let txt = r#"
            mode = gpu+mem
            gpu_max_mhz = auto
            mem_min_mhz = auto
            mem_max_mhz = auto
            mem_sticky = true
            mem_flat_desktop = true
            powermizer_sticky = true
            powermizer_idle_ms = 300000
            keepalive_gpu_pct = 15
            keepalive_dec_pct = 5
            boost_socket_path = /run/nvboostd/boost.sock
            boost_socket_group = input
            rtd3_aware = true
            game_util_threshold = 75
            dec_util_threshold = 70
            dec_enter_ms = 0
            dec_exit_ms = 15000
            dec_check_ms = 250
            hold_ms = 6000
            release_cooldown_ms = 300
        "#;
        let c = Config::parse(txt).unwrap();
        assert_eq!(c.mode, ActuationMode::GpuAndMem);
        assert_eq!(c.gpu_max_mhz, 0);
        assert_eq!(c.mem_min_mhz, 0);
        assert_eq!(c.mem_max_mhz, 0);
        assert_eq!(
            c.boost_socket_path.as_deref(),
            Some("/run/nvboostd/boost.sock")
        );
        assert!(c.rtd3_aware);
        assert!(c.mem_sticky);
        assert!(c.mem_flat_desktop);
        assert!(c.powermizer_sticky);
        assert_eq!(c.powermizer_idle_ms, 300000);
        assert_eq!(c.keepalive_gpu_pct, 15);
        assert_eq!(c.keepalive_dec_pct, 5);
        assert_eq!(c.dec_util_threshold, 70);
        assert_eq!(c.dec_enter_ms, 0);
        assert_eq!(c.dec_exit_ms, 15000);
        assert_eq!(c.dec_check_ms, 250);
        assert_eq!(c.hold_ms, 6000);
    }

    #[test]
    fn reject_inverted_clocks() {
        let err = Config::parse("gpu_min_mhz = 2100\ngpu_max_mhz = 900").unwrap_err();
        assert!(err.contains("gpu_min_mhz"));
    }
}
