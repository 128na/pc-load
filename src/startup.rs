//! ログイン時の自動起動（スタートアップ）の登録。ユーザー単位なので管理者権限は要らない。
use crate::sys::wide;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::*;

const NAME: &str = "pc-load-tray";

pub struct Startup {
    /// 登録の場所。値は起動するコマンド
    run: String,
    /// タスク マネージャーなどの「スタートアップ アプリ」で、オン・オフした結果の場所
    approved: String,
    command: String,
}

impl Startup {
    /// 今動いている exe の登録を扱う
    pub fn current() -> std::io::Result<Startup> {
        let base = "Software\\Microsoft\\Windows\\CurrentVersion";
        Ok(Startup {
            run: format!("{base}\\Run"),
            approved: format!("{base}\\Explorer\\StartupApproved\\Run"),
            command: format!("\"{}\"", std::env::current_exe()?.display()),
        })
    }

    /// 次のログインで、この exe が始まるか。別の場所の exe の登録や、オフにされた登録は含めない。
    pub fn is_on(&self) -> bool {
        let command = read(&self.run, RRF_RT_REG_SZ).map(|b| {
            let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units).trim_end_matches('\0').to_string()
        });
        // 先頭が奇数ならオフ。値が無ければオン
        let off = read(&self.approved, RRF_RT_REG_BINARY).is_some_and(|b| b.first().is_some_and(|x| x % 2 == 1));
        command.is_some_and(|c| c.eq_ignore_ascii_case(&self.command)) && !off
    }

    pub fn set(&self, on: bool) -> Result<(), u32> {
        // オフにされた印が残っていると、登録しても始まらない
        delete(&self.approved)?;
        if !on {
            return delete(&self.run);
        }
        let value = wide(&self.command);
        let bytes = std::mem::size_of_val(value.as_slice()) as u32;
        check(unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, wide(&self.run).as_ptr(), wide(NAME).as_ptr(), REG_SZ, value.as_ptr().cast(), bytes)
        })
    }
}

fn check(code: u32) -> Result<(), u32> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(code)
    }
}

fn delete(key: &str) -> Result<(), u32> {
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(NAME).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

fn read(key: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 4096];
    let mut n = buf.len() as u32;
    let (key, name) = (wide(key), wide(NAME));
    let to = buf.as_mut_ptr().cast();
    check(unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, null_mut(), to, &mut n) }).ok()?;
    buf.truncate(n as usize);
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_unregisters() {
        // 本物の登録に触れないよう、試験用の場所を使う
        let root = format!("Software\\pc-load-test-{}", std::process::id());
        let at = |command: &str| Startup {
            run: format!("{root}\\Run"),
            approved: format!("{root}\\Approved"),
            command: command.into(),
        };
        let s = at("\"C:\\道具\\pc-load-tray.exe\"");
        let mut seen = vec![s.is_on()];
        s.set(false).unwrap(); // 登録が無くても失敗しない
        s.set(true).unwrap();
        seen.push(s.is_on());
        let elsewhere = at("\"D:\\bin\\pc-load-tray.exe\"").is_on();
        // タスク マネージャーでオフにされた
        let off = [3u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        let key = wide(&s.approved);
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), wide(NAME).as_ptr(), REG_BINARY, off.as_ptr().cast(), 12) };
        seen.push(s.is_on());
        s.set(true).unwrap();
        seen.push(s.is_on());
        s.set(false).unwrap();
        seen.push(s.is_on());
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&root).as_ptr()) };
        assert_eq!(seen, [false, true, false, true, false]);
        assert!(!elsewhere);
    }
}
