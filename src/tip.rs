//! アイコンに触れたときに出る文。OS に触れない。
use crate::stats::Threshold;

/// 通知領域のツールチップに入る長さ（UTF-16。終わりの 0 を除く）
pub const MAX: usize = 127;

/// 1 行分。`agent` の外側の None は、内訳を分けない項目。
pub struct Row<'a> {
    pub name: &'a str,
    pub value: Option<f64>,
    pub threshold: Threshold,
    pub agent: Option<Option<f64>>,
    /// (使用中, 全体)。GiB
    pub capacity: Option<(f64, f64)>,
}

impl Row<'_> {
    fn text(&self) -> String {
        let Some(v) = self.value else { return format!("{} －", self.name) };
        let mut s = format!("{} {:.0}% {}", self.name, v.round(), self.threshold.level(v).ja());
        match self.agent {
            // 丸めた値どうしで引いて、足すと全体の表示に合うようにする
            Some(Some(a)) => s += &format!("・AI{:.0}%・その他{:.0}%", a.round(), (v.round() - a.round()).max(0.0)),
            Some(None) => s += "・AI－",
            None => {}
        }
        if let Some((used, total)) = self.capacity {
            s += &format!("・空き{:.0}GB", total - used);
        }
        s
    }
}

/// `notes` は利用者に気づいてほしい知らせ。長くて切れても残るよう、先に置く。
pub fn text(notes: &[&str], rows: &[Row]) -> String {
    let mut lines: Vec<String> = notes.iter().map(|n| n.to_string()).collect();
    if rows.is_empty() {
        lines.push("pc-load 計測中".into());
    }
    lines.extend(rows.iter().map(Row::text));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    const TH: Threshold = Threshold { medium: 50.0, high: 85.0 };

    fn row(name: &str, value: Option<f64>, agent: Option<Option<f64>>, capacity: Option<(f64, f64)>) -> Row<'_> {
        Row { name, value, threshold: TH, agent, capacity }
    }

    #[test]
    fn parts_add_up_to_the_whole() {
        let rows = [
            row("CPU", Some(97.5), Some(Some(74.5)), None),
            row("GPU", Some(3.0), Some(None), None),
            row("メモリ", Some(40.0), Some(Some(20.0)), Some((54.0, 128.0))),
            row("ディスク E:", Some(1.0), None, None),
            row("GPUメモリ", None, Some(None), None),
        ];
        assert_eq!(
            text(&["記録を書けない"], &rows),
            "記録を書けない\nCPU 98% 高・AI75%・その他23%\nGPU 3% 低・AI－\nメモリ 40% 低・AI20%・その他20%・空き74GB\nディスク E: 1% 低\nGPUメモリ －"
        );
        assert_eq!(text(&[], &[]), "pc-load 計測中");
    }

    #[test]
    fn longest_text_fits() {
        let half = Some(Some(50.0));
        let rows = [
            row("CPU", Some(100.0), half, None),
            row("GPU", Some(100.0), half, None),
            row("GPUメモリ", Some(100.0), half, Some((1.0, 12.0))),
            row("メモリ", Some(100.0), half, Some((54.0, 128.0))),
            row("ディスク E:", Some(100.0), None, None),
        ];
        assert!(text(&[], &rows).encode_utf16().count() <= MAX);
    }
}
