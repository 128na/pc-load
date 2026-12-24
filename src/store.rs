//! 記録。1 計測 = JSON 1 行を UTC の日ごとのファイルに追記し、前日分まで残す（常に 24 時間分以上ある）。
use crate::stats::Point;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 負荷のうち AI の分。どれも、その計測で測れなかったときは None。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentLoad {
    pub cpu: Option<f64>,
    /// 使われた CPU のうち、どのプロセスの物か分からない分（%）
    pub cpu_unknown: Option<f64>,
    /// GiB
    pub mem: Option<f64>,
    /// 区間の平均。全体の `gpu` は瞬間の値なので、1 回ごとに比べると超えることがある
    pub gpu: Option<f64>,
    /// GiB
    pub gpu_mem: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// 計測の終わり（UNIX 秒）
    pub t: f64,
    /// 計測した区間の長さ（秒）
    pub dt: f64,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    /// 使用量と全体（GiB）
    pub gpu_mem: Option<(f64, f64)>,
    pub mem: Option<(f64, f64)>,
    /// ドライブの名前（"C:" など）→ 使用中の時間の割合（%）
    pub disks: BTreeMap<String, Option<f64>>,
    /// 無いのは、内訳を測る前の版の記録
    #[serde(default)]
    pub agent: AgentLoad,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub err: BTreeMap<String, String>,
}

pub fn percent(used_total: Option<(f64, f64)>) -> Option<f64> {
    used_total.filter(|x| x.1 > 0.0).map(|(u, t)| u / t * 100.0)
}

/// 全体に対する、AI の分の量の割合（%）
pub fn percent_of(part: Option<f64>, used_total: Option<(f64, f64)>) -> Option<f64> {
    percent(part.zip(used_total).map(|(p, (_, total))| (p, total)))
}

pub fn series(samples: &[Sample], f: impl Fn(&Sample) -> Option<f64>) -> Vec<Point> {
    samples.iter().map(|s| Point { t: s.t, dt: s.dt, v: f(s) }).collect()
}

/// UNIX 日数 → (年, 月, 日)
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

fn day_of(t: f64) -> i64 {
    (t / 86_400.0).floor() as i64
}

fn file_name(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("samples-{y:04}{m:02}{d:02}.jsonl")
}

fn dir(home: &Path) -> PathBuf {
    home.join("history")
}

pub fn append(home: &Path, s: &Sample) -> std::io::Result<()> {
    let dir = dir(home);
    let path = dir.join(file_name(day_of(s.t)));
    if !path.exists() {
        std::fs::create_dir_all(&dir)?;
        prune(&dir, day_of(s.t));
    }
    let mut line = serde_json::to_string(s)?;
    line.push('\n');
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
}

/// 前日より古い記録を消す。自分が作った名前の形の物だけを対象にする。
fn prune(dir: &Path, today: i64) {
    let oldest = file_name(today - 1);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name.len() == oldest.len()
            && name.starts_with("samples-")
            && name.ends_with(".jsonl")
            && name[8..16].bytes().all(|b| b.is_ascii_digit());
        if ours && name < oldest {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 直近 `secs` 秒にかかる記録を古い順に返す。書きかけや壊れた行、未来の時刻は飛ばす。
pub fn read(home: &Path, now: f64, secs: f64) -> Vec<Sample> {
    let mut out = Vec::new();
    for day in day_of(now - secs)..=day_of(now) {
        let Ok(text) = std::fs::read(dir(home).join(file_name(day))) else { continue };
        for line in text.split(|b| *b == b'\n') {
            if let Ok(s) = serde_json::from_slice::<Sample>(line) {
                if s.t > now - secs && s.t <= now + 1.0 {
                    out.push(s);
                }
            }
        }
    }
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("pc-load-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }
    fn at(t: f64) -> Sample {
        Sample { t, dt: 5.0, cpu: Some(1.0), ..Default::default() }
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_782), (2024, 2, 29));
        assert_eq!(civil(20_810), (2026, 12, 23));
    }

    #[test]
    fn reads_records_without_agent() {
        let old = r#"{"t":1.0,"dt":5.0,"cpu":3.0,"gpu":null,"gpu_mem":null,"mem":[1.0,2.0],"disks":{}}"#;
        assert_eq!(serde_json::from_str::<Sample>(old).unwrap().agent, AgentLoad::default());
    }

    #[test]
    fn reads_across_midnight_and_skips_broken_lines() {
        let h = temp("read");
        let midnight = 20_810.0 * 86_400.0;
        for t in [midnight - 4000.0, midnight - 10.0, midnight + 10.0, midnight + 500.0] {
            append(&h, &at(t)).unwrap();
        }
        let f = dir(&h).join("samples-20261223.jsonl");
        let mut text = std::fs::read_to_string(&f).unwrap();
        text.push_str("{\"t\":17979");
        std::fs::write(&f, text).unwrap();
        let got: Vec<f64> = read(&h, midnight + 20.0, 3600.0).iter().map(|s| s.t - midnight).collect();
        assert_eq!(got, [-10.0, 10.0]);
        std::fs::remove_dir_all(h).unwrap();
    }

    #[test]
    fn keeps_yesterday_and_foreign_files() {
        let h = temp("prune");
        std::fs::create_dir_all(dir(&h)).unwrap();
        std::fs::write(dir(&h).join("samples-memo.txt"), "x").unwrap();
        for day in [20_808.0, 20_809.0, 20_810.0] {
            append(&h, &at(day * 86_400.0 + 1.0)).unwrap();
        }
        let mut names: Vec<_> =
            std::fs::read_dir(dir(&h)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["samples-20261222.jsonl", "samples-20261223.jsonl", "samples-memo.txt"]);
        std::fs::remove_dir_all(h).unwrap();
    }
}
