//! Фильтры: биквады, трёхполосная «секция микшера» для DJ, эквалайзер и мягкий лимитер.
use std::f32::consts::{PI, SQRT_2};

#[derive(Clone, Copy, Default)]
pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [[f32; 2]; 2],
}
impl Biquad {
    fn set(&mut self, b: [f32; 3], a: [f32; 3]) {
        self.b = b.map(|x| x / a[0]);
        self.a = [a[1] / a[0], a[2] / a[0]];
    }
    pub fn lowpass(&mut self, rate: f32, f: f32, q: f32) {
        let w = 2.0 * PI * f.min(rate * 0.49) / rate;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        self.set([(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al]);
    }
    pub fn highpass(&mut self, rate: f32, f: f32, q: f32) {
        let w = 2.0 * PI * f.min(rate * 0.49) / rate;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        self.set([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al]);
    }
    pub fn peak(&mut self, rate: f32, f: f32, q: f32, db: f32) {
        let w = 2.0 * PI * f.min(rate * 0.45) / rate;
        let (s, c) = w.sin_cos();
        let (al, g) = (s / (2.0 * q), 10f32.powf(db / 40.0));
        self.set([1.0 + al * g, -2.0 * c, 1.0 - al * g], [1.0 + al / g, -2.0 * c, 1.0 - al / g]);
    }
    pub fn highshelf(&mut self, rate: f32, f: f32, db: f32) {
        let w = 2.0 * PI * f / rate;
        let (s, c) = w.sin_cos();
        let g = 10f32.powf(db / 40.0);
        let al = s / 2.0 * SQRT_2;
        let r = 2.0 * g.sqrt() * al;
        self.set(
            [g * ((g + 1.0) + (g - 1.0) * c + r), -2.0 * g * ((g - 1.0) + (g + 1.0) * c), g * ((g + 1.0) + (g - 1.0) * c - r)],
            [(g + 1.0) - (g - 1.0) * c + r, 2.0 * ((g - 1.0) - (g + 1.0) * c), (g + 1.0) - (g - 1.0) * c - r],
        );
    }
    #[inline(always)]
    pub fn run(&mut self, x: f32, ch: usize) -> f32 {
        let z = &mut self.z[ch];
        let y = self.b[0] * x + z[0];
        z[0] = self.b[1] * x - self.a[0] * y + z[1];
        z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
    pub fn clear(&mut self) {
        self.z = Default::default();
    }
}

/// Громкости полос и положение фильтров одного трека в точке перехода.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ctl {
    pub lo: f32,
    pub mid: f32,
    pub hi: f32,
    /// Срез снизу, Гц (0 — выключен).
    pub hp: f32,
    /// Срез сверху, Гц (0 — выключен).
    pub lp: f32,
    /// Сколько отправляется в эхо.
    pub send: f32,
}
impl Ctl {
    pub const FULL: Ctl = Ctl { lo: 1.0, mid: 1.0, hi: 1.0, hp: 0.0, lp: 0.0, send: 0.0 };
    pub fn all(g: f32) -> Ctl {
        Ctl { lo: g, mid: g, hi: g, ..Ctl::FULL }
    }
}

const LOW: f32 = 200.0;
const HIGH: f32 = 2500.0;

/// Канал DJ-микшера: низ / середина / верх (кроссоверы Линквица — Райли) и два плавающих фильтра.
/// Включается и выключается через 80 мс перехода со звука без обработки — без щелчка.
pub struct Strip {
    rate: f32,
    split: [Biquad; 8],
    hp: Biquad,
    lp: Biquad,
    prev: Ctl,
    /// 0 — звук мимо фильтров, 1 — целиком через них.
    wet: f32,
    wet_to: f32,
}
impl Strip {
    pub fn new(rate: u32, warm: bool, start: Ctl) -> Self {
        let rate = rate as f32;
        let q = 1.0 / SQRT_2;
        let mut split = [Biquad::default(); 8];
        for i in 0..2 {
            split[i].lowpass(rate, LOW, q);
            split[2 + i].highpass(rate, LOW, q);
            split[4 + i].lowpass(rate, HIGH, q);
            split[6 + i].highpass(rate, HIGH, q);
        }
        Strip { rate, split, hp: Default::default(), lp: Default::default(), prev: start, wet: if warm { 0.0 } else { 1.0 }, wet_to: 1.0 }
    }
    pub fn retire(&mut self) {
        self.wet_to = 0.0;
    }
    pub fn retired(&self) -> bool {
        self.wet_to == 0.0 && self.wet <= 0.0
    }
    /// Короткий кусок (десятки кадров): параметры плавно идут от прошлых к to.
    pub fn run(&mut self, buf: &mut [f32], to: Ctl) {
        let n = (buf.len() / 2) as f32;
        let from = self.prev;
        self.prev = to;
        if to.hp > 0.0 {
            self.hp.highpass(self.rate, to.hp, 0.9);
        }
        if to.lp > 0.0 {
            self.lp.lowpass(self.rate, to.lp, 0.9);
        }
        let dw = 1.0 / (self.rate * 0.08);
        for (i, f) in buf.chunks_exact_mut(2).enumerate() {
            let k = i as f32 / n;
            let mix = |a: f32, b: f32| a + (b - a) * k;
            let (lo, mid, hi) = (mix(from.lo, to.lo), mix(from.mid, to.mid), mix(from.hi, to.hi));
            if self.wet != self.wet_to {
                self.wet = if self.wet < self.wet_to { (self.wet + dw).min(1.0) } else { (self.wet - dw).max(0.0) };
            }
            let avg = (lo + mid + hi) / 3.0;
            for (c, s) in f.iter_mut().enumerate() {
                let x = *s;
                let [l1, l2, h1, h2, m1, m2, t1, t2] = &mut self.split;
                let low = l2.run(l1.run(x, c), c);
                let rest = h2.run(h1.run(x, c), c);
                let m = m2.run(m1.run(rest, c), c);
                let t = t2.run(t1.run(rest, c), c);
                let mut y = low * lo + m * mid + t * hi;
                if to.hp > 0.0 {
                    y = self.hp.run(y, c);
                }
                if to.lp > 0.0 {
                    y = self.lp.run(y, c);
                }
                *s = y * self.wet + x * avg * (1.0 - self.wet);
            }
        }
        if to.hp == 0.0 {
            self.hp.clear();
        }
        if to.lp == 0.0 {
            self.lp.clear();
        }
    }
}

pub const EQ_FREQS: [f32; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

/// 10 полос. Нулевые полосы не считаются вовсе — «Ровно» не стоит процессору ничего.
pub struct Equalizer {
    bands: Vec<Biquad>,
    preamp: f32,
    gains: [f32; 10],
    rate: u32,
}
impl Equalizer {
    pub fn new() -> Self {
        Equalizer { bands: vec![], preamp: 1.0, gains: [0.0; 10], rate: 0 }
    }
    pub fn set(&mut self, rate: u32, enabled: bool, gains: &[f32]) {
        let mut g = [0f32; 10];
        if enabled {
            g.iter_mut().zip(gains).for_each(|(a, b)| *a = b.clamp(-12.0, 12.0));
        }
        if g == self.gains && rate == self.rate {
            return;
        }
        (self.gains, self.rate) = (g, rate);
        let old = std::mem::take(&mut self.bands);
        let mut i = 0;
        for (f, db) in EQ_FREQS.iter().zip(g).filter(|(_, db)| db.abs() > 0.05) {
            // память фильтра сохраняем: ползунок тянут без щелчков
            let mut b = old.get(i).copied().unwrap_or_default();
            b.peak(rate as f32, *f, 1.1, db);
            self.bands.push(b);
            i += 1;
        }
        // запас, чтобы подъём полос не перегружал
        self.preamp = 10f32.powf(-g.iter().fold(0f32, |a, b| a.max(*b)) / 20.0 * 0.6);
    }
    pub fn run(&mut self, buf: &mut [f32]) {
        if self.bands.is_empty() {
            return;
        }
        for f in buf.chunks_exact_mut(2) {
            for (c, s) in f.iter_mut().enumerate() {
                let mut x = *s * self.preamp;
                for b in &mut self.bands {
                    x = b.run(x, c);
                }
                *s = x;
            }
        }
    }
}
impl Default for Equalizer {
    fn default() -> Self {
        Self::new()
    }
}

/// До 0.86 звук не трогает; выше — мягко прижимает к единице вместо хруста.
pub fn limit(buf: &mut [f32]) {
    const T: f32 = 0.86;
    for s in buf {
        let a = s.abs();
        if a > T {
            *s = s.signum() * (T + (1.0 - T) * ((a - T) / (1.0 - T)).tanh());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn level(freq: f32, f: impl FnOnce(&mut [f32])) -> f32 {
        let mut b: Vec<f32> = (0..48000).flat_map(|i| [(i as f32 * freq / 48000.0 * 2.0 * PI).sin() * 0.5; 2]).collect();
        f(&mut b);
        (b[48000..].iter().map(|x| x * x).sum::<f32>() / 48000.0).sqrt() / (0.5 / SQRT_2)
    }
    #[test]
    fn strip_at_unity_keeps_loudness() {
        for f in [60.0, 200.0, 800.0, 2500.0, 9000.0] {
            let g = level(f, |b| {
                let mut s = Strip::new(48000, false, Ctl::FULL);
                b.chunks_mut(64).for_each(|c| s.run(c, Ctl::FULL));
            });
            assert!((g - 1.0).abs() < 0.12, "{f} Гц: {g}");
        }
    }
    #[test]
    fn bass_kill_removes_bass_only() {
        let cut = Ctl { lo: 0.0, ..Ctl::FULL };
        let run = |f| {
            level(f, |b| {
                let mut s = Strip::new(48000, false, cut);
                b.chunks_mut(64).for_each(|c| s.run(c, cut));
            })
        };
        assert!(run(50.0) < 0.02);
        assert!(run(1500.0) > 0.9);
    }
    #[test]
    fn eq_boosts_its_band() {
        let mut g = [0f32; 10];
        g[5] = 6.0;
        let run = |f| {
            level(f, |b| {
                let mut e = Equalizer::new();
                e.set(48000, true, &g);
                e.run(b)
            })
        };
        assert!(run(1000.0) / run(60.0) > 1.8);
    }
    #[test]
    fn limiter_never_clips_and_keeps_quiet_sound() {
        let mut b = [0.5, -0.8, 1.5, -3.0];
        limit(&mut b);
        assert_eq!(b[..2], [0.5, -0.8]);
        assert!(b.iter().all(|x| x.abs() <= 1.0));
    }
}
