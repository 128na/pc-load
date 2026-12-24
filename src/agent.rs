//! AI の作業（Claude Code など）が起動したプロセスの見分けと、その分の負荷。OS に触れない。
use crate::procs::Proc;
use crate::sys::GIB;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

/// AI の作業とみなす目印。どれか 1 つに当たれば、そのプロセスと子孫を AI の分とする。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Marks {
    /// 起動元の実行ファイル名
    pub processes: Vec<String>,
    /// 起動元が付け、子に引き継がれる環境変数の名前。間の親が先に終わったプロセスを拾う
    pub env: Vec<String>,
}

impl Default for Marks {
    fn default() -> Self {
        Marks { processes: vec!["claude.exe".into()], env: vec!["CLAUDECODE".into()] }
    }
}

type Procs = HashMap<u32, Proc>;

/// 2 回の写しの間の負荷。CPU は PC 全体に対する割合（%）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Share {
    pub cpu: f64,
    /// 使われた CPU のうち、どのプロセスの物か分からない分。測る間に終わったプロセスなど
    pub cpu_unknown: f64,
}

pub struct Tracker {
    marks: Marks,
    /// 前回の写し。親が終わった直後の子を、親の判定につなぐのにも使う
    prev: Procs,
    /// (番号, 始まった時刻) → AI の分か。1 度決めたら、親が先に終わっても変えない
    known: HashMap<(u32, i64), bool>,
}

impl Tracker {
    pub fn new(marks: Marks) -> Tracker {
        Tracker { marks, prev: HashMap::new(), known: HashMap::new() }
    }

    pub fn marks(&self) -> &Marks {
        &self.marks
    }

    /// 目印を変える。判定だけをやり直し、写しは残す（次の回も区間の差が取れるように）。
    pub fn set_marks(&mut self, marks: Marks) {
        self.marks = marks;
        self.known.clear();
    }

    /// 最後の写しで AI の分だったプロセス。写しが取れていなければ None。
    pub fn agents(&self) -> Option<HashSet<u32>> {
        let is_agent = |(pid, p): &(&u32, &Proc)| self.known.get(&(**pid, p.created)) == Some(&true);
        (!self.prev.is_empty()).then(|| self.prev.iter().filter(is_agent).map(|(pid, _)| *pid).collect())
    }

    /// AI の分のメモリ（GiB）。ほかと共有していない分だけなので、足しても重ならない。
    pub fn memory(&self) -> Option<f64> {
        Some(self.agents()?.iter().map(|pid| self.prev[pid].private).sum::<u64>() as f64 / GIB)
    }

    /// 新しい写しに進み、前回からの CPU の内訳を返す。写しのどちらかが取れていなければ None。
    /// `busy`・`total` は同じ区間の、使われた時間と全コア分の時間（100 ns）。
    /// `has_env` は、そのプロセスの環境に目印があるか。None は、まだ読めない（次の回に見直す）。
    pub fn advance(&mut self, now: Procs, busy: u64, total: u64, has_env: impl Fn(u32, &Proc) -> Option<bool>) -> Option<Share> {
        self.classify(&now, has_env);
        let (mut agent, mut found) = (0, 0);
        for (pid, p) in &now {
            // 途中で始まったプロセスは 0 から数える
            let before = self.prev.get(pid).filter(|q| q.created == p.created).map_or(0, |q| q.cpu);
            let used = p.cpu.saturating_sub(before);
            found += used;
            if self.known.get(&(*pid, p.created)) == Some(&true) {
                agent += used;
            }
        }
        let measured = !self.prev.is_empty() && !now.is_empty() && total > 0;
        self.prev = now;
        let percent = |x: u64| x as f64 / total as f64 * 100.0;
        measured.then(|| Share { cpu: percent(agent.min(busy)), cpu_unknown: percent(busy.saturating_sub(found)) })
    }

    fn classify(&mut self, now: &Procs, has_env: impl Fn(u32, &Proc) -> Option<bool>) {
        // 親は子より先に始まっているので、古い順に見れば親の判定が先に決まる
        let mut new: Vec<(u32, &Proc)> =
            now.iter().map(|(pid, p)| (*pid, p)).filter(|(pid, p)| !self.known.contains_key(&(*pid, p.created))).collect();
        new.sort_by_key(|(_, p)| p.created);
        for (pid, p) in new {
            let named = self.marks.processes.iter().any(|m| m.eq_ignore_ascii_case(&p.name));
            // 親の番号が使い回されていたら、子より後に始まっている
            let parent = [now, &self.prev]
                .iter()
                .find_map(|m| m.get(&p.parent).filter(|q| q.created <= p.created))
                .is_some_and(|q| self.known.get(&(p.parent, q.created)) == Some(&true));
            let verdict = if named || parent { Some(true) } else { has_env(pid, p) };
            if let Some(v) = verdict {
                self.known.insert((pid, p.created), v);
            }
        }
        self.known.retain(|(pid, created), _| now.get(pid).is_some_and(|p| p.created == *created));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, parent: u32, created: i64, cpu: u64) -> Proc {
        Proc { name: name.into(), parent, created, cpu, private: 1 << 30, ..Default::default() }
    }
    fn no_env(_: u32, _: &Proc) -> Option<bool> {
        Some(false)
    }
    impl Tracker {
        fn is_agent(&self, pid: u32) -> bool {
            self.agents().unwrap().contains(&pid)
        }
    }
    fn tracker() -> Tracker {
        Tracker::new(Marks::default())
    }

    #[test]
    fn descendants_share_cpu_and_memory() {
        let mut t = tracker();
        let at = |cpu| {
            [
                (10, p("explorer.exe", 1, 1, cpu)),
                (20, p("Claude.exe", 10, 2, cpu)),
                (30, p("bash.exe", 20, 3, cpu * 2)),
                (40, p("python.exe", 30, 4, cpu * 3)),
                (50, p("chrome.exe", 10, 5, cpu * 4)),
            ]
            .into()
        };
        assert_eq!(t.advance(at(0), 0, 100, no_env), None); // 1 回目は差が無い
        assert_eq!(t.advance(at(5), 70, 100, no_env), Some(Share { cpu: 30.0, cpu_unknown: 15.0 }));
        assert_eq!(t.memory(), Some(3.0));
        assert_eq!([10, 20, 30, 40, 50, 99].map(|x| t.is_agent(x)), [false, true, true, true, false, false]);
    }

    #[test]
    fn verdict_survives_the_parents_death() {
        let mut t = tracker();
        t.advance([(20, p("claude.exe", 1, 2, 0)), (30, p("bash.exe", 20, 3, 0))].into(), 0, 100, no_env);
        // 30 は終わり、その子 40 が初めて見えた
        t.advance([(40, p("python.exe", 30, 4, 0))].into(), 0, 100, no_env);
        assert!(t.is_agent(40));
        t.advance([(40, p("python.exe", 30, 4, 9))].into(), 9, 100, no_env);
        assert!(t.is_agent(40));
    }

    #[test]
    fn env_finds_orphans_and_is_retried_until_readable() {
        let mut t = tracker();
        let now = || Procs::from([(40, p("blender.exe", 30, 4, 0)), (41, p("child.exe", 40, 5, 0)), (50, p("game.exe", 31, 6, 0))]);
        t.advance(now(), 0, 100, |pid, _| if pid == 50 { Some(false) } else { None });
        assert!(!t.is_agent(40) && !t.is_agent(41));
        t.advance(now(), 0, 100, |pid, _| Some(pid == 40 || pid == 50));
        assert!(t.is_agent(40) && t.is_agent(41));
        assert!(!t.is_agent(50)); // 読めた物は見直さない
    }

    #[test]
    fn reused_pids_do_not_inherit() {
        let mut t = tracker();
        // 50 の親だった 20 は終わり、番号を claude が使い回した
        t.advance([(20, p("claude.exe", 1, 9, 0)), (50, p("game.exe", 20, 3, 0))].into(), 0, 100, no_env);
        assert!(t.is_agent(20) && !t.is_agent(50));
        // 1 回目に環境を読めず、claude の判定が先に決まっていても同じ
        let mut t = tracker();
        for env in [None, Some(false)] {
            t.advance([(20, p("claude.exe", 1, 9, 0)), (50, p("game.exe", 20, 3, 0))].into(), 0, 100, |_, _| env);
        }
        assert!(!t.is_agent(50));
        // claude の番号を別のプロセスが使い回した
        t.advance([(20, p("notepad.exe", 1, 12, 7))].into(), 7, 100, no_env);
        assert!(!t.is_agent(20));
    }

    #[test]
    fn changing_marks_keeps_the_interval() {
        let mut t = tracker();
        let at = |cpu| Procs::from([(20, p("claude.exe", 1, 2, cpu)), (30, p("codex.exe", 1, 3, cpu * 2))]);
        t.advance(at(0), 0, 100, no_env);
        t.set_marks(Marks { processes: vec!["codex.exe".into()], env: vec![] });
        assert_eq!(t.advance(at(10), 30, 100, no_env), Some(Share { cpu: 20.0, cpu_unknown: 0.0 }));
        assert!(!t.is_agent(20) && t.is_agent(30));
    }

    #[test]
    fn failed_snapshot_is_not_zero() {
        let mut t = tracker();
        let now = || Procs::from([(20, p("claude.exe", 1, 2, 1000))]);
        t.advance(now(), 0, 100, no_env);
        assert_eq!(t.advance(Procs::new(), 50, 100, no_env), None);
        assert_eq!((t.memory(), t.agents()), (None, None));
        assert_eq!(t.advance(now(), 50, 100, no_env), None); // 累計を区間の値と取り違えない
        assert_eq!(t.advance(now(), 50, 100, no_env), Some(Share { cpu: 0.0, cpu_unknown: 50.0 }));
    }
}
