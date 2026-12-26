//! `nvboostd` v0.2 daemon: dedicated non-blocking NVML worker thread, auto VBIOS
//! clock detection, RTD3 D3cold awareness, dual-socket privilege split, and
//! switch-latency percentiles.

use crate::config::{ActuationMode, Config};
use crate::governor::{Action, Governor, State, StickyMemTarget};
use crate::nvml::{Nvml, NvmlDevice, PowerMizerMode};
use crate::sysinfo;
use std::collections::VecDeque;
use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIGPIPE: i32 = 13;
const SIG_IGN: usize = 1;
const POLLIN: i16 = 0x0001;
const MAX_SWITCH_SAMPLES: usize = 256;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn chmod(path: *const i8, mode: u32) -> i32;
    fn chown(path: *const i8, owner: u32, group: u32) -> i32;
}

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_signal(_sig: i32) {
    RUNNING.store(false, Ordering::SeqCst);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolvedMode {
    PowerMizer,
    GpuClock,
    MemClock,
    GpuAndMem,
    PowerMizerAndMem,
    Combo,
}

impl ResolvedMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::PowerMizer => "powermizer",
            Self::GpuClock => "gpu-clock",
            Self::MemClock => "mem-clock",
            Self::GpuAndMem => "gpu+mem",
            Self::PowerMizerAndMem => "powermizer+mem",
            Self::Combo => "combo",
        }
    }
}

#[derive(Clone, Copy)]
struct SharedDev(NvmlDevice);
unsafe impl Send for SharedDev {}
unsafe impl Sync for SharedDev {}

struct WorkerShared {
    /// Latest desired boost transition (coalesced — stale transitions dropped).
    desired: Option<(bool, String)>,
    /// Independent target for `mem_sticky` VRAM lock (prevents #1248 mclk toggling).
    desired_mem: Option<StickyMemTarget>,
    /// Independent target for `powermizer_sticky` (`true` = PREFER_MAX_PERF, `false` = idle).
    desired_pm: Option<bool>,
    shutdown: bool,
    mem_state: StickyMemTarget,
    last_switch_us: u64,
    samples_us: VecDeque<u64>,
    last_error: Option<String>,
}

struct WorkerCtx {
    nvml: Arc<Nvml>,
    dev: SharedDev,
    mode: ResolvedMode,
    mem_sticky: bool,
    pm_sticky: bool,
    gpu_min: u32,
    gpu_max: u32,
    mem_min: u32,
    mem_max: u32,
    idle_pm: PowerMizerMode,
    original_pm: Option<PowerMizerMode>,
    dry_run: bool,
    applied_pm: bool,
    applied_gpu: bool,
    applied_mem: bool,
    sticky_state: StickyMemTarget,
    dry_run_boosted: bool,
}

impl WorkerCtx {
    fn apply(&mut self, reason: &str) -> (u64, Option<String>) {
        let t0 = Instant::now();
        if self.dry_run {
            self.dry_run_boosted = true;
            eprintln!("[dry-run] BOOST ({reason}) via {}", self.mode.as_str());
            return (t0.elapsed().as_micros() as u64, None);
        }
        let mut errs = Vec::new();
        let dev = self.dev.0;
        let do_pm = !self.pm_sticky
            && matches!(
                self.mode,
                ResolvedMode::PowerMizer | ResolvedMode::PowerMizerAndMem | ResolvedMode::Combo
            );
        let do_gpu = matches!(
            self.mode,
            ResolvedMode::GpuClock | ResolvedMode::GpuAndMem | ResolvedMode::Combo
        );
        let do_mem = !self.mem_sticky
            && matches!(
                self.mode,
                ResolvedMode::MemClock | ResolvedMode::GpuAndMem | ResolvedMode::PowerMizerAndMem
            );

        if !do_pm && !do_gpu && !do_mem {
            return (0, None);
        }
        if do_pm {
            match self.nvml.set_powermizer(dev, PowerMizerMode::PreferMaxPerf) {
                Ok(()) => self.applied_pm = true,
                Err(e) => errs.push(e.to_string()),
            }
        }
        if do_gpu {
            match self
                .nvml
                .set_gpu_locked_clocks(dev, self.gpu_min, self.gpu_max)
            {
                Ok(()) => self.applied_gpu = true,
                Err(e) => errs.push(e.to_string()),
            }
        }
        if do_mem {
            match self
                .nvml
                .set_mem_locked_clocks(dev, self.mem_min, self.mem_max)
            {
                Ok(()) => self.applied_mem = true,
                Err(e) => errs.push(e.to_string()),
            }
        }
        let us = t0.elapsed().as_micros() as u64;
        let err = if errs.is_empty() {
            None
        } else {
            let msg = errs.join("; ");
            eprintln!("WARN boost ({reason}) failed: {msg}");
            Some(msg)
        };
        (us, err)
    }

    fn release(&mut self, reason: &str) -> Option<(u64, Option<String>)> {
        let t0 = Instant::now();
        if self.dry_run {
            if !self.dry_run_boosted {
                return None;
            }
            self.dry_run_boosted = false;
            eprintln!("[dry-run] RELEASE ({reason}) via {}", self.mode.as_str());
            return Some((t0.elapsed().as_micros() as u64, None));
        }
        if !self.applied_mem && !self.applied_gpu && !self.applied_pm {
            return None;
        }
        let dev = self.dev.0;
        let mut errs = Vec::new();
        if !self.mem_sticky && self.applied_mem {
            match self.nvml.reset_mem_locked_clocks(dev) {
                Ok(()) => self.applied_mem = false,
                Err(e) => errs.push(e.to_string()),
            }
        }
        if self.applied_gpu {
            match self.nvml.reset_gpu_locked_clocks(dev) {
                Ok(()) => self.applied_gpu = false,
                Err(e) => errs.push(e.to_string()),
            }
        }
        if !self.pm_sticky && self.applied_pm {
            let target = self.original_pm.unwrap_or(self.idle_pm);
            match self.nvml.set_powermizer(dev, target) {
                Ok(()) => self.applied_pm = false,
                Err(e) => errs.push(e.to_string()),
            }
        }
        let us = t0.elapsed().as_micros() as u64;
        let err = if errs.is_empty() {
            None
        } else {
            let msg = errs.join("; ");
            eprintln!("WARN release ({reason}) failed: {msg}");
            Some(msg)
        };
        Some((us, err))
    }

    fn set_sticky_mem(&mut self, target: StickyMemTarget) -> Option<(u64, Option<String>)> {
        let t0 = Instant::now();
        if target == self.sticky_state {
            return None;
        }
        let max_for = |t: StickyMemTarget| match t {
            StickyMemTarget::Flat => self.mem_min,
            StickyMemTarget::Full => self.mem_max,
            StickyMemTarget::Off => 0,
        };
        if self.dry_run {
            self.sticky_state = target;
            match target {
                StickyMemTarget::Off => eprintln!("[dry-run] STICKY_MEM=off"),
                t => eprintln!(
                    "[dry-run] STICKY_MEM={} ({}-{} MHz)",
                    t.as_str(),
                    self.mem_min,
                    max_for(t)
                ),
            }
            return Some((t0.elapsed().as_micros() as u64, None));
        }
        let res = match target {
            StickyMemTarget::Off => self.nvml.reset_mem_locked_clocks(self.dev.0),
            t => self
                .nvml
                .set_mem_locked_clocks(self.dev.0, self.mem_min, max_for(t)),
        };
        let us = t0.elapsed().as_micros() as u64;
        match res {
            Ok(()) => {
                self.sticky_state = target;
                self.applied_mem = target != StickyMemTarget::Off;
                Some((us, None))
            }
            Err(e) => {
                let msg = e.to_string();
                eprintln!("WARN sticky mem (target={}) failed: {msg}", target.as_str());
                Some((us, Some(msg)))
            }
        }
    }
    fn set_sticky_pm(&mut self, max_perf: bool) -> Option<(u64, Option<String>)> {
        let t0 = Instant::now();
        if max_perf == self.applied_pm {
            return None;
        }
        let target = if max_perf {
            PowerMizerMode::PreferMaxPerf
        } else {
            self.original_pm.unwrap_or(self.idle_pm)
        };
        if self.dry_run {
            self.applied_pm = max_perf;
            eprintln!("[dry-run] STICKY_PM={}", target.as_str());
            return Some((t0.elapsed().as_micros() as u64, None));
        }
        let res = self.nvml.set_powermizer(self.dev.0, target);
        let us = t0.elapsed().as_micros() as u64;
        match res {
            Ok(()) => {
                self.applied_pm = max_perf;
                Some((us, None))
            }
            Err(e) => {
                let msg = e.to_string();
                eprintln!("WARN sticky pm (target={}) failed: {msg}", target.as_str());
                Some((us, Some(msg)))
            }
        }
    }
}

fn spawn_worker(
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    mut ctx: WorkerCtx,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let (lock, cv) = &*shared;
        loop {
            let (pm_cmd, mem_cmd, boost_cmd) = {
                let mut st = lock.lock().unwrap();
                while st.desired.is_none()
                    && st.desired_mem.is_none()
                    && st.desired_pm.is_none()
                    && !st.shutdown
                {
                    st = cv.wait(st).unwrap();
                }
                let p = st.desired_pm.take();
                let m = st.desired_mem.take();
                let b = st.desired.take();
                if p.is_none() && m.is_none() && b.is_none() && st.shutdown {
                    break;
                }
                (p, m, b)
            };
            if let Some(max_perf) = pm_cmd {
                if let Some((us, err)) = ctx.set_sticky_pm(max_perf) {
                    let mut st = lock.lock().unwrap();
                    st.last_switch_us = us;
                    if st.samples_us.len() >= MAX_SWITCH_SAMPLES {
                        st.samples_us.pop_front();
                    }
                    st.samples_us.push_back(us);
                    st.last_error = err;
                }
            }
            if let Some(target) = mem_cmd {
                if let Some((us, err)) = ctx.set_sticky_mem(target) {
                    let mut st = lock.lock().unwrap();
                    st.mem_state = ctx.sticky_state;
                    st.last_switch_us = us;
                    if st.samples_us.len() >= MAX_SWITCH_SAMPLES {
                        st.samples_us.pop_front();
                    }
                    st.samples_us.push_back(us);
                    st.last_error = err;
                }
            }
            if let Some((boost, reason)) = boost_cmd {
                let res = if boost {
                    Some(ctx.apply(&reason))
                } else {
                    ctx.release(&reason)
                };
                if let Some((us, err)) = res {
                    let mut st = lock.lock().unwrap();
                    st.mem_state = ctx.sticky_state;
                    st.last_switch_us = us;
                    if st.samples_us.len() >= MAX_SWITCH_SAMPLES {
                        st.samples_us.pop_front();
                    }
                    st.samples_us.push_back(us);
                    st.last_error = err;
                }
            }
        }
        let _ = ctx.release("shutdown");
        if ctx.mem_sticky {
            let _ = ctx.set_sticky_mem(StickyMemTarget::Off);
        }
        if ctx.pm_sticky {
            let _ = ctx.set_sticky_pm(false);
        }
    })
}

fn enqueue_pm(shared: &(Mutex<WorkerShared>, Condvar), max_perf: bool) {
    let (lock, cv) = shared;
    let mut st = lock.lock().unwrap();
    st.desired_pm = Some(max_perf);
    cv.notify_one();
}

fn enqueue_mem(shared: &(Mutex<WorkerShared>, Condvar), target: StickyMemTarget) {
    let (lock, cv) = shared;
    let mut st = lock.lock().unwrap();
    st.desired_mem = Some(target);
    cv.notify_one();
}

fn enqueue_action(shared: &(Mutex<WorkerShared>, Condvar), action: Action, reason: &str) {
    let target = match action {
        Action::ApplyBoost => true,
        Action::ReleaseBoost => false,
        Action::None => return,
    };
    let (lock, cv) = shared;
    let mut st = lock.lock().unwrap();
    st.desired = Some((target, reason.to_string()));
    cv.notify_one();
}

pub fn switch_percentiles(samples: &VecDeque<u64>) -> (u64, u64, u64) {
    if samples.is_empty() {
        return (0, 0, 0);
    }
    let mut sorted: Vec<u64> = samples.iter().copied().collect();
    sorted.sort_unstable();
    let n = sorted.len();
    let p50 = sorted[n / 2];
    let p95 = sorted[((n * 95) / 100).min(n - 1)];
    let max = sorted[n - 1];
    (p50, p95, max)
}

fn resolve_mode(nvml: &Nvml, dev: NvmlDevice, requested: ActuationMode) -> Result<ResolvedMode, String> {
    let pm_supports_max = nvml
        .get_powermizer(dev)
        .ok()
        .map(|p| (p.supported_modes & PowerMizerMode::PreferMaxPerf.bit()) != 0)
        .unwrap_or(false);
    match requested {
        ActuationMode::Auto => {
            if nvml.has_gpu_lock_api() {
                Ok(ResolvedMode::GpuClock)
            } else if nvml.has_powermizer_api() && pm_supports_max {
                Ok(ResolvedMode::PowerMizer)
            } else {
                Err("GPU supports neither SetGpuLockedClocks nor PowerMizerMode_v1".into())
            }
        }
        ActuationMode::PowerMizer => {
            if nvml.has_powermizer_api() && pm_supports_max {
                Ok(ResolvedMode::PowerMizer)
            } else {
                Err("PowerMizerMode_v1 PREFER_MAX_PERF not supported on this GPU".into())
            }
        }
        ActuationMode::GpuClock => {
            if nvml.has_gpu_lock_api() {
                Ok(ResolvedMode::GpuClock)
            } else {
                Err("nvmlDeviceSetGpuLockedClocks unavailable".into())
            }
        }
        ActuationMode::MemClock => {
            if nvml.has_mem_lock_api() {
                Ok(ResolvedMode::MemClock)
            } else {
                Err("nvmlDeviceSetMemoryLockedClocks unavailable".into())
            }
        }
        ActuationMode::GpuAndMem => {
            if nvml.has_gpu_lock_api() && nvml.has_mem_lock_api() {
                Ok(ResolvedMode::GpuAndMem)
            } else {
                Err("gpu+mem requires both SetGpuLockedClocks and SetMemoryLockedClocks".into())
            }
        }
        ActuationMode::PowerMizerAndMem => {
            if nvml.has_powermizer_api() && pm_supports_max && nvml.has_mem_lock_api() {
                Ok(ResolvedMode::PowerMizerAndMem)
            } else {
                Err("powermizer+mem requires both PowerMizerMode_v1 and SetMemoryLockedClocks".into())
            }
        }
        ActuationMode::Combo => {
            if nvml.has_powermizer_api() && pm_supports_max && nvml.has_gpu_lock_api() {
                Ok(ResolvedMode::Combo)
            } else {
                Err("combo requires both PowerMizerMode_v1 and SetGpuLockedClocks".into())
            }
        }
    }
}

fn bind_unix_socket(path: &str, mode: u32, group: Option<&str>) -> Result<UnixListener, String> {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create socket dir {}: {e}", parent.display()))?;
        }
    }
    if p.exists() {
        let _ = fs::remove_file(p);
    }
    let listener = UnixListener::bind(p).map_err(|e| format!("failed to bind {path}: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking failed on {path}: {e}"))?;
    if let Ok(cpath) = CString::new(path) {
        if let Some(gname) = group {
            if let Some(gid) = sysinfo::lookup_gid(gname) {
                unsafe {
                    let _ = chown(cpath.as_ptr(), u32::MAX, gid);
                }
            } else {
                eprintln!("WARN: group '{gname}' not found for {path}");
            }
        }
        unsafe {
            let _ = chmod(cpath.as_ptr(), mode);
        }
    }
    Ok(listener)
}

pub fn run(cfg: Config, dry_run: bool) -> Result<(), String> {
    RUNNING.store(true, Ordering::SeqCst);
    unsafe {
        signal(SIGINT, handle_signal as *const () as usize);
        signal(SIGTERM, handle_signal as *const () as usize);
        signal(SIGPIPE, SIG_IGN);
    }

    let nvml = Arc::new(Nvml::open().map_err(|e| e.to_string())?);
    let dev = match cfg.gpu_pci.as_deref() {
        Some(bdf) => nvml.device_by_pci(bdf).map_err(|e| e.to_string())?,
        None => nvml
            .device_by_index(cfg.gpu_index)
            .map_err(|e| e.to_string())?,
    };
    let gpu_name = nvml
        .device_name(dev)
        .unwrap_or_else(|| format!("GPU {}", cfg.gpu_index));
    let pci_bdf = nvml.pci_info(dev).map(|i| i.sysfs_bdf());
    let mode = resolve_mode(&nvml, dev, cfg.mode)?;
    let original_pm = nvml
        .get_powermizer(dev)
        .ok()
        .and_then(|p| PowerMizerMode::from_u32(p.current_mode));

    // Resolve `0` / `auto` clock bounds directly from the GPU's VBIOS table.
    let auto = nvml.auto_clock_bounds(dev, if cfg.gpu_min_mhz == 0 { 900 } else { cfg.gpu_min_mhz });
    let gpu_min = if cfg.gpu_min_mhz == 0 {
        auto.gpu_min_mhz
    } else {
        cfg.gpu_min_mhz.clamp(auto.gpu_min_mhz.min(cfg.gpu_min_mhz), auto.gpu_max_mhz)
    };
    let gpu_max = if cfg.gpu_max_mhz == 0 {
        auto.gpu_max_mhz
    } else {
        cfg.gpu_max_mhz
    };
    let mem_min = if cfg.mem_min_mhz == 0 {
        auto.mem_min_mhz
    } else {
        cfg.mem_min_mhz
    };
    let mem_max = if cfg.mem_max_mhz == 0 {
        auto.mem_max_mhz
    } else {
        cfg.mem_max_mhz
    };

    let conflicts = sysinfo::detect_conflicting_services();
    if !conflicts.is_empty() {
        let overlaps = matches!(
            mode,
            ResolvedMode::GpuClock | ResolvedMode::GpuAndMem | ResolvedMode::Combo
        );
        if overlaps && !cfg.ignore_conflicts && !dry_run {
            eprintln!(
                "WARN: conflicting service(s) active: {:?} (mode={} also locks GPU clocks).",
                conflicts,
                mode.as_str()
            );
        } else {
            eprintln!(
                "INFO: detected active service(s) {:?}; running mode={}",
                conflicts,
                mode.as_str()
            );
        }
    }

    let ctrl_listener = bind_unix_socket(&cfg.socket_path, cfg.socket_mode, None)?;
    let boost_listener = match cfg.boost_socket_path.as_deref() {
        Some(bp) => Some(bind_unix_socket(bp, 0o660, cfg.boost_socket_group.as_deref())?),
        None => None,
    };

    let uses_mem = matches!(
        mode,
        ResolvedMode::MemClock | ResolvedMode::GpuAndMem | ResolvedMode::PowerMizerAndMem
    );
    let uses_pm = matches!(
        mode,
        ResolvedMode::PowerMizer | ResolvedMode::PowerMizerAndMem | ResolvedMode::Combo
    );
    let pm_sticky = cfg.powermizer_sticky && uses_pm;
    let mem_sticky = cfg.mem_sticky && uses_mem;

    let shared = Arc::new((
        Mutex::new(WorkerShared {
            desired: None,
            desired_mem: None,
            desired_pm: None,
            shutdown: false,
            mem_state: StickyMemTarget::Off,
            last_switch_us: 0,
            samples_us: VecDeque::with_capacity(MAX_SWITCH_SAMPLES),
            last_error: None,
        }),
        Condvar::new(),
    ));
    let worker = spawn_worker(
        Arc::clone(&shared),
        WorkerCtx {
            nvml: Arc::clone(&nvml),
            dev: SharedDev(dev),
            mode,
            mem_sticky,
            pm_sticky,
            gpu_min,
            gpu_max,
            mem_min,
            mem_max,
            idle_pm: cfg.idle_powermizer,
            original_pm,
            dry_run,
            applied_pm: false,
            applied_gpu: false,
            applied_mem: false,
            sticky_state: StickyMemTarget::Off,
            dry_run_boosted: false,
        },
    );

    eprintln!(
        "nvboostd v{} started: gpu=\"{gpu_name}\" pci={} mode={} pm_sticky={pm_sticky} mem_sticky={mem_sticky} mem_flat_desktop={} clocks=gpu:{gpu_min}-{gpu_max}/mem:{mem_min}-{mem_max} dry_run={dry_run} sock={} boost_sock={} hold_ms={} min_boost_ms={} cooldown_ms={} rtd3_aware={} on_battery={}",
        env!("CARGO_PKG_VERSION"),
        pci_bdf.as_deref().unwrap_or("?"),
        mode.as_str(),
        cfg.mem_flat_desktop,
        cfg.socket_path,
        cfg.boost_socket_path.as_deref().unwrap_or("none"),
        cfg.hold_ms,
        cfg.min_boost_ms,
        cfg.release_cooldown_ms,
        cfg.rtd3_aware,
        cfg.on_battery.as_str(),
    );

    let start = Instant::now();
    let now_ms = || start.elapsed().as_millis() as u64;
    let mut gov = Governor::new();
    let mut last_env_check: u64 = 0;
    let mut last_game_check: u64 = 0;
    let mut last_dec_check: u64 = 0;
    let mut last_keepalive_check: u64 = 0;
    let mut last_sleep_offset = sysinfo::sleep_offset_ms();
    let mut cached_ac = sysinfo::is_on_ac();
    let mut cached_profile = sysinfo::platform_profile();
    let mut cached_suspended = pci_bdf
        .as_deref()
        .map(sysinfo::is_pci_suspended)
        .unwrap_or(false);
    let mut last_sticky_mem: Option<StickyMemTarget> = None;
    let mut last_sticky_pm: Option<bool> = None;
    let init_ps = sysinfo::is_powersave_profile(cached_profile.as_deref());
    let _ = gov.set_environment(now_ms(), cached_ac, init_ps, cached_suspended, &cfg);
    if mem_sticky {
        let want = gov.sticky_mem_target(&cfg);
        enqueue_mem(&shared, want);
        last_sticky_mem = Some(want);
    }
    if pm_sticky {
        let want = gov.sticky_powermizer_max(now_ms(), &cfg);
        enqueue_pm(&shared, want);
        last_sticky_pm = Some(want);
    }

    while RUNNING.load(Ordering::SeqCst) {
        let t = now_ms();

        if let Some(off) = sysinfo::sleep_offset_ms() {
            if let Some(prev) = last_sleep_offset {
                if off.saturating_sub(prev) > 1500 {
                    eprintln!(
                        "INFO: resume detected (sleep delta {} ms); guarding GSP for {} ms",
                        off - prev,
                        cfg.resume_guard_ms
                    );
                    let a = gov.on_wake(t, &cfg);
                    enqueue_action(&shared, a, "auto-wake-guard");
                }
            }
            last_sleep_offset = Some(off);
        }

        if t.saturating_sub(last_env_check) >= 1000 || last_env_check == 0 {
            last_env_check = t;
            cached_ac = sysinfo::is_on_ac();
            cached_profile = sysinfo::platform_profile();
            cached_suspended = pci_bdf
                .as_deref()
                .map(sysinfo::is_pci_suspended)
                .unwrap_or(false);
            let ps = sysinfo::is_powersave_profile(cached_profile.as_deref());
            let a = gov.set_environment(t, cached_ac, ps, cached_suspended, &cfg);
            enqueue_action(&shared, a, "env-change");
        }

        // RTD3 D3cold guard: NEVER poll NVML if the PCI device is runtime-suspended!
        let gpu_awake = !(cfg.rtd3_aware && cached_suspended);
        if gpu_awake
            && cfg.dec_check_ms > 0
            && cfg.dec_util_threshold > 0
            && t.saturating_sub(last_dec_check) >= cfg.dec_check_ms
        {
            last_dec_check = t;
            if let Some(d) = nvml.decoder_util(dev) {
                let prev = gov.state();
                let a = gov.on_dec_util(t, d, &cfg);
                if gov.state() != prev {
                    eprintln!(
                        "INFO: nvdec-passthrough {} -> {} (dec={d}%)",
                        state_str(prev),
                        state_str(gov.state()),
                    );
                }
                enqueue_action(&shared, a, "nvdec-passthrough");
            }
        }
        if gpu_awake
            && cfg.game_check_ms > 0
            && cfg.game_util_threshold > 0
            && t.saturating_sub(last_game_check) >= cfg.game_check_ms
        {
            last_game_check = t;
            if let Some(u) = nvml.gpu_util(dev) {
                let prev = gov.state();
                let a = gov.on_gpu_util(t, u, &cfg);
                if gov.state() != prev {
                    eprintln!(
                        "INFO: game-passthrough {} -> {} (gpu={u}%)",
                        state_str(prev),
                        state_str(gov.state()),
                    );
                }
                enqueue_action(&shared, a, "game-passthrough");
            }
        }

        let a = gov.tick(t, &cfg);
        enqueue_action(&shared, a, "timer");
        if mem_sticky {
            let want = gov.sticky_mem_target(&cfg);
            if last_sticky_mem != Some(want) {
                eprintln!(
                    "INFO: sticky_mem -> {} (state={})",
                    want.as_str(),
                    state_str(gov.state())
                );
                enqueue_mem(&shared, want);
                last_sticky_mem = Some(want);
            }
        }
        // Activity keepalive for `powermizer_sticky` + `powermizer_idle_ms`:
        // movies (`dec >= keepalive_dec_pct`) and games/compute (`gpu >= keepalive_gpu_pct`)
        // keep PREFER_MAX_PERF alive even with zero mouse/keyboard input!
        if gpu_awake
            && pm_sticky
            && cfg.powermizer_idle_ms > 0
            && (cfg.keepalive_gpu_pct > 0 || cfg.keepalive_dec_pct > 0)
            && t.saturating_sub(last_keepalive_check) >= 2000
        {
            last_keepalive_check = t;
            let gpu_busy = cfg.keepalive_gpu_pct > 0
                && nvml
                    .gpu_util(dev)
                    .map(|u| u >= cfg.keepalive_gpu_pct)
                    .unwrap_or(false);
            let dec_busy = cfg.keepalive_dec_pct > 0
                && nvml
                    .decoder_util(dev)
                    .map(|d| d >= cfg.keepalive_dec_pct)
                    .unwrap_or(false);
            if gpu_busy || dec_busy {
                gov.mark_active(t);
            }
        }
        if pm_sticky {
            let want = gov.sticky_powermizer_max(t, &cfg);
            if last_sticky_pm != Some(want) {
                eprintln!(
                    "INFO: sticky_pm -> {} (state={})",
                    if want { "prefer-max-perf" } else { "adaptive" },
                    state_str(gov.state())
                );
                enqueue_pm(&shared, want);
                last_sticky_pm = Some(want);
            }
        }

        let mut poll_cap = 1000u64;
        if gpu_awake && cfg.dec_check_ms > 0 && cfg.dec_util_threshold > 0 {
            poll_cap = poll_cap.min(cfg.dec_check_ms);
        }
        let wait_ms = gov.next_timeout_ms(now_ms(), &cfg, poll_cap).clamp(10, 1000) as i32;
        let mut pfds = Vec::with_capacity(2);
        pfds.push(PollFd {
            fd: ctrl_listener.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        });
        if let Some(ref bl) = boost_listener {
            pfds.push(PollFd {
                fd: bl.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            });
        }

        let rc = unsafe { poll(pfds.as_mut_ptr(), pfds.len(), wait_ms) };
        if rc > 0 {
            if (pfds[0].revents & POLLIN) != 0 {
                loop {
                    match ctrl_listener.accept() {
                        Ok((stream, _)) => {
                            handle_client(
                                stream,
                                false,
                                dry_run,
                                now_ms(),
                                &mut gov,
                                &shared,
                                &nvml,
                                dev,
                                mode,
                                &cfg,
                                cached_ac,
                                cached_profile.as_deref(),
                                cached_suspended,
                                pci_bdf.as_deref(),
                                &conflicts,
                            );
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            eprintln!("WARN accept error: {e}");
                            break;
                        }
                    }
                }
            }
            if let Some(ref bl) = boost_listener {
                if pfds.len() > 1 && (pfds[1].revents & POLLIN) != 0 {
                    loop {
                        match bl.accept() {
                            Ok((stream, _)) => {
                                handle_client(
                                    stream,
                                    true,
                                    dry_run,
                                    now_ms(),
                                    &mut gov,
                                    &shared,
                                    &nvml,
                                    dev,
                                    mode,
                                    &cfg,
                                    cached_ac,
                                    cached_profile.as_deref(),
                                    cached_suspended,
                                    pci_bdf.as_deref(),
                                    &conflicts,
                                );
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(e) => {
                                eprintln!("WARN boost accept error: {e}");
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    eprintln!("nvboostd shutting down cleanly");
    {
        let (lock, cv) = &*shared;
        let mut st = lock.lock().unwrap();
        st.shutdown = true;
        cv.notify_all();
    }
    let _ = worker.join();
    let _ = fs::remove_file(&cfg.socket_path);
    if let Some(bp) = cfg.boost_socket_path.as_deref() {
        let _ = fs::remove_file(bp);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_client(
    mut stream: UnixStream,
    boost_only: bool,
    dry_run: bool,
    now_ms: u64,
    gov: &mut Governor,
    shared: &(Mutex<WorkerShared>, Condvar),
    nvml: &Nvml,
    dev: NvmlDevice,
    mode: ResolvedMode,
    cfg: &Config,
    on_ac: Option<bool>,
    profile: Option<&str>,
    runtime_suspended: bool,
    pci_bdf: Option<&str>,
    conflicts: &[String],
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
    let uid = sysinfo::peer_uid(stream.as_raw_fd());
    let mut line = String::new();
    let Ok(read_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_stream);
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut parts = trimmed.split_whitespace();
    let cmd = parts.next().unwrap_or("").to_ascii_uppercase();
    let arg = parts.next();

    if boost_only && !matches!(cmd.as_str(), "BOOST" | "KEEPALIVE" | "PING") {
        let _ = stream.write_all(b"ERR forbidden_on_boost_socket\n");
        return;
    }

    let reply = match cmd.as_str() {
        "PING" => "PONG\n".to_string(),
        "BOOST" => {
            let reason = arg.unwrap_or("event");
            let a = gov.on_boost(now_ms, None, cfg);
            enqueue_action(shared, a, reason);
            format!("OK state={}\n", state_str(gov.state()))
        }
        "KEEPALIVE" => {
            let ms = arg.and_then(|s| s.parse::<u64>().ok()).map(|m| m.min(60_000));
            let a = gov.on_boost(now_ms, ms, cfg);
            enqueue_action(shared, a, "keepalive");
            format!("OK state={}\n", state_str(gov.state()))
        }
        "GAME_ON" => {
            let a = gov.set_game_explicit(now_ms, true, cfg);
            enqueue_action(shared, a, "game-on");
            format!("OK state={}\n", state_str(gov.state()))
        }
        "GAME_OFF" => {
            let a = gov.set_game_explicit(now_ms, false, cfg);
            enqueue_action(shared, a, "game-off");
            format!("OK state={}\n", state_str(gov.state()))
        }
        "SLEEP" | "WAKE" => {
            if !dry_run && uid != Some(0) {
                "ERR root_required\n".to_string()
            } else if cmd == "SLEEP" {
                let a = gov.on_sleep(now_ms, cfg);
                enqueue_action(shared, a, "sleep");
                format!("OK state={}\n", state_str(gov.state()))
            } else {
                let a = gov.on_wake(now_ms, cfg);
                enqueue_action(shared, a, "wake");
                format!("OK state={}\n", state_str(gov.state()))
            }
        }
        "PAUSE" => {
            let a = gov.set_manual_pause(now_ms, true, cfg);
            enqueue_action(shared, a, "manual-pause");
            format!("OK state={}\n", state_str(gov.state()))
        }
        "RESUME" => {
            let a = gov.set_manual_pause(now_ms, false, cfg);
            enqueue_action(shared, a, "manual-resume");
            format!("OK state={}\n", state_str(gov.state()))
        }
        "STATUS" => {
            let (last_us, p50_us, p95_us, max_us, mem_state, err) = {
                let st = shared.0.lock().unwrap();
                let (p50, p95, mx) = switch_percentiles(&st.samples_us);
                (
                    st.last_switch_us,
                    p50,
                    p95,
                    mx,
                    st.mem_state.as_str(),
                    st.last_error.clone().unwrap_or_else(|| "none".into()),
                )
            };
            let conf = if conflicts.is_empty() {
                "none".to_string()
            } else {
                conflicts.join(",")
            };
            if cfg.rtd3_aware && runtime_suspended {
                format!(
                    "state={} mode={} mem_sticky={} mem_locked={} dry_run={} pci={} rtd3=suspended pstate=D3cold gr_mhz=0 mem_mhz=0 vid_mhz=0 dec=0 power=0.00W temp=? pcie=off powermizer=? ac={} profile={} boosts={} coalesced={} releases={} suppressed={} switch_last_us={} switch_p50_us={} switch_p95_us={} switch_max_us={} conflicts={} last_error={}\n",
                    state_str(gov.state()),
                    mode.as_str(),
                    cfg.mem_sticky,
                    mem_state,
                    dry_run,
                    pci_bdf.unwrap_or("?"),
                    on_ac.map(|b| if b { "yes" } else { "no" }).unwrap_or("desktop"),
                    profile.unwrap_or("none"),
                    gov.boosts_applied,
                    gov.boosts_coalesced,
                    gov.releases_applied,
                    gov.boosts_suppressed,
                    last_us,
                    p50_us,
                    p95_us,
                    max_us,
                    conf,
                    err
                )
            } else {
                let tel = nvml.telemetry(dev);
                let pstate = tel
                    .pstate
                    .map(|p| format!("P{p}"))
                    .unwrap_or_else(|| "?".into());
                let gr = tel
                    .graphics_mhz
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into());
                let mem = tel
                    .mem_mhz
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into());
                let vid = tel
                    .video_mhz
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into());
                let dec = tel
                    .dec_util
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into());
                let pwr = tel
                    .power_mw
                    .map(|v| format!("{:.2}W", v as f64 / 1000.0))
                    .unwrap_or_else(|| "?".into());
                let temp = tel
                    .temp_c
                    .map(|v| format!("{v}C"))
                    .unwrap_or_else(|| "?".into());
                let pcie = tel
                    .pcie_gen
                    .map(|v| format!("Gen{v}"))
                    .unwrap_or_else(|| "?".into());
                let pm = tel
                    .powermizer_current
                    .and_then(PowerMizerMode::from_u32)
                    .map(PowerMizerMode::as_str)
                    .unwrap_or("?");
                format!(
                    "state={} mode={} mem_sticky={} mem_locked={} dry_run={} pci={} rtd3=active pstate={} gr_mhz={} mem_mhz={} vid_mhz={} dec={} power={} temp={} pcie={} powermizer={} ac={} profile={} boosts={} coalesced={} releases={} suppressed={} switch_last_us={} switch_p50_us={} switch_p95_us={} switch_max_us={} conflicts={} last_error={}\n",
                    state_str(gov.state()),
                    mode.as_str(),
                    cfg.mem_sticky,
                    mem_state,
                    dry_run,
                    pci_bdf.unwrap_or("?"),
                    pstate,
                    gr,
                    mem,
                    vid,
                    dec,
                    pwr,
                    temp,
                    pcie,
                    pm,
                    on_ac.map(|b| if b { "yes" } else { "no" }).unwrap_or("desktop"),
                    profile.unwrap_or("none"),
                    gov.boosts_applied,
                    gov.boosts_coalesced,
                    gov.releases_applied,
                    gov.boosts_suppressed,
                    last_us,
                    p50_us,
                    p95_us,
                    max_us,
                    conf,
                    err
                )
            }
        }
        _ => format!("ERR unknown_command={cmd}\n"),
    };

    let _ = stream.write_all(reply.as_bytes());
}

fn state_str(s: State) -> String {
    match s {
        State::Idle => "idle".into(),
        State::Boosted => "boosted".into(),
        State::Paused(reason) => format!("paused:{}", reason.as_str()),
    }
}

pub fn send_command(socket_path: &str, cmd: &str) -> Result<String, String> {
    let mut stream = UnixStream::connect(socket_path)
        .map_err(|e| format!("failed to connect to {socket_path}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let payload = if cmd.ends_with('\n') {
        cmd.to_string()
    } else {
        format!("{cmd}\n")
    };
    stream
        .write_all(payload.as_bytes())
        .map_err(|e| format!("write failed: {e}"))?;
    let mut out = String::new();
    BufReader::new(stream)
        .read_line(&mut out)
        .map_err(|e| format!("read failed: {e}"))?;
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_computation() {
        let mut s = VecDeque::new();
        assert_eq!(switch_percentiles(&s), (0, 0, 0));
        for v in [10, 50, 20, 40, 30] {
            s.push_back(v);
        }
        assert_eq!(switch_percentiles(&s), (30, 50, 50));
    }
}
