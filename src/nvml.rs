//! NVIDIA の管理ライブラリ（ドライバーに付いてくる nvml.dll）を実行時に読む。1 枚目の GPU だけを見る。
use crate::sys::{wide, GIB};
use std::ffi::c_void;
use std::mem::{size_of, transmute, zeroed};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::*;

type Device = *mut c_void;

#[repr(C)]
struct Utilization {
    gpu: u32,
    memory: u32,
}
#[repr(C)]
struct MemoryV1 {
    total: u64,
    free: u64,
    used: u64,
}
#[repr(C)]
struct MemoryV2 {
    version: u32,
    total: u64,
    reserved: u64,
    free: u64,
    used: u64,
}

pub struct Nvml {
    lib: HMODULE,
    device: Device,
    utilization: unsafe extern "C" fn(Device, *mut Utilization) -> i32,
    memory_v1: unsafe extern "C" fn(Device, *mut MemoryV1) -> i32,
    memory_v2: Option<unsafe extern "C" fn(Device, *mut MemoryV2) -> i32>,
    shutdown: unsafe extern "C" fn() -> i32,
}

fn check(what: &str, code: i32) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed (NVML error {code})"))
    }
}

macro_rules! symbol {
    ($lib:expr, $name:literal) => {
        GetProcAddress($lib, concat!($name, "\0").as_ptr()).ok_or(concat!($name, " not found"))
    };
}

impl Nvml {
    pub fn open() -> Result<Nvml, String> {
        unsafe {
            let lib = LoadLibraryExW(wide("nvml.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if lib.is_null() {
                return Err("nvml.dll not found (no NVIDIA driver)".into());
            }
            Self::init(lib).inspect_err(|_| {
                FreeLibrary(lib);
            })
        }
    }

    unsafe fn init(lib: HMODULE) -> Result<Nvml, String> {
        let init: unsafe extern "C" fn() -> i32 = transmute(symbol!(lib, "nvmlInit_v2")?);
        let shutdown: unsafe extern "C" fn() -> i32 = transmute(symbol!(lib, "nvmlShutdown")?);
        let by_index: unsafe extern "C" fn(u32, *mut Device) -> i32 =
            transmute(symbol!(lib, "nvmlDeviceGetHandleByIndex_v2")?);
        let utilization: unsafe extern "C" fn(Device, *mut Utilization) -> i32 =
            transmute(symbol!(lib, "nvmlDeviceGetUtilizationRates")?);
        let memory_v1: unsafe extern "C" fn(Device, *mut MemoryV1) -> i32 = transmute(symbol!(lib, "nvmlDeviceGetMemoryInfo")?);
        let memory_v2 = symbol!(lib, "nvmlDeviceGetMemoryInfo_v2").ok().map(|f| transmute(f));
        check("nvmlInit", init())?;
        let mut device = null_mut();
        if let Err(e) = check("nvmlDeviceGetHandleByIndex", by_index(0, &mut device)) {
            shutdown();
            return Err(e);
        }
        Ok(Nvml { lib, device, utilization, memory_v1, memory_v2, shutdown })
    }

    /// 直近の短い区間（1 秒以下）で GPU が何か計算していた時間の割合（%）
    pub fn utilization(&self) -> Result<f64, String> {
        unsafe {
            let mut u: Utilization = zeroed();
            check("nvmlDeviceGetUtilizationRates", (self.utilization)(self.device, &mut u))?;
            Ok(u.gpu as f64)
        }
    }

    /// (使用中, 全体)。GiB。nvidia-smi と同じく、ドライバーの予約分は使用中に入れない。
    pub fn memory(&self) -> Result<(f64, f64), String> {
        unsafe {
            if let Some(f) = self.memory_v2 {
                let mut m: MemoryV2 = zeroed();
                m.version = size_of::<MemoryV2>() as u32 | 2 << 24;
                if f(self.device, &mut m) == 0 {
                    return Ok((m.used as f64 / GIB, m.total as f64 / GIB));
                }
            }
            let mut m: MemoryV1 = zeroed();
            check("nvmlDeviceGetMemoryInfo", (self.memory_v1)(self.device, &mut m))?;
            Ok((m.used as f64 / GIB, m.total as f64 / GIB))
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            FreeLibrary(self.lib);
        }
    }
}
