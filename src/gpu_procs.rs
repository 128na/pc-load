//! プロセスごとの GPU の負荷。タスク マネージャーと同じパフォーマンス カウンターから読む。
//! NVML のプロセス別の値は、Windows の通常のドライバーでは取れない。
use crate::sys::{wide, GIB};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::Registry::*;

const NVIDIA: u32 = 0x10DE;
/// 100% で切らない。windows-sys に無いので自分で持つ
const PDH_FMT_NOCAP100: u32 = 0x8000;

pub struct GpuProcs {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    /// NVIDIA の GPU の番号。ほかの GPU や仮想の GPU の分を混ぜないため
    luids: Vec<u64>,
}

/// カウンターの 1 行。名前は "pid_123_luid_0x00000000_0x0000F930_phys_0_eng_3_engtype_3D" の形
struct Item {
    name: String,
    value: f64,
}

impl GpuProcs {
    pub fn open() -> Result<GpuProcs, String> {
        let luids = nvidia_luids();
        if luids.is_empty() {
            return Err("NVIDIA adapter not found in registry".into());
        }
        let mut query = null_mut();
        check("PdhOpenQuery", unsafe { PdhOpenQueryW(null(), 0, &mut query) })?;
        // ここから先の失敗では Drop が閉じる
        let mut g = GpuProcs { query, engine: null_mut(), memory: null_mut(), luids };
        for (path, counter) in [
            ("\\GPU Engine(*)\\Utilization Percentage", &mut g.engine),
            ("\\GPU Process Memory(*)\\Dedicated Usage", &mut g.memory),
        ] {
            check(path, unsafe { PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, counter) })?;
        }
        // 使用率は 2 回の差なので、始めの 1 回を取っておく
        check("PdhCollectQueryData", unsafe { PdhCollectQueryData(query) })?;
        Ok(g)
    }

    /// 開いたときと GPU の番号が変わっていないか
    pub fn is_current(&self) -> bool {
        self.luids == nvidia_luids()
    }

    /// 前回からの、`pick` に当たるプロセスの (使用率 %, 専用メモリ GiB)
    pub fn sample(&self, pick: impl Fn(u32) -> bool) -> Result<(f64, f64), String> {
        check("PdhCollectQueryData", unsafe { PdhCollectQueryData(self.query) })?;
        let (engine, memory) = (read(self.engine)?, read(self.memory)?);
        Ok((busiest_engine(&engine, &self.luids, &pick), total(&memory, &self.luids, &pick) / GIB))
    }
}

impl Drop for GpuProcs {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn check(what: &str, code: u32) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("{what} failed (PDH error 0x{code:08x})"))
    }
}

fn read(counter: PDH_HCOUNTER) -> Result<Vec<Item>, String> {
    let format = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
    let (mut bytes, mut count) = (0, 0);
    let code = unsafe { PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, null_mut()) };
    if code != PDH_MORE_DATA {
        check("PdhGetFormattedCounterArray", code)?;
        return Err("no GPU counter instances".into());
    }
    let mut buf = vec![0u64; bytes as usize / 8 + 1];
    let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    check("PdhGetFormattedCounterArray", unsafe {
        PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, items)
    })?;
    // 名前は同じ buf の中を指し、0 で終わる
    let items = unsafe { std::slice::from_raw_parts(items, count as usize) };
    Ok(items
        .iter()
        // 現れたばかりのプロセスは差が取れない。次の回から数える
        .filter(|i| matches!(i.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA))
        .map(|i| unsafe {
            let len = (0..).take_while(|n| *i.szName.add(*n) != 0).count();
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(i.szName, len));
            Item { name, value: i.FmtValue.Anonymous.doubleValue }
        })
        .collect())
}

/// 名前を (プロセスの番号, GPU の番号, 残り) に分ける
fn parse(name: &str) -> Option<(u32, u64, &str)> {
    let (pid, rest) = name.strip_prefix("pid_")?.split_once("_luid_0x")?;
    let (high, rest) = rest.split_once("_0x")?;
    let (low, rest) = rest.split_once('_')?;
    let hex = |s| u64::from_str_radix(s, 16).ok();
    Some((pid.parse().ok()?, hex(high)? << 32 | hex(low)?, rest))
}

fn picked<'a>(
    items: &'a [Item],
    luids: &'a [u64],
    pick: &'a impl Fn(u32) -> bool,
) -> impl Iterator<Item = (&'a str, f64)> + 'a {
    items.iter().filter_map(move |i| {
        let (pid, luid, rest) = parse(&i.name)?;
        (luids.contains(&luid) && pick(pid)).then_some((rest, i.value))
    })
}

/// GPU の中の装置（3D・計算・転送など）は同時に動くので、足さずに一番忙しい装置の値を取る。
/// 動画の装置は、NVML の使用率に入らないので除く。
fn busiest_engine(items: &[Item], luids: &[u64], pick: &impl Fn(u32) -> bool) -> f64 {
    let mut by_engine: HashMap<&str, f64> = HashMap::new();
    for (engine, v) in picked(items, luids, pick) {
        if !engine.to_ascii_lowercase().contains("engtype_video") {
            *by_engine.entry(engine).or_default() += v;
        }
    }
    by_engine.into_values().fold(0.0, f64::max)
}

fn total(items: &[Item], luids: &[u64], pick: &impl Fn(u32) -> bool) -> f64 {
    picked(items, luids, pick).map(|(_, v)| v).sum()
}

/// DirectX がレジストリに書いている一覧から、NVIDIA の GPU の番号（LUID）を読む。
/// 0 は、今は使われていない古い記録。
fn nvidia_luids() -> Vec<u64> {
    const ROOT: &str = "SOFTWARE\\Microsoft\\DirectX";
    let mut out = Vec::new();
    unsafe {
        let mut key = null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(ROOT).as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut()) != ERROR_SUCCESS {
                break;
            }
            let number = |value: &str, kind: REG_ROUTINE_FLAGS, bytes: u32| {
                let (mut v, mut n) = (0u64, bytes);
                let to = &mut v as *mut u64 as *mut _;
                (RegGetValueW(key, name.as_ptr(), wide(value).as_ptr(), kind, null_mut(), to, &mut n) == ERROR_SUCCESS).then_some(v)
            };
            if number("VendorId", RRF_RT_REG_DWORD, 4) == Some(NVIDIA as u64) {
                out.extend(number("AdapterLuid", RRF_RT_REG_QWORD, 8).filter(|l| *l != 0));
            }
        }
        RegCloseKey(key);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const GPU: u64 = 0xF930;

    fn item(pid: u32, luid: u64, rest: &str, value: f64) -> Item {
        Item { name: format!("pid_{pid}_luid_0x{:08X}_0x{:08X}_{rest}", luid >> 32, luid as u32), value }
    }

    #[test]
    fn parses_instance_names() {
        assert_eq!(parse("pid_12_luid_0x00000001_0x0000F930_phys_0_eng_3_engtype_3D"), Some((12, 0x1_0000_F930, "phys_0_eng_3_engtype_3D")));
        assert_eq!(parse("pid_12_luid_0x00000000_0x0000F930_phys_0"), Some((12, GPU, "phys_0")));
        assert_eq!(parse("_Total"), None);
    }

    #[test]
    fn takes_the_busiest_engine_of_picked_processes() {
        let items = [
            item(1, GPU, "phys_0_eng_0_engtype_3D", 20.0),
            item(2, GPU, "phys_0_eng_0_engtype_3D", 15.0),
            item(1, GPU, "phys_0_eng_1_engtype_Copy", 30.0),
            item(1, GPU, "phys_0_eng_2_engtype_VideoDecode", 90.0),
            item(3, GPU, "phys_0_eng_0_engtype_3D", 60.0), // AI ではない
            item(1, 0x12A4A, "phys_0_eng_0_engtype_3D", 80.0), // 別の GPU
        ];
        assert_eq!(busiest_engine(&items, &[GPU], &|pid| pid < 3), 35.0);
        assert_eq!(busiest_engine(&items, &[GPU], &|pid| pid == 9), 0.0);
        assert_eq!(total(&items[..2], &[GPU], &|_| true), 35.0);
    }
}
