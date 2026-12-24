//! Звук Spotify. Файлов он не отдаёт, поэтому играет его собственный плеер, а мы им управляем:
//! Soloist (официальный плеер без окна) → встроенный Web Playback SDK → приложение Spotify через Connect.
use super::*;
use crate::api::spotify::{raw, to_id, to_uri, Spotify};
use crate::soloist::{self, Soloist, SoloistEvent};
use reqwest::Method;

#[derive(Clone, Debug, PartialEq)]
pub enum Sdk {
    Off,
    Starting,
    Ready(String),
    /// fatal — без Premium и запасной путь не поможет.
    Failed(String, bool),
}
pub enum Output {
    Soloist(Soloist),
    Sdk(String),
    Connect { id: String, name: String },
}
impl Output {
    pub fn name(&self) -> &str {
        match self {
            Output::Soloist(_) => "Undertone (Soloist)",
            Output::Sdk(_) => "Undertone",
            Output::Connect { name, .. } => name,
        }
    }
}
/// Что играет снаружи и где примерно сейчас.
pub struct External {
    pub id: String,
    pub playing: bool,
    pub pos: f64,
    pub at: Instant,
    pub duration: f64,
    pub started: bool,
    pub ended: bool,
}
impl External {
    pub fn position(&self) -> f64 {
        let p = self.pos + if self.playing { self.at.elapsed().as_secs_f64() } else { 0.0 };
        if self.duration > 0.0 { p.min(self.duration) } else { p }
    }
    fn set(&mut self, playing: bool, pos: f64) {
        self.playing = playing;
        self.pos = pos.max(0.0);
        self.at = Instant::now();
    }
}

impl App {
    pub(crate) async fn load_external(self: &Arc<Self>, sp: &Arc<Spotify>, t: &Track, start: f64, gen: u64) -> Result<bool, String> {
        let out = self.output(sp).await?;
        {
            let mut s = self.st.lock();
            if s.gen != gen {
                return Ok(false);
            }
            s.ext = Some(External { id: t.id.clone(), playing: false, pos: start, at: Instant::now(), duration: t.seconds(), started: false, ended: false });
        }
        let ms = (start * 1000.0) as i64;
        match &*out {
            Output::Soloist(p) => p.play(&to_uri(&t.id, "track"), start),
            Output::Sdk(id) | Output::Connect { id, .. } => {
                let r = match sp.play_on(id, &t.id, ms).await {
                    // приложение Spotify «уснуло»: будим переносом воспроизведения
                    Err(e) if e.is(&[404]) => {
                        sp.transfer(id, false).await.map_err(|e| e.message)?;
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        sp.play_on(id, &t.id, ms).await
                    }
                    r => r,
                };
                if let Err(e) = r {
                    if e.is(&[404]) {
                        // устройство пропало — в следующий раз ищем заново
                        self.st.lock().out = None;
                    }
                    return Err(e.message);
                }
            }
        }
        if matches!(*out, Output::Connect { .. }) {
            if let Some(e) = &mut self.st.lock().ext {
                e.set(true, start);
                e.started = true;
            }
        } else {
            let until = Instant::now() + Duration::from_secs(12);
            loop {
                {
                    let s = self.st.lock();
                    if s.gen != gen {
                        return Ok(false);
                    }
                    if s.ext.as_ref().is_some_and(|e| e.started) {
                        break;
                    }
                }
                if Instant::now() > until {
                    return Err("Spotify не начал играть трек, попробуй ещё раз".into());
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        {
            let mut s = self.st.lock();
            if s.gen != gen {
                return Ok(false);
            }
            s.has_media = true;
            s.playing = true;
            s.fail_streak = 0;
        }
        self.external_volume();
        self.tick_note.notify_one();
        Ok(true)
    }

    /// Чем играть: по настройке, иначе — лучшее из доступного.
    async fn output(self: &Arc<Self>, sp: &Arc<Spotify>) -> Result<Arc<Output>, String> {
        let (known, engine, path) = {
            let s = self.st.lock();
            (s.out.clone(), s.settings.spotify_engine.clone(), s.settings.soloist_path.clone())
        };
        if let Some(o) = known {
            return Ok(o);
        }
        let mut why = String::new();
        let mut out = None;
        if engine == "auto" || engine == "soloist" {
            match (soloist::find(&path), self.soloist_key()) {
                (Some(exe), Some(key)) => match self.start_soloist(&exe, &key).await {
                    Ok(p) => out = Some(Output::Soloist(p)),
                    Err(e) => {
                        warn(format!("Soloist: {e}"));
                        why = e;
                    }
                },
                _ if engine == "soloist" => return Err("Soloist не настроен: укажи файл и ключ в настройках".into()),
                _ => {}
            }
        }
        if out.is_none() && (engine == "auto" || engine == "sdk") {
            match self.start_sdk().await {
                Ok(id) => {
                    let _ = sp.transfer(&id, false).await;
                    out = Some(Output::Sdk(id));
                }
                Err((e, true)) => return Err(e),
                Err((e, _)) => {
                    warn(format!("Spotify: встроенный плеер не завёлся: {e}"));
                    why = e;
                }
            }
        }
        if out.is_none() {
            let mut v: Vec<_> = sp.devices().await.map_err(|e| e.message)?.into_iter().filter(|d| !d.restricted).collect();
            v.sort_by_key(|d| (!d.active, d.kind != if self.host.platform() == "android" { "Smartphone" } else { "Computer" }));
            let Some(d) = v.into_iter().next() else {
                let why = if why.is_empty() { String::new() } else { format!(" ({why})") };
                return Err(format!("Spotify нечем играть{why}. Открой приложение Spotify на этом устройстве или телефоне, и Undertone будет играть через него"));
            };
            self.toast(format!("Spotify играет через «{}»", d.name), 4.0);
            out = Some(Output::Connect { id: d.id, name: d.name });
        }
        let out = Arc::new(out.ok_or("нет плеера")?);
        self.st.lock().out = Some(out.clone());
        Ok(out)
    }
    /// Выбрать устройство Spotify Connect руками; пусто — снова подобрать самому.
    pub async fn spotify_device(self: &Arc<Self>, id: &str, name: &str) -> Result<(), String> {
        let was = {
            let s = self.st.lock();
            s.has_media && s.ext.is_some()
        };
        let pos = self.position();
        self.external_pause();
        {
            let mut s = self.st.lock();
            s.out = (!id.is_empty()).then(|| Arc::new(Output::Connect { id: id.into(), name: name.into() }));
            if was {
                s.resume_at = s.queue.current().map(|t| (t.id.clone(), pos));
            }
        }
        if was {
            self.play_current();
        }
        Ok(())
    }
    pub(crate) fn reset_output(self: &Arc<Self>) {
        let out = {
            let mut s = self.st.lock();
            s.sdk_failed = None;
            s.out.take()
        };
        if matches!(out.as_deref(), Some(Output::Sdk(_))) {
            self.host.spotify_window(false);
        }
        self.sdk.send_replace(Sdk::Off);
    }
    pub(crate) fn soloist_key(&self) -> Option<String> {
        let v = self.env.lock().get("spotify_soloist_key")?;
        crate::envfile::unprotect(&v)
    }
    pub fn set_soloist_key(self: &Arc<Self>, key: &str) {
        let v = if key.trim().is_empty() { String::new() } else { crate::envfile::protect(key.trim()) };
        self.env.lock().set(&[("spotify_soloist_key", v)]);
        self.reset_output();
    }

    // ────────── Soloist ──────────

    async fn start_soloist(self: &Arc<Self>, exe: &std::path::Path, key: &str) -> Result<Soloist, String> {
        let w = Arc::downgrade(self);
        let p = Soloist::start(exe, key, move |e| {
            if let Some(a) = w.upgrade() {
                a.soloist_event(e);
            }
        })
        .await?;
        for _ in 0..30 {
            if p.logged_in() {
                return Ok(p);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.toast("Soloist ждёт вход: в приложении Spotify в той же сети открой список устройств и выбери «Undertone»", 9.0);
        for _ in 0..600 {
            if p.logged_in() {
                self.toast("Soloist подключён к твоему Spotify", 3.0);
                return Ok(p);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("Soloist не дождался входа".into())
    }
    fn soloist_event(self: &Arc<Self>, e: SoloistEvent) {
        match e {
            SoloistEvent::Auth(on) => info(format!("Soloist: вход {}", if on { "есть" } else { "нужен" })),
            SoloistEvent::State { uri, playing, position, duration } => {
                self.external_state(uri.map(|u| to_id(&u)).as_deref(), None, playing, position, duration);
            }
            SoloistEvent::Ended => self.external_ended(),
            SoloistEvent::Error(m) => {
                warn(format!("Soloist: {m}"));
                self.toast(format!("Spotify: {}", short(&m)), 4.0);
            }
            SoloistEvent::Closed(m) => {
                warn(&m);
                let ours = {
                    let mut s = self.st.lock();
                    if !matches!(s.out.as_deref(), Some(Output::Soloist(_))) {
                        return;
                    }
                    s.out = None;
                    s.ext.is_some()
                };
                self.toast(m, 5.0);
                if ours {
                    self.stop();
                }
            }
        }
    }

    // ────────── встроенный плеер (Web Playback SDK) ──────────

    async fn start_sdk(self: &Arc<Self>) -> Result<String, (String, bool)> {
        if let Some(e) = self.st.lock().sdk_failed.clone() {
            return Err((e, false));
        }
        if let Sdk::Ready(id) = &*self.sdk.borrow() {
            return Ok(id.clone());
        }
        let mut rx = self.sdk.subscribe();
        self.sdk.send_replace(Sdk::Starting);
        if !self.host.spotify_window(true) {
            self.sdk.send_replace(Sdk::Off);
            return Err(("встроенного плеера здесь нет".into(), false));
        }
        let wait = async {
            loop {
                match rx.borrow_and_update().clone() {
                    Sdk::Ready(id) => return Ok(id),
                    Sdk::Failed(e, fatal) => return Err((e, fatal)),
                    _ => {}
                }
                if rx.changed().await.is_err() {
                    return Err(("закрываемся".into(), false));
                }
            }
        };
        let r = tokio::time::timeout(Duration::from_secs(25), wait).await.unwrap_or(Err(("плеер не ответил".into(), false)));
        if let Err((e, fatal)) = &r {
            if !fatal {
                self.st.lock().sdk_failed = Some(e.clone());
            }
            self.host.spotify_window(false);
            self.sdk.send_replace(Sdk::Off);
        }
        r
    }
    /// Сообщения из окна плеера. Ответ — то, что оно просило (токен).
    pub(crate) async fn sdk_message(self: &Arc<Self>, m: &Value) -> Result<Value, String> {
        match m["type"].as_str().unwrap_or("") {
            "needToken" => {
                let api = self.api().ok_or("нет входа")?;
                let sp = api.spotify().ok_or("это не Spotify")?;
                return Ok(json!({"token": sp.fresh_token().await.map_err(|e| e.message)?}));
            }
            "ready" => {
                info("Spotify: встроенный плеер готов");
                self.sdk.send_replace(Sdk::Ready(jstr(m, "deviceId")));
            }
            "notReady" => warn("Spotify: встроенный плеер отключился"),
            "error" => self.sdk_error(&jstr(m, "kind"), &jstr(m, "message")).await,
            "state" => {
                let id = |k: &str| jopt(m, k).map(|i| to_id(&format!("spotify:{}:{i}", if jstr(m, "kind") == "episode" { "episode" } else { "track" })));
                let (cur, linked) = (id("trackId"), id("linked"));
                let paused = jbool(m, "paused");
                let (pos, dur) = (jint(m, "position") as f64 / 1000.0, jint(m, "duration") as f64 / 1000.0);
                let mine = self.st.lock().ext.as_ref().map(|e| e.id.clone());
                let ours = mine.is_some() && (cur == mine || linked == mine);
                self.external_state(cur.as_deref(), linked.as_deref(), !paused, pos, dur);
                // доиграл: пауза в самом начале с нашим треком в «предыдущих» — или Spotify сам включил другой
                let before = mine.is_some_and(|x| jarr(m, "prev").iter().filter_map(|p| p.as_str()).any(|p| p == raw(&x)));
                if before && ((paused && pos == 0.0) || (!ours && cur.is_some())) {
                    self.external_ended();
                }
            }
            _ => {}
        }
        Ok(Value::Null)
    }
    async fn sdk_error(self: &Arc<Self>, kind: &str, msg: &str) {
        warn(format!("Spotify SDK: {kind}: {msg}"));
        let (text, fatal) = match kind {
            "account_error" => ("Spotify играет в сторонних плеерах только с Premium: проверь подписку", true),
            "authentication_error" => ("вход устарел, войди в Spotify заново", false),
            "drm" | "initialization_error" | "connect" => ("нет защищённого воспроизведения (Widevine) во встроенном браузере", false),
            "playback_error" => return self.failed(&format!("Spotify не смог сыграть трек: {msg}"), false).await,
            "autoplay" => return self.toast("Нажми ▶ ещё раз: система не дала Spotify включить звук сам", 4.0),
            _ => return,
        };
        let working = matches!(&*self.sdk.borrow(), Sdk::Ready(_));
        self.sdk.send_replace(Sdk::Failed(text.into(), fatal));
        if working {
            // отвалился посреди работы — следующий трек пойдёт другим путём
            self.reset_output();
            self.st.lock().sdk_failed = Some(text.into());
            self.failed(text, false).await;
        }
    }

    // ────────── общее ──────────

    fn external_state(self: &Arc<Self>, id: Option<&str>, linked: Option<&str>, playing: bool, pos: f64, dur: f64) {
        let changed = {
            let mut s = self.st.lock();
            let Some(e) = &mut s.ext else { return };
            if e.ended || (id != Some(&e.id) && linked != Some(&e.id)) {
                return;
            }
            let was = e.playing;
            if dur > 0.0 {
                e.duration = dur;
            }
            let jumped = (e.position() - pos).abs() > 0.7;
            e.set(playing, pos);
            e.started |= playing;
            let started = e.started;
            if s.has_media && started {
                s.playing = playing;
            }
            was != playing || jumped
        };
        if changed {
            self.changed(STATE);
        }
    }
    fn external_ended(self: &Arc<Self>) {
        {
            let mut s = self.st.lock();
            let Some(e) = s.ext.as_mut().filter(|e| e.started && !e.ended) else { return };
            e.ended = true;
            let d = e.duration;
            e.set(false, d);
        }
        self.spawn(|a| async move { a.track_ended().await });
    }
    fn external_cmd(&self, sdk: Value, soloist: impl Fn(&Soloist), connect: Option<(Method, String)>) {
        let (out, api) = {
            let s = self.st.lock();
            (s.out.clone(), s.api.clone())
        };
        match out.as_deref() {
            Some(Output::Soloist(p)) => soloist(p),
            Some(Output::Sdk(_)) => self.host.emit("sdk-cmd", sdk),
            Some(Output::Connect { id, .. }) => {
                if let (Some(Service::Spotify(sp)), Some((m, c))) = (api, connect) {
                    let (id, me) = (id.clone(), self.me.clone());
                    self.rt.spawn(async move {
                        if let Err(e) = sp.player_cmd(m, &c, &id).await {
                            if let Some(a) = me.upgrade().filter(|_| !c.starts_with("volume") && !e.is(&[403])) {
                                a.toast(format!("Spotify: {}", short(&e.message)), 3.0);
                            }
                        }
                    });
                }
            }
            None => {}
        }
    }
    fn external_mark(&self, playing: Option<bool>, pos: Option<f64>) -> bool {
        let mut s = self.st.lock();
        let Some(e) = &mut s.ext else { return false };
        let (p, t) = (playing.unwrap_or(e.playing), pos.unwrap_or(e.position()));
        e.set(p, t);
        true
    }
    pub(crate) fn external_pause(&self) {
        self.external_mark(Some(false), None);
        self.external_cmd(json!({"cmd": "pause"}), |s| s.pause(), Some((Method::PUT, "pause".into())));
    }
    pub(crate) fn external_resume(&self) {
        if self.external_mark(Some(true), None) {
            self.external_cmd(json!({"cmd": "resume"}), |s| s.resume(), Some((Method::PUT, "play".into())));
        }
    }
    pub(crate) fn external_seek(&self, t: f64) {
        if self.external_mark(None, Some(t)) {
            let ms = (t * 1000.0) as i64;
            self.external_cmd(json!({"cmd": "seek", "ms": ms}), |s| s.seek(t), Some((Method::PUT, format!("seek?position_ms={ms}"))));
        }
    }
    pub(crate) fn external_volume(&self) {
        let v = {
            let s = self.st.lock();
            if s.ext.is_none() {
                return;
            }
            if s.settings.muted { 0.0 } else { s.settings.volume }
        };
        let pct = (v * 100.0).round() as i64;
        self.external_cmd(json!({"cmd": "volume", "v": v * v * v}), |s| s.volume(v), Some((Method::PUT, format!("volume?volume_percent={pct}"))));
    }
    /// Приложение Spotify о себе не сообщает — раз в секунду спрашиваем.
    pub(crate) async fn tick_external(self: &Arc<Self>, n: u64) {
        let (api, connect, near_end, over) = {
            let s = self.st.lock();
            let Some(e) = &s.ext else { return };
            let left = e.duration - e.pos - if e.playing { e.at.elapsed().as_secs_f64() } else { 0.0 };
            (s.api.clone(), matches!(s.out.as_deref(), Some(Output::Connect { .. })), e.duration > 0.0 && left < 3.0, e.duration > 0.0 && left < -2.5)
        };
        if over {
            // плеер молчит, хотя трек давно должен был кончиться
            return self.external_ended();
        }
        // у конца спрашиваем чаще, в середине — раз в три секунды: меньше запросов
        if !connect || n % if near_end { 3 } else { 12 } != 0 {
            return;
        }
        let Some(Service::Spotify(sp)) = api else { return };
        let Ok(r) = sp.remote_state().await else { return };
        let mine = self.st.lock().ext.as_ref().map(|e| e.id.clone());
        match r {
            Some(r) if r.track == mine => {
                if !r.playing && r.progress_ms == 0 && near_end {
                    return self.external_ended();
                }
                self.external_state(r.track.as_deref(), None, r.playing, r.progress_ms as f64 / 1000.0, r.duration_ms as f64 / 1000.0);
            }
            _ if near_end => self.external_ended(),
            _ => {
                // в самом Spotify включили другое — не мешаем
                self.external_mark(Some(false), None);
                self.st.lock().playing = false;
                self.changed(STATE);
            }
        }
    }
}
