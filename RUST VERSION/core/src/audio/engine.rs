//! Движок: принимает команды приложения, считает звук наперёд и сообщает о событиях.
use super::deck::Deck;
use super::filters::{limit, Equalizer};
use super::fx::{Fx, FxParams};
use super::mixer::Mixer;
use super::output::{self, Cmd, Shared};
use super::source::TrackSource;
use super::Flow;
use crate::dj::planner::Transition;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    Ended,
    /// Подготовленный трек стал текущим (id).
    Advanced(String),
    /// Файл не декодируется (битый) или оборвалась закачка.
    TrackFailed(String),
    /// Нет устройства вывода — с файлом всё в порядке.
    OutputFailed(String),
    DeviceChanged(String),
    Buffering(bool),
}

struct Core {
    mixer: Option<Mixer>,
    ring: Option<rtrb::Producer<f32>>,
    rate: u32,
    fx: Fx,
    fx_params: FxParams,
    eq: Equalizer,
    eq_params: (bool, Vec<f32>),
    ended: bool,
    starved: bool,
    /// События, привязанные к кадру: сообщаем, когда звук действительно до них дошёл.
    later: Vec<(u64, EngineEvent)>,
    device: String,
}

pub struct Engine {
    core: Mutex<Core>,
    pub shared: Arc<Shared>,
    out: mpsc::Sender<Cmd>,
    worker: std::thread::Thread,
    level: Mutex<(f32, bool)>,
    asleep: AtomicBool,
    quit: AtomicBool,
}

const BLOCK: usize = 1024;
/// Держим готовым столько звука: хватает пережить занятый процессор, а просыпаться — редко.
const AHEAD: f64 = if cfg!(target_os = "android") { 0.5 } else { 0.22 };

impl Engine {
    pub fn new(on: impl Fn(EngineEvent) + Send + Sync + 'static) -> Arc<Engine> {
        let shared = Arc::new(Shared::default());
        shared.rate.store(48000, Relaxed);
        let on = Arc::new(on);
        let (etx, erx) = mpsc::channel::<output::Event>();
        let out = output::spawn(shared.clone(), move |e| {
            let _ = etx.send(e);
        });
        let (ttx, trx) = mpsc::channel::<Arc<Engine>>();
        let on2 = on.clone();
        let handle = std::thread::Builder::new()
            .name("ut-render".into())
            .spawn(move || {
                let Ok(engine) = trx.recv() else { return };
                let weak = Arc::downgrade(&engine);
                drop(engine);
                let mut buf = vec![0f32; BLOCK * 2];
                while let Some(e) = weak.upgrade() {
                    if e.quit.load(Relaxed) {
                        return;
                    }
                    let wait = e.tick(&mut buf, &*on2);
                    drop(e);
                    match wait {
                        Some(d) => std::thread::park_timeout(d),
                        None => std::thread::park(),
                    }
                }
            })
            .expect("поток звука");
        let engine = Arc::new(Engine {
            core: Mutex::new(Core {
                mixer: None,
                ring: None,
                rate: 48000,
                fx: Fx::new(48000),
                fx_params: FxParams::default(),
                eq: Equalizer::new(),
                eq_params: (false, vec![0.0; 10]),
                ended: false,
                starved: false,
                later: vec![],
                device: String::new(),
            }),
            shared,
            out,
            worker: handle.thread().clone(),
            level: Mutex::new((0.7, false)),
            asleep: AtomicBool::new(true),
            quit: AtomicBool::new(false),
        });
        let _ = ttx.send(engine.clone());
        let weak = Arc::downgrade(&engine);
        let _ = std::thread::Builder::new().name("ut-events".into()).spawn(move || {
            while let Ok(ev) = erx.recv() {
                let Some(e) = weak.upgrade() else { return };
                match ev {
                    output::Event::Ready { rate, ring, name, first } => {
                        e.output_ready(rate, ring, name.clone());
                        if !first {
                            on(EngineEvent::DeviceChanged(name));
                        }
                    }
                    output::Event::Failed(m) => {
                        e.shared.playing.store(false, Relaxed);
                        e.asleep.store(true, Relaxed);
                        e.core.lock().ring = None;
                        on(EngineEvent::OutputFailed(m));
                    }
                }
            }
        });
        engine
    }

    fn output_ready(&self, rate: u32, ring: rtrb::Producer<f32>, name: String) {
        let mut c = self.core.lock();
        // несыгранное из старого кольца пропало — возвращаемся туда, где звук оборвался
        let heard = self.position_in(&c);
        c.device = name;
        c.ring = Some(ring);
        let w = self.shared.written.load(Relaxed);
        self.shared.consumed.store(w, Relaxed);
        self.shared.flush_to.store(w, Release);
        let changed = c.rate != rate;
        c.rate = rate;
        if changed {
            c.fx = Fx::new(rate);
        }
        if let Some(m) = &mut c.mixer {
            m.set_out_rate(rate);
            if m.progress < 0.0 && !m.has_next() && heard > 0.05 {
                m.cur.seek(heard);
            }
        }
        drop(c);
        self.worker.unpark();
    }

    /// Один шаг счётного потока. Возвращает, сколько можно спать (None — пока не разбудят).
    fn tick(&self, buf: &mut [f32], on: &(dyn Fn(EngineEvent) + Send + Sync)) -> Option<Duration> {
        let mut events = vec![];
        let wait = {
            let mut guard = self.core.lock();
            let c = &mut *guard;
            let heard = self.shared.consumed.load(Relaxed);
            c.later.retain(|(at, e)| {
                let due = heard >= *at;
                if due {
                    events.push(e.clone());
                }
                !due
            });
            let playing = self.shared.playing.load(Relaxed);
            let idle = if c.later.is_empty() { None } else { Some(Duration::from_millis(15)) };
            match (&mut c.mixer, &mut c.ring) {
                (Some(m), Some(ring)) if playing && !c.ended => {
                    let fill = ring.buffer().capacity() - ring.slots();
                    let secs = fill as f64 / 2.0 / c.rate as f64;
                    if secs >= AHEAD || ring.slots() < buf.len() {
                        Some(Duration::from_secs_f64((secs - AHEAD * 0.45).clamp(0.005, 0.2)))
                    } else {
                        let (mut advanced, mut flow, mut failed) = (None, Flow::More, None);
                        let n = c.fx.run(buf, c.fx_params, |b| match m.render(b) {
                            Ok(r) => {
                                advanced = r.advanced.or(advanced.take());
                                flow = r.flow;
                                r.frames
                            }
                            Err(e) => {
                                failed = Some(e);
                                0
                            }
                        });
                        c.eq.set(c.rate, c.eq_params.0, &c.eq_params.1);
                        let out = &mut buf[..n * 2];
                        c.eq.run(out);
                        limit(out);
                        if let Ok(mut chunk) = ring.write_chunk(n * 2) {
                            let (a, b) = chunk.as_mut_slices();
                            a.copy_from_slice(&out[..a.len()]);
                            b.copy_from_slice(&out[a.len()..]);
                            chunk.commit_all();
                        }
                        let at = self.shared.written.fetch_add(n as u64, AcqRel) + n as u64;
                        if let Some(k) = advanced {
                            c.later.push((at, EngineEvent::Advanced(k)));
                        }
                        let starved = flow == Flow::Starved;
                        if starved != c.starved {
                            c.starved = starved;
                            events.push(EngineEvent::Buffering(starved));
                        }
                        if let Some(e) = failed {
                            c.ended = true;
                            c.later.push((at, EngineEvent::TrackFailed(e)));
                        } else if flow == Flow::End && n < BLOCK {
                            c.ended = true;
                            c.later.push((at, EngineEvent::Ended));
                        }
                        Some(if starved { Duration::from_millis(60) } else { Duration::ZERO })
                    }
                }
                _ => idle,
            }
        };
        events.into_iter().for_each(on);
        wait
    }

    // ────────── управление ──────────

    /// Ставит трек вместо текущего. Сам не начинает играть.
    pub fn load(&self, src: TrackSource, key: &str, gain: f32, start: f64) {
        let mut c = self.core.lock();
        let mut d = Deck::new(src, key.into(), gain, c.rate);
        if start > 0.05 {
            d.seek(start);
        }
        let rate = c.rate;
        c.mixer = Some(Mixer::new(d, rate));
        c.ended = false;
        c.starved = false;
        c.later.clear();
        c.fx.flush();
        self.flush();
    }
    fn flush(&self) {
        self.shared.flush_to.store(self.shared.written.load(Relaxed), Release);
    }
    /// Следующий трек с планом перехода. false — поздно или не к чему.
    pub fn prepare(&self, src: TrackSource, key: &str, gain: f32, plan: Transition,outgoing:Option<crate::dj::stems::StemSources>,incoming:Option<crate::dj::stems::StemSources>) -> bool {
        let mut c = self.core.lock();
        let rate = c.rate;
        if c.ended {
            return false;
        }
        let Some(m) = &mut c.mixer else { return false };
        if plan.length > 0.0 && plan.cut && m.cur.time() > plan.mix_out - 0.05 {
            return false;
        }
        m.set_next(Deck::new(src, key.into(), gain, rate), plan,outgoing,incoming);
        true
    }
    pub fn stems_active(&self)->bool{self.core.lock().mixer.as_ref().is_some_and(|m|m.stems_active())}
    pub fn cancel_next(&self) {
        let mut c = self.core.lock();
        // уже звучат оба — отменять поздно, слышен был бы обрыв
        if let Some(m) = c.mixer.as_mut().filter(|m| m.progress < 0.0) {
            m.cancel_next();
        }
    }
    pub fn play(&self) {
        self.shared.playing.store(true, Relaxed);
        if self.asleep.swap(false, Relaxed) {
            let _ = self.out.send(Cmd::Wake);
        }
        self.worker.unpark();
    }
    pub fn pause(&self) {
        self.shared.playing.store(false, Relaxed);
    }
    /// Давно тихо — отпускаем устройство: ни процессор, ни звуковая карта не работают вхолостую.
    pub fn sleep(&self) {
        if !self.shared.playing.load(Relaxed) && !self.asleep.swap(true, Relaxed) {
            let _ = self.out.send(Cmd::Sleep);
        }
    }
    pub fn stop(&self) {
        self.pause();
        let mut c = self.core.lock();
        c.mixer = None;
        c.later.clear();
        self.flush();
    }
    pub fn seek(&self, secs: f64) {
        let mut c = self.core.lock();
        let Some(m) = &mut c.mixer else { return };
        let secs = secs.clamp(0.0, (m.cur.src.duration - 0.2).max(0.0));
        m.seek(secs);
        c.ended = false;
        c.later.clear();
        c.fx.flush();
        self.flush();
        drop(c);
        self.worker.unpark();
    }

    // ────────── состояние ──────────

    fn position_in(&self, c: &Core) -> f64 {
        let Some(m) = &c.mixer else { return 0.0 };
        let sh = &self.shared;
        let queued = sh.written.load(Relaxed).saturating_sub(sh.consumed.load(Relaxed).max(sh.flush_to.load(Relaxed))) as f64 / c.rate as f64;
        let latency = if sh.playing.load(Relaxed) { sh.latency_us.load(Relaxed) as f64 / 1e6 } else { 0.0 };
        let speed = c.fx_params.speed as f64 * m.cur.rate();
        (m.cur.time() - c.fx.lag() - (queued + latency) * speed).max(0.0)
    }
    /// То, что сейчас слышно, — с поправкой на всё, что ещё лежит в буферах.
    pub fn position(&self) -> f64 {
        self.position_in(&self.core.lock())
    }
    pub fn duration(&self) -> f64 {
        self.core.lock().mixer.as_ref().map(|m| m.cur.src.duration).unwrap_or(0.0)
    }
    pub fn buffered(&self) -> f64 {
        self.core.lock().mixer.as_ref().map(|m| m.cur.src.buffered()).unwrap_or(0.0)
    }
    pub fn loaded(&self) -> bool {
        self.core.lock().mixer.is_some()
    }
    /// (идёт переход 0..1 или -1, подготовлен ли следующий, скорость текущего).
    pub fn mix_state(&self) -> (f64, Option<String>, f64) {
        let c = self.core.lock();
        c.mixer.as_ref().map(|m| (m.progress, m.next_key().map(String::from), m.cur.rate())).unwrap_or((-1.0, None, 1.0))
    }
    pub fn device_name(&self) -> String {
        let n = self.core.lock().device.clone();
        if n.is_empty() { output::default_name().unwrap_or_default() } else { n }
    }

    // ────────── настройки ──────────

    pub fn set_volume(&self, v: f64, muted: bool) {
        *self.level.lock() = (v as f32, muted);
        // кубическая кривая: ползунок на слух линейный
        let g = if muted { 0.0 } else { (v as f32).clamp(0.0, 1.0).powi(3) };
        self.shared.volume.store(g.to_bits(), Relaxed);
    }
    pub fn set_gain(&self, g: f32) {
        if let Some(m) = &mut self.core.lock().mixer {
            m.cur.gain = g;
        }
    }
    pub fn set_eq(&self, enabled: bool, gains: &[f32]) {
        self.core.lock().eq_params = (enabled, gains.to_vec());
    }
    pub fn set_fx(&self, p: FxParams) {
        self.core.lock().fx_params = p;
    }
    pub fn set_device(&self, name: Option<String>) {
        self.asleep.store(false, Relaxed);
        let _ = self.out.send(Cmd::Open(name));
    }
    pub fn set_viz(&self, on: bool) {
        self.shared.viz.store(on, Relaxed);
        if !on {
            self.shared.analyzer.clear();
        }
    }
    pub fn close(&self) {
        self.stop();
        self.quit.store(true, Relaxed);
        self.worker.unpark();
        let _ = self.out.send(Cmd::Quit);
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until && self.core.is_locked() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
