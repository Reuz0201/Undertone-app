//! Вывод звука (cpal: WASAPI на Windows, AAudio на Android). Поток устройства ничего не считает:
//! берёт готовое из кольца, применяет громкость и плавную паузу.
use super::analyzer::Analyzer;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// Общее между потоком устройства, счётным потоком и приложением.
#[derive(Default)]
pub struct Shared {
    pub playing: AtomicBool,
    /// Громкость 0..1 (биты f32), уже с кривой.
    pub volume: AtomicU32,
    pub rate: AtomicU32,
    /// Кадров записано в кольцо / прозвучало.
    pub written: AtomicU64,
    pub consumed: AtomicU64,
    /// Всё до этого кадра выбросить (перемотка).
    pub flush_to: AtomicU64,
    /// Задержка самого устройства, мкс.
    pub latency_us: AtomicU64,
    pub viz: AtomicBool,
    pub analyzer: Analyzer,
}

pub enum Cmd {
    /// Открыть устройство (None — системное по умолчанию).
    Open(Option<String>),
    Wake,
    Sleep,
    Quit,
}
pub enum Event {
    /// Открылось: частота, куда писать, имя.
    Ready { rate: u32, ring: rtrb::Producer<f32>, name: String, first: bool },
    Failed(String),
}

/// На Android маршрут выбирает система. В её списке одни наушники записаны дважды: для музыки (A2DP) и для
/// звонков (SCO, моно 8–16 кГц), там же микрофоны. Привязка к такому «устройству» портит звук.
const ROUTED_BY_SYSTEM: bool = cfg!(target_os = "android");

pub fn devices() -> Vec<String> {
    if ROUTED_BY_SYSTEM {
        return vec![];
    }
    let host = cpal::default_host();
    let mut v: Vec<String> = host.output_devices().into_iter().flatten().filter_map(|d| d.name().ok()).collect();
    v.dedup();
    v
}
pub fn default_name() -> Option<String> {
    cpal::default_host().default_output_device()?.name().ok()
}

pub fn spawn(shared: Arc<Shared>, on: impl Fn(Event) + Send + 'static) -> mpsc::Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("ut-output".into()).spawn(move || {
        let mut stream: Option<cpal::Stream> = None;
        let mut want: Option<String> = None;
        let mut name = String::new();
        let (mut opened, mut awake) = (false, false);
        let broken = Arc::new(AtomicBool::new(false));
        loop {
            // раз в 2 с смотрим, не сменилось ли системное устройство; в покое поток спит
            let cmd = if awake && stream.is_some() {
                match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(c) => Some(c),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => return,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            };
            let reopen = match cmd {
                Some(Cmd::Open(d)) => {
                    want = d;
                    awake = true;
                    true
                }
                Some(Cmd::Wake) => {
                    awake = true;
                    match &stream {
                        Some(s) if !broken.load(Relaxed) => s.play().is_err(),
                        _ => true,
                    }
                }
                Some(Cmd::Sleep) => {
                    awake = false;
                    if let Some(s) = &stream {
                        let _ = s.pause();
                    }
                    false
                }
                Some(Cmd::Quit) => return,
                None => broken.load(Relaxed) || (!cfg!(target_os = "android") && want.is_none() && default_name().is_some_and(|n| n != name)),
            };
            if !reopen {
                continue;
            }
            drop(stream.take());
            broken.store(false, Relaxed);
            match open(&shared, want.as_deref(), broken.clone()) {
                Ok((s, rate, ring, n)) => {
                    let play = s.play();
                    name = n.clone();
                    stream = Some(s);
                    if let Err(e) = play {
                        on(Event::Failed(e.to_string()));
                        continue;
                    }
                    on(Event::Ready { rate, ring, name: n, first: !opened });
                    opened = true;
                }
                Err(e) => {
                    crate::util::warn(format!("Устройство вывода: {e}"));
                    on(Event::Failed(e));
                }
            }
        }
    });
    tx
}

type Opened = (cpal::Stream, u32, rtrb::Producer<f32>, String);

fn open(shared: &Arc<Shared>, want: Option<&str>, broken: Arc<AtomicBool>) -> Result<Opened, String> {
    let host = cpal::default_host();
    let chosen = want.filter(|_| !ROUTED_BY_SYSTEM).and_then(|w| host.output_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == w)));
    let dev = chosen.or_else(|| host.default_output_device()).ok_or("нет устройства вывода звука")?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    let rate = cfg.sample_rate().0;
    // полсекунды стерео; на Android секунда: Bluetooth забирает звук крупными порциями
    let (tx, rx) = rtrb::RingBuffer::new(rate as usize * if ROUTED_BY_SYSTEM { 2 } else { 1 });
    shared.rate.store(rate, Relaxed);
    let mut c = cfg.config();
    if ROUTED_BY_SYSTEM {
        c.buffer_size = cpal::BufferSize::Fixed(rate / 8); // 125 мс, чтобы не заикалось в фоне
    }
    use cpal::SampleFormat as F;
    let stream = match cfg.sample_format() {
        F::F32 => build::<f32>(&dev, &c, rx, shared, broken),
        F::I16 => build::<i16>(&dev, &c, rx, shared, broken),
        F::I32 => build::<i32>(&dev, &c, rx, shared, broken),
        F::U16 => build::<u16>(&dev, &c, rx, shared, broken),
        F::U8 => build::<u8>(&dev, &c, rx, shared, broken),
        F::F64 => build::<f64>(&dev, &c, rx, shared, broken),
        f => return Err(format!("формат {f} не поддерживается")),
    }?;
    Ok((stream, rate, tx, dev.name().unwrap_or_default()))
}

fn build<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    mut ring: rtrb::Consumer<f32>,
    sh: &Arc<Shared>,
    broken: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    let (ch, rate) = (cfg.channels as usize, cfg.sample_rate.0);
    let sh = sh.clone();
    let mut mix: Vec<f32> = vec![];
    let (mut level, mut fade) = (0f32, 0f32);
    let step = 1.0 / (rate as f32 * 0.012); // 12 мс — пауза без щелчка
    let callback = move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
        let ts = info.timestamp();
        if let Some(d) = ts.playback.duration_since(&ts.callback) {
            sh.latency_us.store(d.as_micros().min(500_000) as u64, Relaxed);
        }
        let frames = out.len() / ch;
        // перемотали — старое больше не нужно
        let (mut pos, flush) = (sh.consumed.load(Relaxed), sh.flush_to.load(Acquire));
        if pos < flush {
            let n = ((flush - pos) as usize * 2).min(ring.slots() & !1);
            if let Ok(c) = ring.read_chunk(n) {
                c.commit_all();
                pos += n as u64 / 2;
                sh.consumed.store(pos, Relaxed);
            }
        }
        let playing = sh.playing.load(Relaxed);
        mix.clear();
        mix.resize(frames * 2, 0.0);
        if playing || fade > 0.0 {
            let n = (frames * 2).min(ring.slots() & !1);
            if let Ok(c) = ring.read_chunk(n) {
                let (a, b) = c.as_slices();
                mix[..a.len()].copy_from_slice(a);
                mix[a.len()..n].copy_from_slice(b);
                c.commit_all();
                sh.consumed.store(pos + n as u64 / 2, Relaxed);
            }
            if n < frames * 2 {
                fade = 0.0; // данных не хватило — войдём обратно плавно
            }
        }
        if sh.viz.load(Relaxed) {
            sh.analyzer.write(&mix, rate);
        }
        let vol = f32::from_bits(sh.volume.load(Relaxed));
        let to = if playing { 1.0 } else { 0.0 };
        for (o, f) in out.chunks_exact_mut(ch).zip(mix.chunks_exact(2)) {
            level += (vol - level) * 0.004;
            fade = if fade < to { (fade + step).min(to) } else { (fade - step).max(to) };
            let g = level * fade;
            match o {
                [m] => *m = T::from_sample((f[0] + f[1]) * 0.5 * g),
                [l, r, rest @ ..] => {
                    *l = T::from_sample(f[0] * g);
                    *r = T::from_sample(f[1] * g);
                    rest.fill(T::from_sample(0.0));
                }
                [] => {}
            }
        }
    };
    let err = move |e: cpal::StreamError| {
        crate::util::warn(format!("Поток вывода: {e}"));
        broken.store(true, Relaxed);
    };
    dev.build_output_stream(cfg, callback, err, None).map_err(|e| e.to_string())
}
