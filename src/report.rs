//! 記録と、その場の計測から、CLI の JSON を組み立てる。OS に触れない。
use crate::config::Config;
use crate::sampler::busiest;
use crate::stats::{round1, summarize, Point, Threshold};
use crate::store::{percent, percent_of, series, Sample};
use crate::sys::Drive;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

const HOUR: f64 = 3600.0;
const DAY: f64 = 86_400.0;
/// 期間のこの割合以上が測れていれば、足りているとみなす
const COMPLETE: f64 = 0.95;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Monitor {
    Running,
    /// プロセスはあるのに新しい記録が無い（始めた直後、スリープ明け、書き込みの失敗など）
    Stalled,
    Stopped,
}

impl Monitor {
    pub fn judge(process: bool, last_age: Option<f64>, interval: u32) -> Monitor {
        match (process, last_age) {
            (false, _) => Monitor::Stopped,
            (true, Some(age)) if age <= (interval as f64 * 3.0).max(15.0) => Monitor::Running,
            (true, _) => Monitor::Stalled,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Monitor::Running => "running",
            Monitor::Stalled => "stalled",
            Monitor::Stopped => "stopped",
        }
    }
}

pub struct Input<'a> {
    pub now: f64,
    pub time: String,
    pub config: &'a Config,
    pub config_error: Option<String>,
    pub monitor: Monitor,
    pub last_age: Option<f64>,
    /// 直近 1 時間（`day` のときは 24 時間）の記録
    pub samples: &'a [Sample],
    /// その場で測った値。Some なら「今」はこちらを使う
    pub live: Option<&'a Sample>,
    pub drives: &'a [Drive],
    pub day: bool,
}

fn graded(v: Option<f64>, th: Threshold) -> Value {
    v.map_or(Value::Null, |v| json!({ "value": round1(v), "level": th.level(v).as_str() }))
}

fn item(i: &Input, th: Threshold, f: impl Fn(&Sample) -> Option<f64>, err_key: &str) -> Map<String, Value> {
    let points: Vec<Point> = series(i.samples, &f);
    let window = |secs| summarize(&points, i.now, secs, th);
    let now = match i.live {
        Some(s) => f(s),
        None => window(60.0).map(|w| w.avg),
    };
    let mut m = Map::new();
    m.insert("status".into(), if now.is_some() { "ok" } else { "unavailable" }.into());
    if now.is_none() {
        let last = i.live.or(i.samples.last());
        let why = last.and_then(|s| s.err.get(err_key)).map_or("not measured", String::as_str);
        m.insert("error".into(), why.into());
    }
    m.insert("now".into(), graded(now, th));
    m.insert("avg_5m".into(), graded(window(300.0).map(|w| w.avg), th));
    let mut long = |secs: f64, name: &str| {
        let w = window(secs);
        m.insert(format!("avg_{name}"), graded(w.map(|w| w.avg), th));
        m.insert(format!("max_{name}"), graded(w.map(|w| w.max), th));
        m.insert(format!("high_ratio_{name}"), w.map(|w| (w.high_ratio * 1000.0).round() / 1000.0).into());
        m.insert(format!("measured_s_{name}"), w.map_or(0.0, |w| w.covered_s.round()).into());
    };
    long(HOUR, "1h");
    if i.day {
        long(DAY, "24h");
    }
    m
}

/// `total` のうち、`part` の分とそれ以外（%）。測り方の違いで全体を超えないようにそろえる。
fn split(
    i: &Input,
    total: impl Fn(&Sample) -> Option<f64>,
    part: impl Fn(&Sample) -> Option<f64>,
    err_key: &str,
) -> (Value, Value) {
    let th = Threshold { medium: 0.0, high: 0.0 };
    let points = series(i.samples, &part);
    // 比べる全体も、AI の分を測れた時間だけにする。内訳の無い古い記録に引きずられないため
    let all = series(i.samples, |s| part(s).and_then(|_| total(s)));
    let pair = |part: Option<f64>, all: Option<f64>| {
        let (part, all) = (round1(part?.min(all?)), round1(all?));
        Some((part, round1(all - part)))
    };
    let window = |secs| {
        let avg = |p: &[Point]| summarize(p, i.now, secs, th).map(|w| w.avg);
        pair(avg(&points), avg(&all))
    };
    let now = match i.live {
        Some(s) => pair(part(s), total(s)),
        None => window(60.0),
    };
    let (mut a, mut b) = (Map::new(), Map::new());
    let mut both = |key: String, v: Option<(f64, f64)>| {
        a.insert(key.clone(), v.map(|v| v.0).into());
        b.insert(key, v.map(|v| v.1).into());
    };
    both("now".into(), now);
    both("avg_5m".into(), window(300.0));
    let mut spans = vec![(HOUR, "1h")];
    if i.day {
        spans.push((DAY, "24h"));
    }
    for (secs, name) in spans {
        both(format!("avg_{name}"), window(secs));
        let covered = summarize(&points, i.now, secs, th).map_or(0.0, |w| w.covered_s.round());
        both(format!("measured_s_{name}"), Some((covered, covered)));
    }
    for m in [&mut a, &mut b] {
        m.insert("status".into(), if now.is_some() { "ok" } else { "unavailable" }.into());
        if now.is_none() {
            let last = i.live.or(i.samples.last());
            m.insert("error".into(), last.and_then(|s| s.err.get(err_key)).map_or("not measured", String::as_str).into());
        }
    }
    (a.into(), b.into())
}

/// 項目に、AI の分（`agent`）とその他の分（`other`）を足す。
fn add_split(
    m: &mut Map<String, Value>,
    i: &Input,
    total: impl Fn(&Sample) -> Option<f64>,
    part: impl Fn(&Sample) -> Option<f64>,
    err_key: &str,
) {
    let (agent, other) = split(i, total, part, err_key);
    m.insert("agent".into(), agent);
    m.insert("other".into(), other);
}

fn capacity(i: &Input, m: &mut Map<String, Value>, f: impl Fn(&Sample) -> Option<(f64, f64)>) {
    let cur = i.live.or(i.samples.last()).and_then(&f);
    m.insert("free_gb".into(), cur.map(|(u, t)| round1(t - u)).into());
    let free = series(i.samples, |s| f(s).map(|(u, t)| t - u));
    let th = Threshold { medium: 0.0, high: 0.0 };
    m.insert("min_free_gb_1h".into(), summarize(&free, i.now, HOUR, th).map(|w| round1(w.min)).into());
    m.insert("total_gb".into(), cur.map(|(_, t)| round1(t)).into());
}

pub fn build(i: &Input) -> Value {
    let c = i.config;
    let all: Vec<Point> = i.samples.iter().map(|s| Point { t: s.t, dt: s.dt, v: Some(0.0) }).collect();
    let covered = |secs| summarize(&all, i.now, secs, c.cpu).map_or(0.0, |w| w.covered_s);

    let mut history = Map::new();
    let mut spans = vec![(60.0, "1m"), (300.0, "5m"), (HOUR, "1h")];
    if i.day {
        spans.push((DAY, "24h"));
    }
    for (secs, name) in spans {
        let got: f64 = covered(secs);
        history.insert(format!("recorded_s_{name}"), got.round().into());
        // 期間の端は計測の間隔の分だけ欠けるので、その分は大目に見る
        let need = (secs * COMPLETE).min(secs - 2.0 * c.interval_s as f64).max(0.0);
        history.insert(format!("complete_{name}"), (got > 0.0 && got >= need).into());
    }

    let mut cpu = item(i, c.cpu, |s| s.cpu, "cpu");
    add_split(&mut cpu, i, |s| s.cpu, |s| s.agent.cpu, "agent");
    cpu.insert("unknown".into(), split(i, |s| s.cpu, |s| s.agent.cpu_unknown, "agent").0);
    let mut gpu = item(i, c.gpu, |s| s.gpu, "gpu");
    add_split(&mut gpu, i, |s| s.gpu, |s| s.agent.gpu, "gpu_agent");
    let mut gpu_mem = item(i, c.gpu_memory, |s| percent(s.gpu_mem), "gpu");
    capacity(i, &mut gpu_mem, |s| s.gpu_mem);
    add_split(&mut gpu_mem, i, |s| percent(s.gpu_mem), |s| percent_of(s.agent.gpu_mem, s.gpu_mem), "gpu_agent");
    gpu.insert("memory".into(), gpu_mem.into());
    let mut memory = item(i, c.memory, |s| percent(s.mem), "memory");
    capacity(i, &mut memory, |s| s.mem);
    add_split(&mut memory, i, |s| percent(s.mem), |s| percent_of(s.agent.mem, s.mem), "agent");

    // 途中で外したドライブも、記録があれば出す
    let mut names: BTreeSet<&str> = i.samples.iter().flat_map(|s| s.disks.keys().map(String::as_str)).collect();
    names.extend(i.drives.iter().map(|d| d.name.as_str()));
    let mut now_values = std::collections::BTreeMap::new();
    let mut drives = Vec::new();
    for name in names {
        let mut m = Map::new();
        m.insert("drive".into(), name.into());
        let known = i.drives.iter().find(|d| d.name == name);
        m.insert("connected".into(), known.is_some().into());
        m.insert("virtual".into(), known.map(|d| d.is_virtual).into());
        m.extend(item(i, c.disk, |s| s.disks.get(name).copied().flatten(), name));
        if known.is_some() {
            now_values.insert(name.to_string(), m["now"]["value"].as_f64());
        }
        drives.push(Value::Object(m));
    }

    let th = |t: Threshold| json!({ "medium": t.medium, "high": t.high });
    let mut out = json!({
        "schema": 1,
        "time": i.time,
        "now_source": if i.live.is_some() { "live" } else { "history" },
        "monitor": {
            "status": i.monitor.as_str(),
            "last_record_age_s": i.last_age.map(f64::round),
        },
        "history": history,
        "cpu": cpu,
        "gpu": gpu,
        "memory": memory,
        "disk": { "busiest": busiest(&now_values).map(|b| b.0), "drives": drives },
        "thresholds": {
            "cpu": th(c.cpu), "gpu": th(c.gpu), "gpu_memory": th(c.gpu_memory),
            "memory": th(c.memory), "disk": th(c.disk),
        },
    });
    if let Some(e) = &i.config_error {
        out["config_error"] = e.as_str().into();
    }
    out
}

/// 記号を含めて ASCII だけにする。受け取る側の文字コードの設定に左右されないため。
pub fn ascii_json(v: &Value) -> String {
    let s = serde_json::to_string_pretty(v).expect("JSON");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for u in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

/// 人が読む表
pub fn text(v: &Value) -> String {
    let ja = |l: &Value| match l.as_str() {
        Some("low") => "低",
        Some("medium") => "中",
        Some("high") => "高",
        _ => "－",
    };
    let cell = |g: &Value| match g["value"].as_f64() {
        Some(n) => format!("{n:5.1}% {}", ja(&g["level"])),
        None => "     － －".into(),
    };
    let monitor = match v["monitor"]["status"].as_str() {
        Some("running") => "動いている",
        Some("stalled") => "動いているが新しい記録が無い",
        _ => "止まっている（「今」はその場で 1 秒測った値）",
    };
    let mut s = format!("常駐: {monitor}\n");
    if v["history"]["complete_1h"] != true {
        let min = v["history"]["recorded_s_1h"].as_f64().unwrap_or(0.0) / 60.0;
        s += &format!("注意: 直近 1 時間の記録は {min:.0} 分ぶんだけ\n");
    }
    if let Some(e) = v["config_error"].as_str() {
        s += &format!("注意: 設定が読めないので初めの値を使っている（{e}）\n");
    }
    s += "\n            今         5分平均    1時間平均  1時間最大  高の割合\n";
    let mut row = |name: &str, m: &Value, extra: String| {
        let pad = " ".repeat(12usize.saturating_sub(name.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()));
        let ratio = m["high_ratio_1h"].as_f64().map_or("  － ".into(), |r| format!("{:4.0}%", r * 100.0));
        s += &format!(
            "{name}{pad}{}  {}  {}  {}  {ratio}{extra}\n",
            cell(&m["now"]),
            cell(&m["avg_5m"]),
            cell(&m["avg_1h"]),
            cell(&m["max_1h"])
        );
        if m["status"] == "unavailable" {
            s += &format!("            測れない: {}\n", m["error"].as_str().unwrap_or(""));
        }
        for (label, key) in [("  AI", "agent"), ("  その他", "other")] {
            let Some(p) = m.get(key) else { continue };
            let pad = " ".repeat(if key == "agent" { 8 } else { 4 });
            let cell = |v: &Value| v.as_f64().map_or("     －   ".into(), |n| format!("{n:5.1}%   "));
            s += &format!("{label}{pad}{}  {}  {}\n", cell(&p["now"]), cell(&p["avg_5m"]), cell(&p["avg_1h"]));
        }
    };
    let free = |m: &Value| match (m["free_gb"].as_f64(), m["total_gb"].as_f64()) {
        (Some(f), Some(t)) => format!("  空き {f:.1} / {t:.1} GB"),
        _ => String::new(),
    };
    row("CPU", &v["cpu"], String::new());
    row("GPU", &v["gpu"], String::new());
    row("GPUメモリ", &v["gpu"]["memory"], free(&v["gpu"]["memory"]));
    row("メモリ", &v["memory"], free(&v["memory"]));
    for d in v["disk"]["drives"].as_array().into_iter().flatten() {
        let mark = if d["virtual"] == true { "  （仮想ディスク）" } else { "" };
        row(&format!("ディスク{}", d["drive"].as_str().unwrap_or("")), d, mark.into());
    }
    if let Some(top) = v.get("top") {
        for (title, key) in [("CPU の上位", "cpu"), ("メモリの上位", "memory")] {
            s += &format!("\n{title}\n");
            for p in top[key].as_array().into_iter().flatten() {
                s += &format!(
                    "  {:5.1}%  {:6.1} GB  {} ×{}\n",
                    p["cpu"].as_f64().unwrap_or(0.0),
                    p["memory_gb"].as_f64().unwrap_or(0.0),
                    p["name"].as_str().unwrap_or(""),
                    p["count"]
                );
            }
        }
        s += &format!("\nどのプロセスか分からない CPU（すぐ終わった物など）: {:.1}%\n", top["cpu_unknown"].as_f64().unwrap_or(0.0));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::AgentLoad;
    const NOW: f64 = 1_000_000.0;

    fn sample(ago: f64, cpu: f64) -> Sample {
        Sample {
            t: NOW - ago,
            dt: 5.0,
            cpu: Some(cpu),
            gpu: None,
            gpu_mem: None,
            mem: Some((32.0, 128.0)),
            disks: [("C:".to_string(), Some(cpu)), ("D:".to_string(), Some(1.0))].into(),
            agent: AgentLoad { cpu: Some(cpu / 2.0), cpu_unknown: Some(3.0), mem: Some(8.0), gpu: None, gpu_mem: None },
            err: [("gpu".to_string(), "no driver".to_string())].into(),
        }
    }
    fn hour(cpu: impl Fn(f64) -> f64) -> Vec<Sample> {
        (0..720).rev().map(|n| sample(n as f64 * 5.0, cpu(n as f64 * 5.0))).collect()
    }
    fn drive(name: &str) -> Drive {
        Drive { number: Some(0), name: name.into(), is_virtual: false }
    }
    fn run(samples: &[Sample], monitor: Monitor, live: Option<&Sample>) -> Value {
        build(&Input {
            now: NOW,
            time: String::new(),
            config: &Config::default(),
            config_error: None,
            monitor,
            last_age: samples.last().map(|s| NOW - s.t),
            samples,
            live,
            drives: &[drive("C:"), drive("D:")],
            day: false,
        })
    }

    #[test]
    fn full_hour() {
        // 直近 1 分は 90%、それより前は 10%
        let v = run(&hour(|ago| if ago < 60.0 { 90.0 } else { 10.0 }), Monitor::Running, None);
        assert_eq!(v["now_source"], "history");
        assert_eq!(v["history"]["complete_1h"], true);
        assert_eq!(v["cpu"]["now"], json!({"value": 90.0, "level": "high"}));
        assert_eq!(v["cpu"]["avg_5m"], json!({"value": 26.0, "level": "low"}));
        assert_eq!(v["cpu"]["avg_1h"]["value"], 11.3);
        assert_eq!(v["cpu"]["max_1h"], json!({"value": 90.0, "level": "high"}));
        assert_eq!(v["cpu"]["high_ratio_1h"], 0.017);
        assert_eq!(v["memory"]["free_gb"], 96.0);
        assert_eq!(v["disk"]["busiest"], "C:");
        assert!(v["cpu"].get("avg_24h").is_none());
    }

    #[test]
    fn agent_part() {
        let mut s = hour(|ago| if ago < 60.0 { 90.0 } else { 10.0 });
        let v = run(&s, Monitor::Running, None);
        assert_eq!(v["cpu"]["agent"]["now"], 45.0);
        assert_eq!(v["cpu"]["agent"]["avg_5m"], 13.0);
        assert_eq!(v["cpu"]["agent"]["measured_s_1h"], 3600.0);
        assert_eq!(v["cpu"]["unknown"]["now"], 3.0);
        assert_eq!((&v["cpu"]["other"]["now"], &v["cpu"]["other"]["avg_5m"]), (&json!(45.0), &json!(13.0)));
        assert_eq!(v["memory"]["other"]["now"], 18.7); // 25 - 6.3
        assert_eq!(v["gpu"]["other"]["now"], Value::Null);
        assert_eq!(v["memory"]["agent"]["now"], 6.3); // 8 / 128 GB
        // 測れないのは 0 と違う
        assert_eq!(v["gpu"]["agent"]["now"], Value::Null);
        assert_eq!(v["gpu"]["agent"]["status"], "unavailable");
        assert!(v["disk"]["drives"][0].get("agent").is_none());
        // 全体を超えない
        for x in &mut s {
            x.agent.cpu = Some(95.0);
        }
        assert_eq!(run(&s, Monitor::Running, None)["cpu"]["agent"]["now"], 90.0);
        assert_eq!(run(&s, Monitor::Stopped, Some(&sample(0.0, 70.0)))["cpu"]["agent"]["now"], 35.0);
        // 内訳の無い古い記録（10%）は、AI の平均を下げない
        let mut s = hour(|ago| if ago < 300.0 { 90.0 } else { 10.0 });
        for x in s.iter_mut().filter(|x| x.t <= NOW - 300.0) {
            x.agent = AgentLoad::default();
        }
        let v = run(&s, Monitor::Running, None);
        assert_eq!(v["cpu"]["agent"]["avg_1h"], 45.0);
        assert_eq!(v["cpu"]["agent"]["measured_s_1h"], 300.0);
        assert_eq!(v["cpu"]["other"]["avg_1h"], 45.0);
    }

    #[test]
    fn unmeasurable_item_is_distinct_from_zero() {
        let v = run(&hour(|_| 0.0), Monitor::Running, None);
        assert_eq!(v["gpu"]["status"], "unavailable");
        assert_eq!(v["gpu"]["error"], "no driver");
        assert_eq!(v["gpu"]["now"], Value::Null);
        assert_eq!(v["gpu"]["memory"]["free_gb"], Value::Null);
        assert_eq!(v["gpu"]["measured_s_1h"], 0.0);
        assert_eq!(v["cpu"]["status"], "ok");
        assert_eq!(v["cpu"]["now"]["value"], 0.0);
    }

    #[test]
    fn short_history_is_marked() {
        let v = run(&[sample(5.0, 50.0), sample(0.0, 50.0)], Monitor::Running, None);
        assert_eq!(v["history"]["recorded_s_1h"], 10.0);
        assert_eq!(v["history"]["complete_1h"], false);
        assert_eq!(v["cpu"]["avg_1h"]["value"], 50.0);
    }

    #[test]
    fn stopped_uses_live_value_and_keeps_old_history() {
        let live = sample(0.0, 70.0);
        let v = run(&[sample(1800.0, 20.0)], Monitor::Stopped, Some(&live));
        assert_eq!(v["monitor"]["status"], "stopped");
        assert_eq!(v["now_source"], "live");
        assert_eq!(v["cpu"]["now"]["value"], 70.0);
        assert_eq!(v["cpu"]["avg_5m"], Value::Null);
        assert_eq!(v["cpu"]["avg_1h"]["value"], 20.0);
        // 記録がまったく無くても、その場の値は返る
        let v = run(&[], Monitor::Stopped, Some(&live));
        assert_eq!(v["cpu"]["now"]["value"], 70.0);
        assert_eq!(v["cpu"]["max_1h"], Value::Null);
        assert_eq!(v["history"]["recorded_s_1h"], 0.0);
    }

    #[test]
    fn removed_drive_is_not_busiest() {
        let mut s = hour(|_| 5.0);
        for x in &mut s {
            x.disks.insert("X:".into(), Some(99.0));
        }
        let v = run(&s, Monitor::Running, None);
        assert_eq!(v["disk"]["busiest"], "C:");
        let x = v["disk"]["drives"].as_array().unwrap().iter().find(|d| d["drive"] == "X:").unwrap();
        assert_eq!(x["connected"], false);
    }

    #[test]
    fn monitor_states() {
        assert_eq!(Monitor::judge(false, Some(1.0), 5), Monitor::Stopped);
        assert_eq!(Monitor::judge(true, Some(6.0), 5), Monitor::Running);
        assert_eq!(Monitor::judge(true, Some(100.0), 5), Monitor::Stalled);
        assert_eq!(Monitor::judge(true, None, 5), Monitor::Stalled);
    }

    #[test]
    fn json_is_ascii() {
        let s = ascii_json(&json!({"a": "設定😀"}));
        assert!(s.is_ascii());
        assert_eq!(serde_json::from_str::<Value>(&s).unwrap()["a"], "設定😀");
    }
}
