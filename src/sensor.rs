//! Event sensor: watches Hyprland `socket2` AND/OR capability-filtered
//! `/dev/input/event*` devices (skipping lid/power/audio/PC-speaker nodes).
//!
//! Security recommendation for public deployments:
//!   - Run `nvboostd sensor --no-evdev` as an unprivileged user session service.
//!   - Run `nvboostd sensor --no-hyprland --socket /run/nvboostd/boost.sock`
//!     inside the isolated `nvboostd-evdev.service` (`DynamicUser=yes` +
//!     `SupplementaryGroups=input`), so the user account never joins `input`.

use crate::sysinfo;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const O_NONBLOCK: i32 = 0o4000;
const POLLIN: i16 = 0x0001;
const POLLHUP: i16 = 0x0010;
const POLLERR: i16 = 0x0008;

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIGPIPE: i32 = 13;
const SIG_IGN: usize = 1;

const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    tv_sec: isize,
    tv_usec: isize,
    type_: u16,
    code: u16,
    value: i32,
}

extern "C" {
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
}

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_signal(_sig: i32) {
    RUNNING.store(false, Ordering::SeqCst);
}

#[derive(Debug, Clone)]
pub struct SensorOptions {
    pub socket_path: String,
    pub enable_hyprland: bool,
    pub enable_evdev: bool,
    pub scroll_only: bool,
    pub coalesce_ms: u64,
    pub quiet: bool,
}

fn is_hypr_boost_event(line: &str) -> Option<&'static str> {
    let prefix = line.split(">>").next()?;
    match prefix {
        "workspace" | "workspacev2" => Some("hypr-workspace"),
        "focusedmon" | "focusedmonv2" => Some("hypr-monitor"),
        "activewindow" | "activewindowv2" => Some("hypr-focus"),
        "openwindow" => Some("hypr-open-win"),
        "closewindow" => Some("hypr-close-win"),
        "movewindow" | "movewindowv2" => Some("hypr-move-win"),
        "openlayer" | "closelayer" => Some("hypr-layer"),
        "changefloatingmode" => Some("hypr-float"),
        "fullscreen" => Some("hypr-fullscreen"),
        "togglespecialworkspace" | "activespecial" => Some("hypr-special"),
        "urgent" => Some("hypr-urgent"),
        _ => None,
    }
}

fn is_evdev_boost_event(ev: &InputEvent, scroll_only: bool) -> Option<&'static str> {
    match ev.type_ {
        EV_REL => match ev.code {
            REL_WHEEL | REL_HWHEEL | REL_WHEEL_HI_RES | REL_HWHEEL_HI_RES => Some("scroll"),
            REL_X | REL_Y if !scroll_only => Some("pointer"),
            _ => None,
        },
        EV_ABS => match ev.code {
            ABS_MT_POSITION_X | ABS_MT_POSITION_Y | ABS_X | ABS_Y if !scroll_only => {
                Some("touch")
            }
            _ => None,
        },
        EV_KEY if ev.value >= 1 && !scroll_only => Some("key"),
        _ => None,
    }
}

struct EvdevHandle {
    path: String,
    file: File,
}

fn scan_evdev(
    existing: &mut Vec<EvdevHandle>,
    quiet: bool,
    warned_denied: &mut bool,
    logged_initial: &mut bool,
) {
    let mut known: HashSet<String> = existing.iter().map(|h| h.path.clone()).collect();
    let Ok(dir) = fs::read_dir("/dev/input") else {
        return;
    };
    let mut newly_opened = 0usize;
    let mut skipped = 0usize;
    let mut denied = 0usize;
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("event") {
            continue;
        }
        let path = entry.path().to_string_lossy().into_owned();
        if known.contains(&path) {
            continue;
        }
        if !sysinfo::is_interactive_evdev_node(&name) {
            skipped += 1;
            continue;
        }
        match OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => {
                if !quiet && !*logged_initial {
                    eprintln!(
                        "nvboostd-sensor: watching /dev/input/{name} ({})",
                        sysinfo::evdev_node_name(&name)
                    );
                }
                known.insert(path.clone());
                existing.push(EvdevHandle { path, file });
                newly_opened += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                denied += 1;
            }
            Err(_) => {}
        }
    }
    if !quiet && newly_opened > 0 {
        if !*logged_initial {
            eprintln!(
                "nvboostd-sensor: opened {newly_opened} interactive evdev device(s) (skipped {skipped} non-interactive)"
            );
            *logged_initial = true;
        } else {
            eprintln!(
                "nvboostd-sensor: hotplugged {newly_opened} interactive evdev device(s) (total={})",
                existing.len()
            );
        }
    }
    if !quiet && existing.is_empty() && denied > 0 && !*warned_denied {
        *warned_denied = true;
        eprintln!(
            "nvboostd-sensor: no permission for {denied} interactive /dev/input/event* device(s). \
             For security, prefer `nvboostd-evdev.service` (DynamicUser + SupplementaryGroups=input) \
             instead of adding your user session to `input`."
        );
    }
}

fn connect_hypr() -> Option<(UnixStream, String)> {
    let path = sysinfo::find_hyprland_socket2()?;
    let stream = UnixStream::connect(&path).ok()?;
    let _ = stream.set_nonblocking(true);
    Some((stream, path))
}

fn send_boost(socket_path: &str, reason: &str, quiet: bool) {
    let Ok(mut stream) = UnixStream::connect(socket_path) else {
        return;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
    let msg = format!("BOOST {reason}\n");
    if stream.write_all(msg.as_bytes()).is_err() && !quiet {
        eprintln!("nvboostd-sensor: failed writing to {socket_path}");
    }
}

pub fn run(opts: SensorOptions) -> Result<(), String> {
    RUNNING.store(true, Ordering::SeqCst);
    unsafe {
        signal(SIGINT, handle_signal as *const () as usize);
        signal(SIGTERM, handle_signal as *const () as usize);
        signal(SIGPIPE, SIG_IGN);
    }

    if !opts.enable_hyprland && !opts.enable_evdev {
        return Err("both Hyprland and evdev sensors are disabled".into());
    }

    let mut hypr: Option<UnixStream> = None;
    let mut hypr_buf = String::new();
    let mut evdevs: Vec<EvdevHandle> = Vec::new();
    let mut last_hypr_try: Option<Instant> = None;
    let mut last_evdev_scan: Option<Instant> = None;
    let mut last_send: Option<Instant> = None;
    let mut warned_denied = false;
    let mut logged_initial = false;

    eprintln!(
        "nvboostd-sensor v{} started: socket={} hyprland={} evdev={} scroll_only={} coalesce_ms={}",
        env!("CARGO_PKG_VERSION"),
        opts.socket_path,
        opts.enable_hyprland,
        opts.enable_evdev,
        opts.scroll_only,
        opts.coalesce_ms
    );

    while RUNNING.load(Ordering::SeqCst) {
        let now = Instant::now();

        if opts.enable_hyprland && hypr.is_none() {
            let due = last_hypr_try
                .map(|t| now.duration_since(t) >= Duration::from_secs(3))
                .unwrap_or(true);
            if due {
                last_hypr_try = Some(now);
                if let Some((stream, path)) = connect_hypr() {
                    if !opts.quiet {
                        eprintln!("nvboostd-sensor: connected to Hyprland {path}");
                    }
                    hypr = Some(stream);
                    hypr_buf.clear();
                }
            }
        }

        if opts.enable_evdev {
            let due = last_evdev_scan
                .map(|t| now.duration_since(t) >= Duration::from_secs(10))
                .unwrap_or(true);
            if due {
                last_evdev_scan = Some(now);
                scan_evdev(&mut evdevs, opts.quiet, &mut warned_denied, &mut logged_initial);
            }
        }

        let mut pfds = Vec::with_capacity(1 + evdevs.len());
        let hypr_slot = if let Some(ref s) = hypr {
            let idx = pfds.len();
            pfds.push(PollFd {
                fd: s.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            });
            Some(idx)
        } else {
            None
        };
        let ev_start = pfds.len();
        for h in &evdevs {
            pfds.push(PollFd {
                fd: h.file.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            });
        }

        if pfds.is_empty() {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }

        let rc = unsafe { poll(pfds.as_mut_ptr(), pfds.len(), 1000) };
        if rc <= 0 {
            continue;
        }

        let mut boost_reason: Option<&'static str> = None;

        if let Some(idx) = hypr_slot {
            let rev = pfds[idx].revents;
            if (rev & (POLLIN | POLLHUP | POLLERR)) != 0 {
                let mut drop_hypr = (rev & (POLLHUP | POLLERR)) != 0;
                if let Some(ref mut s) = hypr {
                    let mut tmp = [0u8; 4096];
                    loop {
                        match s.read(&mut tmp) {
                            Ok(0) => {
                                drop_hypr = true;
                                break;
                            }
                            Ok(n) => {
                                hypr_buf.push_str(&String::from_utf8_lossy(&tmp[..n]));
                                while let Some(pos) = hypr_buf.find('\n') {
                                    let line: String = hypr_buf.drain(..=pos).collect();
                                    let line = line.trim_end();
                                    if let Some(r) = is_hypr_boost_event(line) {
                                        boost_reason = Some(r);
                                    }
                                }
                                if hypr_buf.len() > 16_384 {
                                    hypr_buf.clear();
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                drop_hypr = true;
                                break;
                            }
                        }
                    }
                }
                if drop_hypr {
                    if !opts.quiet {
                        eprintln!("nvboostd-sensor: Hyprland socket disconnected, will reconnect");
                    }
                    hypr = None;
                }
            }
        }

        let ev_size = std::mem::size_of::<InputEvent>();
        let mut dead_indices = Vec::new();
        for (i, handle) in evdevs.iter_mut().enumerate() {
            let rev = pfds[ev_start + i].revents;
            if (rev & (POLLIN | POLLHUP | POLLERR)) == 0 {
                continue;
            }
            if (rev & (POLLHUP | POLLERR)) != 0 {
                dead_indices.push(i);
                continue;
            }
            let mut raw = [0u8; 24 * 16];
            loop {
                match handle.file.read(&mut raw) {
                    Ok(0) => {
                        dead_indices.push(i);
                        break;
                    }
                    Ok(n) => {
                        let count = n / ev_size;
                        for j in 0..count {
                            let ev: InputEvent = unsafe {
                                std::ptr::read_unaligned(
                                    raw.as_ptr().add(j * ev_size) as *const InputEvent,
                                )
                            };
                            if let Some(r) = is_evdev_boost_event(&ev, opts.scroll_only) {
                                if boost_reason.is_none() {
                                    boost_reason = Some(r);
                                }
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        dead_indices.push(i);
                        break;
                    }
                }
            }
        }
        for i in dead_indices.into_iter().rev() {
            evdevs.remove(i);
        }

        if let Some(reason) = boost_reason {
            let now = Instant::now();
            let allowed = last_send
                .map(|t| now.duration_since(t) >= Duration::from_millis(opts.coalesce_ms))
                .unwrap_or(true);
            if allowed {
                last_send = Some(now);
                send_boost(&opts.socket_path, reason, opts.quiet);
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypr_event_classification() {
        assert_eq!(is_hypr_boost_event("workspace>>2"), Some("hypr-workspace"));
        assert_eq!(is_hypr_boost_event("openlayer>>launcher"), Some("hypr-layer"));
        assert_eq!(is_hypr_boost_event("activewindow>>kitty,bash"), Some("hypr-focus"));
        assert_eq!(is_hypr_boost_event("windowtitlev2>>abc,foo"), None);
    }

    #[test]
    fn evdev_scroll_only_filter() {
        let wheel = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_REL,
            code: REL_WHEEL_HI_RES,
            value: 120,
        };
        let move_x = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_REL,
            code: REL_X,
            value: 5,
        };
        let key_down = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_KEY,
            code: 30,
            value: 1,
        };
        let key_up = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_KEY,
            code: 30,
            value: 0,
        };
        assert_eq!(is_evdev_boost_event(&wheel, true), Some("scroll"));
        assert_eq!(is_evdev_boost_event(&move_x, true), None);
        assert_eq!(is_evdev_boost_event(&move_x, false), Some("pointer"));
        assert_eq!(is_evdev_boost_event(&key_down, false), Some("key"));
        assert_eq!(is_evdev_boost_event(&key_up, false), None);
    }
}
