//! Смена темпа без смены высоты (WSOLA): куски по ~60 мс склеиваются внахлёст в месте, где волна совпадает.
//! При скорости 1 звук проходит насквозь без единой склейки.
use std::collections::VecDeque;

pub struct Stretch {
    seq: usize,
    overlap: usize,
    seek: usize,
    rate: f64,
    target: f64,
    /// Изменение скорости за один выходной кадр.
    glide: f64,
    inp: Vec<f32>,
    /// Абсолютный номер кадра inp[0].
    base: u64,
    want: f64,
    tail: Option<u64>,
    out: VecDeque<f32>,
    /// Из какого места входа взят каждый кусок out: (кадров осталось, начало).
    marks: VecDeque<(usize, f64)>, // remaining output frames, source rate
    played: f64,
    ended: bool,
}

const DIRECT: usize = 1024;

impl Stretch {
    pub fn new(out_rate: u32, rate: f64) -> Self {
        let ms = |m: f64| (out_rate as f64 * m / 1000.0) as usize;
        Stretch {
            seq: ms(64.0),
            overlap: ms(12.0),
            seek: ms(13.0),
            rate,
            target: rate,
            glide: 0.0,
            inp: vec![],
            base: 0,
            want: 0.0,
            tail: None,
            out: VecDeque::new(),
            marks: VecDeque::new(),
            played: 0.0,
            ended: false,
        }
    }
    pub fn rate(&self) -> f64 {
        self.rate
    }
    pub fn glide_to(&mut self, rate: f64, frames: usize) {
        self.target = rate;
        self.glide = (rate - self.rate) / frames.max(1) as f64;
        if frames == 0 {
            self.rate = rate;
        }
    }
    pub fn push(&mut self, stereo: &[f32]) {
        self.inp.extend_from_slice(stereo);
    }
    pub fn finish(&mut self) {
        self.ended = true;
    }
    pub fn reset(&mut self) {
        self.inp.clear();
        self.out.clear();
        self.marks.clear();
        self.played=0.0;
        self.base = 0;
        self.want = 0.0;
        self.tail = None;
        self.ended = false;
    }
    /// Входной кадр (с последнего reset), который прозвучит следующим.
    pub fn time(&self) -> f64 {
        // Source-equivalent clock follows consumed output, not the WSOLA
        // correlation offset that can jump backward at grain boundaries.
        self.played
    }
    pub fn pull(&mut self, out: &mut [f32]) -> usize {
        while self.out.len() < out.len() && self.step() {}
        let n = self.out.len().min(out.len()) / 2;
        for (o, s) in out[..n * 2].iter_mut().zip(self.out.drain(..n * 2)) {
            *o = s;
        }
        let mut left = n;
        while left > 0 {
            let Some(m) = self.marks.front_mut() else { break };
            let k = left.min(m.0);
            m.0 -= k;
            self.played += k as f64 * m.1;
            left -= k;
            if m.0 == 0 {
                self.marks.pop_front();
            }
        }
        n
    }
    /// Сколько ещё входных кадров нужно, чтобы продолжить.
    pub fn need(&self) -> usize {
        let start = self.tail.unwrap_or(self.want as u64).max(self.want as u64);
        let until = start + (self.seq + self.seek) as u64;
        (until.saturating_sub(self.base) as usize).saturating_sub(self.inp.len() / 2)
    }
    fn frame(&self, at: u64) -> usize {
        (at - self.base) as usize * 2
    }
    fn step(&mut self) -> bool {
        let have = self.base + (self.inp.len() / 2) as u64;
        let through = self.rate == 1.0 && self.glide == 0.0;
        if through || self.tail.is_none() {
            // насквозь: продолжаем ровно с того места, где кончился прошлый кусок
            let from = self.tail.unwrap_or(self.want as u64);
            let len = if through { DIRECT } else { self.seq - self.overlap };
            let avail = have.saturating_sub(from) as usize;
            let n = if avail >= len + self.overlap { len } else if self.ended { avail.min(len) } else { 0 };
            if n == 0 {
                return false;
            }
            self.emit(from, n);
            self.tail = Some(from + n as u64);
            self.want = from as f64 + n as f64 * if through { 1.0 } else { self.rate };
            self.advance(n);
            return true;
        }
        let tail = self.tail.expect("проверено выше");
        let half = (self.seek / 2) as u64;
        let lo = (self.want as u64).saturating_sub(half).max(self.base);
        if have < lo + (self.seq + self.seek) as u64 {
            if self.ended {
                // хвост трека доигрываем как есть
                let n = have.saturating_sub(tail) as usize;
                if n == 0 {
                    return false;
                }
                self.emit(tail, n);
                if let Some(mark)=self.marks.back_mut(){mark.1=1.0;}
                self.tail = Some(have);
                self.want = have as f64;
                return true;
            }
            return false;
        }
        let start = self.best(tail, lo);
        let (t, s) = (self.frame(tail), self.frame(start));
        for i in 0..self.overlap {
            let w = i as f32 / self.overlap as f32;
            for c in 0..2 {
                let k = i * 2 + c;
                self.out.push_back(self.inp[t + k] * (1.0 - w) + self.inp[s + k] * w);
            }
        }
        self.marks.push_back((self.overlap, self.rate));
        let body = self.seq - self.overlap * 2;
        self.emit(start + self.overlap as u64, body);
        self.tail = Some(start + (self.seq - self.overlap) as u64);
        self.want += self.rate * (self.seq - self.overlap) as f64;
        self.advance(self.seq - self.overlap);
        true
    }
    fn emit(&mut self, from: u64, n: usize) {
        let i = self.frame(from);
        self.out.extend(&self.inp[i..i + n * 2]);
        self.marks.push_back((n, self.rate));
    }
    fn advance(&mut self, frames: usize) {
        if self.glide != 0.0 {
            self.rate += self.glide * frames as f64;
            if (self.glide > 0.0) == (self.rate >= self.target) {
                self.rate = self.target;
                self.glide = 0.0;
            }
        }
        // выбрасываем вход, который больше не понадобится
        let keep = self.tail.unwrap_or(self.want as u64).min((self.want as u64).saturating_sub(self.seek as u64));
        let cut = keep.saturating_sub(self.base) as usize;
        if cut > 8192 && cut * 2 <= self.inp.len() {
            self.inp.drain(..cut * 2);
            self.base += cut as u64;
        }
    }
    /// Место в окне поиска, где волна лучше всего продолжает хвост. Дальше от середины — чуть хуже,
    /// чтобы доли не гуляли относительно второго трека.
    fn best(&self, tail: u64, lo: u64) -> u64 {
        let t = &self.inp[self.frame(tail)..][..self.overlap * 2];
        let l = self.frame(lo);
        let score = |off: usize, stride: usize| {
            let s = &self.inp[l + off * 2..][..self.overlap * 2];
            let (mut dot, mut e) = (0f32, 1e-9f32);
            for (a, b) in t.chunks_exact(2).zip(s.chunks_exact(2)).step_by(stride) {
                let (a, b) = (a[0] + a[1], b[0] + b[1]);
                dot += a * b;
                e += b * b;
            }
            let c = (off as f32 / self.seek as f32 - 0.5) * 2.0;
            dot / e.sqrt() * (1.0 - 0.12 * c * c)
        };
        let pick = |it: &mut dyn Iterator<Item = usize>, stride| {
            it.map(|o| (o, score(o, stride))).max_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0).unwrap_or(self.seek / 2)
        };
        let coarse = pick(&mut (0..self.seek).step_by(6), 4);
        lo + pick(&mut (coarse.saturating_sub(5)..(coarse + 6).min(self.seek)), 1) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(rate: f64, input: &[f32]) -> Vec<f32> {
        let mut s = Stretch::new(48000, rate);
        let mut out = vec![];
        let mut b = vec![0f32; 960];
        for c in input.chunks(2000) {
            s.push(c);
            loop {
                let n = s.pull(&mut b);
                out.extend_from_slice(&b[..n * 2]);
                if n < 480 {
                    break;
                }
            }
        }
        out
    }
    fn sine(f: f64, n: usize) -> Vec<f32> {
        (0..n).flat_map(|i| [(i as f64 * f / 48000.0 * std::f64::consts::TAU).sin() as f32 * 0.5; 2]).collect()
    }
    fn crossings(x: &[f32]) -> f64 {
        let m: Vec<f32> = x.iter().step_by(2).copied().collect();
        m.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / (m.len() as f64 / 48000.0)
    }
    #[test]
    fn rate_one_is_untouched() {
        let i = sine(440.0, 48000);
        let o = run(1.0, &i);
        assert_eq!(o[..], i[..o.len()]);
    }
    #[test]
    fn tempo_changes_but_pitch_stays() {
        let i = sine(440.0, 48000 * 4);
        for rate in [0.93, 1.07] {
            let o = run(rate, &i);
            let len = o.len() as f64 / i.len() as f64 * rate;
            assert!((len - 1.0).abs() < 0.04, "длина {len}");
            let f = crossings(&o[9600..]);
            assert!((f - 440.0).abs() < 4.0, "высота {f} при скорости {rate}");
        }
    }
    #[test]
    fn glide_back_has_no_clicks() {
        let i = sine(200.0, 48000 * 4);
        let mut s = Stretch::new(48000, 1.06);
        s.push(&i);
        let mut b = vec![0f32; 48000];
        s.pull(&mut b);
        s.glide_to(1.0, 20000);
        let mut o = vec![0f32; 48000 * 4];
        let n = s.pull(&mut o);
        assert!(s.rate() == 1.0);
        let step = o[..n * 2].chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(step < 0.03, "скачок {step}");
    }
    #[test]
    fn time_follows_rate() {
        let mut s = Stretch::new(48000, 1.05);
        s.push(&sine(300.0, 48000 * 3));
        let mut b = vec![0f32; 96000];
        assert_eq!(s.pull(&mut b), 48000);
        assert!((s.time() - 48000.0 * 1.05).abs() < 900.0, "{}", s.time());
    }
    #[test]
    fn sample_clock_small_blocks(){
        for rate in [0.93,1.07]{
            let mut s=Stretch::new(48000,rate);
            s.push(&sine(190.0,48000*5));
            let mut buf=vec![0.0;256];
            let mut count=0usize;let mut previous=0.0f64;let mut max_error=0.0f64;let mut backwards=0usize;
            for _ in 0..1000 {
                let n=s.pull(&mut buf);if n==0{break;}count+=n;
                let now=s.time();max_error=max_error.max((now-count as f64*rate).abs());if now<previous{backwards+=1;}previous=now;
            }
            println!("rate={rate} clock_max_error_ms={:.3} backwards={backwards}",max_error/48.0);
            assert_eq!(backwards,0);assert!(max_error<0.01);
        }
    }
}
