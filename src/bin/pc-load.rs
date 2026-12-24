//! CLI。既定は JSON。
use pc_load::report::{ascii_json, build, text, Input, Monitor};
use pc_load::sampler::Sampler;
use pc_load::{config, procs, store, sys};
use serde_json::{json, Value};
use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

const HELP: &str = "\
pc-load: CPU・GPU・メモリ・ディスクの負荷を返す（既定は JSON）

使い方:
  pc-load            今・5分・1時間の負荷を JSON で返す
  pc-load --text     人が読む表で返す
  pc-load --day      24 時間の平均・最大・高の割合も返す
  pc-load --live     「今」を、記録ではなくその場で 1 秒測った値にする（準備を含めて 2 秒あまり）
  pc-load --top      CPU・メモリの多いプロセスの上位 3 つも返す（1 秒かかる）
  pc-load stop       常駐（pc-load-tray）を止める
  pc-load --version

終了コード: 0 = 値を返した、1 = stop に失敗した、2 = 引数の誤り
";

fn print(s: &str) {
    // 受け手が先に閉じても（head など）落ちないよう、書き込みの失敗は無視する
    let _ = std::io::stdout().lock().write_all(s.as_bytes());
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut as_text, mut day, mut live, mut top) = (false, false, false, false);
    for a in &args {
        match a.as_str() {
            "--text" => as_text = true,
            "--json" => as_text = false,
            "--day" => day = true,
            "--live" => live = true,
            "--top" => top = true,
            "-h" | "--help" => {
                print(HELP);
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                print(concat!("pc-load ", env!("CARGO_PKG_VERSION"), "\n"));
                return ExitCode::SUCCESS;
            }
            "stop" if args.len() == 1 => return stop(),
            _ => {
                eprintln!("pc-load: 分からない引数: {a}\n\n{HELP}");
                return ExitCode::from(2);
            }
        }
    }

    let home = config::home();
    let (cfg, config_error) = config::Config::load(&config::config_path());
    let samples = store::read(&home, sys::now(), if day { 86_400.0 } else { 3600.0 });
    let last_age = samples.last().map(|s| (sys::now() - s.t).max(0.0));
    let monitor = Monitor::judge(sys::tray_running(), last_age, cfg.interval_s);
    live |= monitor != Monitor::Running;

    let mut live_sample = None;
    let mut tops = None;
    if live || top {
        let mut sampler = live.then(|| Sampler::new(&cfg.agent));
        let before = top.then(|| (procs::snapshot(), sys::cpu_times()));
        std::thread::sleep(Duration::from_secs(1));
        live_sample = sampler.as_mut().and_then(|s| s.sample(f64::MAX));
        tops = before.map(|(a, t0)| {
            let (idle, total) = t0.zip(sys::cpu_times()).map_or((0, 0), |(x, y)| (y.0.saturating_sub(x.0), y.1.saturating_sub(x.1)));
            procs::top(&a, &procs::snapshot(), total.saturating_sub(idle), total, 3)
        });
    }

    let now = sys::now();
    let drives = sys::drives();
    let mut v = build(&Input {
        now,
        time: sys::local_iso(now),
        config: &cfg,
        config_error,
        monitor,
        last_age,
        samples: &samples,
        live: live_sample.as_ref(),
        drives: &drives,
        day,
    });
    if let Some(t) = tops {
        let r = |x: f64| (x * 10.0).round() / 10.0;
        let list = |l: Vec<procs::Usage>| -> Value {
            l.iter().map(|u| json!({"name": u.name, "count": u.count, "cpu": r(u.cpu), "memory_gb": r(u.mem_gb)})).collect()
        };
        v["top"] = json!({ "cpu": list(t.cpu), "cpu_unknown": r(t.cpu_unknown), "memory": list(t.mem) });
    }
    print(&if as_text { text(&v) } else { ascii_json(&v) + "\n" });
    ExitCode::SUCCESS
}

fn stop() -> ExitCode {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
    if !sys::tray_running() {
        eprintln!("常駐は動いていない");
        return ExitCode::SUCCESS;
    }
    unsafe {
        let w = FindWindowW(sys::wide(sys::TRAY_CLASS).as_ptr(), std::ptr::null());
        if !w.is_null() {
            PostMessageW(w, WM_CLOSE, 0, 0);
        }
    }
    for _ in 0..100 {
        if !sys::tray_running() {
            eprintln!("常駐を止めた");
            return ExitCode::SUCCESS;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("常駐を止められなかった");
    ExitCode::FAILURE
}
