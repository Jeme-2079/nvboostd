//! Minimal Linux sysfs, PCI RTD3, group/peercred, and clock helpers (zero external deps).

use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::process::Command;

const CLOCK_MONOTONIC: i32 = 1;
const CLOCK_BOOTTIME: i32 = 7;

const SOL_SOCKET: c_int = 1;
const SO_PEERCRED: c_int = 17;

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}

#[repr(C)]
struct Group {
    gr_name: *mut c_char,
    gr_passwd: *mut c_char,
    gr_gid: u32,
    gr_mem: *mut *mut c_char,
}

extern "C" {
    fn clock_gettime(clk_id: i32, tp: *mut Timespec) -> i32;
    fn getsockopt(
        fd: c_int,
        level: c_int,
        optname: c_int,
        optval: *mut c_void,
        optlen: *mut c_uint,
    ) -> c_int;
    fn getgrnam(name: *const c_char) -> *mut Group;
}

fn read_clock_ms(clk_id: i32) -> Option<u64> {
    let mut ts = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { clock_gettime(clk_id, &mut ts) };
    if rc == 0 {
        Some((ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000)
    } else {
        None
    }
}

/// Returns `CLOCK_BOOTTIME - CLOCK_MONOTONIC` in ms.
/// A jump in this offset means the kernel suspended and resumed.
pub fn sleep_offset_ms() -> Option<u64> {
    let boot = read_clock_ms(CLOCK_BOOTTIME)?;
    let mono = read_clock_ms(CLOCK_MONOTONIC)?;
    Some(boot.saturating_sub(mono))
}

/// Returns the connecting Unix socket peer's UID via `SO_PEERCRED`.
pub fn peer_uid(fd: i32) -> Option<u32> {
    let mut cred = Ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<Ucred>() as c_uint;
    let rc = unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            SO_PEERCRED,
            &mut cred as *mut Ucred as *mut c_void,
            &mut len,
        )
    };
    if rc == 0 {
        Some(cred.uid)
    } else {
        None
    }
}

/// Resolves a Linux group name to its numeric GID.
pub fn lookup_gid(name: &str) -> Option<u32> {
    let c = CString::new(name).ok()?;
    let gr = unsafe { getgrnam(c.as_ptr()) };
    if gr.is_null() {
        None
    } else {
        unsafe { Some((*gr).gr_gid) }
    }
}

/// Enumerates NVIDIA GPU PCI BDFs via sysfs (never wakes sleeping GPUs!).
pub fn find_nvidia_pci_bdfs() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(dir) = fs::read_dir("/sys/bus/pci/devices") else {
        return out;
    };
    for entry in dir.flatten() {
        let p = entry.path();
        let vendor = fs::read_to_string(p.join("vendor")).unwrap_or_default();
        if vendor.trim() != "0x10de" {
            continue;
        }
        let class = fs::read_to_string(p.join("class")).unwrap_or_default();
        let c = class.trim();
        if c.starts_with("0x0300") || c.starts_with("0x0302") {
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    out.sort();
    out
}

/// Reads `/sys/bus/pci/devices/<bdf>/power/runtime_status` (`active`, `suspended`, etc.).
pub fn pci_runtime_status(bdf: &str) -> Option<String> {
    let p = format!("/sys/bus/pci/devices/{bdf}/power/runtime_status");
    let s = fs::read_to_string(p).ok()?;
    let t = s.trim().to_ascii_lowercase();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

pub fn is_pci_suspended(bdf: &str) -> bool {
    pci_runtime_status(bdf).as_deref() == Some("suspended")
}

/// Reads `/sys/class/power_supply/*` to detect AC mains online status.
/// Returns `None` if no Mains supply is found (e.g. desktop).
pub fn is_on_ac() -> Option<bool> {
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    let mut found_mains = false;
    for entry in dir.flatten() {
        let p = entry.path();
        let kind = fs::read_to_string(p.join("type")).unwrap_or_default();
        if kind.trim().eq_ignore_ascii_case("Mains") {
            found_mains = true;
            if let Ok(online) = fs::read_to_string(p.join("online")) {
                if online.trim() == "1" {
                    return Some(true);
                }
            }
        }
    }
    if found_mains {
        Some(false)
    } else {
        None
    }
}

/// Reads the active ACPI platform profile (`low-power`, `quiet`, `balanced`, `performance`, etc.).
pub fn platform_profile() -> Option<String> {
    let candidates = [
        "/sys/firmware/acpi/platform_profile",
        "/sys/class/platform-profile/platform-profile-0/profile",
    ];
    for path in candidates {
        if let Ok(s) = fs::read_to_string(path) {
            let trimmed = s.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

pub fn is_powersave_profile(profile: Option<&str>) -> bool {
    matches!(
        profile.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("low-power") | Some("quiet")
    )
}

/// Detects `nvidia-open` vs closed kernel module flavor (read-only).
pub fn nvidia_module_flavor() -> String {
    if !Path::new("/sys/module/nvidia").exists() {
        return "nvidia module not loaded".into();
    }
    if let Ok(out) = Command::new("modinfo").args(["-F", "license", "nvidia"]).output() {
        if out.status.success() {
            let lic = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if lic.contains("MIT") || lic.contains("GPL") {
                return format!("nvidia-open ({lic})");
            }
            if !lic.is_empty() {
                return format!("proprietary closed ({lic})");
            }
        }
    }
    "unknown".into()
}

/// One-shot diagnostic check for known R620 SBIOS & DRM flip-timeout log messages in current boot.
pub fn kernel_health_counts() -> Option<(usize, usize)> {
    let out = Command::new("journalctl")
        .args(["-b", "-k", "--no-pager"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let sbios = text
        .lines()
        .filter(|l| l.contains("platform_request_handler_ctrl"))
        .count();
    let flips = text
        .lines()
        .filter(|l| l.contains("Flip event timeout"))
        .count();
    Some((sbios, flips))
}

/// One-shot check (startup / `probe` only — never polled) for known competing GPU clock daemons.
/// Gracefully skips if running in a restricted sandbox where `systemctl` cannot connect.
pub fn detect_conflicting_services() -> Vec<String> {
    let mut found = Vec::new();
    for unit in ["nvidia-min-clock.service", "nvidia-pstated.service"] {
        if let Ok(out) = Command::new("systemctl")
            .args(["is-active", unit])
            .output()
        {
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "active" {
                found.push(unit.to_string());
            }
        }
    }
    found
}

pub fn nvidia_min_clock_active() -> bool {
    detect_conflicting_services()
        .iter()
        .any(|u| u == "nvidia-min-clock.service")
}

/// Detects active Hyprland event socket (`socket2`).
pub fn find_hyprland_socket2() -> Option<String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        let p = format!("{runtime}/hypr/{sig}/.socket2.sock");
        if Path::new(&p).exists() {
            return Some(p);
        }
    }
    let hypr_dir = fs::read_dir(format!("{runtime}/hypr")).ok()?;
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for entry in hypr_dir.flatten() {
        let sock = entry.path().join(".socket2.sock");
        if sock.exists() {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                best = Some((mtime, sock.to_string_lossy().into_owned()));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub fn parse_hex_bitmap_bits(s: &str) -> Vec<u64> {
    s.split_whitespace()
        .rev()
        .filter_map(|w| u64::from_str_radix(w, 16).ok())
        .collect()
}

pub fn bitmap_has_bit(words: &[u64], bit: usize) -> bool {
    let wi = bit / 64;
    let bi = bit % 64;
    words
        .get(wi)
        .map(|w| (w & (1u64 << bi)) != 0)
        .unwrap_or(false)
}

pub fn bitmap_popcount_low(words: &[u64], max_words: usize) -> u32 {
    words.iter().take(max_words).map(|w| w.count_ones()).sum()
}

/// Pure classifier determining whether an input device is a real interactive
/// mouse, touchpad, touchscreen, or keyboard (excluding lid/power/audio/PC-speaker).
pub fn is_interactive_evdev_caps(ev_hex: &str, rel_hex: &str, abs_hex: &str, key_hex: &str) -> bool {
    let ev = parse_hex_bitmap_bits(ev_hex);
    let rel = parse_hex_bitmap_bits(rel_hex);
    let abs = parse_hex_bitmap_bits(abs_hex);
    let key = parse_hex_bitmap_bits(key_hex);

    if bitmap_has_bit(&ev, 2) {
        // EV_REL: REL_X(0), REL_Y(1), REL_HWHEEL(6), REL_WHEEL(8), REL_WHEEL_HI_RES(11), REL_HWHEEL_HI_RES(12)
        if [0, 1, 6, 8, 11, 12]
            .iter()
            .any(|&b| bitmap_has_bit(&rel, b))
        {
            return true;
        }
    }

    if bitmap_has_bit(&ev, 3) {
        // Multi-touch touchpad/screen: ABS_MT_POSITION_X(0x35), ABS_MT_POSITION_Y(0x36)
        if bitmap_has_bit(&abs, 0x35) || bitmap_has_bit(&abs, 0x36) {
            return true;
        }
        // Single-touch absolute pointer with BTN_TOUCH(0x14a) or BTN_TOOL_FINGER(0x145)
        if (bitmap_has_bit(&abs, 0) || bitmap_has_bit(&abs, 1))
            && (bitmap_has_bit(&key, 0x14a) || bitmap_has_bit(&key, 0x145))
        {
            return true;
        }
    }

    if bitmap_has_bit(&ev, 1) {
        // Real keyboards expose dozens of standard key codes in bits 0..127;
        // Power Button / Video Bus / Wireless Radio Control expose only 1-4 keys.
        if bitmap_popcount_low(&key, 2) >= 16 {
            return true;
        }
    }

    false
}

pub fn is_interactive_evdev_node(dev_name: &str) -> bool {
    let base = format!("/sys/class/input/{dev_name}/device/capabilities");
    let rd = |f: &str| fs::read_to_string(format!("{base}/{f}")).unwrap_or_default();
    is_interactive_evdev_caps(&rd("ev"), &rd("rel"), &rd("abs"), &rd("key"))
}

pub fn evdev_node_name(dev_name: &str) -> String {
    fs::read_to_string(format!("/sys/class/input/{dev_name}/device/name"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| dev_name.to_string())
}

/// Returns `(readable_interactive, total_interactive, total_event_nodes)`.
pub fn count_evdev_summary() -> (usize, usize, usize) {
    let Ok(dir) = fs::read_dir("/dev/input") else {
        return (0, 0, 0);
    };
    let mut total_nodes = 0usize;
    let mut total_interactive = 0usize;
    let mut readable_interactive = 0usize;
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("event") {
            continue;
        }
        total_nodes += 1;
        if is_interactive_evdev_node(&name) {
            total_interactive += 1;
            if fs::File::open(entry.path()).is_ok() {
                readable_interactive += 1;
            }
        }
    }
    (readable_interactive, total_interactive, total_nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_real_vs_junk_evdev_devices() {
        assert!(!is_interactive_evdev_caps("21", "0", "0", "0")); // Lid / HDA audio
        assert!(!is_interactive_evdev_caps("3", "0", "0", "100000 0 0 0")); // Power / Video Bus
        assert!(!is_interactive_evdev_caps("40001", "0", "0", "0")); // PC Speaker
        assert!(is_interactive_evdev_caps("17", "1943", "0", "0")); // Mouse
        assert!(is_interactive_evdev_caps("1b", "0", "2e0800000000003", "0")); // Touchpad
        assert!(is_interactive_evdev_caps(
            "120013",
            "0",
            "0",
            "402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe"
        )); // Keyboard
    }
}
