//! アイコンの見本を拡大して BMP に書く。`cargo run --example icon_preview -- out.bmp`
use pc_load::icon::{draw, Bar, Load};
use pc_load::stats::Level::{self, *};

const ZOOM: usize = 6;
const CELL: usize = 32 * ZOOM + 24;

fn load(value: f64, level: Level, agent: f64) -> Bar {
    Some(Load { value, level, agent: Some(agent) })
}
/// ディスクは AI の分を分けない
fn disk(value: f64, level: Level) -> Bar {
    Some(Load { value, level, agent: None })
}

fn main() {
    let out = std::env::args().nth(1).expect("出力先");
    let states: [[Bar; 4]; 4] = [
        [load(8.0, Low, 0.0), load(0.0, Low, 0.0), load(27.0, Low, 7.0), disk(3.0, Low)],
        [load(65.0, Medium, 45.0), load(35.0, Low, 0.0), load(70.0, Medium, 20.0), disk(50.0, Medium)],
        [load(100.0, High, 70.0), load(95.0, High, 95.0), load(88.0, High, 40.0), disk(85.0, High)],
        [load(97.0, High, 10.0), None, load(62.0, Medium, 50.0), disk(12.0, Low)],
    ];
    // 行: 暗い・明るいタスクバー × 16px（100%）・24px（150%）・32px（200%）
    let (w, h) = (CELL * states.len(), CELL * 6);
    let mut img = vec![0u8; w * h * 3];
    for row in 0..6 {
        let light = row >= 3;
        let size = [16, 24, 32][row % 3];
        let bg: u8 = if light { 0xEE } else { 0x20 };
        for (col, bars) in states.iter().enumerate() {
            let px = draw(size, light, bars);
            let zoom = 32 * ZOOM / size;
            let pad = (CELL - size * zoom) / 2;
            for y in 0..CELL {
                for x in 0..CELL {
                    let i = ((row * CELL + y) * w + col * CELL + x) * 3;
                    let (sx, sy) = (x.wrapping_sub(pad) / zoom, y.wrapping_sub(pad) / zoom);
                    let p = if sx < size && sy < size { &px[(sy * size + sx) * 4..][..4] } else { &[0; 4] };
                    for c in 0..3 {
                        img[i + c] = ((p[c] as u32 * p[3] as u32 + bg as u32 * (255 - p[3] as u32)) / 255) as u8;
                    }
                }
            }
        }
    }
    let mut f = b"BM".to_vec();
    f.extend((54 + img.len() as u32).to_le_bytes());
    f.extend([0; 4]);
    for v in [54u32, 40, w as u32, (-(h as i32)) as u32, 1 | 24 << 16, 0, img.len() as u32, 0, 0, 0, 0] {
        f.extend(v.to_le_bytes());
    }
    assert_eq!(w % 4, 0);
    f.extend(img);
    std::fs::write(out, f).unwrap();
}
