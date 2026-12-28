//! Приложение целиком, без единой строчки про окна: состояние, очередь, воспроизведение и все интеграции.
//! Интерфейс говорит с ним двумя способами: call(метод, аргументы) и события через Host::emit.
mod account;
mod call;
mod dj;
mod extras;
mod library;
mod play;
mod social;
mod spotify;
mod update;

use crate::api::http::Refresh;
use crate::api::{auth, soundcloud, spotify as sp, yandex, Kind, Service};
use crate::audio::engine::{Engine, EngineEvent};
use crate::audio::fx::FxParams;
use crate::cache::AudioCache;
use crate::discord::Discord;
use crate::dj::planner::Transition;
use crate::dj::store::DjStore;
use crate::envfile::{EnvFile, SharedEnv, TokenStore};
use crate::friends::{Friends, Room};
use crate::local::LocalLibrary;
use crate::models::*;
use crate::palette::Palette;
use crate::queue::{Queue, Source};
use crate::remote::Remote;
use crate::settings::Settings;
use crate::store::{self, HistoryEntry, Offline, PlayStats};
use crate::util::*;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Что даёт оболочка: окна, браузер, перезапуск. В тестах и на dev-сервере — пустышки.
pub trait Host: Send + Sync + 'static {
    fn emit(&self, event: &str, data: Value);
    fn open_url(&self, url: &str);
    /// Невидимое окно со встроенным плеером Spotify. false — здесь его не бывает (Android).
    fn spotify_window(&self, _open: bool) -> bool {
        false
    }
    /// Закрыться и запустить заново с этими ключами.
    fn restart(&self, _args: Vec<String>) {}
    fn platform(&self) -> &'static str {
        std::env::consts::OS
    }
    /// Открыть системную установку apk (только Android).
    fn install_apk(&self, _file: &std::path::Path) -> Result<(), String> {
        Err("здесь apk не ставятся".into())
    }
    /// Сейчас играет — для Windows/Android (клавиши, шторка), трея, мини-плеера.
    fn now_playing(&self, _np: &NowPlaying) {}
    fn setting_changed(&self, _key: &str, _s: &Settings) {}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NowPlaying {
    pub track: Option<Track>,
    pub playing: bool,
    pub liked: bool,
    pub position: f64,
    pub duration: f64,
}

// что изменилось с прошлой отправки в интерфейс
pub const STATE: u32 = 1;
pub const QUEUE: u32 = 2;
pub const FRIENDS: u32 = 4;
pub const OFFLINE: u32 = 8;
pub const ACCOUNT: u32 = 16;
// что пора записать на диск
const SAVE_SETTINGS: u32 = 1;
const SAVE_LIBRARY: u32 = 2;
const SAVE_HISTORY: u32 = 4;
const SAVE_STATS: u32 = 8;
const SAVE_SESSION: u32 = 16;
const SAVE_DJ: u32 = 32;

pub(crate) struct Wave {
    session: String,
    batch: Option<String>,
    key: String,
    fetching: bool,
}
pub(crate) struct Prepared {
    id: String,
    plan: Transition,
    dj: bool,
    announced: bool,
}
#[derive(Default)]
pub(crate) struct DjState {
    stem_bindings: HashMap<String,crate::dj::stems::StemBinding>,
    stem_pending: Option<String>,
    stem_nonce:u64,
    stem_error: Option<String>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    ordered_for: String,
    /// «Свести сейчас»: с какого момента ждём готовности следующего.
    now: Option<Instant>,
}
#[derive(Default)]
pub(crate) struct RoomState {
    inside: bool,
    /// Применяем чужое состояние — свои изменения не шлём.
    applying: bool,
    pending: Option<(Room, Instant)>,
    wait_end_of: Option<String>,
    drift: Option<f64>,
    suggested: HashMap<String, String>,
    last_reaction: Option<Instant>,
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sleep {
    At(Instant),
    TrackEnd,
}

#[derive(Default)]
pub(crate) struct St {
    settings: Settings,
    service: Option<Kind>,
    api: Option<Service>,
    account: Option<Account>,
    account_note: String,
    connecting: bool,
    connect_gen: u64,
    liked: Vec<Track>,
    liked_ids: HashSet<String>,
    liked_rev: i64,
    liked_loading: bool,
    like_pending: HashSet<String>,
    history: Vec<HistoryEntry>,
    stats: PlayStats,
    offline: Offline,
    offline_queue: VecDeque<Track>,
    offline_running: bool,
    /// Списки, которые показаны в интерфейсе: он присылает только имя списка и id трека.
    lists: VecDeque<(String, Arc<Vec<Track>>)>,

    queue: Queue,
    label: String,
    wave: Option<Wave>,
    gen: u64,
    prefetch_gen: u64,
    has_media: bool,
    playing: bool,
    loading: bool,
    buffering: bool,
    loading_id: Option<String>,
    fail_streak: u32,
    resume_at: Option<(String, f64)>,
    file: Option<PathBuf>,
    prepared: Option<Prepared>,
    prepare_failed: Option<String>,
    no_lossless: HashSet<String>,
    lossless_failures: u32,
    loudness: HashMap<String, f64>,
    report: Option<(Track, String)>,
    sleep: Option<Sleep>,
    palette: (String, Palette),

    dj: DjState,
    room: RoomState,
    friends: Option<Arc<Friends>>,
    friends_sent: (String, Option<Instant>),
    likes_sent: Option<Instant>,
    guests: VecDeque<(Track, String)>,
    remote: Option<Remote>,
    discord: Option<Discord>,
    discord_key: String,

    out: Option<Arc<spotify::Output>>,
    ext: Option<spotify::External>,
    sdk_failed: Option<String>,

    auth: account::Auth,
    update: update::Update,
    scanning: Option<usize>,
}

pub struct App {
    me: Weak<App>,
    pub host: Arc<dyn Host>,
    pub rt: tokio::runtime::Handle,
    pub(crate) st: Mutex<St>,
    pub engine: Arc<Engine>,
    pub cache: Arc<AudioCache>,
    pub local: LocalLibrary,
    pub(crate) dj_store: DjStore,
    dj_gate: tokio::sync::Semaphore,
    env: SharedEnv,
    tokens: [TokenStore; 3],
    dirty: AtomicU32,
    dirty_note: Notify,
    save: AtomicU32,
    save_note: Notify,
    tick_note: Notify,
    sdk: tokio::sync::watch::Sender<spotify::Sdk>,
    closing: AtomicBool,
    pub launch: Launch,
}
/// С чем запустили: ключи командной строки обновлятора и автозапуска.
#[derive(Clone, Default, Debug)]
pub struct Launch {
    pub updated: bool,
    pub resume_play: bool,
    pub rolled_back: Option<String>,
    pub app_dir: PathBuf,
}

impl App {
    /// Вызывать внутри tokio.
    pub fn new(host: Arc<dyn Host>, launch: Launch) -> Arc<App> {
        let rt = tokio::runtime::Handle::current();
        let env = EnvFile::locate();
        let settings = Settings::load();
        let cache = AudioCache::new(settings.cache_limit_mb as u64 * (1 << 20));
        let app = Arc::new_cyclic(|me: &Weak<App>| {
            let (w, r) = (me.clone(), rt.clone());
            let engine = Engine::new(move |e| {
                let w = w.clone();
                r.spawn(async move {
                    if let Some(a) = w.upgrade() {
                        a.engine_event(e).await;
                    }
                });
            });
            App {
                me: me.clone(),
                host,
                engine,
                cache,
                local: LocalLibrary::load(),
                dj_store: DjStore::open(data_dir().join("dj-analysis-v2.json")),
                dj_gate: tokio::sync::Semaphore::new(1),
                tokens: ["", "soundcloud_", "spotify_"].map(|p| TokenStore::new(env.clone(), p)),
                env,
                st: Mutex::new(St { settings, ..Default::default() }),
                dirty: AtomicU32::new(0),
                dirty_note: Notify::new(),
                save: AtomicU32::new(0),
                save_note: Notify::new(),
                tick_note: Notify::new(),
                sdk: tokio::sync::watch::channel(spotify::Sdk::Off).0,
                closing: AtomicBool::new(false),
                launch,
                rt: rt.clone(),
            }
        });
        app.apply_audio();
        app.spawn(|a| a.emitter());
        app.spawn(|a| a.saver());
        app.spawn(|a| a.ticker());
        app
    }
    /// Первый запуск: войти в прошлый сервис или показать вход.
    pub async fn start(self: &Arc<Self>) {
        info(format!("Запуск Undertone {} (Rust)", crate::updater::Version::current().display()));
        let c = self.cache.clone();
        self.rt.spawn_blocking(move || c.trim());
        self.apply_discord();
        self.start_updater();
        let last = Kind::parse(&self.st.lock().settings.active_service);
        let order: Vec<Kind> = std::iter::once(last).chain(Kind::all().into_iter().filter(|k| *k != last)).collect();
        for k in order {
            if let Some(t) = self.tokens(k).access() {
                self.connect(k, t).await;
                return;
            }
        }
        self.show_auth(None, None);
    }

    pub fn start_in_background(self: &Arc<Self>) {
        self.spawn(|a| async move { a.start().await });
    }
    pub(crate) fn spawn<F>(self: &Arc<Self>, f: impl FnOnce(Arc<App>) -> F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.rt.spawn(f(self.clone()));
    }
    pub(crate) fn tokens(&self, k: Kind) -> &TokenStore {
        match k {
            Kind::Yandex => &self.tokens[0],
            Kind::SoundCloud => &self.tokens[1],
            Kind::Spotify => &self.tokens[2],
        }
    }
    pub(crate) fn make_service(self: &Arc<Self>, k: Kind, token: String) -> Service {
        let (store, env) = (self.tokens(k).clone(), self.env.clone());
        // обновлять токен должен кто-то один: второй запрос с тем же refresh_token убил бы вход
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let refresh: Refresh = Arc::new(move |old: String| {
            let (store, env, gate) = (store.clone(), env.clone(), gate.clone());
            Box::pin(async move {
                let _one = gate.lock().await;
                if let Some(t) = store.access().filter(|t| *t != old) {
                    return Some(t);
                }
                let rt = store.refresh()?;
                let r = match k {
                    Kind::Yandex => auth::yandex_refresh(&rt).await,
                    Kind::SoundCloud => auth::soundcloud_app(&env)?.refresh(&rt).await,
                    Kind::Spotify => auth::spotify_app(&env)?.refresh(&rt).await,
                };
                match r {
                    Ok(t) => {
                        store.save(&t);
                        Some(t.access)
                    }
                    Err(e) => {
                        warn(format!("Токен {} не обновился: {}", k.title(), e.message));
                        None
                    }
                }
            })
        });
        match k {
            Kind::Yandex => Service::Yandex(Arc::new(yandex::Yandex::new(token, Some(refresh)))),
            Kind::SoundCloud => Service::SoundCloud(Arc::new(soundcloud::SoundCloud::new(token, Some(refresh)))),
            Kind::Spotify => Service::Spotify(Arc::new(sp::Spotify::new(token, Some(refresh)))),
        }
    }
    pub(crate) fn api(&self) -> Option<Service> {
        self.st.lock().api.clone()
    }

    // ────────── события в интерфейс ──────────

    pub fn toast(&self, text: impl Into<String>, secs: f64) {
        self.host.emit("toast", json!({"text": text.into(), "secs": secs}));
    }
    pub(crate) fn changed(&self, what: u32) {
        self.dirty.fetch_or(what, AcqRel);
        self.dirty_note.notify_one();
    }
    pub(crate) fn save_later(&self, what: u32) {
        self.save.fetch_or(what, AcqRel);
        self.save_note.notify_one();
    }
    /// Десять изменений подряд уходят одним событием.
    async fn emitter(self: Arc<Self>) {
        loop {
            self.dirty_note.notified().await;
            tokio::time::sleep(Duration::from_millis(8)).await;
            let d = self.dirty.swap(0, AcqRel);
            if d & ACCOUNT != 0 {
                self.host.emit("account", self.account_view());
            }
            if d & QUEUE != 0 {
                self.host.emit("queue", self.queue_view());
            }
            if d & (STATE | QUEUE) != 0 {
                self.host.emit("state", self.state_view());
                self.publish_now();
            }
            if d & FRIENDS != 0 {
                self.host.emit("friends", self.friends_view());
            }
            if d & OFFLINE != 0 {
                self.host.emit("offline", self.offline_view());
            }
        }
    }
    async fn saver(self: Arc<Self>) {
        loop {
            self.save_note.notified().await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let a = self.clone();
            let _ = self.rt.spawn_blocking(move || a.flush()).await;
        }
    }
    /// Записать на диск всё, что ждёт.
    pub fn flush(&self) {
        let w = self.save.swap(0, AcqRel);
        if w == 0 {
            return;
        }
        let (settings, uid, liked, history, stats) = {
            let s = self.st.lock();
            (
                (w & SAVE_SETTINGS != 0).then(|| s.settings.clone()),
                s.account.as_ref().map(|a| a.uid),
                (w & SAVE_LIBRARY != 0).then(|| (s.liked_rev, s.liked.clone())),
                (w & SAVE_HISTORY != 0).then(|| s.history.clone()),
                (w & SAVE_STATS != 0).then(|| s.stats.clone()),
            )
        };
        if let Some(s) = settings {
            s.save();
        }
        if let Some(uid) = uid {
            if let Some((rev, l)) = liked {
                store::save_library(uid, rev, &l);
            }
            if let Some(h) = history {
                store::save_history(uid, &h);
            }
            if let Some(s) = stats {
                s.save(uid);
            }
            if w & SAVE_SESSION != 0 && self.st.lock().settings.resume_session {
                self.save_session(false);
            }
        }
        if w & SAVE_DJ != 0 {
            self.dj_store.save();
        }
    }
    /// Приложение закрывается.
    pub fn close(&self) {
        if self.closing.swap(true, AcqRel) {
            return;
        }
        self.flush_report(false);
        if self.st.lock().settings.resume_session {
            self.save_session(false);
        }
        self.save.fetch_or(SAVE_SETTINGS, AcqRel);
        self.flush();
        let friends = self.st.lock().friends.take();
        if let Some(f) = friends {
            f.close();
        }
        self.external_pause();
        self.engine.close();
        crate::updater::mark_healthy(&self.launch.app_dir);
        // «не в сети» успевает уйти друзьям
        std::thread::sleep(Duration::from_millis(150));
    }

    // ────────── часы ──────────

    /// Пока играет — четыре раза в секунду, на паузе — спит, пока не разбудят.
    async fn ticker(self: Arc<Self>) {
        let mut n = 0u64;
        let mut quiet: Option<Instant> = None;
        loop {
            let (playing, room, sleep) = {
                let s = self.st.lock();
                (s.playing, s.room.inside, s.sleep.is_some())
            };
            let wait = if playing {
                250
            } else if room || sleep {
                1000
            } else {
                20_000
            };
            let _ = tokio::time::timeout(Duration::from_millis(wait), self.tick_note.notified()).await;
            n += 1;
            self.check_sleep();
            let playing = self.st.lock().playing;
            if playing {
                quiet = None;
                self.tick_playing(n).await;
            } else {
                let q = *quiet.get_or_insert_with(Instant::now);
                if q.elapsed() > Duration::from_secs(12) {
                    self.engine.sleep();
                } else if !room {
                    // проснуться ещё раз, чтобы отпустить звуковую карту
                    let a = self.clone();
                    self.rt.spawn(async move {
                        tokio::time::sleep(Duration::from_secs(13)).await;
                        a.tick_note.notify_one();
                    });
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            self.tick_social(n).await;
        }
    }
    async fn tick_playing(self: &Arc<Self>, n: u64) {
        self.tick_external(n).await;
        self.prepare_next();
        let (buffered, warm) = {
            let s = self.st.lock();
            (if s.ext.is_some() { 1.0 } else { self.engine.buffered() }, s.settings.low_power)
        };
        // интерфейс считает позицию сам; поправляем изредка, а пока качается — двигаем полосу загрузки
        if n % if warm { 40 } else { 20 } == 0 || (buffered < 1.0 && n % 3 == 0) {
            self.host.emit("pos", json!({"pos": self.position(), "buffered": buffered}));
        }
        if n % 160 == 0 {
            self.save_later(SAVE_SESSION);
        }
    }

    // ────────── снимки для интерфейса ──────────

    pub fn position(&self) -> f64 {
        let s = self.st.lock();
        self.position_of(&s)
    }
    pub(crate) fn position_of(&self, s: &St) -> f64 {
        if let Some(e) = &s.ext {
            return e.position();
        }
        if s.has_media {
            return self.engine.position();
        }
        match (&s.resume_at, s.queue.current()) {
            (Some((id, p)), Some(t)) if *id == t.id => *p,
            _ => 0.0,
        }
    }
    pub(crate) fn duration_of(&self, s: &St) -> f64 {
        let meta = s.queue.current().map(|t| t.seconds()).unwrap_or(0.0);
        let real = match &s.ext {
            Some(e) => e.duration,
            None if s.has_media => self.engine.duration(),
            None => 0.0,
        };
        if real > 0.0 { real } else { meta }
    }
    pub fn state_view(&self) -> Value {
        let s = self.st.lock();
        let t = s.queue.current();
        let (mix, _, rate) = self.engine.mix_state();
        let speed = if s.ext.is_some() || s.room.inside { 1.0 } else { s.settings.fx_speed as f64 * rate };
        json!({
            "track": t,
            "playing": s.playing,
            "loading": s.loading || s.buffering,
            "ready": s.has_media,
            "pos": self.position_of(&s),
            "dur": self.duration_of(&s),
            "speed": speed,
            "mixing": mix >= 0.0,
            "liked": t.is_some_and(|t| s.liked_ids.contains(&t.id)),
            "label": if s.label.is_empty() { "Сейчас играет" } else { &s.label },
            "source": s.queue.source as u8,
            "wave": s.wave.as_ref().map(|w| w.key.clone()),
            "shuffle": s.settings.shuffle,
            "repeat": s.settings.repeat,
            "volume": s.settings.volume,
            "muted": s.settings.muted,
            "external": s.ext.is_some(),
            "output": s.out.as_ref().filter(|_| s.ext.is_some()).map(|o| o.name()),
            "dj": s.settings.dj_mode,
            "djNow": s.dj.now.is_some(),
            "room": s.room.inside,
            "locked": self.locked_by(&s),
            "palette": s.palette.1,
            "sleep": s.sleep.map(|x| match x { Sleep::At(t) => t.saturating_duration_since(Instant::now()).as_secs() as i64, Sleep::TrackEnd => -1 }),
            "effects": s.settings.fx_speed != 1.0 || s.settings.fx_reverb > 0.0 || s.settings.fx_spin || s.settings.eq_enabled,
        })
    }
    pub fn queue_view(&self) -> Value {
        let s = self.st.lock();
        let next = s.queue.upcoming(60);
        let left = s.queue.remaining();
        let secs: f64 = next.iter().map(|t| t.seconds()).sum();
        let added = s.friends.as_ref().filter(|_| s.room.inside).and_then(|f| f.room()).map(|r| r.added).unwrap_or_default();
        let note = if !next.is_empty() {
            let n = left as i64;
            format!("{n} {}{}", plural(n, "трек", "трека", "треков"), if left == next.len() { format!(" · {}", total_time(secs)) } else { String::new() })
        } else if s.settings.repeat == 2 {
            "Повтор этого трека".into()
        } else if s.queue.source == Source::Wave {
            "Волна подберёт следующий".into()
        } else {
            "Список закончится на этом треке".into()
        };
        json!({"next": next, "note": note, "added": added.into_iter().map(|(k, v)| (k, public_name(&v))).collect::<HashMap<_, _>>()})
    }
    pub(crate) fn publish_now(&self) {
        let np = {
            let s = self.st.lock();
            NowPlaying {
                track: s.queue.current().cloned(),
                playing: s.playing,
                liked: s.queue.current().is_some_and(|t| s.liked_ids.contains(&t.id)),
                position: self.position_of(&s),
                duration: self.duration_of(&s),
            }
        };
        self.host.now_playing(&np);
        self.publish_presence(&np);
    }

    // ────────── настройки ──────────

    pub fn settings(&self) -> Settings {
        self.st.lock().settings.clone()
    }
    fn apply_audio(&self) {
        let s = self.st.lock();
        let c = &s.settings;
        self.engine.set_volume(c.volume, c.muted);
        self.engine.set_eq(c.eq_enabled, &c.eq_gains);
        self.engine.set_fx(FxParams {
            // в комнате все должны идти с одной скоростью
            speed: if s.room.inside { 1.0 } else { c.fx_speed },
            reverb: c.fx_reverb,
            spin: c.fx_spin,
        });
    }
    /// Одна настройка со страницы настроек или из всплывающих окон.
    pub async fn set_setting(self: &Arc<Self>, key: &str, value: Value) -> Result<(), String> {
        let before = self.settings();
        self.st.lock().settings.patch(key, value)?;
        self.save_later(SAVE_SETTINGS);
        let after = self.settings();
        match key {
            "Volume" | "Muted" => {
                if key == "Volume" && after.muted && after.volume > 0.0 {
                    self.st.lock().settings.muted = false;
                }
                self.apply_audio();
                self.external_volume();
            }
            "EqEnabled" | "EqGains" | "FxSpeed" | "FxReverb" | "FxSpin" => self.apply_audio(),
            "OutputDeviceId" => {
                self.engine.set_device(after.output_device_id.clone());
                if !after.output_device_id.is_none() || before.output_device_id.is_some() {
                    self.toast(format!("Звук: {}", after.output_device_id.clone().unwrap_or_else(|| "как в системе".into())), 2.5);
                }
            }
            "CacheLimitMb" => {
                self.cache.set_max(after.cache_limit_mb as u64 * (1 << 20));
                let c = self.cache.clone();
                self.rt.spawn_blocking(move || c.trim());
            }
            "Quality" | "CrossfadeSeconds" | "PrefetchCount" | "Normalize" => {
                if key == "Quality" {
                    let mut s = self.st.lock();
                    s.lossless_failures = 0;
                }
                self.forget_prepared();
                self.prefetch();
            }
            k if k.starts_with("Dj") => self.dj_setting(k, &before, &after),
            k if k.starts_with("Discord") => self.apply_discord(),
            "FriendsEnabled" | "FriendsCode" => self.apply_friends(),
            "FriendsName" => {
                self.st.lock().friends_sent.0.clear();
                self.publish_now();
            }
            "RemoteEnabled" => self.apply_remote().await,
            "BetaUpdates" => {
                let a = self.clone();
                self.rt.spawn(async move { a.check_update(true).await });
            }
            "SpotifyEngine" | "SoloistPath" => self.reset_output(),
            k if k.starts_with("Wave") => {}
            _ => {}
        }
        self.host.setting_changed(key, &after);
        self.host.emit("settings", json!(self.settings()));
        self.changed(STATE);
        Ok(())
    }

    // ────────── списки, показанные в интерфейсе ──────────

    pub(crate) fn remember(&self, key: &str, tracks: Vec<Track>) -> Value {
        let v = Arc::new(tracks);
        let mut s = self.st.lock();
        s.lists.retain(|l| l.0 != key);
        s.lists.push_front((key.into(), v.clone()));
        s.lists.truncate(60);
        json!({"list": key, "tracks": *v})
    }
    pub(crate) fn list(&self, key: &str) -> Option<Arc<Vec<Track>>> {
        let s = self.st.lock();
        if key == "liked" {
            return Some(Arc::new(s.liked.clone()));
        }
        s.lists.iter().find(|l| l.0 == key).map(|l| l.1.clone())
    }
    /// Трек по id: из показанных списков, очереди, лайков, истории или с сервера.
    pub(crate) async fn track(&self, id: &str) -> Result<Track, String> {
        let found = {
            let s = self.st.lock();
            s.lists
                .iter()
                .find_map(|l| l.1.iter().find(|t| t.id == id).cloned())
                .or_else(|| s.queue.current().filter(|t| t.id == id).cloned())
                .or_else(|| s.queue.upcoming(500).into_iter().find(|t| t.id == id))
                .or_else(|| s.liked.iter().find(|t| t.id == id).cloned())
                .or_else(|| s.history.iter().find(|h| h.track.id == id).map(|h| h.track.clone()))
        };
        if let Some(t) = found.or_else(|| self.local.track(id)) {
            return Ok(t);
        }
        let api = self.api().ok_or("сначала войди в аккаунт")?;
        let v = api.tracks(&[id.to_string()]).await.map_err(|e| e.message)?;
        v.into_iter().next().ok_or_else(|| "трек не найден".into())
    }
}

pub(crate) fn total_time(secs: f64) -> String {
    let m = (secs / 60.0).round() as i64;
    if m >= 60 { format!("{} ч {} мин", m / 60, m % 60) } else { format!("{m} мин") }
}
pub(crate) fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
