//! 常駐。数秒おきに測って記録し、通知領域のアイコンに棒 4 本を描く。
#![windows_subsystem = "windows"]

use pc_load::config::{self, Config};
use pc_load::icon::{self, Bar};
use pc_load::sampler::{busiest, Sampler};
use pc_load::stats::{summarize, Point, Threshold};
use pc_load::store::{self, percent, series, Sample};
use pc_load::sys::{self, wide};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::SystemTime;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_ICON: u32 = WM_APP + 1;
const TIMER: usize = 1;
/// アイコンに使う平均の長さ（秒）。1 分では遅く、1 回の計測ではちらつく
const ICON_AVG_S: f64 = 15.0;
const MENU_TASKMGR: usize = 1;
const MENU_CONFIG: usize = 2;
const MENU_FOLDER: usize = 3;
const MENU_QUIT: usize = 4;

struct App {
    hwnd: HWND,
    sampler: Sampler,
    recent: VecDeque<Sample>,
    config: Config,
    config_error: Option<String>,
    config_mtime: Option<SystemTime>,
    write_error: bool,
    added: bool,
    shown: Vec<u8>,
    tip: String,
    icon: HICON,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// メニューの表示中にもタイマーは届く。二重に借りる場合は、その回を飛ばす。
fn with_app(f: impl FnOnce(&mut App)) {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            if let Some(a) = a.as_mut() {
                f(a)
            }
        }
    })
}

fn main() {
    let Some(_instance) = sys::acquire_single_instance() else { return };
    let path = config::config_path();
    if !path.exists() {
        let _ = std::fs::create_dir_all(config::home());
        let _ = std::fs::write(&path, config::DEFAULT_TOML);
    }
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = wide(sys::TRAY_CLASS);
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance, lpszClassName: class.as_ptr(), ..zeroed() };
        RegisterClassW(&wc);
        // 通知（TaskbarCreated、テーマの変更）はメッセージ専用の窓には届かないので、見えない普通の窓にする
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), instance, null(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut app = App {
            hwnd,
            sampler: Sampler::new(),
            recent: VecDeque::new(),
            config: Config::default(),
            config_error: None,
            config_mtime: None,
            write_error: false,
            added: false,
            shown: Vec::new(),
            tip: String::new(),
            icon: null_mut(),
        };
        app.reload_config(true);
        app.show();
        APP.with(|a| *a.borrow_mut() = Some(app));

        let mut msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    thread_local!(static TASKBAR_CREATED: u32 = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) });
    match msg {
        WM_TIMER => with_app(App::tick),
        WM_ICON => match lp as u32 {
            WM_LBUTTONUP => open("taskmgr.exe"),
            WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
            _ => {}
        },
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => with_app(App::show),
        WM_CLOSE => {
            with_app(App::remove);
            DestroyWindow(hwnd);
        }
        WM_DESTROY => PostQuitMessage(0),
        // エクスプローラーが立ち上がり直したら、アイコンを置き直す
        m if m == TASKBAR_CREATED.with(|m| *m) => with_app(|a| {
            a.added = false;
            a.show();
        }),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

fn open(target: &str) {
    unsafe { ShellExecuteW(null_mut(), null(), wide(target).as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

fn menu(hwnd: HWND) {
    unsafe {
        let m = CreatePopupMenu();
        for (id, label) in [
            (MENU_TASKMGR, "タスク マネージャーを開く"),
            (MENU_CONFIG, "設定ファイルを開く"),
            (MENU_FOLDER, "記録のフォルダを開く"),
            (0, ""),
            (MENU_QUIT, "終了"),
        ] {
            AppendMenuW(m, if id == 0 { MF_SEPARATOR } else { MF_STRING }, id, wide(label).as_ptr());
        }
        let mut p = zeroed();
        GetCursorPos(&mut p);
        // 前に出しておかないと、外をクリックしてもメニューが閉じない
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, 0, hwnd, null()) as usize;
        DestroyMenu(m);
        match id {
            MENU_TASKMGR => open("taskmgr.exe"),
            MENU_CONFIG => {
                let file = wide(&format!("\"{}\"", config::config_path().display()));
                ShellExecuteW(null_mut(), null(), wide("notepad.exe").as_ptr(), file.as_ptr(), null(), SW_SHOWNORMAL);
            }
            MENU_FOLDER => open(&config::home().to_string_lossy()),
            MENU_QUIT => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            _ => {}
        }
    }
}

impl App {
    fn reload_config(&mut self, first: bool) {
        let path = config::config_path();
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if !first && mtime == self.config_mtime {
            return;
        }
        self.config_mtime = mtime;
        let before = self.config.interval_s;
        (self.config, self.config_error) = Config::load(&path);
        if first || before != self.config.interval_s {
            unsafe { SetTimer(self.hwnd, TIMER, self.config.interval_s * 1000, None) };
        }
    }

    fn tick(&mut self) {
        let interval = self.config.interval_s as f64;
        self.reload_config(false);
        match self.sampler.sample((interval * 3.0).max(15.0)) {
            Some(s) => {
                self.write_error = store::append(&config::home(), &s).is_err();
                self.recent.push_back(s);
                while self.recent.front().is_some_and(|f| f.t < sys::now() - ICON_AVG_S - interval) {
                    self.recent.pop_front();
                }
            }
            None => self.recent.clear(),
        }
        self.show();
    }

    fn show(&mut self) {
        self.recent.make_contiguous();
        let recent = self.recent.as_slices().0;
        let c = &self.config;
        let now = recent.last().map_or(0.0, |s| s.t);
        let avg = |points: Vec<Point>, th: Threshold| {
            summarize(&points, now, ICON_AVG_S.max(c.interval_s as f64), th).map(|w| w.avg)
        };
        let cpu = avg(series(recent, |s| s.cpu), c.cpu);
        let gpu = avg(series(recent, |s| s.gpu), c.gpu);
        let gpu_mem = avg(series(recent, |s| percent(s.gpu_mem)), c.gpu_memory);
        let mem = avg(series(recent, |s| percent(s.mem)), c.memory);
        let last = recent.last();
        let disks: BTreeMap<String, Option<f64>> = last
            .map(|l| l.disks.keys())
            .into_iter()
            .flatten()
            .map(|k| (k.clone(), avg(series(recent, |s| s.disks.get(k).copied().flatten()), c.disk)))
            .collect();
        let disk = busiest(&disks);

        let bar = |v: Option<f64>, th: Threshold| -> Bar { v.map(|v| (v, th.level(v))) };
        let bars = [bar(cpu, c.cpu), bar(gpu, c.gpu), bar(mem, c.memory), bar(disk.map(|d| d.1), c.disk)];

        let line = |name: &str, v: Option<f64>, th: Threshold| match v {
            Some(v) => format!("{name} {v:.0}% {}", th.level(v).ja()),
            None => format!("{name} －"),
        };
        let free = |m: Option<(f64, f64)>| m.map_or(String::new(), |(u, t)| format!("（空き{:.0}GB）", t - u));
        let mut tip = if last.is_none() {
            "pc-load 計測中".to_string()
        } else {
            [
                line("CPU", cpu, c.cpu),
                line("GPU", gpu, c.gpu),
                line("GPUメモリ", gpu_mem, c.gpu_memory) + &free(last.and_then(|s| s.gpu_mem)),
                line("メモリ", mem, c.memory) + &free(last.and_then(|s| s.mem)),
                line(&format!("ディスク {}", disk.map_or("", |d| d.0)), disk.map(|d| d.1), c.disk),
            ]
            .join("\n")
        };
        if self.config_error.is_some() {
            tip += "\n設定に誤りあり";
        }
        if self.write_error {
            tip += "\n記録を書けない";
        }
        self.update(&bars, tip);
    }

    fn update(&mut self, bars: &[Bar; 4], tip: String) {
        unsafe {
            let taskbar = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
            let dpi = if taskbar.is_null() { GetDpiForSystem() } else { GetDpiForWindow(taskbar) }.max(96);
            let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16) as usize;
            let picture = icon::draw(size, taskbar_is_light(), bars);
            // 変わったときだけ渡す。エクスプローラー側の描き直しを減らす
            if self.added && picture == self.shown && tip == self.tip {
                return;
            }
            let icon = make_icon(size as i32, &picture);
            let mut n = self.data();
            n.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
            n.uCallbackMessage = WM_ICON;
            n.hIcon = icon;
            for (d, s) in n.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
                *d = s;
            }
            // PC が混んでいると、届いているのに時間切れで失敗が返ることがある。こちらの控えと
            // 実際の有無がずれても固まらないよう、駄目ならもう一方も試す
            let order = if self.added { [NIM_MODIFY, NIM_ADD] } else { [NIM_ADD, NIM_MODIFY] };
            let ok = order.into_iter().any(|m| Shell_NotifyIconW(m, &n) != 0);
            if !self.icon.is_null() {
                DestroyIcon(self.icon);
            }
            self.icon = icon;
            // 失敗したら（ログイン直後でタスクバーがまだ無いなど）、次の回に置き直す
            self.added = ok;
            self.shown = picture;
            self.tip = tip;
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..unsafe { zeroed() } }
    }

    fn remove(&mut self) {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data()) };
        self.added = false;
    }
}

fn taskbar_is_light() -> bool {
    unsafe {
        let (mut v, mut n) = (0u32, 4u32);
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut v as *mut u32 as *mut _,
            &mut n,
        );
        r == 0 && v != 0
    }
}

unsafe fn make_icon(size: i32, bgra: &[u8]) -> HICON {
    let mut info: BITMAPINFO = zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size, // 上の行から
        biPlanes: 1,
        biBitCount: 32,
        ..zeroed()
    };
    let mut bits = null_mut();
    let color = CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if color.is_null() {
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
    let zero = vec![0u8; (size * size) as usize];
    let mask = CreateBitmap(size, size, 1, 1, zero.as_ptr() as *const _);
    let icon = CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
    DeleteObject(color);
    DeleteObject(mask);
    icon
}
