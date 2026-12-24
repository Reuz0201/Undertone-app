//! Цвета из обложки: мягкий акцент, который читается на тёмном, и 2–3 оттенка для живого фона.
use serde::Serialize;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Palette {
    pub accent: String,
    pub bg: Vec<String>,
}
type Rgb = (u8, u8, u8);
pub const NEUTRAL: Rgb = (0xBF, 0xC3, 0xD0);
const BINS: usize = 24;

impl Default for Palette {
    fn default() -> Self {
        Palette { accent: css(NEUTRAL), bg: vec![css((0x3A, 0x3F, 0x55)), css((0x2C, 0x30, 0x3E))] }
    }
}
fn css(c: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", c.0, c.1, c.2)
}
pub fn from_bytes(data: &[u8]) -> Option<Palette> {
    let img = image::load_from_memory(data).ok()?.thumbnail(32, 32).to_rgba8();
    let px: Vec<[f64; 3]> = img.pixels().filter(|p| p[3] >= 128).map(|p| [0, 1, 2].map(|i| p[i] as f64 / 255.0)).collect();
    Some(Palette { accent: css(accent(&px)), bg: background(&px, 3).into_iter().map(css).collect() })
}

struct Bins {
    w: [f64; BINS],
    c: [[f64; 3]; BINS],
    share: f64,
}
fn bins(px: &[[f64; 3]], min_v: f64, min_s: f64) -> Bins {
    let mut b = Bins { w: [0.0; BINS], c: [[0.0; 3]; BINS], share: 0.0 };
    for p in px {
        let max = p[0].max(p[1]).max(p[2]);
        let d = max - p[0].min(p[1]).min(p[2]);
        let s = if max > 0.0 { d / max } else { 0.0 };
        if max < min_v || s < min_s {
            continue; // тени и серое оттенка не задают
        }
        let w = s * s * (0.35 + max);
        let k = (hue(*p) / 360.0 * BINS as f64) as usize % BINS;
        b.w[k] += w;
        (0..3).for_each(|i| b.c[k][i] += p[i] * w);
        b.share += w;
    }
    b.share /= px.len().max(1) as f64;
    b
}
fn accent(px: &[[f64; 3]]) -> Rgb {
    let b = bins(px, 0.18, 0.12);
    if b.share < 0.025 {
        return NEUTRAL;
    }
    let near = |i: usize| [(i + BINS - 1) % BINS, i, (i + 1) % BINS];
    let sum = |i: usize| b.w[i] + 0.5 * (b.w[near(i)[0]] + b.w[near(i)[2]]);
    let best = (0..BINS).max_by(|x, y| sum(*x).total_cmp(&sum(*y))).unwrap_or(0);
    let (mut c, mut w) = ([0.0; 3], 0.0);
    for (k, f) in near(best).into_iter().zip([0.5, 1.0, 0.5]) {
        (0..3).for_each(|i| c[i] += b.c[k][i] * f);
        w += b.w[k] * f;
    }
    let c = c.map(|x| x / w);
    from_hsl(hue(c), sat(c).clamp(0.32, 0.72), 0.70)
}
fn background(px: &[[f64; 3]], max: usize) -> Vec<Rgb> {
    let b = bins(px, 0.15, 0.15);
    if b.share < 0.025 {
        return vec![(0x3A, 0x3F, 0x55), (0x2C, 0x30, 0x3E)];
    }
    let mut order: Vec<usize> = (0..BINS).collect();
    order.sort_by(|x, y| b.w[*y].total_cmp(&b.w[*x]));
    let mut chosen: Vec<usize> = vec![];
    for k in &order {
        if chosen.len() >= max || b.w[*k] < b.w[order[0]] * 0.12 {
            break;
        }
        if chosen.iter().all(|c| ((c + BINS - k) % BINS).min((k + BINS - c) % BINS) >= 3) {
            chosen.push(*k);
        }
    }
    chosen.into_iter().map(|k| b.c[k].map(|x| x / b.w[k])).map(|c| from_hsl(hue(c), sat(c).clamp(0.4, 0.8), 0.48)).collect()
}
fn hue(p: [f64; 3]) -> f64 {
    let [r, g, b] = p;
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    if d <= 0.0 {
        return 0.0;
    }
    let h = if max == r { (g - b) / d } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h * 60.0).rem_euclid(360.0)
}
fn sat(p: [f64; 3]) -> f64 {
    let (max, min) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
    let l = (max + min) / 2.0;
    if max == min { 0.0 } else { (max - min) / (1.0 - (2.0 * l - 1.0).abs()) }
}
fn from_hsl(h: f64, s: f64, l: f64) -> Rgb {
    let f = |n: f64| {
        let k = (n + h / 30.0) % 12.0;
        let x = l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (x * 255.0).round().clamp(0.0, 255.0) as u8
    };
    (f(0.0), f(8.0), f(4.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn png(f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb(f(x, y)));
        let mut out = std::io::Cursor::new(vec![]);
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }
    #[test]
    fn colors() {
        let red = from_bytes(&png(|_, _| [180, 20, 20])).unwrap();
        let c = u32::from_str_radix(&red.accent[1..], 16).unwrap();
        assert!(c >> 16 > 200 && (c >> 8) & 255 < 170, "{}", red.accent);
        assert_eq!(from_bytes(&png(|x, _| [x as u8 * 3; 3])).unwrap(), Palette::default());
        assert_eq!(from_bytes(&png(|x, _| if x < 32 { [200, 30, 30] } else { [30, 60, 220] })).unwrap().bg.len(), 2);
        assert!(from_bytes(b"junk").is_none());
    }
}
