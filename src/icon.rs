//! 通知領域のアイコンの絵。左から CPU・GPU・メモリ・ディスク。
use crate::stats::Level;

/// 1 本の棒。None は測れない。
pub type Bar = Option<(f64, Level)>;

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
    for (i, bar) in bars.iter().enumerate() {
        let x0 = left + i * (width + gap);
        let filled = bar.map(|(v, l)| (((v / 100.0 * size as f64).round() as usize).clamp(1, size), color(l, light)));
        for y in 0..size {
            for x in x0..x0 + width {
                match filled {
                    Some((h, c)) if y >= size - h => put(x, y, c),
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

    fn column(px: &[u8], size: usize, x: usize) -> Vec<[u8; 4]> {
        (0..size).map(|y| px[(y * size + x) * 4..][..4].try_into().unwrap()).collect()
    }

    #[test]
    fn four_bars_fit_every_dpi() {
        for size in [16, 20, 24, 28, 32, 40, 48, 64] {
            let px = draw(size, false, &[Some((100.0, Level::High)); 4]);
            let opaque: Vec<bool> = (0..size).map(|x| px[x * 4 + 3] == 255).collect();
            let bars = opaque.windows(2).filter(|w| w[0] && !w[1]).count() + opaque[size - 1] as usize;
            assert_eq!(bars, 4, "size {size}");
        }
    }

    #[test]
    fn height_and_color_follow_value_and_level() {
        let px = draw(16, false, &[Some((50.0, Level::Medium)), Some((0.0, Level::Low)), None, None]);
        let c = column(&px, 16, 0);
        assert_eq!(c.iter().filter(|p| p[3] == 255).count(), 8);
        assert_eq!(c[15], [0x3D, 0xC5, 0xFF, 255]);
        let zero = column(&px, 16, 5);
        assert_eq!(zero.iter().filter(|p| p[3] == 255).count(), 1);
        assert_ne!(column(&px, 16, 9), zero); // 測れない棒は 0% と違う
    }
}
