//! 段階の判定と、期間ごとの集計。OS に触れない。
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    pub medium: f64,
    pub high: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Low,
    Medium,
    High,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
        }
    }
    pub fn ja(self) -> &'static str {
        match self {
            Level::Low => "低",
            Level::Medium => "中",
            Level::High => "高",
        }
    }
}

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

impl Threshold {
    /// 表示と段階が食い違わないよう、出力と同じ小数 1 桁に丸めてから比べる。
    pub fn level(&self, v: f64) -> Level {
        let v = round1(v);
        if v >= self.high {
            Level::High
        } else if v >= self.medium {
            Level::Medium
        } else {
            Level::Low
        }
    }
}

/// `t` で終わる `dt` 秒間の平均値。測れなかった区間は None。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub t: f64,
    pub dt: f64,
    pub v: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub avg: f64,
    pub max: f64,
    pub min: f64,
    /// 測れた時間のうち「高」だった割合（0〜1）
    pub high_ratio: f64,
    /// 測れた時間（秒）
    pub covered_s: f64,
}

/// `now` までの `secs` 秒間を、測れた時間の長さで重みを付けて集計する。
/// 記録の欠けは 0 とみなさず除く。1 つも無ければ None。
pub fn summarize(points: &[Point], now: f64, secs: f64, th: Threshold) -> Option<Summary> {
    let start = now - secs;
    let (mut w_sum, mut sum, mut high) = (0.0, 0.0, 0.0);
    let (mut max, mut min) = (f64::MIN, f64::MAX);
    for p in points {
        let Some(v) = p.v else { continue };
        let w = p.t.min(now) - (p.t - p.dt).max(start);
        if w <= 0.0 {
            continue;
        }
        w_sum += w;
        sum += v * w;
        max = max.max(v);
        min = min.min(v);
        if th.level(v) == Level::High {
            high += w;
        }
    }
    (w_sum > 0.0).then(|| Summary {
        avg: sum / w_sum,
        max,
        min,
        high_ratio: high / w_sum,
        covered_s: w_sum.min(secs),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const TH: Threshold = Threshold { medium: 50.0, high: 80.0 };
    fn p(t: f64, v: f64) -> Point {
        Point { t, dt: 5.0, v: Some(v) }
    }

    #[test]
    fn level_boundaries() {
        assert_eq!(TH.level(49.9), Level::Low);
        assert_eq!(TH.level(50.0), Level::Medium);
        assert_eq!(TH.level(79.94), Level::Medium);
        assert_eq!(TH.level(79.96), Level::High); // 出力は 80.0
        assert_eq!(TH.level(100.0), Level::High);
    }

    #[test]
    fn average_max_and_high_ratio() {
        let s = summarize(&[p(5.0, 20.0), p(10.0, 40.0), p(15.0, 90.0), p(20.0, 80.0)], 20.0, 20.0, TH).unwrap();
        assert_eq!((s.avg, s.max, s.min), (57.5, 90.0, 20.0));
        assert_eq!(s.high_ratio, 0.5);
        assert_eq!(s.covered_s, 20.0);
    }

    #[test]
    fn weights_by_duration() {
        let a = Point { t: 10.0, dt: 10.0, v: Some(100.0) };
        let b = Point { t: 40.0, dt: 30.0, v: Some(0.0) };
        let s = summarize(&[a, b], 40.0, 40.0, TH).unwrap();
        assert_eq!((s.avg, s.high_ratio), (25.0, 0.25));
    }

    #[test]
    fn clips_at_window_edges() {
        // 窓は 7〜12。最初の点は 3 秒、次の点は 2 秒だけ重なる
        let s = summarize(&[p(5.0, 999.0), p(10.0, 10.0), p(15.0, 60.0)], 12.0, 5.0, TH).unwrap();
        assert_eq!(s.avg, (10.0 * 3.0 + 60.0 * 2.0) / 5.0);
        assert_eq!(s.max, 60.0);
    }

    #[test]
    fn gaps_and_unmeasured_are_not_zero() {
        let none = Point { t: 10.0, dt: 5.0, v: None };
        let s = summarize(&[p(5.0, 80.0), none, p(3600.0, 80.0)], 3600.0, 3600.0, TH).unwrap();
        assert_eq!(s.avg, 80.0);
        assert_eq!(s.high_ratio, 1.0);
        assert_eq!(s.covered_s, 10.0);
    }

    #[test]
    fn nothing_measured_is_none() {
        assert_eq!(summarize(&[], 100.0, 60.0, TH), None);
        assert_eq!(summarize(&[p(30.0, 5.0)], 100.0, 60.0, TH), None);
        assert_eq!(summarize(&[Point { t: 90.0, dt: 5.0, v: None }], 100.0, 60.0, TH), None);
    }
}
