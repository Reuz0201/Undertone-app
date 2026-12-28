//! Что DJ знает о треке. Считается один раз по скачанному файлу. Времена — секунды от начала файла.
use crate::audio::analyzer::fft;
use crate::audio::filters::Biquad;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 4;
pub const RATE: u32 = 22050;
/// Длиннее — это уже сет или подкаст.
pub const MAX_SECS: f64 = 15.0 * 60.0;
/// Столбиков в волне трека для окна DJ.
pub const WAVE: usize = 320;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Analysis {
    pub version: u32,
    pub duration: f64,
    /// 0 — ровного бита нет.
    pub bpm: f64,
    pub confidence: f64,
    /// Fraction of locally salient 8-beat windows supporting the same grid.
    pub grid_stability: f64,
    /// Relative lead of the strongest beat accent over the runner-up.
    pub downbeat_strength: f64,
    /// Какая-нибудь сильная доля; остальные — через 4 удара.
    pub downbeat: f64,
    /// Начало какой-нибудь музыкальной фразы (8 тактов).
    pub phrase: f64,
    /// Где кончается вступление и где начинается концовка.
    pub intro_end: f64,
    pub outro_start: f64,
    /// 0..11 от до, -1 — не определена.
    pub key: i32,
    pub minor: bool,
    /// Громкость, LUFS.
    pub lufs: f64,
    /// Насколько трек «качает», 0..1.
    pub energy: f64,
    pub first_sound: f64,
    pub last_loud: f64,
    /// Волна: пары (низ, остальное) 0..255.
    pub wave: Vec<u8>,
}

impl Analysis {
    pub fn has_beat(&self) -> bool {
        self.bpm.is_finite() && (45.0..=220.0).contains(&self.bpm)
    }
    pub fn reliable_beat(&self)->bool {
        self.has_beat()&&self.confidence>=0.20&&self.grid_stability>=0.65&&self.downbeat.is_finite()
    }
    pub fn reliable_bar(&self)->bool{
        self.reliable_beat()&&self.downbeat_strength>=0.055
    }
    pub fn beat(&self) -> f64 {
        if self.has_beat() { 60.0 / self.bpm } else { 0.5 }
    }
    pub fn bar(&self) -> f64 {
        self.beat() * 4.0
    }
    /// Сетка с шагом step (бит, такт, фраза) от точки origin: ближайшая линия не раньше / не позже t.
    pub fn next_line(origin: f64, step: f64, t: f64) -> f64 {
        origin + ((t - origin) / step - 1e-6).ceil() * step
    }
    pub fn prev_line(origin: f64, step: f64, t: f64) -> f64 {
        origin + ((t - origin) / step + 1e-6).floor() * step
    }
    pub fn camelot(&self) -> String {
        if self.key < 0 { String::new() } else { format!("{}{}", camelot(self.key, self.minor), if self.minor { 'A' } else { 'B' }) }
    }
    pub fn key_name(&self) -> String {
        const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
        if self.key < 0 { String::new() } else { format!("{}{}", N[self.key as usize % 12], if self.minor { "m" } else { "" }) }
    }
}

/// Номер на колесе Камелота 1..12: соседние тональности хорошо сводятся.
pub fn camelot(key: i32, minor: bool) -> i32 {
    let major = if minor { (key + 3) % 12 } else { key };
    ((7 * major) % 12 + 7) % 12 + 1
}
/// 0 — та же тональность, 1 — соседняя, 3 и больше — диссонанс; неизвестная — середина.
pub fn key_distance(a: &Analysis, b: &Analysis) -> f64 {
    if a.key < 0 || b.key < 0 {
        return 1.5;
    }
    let d = (camelot(a.key, a.minor) - camelot(b.key, b.minor)).abs();
    let d = d.min(12 - d) as f64;
    match (a.minor == b.minor, d == 0.0) {
        (true, _) => d,
        (false, true) => 1.0,
        _ => d + 1.5,
    }
}

const FRAME: usize = 1024;

struct Features {
    flux: Vec<f32>,
    low_flux: Vec<f32>,
    low: Vec<f32>,
    rms: Vec<f32>,
}

pub fn analyze(x: &[f32]) -> Analysis {
    let sr = RATE as f64;
    let mut a = Analysis { version: VERSION, duration: x.len() as f64 / sr, key: -1, ..Default::default() };
    a.last_loud = a.duration;
    a.outro_start = a.duration;
    a.lufs = loudness(x);
    a.wave = waveform(x);
    if x.len() < RATE as usize * 4 {
        return a;
    }
    let hop = RATE as usize / 100;
    let fps = sr / hop as f64;
    let f = features(x, hop);
    levels(&f.rms, fps, &mut a);
    tempo(&f, fps, &mut a);
    find_key(x, &mut a);
    if a.has_beat() {
        phrases(&f, fps, &mut a);
    }
    let attacks = f.flux.iter().sum::<f32>() / f.flux.len().max(1) as f32;
    let norm = |v: f64, lo: f64, hi: f64| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    a.energy = 0.45 * norm(a.lufs, -20.0, -6.0) + 0.35 * norm(attacks as f64, 5.0, 45.0) + 0.2 * norm(if a.has_beat() { a.bpm } else { 70.0 }, 75.0, 150.0);
    a.energy = (a.energy * 1000.0).round() / 1000.0;
    a
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (n - 1) as f32).cos()).collect()
}

fn features(x: &[f32], hop: usize) -> Features {
    let n = (x.len() - FRAME) / hop;
    let mut f = Features { flux: vec![0.0; n], low_flux: vec![0.0; n], low: vec![0.0; n], rms: vec![0.0; n] };
    let win = hann(FRAME);
    let half = FRAME / 2;
    let bin = |hz: f64| (hz * FRAME as f64 / RATE as f64) as usize + 1;
    let (low_bin, low_flux_bin) = (bin(150.0), bin(250.0));
    let (mut re, mut im) = (vec![0f32; FRAME], vec![0f32; FRAME]);
    let (mut prev, mut cur) = (vec![0f32; half], vec![0f32; half]);
    for i in 0..n {
        let s = &x[i * hop..i * hop + FRAME];
        f.rms[i] = (s.iter().map(|v| v * v).sum::<f32>() / FRAME as f32).sqrt();
        for k in 0..FRAME {
            re[k] = s[k] * win[k];
        }
        im.fill(0.0);
        fft(&mut re, &mut im);
        for k in 1..half {
            let m2 = re[k] * re[k] + im[k] * im[k];
            cur[k] = (1.0 + 100.0 * m2.sqrt()).ln();
            if k < low_bin {
                f.low[i] += m2;
            }
            let d = cur[k] - prev[k];
            if i > 0 && d > 0.0 {
                f.flux[i] += d;
                if k < low_flux_bin {
                    f.low_flux[i] += d;
                }
            }
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    f
}

/// Скользящее среднее с окном ±half.
fn smooth(v: &[f32], half: usize) -> Vec<f32> {
    let mut acc = vec![0f64; v.len() + 1];
    for (i, x) in v.iter().enumerate() {
        acc[i + 1] = acc[i] + *x as f64;
    }
    (0..v.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(v.len()));
            ((acc[b] - acc[a]) / (b - a) as f64) as f32
        })
        .collect()
}
/// Атаки без медленного фона, нормированы к 1.
fn novelty(v: &[f32], fps: f64) -> Vec<f32> {
    let m = smooth(v, (fps * 0.25) as usize);
    let mut r: Vec<f32> = v.iter().zip(m).map(|(a, b)| (a - b).max(0.0)).collect();
    let max = r.iter().fold(0f32, |a, b| a.max(*b));
    if max > 0.0 {
        r.iter_mut().for_each(|x| *x /= max);
    }
    r
}
/// Средняя величина в точках phase, phase + period, …
fn comb(v: &[f32], phase: f64, period: f64) -> f64 {
    let (mut s, mut n, mut p) = (0f64, 0u32, phase);
    let end = v.len() as f64 - 1.0;
    while p < end {
        if p >= 0.0 {
            let i = p as usize;
            let k = p.fract() as f32;
            s += (v[i] * (1.0 - k) + v[i + 1] * k) as f64;
            n += 1;
        }
        p += period;
    }
    if n == 0 { 0.0 } else { s / n as f64 }
}

fn tempo(f: &Features, fps: f64, a: &mut Analysis) {
    let env = novelty(&f.flux, fps);
    let low = novelty(&f.low_flux, fps);
    let n = env.len();
    let (min_lag, max_lag) = ((fps * 60.0 / 200.0) as usize, (fps * 60.0 / 60.0).ceil() as usize);
    if max_lag >= n / 2 {
        return;
    }
    // автокорреляция атак с мягким предпочтением привычных темпов
    let mut score = vec![0f64; max_lag + 2];
    for lag in min_lag..=max_lag {
        let s: f32 = env[..n - lag].iter().zip(&env[lag..]).map(|(x, y)| x * y).sum();
        let oct = (60.0 * fps / lag as f64 / 120.0).log2();
        score[lag] = s as f64 / (n - lag) as f64 * (-0.5 * oct * oct / 0.81).exp();
    }
    let best = (min_lag..=max_lag).max_by(|x, y| score[*x].total_cmp(&score[*y])).unwrap_or(min_lag);
    if score[best] <= 0.0 {
        return;
    }
    let mut lag = best as f64;
    if best > min_lag && best < max_lag {
        let (y0, y1, y2) = (score[best - 1], score[best], score[best + 1]);
        let d = y0 - 2.0 * y1 + y2;
        if d.abs() > 1e-12 {
            lag += (0.5 * (y0 - y2) / d).clamp(-0.5, 0.5);
        }
    }
    let coarse = 60.0 * fps / lag;
    // точный темп и фаза гребёнкой; бас весит больше — это бочка, а не тарелки на слабых долях
    let pe: Vec<f32> = low.iter().zip(&env).map(|(l, e)| l + 0.3 * e).collect();
    let mut top = (-1.0, coarse, 0.0);
    let mut try_grid = |lo: f64, hi: f64, step: f64, ph: f64| {
        let mut b = lo;
        while b <= hi {
            let period = 60.0 * fps / b;
            let mut p = 0.0;
            while p < period {
                let s = comb(&pe, p, period);
                if s > top.0 {
                    top = (s, b, p);
                }
                p += ph;
            }
            b += step;
        }
        top.1
    };
    let mid = try_grid(coarse * 0.985, coarse * 1.015, 0.04, 1.0);
    try_grid(mid - 0.06, mid + 0.06, 0.01, 0.5);
    let (_, mut bpm, mut phase) = top;

    // уверенность: автокорреляция без среднего на найденном периоде — у шума около нуля
    let mean = env.iter().sum::<f32>() / n as f32;
    let var: f32 = env.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / n as f32;
    if var <= 0.0 {
        return;
    }
    let c = (60.0 * fps / bpm).round() as usize;
    let conf = (c - 1..=c + 1)
        .map(|l| env[..n - l].iter().zip(&env[l..]).map(|(x, y)| (x - mean) * (y - mean)).sum::<f32>() / (n - l) as f32 / var)
        .fold(0f32, f32::max);
    if conf < 0.12 {
        return;
    }

    // сетка «уплывает» к концу трека даже от ошибки в сотую BPM: ловим сдвиг по кускам и выпрямляем прямой
    let period = 60.0 * fps / bpm;
    let beats = ((n as f64 - phase) / period) as usize;
    let (mut sw, mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for seg in 0..beats / 16 {
        let from = phase + (seg * 16) as f64 * period;
        let part = |off: f64| (0..16).map(|k| at(&pe, from + k as f64 * period + off)).sum::<f64>();
        let steps = (period * 0.14 / 0.25) as i32;
        let (off, val) = (-steps..=steps).map(|k| k as f64 * 0.25).map(|o| (o, part(o))).max_by(|x, y| x.1.total_cmp(&y.1)).unwrap_or((0.0, 0.0));
        let x = (seg * 16 + 8) as f64;
        sw += val;
        sx += val * x;
        sy += val * off;
        sxx += val * x * x;
        sxy += val * x * off;
    }
    let det = sw * sxx - sx * sx;
    if beats >= 64 && det > 0.0 {
        let k = (sw * sxy - sx * sy) / det;
        let b = (sy - k * sx) / sw;
        if (k * beats as f64).abs() < period * 0.3 && b.abs() < period * 0.15 {
            bpm = 60.0 * fps / (period + k);
            phase += b;
        }
    }
    let period = 60.0 * fps / bpm;
    // сильная доля — та из четырёх, где бас и атаки громче
    // Compare local peaks against the final fitted grid over separate
    // windows. Flat or syncopated/mutable tempo cannot masquerade as alignment.
    let mut supported=0usize;let mut measured=0usize;
    let beats=((n as f64-phase)/period).max(0.0) as usize;
    for from in (0..beats.saturating_sub(7)).step_by(8){
        let start=phase+from as f64*period;
        let local=|offset:f64|(0..8).map(|k|at(&pe,start+k as f64*period+offset)).sum::<f64>()/8.0;
        let steps=(period*0.25).ceil() as i32;
        let (offset,peak)=(-steps..=steps).map(|k|k as f64).map(|o|(o,local(o))).max_by(|a,b|a.1.total_cmp(&b.1)).unwrap_or((0.0,0.0));
        if peak<0.08{continue;}
        measured+=1;
        if offset.abs()/fps<=0.035 || local(0.0)>=peak*0.88{supported+=1;}
    }
    a.grid_stability=if measured>=2{supported as f64/measured as f64}else{0.0};
    let mut accents=(0..4).map(|k|(k,comb(&f.low,phase+k as f64*period,period*4.0).sqrt()+0.5*comb(&low,phase+k as f64*period,period*4.0))).collect::<Vec<_>>();
    accents.sort_by(|x,y|y.1.total_cmp(&x.1));
    let down=accents[0].0;
    a.downbeat_strength=((accents[0].1-accents[1].1)/accents[0].1.max(1e-9)).clamp(0.0,1.0);
    a.bpm = bpm;
    a.confidence = (conf as f64 * 1000.0).round() / 1000.0;
    // пик потока приходится на момент, когда атака вошла в окно; поправка проверена на синтетике
    a.downbeat = (phase + down as f64 * period) / fps + 0.8 * FRAME as f64 / RATE as f64;
}
fn at(v: &[f32], p: f64) -> f64 {
    if p < 0.0 || p + 1.0 >= v.len() as f64 {
        return 0.0;
    }
    let (i, k) = (p as usize, p.fract() as f32);
    (v[i] * (1.0 - k) + v[i + 1] * k) as f64
}

fn levels(rms: &[f32], fps: f64, a: &mut Analysis) {
    let s = smooth(rms, (fps / 2.0) as usize);
    let mut sorted = s.clone();
    sorted.sort_by(f32::total_cmp);
    let reference = sorted[(s.len() as f64 * 0.7) as usize];
    if reference <= 1e-5 {
        return;
    }
    let first = s.iter().position(|x| *x >= reference * 0.1).unwrap_or(0);
    let last = s.iter().rposition(|x| *x >= reference * 0.5).unwrap_or(s.len() - 1);
    a.first_sound = first as f64 / fps;
    a.last_loud = (last as f64 / fps).min(a.duration);
    a.outro_start = a.last_loud;
}

/// Фразы: где по тактам меняется звучание, там и границы восьмитактов. Из них — вступление и концовка.
fn phrases(f: &Features, fps: f64, a: &mut Analysis) {
    let bar = a.bar();
    let origin = Analysis::next_line(a.downbeat, bar, 0.0);
    a.phrase = origin;
    let bars = ((a.duration - origin) / bar) as usize;
    if bars < 16 {
        return;
    }
    let avg = |v: &[f32], b: usize| {
        let i0 = ((origin + b as f64 * bar) * fps) as usize;
        let i1 = (((origin + (b + 1) as f64 * bar) * fps) as usize).min(v.len());
        if i0 >= i1 { 0.0 } else { v[i0..i1].iter().sum::<f32>() / (i1 - i0) as f32 }
    };
    let norm = |v: Vec<f32>| {
        let mut s = v.clone();
        s.sort_by(f32::total_cmp);
        let r = s[s.len() * 7 / 10].max(1e-6);
        v.into_iter().map(|x| x / r).collect::<Vec<_>>()
    };
    let rms = norm((0..bars).map(|b| avg(&f.rms, b)).collect());
    let low = norm((0..bars).map(|b| avg(&f.low, b).sqrt()).collect());
    let att = norm((0..bars).map(|b| avg(&f.flux, b)).collect());
    let mean = |v: &[f32], i: usize, j: usize| v[i..j.min(v.len())].iter().sum::<f32>() / (j.min(v.len()) - i).max(1) as f32;
    let nov: Vec<f32> = (0..bars)
        .map(|b| {
            if b < 2 || b + 2 > bars {
                return 0.0;
            }
            [&rms, &low, &att].iter().map(|v| (mean(v, b, b + 4) - mean(v, b.saturating_sub(4), b)).abs()).sum()
        })
        .collect();
    let off = (0..8)
        .max_by(|x, y| {
            let s = |o: &usize| nov.iter().skip(*o).step_by(8).sum::<f32>() / ((bars - o) as f32 / 8.0);
            s(x).total_cmp(&s(y)).then(y.cmp(x))
        })
        .unwrap_or(0);
    a.phrase = origin + off as f64 * bar;
    let full = |b: usize| mean(&rms, b, b + 4) >= 0.72 && mean(&low, b, b + 4) >= 0.5;
    let marks: Vec<usize> = (off % 4..bars.saturating_sub(3)).step_by(4).collect();
    let time = |b: usize| origin + b as f64 * bar;
    if let Some(b) = marks.iter().copied().find(|b| full(*b)) {
        if time(b) < a.duration * 0.45 {
            a.intro_end = time(b);
        }
    }
    if let Some(b) = marks.iter().rev().copied().find(|b| full(*b)) {
        let end = time(b + 4);
        if end > a.duration * 0.5 {
            a.outro_start = end.min(a.last_loud);
        }
    }
}

/// Тональность: хрома и профили Крумхансла — Кесслера.
fn find_key(x: &[f32], a: &mut Analysis) {
    const N: usize = 4096;
    const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let win = hann(N);
    let class: Vec<Option<usize>> = (0..N / 2)
        .map(|k| {
            let f = k as f64 * RATE as f64 / N as f64;
            (55.0..=2000.0).contains(&f).then(|| (69.0 + 12.0 * (f / 440.0).log2()).round().rem_euclid(12.0) as usize)
        })
        .collect();
    let (mut re, mut im) = (vec![0f32; N], vec![0f32; N]);
    let mut chroma = [0f64; 12];
    let mut start = 0;
    while start + N <= x.len() {
        for k in 0..N {
            re[k] = x[start + k] * win[k];
        }
        im.fill(0.0);
        fft(&mut re, &mut im);
        let mut fr = [0f64; 12];
        for k in 1..N / 2 {
            if let Some(c) = class[k] {
                fr[c] += (re[k] * re[k] + im[k] * im[k]).sqrt() as f64;
            }
        }
        let total: f64 = fr.iter().sum();
        // у каждого окна равный вес: громкий припев не перевешивает всё остальное
        if total > 1e-6 {
            chroma.iter_mut().zip(fr).for_each(|(c, v)| *c += v / total);
        }
        start += N * 2;
    }
    let corr = |p: &[f64; 12], root: usize| {
        let (ma, mb) = (chroma.iter().sum::<f64>() / 12.0, p.iter().sum::<f64>() / 12.0);
        let (mut n, mut da, mut db) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (u, v) = (chroma[(i + root) % 12] - ma, p[i] - mb);
            n += u * v;
            da += u * u;
            db += v * v;
        }
        if da <= 0.0 { 0.0 } else { n / (da * db).sqrt() }
    };
    let best = (0..24).map(|i| (i, corr(if i < 12 { &MAJOR } else { &MINOR }, i % 12))).max_by(|x, y| x.1.total_cmp(&y.1));
    if let Some((i, r)) = best.filter(|b| b.1 >= 0.3) {
        let _ = r;
        a.key = (i % 12) as i32;
        a.minor = i >= 12;
    }
}

/// Громкость по BS.1770 (K-взвешивание, пороги −70 и −10): по ней выравниваем треки всех сервисов.
pub fn loudness(x: &[f32]) -> f64 {
    let (mut shelf, mut hp) = (Biquad::default(), Biquad::default());
    shelf.highshelf(RATE as f32, 1681.0, 4.0);
    hp.highpass(RATE as f32, 38.0, 0.5);
    let step = RATE as usize / 10;
    let mut e: Vec<f64> = Vec::with_capacity(x.len() / step + 1);
    for c in x.chunks(step) {
        e.push(c.iter().map(|v| hp.run(shelf.run(*v, 0), 0) as f64).map(|v| v * v).sum::<f64>() / c.len() as f64);
    }
    let blocks: Vec<f64> = e.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect();
    // моно-сумма двух одинаковых каналов: у стерео громкость на 3 дБ выше
    let l = |p: f64| -0.691 + 10.0 * (p * 2.0).max(1e-12).log10();
    let mean = |v: &[f64]| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 };
    let g1: Vec<f64> = blocks.into_iter().filter(|p| l(*p) > -70.0).collect();
    let rel = l(mean(&g1)) - 10.0;
    let g2: Vec<f64> = g1.into_iter().filter(|p| l(*p) > rel).collect();
    (l(mean(&g2)).max(-70.0) * 10.0).round() / 10.0
}

fn waveform(x: &[f32]) -> Vec<u8> {
    let mut lp = Biquad::default();
    lp.lowpass(RATE as f32, 180.0, 0.7);
    let n = x.len().div_ceil(WAVE).max(1);
    let mut v: Vec<(f32, f32)> = x
        .chunks(n)
        .map(|c| {
            let (mut l, mut h) = (0f32, 0f32);
            for s in c {
                let b = lp.run(*s, 0);
                l += b * b;
                h += (s - b) * (s - b);
            }
            ((l / c.len() as f32).sqrt(), (h / c.len() as f32).sqrt())
        })
        .collect();
    v.resize(WAVE, (0.0, 0.0));
    let max = v.iter().fold(1e-6f32, |m, p| m.max(p.0).max(p.1));
    v.iter().flat_map(|p| [p.0, p.1]).map(|s| ((s / max).sqrt() * 255.0) as u8).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Синтетический трек: бочка на каждый удар (первая доля громче), тарелки, аккорд; вступление без баса.
    pub fn song(bpm: f64, start: f64, bars: usize, intro: usize, outro: usize, root: i32, minor: bool) -> Vec<f32> {
        let sr = RATE as f64;
        let beat = 60.0 / bpm;
        let n = ((start + bars as f64 * 4.0 * beat + 0.5) * sr) as usize;
        let mut x = vec![0f32; n];
        let mut seed = 1u32;
        for b in 0..bars * 4 {
            let bar = b / 4;
            let full = bar >= intro && bar < bars - outro;
            let t0 = start + b as f64 * beat;
            let mut add = |at: f64, len: f64, f: &mut dyn FnMut(f64) -> f64| {
                let i0 = (at * sr) as usize;
                for i in 0..(len * sr) as usize {
                    if let Some(s) = x.get_mut(i0 + i) {
                        *s += f(i as f64 / sr) as f32;
                    }
                }
            };
            if full {
                let g = if b % 4 == 0 { 0.75 } else { 0.5 };
                add(t0, 0.16, &mut |t| (TAU * (52.0 * t + 6.0 * (1.0 - (-30.0 * t).exp()) / 3.0)).sin() * (-14.0 * t).exp() * g);
            }
            for k in [0.0, 0.5] {
                add(t0 + k * beat, 0.03, &mut |t| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed as f64 / u32::MAX as f64 - 0.5) * (-120.0 * t).exp() * if k == 0.0 { 0.12 } else { 0.2 }
                });
            }
            let third = if minor { 3 } else { 4 };
            let pad = if full { 0.05 } else { 0.02 };
            for semi in [0, third, 7, 12] {
                let f = 261.63 * 2f64.powf((root + semi) as f64 / 12.0);
                add(t0, beat, &mut |t| (TAU * f * (t0 + t)).sin() * pad);
            }
        }
        x
    }

    fn grid_error(a: &Analysis, bpm: f64, start: f64, t: f64) -> f64 {
        let bar = 240.0 / bpm;
        let real = Analysis::prev_line(start, bar, t);
        let mine = Analysis::next_line(a.downbeat, a.bar(), real - a.bar() / 2.0);
        (mine - real).abs()
    }

    #[test]
    fn tempo_and_downbeat_stay_tight_to_the_end() {
        for (bpm, start) in [(120.0, 0.37), (127.93, 1.1), (140.5, 0.05), (92.3, 0.8), (174.0, 0.2)] {
            let a = analyze(&song(bpm, start, 64, 8, 8, 0, false));
            let r = a.bpm / bpm;
            assert!([0.5, 1.0, 2.0].iter().any(|k| (r / k - 1.0).abs() < 0.0008), "{bpm}: {}", a.bpm);
            if (r - 1.0).abs() < 0.001 {
                for t in [start + 10.0, a.duration * 0.5, a.duration - 10.0] {
                    let e = grid_error(&a, bpm, start, t);
                    assert!(e < 0.02, "{bpm} BPM на {t:.0} с: сильная доля мимо на {e:.3} с");
                }
            }
        }
    }
    #[test]
    fn finds_intro_and_outro() {
        let a = analyze(&song(124.0, 0.5, 64, 16, 8, 9, true));
        let bar = 240.0 / 124.0;
        assert!((a.intro_end - (0.5 + 16.0 * bar)).abs() < bar * 0.6, "вступление до {}", a.intro_end);
        assert!((a.outro_start - (0.5 + 56.0 * bar)).abs() < bar * 4.1, "концовка с {}", a.outro_start);
    }
    #[test]
    fn key_is_right() {
        for (root, minor) in [(0, false), (9, true), (5, false), (2, true)] {
            let a = analyze(&song(120.0, 0.1, 32, 0, 0, root, minor));
            assert_eq!((a.key, a.minor), (root, minor), "{}", a.key_name());
        }
    }
    #[test]
    fn noise_and_silence_have_no_beat() {
        let mut s = 7u32;
        let noise: Vec<f32> = (0..RATE * 30)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s as f32 / u32::MAX as f32 - 0.5) * 0.3
            })
            .collect();
        assert!(!analyze(&noise).has_beat());
        assert!(!analyze(&vec![0.0; RATE as usize * 20]).has_beat());
        assert!(!analyze(&[0.1; 100]).has_beat());
    }
    #[test]
    fn loudness_follows_level() {
        let tone = |g: f32| (0..RATE * 5).map(|i| (i as f32 * 1000.0 / RATE as f32 * std::f32::consts::TAU).sin() * g).collect::<Vec<_>>();
        let (a, b) = (loudness(&tone(0.5)), loudness(&tone(0.25)));
        assert!((a - b - 6.0).abs() < 0.2, "{a} {b}");
        // синус 1 кГц в обоих каналах на −6 дБFS — около −6 LUFS
        assert!((a + 6.0).abs() < 1.2, "{a}");
    }
    #[test]
    fn camelot_wheel() {
        let k = |key, minor| Analysis { key, minor, ..Default::default() };
        assert_eq!((k(0, false).camelot(), k(9, true).camelot(), k(7, false).camelot()), ("8B".into(), "8A".into(), "9B".into()));
        assert_eq!(key_distance(&k(0, false), &k(9, true)), 1.0);
        assert_eq!(key_distance(&k(0, false), &k(7, false)), 1.0);
        assert!(key_distance(&k(0, false), &k(6, false)) >= 5.0);
    }
    #[test]
    fn grid_quality_steady_vs_tempo_change(){
        let x=song(124.0,0.37,48,4,4,0,false);
        let a=analyze(&x);
        println!("steady: BPM={:.4}, confidence={:.3}, stability={:.3}, downbeat={:.3}",a.bpm,a.confidence,a.grid_stability,a.downbeat_strength);
        assert!(a.reliable_beat()&&a.reliable_bar());
        let mut changed=song(124.0,0.37,24,0,0,0,false);
        changed.extend(song(137.0,0.14,24,0,0,0,false));
        let b=analyze(&changed);
        println!("changed: BPM={:.4}, confidence={:.3}, stability={:.3}, downbeat={:.3}",b.bpm,b.confidence,b.grid_stability,b.downbeat_strength);
        assert!(!b.reliable_beat() || !b.reliable_bar());
    }
}
