//! Эффекты: скорость «как у пластинки», реверберация (Freeverb) и 8D.
use super::resample::Sinc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxParams {
    pub speed: f32,
    pub reverb: f32,
    pub spin: bool,
}
impl Default for FxParams {
    fn default() -> Self {
        FxParams { speed: 1.0, reverb: 0.0, spin: false }
    }
}

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}
struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

/// 8 гребёнок и 4 всепропускающих фильтра на канал; длины заданы для 44,1 кГц.
struct Reverb {
    combs: [Vec<Comb>; 2],
    aps: [Vec<Allpass>; 2],
    dirty: bool,
}
impl Reverb {
    fn new(rate: u32) -> Self {
        let len = |n: usize| (n as f64 * rate as f64 / 44100.0) as usize;
        let side = |spread: usize| {
            let c = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617].map(|n| Comb { buf: vec![0.0; len(n + spread)], i: 0, store: 0.0 });
            let a = [556, 441, 341, 225].map(|n| Allpass { buf: vec![0.0; len(n + spread)], i: 0 });
            (Vec::from(c), Vec::from(a))
        };
        let ((c0, a0), (c1, a1)) = (side(0), side(23));
        Reverb { combs: [c0, c1], aps: [a0, a1], dirty: false }
    }
    fn run(&mut self, buf: &mut [f32], amount: f32) {
        self.dirty = true;
        let feedback = 0.7 + 0.28 * (0.72 + 0.25 * amount);
        let (damp, wet, dry) = (0.45, 0.75 * amount, 1.0 - 0.35 * amount);
        for f in buf.chunks_exact_mut(2) {
            let input = (f[0] + f[1]) * 0.015;
            for (c, s) in f.iter_mut().enumerate() {
                let mut out = 0.0;
                for k in &mut self.combs[c] {
                    let y = k.buf[k.i];
                    k.store = y * (1.0 - damp) + k.store * damp;
                    k.buf[k.i] = input + k.store * feedback;
                    k.i = if k.i + 1 == k.buf.len() { 0 } else { k.i + 1 };
                    out += y;
                }
                for k in &mut self.aps[c] {
                    let y = k.buf[k.i];
                    k.buf[k.i] = out + y * 0.5;
                    k.i = if k.i + 1 == k.buf.len() { 0 } else { k.i + 1 };
                    out = y - out;
                }
                *s = *s * dry + out * wet;
            }
        }
    }
    fn clear(&mut self) {
        if std::mem::take(&mut self.dirty) {
            for c in self.combs.iter_mut().flatten() {
                c.buf.fill(0.0);
                c.store = 0.0;
            }
            self.aps.iter_mut().flatten().for_each(|a| a.buf.fill(0.0));
        }
    }
}

pub struct Fx {
    rate: u32,
    reverb: Option<Reverb>,
    phase: f64,
    sinc: Sinc,
    /// Пересчёт скорости включён; остаётся до перемотки, чтобы переход к 1× не щёлкал.
    engaged: bool,
}
impl Fx {
    pub fn new(rate: u32) -> Self {
        Fx { rate, reverb: None, phase: 0.0, sinc: Sinc::new(1.0), engaged: false }
    }
    pub fn flush(&mut self) {
        self.sinc.reset();
        self.engaged = false;
        if let Some(r) = &mut self.reverb {
            r.clear();
        }
    }
    /// Сколько секунд музыки лежит в буфере скорости — на столько звук отстаёт от деки.
    pub fn lag(&self) -> f64 {
        if self.engaged { self.sinc.ready() as f64 * self.sinc.step() / self.rate as f64 } else { 0.0 }
    }
    /// pull берёт исходный звук: заполняет буфер и говорит, сколько кадров вышло.
    pub fn run(&mut self, out: &mut [f32], p: FxParams, mut pull: impl FnMut(&mut [f32]) -> usize) -> usize {
        self.engaged |= (p.speed - 1.0).abs() > 0.001;
        let n = if self.engaged {
            self.sinc.set_step(if (p.speed - 1.0).abs() > 0.001 { p.speed as f64 } else { 1.0 });
            let mut tmp = [0f32; 1024];
            while self.sinc.ready() < out.len() / 2 {
                let got = pull(&mut tmp);
                self.sinc.push(&tmp[..got * 2]);
                if got < tmp.len() / 2 {
                    break;
                }
            }
            self.sinc.pull(out)
        } else {
            pull(out)
        };
        let buf = &mut out[..n * 2];
        if p.reverb > 0.001 {
            self.reverb.get_or_insert_with(|| Reverb::new(self.rate)).run(buf, p.reverb);
        } else if let Some(r) = &mut self.reverb {
            r.clear();
        }
        if p.spin {
            // круг за 8 секунд; часть стерео сохраняем, в центре чуть тише — зато без перегруза
            let step = std::f64::consts::TAU / (8.0 * self.rate as f64);
            for f in buf.chunks_exact_mut(2) {
                let mid = (f[0] + f[1]) * 0.5;
                let (s, c) = ((self.phase.sin() + 1.0) * std::f64::consts::FRAC_PI_4).sin_cos();
                f[0] = (0.3 * f[0] + 0.7 * mid) * (c * 1.2) as f32;
                f[1] = (0.3 * f[1] + 0.7 * mid) * (s * 1.2) as f32;
                self.phase += step;
            }
            self.phase %= std::f64::consts::TAU;
        }
        n
    }
}

/// Эхо в такт для DJ-перехода: хвост уходящего трека тает, пока играет новый.
pub struct Echo {
    buf: Vec<f32>,
    i: usize,
    hp: super::filters::Biquad,
    feedback: f32,
    pub left: usize,
}
impl Echo {
    pub fn new(rate: u32, delay_secs: f64) -> Self {
        let n = ((delay_secs.clamp(0.08, 1.2) * rate as f64) as usize).max(1);
        let mut hp = super::filters::Biquad::default();
        hp.highpass(rate as f32, 280.0, 0.7);
        Echo { buf: vec![0.0; n * 2], i: 0, hp, feedback: 0.58, left: n * 9 }
    }
    /// Кладёт input×send в линию и возвращает накопленное эхо.
    #[inline]
    pub fn run(&mut self, input: [f32; 2], send: f32) -> [f32; 2] {
        let y = [self.buf[self.i], self.buf[self.i + 1]];
        for c in 0..2 {
            self.buf[self.i + c] = self.hp.run(input[c] * send + y[c] * self.feedback, c);
        }
        self.i = if self.i + 2 >= self.buf.len() { 0 } else { self.i + 2 };
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> impl FnMut(&mut [f32]) -> usize {
        let mut n = 0usize;
        move |b: &mut [f32]| {
            for f in b.chunks_exact_mut(2) {
                let x = (n as f32 * 0.05).sin() * 0.4;
                f.copy_from_slice(&[x, x]);
                n += 1;
            }
            b.len() / 2
        }
    }
    #[test]
    fn off_is_transparent() {
        let (mut a, mut b) = (vec![0f32; 2000], vec![0f32; 2000]);
        Fx::new(48000).run(&mut a, FxParams::default(), source());
        source()(&mut b);
        assert_eq!(a, b);
    }
    #[test]
    fn everything_on_stays_bounded() {
        let mut fx = Fx::new(48000);
        let mut src = source();
        let mut b = vec![0f32; 2048];
        for _ in 0..200 {
            assert_eq!(fx.run(&mut b, FxParams { speed: 0.72, reverb: 0.9, spin: true }, &mut src), 1024);
            assert!(b.iter().all(|x| x.is_finite() && x.abs() < 1.6));
        }
    }
    #[test]
    fn echo_decays() {
        let mut e = Echo::new(1000, 0.1);
        e.run([1.0, 1.0], 1.0);
        let v: Vec<f32> = (0..2000).map(|_| e.run([0.0; 2], 0.0)[0].abs()).collect();
        assert!(v[..150].iter().any(|x| *x > 0.2));
        assert!(v[1500..].iter().all(|x| *x < 0.02));
    }
}
