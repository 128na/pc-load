//! 負荷の高いプロセス。同じ名前の物はまとめる。
use crate::sys::{open_process, Handle, GIB};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ};

#[derive(Default)]
pub struct Proc {
    pub name: String,
    /// 始まった時刻。番号の使い回しを見分ける
    pub created: i64,
    /// CPU 時間の累計（100 ns）
    pub cpu: u64,
    /// 起動元の番号。先に終わっていて、別のプロセスが使い回していることもある
    pub parent: u32,
    pub session: u32,
    pub mem: u64,
    /// `mem` のうち、ほかのプロセスと共有していない分
    pub private: u64,
}

/// SYSTEM_PROCESS_INFORMATION の、使う所までの並び（x64）
#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    next: u32,
    _threads: u32,
    private: i64,
    _reserved: [i64; 2],
    created: i64,
    user: i64,
    kernel: i64,
    name_bytes: u16,
    _name_max: u16,
    name: *const u16,
    _priority: i32,
    pid: usize,
    parent: usize,
    _handles: u32,
    session: u32,
    _key: usize,
    _virtual: [usize; 2],
    _faults: u32,
    _peak: usize,
    working_set: usize,
}
const _: () = assert!(std::mem::offset_of!(Entry, pid) == 0x50 && std::mem::offset_of!(Entry, working_set) == 0x90);

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: i32, buf: *mut c_void, len: u32, needed: *mut u32) -> i32;
    fn NtQueryInformationProcess(process: HANDLE, class: i32, buf: *mut c_void, len: u32, needed: *mut u32) -> i32;
}

/// プロセスを 1 つずつ開く方法だと、保護された物（ウイルス対策など）の CPU 時間が取れない。
/// OS の一覧なら一般ユーザーでも全部の値が読める。
pub fn snapshot() -> HashMap<u32, Proc> {
    const SYSTEM_PROCESS_INFORMATION: i32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    let mut out = HashMap::new();
    let mut buf: Vec<u64> = vec![0; 128 * 1024];
    let mut status = STATUS_INFO_LENGTH_MISMATCH;
    for _ in 0..5 {
        let mut needed = 0;
        let len = (buf.len() * 8) as u32;
        status = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buf.as_mut_ptr().cast(), len, &mut needed) };
        if status != STATUS_INFO_LENGTH_MISMATCH {
            break;
        }
        buf.resize((needed as usize / 8 + 8 * 1024).max(buf.len() * 2), 0);
    }
    if status != 0 {
        return out;
    }
    let mut at = buf.as_ptr().cast::<u8>();
    loop {
        // 一覧は OS が書いた物で、名前は同じ buf の中を指す
        let e = unsafe { at.cast::<Entry>().read_unaligned() };
        if e.pid != 0 {
            let name = if e.name.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(e.name, e.name_bytes as usize / 2) })
            };
            let p = Proc {
                name,
                created: e.created,
                cpu: (e.user + e.kernel) as u64,
                parent: e.parent as u32,
                session: e.session,
                mem: e.working_set as u64,
                private: e.private as u64,
            };
            out.insert(e.pid as u32, p);
        }
        if e.next == 0 {
            return out;
        }
        at = unsafe { at.add(e.next as usize) };
    }
}

/// プロセスの環境変数に、`names` のどれかがあるか。値は見ない。
/// 権限が無くて開けない物は false。始まった直後などで読めないときは None。
pub fn has_env(pid: u32, names: &[String]) -> Option<bool> {
    // どれも x64 の並び。OS の内側の構造だが、Windows 10・11 で変わっていない
    const PEB_PARAMETERS: usize = 0x20;
    const PARAMETERS_ENVIRONMENT: usize = 0x80;
    const PARAMETERS_ENVIRONMENT_SIZE: usize = 0x3F0;
    const MAX_BYTES: usize = 1 << 20;
    let Some(h) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ) else { return Some(false) };
    let mut info = [0usize; 6]; // PROCESS_BASIC_INFORMATION。2 つ目が PEB の番地
    let size = std::mem::size_of_val(&info) as u32;
    if unsafe { NtQueryInformationProcess(h.raw(), 0, info.as_mut_ptr().cast(), size, null_mut()) } != 0 {
        return None;
    }
    let number = |at: usize| {
        let mut v = [0u64];
        read_memory(&h, at, &mut v, 8).then_some(v[0] as usize).filter(|v| *v != 0)
    };
    let parameters = number(info[1].checked_add(PEB_PARAMETERS)?)?;
    let at = number(parameters + PARAMETERS_ENVIRONMENT)?;
    let bytes = number(parameters + PARAMETERS_ENVIRONMENT_SIZE)?.min(MAX_BYTES);
    let mut env = vec![0u16; bytes / 2];
    read_memory(&h, at, &mut env, bytes / 2 * 2).then(|| env_contains(&env, names))
}

fn read_memory<T>(h: &Handle, at: usize, to: &mut [T], bytes: usize) -> bool {
    assert!(bytes <= std::mem::size_of_val(to));
    unsafe { ReadProcessMemory(h.raw(), at as *const c_void, to.as_mut_ptr().cast(), bytes, null_mut()) != 0 }
}

/// `env` は "名前=値" を 0 で区切った並び
fn env_contains(env: &[u16], names: &[String]) -> bool {
    env.split(|c| *c == 0).any(|line| {
        let name = line.split(|c| *c == b'=' as u16).next().unwrap_or(&[]);
        names.iter().any(|n| String::from_utf16_lossy(name).eq_ignore_ascii_case(n))
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub name: String,
    pub count: u32,
    /// PC 全体（全論理コア）に対する割合（%）
    pub cpu: f64,
    pub mem_gb: f64,
}

pub struct Top {
    pub cpu: Vec<Usage>,
    pub mem: Vec<Usage>,
    /// 使われた CPU のうち、どのプロセスの物か分からない分（%）。測る間に終わったプロセスなど
    pub cpu_unknown: f64,
}

/// 2 回の写しの差から、CPU とメモリの上位 `n` 個を出す。
/// `busy`・`total` は同じ区間の、使われた時間と全コア分の時間（100 ns）。
pub fn top(a: &HashMap<u32, Proc>, b: &HashMap<u32, Proc>, busy: u64, total: u64, n: usize) -> Top {
    let percent = |x: u64| if total > 0 { x as f64 / total as f64 * 100.0 } else { 0.0 };
    let mut by_name: BTreeMap<&str, Usage> = BTreeMap::new();
    let mut found = 0;
    for (pid, p) in b {
        let u = by_name.entry(&p.name).or_insert_with(|| Usage { name: p.name.clone(), count: 0, cpu: 0.0, mem_gb: 0.0 });
        u.count += 1;
        u.mem_gb += p.mem as f64 / GIB;
        // 途中で始まったプロセスは 0 から数える
        let before = a.get(pid).filter(|q| q.created == p.created).map_or(0, |q| q.cpu);
        let used = p.cpu.saturating_sub(before);
        found += used;
        u.cpu += percent(used);
    }
    let pick = |key: fn(&Usage) -> f64| {
        let mut v: Vec<Usage> = by_name.values().filter(|u| key(u) > 0.0).cloned().collect();
        v.sort_by(|x, y| key(y).total_cmp(&key(x)));
        v.truncate(n);
        v
    };
    Top { cpu: pick(|u| u.cpu), mem: pick(|u| u.mem_gb), cpu_unknown: percent(busy.saturating_sub(found)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(name: &str, cpu: u64) -> Proc {
        Proc { name: name.into(), created: 1, cpu, mem: 1 << 30, ..Default::default() }
    }

    #[test]
    fn groups_by_name_and_sorts() {
        let a = [(1, p("a", 100)), (2, p("a", 100)), (3, p("b", 0))].into();
        let b = [(1, p("a", 110)), (2, p("a", 120)), (3, p("b", 20)), (4, p("c", 5))].into();
        let t = top(&a, &b, 90, 100, 2);
        assert_eq!(t.cpu.iter().map(|u| (u.name.as_str(), u.count, u.cpu)).collect::<Vec<_>>(), [("a", 2, 30.0), ("b", 1, 20.0)]);
        assert_eq!((t.mem[0].name.as_str(), t.mem[0].mem_gb), ("a", 2.0));
        assert!((t.cpu_unknown - 35.0).abs() < 1e-9); // 90 - (30 + 20 + 5)
    }

    #[test]
    fn reused_pid_counts_from_zero() {
        let a = [(1, Proc { created: 1, ..p("a", 100) })].into();
        let b = [(1, Proc { created: 2, ..p("a", 7) })].into();
        assert!((top(&a, &b, 7, 100, 3).cpu[0].cpu - 7.0).abs() < 1e-9);
    }

    #[test]
    fn snapshot_sees_this_process() {
        let me = snapshot().remove(&std::process::id()).unwrap();
        assert!(me.name.starts_with("pc_load") && me.mem > 0);
        assert!(me.private > 0 && me.private <= me.mem);
        assert!(me.parent != 0 && me.session != 0);
    }

    #[test]
    fn env_names_match_whole_and_ignore_case() {
        let env: Vec<u16> = "=C:=C:\\x\0Path=CLAUDECODE=1\0ClaudeCode=1\0\0".encode_utf16().collect();
        let has = |n: &str| env_contains(&env, &[n.to_string()]);
        assert!(has("CLAUDECODE") && has("PATH"));
        assert!(!has("CLAUDE") && !has("1"));
        assert!(!env_contains(&env[..20], &["CLAUDECODE".into()])); // 値の中の文字には当たらない
    }

    #[test]
    fn reads_env_of_another_process() {
        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .env("PC_LOAD_TEST_MARK", "x")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let has = |n: &str| has_env(child.id(), &[n.to_string()]);
        let got = (has("pc_load_test_mark"), has("PC_LOAD_TEST_OTHER"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(got, (Some(true), Some(false)));
    }
}
