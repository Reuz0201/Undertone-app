//! Спектр и форма волны для визуализаций. Сэмплы кладёт поток вывода — ровно те, что звучат сейчас.
use parking_lot::Mutex;
use std::f32::consts::{PI, TAU};

const RING: usize = 1 << 13;
const FFT: usize = 4096;

pub struct Analyzer {
    ring: Mutex<(Vec<f32>, usize, u32)>,
    work: Mutex<Work>,
}
struct Work {
    window: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Default for Analyzer {
    fn default() -> Self {
        let window = (0..FFT).map(|i| 0.5 - 0.5 * (TAU * i as f32 / FFT as f32).cos()).collect();
        Analyzer { ring: Mutex::new((vec![0.0; RING], 0, 48000)), work: Mutex::new(Work { window, re: vec![0.0; FFT], im: vec![0.0; FFT] }) }
    }
}

impl Analyzer {
    /// Зовёт поток звука: занято — пропускаем кусок, ждать ему нельзя.
    pub fn write(&self, stereo: &[f32], rate: u32) {
        if let Some(mut r) = self.ring.try_lock() {
            let (buf, w, sr) = &mut *r;
            *sr = rate;
            for f in stereo.chunks_exact(2) {
                buf[*w & (RING - 1)] = (f[0] + f[1]) * 0.5;
                *w = w.wrapping_add(1);
            }
        }
    }
    pub fn clear(&self) {
        self.ring.lock().0.fill(0.0);
    }
    fn latest(&self, out: &mut [f32]) -> u32 {
        let r = self.ring.lock();
        let n = out.len();
        for (i, o) in out.iter_mut().enumerate() {
            *o = r.0[(r.1.wrapping_sub(n).wrapping_add(i)) & (RING - 1)];
        }
        r.2
    }
    /// Полосы 0..255 от 30 Гц до 16 кГц (логарифмически, в децибелах, верха приподняты).
    pub fn bands(&self, n: usize) -> Vec<u8> {
        let mut w = self.work.lock();
        let Work { window, re, im } = &mut *w;
        let rate = self.latest(re) as f32;
        re.iter_mut().zip(window.iter()).for_each(|(a, b)| *a *= b);
        im.fill(0.0);
        fft(re, im);
        let hz = rate / FFT as f32;
        let ratio = 16000f32.min(rate / 2.0) / 30.0;
        (0..n)
            .map(|b| {
                let f0 = 30.0 * ratio.powf(b as f32 / n as f32);
                let f1 = 30.0 * ratio.powf((b + 1) as f32 / n as f32);
                let i0 = ((f0 / hz) as usize).max(1);
                let i1 = ((f1 / hz).ceil() as usize).clamp(i0, FFT / 2 - 1);
                let peak = (i0..=i1).map(|i| re[i] * re[i] + im[i] * im[i]).fold(0f32, f32::max).sqrt() * 4.0 / FFT as f32;
                let db = 20.0 * (peak + 1e-9).log10() + 3.5 * ((f0 * f1).sqrt() / 1000.0).log2();
                (((db + 62.0) / 62.0).clamp(0.0, 1.0) * 255.0) as u8
            })
            .collect()
    }
    /// Форма волны: n точек, 128 — ноль.
    pub fn wave(&self, n: usize) -> Vec<u8> {
        let mut b = vec![0f32; 1024];
        self.latest(&mut b);
        (0..n).map(|i| (b[i * 1024 / n].clamp(-1.0, 1.0) * 127.0 + 128.0) as u8).collect()
    }
}

/// БПФ на месте, длина — степень двойки.
pub fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let (ws, wc) = (-PI / half as f32).sin_cos();
        for (r, m) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
            let (r0, r1) = r.split_at_mut(half);
            let (m0, m1) = m.split_at_mut(half);
            let (mut c, mut s) = (1f32, 0f32);
            for k in 0..half {
                let (tr, ti) = (r1[k] * c - m1[k] * s, r1[k] * s + m1[k] * c);
                r1[k] = r0[k] - tr;
                m1[k] = m0[k] - ti;
                r0[k] += tr;
                m0[k] += ti;
                (c, s) = (c * wc - s * ws, c * ws + s * wc);
            }
        }
        len *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tone_lights_up_its_band() {
        let a = Analyzer::default();
        let s: Vec<f32> = (0..FFT).flat_map(|i| [(i as f32 * 1000.0 / 48000.0 * TAU).sin() * 0.5; 2]).collect();
        a.write(&s, 48000);
        let b = a.bands(48);
        let top = b.iter().enumerate().max_by_key(|x| x.1).unwrap().0;
        let want = ((1000f32 / 30.0).ln() / (16000f32 / 30.0).ln() * 48.0) as usize;
        assert!(top.abs_diff(want) <= 1, "{top} вместо {want}");
        assert!(b[5] < 60);
    }
}
