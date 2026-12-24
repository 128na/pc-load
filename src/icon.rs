//! 通知領域のアイコンの絵。左から CPU・GPU・メモリ・ディスク。
//!
//! 棒はローソク足の形。下からの太い所が AI の分、その上の細い線がほかと不明の分で、
//! 線の先までの高さが全体の負荷。
use crate::stats::Level;

/// 1 本の棒。None は測れない。
pub type Bar = Option<Load>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Load {
    /// 全体の負荷（%）
    pub value: f64,
    pub level: Level,
    /// そのうち AI の分（%）。None は分けられない
    pub agent: Option<f64>,
}

type Rgba = [u8; 4];

fn color(level: Level, light: bool) -> Rgba {
    match (level, light) {
        (Level::Low, false) => [0x3F, 0xC9, 0x8E, 255],
        (Level::Medium, false) => [0xFF, 0xC5, 0x3D, 255],
        (Level::High, false) => [0xFF, 0x5B, 0x52, 255],
        (Level::Low, true) => [0x0F, 0x80, 0x55, 255],
        (Level::Medium, true) => [0xC9, 0x74, 0x00, 255],
        (Level::High, true) => [0xD0, 0x1C, 0x26, 255],
    }
}

/// `size` 四方の絵を BGRA（上の行から）で返す。`light` はタスクバーが明るいとき。
pub fn draw(size: usize, light: bool, bars: &[Bar; 4]) -> Vec<u8> {
    let mut px = vec![0u8; size * size * 4];
    let mut put = |x: usize, y: usize, c: Rgba| {
        let i = (y * size + x) * 4;
        px[i..i + 4].copy_from_slice(&[c[2], c[1], c[0], c[3]]);
    };
    // 棒の後ろの溝。棒の長さが全体のどこまでかを見せる
    let track: Rgba = if light { [0, 0, 0, 52] } else { [255, 255, 255, 58] };
    let gap = (size / 16).max(1);
    let width = ((size - gap * 3) / 4).max(1);
    let left = (size - width * 4 - gap * 3) / 2;
    // 細い線は棒の 3 分の 1 ほど。真ん中に置けるよう、幅の偶奇を棒にそろえる
    let thin = (width / 3).max(1);
    let thin = if (width - thin).is_multiple_of(2) { thin } else { thin + 1 };
    let rows = |v: f64| (v / 100.0 * size as f64).round() as usize;
    for (i, bar) in bars.iter().enumerate() {
        let x0 = left + i * (width + gap);
        let line = x0 + (width - thin) / 2..x0 + (width + thin) / 2;
        let filled = bar.map(|b| {
            let all = rows(b.value).clamp(1, size);
            (all, b.agent.map_or(0, rows).min(all), color(b.level, light))
        });
        for y in 0..size {
            for x in x0..x0 + width {
                match filled {
                    Some((all, agent, c)) if y >= size - if line.contains(&x) { all } else { agent } => put(x, y, c),
                    Some(_) => put(x, y, track),
                    // 測れない棒は、0% と見分けられるよう市松にする
                    None if (x / gap + y / gap).is_multiple_of(2) => put(x, y, [128, 128, 128, 255]),
                    None => {}
                }
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(value: f64, level: Level, agent: Option<f64>) -> Bar {
        Some(Load { value, level, agent })
    }
    fn column(px: &[u8], size: usize, x: usize) -> Vec<[u8; 4]> {
        (0..size).map(|y| px[(y * size + x) * 4..][..4].try_into().unwrap()).collect()
    }

    #[test]
    fn four_bars_fit_every_dpi() {
        for size in [16, 20, 24, 28, 32, 40, 48, 64] {
            // 太い所も細い線も、4 本が離れていて幅がそろう
            let runs = |agent| {
                let px = draw(size, false, &[load(100.0, Level::High, agent); 4]);
                let row: Vec<bool> = (0..size).map(|x| px[x * 4 + 3] == 255).collect();
                row.split(|on| !on).map(<[bool]>::len).filter(|n| *n > 0).collect::<Vec<_>>()
            };
            let (thick, thin) = (runs(Some(100.0)), runs(None));
            assert_eq!((thick.len(), thin.len()), (4, 4), "size {size}");
            assert!(thin.iter().all(|n| *n == thin[0] && *n * 2 <= thick[0]), "size {size}");
        }
    }

    #[test]
    fn height_and_color_follow_value_and_level() {
        let px = draw(16, false, &[load(50.0, Level::Medium, None), load(0.0, Level::Low, None), None, None]);
        let c = column(&px, 16, 1);
        assert_eq!(c.iter().filter(|p| p[3] == 255).count(), 8);
        assert_eq!(c[15], [0x3D, 0xC5, 0xFF, 255]);
        let zero = column(&px, 16, 5);
        assert_eq!(zero.iter().filter(|p| p[3] == 255).count(), 1);
        assert_ne!(column(&px, 16, 9), zero); // 測れない棒は 0% と違う
    }

    #[test]
    fn agent_part_is_thick_from_the_bottom() {
        let filled = |agent| {
            let px = draw(16, false, &[load(75.0, Level::Medium, agent), None, None, None]);
            [0, 1, 2].map(|x| column(&px, 16, x).iter().rev().take_while(|p| p[3] == 255).count())
        };
        assert_eq!(filled(Some(25.0)), [4, 12, 4]);
        assert_eq!(filled(Some(0.0)), [0, 12, 0]);
        assert_eq!(filled(None), [0, 12, 0]);
        assert_eq!(filled(Some(90.0)), [12, 12, 12]); // 全体を超えない
    }
}
