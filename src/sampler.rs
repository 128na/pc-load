//! 累計値の差から、前回の呼び出しからの平均を出す。
use crate::agent::{Marks, Share, Tracker};
use crate::gpu_procs::GpuProcs;
use crate::nvml::Nvml;
use crate::procs;
use crate::store::{AgentLoad, Sample};
use crate::sys::{self, Drive};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

/// ドライブの構成と、使えなかった GPU の計測を見直す間隔（秒）
const RESCAN_S: f64 = 60.0;

pub struct Sampler {
    at: Instant,
    cpu: Option<(u64, u64)>,
    disks: HashMap<u32, (i64, i64)>,
    pub drives: Vec<Drive>,
    nvml: Result<Nvml, String>,
    tracker: Tracker,
    gpu_procs: Result<GpuProcs, String>,
    scanned: Instant,
}

/// 累計の差から忙しかった割合（%）を出す。
fn busy(idle: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| (100.0 * (1.0 - idle / total)).clamp(0.0, 100.0))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

impl Sampler {
    pub fn new(marks: &Marks) -> Sampler {
        let drives = sys::drives();
        let mut tracker = Tracker::new(marks.clone());
        let nvml = Nvml::open();
        let gpu_procs = GpuProcs::open();
        // 時間のかかる準備を済ませてから、区間の始まりをそろえて取る
        let disks = disk_times(&drives);
        let at = Instant::now();
        let cpu = sys::cpu_times();
        advance(&mut tracker, 0, 0);
        Sampler { at, cpu, disks, drives, nvml, tracker, gpu_procs, scanned: Instant::now() }
    }

    /// AI の作業とみなす目印を変える。次の計測から効く。
    pub fn set_marks(&mut self, marks: &Marks) {
        if self.tracker.marks() != marks {
            self.tracker.set_marks(marks.clone());
        }
    }

    /// 前回からの区間を 1 つの計測にする。`max_gap` 秒より空いたとき（スリープなど）は、
    /// 平均に意味が無いので捨てて測り直す。
    pub fn sample(&mut self, max_gap: f64) -> Option<Sample> {
        let dt = self.at.elapsed().as_secs_f64();
        self.at = Instant::now();
        let cpu = sys::cpu_times();
        let (busy_time, all_time) = self.cpu.zip(cpu).map_or((0, 0), |(a, b)| {
            let all = b.1.saturating_sub(a.1);
            (all.saturating_sub(b.0.saturating_sub(a.0)), all)
        });
        let share = advance(&mut self.tracker, busy_time, all_time);
        let disks = disk_times(&self.drives);
        let (cpu0, disks0) = (std::mem::replace(&mut self.cpu, cpu), std::mem::replace(&mut self.disks, disks));

        let mut s = Sample { t: round2(sys::now()), dt: round2(dt), ..Default::default() };
        s.cpu = cpu0.zip(cpu).and_then(|(a, b)| {
            busy(b.0.saturating_sub(a.0) as f64, b.1.saturating_sub(a.1) as f64)
        });
        if s.cpu.is_none() {
            s.err.insert("cpu".into(), "GetSystemTimes failed".into());
        }
        s.mem = sys::memory().map(|m| (round2(m.0), round2(m.1)));
        if s.mem.is_none() {
            s.err.insert("memory".into(), "GlobalMemoryStatusEx failed".into());
        }
        for d in &self.drives {
            let ends = d.number.and_then(|n| Some((*disks0.get(&n)?, *self.disks.get(&n)?)));
            let v = ends.and_then(|(a, b)| busy((b.0 - a.0) as f64, (b.1 - a.1) as f64));
            if v.is_none() {
                s.err.insert(d.name.clone(), "disk performance data not available".into());
            }
            s.disks.insert(d.name.clone(), v.map(round2));
        }
        let gpu = self.nvml.as_ref().map_err(Clone::clone).and_then(|n| Ok((n.utilization()?, n.memory()?)));
        match gpu {
            Ok((util, mem)) => {
                s.gpu = Some(util);
                s.gpu_mem = Some((round2(mem.0), round2(mem.1)));
            }
            Err(e) => {
                s.err.insert("gpu".into(), e);
            }
        }
        s.cpu = s.cpu.map(round2);
        s.agent = AgentLoad {
            cpu: share.map(|x| round2(x.cpu)),
            cpu_unknown: share.map(|x| round2(x.cpu_unknown)),
            mem: self.tracker.memory().map(round2),
            ..Default::default()
        };
        if share.is_none() {
            s.err.insert("agent".into(), "process list not available".into());
        }
        let agents = self.tracker.agents();
        let gpu_procs = self.gpu_procs.as_ref().map_err(Clone::clone).and_then(|g| {
            // 一覧が無い回も、次の回の差のために読んでおく
            let v = g.sample(|pid| agents.as_ref().is_some_and(|a| a.contains(&pid)))?;
            agents.as_ref().map(|_| v).ok_or("process list not available".into())
        });
        match gpu_procs {
            Ok((util, mem)) => (s.agent.gpu, s.agent.gpu_mem) = (Some(round2(util)), Some(round2(mem))),
            Err(e) => {
                s.err.insert("gpu_agent".into(), e);
            }
        }

        if self.scanned.elapsed().as_secs_f64() > RESCAN_S {
            self.scanned = Instant::now();
            if s.gpu.is_none() {
                self.nvml = Err(String::new()); // 開き直す前に閉じる
                self.nvml = Nvml::open();
            }
            // ドライバーが入れ直されると GPU の番号が変わる
            if !self.gpu_procs.as_ref().is_ok_and(|g| g.is_current()) || s.agent.gpu.is_none() {
                self.gpu_procs = GpuProcs::open();
            }
            let drives = sys::drives();
            if drives != self.drives {
                self.disks = disk_times(&drives);
                self.drives = drives;
            }
        }
        (dt > 0.0 && dt <= max_gap).then_some(s)
    }
}

/// プロセスの一覧を 1 つ進める。環境は、自分と同じセッションの物だけ見る。
/// サービスの物は AI の分ではなく、開こうとするとウイルス対策に疑われる物もある。
fn advance(tracker: &mut Tracker, busy: u64, total: u64) -> Option<Share> {
    let now = procs::snapshot();
    let session = now.get(&std::process::id()).map(|p| p.session);
    let names = tracker.marks().env.clone();
    tracker.advance(now, busy, total, |pid, p| {
        if Some(p.session) == session {
            procs::has_env(pid, &names)
        } else {
            Some(false)
        }
    })
}

fn disk_times(drives: &[Drive]) -> HashMap<u32, (i64, i64)> {
    drives.iter().filter_map(|d| d.number).filter_map(|n| Some((n, sys::disk_times(n)?))).collect()
}

/// 一番忙しいドライブ
pub fn busiest(disks: &BTreeMap<String, Option<f64>>) -> Option<(&str, f64)> {
    disks.iter().filter_map(|(k, v)| Some((k.as_str(), (*v)?))).max_by(|a, b| a.1.total_cmp(&b.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_ratio() {
        assert_eq!(busy(25.0, 100.0), Some(75.0));
        assert_eq!(busy(101.0, 100.0), Some(0.0)); // 時計のずれで負にならない
        assert_eq!(busy(0.0, 0.0), None);
    }

    #[test]
    fn busiest_ignores_unmeasured() {
        let d = [("C:", Some(10.0)), ("D:", None), ("E:", Some(30.0))];
        let d = d.map(|(k, v)| (k.to_string(), v)).into();
        assert_eq!(busiest(&d), Some(("E:", 30.0)));
        assert_eq!(busiest(&BTreeMap::new()), None);
    }
}
