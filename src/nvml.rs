//! Zero-dependency runtime FFI wrapper around `libnvidia-ml.so.1`.
//!
//! Uses `dlopen`/`dlsym` from glibc so building `nvboostd` never requires `nvml.h`,
//! CUDA SDK headers, or external crates.

use std::ffi::{CStr, CString};
use std::fmt;
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::ptr;

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x0;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *const c_char;
}

pub type NvmlReturn = c_uint;
pub type NvmlDevice = *mut c_void;

pub const NVML_SUCCESS: NvmlReturn = 0;
pub const NVML_ERROR_NO_PERMISSION: NvmlReturn = 4;

pub const NVML_CLOCK_GRAPHICS: c_uint = 0;
pub const NVML_CLOCK_MEM: c_uint = 2;
pub const NVML_CLOCK_VIDEO: c_uint = 3;

pub const NVML_TEMPERATURE_GPU: c_uint = 0;

/// PowerMizer mode values (`nvmlDevicePowerMizerModes_v1_t`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PowerMizerMode {
    Adaptive = 0,
    PreferMaxPerf = 1,
    Auto = 2,
    PreferConsistentPerf = 3,
}

impl PowerMizerMode {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Adaptive),
            1 => Some(Self::PreferMaxPerf),
            2 => Some(Self::Auto),
            3 => Some(Self::PreferConsistentPerf),
            _ => None,
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "adaptive" | "0" => Some(Self::Adaptive),
            "prefer-max-perf" | "prefer_max_perf" | "max" | "max-perf" | "1" => {
                Some(Self::PreferMaxPerf)
            }
            "auto" | "2" => Some(Self::Auto),
            "consistent" | "prefer-consistent-perf" | "prefer_consistent_perf" | "3" => {
                Some(Self::PreferConsistentPerf)
            }
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Adaptive => "adaptive",
            Self::PreferMaxPerf => "prefer-max-perf",
            Self::Auto => "auto",
            Self::PreferConsistentPerf => "prefer-consistent-perf",
        }
    }

    pub fn bit(self) -> u32 {
        1u32 << (self as u32)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerMizerModesV1 {
    pub current_mode: c_uint,
    pub mode: c_uint,
    pub supported_modes: c_uint,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Utilization {
    pub gpu: c_uint,
    pub memory: c_uint,
}

/// Exact ABI layout of `nvmlPciInfo_t` (`nvml.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PciInfo {
    pub bus_id_legacy: [c_char; 16],
    pub domain: c_uint,
    pub bus: c_uint,
    pub device: c_uint,
    pub pci_device_id: c_uint,
    pub pci_subsystem_id: c_uint,
    pub bus_id: [c_char; 32],
}

impl Default for PciInfo {
    fn default() -> Self {
        Self {
            bus_id_legacy: [0; 16],
            domain: 0,
            bus: 0,
            device: 0,
            pci_device_id: 0,
            pci_subsystem_id: 0,
            bus_id: [0; 32],
        }
    }
}

impl PciInfo {
    /// Linux sysfs PCI BDF name (`dddd:bb:dd.0`).
    pub fn sysfs_bdf(&self) -> String {
        format!("{:04x}:{:02x}:{:02x}.0", self.domain, self.bus, self.device)
    }
}

#[derive(Debug, Clone)]
pub struct GpuTelemetry {
    pub pstate: Option<u32>,
    pub graphics_mhz: Option<u32>,
    pub mem_mhz: Option<u32>,
    pub video_mhz: Option<u32>,
    pub power_mw: Option<u32>,
    pub temp_c: Option<u32>,
    pub gpu_util: Option<u32>,
    pub mem_util: Option<u32>,
    pub dec_util: Option<u32>,
    pub pcie_gen: Option<u32>,
    pub pcie_max_gen: Option<u32>,
    pub pcie_width: Option<u32>,
    pub powermizer_current: Option<u32>,
    pub powermizer_supported: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct MemoryTier {
    pub mem_mhz: u32,
    pub gfx_min_mhz: u32,
    pub gfx_max_mhz: u32,
    pub steps: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct AutoClockBounds {
    pub gpu_min_mhz: u32,
    pub gpu_max_mhz: u32,
    pub mem_min_mhz: u32,
    pub mem_max_mhz: u32,
}

#[derive(Debug, Clone)]
pub struct NvmlError {
    pub op: &'static str,
    pub code: Option<NvmlReturn>,
    pub message: String,
}

impl fmt::Display for NvmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "{} failed (NVML {}): {}", self.op, code, self.message),
            None => write!(f, "{} failed: {}", self.op, self.message),
        }
    }
}

impl std::error::Error for NvmlError {}

type FnInit = unsafe extern "C" fn() -> NvmlReturn;
type FnShutdown = unsafe extern "C" fn() -> NvmlReturn;
type FnErrorString = unsafe extern "C" fn(NvmlReturn) -> *const c_char;
type FnSysDriverVersion = unsafe extern "C" fn(*mut c_char, c_uint) -> NvmlReturn;
type FnDevCount = unsafe extern "C" fn(*mut c_uint) -> NvmlReturn;
type FnDevByIndex = unsafe extern "C" fn(c_uint, *mut NvmlDevice) -> NvmlReturn;
type FnDevByPci = unsafe extern "C" fn(*const c_char, *mut NvmlDevice) -> NvmlReturn;
type FnDevName = unsafe extern "C" fn(NvmlDevice, *mut c_char, c_uint) -> NvmlReturn;
type FnDevPciInfo = unsafe extern "C" fn(NvmlDevice, *mut PciInfo) -> NvmlReturn;
type FnDevGetU32 = unsafe extern "C" fn(NvmlDevice, *mut c_uint) -> NvmlReturn;
type FnDevGetClock = unsafe extern "C" fn(NvmlDevice, c_uint, *mut c_uint) -> NvmlReturn;
type FnDevGetTemp = unsafe extern "C" fn(NvmlDevice, c_uint, *mut c_uint) -> NvmlReturn;
type FnDevGetUtil = unsafe extern "C" fn(NvmlDevice, *mut Utilization) -> NvmlReturn;
type FnDevGetDecUtil =
    unsafe extern "C" fn(NvmlDevice, *mut c_uint, *mut c_uint) -> NvmlReturn;
type FnDevPowerMizer = unsafe extern "C" fn(NvmlDevice, *mut PowerMizerModesV1) -> NvmlReturn;
type FnDevLockClocks = unsafe extern "C" fn(NvmlDevice, c_uint, c_uint) -> NvmlReturn;
type FnDevResetClocks = unsafe extern "C" fn(NvmlDevice) -> NvmlReturn;
type FnDevSuppMemClocks = unsafe extern "C" fn(NvmlDevice, *mut c_uint, *mut c_uint) -> NvmlReturn;
type FnDevSuppGfxClocks =
    unsafe extern "C" fn(NvmlDevice, c_uint, *mut c_uint, *mut c_uint) -> NvmlReturn;

unsafe fn load_sym<T: Copy>(lib: *mut c_void, name: &str) -> Result<T, NvmlError> {
    let cname = CString::new(name).map_err(|_| NvmlError {
        op: "dlsym",
        code: None,
        message: format!("invalid symbol name {name}"),
    })?;
    let sym = dlsym(lib, cname.as_ptr());
    if sym.is_null() {
        let err = dlerror();
        let msg = if err.is_null() {
            format!("symbol {name} not found")
        } else {
            CStr::from_ptr(err).to_string_lossy().into_owned()
        };
        return Err(NvmlError {
            op: "dlsym",
            code: None,
            message: msg,
        });
    }
    Ok(std::mem::transmute_copy(&sym))
}

unsafe fn load_opt_sym<T: Copy>(lib: *mut c_void, name: &str) -> Option<T> {
    load_sym(lib, name).ok()
}

pub struct Nvml {
    lib: *mut c_void,
    fn_shutdown: FnShutdown,
    fn_error_string: Option<FnErrorString>,
    fn_driver_version: Option<FnSysDriverVersion>,
    fn_dev_count: FnDevCount,
    fn_dev_by_index: FnDevByIndex,
    fn_dev_by_pci: Option<FnDevByPci>,
    fn_dev_name: Option<FnDevName>,
    fn_dev_pci_info: Option<FnDevPciInfo>,
    fn_get_clock: Option<FnDevGetClock>,
    fn_get_pstate: Option<FnDevGetU32>,
    fn_get_power: Option<FnDevGetU32>,
    fn_get_temp: Option<FnDevGetTemp>,
    fn_get_util: Option<FnDevGetUtil>,
    fn_get_dec_util: Option<FnDevGetDecUtil>,
    fn_get_pcie_gen: Option<FnDevGetU32>,
    fn_get_pcie_max_gen: Option<FnDevGetU32>,
    fn_get_pcie_width: Option<FnDevGetU32>,
    fn_get_powermizer: Option<FnDevPowerMizer>,
    fn_set_powermizer: Option<FnDevPowerMizer>,
    fn_set_gpu_locked_clocks: Option<FnDevLockClocks>,
    fn_reset_gpu_locked_clocks: Option<FnDevResetClocks>,
    fn_set_mem_locked_clocks: Option<FnDevLockClocks>,
    fn_reset_mem_locked_clocks: Option<FnDevResetClocks>,
    fn_get_supp_mem_clocks: Option<FnDevSuppMemClocks>,
    fn_get_supp_gfx_clocks: Option<FnDevSuppGfxClocks>,
    initialized: bool,
}

unsafe impl Send for Nvml {}
unsafe impl Sync for Nvml {}

impl Nvml {
    pub fn open() -> Result<Self, NvmlError> {
        let candidates = ["libnvidia-ml.so.1", "libnvidia-ml.so"];
        let mut handle = ptr::null_mut();
        let mut last_err = String::from("libnvidia-ml.so.1 not found");
        for name in candidates {
            let cname = CString::new(name).unwrap();
            let h = unsafe { dlopen(cname.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
            if !h.is_null() {
                handle = h;
                break;
            }
            let e = unsafe { dlerror() };
            if !e.is_null() {
                last_err = unsafe { CStr::from_ptr(e).to_string_lossy().into_owned() };
            }
        }
        if handle.is_null() {
            return Err(NvmlError {
                op: "dlopen",
                code: None,
                message: last_err,
            });
        }

        let fn_init: FnInit = unsafe { load_sym(handle, "nvmlInit_v2") }
            .or_else(|_| unsafe { load_sym(handle, "nvmlInit") })?;
        let fn_shutdown: FnShutdown = unsafe { load_sym(handle, "nvmlShutdown") }?;
        let fn_dev_count: FnDevCount = unsafe { load_sym(handle, "nvmlDeviceGetCount_v2") }?;
        let fn_dev_by_index: FnDevByIndex =
            unsafe { load_sym(handle, "nvmlDeviceGetHandleByIndex_v2") }?;

        let rc = unsafe { fn_init() };
        let fn_error_string: Option<FnErrorString> =
            unsafe { load_opt_sym(handle, "nvmlErrorString") };
        if rc != NVML_SUCCESS {
            let msg = match fn_error_string {
                Some(f) => unsafe {
                    let p = f(rc);
                    if p.is_null() {
                        format!("code {rc}")
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                },
                None => format!("code {rc}"),
            };
            unsafe { dlclose(handle) };
            return Err(NvmlError {
                op: "nvmlInit_v2",
                code: Some(rc),
                message: msg,
            });
        }

        Ok(Self {
            lib: handle,
            fn_shutdown,
            fn_error_string,
            fn_driver_version: unsafe { load_opt_sym(handle, "nvmlSystemGetDriverVersion") },
            fn_dev_count,
            fn_dev_by_index,
            fn_dev_by_pci: unsafe { load_opt_sym(handle, "nvmlDeviceGetHandleByPciBusId_v2") },
            fn_dev_name: unsafe { load_opt_sym(handle, "nvmlDeviceGetName") },
            fn_dev_pci_info: unsafe { load_opt_sym(handle, "nvmlDeviceGetPciInfo_v3") },
            fn_get_clock: unsafe { load_opt_sym(handle, "nvmlDeviceGetClockInfo") },
            fn_get_pstate: unsafe { load_opt_sym(handle, "nvmlDeviceGetPerformanceState") },
            fn_get_power: unsafe { load_opt_sym(handle, "nvmlDeviceGetPowerUsage") },
            fn_get_temp: unsafe { load_opt_sym(handle, "nvmlDeviceGetTemperature") },
            fn_get_util: unsafe { load_opt_sym(handle, "nvmlDeviceGetUtilizationRates") },
            fn_get_dec_util: unsafe { load_opt_sym(handle, "nvmlDeviceGetDecoderUtilization") },
            fn_get_pcie_gen: unsafe { load_opt_sym(handle, "nvmlDeviceGetCurrPcieLinkGeneration") },
            fn_get_pcie_max_gen: unsafe {
                load_opt_sym(handle, "nvmlDeviceGetMaxPcieLinkGeneration")
            },
            fn_get_pcie_width: unsafe { load_opt_sym(handle, "nvmlDeviceGetCurrPcieLinkWidth") },
            fn_get_powermizer: unsafe { load_opt_sym(handle, "nvmlDeviceGetPowerMizerMode_v1") },
            fn_set_powermizer: unsafe { load_opt_sym(handle, "nvmlDeviceSetPowerMizerMode_v1") },
            fn_set_gpu_locked_clocks: unsafe {
                load_opt_sym(handle, "nvmlDeviceSetGpuLockedClocks")
            },
            fn_reset_gpu_locked_clocks: unsafe {
                load_opt_sym(handle, "nvmlDeviceResetGpuLockedClocks")
            },
            fn_set_mem_locked_clocks: unsafe {
                load_opt_sym(handle, "nvmlDeviceSetMemoryLockedClocks")
            },
            fn_reset_mem_locked_clocks: unsafe {
                load_opt_sym(handle, "nvmlDeviceResetMemoryLockedClocks")
            },
            fn_get_supp_mem_clocks: unsafe {
                load_opt_sym(handle, "nvmlDeviceGetSupportedMemoryClocks")
            },
            fn_get_supp_gfx_clocks: unsafe {
                load_opt_sym(handle, "nvmlDeviceGetSupportedGraphicsClocks")
            },
            initialized: true,
        })
    }

    fn err(&self, op: &'static str, code: NvmlReturn) -> NvmlError {
        let message = match self.fn_error_string {
            Some(f) => unsafe {
                let p = f(code);
                if p.is_null() {
                    format!("code {code}")
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            },
            None => format!("code {code}"),
        };
        NvmlError {
            op,
            code: Some(code),
            message,
        }
    }

    pub fn driver_version(&self) -> Option<String> {
        let f = self.fn_driver_version?;
        let mut buf = [0u8; 80];
        let rc = unsafe { f(buf.as_mut_ptr() as *mut c_char, buf.len() as c_uint) };
        if rc == NVML_SUCCESS {
            let cstr = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) };
            Some(cstr.to_string_lossy().into_owned())
        } else {
            None
        }
    }

    pub fn device_count(&self) -> Result<u32, NvmlError> {
        let mut count: c_uint = 0;
        let rc = unsafe { (self.fn_dev_count)(&mut count) };
        if rc == NVML_SUCCESS {
            Ok(count)
        } else {
            Err(self.err("nvmlDeviceGetCount_v2", rc))
        }
    }

    pub fn device_by_index(&self, idx: u32) -> Result<NvmlDevice, NvmlError> {
        let mut dev: NvmlDevice = ptr::null_mut();
        let rc = unsafe { (self.fn_dev_by_index)(idx, &mut dev) };
        if rc == NVML_SUCCESS {
            Ok(dev)
        } else {
            Err(self.err("nvmlDeviceGetHandleByIndex_v2", rc))
        }
    }

    pub fn device_by_pci(&self, bdf: &str) -> Result<NvmlDevice, NvmlError> {
        let f = self.fn_dev_by_pci.ok_or_else(|| NvmlError {
            op: "nvmlDeviceGetHandleByPciBusId_v2",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let c = CString::new(bdf).map_err(|_| NvmlError {
            op: "nvmlDeviceGetHandleByPciBusId_v2",
            code: None,
            message: format!("invalid pci BDF '{bdf}'"),
        })?;
        let mut dev: NvmlDevice = ptr::null_mut();
        let rc = unsafe { f(c.as_ptr(), &mut dev) };
        if rc == NVML_SUCCESS {
            Ok(dev)
        } else {
            Err(self.err("nvmlDeviceGetHandleByPciBusId_v2", rc))
        }
    }

    pub fn device_name(&self, dev: NvmlDevice) -> Option<String> {
        let f = self.fn_dev_name?;
        let mut buf = [0u8; 96];
        let rc = unsafe { f(dev, buf.as_mut_ptr() as *mut c_char, buf.len() as c_uint) };
        if rc == NVML_SUCCESS {
            let cstr = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) };
            Some(cstr.to_string_lossy().into_owned())
        } else {
            None
        }
    }

    pub fn pci_info(&self, dev: NvmlDevice) -> Option<PciInfo> {
        let f = self.fn_dev_pci_info?;
        let mut info = PciInfo::default();
        if unsafe { f(dev, &mut info) } == NVML_SUCCESS {
            Some(info)
        } else {
            None
        }
    }

    pub fn has_powermizer_api(&self) -> bool {
        self.fn_get_powermizer.is_some() && self.fn_set_powermizer.is_some()
    }

    pub fn has_gpu_lock_api(&self) -> bool {
        self.fn_set_gpu_locked_clocks.is_some() && self.fn_reset_gpu_locked_clocks.is_some()
    }

    pub fn has_mem_lock_api(&self) -> bool {
        self.fn_set_mem_locked_clocks.is_some() && self.fn_reset_mem_locked_clocks.is_some()
    }

    pub fn get_powermizer(&self, dev: NvmlDevice) -> Result<PowerMizerModesV1, NvmlError> {
        let f = self.fn_get_powermizer.ok_or_else(|| NvmlError {
            op: "nvmlDeviceGetPowerMizerMode_v1",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let mut pm = PowerMizerModesV1::default();
        let rc = unsafe { f(dev, &mut pm) };
        if rc == NVML_SUCCESS {
            Ok(pm)
        } else {
            Err(self.err("nvmlDeviceGetPowerMizerMode_v1", rc))
        }
    }

    pub fn set_powermizer(&self, dev: NvmlDevice, mode: PowerMizerMode) -> Result<(), NvmlError> {
        let f = self.fn_set_powermizer.ok_or_else(|| NvmlError {
            op: "nvmlDeviceSetPowerMizerMode_v1",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let mut pm = PowerMizerModesV1 {
            current_mode: 0,
            mode: mode as u32,
            supported_modes: 0,
        };
        let rc = unsafe { f(dev, &mut pm) };
        if rc == NVML_SUCCESS {
            Ok(())
        } else {
            Err(self.err("nvmlDeviceSetPowerMizerMode_v1", rc))
        }
    }

    pub fn set_gpu_locked_clocks(
        &self,
        dev: NvmlDevice,
        min_mhz: u32,
        max_mhz: u32,
    ) -> Result<(), NvmlError> {
        let f = self.fn_set_gpu_locked_clocks.ok_or_else(|| NvmlError {
            op: "nvmlDeviceSetGpuLockedClocks",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let rc = unsafe { f(dev, min_mhz, max_mhz) };
        if rc == NVML_SUCCESS {
            Ok(())
        } else {
            Err(self.err("nvmlDeviceSetGpuLockedClocks", rc))
        }
    }

    pub fn reset_gpu_locked_clocks(&self, dev: NvmlDevice) -> Result<(), NvmlError> {
        let f = self.fn_reset_gpu_locked_clocks.ok_or_else(|| NvmlError {
            op: "nvmlDeviceResetGpuLockedClocks",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let rc = unsafe { f(dev) };
        if rc == NVML_SUCCESS {
            Ok(())
        } else {
            Err(self.err("nvmlDeviceResetGpuLockedClocks", rc))
        }
    }

    pub fn set_mem_locked_clocks(
        &self,
        dev: NvmlDevice,
        min_mhz: u32,
        max_mhz: u32,
    ) -> Result<(), NvmlError> {
        let f = self.fn_set_mem_locked_clocks.ok_or_else(|| NvmlError {
            op: "nvmlDeviceSetMemoryLockedClocks",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let rc = unsafe { f(dev, min_mhz, max_mhz) };
        if rc == NVML_SUCCESS {
            Ok(())
        } else {
            Err(self.err("nvmlDeviceSetMemoryLockedClocks", rc))
        }
    }

    pub fn reset_mem_locked_clocks(&self, dev: NvmlDevice) -> Result<(), NvmlError> {
        let f = self.fn_reset_mem_locked_clocks.ok_or_else(|| NvmlError {
            op: "nvmlDeviceResetMemoryLockedClocks",
            code: None,
            message: "symbol unavailable in libnvidia-ml".into(),
        })?;
        let rc = unsafe { f(dev) };
        if rc == NVML_SUCCESS {
            Ok(())
        } else {
            Err(self.err("nvmlDeviceResetMemoryLockedClocks", rc))
        }
    }

    pub fn gpu_util(&self, dev: NvmlDevice) -> Option<u32> {
        let f = self.fn_get_util?;
        let mut u = Utilization::default();
        if unsafe { f(dev, &mut u) } == NVML_SUCCESS {
            Some(u.gpu)
        } else {
            None
        }
    }

    pub fn decoder_util(&self, dev: NvmlDevice) -> Option<u32> {
        let f = self.fn_get_dec_util?;
        let mut util: c_uint = 0;
        let mut period_us: c_uint = 0;
        if unsafe { f(dev, &mut util, &mut period_us) } == NVML_SUCCESS {
            Some(util)
        } else {
            None
        }
    }

    pub fn telemetry(&self, dev: NvmlDevice) -> GpuTelemetry {
        let read_u32 = |f: Option<FnDevGetU32>| -> Option<u32> {
            let f = f?;
            let mut v: c_uint = 0;
            if unsafe { f(dev, &mut v) } == NVML_SUCCESS {
                Some(v)
            } else {
                None
            }
        };
        let read_clk = |kind: c_uint| -> Option<u32> {
            let f = self.fn_get_clock?;
            let mut v: c_uint = 0;
            if unsafe { f(dev, kind, &mut v) } == NVML_SUCCESS {
                Some(v)
            } else {
                None
            }
        };
        let temp_c = self.fn_get_temp.and_then(|f| {
            let mut v: c_uint = 0;
            if unsafe { f(dev, NVML_TEMPERATURE_GPU, &mut v) } == NVML_SUCCESS {
                Some(v)
            } else {
                None
            }
        });
        let util = self.fn_get_util.and_then(|f| {
            let mut u = Utilization::default();
            if unsafe { f(dev, &mut u) } == NVML_SUCCESS {
                Some(u)
            } else {
                None
            }
        });
        let pm = self.get_powermizer(dev).ok();

        GpuTelemetry {
            pstate: read_u32(self.fn_get_pstate),
            graphics_mhz: read_clk(NVML_CLOCK_GRAPHICS),
            mem_mhz: read_clk(NVML_CLOCK_MEM),
            video_mhz: read_clk(NVML_CLOCK_VIDEO),
            power_mw: read_u32(self.fn_get_power),
            temp_c,
            gpu_util: util.map(|u| u.gpu),
            mem_util: util.map(|u| u.memory),
            dec_util: self.decoder_util(dev),
            pcie_gen: read_u32(self.fn_get_pcie_gen),
            pcie_max_gen: read_u32(self.fn_get_pcie_max_gen),
            pcie_width: read_u32(self.fn_get_pcie_width),
            powermizer_current: pm.map(|p| p.current_mode),
            powermizer_supported: pm.map(|p| p.supported_modes),
        }
    }

    pub fn memory_tiers(&self, dev: NvmlDevice) -> Vec<MemoryTier> {
        let (Some(fmem), Some(fgfx)) = (self.fn_get_supp_mem_clocks, self.fn_get_supp_gfx_clocks)
        else {
            return Vec::new();
        };
        let mut count: c_uint = 32;
        let mut mems = vec![0u32; count as usize];
        let rc = unsafe { fmem(dev, &mut count, mems.as_mut_ptr()) };
        if rc != NVML_SUCCESS {
            return Vec::new();
        }
        mems.truncate(count as usize);
        let mut tiers = Vec::with_capacity(mems.len());
        for m in mems {
            let mut gcnt: c_uint = 1024;
            let mut gclks = vec![0u32; gcnt as usize];
            if unsafe { fgfx(dev, m, &mut gcnt, gclks.as_mut_ptr()) } == NVML_SUCCESS && gcnt > 0 {
                gclks.truncate(gcnt as usize);
                let min = *gclks.iter().min().unwrap();
                let max = *gclks.iter().max().unwrap();
                tiers.push(MemoryTier {
                    mem_mhz: m,
                    gfx_min_mhz: min,
                    gfx_max_mhz: max,
                    steps: gclks.len(),
                });
            }
        }
        tiers.sort_by_key(|t| t.mem_mhz);
        tiers
    }

    /// Derive safe GPU & VRAM clock bounds directly from the active GPU's VBIOS table.
    pub fn auto_clock_bounds(&self, dev: NvmlDevice, requested_gpu_min: u32) -> AutoClockBounds {
        let tiers = self.memory_tiers(dev);
        if tiers.is_empty() {
            return AutoClockBounds {
                gpu_min_mhz: requested_gpu_min.max(405),
                gpu_max_mhz: requested_gpu_min.max(2100),
                mem_min_mhz: 5000,
                mem_max_mhz: 7000,
            };
        }
        let max_tier = tiers.last().unwrap();
        let mem_max_mhz = max_tier.mem_mhz;
        let mem_min_mhz = tiers
            .iter()
            .find(|t| t.mem_mhz >= 3000)
            .map(|t| t.mem_mhz)
            .unwrap_or(mem_max_mhz);
        let gpu_max_mhz = max_tier.gfx_max_mhz;
        let gpu_min_mhz = requested_gpu_min.clamp(max_tier.gfx_min_mhz, gpu_max_mhz);
        AutoClockBounds {
            gpu_min_mhz,
            gpu_max_mhz,
            mem_min_mhz,
            mem_max_mhz,
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                (self.fn_shutdown)();
                dlclose(self.lib);
            }
            self.initialized = false;
        }
    }
}
