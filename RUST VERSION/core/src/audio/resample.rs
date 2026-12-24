//! Смена частоты и скорости одним окном sinc (32 точки, окно Кайзера): чище линейной и кубической
//! интерполяции, скорость можно плавно менять на ходу.
const HALF: usize = 16;
const PHASES: usize = 512;

pub struct Sinc {
    step: f64,
    cutoff: f64,
    table: Vec<f32>,
    buf: Vec<f32>,
    /// Дробная позиция следующего выходного кадра внутри buf.
    pos: f64,
    /// Сколько кадров уже выброшено из начала buf — для абсолютного времени.
    dropped: u64,
    ended: bool,
}

fn bessel(x: f64) -> f64 {
    let (mut sum, mut term, q) = (1.0, 1.0, x * x / 4.0);
    for k in 1..30 {
        term *= q / (k * k) as f64;
        sum += term;
    }
    sum
}

impl Sinc {
    /// step — сколько входных кадров на один выходной.
    pub fn new(step: f64) -> Self {
        let mut s = Sinc { step, cutoff: 0.0, table: vec![], buf: vec![0.0; HALF * 2], pos: HALF as f64, dropped: 0, ended: false };
        s.set_step(step);
        s
    }
    pub fn set_step(&mut self, step: f64) {
        self.step = step;
        let cutoff = if step > 1.0 { 0.96 / step } else { 0.96 };
        // при плавной смене скорости таблицу перестраиваем только на заметный сдвиг
        if self.table.is_empty() || (cutoff / self.cutoff - 1.0).abs() > 0.04 {
            self.cutoff = cutoff;
            self.table = build(cutoff);
        }
    }
    pub fn step(&self) -> f64 {
        self.step
    }
    pub fn push(&mut self, stereo: &[f32]) {
        let cut = (self.pos as usize).saturating_sub(HALF);
        if cut > 4096 {
            self.buf.drain(..cut * 2);
            self.pos -= cut as f64;
            self.dropped += cut as u64;
        }
        self.buf.extend_from_slice(stereo);
    }
    /// Входа больше не будет: дополняем тишиной, чтобы вышел хвост.
    pub fn finish(&mut self) {
        if !self.ended {
            self.ended = true;
            self.buf.extend([0.0; HALF * 2]);
        }
    }
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.extend([0.0; HALF * 2]);
        self.pos = HALF as f64;
        self.dropped = 0;
        self.ended = false;
    }
    /// Сколько входных кадров (с последнего reset) уже превратилось в выход.
    pub fn consumed(&self) -> f64 {
        self.dropped as f64 + self.pos - HALF as f64
    }
    /// Сколько выходных кадров можно получить без новых данных.
    pub fn ready(&self) -> usize {
        let have = (self.buf.len() / 2) as f64 - HALF as f64 - self.pos;
        if have <= 0.0 { 0 } else { (have / self.step).ceil() as usize }
    }
    pub fn pull(&mut self, out: &mut [f32]) -> usize {
        let n = self.ready().min(out.len() / 2);
        // без пересчёта: частоты совпали и позиция целая — копируем как есть, бит в бит
        if self.step == 1.0 && self.pos.fract() == 0.0 {
            let i = self.pos as usize * 2;
            out[..n * 2].copy_from_slice(&self.buf[i..i + n * 2]);
            self.pos += n as f64;
            return n;
        }
        for f in out[..n * 2].chunks_exact_mut(2) {
            let i = self.pos as usize;
            let ph = (self.pos - i as f64) * PHASES as f64;
            let (p, frac) = (ph as usize, ph.fract() as f32);
            let a = &self.table[p * HALF * 2..][..HALF * 4];
            let (a, b) = a.split_at(HALF * 2);
            let src = &self.buf[(i + 1 - HALF) * 2..][..HALF * 4];
            let (mut l, mut r) = (0f32, 0f32);
            for ((s, x), y) in src.chunks_exact(2).zip(a).zip(b) {
                let w = x + (y - x) * frac;
                l += s[0] * w;
                r += s[1] * w;
            }
            f[0] = l;
            f[1] = r;
            self.pos += self.step;
        }
        n
    }
}

fn build(cutoff: f64) -> Vec<f32> {
    let beta = 8.0;
    let norm = bessel(beta);
    let mut t = Vec::with_capacity((PHASES + 1) * HALF * 2);
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        let row: Vec<f64> = (0..HALF * 2)
            .map(|k| {
                let x = k as f64 - (HALF as f64 - 1.0) - frac;
                let w = x / HALF as f64;
                let win = if w.abs() >= 1.0 { 0.0 } else { bessel(beta * (1.0 - w * w).sqrt()) / norm };
                let a = std::f64::consts::PI * x * cutoff;
                win * if a.abs() < 1e-9 { cutoff } else { a.sin() / a * cutoff }
            })
            .collect();
        // сумма ровно 1 — громкость не «дышит» от фазы к фазе
        let sum: f64 = row.iter().sum();
        t.extend(row.iter().map(|x| (x / sum) as f32));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sine(f: f64, rate: f64, n: usize) -> Vec<f32> {
        (0..n).flat_map(|i| [(i as f64 * f / rate * std::f64::consts::TAU).sin() as f32; 2]).collect()
    }
    fn run(s: &mut Sinc, input: &[f32]) -> Vec<f32> {
        let mut out = vec![];
        let mut b = vec![0f32; 1000];
        for c in input.chunks(1764) {
            s.push(c);
            loop {
                let n = s.pull(&mut b);
                out.extend_from_slice(&b[..n * 2]);
                if n < 500 {
                    break;
                }
            }
        }
        out
    }
    #[test]
    fn sine_stays_clean_44_to_48() {
        let out = run(&mut Sinc::new(44100.0 / 48000.0), &sine(5000.0, 44100.0, 44100));
        assert!((out.len() as i64 / 2 - 48000).abs() < 40);
        let want = sine(5000.0, 48000.0, out.len() / 2);
        let err: f32 = out[2000..90000].iter().zip(&want[2000..]).map(|(a, b)| (a - b).powi(2)).sum::<f32>() / 88000.0;
        assert!(err.sqrt() < 1e-3, "ошибка {}", err.sqrt());
    }
    #[test]
    fn same_rate_is_bit_exact() {
        let i = sine(997.0, 48000.0, 10000);
        let out = run(&mut Sinc::new(1.0), &i);
        assert_eq!(out[..], i[..out.len()]);
        assert!(out.len() > 19_000);
    }
    #[test]
    fn aliases_are_filtered_when_downsampling() {
        let out = run(&mut Sinc::new(96000.0 / 44100.0), &sine(30000.0, 96000.0, 96000));
        let peak = out[2000..].iter().fold(0f32, |a, x| a.max(x.abs()));
        assert!(peak < 0.02, "просочилось {peak}");
    }
    #[test]
    fn consumed_tracks_time() {
        let mut s = Sinc::new(1.25);
        s.push(&vec![0.0; 20000]);
        let mut b = vec![0f32; 2000];
        assert_eq!(s.pull(&mut b), 1000);
        assert!((s.consumed() - 1250.0).abs() < 1e-6);
    }
}
