//! 設定（~/.pc-load/config.toml）。常駐と CLI の両方がここを通して同じ境目を使う。
use crate::agent::Marks;
use crate::stats::Threshold;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const DEFAULT_TOML: &str = include_str!("../config.default.toml");

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// 測る間隔（秒）
    pub interval_s: u32,
    pub agent: Marks,
    pub cpu: Threshold,
    pub gpu: Threshold,
    pub gpu_memory: Threshold,
    pub memory: Threshold,
    pub disk: Threshold,
}

impl Default for Config {
    fn default() -> Self {
        let t = |medium, high| Threshold { medium, high };
        Config {
            interval_s: 5,
            agent: Marks::default(),
            cpu: t(50.0, 85.0),
            gpu: t(50.0, 85.0),
            gpu_memory: t(60.0, 85.0),
            memory: t(60.0, 85.0),
            disk: t(40.0, 80.0),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let c: Config = toml::from_str(text).map_err(|e| e.message().to_string())?;
        if !(1..=60).contains(&c.interval_s) {
            return Err("interval_s must be 1..60".into());
        }
        // 空の名前は、Windows が隠して持つ "=C:=…" の行に当たってしまう
        if c.agent.processes.iter().chain(&c.agent.env).any(|n| n.is_empty() || n.contains('=')) {
            return Err("agent: names must not be empty or contain '='".into());
        }
        for (name, t) in [
            ("cpu", c.cpu),
            ("gpu", c.gpu),
            ("gpu_memory", c.gpu_memory),
            ("memory", c.memory),
            ("disk", c.disk),
        ] {
            if !(0.0 <= t.medium && t.medium <= t.high && t.high <= 100.0) {
                return Err(format!("{name}: need 0 <= medium <= high <= 100"));
            }
        }
        Ok(c)
    }

    /// 読めないときは初めの値で続け、理由を返す。ファイルが無いのは誤りではない。
    pub fn load(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(s) => match Config::parse(s.trim_start_matches('\u{feff}')) {
                Ok(c) => (c, None),
                Err(e) => (Config::default(), Some(e)),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(format!("cannot read config: {:?}", e.kind()))),
        }
    }
}

/// 設定と記録の置き場所。AppData は、パッケージ版のアプリ（Claude のデスクトップ版など）の
/// 中から書くとそのアプリだけの写しになるので使わない。
pub fn home() -> PathBuf {
    if let Some(p) = std::env::var_os("PC_LOAD_HOME").filter(|p| !p.is_empty()) {
        return p.into();
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".pc-load")
}

pub fn config_path() -> PathBuf {
    home().join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_matches_builtin_defaults() {
        assert_eq!(Config::parse(DEFAULT_TOML).unwrap(), Config::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c = Config::parse("[cpu]\nmedium = 30\nhigh = 60\n").unwrap();
        assert_eq!(c.cpu, Threshold { medium: 30.0, high: 60.0 });
        assert_eq!(c.disk, Config::default().disk);
        assert_eq!(c.agent, Config::default().agent);
        let c = Config::parse("[agent]\nprocesses = [\"codex.exe\"]\nenv = []\n").unwrap();
        assert_eq!((c.agent.processes, c.agent.env), (vec!["codex.exe".to_string()], vec![]));
    }

    #[test]
    fn rejects_bad_values() {
        assert!(Config::parse("[cpu]\nmedium = 90\nhigh = 60").is_err());
        assert!(Config::parse("interval_s = 0").is_err());
        assert!(Config::parse("interval = 5").is_err());
        assert!(Config::parse("[cpu").is_err());
        assert!(Config::parse("[agent]\nenv = [\"\"]").is_err());
    }
}
