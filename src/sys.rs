//! Win32 の薄い包み。ここの呼び出しは管理者権限を要らない。
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

pub const TRAY_CLASS: &str = "pc-load-tray";
const MUTEX: &str = "Global\\pc-load-tray";
pub const GIB: f64 = 1_073_741_824.0;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub struct Handle(HANDLE);
impl Handle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn filetime(f: FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

/// (アイドル, 全体) の累計。単位は 100 ns × 論理コア数。
pub fn cpu_times() -> Option<(u64, u64)> {
    unsafe {
        let (mut idle, mut kernel, mut user) = (zeroed(), zeroed(), zeroed());
        // kernel にはアイドルの時間も含まれる
        (GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0)
            .then(|| (filetime(idle), filetime(kernel) + filetime(user)))
    }
}

/// 物理メモリの (使用中, 全体)。GiB。
pub fn memory() -> Option<(f64, f64)> {
    unsafe {
        let mut m: MEMORYSTATUSEX = zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut m) != 0).then(|| {
            let total = m.ullTotalPhys as f64 / GIB;
            (total - m.ullAvailPhys as f64 / GIB, total)
        })
    }
}

/// 属性を読むだけの権限（0）で開く。一般ユーザーでも通り、ディスクを起こさない。
fn open_device(path: &str) -> Option<Handle> {
    let h = unsafe {
        CreateFileW(wide(path).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut())
    };
    (h != INVALID_HANDLE_VALUE).then(|| Handle(h))
}

pub fn open_process(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<Handle> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    (!h.is_null()).then(|| Handle(h))
}

fn ioctl<I, O>(h: &Handle, code: u32, input: Option<&I>) -> Option<O> {
    unsafe {
        let mut out: O = zeroed();
        let mut n = 0;
        let (ip, il) = input.map_or((null(), 0), |i| (i as *const I as *const c_void, size_of::<I>() as u32));
        let ok = DeviceIoControl(
            h.0,
            code,
            ip,
            il,
            &mut out as *mut O as *mut c_void,
            size_of::<O>() as u32,
            &mut n,
            null_mut(),
        );
        (ok != 0).then_some(out)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    /// 物理ディスクの番号。None は 1 台に決まらない（スパン ボリュームなど）か、開けない
    pub number: Option<u32>,
    /// "C:" など。1 台に複数あれば "C: D:"
    pub name: String,
    /// VHD(X) など、ファイルの中にある仮想ディスク
    pub is_virtual: bool,
}

/// ドライブ文字のあるディスク。光学ドライブとネットワークは含めない。
pub fn drives() -> Vec<Drive> {
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    let mut out: Vec<Drive> = Vec::new();
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let name = format!("{}:", (b'A' + i) as char);
        let kind = unsafe { GetDriveTypeW(wide(&format!("{name}\\")).as_ptr()) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }
        let number = open_device(&format!("\\\\.\\{name}"))
            .and_then(|h| ioctl::<(), STORAGE_DEVICE_NUMBER>(&h, IOCTL_STORAGE_GET_DEVICE_NUMBER, None))
            .map(|n| n.DeviceNumber);
        if number.is_none() && kind == DRIVE_REMOVABLE {
            continue; // 媒体の入っていないカード リーダーなど
        }
        match out.iter_mut().find(|d| number.is_some() && d.number == number) {
            Some(d) => d.name = format!("{} {name}", d.name),
            None => out.push(Drive { number, name, is_virtual: number.is_some_and(is_virtual) }),
        }
    }
    out
}

fn is_virtual(number: u32) -> bool {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    #[repr(C, align(8))]
    struct Buf([u8; 1024]);
    open_device(&format!("\\\\.\\PhysicalDrive{number}"))
        .and_then(|h| ioctl::<_, Buf>(&h, IOCTL_STORAGE_QUERY_PROPERTY, Some(&query)))
        .is_some_and(|b| {
            let d = unsafe { &*(b.0.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
            d.BusType == BusTypeVirtual || d.BusType == BusTypeFileBackedVirtual
        })
}

/// ディスクの (アイドル, 測った時刻) の累計。単位は 100 ns。
/// パフォーマンス カウンターの「% Idle Time」と同じ元の値。
pub fn disk_times(number: u32) -> Option<(i64, i64)> {
    let h = open_device(&format!("\\\\.\\PhysicalDrive{number}"))?;
    let p: DISK_PERFORMANCE = ioctl::<(), _>(&h, IOCTL_DISK_PERFORMANCE, None)?;
    Some((p.IdleTime, p.QueryTime))
}

/// 常駐の印を取る。すでに動いていれば None。
pub fn acquire_single_instance() -> Option<Handle> {
    unsafe {
        let h = CreateMutexW(null(), 0, wide(MUTEX).as_ptr());
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        if h.is_null() {
            return None;
        }
        let h = Handle(h);
        (!already).then_some(h)
    }
}

pub fn tray_running() -> bool {
    unsafe {
        let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide(MUTEX).as_ptr());
        if h.is_null() {
            // 別の権限で動いている場合は開けないが、存在はする
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        CloseHandle(h);
        true
    }
}

/// UNIX 秒
pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// "2026-12-23T01:02:03+09:00"
pub fn local_iso(t: f64) -> String {
    let offset_min = unsafe {
        let (mut utc, mut local): (FILETIME, FILETIME) = (zeroed(), zeroed());
        let mut st: SYSTEMTIME = zeroed();
        GetSystemTimeAsFileTime(&mut utc);
        GetLocalTime(&mut st);
        windows_sys::Win32::System::Time::SystemTimeToFileTime(&st, &mut local);
        ((filetime(local) as i64 - filetime(utc) as i64) as f64 / 600_000_000.0).round() as i64
    };
    let s = t.floor() as i64 + offset_min * 60;
    let (y, m, d) = crate::store::civil(s.div_euclid(86_400));
    let r = s.rem_euclid(86_400);
    let (sign, o) = (if offset_min < 0 { '-' } else { '+' }, offset_min.abs());
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        r / 3600,
        r / 60 % 60,
        r % 60,
        o / 60,
        o % 60
    )
}
