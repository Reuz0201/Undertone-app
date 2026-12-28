//! Воспроизведение: загрузка, очередь, волна, переходы, лайки, отчёты о прослушиваниях.
use super::*;
use crate::audio::source::TrackSource;
use crate::cache::{Entry, Resolver};
use crate::api::ApiResult;
use crate::store::PlayEvent;

const LOSSLESS: [&str; 4] = ["flac", "mp4", "m4a", "aac"];
/// Сколько ждём перед стартом потока: примерно 5 секунд при 320 кбит/с.
const STREAM_START: u64 = 160 << 10;

pub(crate) enum Media {
    File(PathBuf),
    Live(Arc<crate::cache::Download>),
}

impl App {
    // ────────── что включить ──────────

    /// Список из интерфейса: list — его имя, id — с какого трека, ids — порядок, если там включён фильтр.
    pub async fn play_list(self: &Arc<Self>, list: &str, id: &str, index: usize, ids: Option<Vec<String>>, source: Source, label: &str) -> Result<(), String> {
        let mut tracks = match self.list(list) {
            Some(l) => l.to_vec(),
            None => vec![self.track(id).await?],
        };
        if let Some(ids) = ids {
            let mut by: HashMap<String, Track> = tracks.into_iter().map(|t| (t.id.clone(), t)).collect();
            tracks = ids.iter().filter_map(|i| by.remove(i)).collect();
        }
        let start = match tracks.get(index) {
            Some(t) if t.id == id || id.is_empty() => index,
            _ => tracks.iter().position(|t| t.id == id).unwrap_or(0),
        };
        self.play_tracks(tracks, start, source, label);
        Ok(())
    }
    pub(crate) fn play_tracks(self: &Arc<Self>, tracks: Vec<Track>, start: usize, source: Source, label: &str) {
        let Some(first) = tracks.get(start).cloned() else { return };
        if self.st.lock().room.inside && first.origin() == Origin::Local {
            return self.toast("Свои файлы в комнате не играют — у друзей их нет", 3.0);
        }
        if self.suggest_instead(&first) {
            return;
        }
        self.report_skip();
        {
            let mut s = self.st.lock();
            s.wave = None;
            s.label = match (label, source) {
                ("", Source::Liked) => "Из «Мне нравится»",
                ("", Source::Search) => "Из поиска",
                (l, _) => l,
            }
            .into();
            let (shuffle, repeat) = (s.settings.shuffle, s.settings.repeat);
            s.queue.set(tracks, start, source, Some(shuffle));
            s.queue.repeat = repeat;
        }
        self.play_current();
    }
    pub fn play_liked(self: &Arc<Self>, shuffle: bool) {
        let liked = {
            let mut s = self.st.lock();
            s.settings.shuffle = shuffle;
            s.liked.clone()
        };
        self.save_later(SAVE_SETTINGS);
        let start = if shuffle && !liked.is_empty() { rand::random::<usize>() % liked.len() } else { 0 };
        self.play_tracks(liked, start, Source::Liked, "");
    }

    /// Включает текущий трек очереди.
    pub(crate) fn play_current(self: &Arc<Self>) {
        self.flush_report(false);
        let (track, gen, external) = {
            let mut s = self.st.lock();
            let Some(t) = s.queue.current().cloned() else { return };
            s.gen += 1;
            s.loading_id = Some(t.id.clone());
            s.has_media = false;
            s.playing = false;
            s.buffering = false;
            s.loading = true;
            s.file = None;
            s.prepared = None;
            s.prepare_failed = None;
            s.dj.now = None;
            (t, s.gen, s.ext.take())
        };
        self.engine.stop();
        if external.is_some() && track.origin() != Origin::Spotify {
            self.external_pause();
        }
        self.track_shown(&track);
        self.changed(STATE | QUEUE);
        self.spawn(|a| async move {
            let r = a.load(&track, gen).await;
            if a.st.lock().gen != gen {
                return;
            }
            {
                let mut s = a.st.lock();
                s.loading = false;
                s.loading_id = None;
            }
            match r {
                Ok(true) => a.track_started(&track),
                Ok(false) => {}
                Err(e) => a.failed(&e, false).await,
            }
            a.changed(STATE);
        });
    }
    /// Ok(false) — пока грузили, включили другое.
    async fn load(self: &Arc<Self>, t: &Track, gen: u64) -> Result<bool, String> {
        let api = self.api();
        if !t.available {
            return Err("трек недоступен в твоём регионе".into());
        }
        let start = {
            let mut s = self.st.lock();
            s.resume_at.take().filter(|r| r.0 == t.id).map(|r| r.1).unwrap_or(0.0)
        };
        let alive = || self.st.lock().gen == gen;
        let cached = self.cached_file(t);
        if t.origin() != Origin::Local && cached.is_none() {
            let api = api.as_ref().ok_or("сначала войди в аккаунт")?;
            if let Some(k) = Kind::of(t).filter(|k| *k != api.kind()) {
                return Err(format!("это трек из {} — переключись на этот аккаунт в меню профиля", k.genitive()));
            }
            if let Some(sp) = api.spotify() {
                return self.load_external(sp, t, start, gen).await;
            }
        }
        let media = match cached {
            Some(p) => Media::File(p),
            None if t.origin() == Origin::Local => return Err("файл не найден — его переместили или удалили?".into()),
            None => self.fetch(api.as_ref().ok_or("нет входа")?, t).await?,
        };
        if !alive() {
            return Ok(false);
        }
        let secs = t.seconds();
        let file = match &media {
            Media::File(p) => Some(p.clone()),
            Media::Live(_) => None,
        };
        if let Media::Live(d) = &media {
            // докачается — измерим громкость и нарисуем волну
            let (d, t) = (d.clone(), t.clone());
            self.spawn(|a| async move {
                if d.wait_done().await.is_ok() {
                    a.analyze_if_needed(&t);
                }
            });
        }
        let src = tokio::task::spawn_blocking(move || match media {
            Media::File(p) => TrackSource::file(&p, secs),
            Media::Live(d) => TrackSource::live(d, secs),
        })
        .await
        .map_err(|e| e.to_string())?;
        let gain = self.gain(t);
        let src = {
            let mut s = self.st.lock();
            if s.gen != gen {
                return Ok(false);
            }
            s.file = file;
            src.map_err(|e| format!("\u{1}{e}"))?
        };
        self.engine.load(src, &t.id, gain, start);
        self.engine.play();
        {
            let mut s = self.st.lock();
            s.has_media = true;
            s.playing = true;
            s.fail_streak = 0;
        }
        self.tick_note.notify_one();
        Ok(true)
    }

    // ────────── откуда звук ──────────

    fn quality(&self) -> u8 {
        let s = self.st.lock();
        let q = s.settings.quality;
        let ok = s.lossless_failures < 2 && s.api.as_ref().is_none_or(|a| a.has_lossless()) && s.account.as_ref().is_none_or(|a| a.has_plus);
        if q == 2 && !ok { 1 } else { q }
    }
    /// Готовый файл в подходящем качестве. В «Экономии» годится и обычный MP3 — он лучше.
    pub(crate) fn cached_file(&self, t: &Track) -> Option<PathBuf> {
        if t.origin() == Origin::Local {
            return self.local.path(&t.id);
        }
        let (plain, pinned) = {
            let s = self.st.lock();
            (s.no_lossless.contains(&t.id), s.offline.collections.values().any(|c| c.track_ids.contains(&t.id)))
        };
        let exts: &[&str] = match self.quality() {
            2 if plain => &["flac", "mp4", "m4a", "aac", "mp3"],
            2 => &LOSSLESS,
            0 => &["lq.mp3", "mp3"],
            _ => &["mp3"],
        };
        // скачанное для офлайна играем в том качестве, в каком скачали: без интернета другого не будет
        self.cache.find(&t.id, exts).or_else(|| if pinned { self.cache.find(&t.id, &crate::cache::EXTS) } else { None })
    }
    fn resolver(&self, api: &Service, t: &Track, lowest: bool) -> Resolver {
        let (api, t) = (api.clone(), t.clone());
        Arc::new(move || {
            let (api, t) = (api.clone(), t.clone());
            Box::pin(async move { api.audio(&t, lowest).await })
        })
    }
    async fn fetch(&self, api: &Service, t: &Track) -> Result<Media, String> {
        let q = self.quality();
        if q == 2 && !self.st.lock().no_lossless.contains(&t.id) {
            if let Some(m) = self.lossless(api, t).await {
                return Ok(m);
            }
        }
        let ext = if q == 0 { "lq.mp3" } else { "mp3" };
        let live = self.st.lock().settings.stream_playback;
        match self.cache.open(&t.id, ext, self.resolver(api, t, q == 0)) {
            Entry::Ready(p) => Ok(Media::File(p)),
            Entry::Loading(d) if live => {
                d.wait_bytes(STREAM_START).await.map_err(|e| e.message)?;
                Ok(if d.done() { Media::File(d.path.clone()) } else { Media::Live(d) })
            }
            Entry::Loading(d) => d.wait_done().await.map(Media::File).map_err(|e| e.message),
        }
    }
    /// FLAC без потерь. None — не вышло или его нет, играем MP3.
    async fn lossless(&self, api: &Service, t: &Track) -> Option<Media> {
        let ya = api.yandex()?.clone();
        let r: ApiResult<Option<Media>> = async {
            let first = ya.file_info(&t.id, "lossless").await?;
            let ext = match first.codec.as_str() {
                "flac" => "flac",
                "flac-mp4" => "mp4",
                "aac" | "he-aac" => "aac",
                "aac-mp4" | "he-aac-mp4" => "m4a",
                _ => {
                    self.st.lock().no_lossless.insert(t.id.clone());
                    return Ok(None);
                }
            };
            if let Some(l) = first.lufs {
                self.st.lock().loudness.insert(t.id.clone(), l);
            }
            let once = Arc::new(Mutex::new(Some(first)));
            let id = t.id.clone();
            let live = self.st.lock().settings.stream_playback && ext == "flac";
            let resolve: Resolver = Arc::new(move || {
                let (ya, id, first) = (ya.clone(), id.clone(), once.lock().take());
                Box::pin(async move {
                    let i = match first {
                        Some(i) => i,
                        None => ya.file_info(&id, "lossless").await?,
                    };
                    Ok(crate::cache::AudioSource { url: i.url, key: i.key, segments: vec![] })
                })
            });
            Ok(Some(match self.cache.open(&t.id, ext, resolve) {
                Entry::Ready(p) => Media::File(p),
                // FLAC расшифровывается на лету — ждать весь файл больше не нужно
                Entry::Loading(d) if live => {
                    d.wait_bytes(STREAM_START * 4).await?;
                    if d.done() { Media::File(d.path.clone()) } else { Media::Live(d) }
                }
                Entry::Loading(d) => Media::File(d.wait_done().await?),
            }))
        }
        .await;
        match r {
            Ok(m) => {
                self.st.lock().lossless_failures = 0;
                m
            }
            Err(e) => {
                warn(format!("Lossless для {} не получен: {e}", t.id));
                self.lossless_failed();
                None
            }
        }
    }
    fn lossless_failed(&self) {
        let n = {
            let mut s = self.st.lock();
            s.lossless_failures += 1;
            s.lossless_failures
        };
        if n == 1 {
            self.toast("Качество «без потерь» сейчас недоступно — играю MP3", 4.0);
        }
    }
    /// Скачать целиком в текущем качестве (предзагрузка и офлайн).
    pub(crate) async fn download(&self, api: &Service, t: &Track) -> Result<PathBuf, String> {
        if let Some(p) = self.cached_file(t) {
            return Ok(p);
        }
        match self.fetch(api, t).await? {
            Media::File(p) => Ok(p),
            Media::Live(d) => d.wait_done().await.map_err(|e| e.message),
        }
    }
    /// Выравнивание громкости к −14 LUFS. Громкость неизвестна — считаем трек средним по больнице.
    pub(crate) fn gain(&self, t: &Track) -> f32 {
        let known = {
            let s = self.st.lock();
            if !s.settings.normalize {
                return 1.0;
            }
            s.loudness.get(&t.id).copied()
        };
        let lufs = known.or_else(|| self.dj_store.get(&t.id).map(|a| a.lufs)).filter(|l| *l > -60.0).unwrap_or(-10.0);
        10f64.powf((-14.0 - lufs).clamp(-12.0, 6.0) / 20.0) as f32
    }
    /// Качает следующие треки заранее, по одному.
    pub(crate) fn prefetch(self: &Arc<Self>) {
        let (gen, list) = {
            let mut s = self.st.lock();
            if s.api.as_ref().is_none_or(|a| !a.has_files()) {
                return;
            }
            s.prefetch_gen += 1;
            let mut n = s.settings.prefetch_count.min(3);
            if s.settings.dj_mode && !s.room.inside {
                n = n.max(if !s.settings.dj_auto && s.settings.dj_smart_order { s.settings.dj_look_ahead } else { 1 });
            }
            (s.prefetch_gen, s.queue.peek_ahead(n))
        };
        self.spawn(|a| async move {
            for t in list {
                if a.st.lock().prefetch_gen != gen {
                    return;
                }
                let Some(api) = a.api() else { return };
                if !t.available || t.origin() == Origin::Local {
                    continue;
                }
                if a.cached_file(&t).is_none() && a.download(&api, &t).await.is_err() {
                    return;
                }
                a.analyze_if_needed(&t);
            }
        });
    }

    // ────────── события ──────────

    /// Трек на экране: цвета обложки и подписи.
    fn track_shown(self: &Arc<Self>, t: &Track) {
        let uri = t.cover_uri.clone().unwrap_or_default();
        if self.st.lock().palette.0 == uri {
            return;
        }
        let (url, id) = (t.cover(200), t.id.clone());
        self.spawn(|a| async move {
            let bytes = match crate::local::cover_file(&id) {
                Some(p) => tokio::fs::read(p).await.ok(),
                None => match url.filter(|u| u.starts_with("http")) {
                    Some(u) => match crate::api::http::client().get(crate::api::http::route(&u)).send().await {
                        Ok(r) if r.status().is_success() => r.bytes().await.ok().map(|b| b.to_vec()),
                        _ => None,
                    },
                    None => None,
                },
            };
            let p = match bytes {
                Some(b) => a.rt.spawn_blocking(move || crate::palette::from_bytes(&b)).await.ok().flatten(),
                None => None,
            }
            .unwrap_or_default();
            {
                let mut s = a.st.lock();
                if s.queue.current().is_none_or(|t| t.id != id) {
                    return;
                }
                s.palette = (uri, p);
            }
            a.changed(STATE);
        });
    }
    pub(crate) fn track_started(self: &Arc<Self>, t: &Track) {
        let wave = {
            let mut s = self.st.lock();
            s.report = Some((t.clone(), format!("{:032x}", rand::random::<u128>())));
            let now = chrono::Local::now();
            s.stats.count(t, now);
            s.history.retain(|h| h.track.id != t.id);
            s.history.insert(0, HistoryEntry { track: t.clone(), played_at: now });
            s.history.truncate(store::HISTORY_MAX);
            s.wave.as_ref().map(|w| (w.session.clone(), w.batch.clone()))
        };
        self.save_later(SAVE_HISTORY | SAVE_STATS | SAVE_SESSION);
        if let (Some((ses, b)), Some(api)) = (wave, self.api()) {
            let id = t.id.clone();
            self.spawn(|_| async move { api.wave_feedback(&ses, b.as_deref(), "trackStarted", Some(&id), None).await });
        }
        if t.is_preview {
            self.toast("Сервис отдаёт только 30-секундный фрагмент этого трека — целиком он доступен по подписке", 4.0);
        }
        self.analyze_if_needed(t);
        self.prefetch();
        self.spawn(|a| async move { a.fill_wave(false).await });
        self.host.emit("started", json!({"id": t.id}));
        self.room_track_started(t);
    }
    pub(crate) async fn engine_event(self: Arc<Self>, e: EngineEvent) {
        match e {
            EngineEvent::Ended => self.track_ended().await,
            EngineEvent::Advanced(id) => self.advanced(&id),
            EngineEvent::TrackFailed(m) => self.failed(&format!("\u{1}{m}"), false).await,
            EngineEvent::OutputFailed(m) => self.failed(&m, true).await,
            EngineEvent::DeviceChanged(n) => self.toast(format!("Звук переключён: {n}"), 2.6),
            EngineEvent::Buffering(b) => {
                self.st.lock().buffering = b;
                self.changed(STATE);
            }
        }
    }
    pub(crate) async fn track_ended(self: &Arc<Self>) {
        if self.sleep_at_track_end() || self.room_defers_next() {
            return;
        }
        self.next(true).await;
    }
    /// Движок сам перешёл на подготовленный трек.
    fn advanced(self: &Arc<Self>, id: &str) {
        self.flush_report(true);
        self.report_finished();
        let moved = {
            let mut s = self.st.lock();
            let p = s.prepared.take();
            s.dj.now = None;
            let t = s.queue.next(true).cloned();
            match t {
                Some(t) if p.is_some_and(|p| p.id == id) && t.id == id => {
                    s.gen += 1;
                    s.file = None;
                    s.fail_streak = 0;
                    s.has_media = true;
                    s.playing = true;
                    s.loading = false;
                    Some(t)
                }
                Some(_) => None,
                None => {
                    drop(s);
                    return self.stop();
                }
            }
        };
        match moved {
            Some(t) => {
                if self.sleep_at_track_end() {
                    // следующий уже зазвучал — останавливаемся в самом его начале
                    self.engine.seek(0.0);
                }
                self.track_shown(&t);
                self.track_started(&t);
                self.changed(STATE | QUEUE);
            }
            // очередь успели поменять — включаем то, что в ней действительно следующее
            None => self.play_current(),
        }
    }
    /// \u{1} в начале — сам файл не читается.
    pub(crate) async fn failed(self: &Arc<Self>, msg: &str, output: bool) {
        let pos = self.position();
        let (track, gen, file) = {
            let mut s = self.st.lock();
            s.has_media = false;
            s.playing = false;
            s.loading = false;
            s.ext = None;
            (s.queue.current().cloned(), s.gen, s.file.take())
        };
        self.changed(STATE);
        if output {
            // файл в порядке: ждём, пока подключат звук и нажмут ▶
            if let Some(t) = track {
                self.st.lock().resume_at = Some((t.id, pos));
            }
            self.engine.stop();
            return self.toast("Нет устройства вывода звука. Подключи наушники или колонки и нажми ▶", 4.0);
        }
        let broken = msg.starts_with('\u{1}');
        let msg = msg.trim_start_matches('\u{1}');
        if let (true, Some(f), Some(t)) = (broken, &file, &track) {
            if t.origin() != Origin::Local {
                self.engine.stop();
                let _ = std::fs::remove_file(f);
                if f.extension().is_some_and(|e| e != "mp3") {
                    warn(format!("Файл без потерь {} не читается ({msg}), беру MP3", t.id));
                    self.st.lock().no_lossless.insert(t.id.clone());
                    self.lossless_failed();
                    return self.play_current();
                }
            }
        }
        let streak = {
            let mut s = self.st.lock();
            s.fail_streak += 1;
            s.fail_streak
        };
        let title = track.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        error(format!("Не удалось воспроизвести «{title}»: {msg}"));
        self.toast(format!("Не получилось включить «{title}»: {}", short(msg)), 4.0);
        if self.room_retry(streak, gen).await {
            return;
        }
        if streak >= 4 {
            self.st.lock().fail_streak = 0;
            return self.stop();
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
        if self.st.lock().gen == gen {
            self.advance(false).await;
        }
    }

    // ────────── управление ──────────

    pub async fn toggle(self: &Arc<Self>) {
        let (media, playing, any) = {
            let s = self.st.lock();
            (s.has_media, s.playing, s.queue.current().is_some())
        };
        if !media {
            if self.st.lock().loading {
                return;
            }
            return if any { self.play_current() } else { self.start_my_wave().await };
        }
        self.set_playing(!playing);
        self.room_publish();
        if playing {
            self.save_later(SAVE_SESSION);
            self.paused_for_update();
        }
    }
    pub(crate) fn set_playing(self: &Arc<Self>, on: bool) {
        let ext = {
            let mut s = self.st.lock();
            if !s.has_media || s.playing == on {
                return;
            }
            s.playing = on;
            s.ext.is_some()
        };
        match (ext, on) {
            (true, true) => self.external_resume(),
            (true, false) => self.external_pause(),
            (false, true) => self.engine.play(),
            (false, false) => self.engine.pause(),
        }
        self.tick_note.notify_one();
        self.changed(STATE);
    }
    pub async fn next(self: &Arc<Self>, auto: bool) {
        if !auto && self.room_blocks() {
            return;
        }
        if auto { self.report_finished() } else { self.report_skip() }
        self.advance(auto).await;
    }
    async fn advance(self: &Arc<Self>, auto: bool) {
        let empty_wave = {
            let s = self.st.lock();
            if s.queue.is_empty() {
                return;
            }
            s.queue.source == Source::Wave && s.queue.remaining() == 0 && !(auto && s.queue.repeat == 2)
        };
        if empty_wave {
            self.fill_wave(true).await;
        }
        if self.st.lock().queue.next(auto).is_none() {
            self.stop();
            self.st.lock().resume_at = None;
            return self.paused_for_update();
        }
        if auto && self.restart_instead_of_next() {
            return;
        }
        self.play_current();
    }
    pub async fn prev(self: &Arc<Self>) {
        if self.room_blocks() {
            return;
        }
        if self.st.lock().has_media && self.position() > 3.0 {
            return self.seek(0.0);
        }
        self.report_skip();
        self.st.lock().queue.prev();
        self.play_current();
    }
    pub fn seek(self: &Arc<Self>, t: f64) {
        self.seek_silently(t);
        self.room_publish();
    }
    pub(crate) fn seek_silently(self: &Arc<Self>, t: f64) {
        let ext = {
            let mut s = self.st.lock();
            let t = t.clamp(0.0, (self.duration_of(&s) - 0.3).max(0.0));
            if !s.has_media {
                if let Some(id) = s.queue.current().map(|t| t.id.clone()) {
                    s.resume_at = Some((id, t));
                }
                None
            } else {
                Some((s.ext.is_some(), t))
            }
        };
        match ext {
            Some((true, t)) => self.external_seek(t),
            Some((false, t)) => {
                self.engine.seek(t);
                // переход считался от старого места
                self.st.lock().prepared = None;
            }
            None => {}
        }
        self.changed(STATE);
    }
    pub fn stop(self: &Arc<Self>) {
        self.flush_report(false);
        let ext = {
            let mut s = self.st.lock();
            s.gen += 1;
            s.has_media = false;
            s.playing = false;
            s.loading = false;
            s.prepared = None;
            s.ext.take()
        };
        if ext.is_some() {
            self.external_pause();
        }
        self.engine.stop();
        self.changed(STATE);
        self.room_publish();
    }
    pub fn toggle_shuffle(self: &Arc<Self>) {
        let on = {
            let mut s = self.st.lock();
            if s.queue.source == Source::Wave {
                drop(s);
                return self.toast("В волне порядок и так подбирается сам", 2.6);
            }
            s.settings.shuffle = !s.settings.shuffle;
            let on = s.settings.shuffle;
            s.queue.set_shuffle(on);
            on
        };
        self.save_later(SAVE_SETTINGS);
        self.queue_edited();
        self.toast(if on { "Перемешивание включено" } else { "Перемешивание выключено" }, 2.0);
    }
    pub fn cycle_repeat(self: &Arc<Self>) {
        let r = {
            let mut s = self.st.lock();
            s.settings.repeat = (s.settings.repeat + 1) % 3;
            s.queue.repeat = s.settings.repeat;
            s.settings.repeat
        };
        self.save_later(SAVE_SETTINGS);
        self.queue_edited();
        self.toast(["Повтор выключен", "Повтор списка", "Повтор трека"][r as usize], 2.0);
    }
    /// Порядок поменялся: подготовленный переход неверен, качать нужно другое, комната должна узнать.
    pub(crate) fn queue_edited(self: &Arc<Self>) {
        self.forget_prepared();
        self.changed(STATE | QUEUE);
        self.save_later(SAVE_SESSION);
        self.prefetch();
        self.room_publish();
    }
    pub(crate) fn forget_prepared(&self) {
        // звучат оба — переход уже не отменить, движок сам доложит
        if self.engine.mix_state().0 >= 0.0 {
            return;
        }
        let mut s = self.st.lock();
        s.prepared = None;
        s.prepare_failed = None;
        drop(s);
        self.engine.cancel_next();
    }
    pub fn play_next(self: &Arc<Self>, t: Track) {
        self.enqueue(t, true)
    }
    pub fn add_queue(self: &Arc<Self>, t: Track) {
        self.enqueue(t, false)
    }
    pub(crate) fn enqueue(self: &Arc<Self>, t: Track, next: bool) {
        if self.suggest_instead(&t) {
            return;
        }
        let first = {
            let mut s = self.st.lock();
            let first = s.queue.current().is_none();
            if next { s.queue.insert_next(t.clone()) } else { s.queue.add_end(t.clone()) }
            first
        };
        if first {
            return self.play_current();
        }
        self.queue_edited();
        self.toast(if next { format!("Следующим: «{}»", t.full_title()) } else { format!("В очереди: «{}»", t.full_title()) }, 2.2);
    }
    pub fn jump(self: &Arc<Self>, steps: usize) {
        if self.room_blocks() {
            return;
        }
        self.report_skip();
        if self.st.lock().queue.skip_ahead(steps).is_some() {
            self.play_current();
        }
    }

    // ────────── переход без паузы и кроссфейд ──────────

    pub(crate) fn prepare_next(self: &Arc<Self>) {
        let (cross, dj, gap) = {
            let s = self.st.lock();
            if !s.has_media || !s.playing || s.ext.is_some() || s.room.inside || s.update.restart_pending || s.sleep == Some(Sleep::TrackEnd) {
                return;
            }
            (s.settings.crossfade_seconds, s.settings.dj_mode || s.dj.now.is_some(), s.queue.source == Source::Wave && s.queue.remaining() == 0)
        };
        if dj {
            return self.dj_prepare();
        }
        if cross < 0 || gap || self.st.lock().prepared.is_some() {
            return;
        }
        let dur = self.engine.duration();
        let left = dur - self.engine.position();
        // текущий ещё качается — его настоящий конец неизвестен
        if dur <= 5.0 || left > cross as f64 + 6.0 || self.engine.buffered() < 1.0 {
            return;
        }
        self.prepare(Transition::plain(dur, cross as f64), false);
    }
    /// Открывает следующий трек и отдаёт движку вместе с планом. Файла ещё нет — просит докачать.
    pub(crate) fn prepare(self: &Arc<Self>, plan: Transition, dj: bool) {
        let next = {
            let mut s = self.st.lock();
            s.queue.peek_next().filter(|n| n.available && s.prepare_failed.as_ref() != Some(&n.id))
        };
        let Some(next) = next else { return };
        let Some(path) = self.cached_file(&next) else { return };
        let gen = {
            let mut s = self.st.lock();
            s.prepared = Some(Prepared { id: next.id.clone(), plan: plan.clone(), dj, announced: false });
            s.gen
        };
        let gain = self.gain(&next);
        let (outbinding,inbinding)=if plan.auto.is_some()&&plan.matched&&plan.in_delay==0.0{
            let s=self.st.lock();
            (s.queue.current().filter(|t|t.origin()==Origin::Local).and_then(|t|s.dj.stem_bindings.get(&t.id).cloned().map(|b|(t.id.clone(),b))),
             if next.origin()==Origin::Local{s.dj.stem_bindings.get(&next.id).cloned()}else{None})
        }else{(None,None)};
        let outbinding=outbinding.and_then(|(id,b)|self.local.path(&id).map(|p|(p,b)));
        self.spawn(|a| async move {
            let secs=next.seconds();
            let stem_rate_ok=(plan.rate-1.0).abs()<=0.02;
            let src=tokio::task::spawn_blocking(move||{
                let master=TrackSource::file(&path,secs)?;
                let incoming=if stem_rate_ok{inbinding.and_then(|b|b.open_for(&path).ok())}else{None};
                let outgoing=if stem_rate_ok{outbinding.and_then(|(p,b)|b.open_for(&p).ok())}else{None};
                Ok::<_,String>((master,outgoing,incoming))
            }).await;
            let mut s=a.st.lock();
            if s.gen!=gen||s.prepared.as_ref().is_none_or(|p|p.id!=next.id||p.plan!=plan){return;}
            let ok=match src{
                Ok(Ok((src,outgoing,incoming)))=>{
                    let mut actual=plan.clone();
                    if outgoing.is_some()||incoming.is_some(){
                        // Keep shared resampling phases; avoid independently
                        // WSOLA-stretching separated parts. Only <=2% retime.
                        actual.key_lock=false;
                        if let Some(info)=&mut actual.auto{info.source="stems";}
                    }
                    if let Some(p)=s.prepared.as_mut(){p.plan=actual.clone();}
                    a.engine.prepare(src,&next.id,gain,actual,outgoing,incoming)
                },
                _=>false
            };
            if !ok {s.prepared=None;s.prepare_failed=Some(next.id);}
        });
    }

    // ────────── волна ──────────

    pub(crate) fn wave_seeds(&self) -> Vec<String> {
        let s = self.st.lock();
        let c = &s.settings;
        let mut v = vec!["user:onyourwave".to_string()];
        for (k, x) in [("settingDiversity", &c.wave_diversity), ("settingMoodEnergy", &c.wave_mood), ("settingLanguage", &c.wave_language)] {
            if !x.is_empty() {
                v.push(format!("{k}:{x}"));
            }
        }
        v
    }
    pub(crate) async fn start_my_wave(self: &Arc<Self>) {
        match self.api() {
            Some(a) if a.has_wave() => self.start_wave(self.wave_seeds(), "Моя волна").await,
            Some(_) => {
                let sh = self.st.lock().settings.shuffle;
                self.play_liked(sh)
            }
            None => {}
        }
    }
    /// seeds: user:onyourwave — Моя волна, artist:123, track:123.
    pub async fn start_wave(self: &Arc<Self>, seeds: Vec<String>, label: &str) {
        let Some(api) = self.api().filter(|a| a.has_wave()) else { return };
        if self.room_blocks() {
            return;
        }
        let key = seeds.join(",");
        let same = {
            let s = self.st.lock();
            s.wave.as_ref().is_some_and(|w| w.key == key) && s.queue.current().is_some()
        };
        if same {
            // toggle может сам позвать волну — но не здесь: трек в очереди уже есть
            return Box::pin(self.toggle()).await;
        }
        self.host.emit("wave", json!({"loading": true}));
        let r = api.start_wave(&seeds).await;
        self.host.emit("wave", json!({"loading": false}));
        let b = match r {
            Ok(b) if !b.tracks.is_empty() => b,
            Ok(_) => return self.toast("Волна не вернула треков — попробуй ещё раз", 4.0),
            Err(e) => {
                error(format!("Волна не запустилась: {e}"));
                return self.toast(format!("Волна не запустилась: {}", short(&e.message)), 4.0);
            }
        };
        self.report_skip();
        {
            let mut s = self.st.lock();
            s.wave = Some(Wave { session: b.session.clone(), batch: b.batch.clone(), key, fetching: false });
            s.label = label.into();
            s.queue.set(b.tracks, 0, Source::Wave, Some(false));
            s.queue.repeat = if s.settings.repeat == 2 { 2 } else { 0 };
        }
        let api2 = api.clone();
        self.spawn(|_| async move { api2.wave_feedback(&b.session, b.batch.as_deref(), "radioStarted", None, None).await });
        self.host.emit("goto", json!({"page": "now"}));
        self.play_current();
    }
    async fn fill_wave(self: &Arc<Self>, force: bool) {
        let (api, session, played) = {
            let mut s = self.st.lock();
            let left = s.queue.remaining();
            let played: Vec<String> = { let v = s.queue.played_ids(); v[v.len().saturating_sub(50)..].to_vec() };
            let api = s.api.clone();
            let is_wave = s.queue.source == Source::Wave;
            let (Some(api), Some(w)) = (api, s.wave.as_mut().filter(|_| is_wave)) else { return };
            if w.fetching || (!force && left > 2) {
                return;
            }
            w.fetching = true;
            (api, w.session.clone(), played)
        };
        let r = api.wave_tracks(&session, &played).await;
        {
            let mut s = self.st.lock();
            let known: HashSet<String> = s.queue.upcoming(500).into_iter().chain(s.queue.current().cloned()).map(|t| t.id).collect();
            let Some(w) = s.wave.as_mut().filter(|w| w.session == session) else { return };
            w.fetching = false;
            match r {
                Ok(b) => {
                    w.batch = b.batch.or(w.batch.take());
                    s.queue.append(b.tracks.into_iter().filter(|t| !known.contains(&t.id)).collect());
                }
                Err(e) => return warn(format!("Волна не дала продолжения: {e}")),
            }
        }
        self.changed(QUEUE);
        self.prefetch();
    }
    fn wave_report(self: &Arc<Self>, kind: &'static str, whole: bool) {
        let x = {
            let s = self.st.lock();
            if !whole && !s.has_media {
                return;
            }
            match (&s.wave, s.queue.current(), &s.api) {
                (Some(w), Some(t), Some(a)) => {
                    let p = if whole { t.seconds() } else { self.position_of(&s) };
                    Some((a.clone(), w.session.clone(), w.batch.clone(), t.id.clone(), p))
                }
                _ => None,
            }
        };
        if let Some((api, ses, b, id, p)) = x {
            self.spawn(|_| async move { api.wave_feedback(&ses, b.as_deref(), kind, Some(&id), Some(p)).await });
        }
    }
    pub(crate) fn report_skip(self: &Arc<Self>) {
        self.wave_report("skip", false)
    }
    fn report_finished(self: &Arc<Self>) {
        self.wave_report("trackFinished", true)
    }
    /// Трек закончился или его сменили: журнал «Итогов» и отчёт Яндексу.
    pub(crate) fn flush_report(&self, at_end: bool) {
        let (t, id, end, api, uid) = {
            let mut s = self.st.lock();
            let Some((t, id)) = s.report.take() else { return };
            let end = if at_end { t.seconds() } else if s.has_media { self.position_of(&s) } else { 0.0 };
            (t, id, end, s.api.clone().filter(|_| s.settings.report_plays), s.account.as_ref().map(|a| a.uid))
        };
        if let Some(uid) = uid.filter(|_| end as i64 >= store::MIN_SECONDS) {
            store::append_play(uid, &PlayEvent { at: chrono::Local::now() - chrono::Duration::seconds(end as i64), id: t.id.clone(), seconds: end as i64 });
        }
        if let Some(Service::Yandex(y)) = api.filter(|_| end >= 3.0 && t.origin() == Origin::Yandex) {
            self.rt.spawn(async move { y.report_play(&t, end, &id).await });
        }
    }

    // ────────── лайки ──────────

    pub async fn toggle_like(self: &Arc<Self>, t: Track) {
        if t.origin() == Origin::Local {
            return self.toast("Это твой файл — лайки бывают только у треков сервиса", 3.0);
        }
        let Some(api) = self.api() else { return };
        let like = {
            let mut s = self.st.lock();
            // повторный клик до ответа сервера игнорируем
            if !s.like_pending.insert(t.id.clone()) {
                return;
            }
            !s.liked_ids.contains(&t.id)
        };
        self.apply_like(&t, like);
        match api.set_like(&t, like).await {
            Ok(()) => self.toast(if like { "Добавлено в «Мне нравится»" } else { "Удалено из «Мне нравится»" }, 2.2),
            Err(e) => {
                warn(format!("Лайк {} не сохранился: {e}", t.id));
                self.apply_like(&t, !like);
                self.toast(format!("Не получилось: {}", short(&e.message)), 3.0);
            }
        }
        self.st.lock().like_pending.remove(&t.id);
    }
    fn apply_like(self: &Arc<Self>, t: &Track, like: bool) {
        {
            let mut s = self.st.lock();
            s.liked.retain(|x| x.id != t.id);
            if like {
                s.liked.insert(0, t.clone());
                s.liked_ids.insert(t.id.clone());
            } else {
                s.liked_ids.remove(&t.id);
            }
        }
        self.host.emit("like", json!({"id": t.id, "liked": like, "track": t}));
        self.save_later(SAVE_LIBRARY);
        self.changed(STATE);
        self.liked_changed();
    }
    pub async fn dislike(self: &Arc<Self>) {
        let (api, t) = {
            let s = self.st.lock();
            (s.api.clone(), s.queue.current().cloned())
        };
        let (Some(api), Some(t)) = (api.filter(|a| a.has_dislike()), t) else { return };
        if t.origin() != Origin::Yandex {
            return self.toast("«Не нравится» бывает только у треков Яндекса", 3.0);
        }
        if let Err(e) = api.dislike(&t).await {
            return self.toast(format!("Не получилось: {}", short(&e.message)), 3.0);
        }
        if self.st.lock().liked_ids.contains(&t.id) {
            self.apply_like(&t, false);
        }
        self.toast("Больше не буду это рекомендовать", 2.4);
        self.next(false).await;
    }

    // ────────── сессия ──────────

    pub(crate) fn save_session(&self, at_next: bool) {
        let ses = {
            let s = self.st.lock();
            let Some(a) = &s.account else { return };
            let (tracks, index) = s.queue.snapshot(30, 200);
            if tracks.is_empty() {
                return;
            }
            store::Session {
                uid: a.uid,
                tracks,
                index: index as i64,
                position_seconds: if at_next { 0.0 } else { self.position_of(&s) },
                // волну продолжаем как обычный список: её сессия на сервере к тому времени истечёт
                source: if s.queue.source == Source::Wave { Source::Collection } else { s.queue.source } as u8,
                label: s.label.clone(),
            }
        };
        store::save_session(&ses);
    }
    pub(crate) async fn restore_session(self: &Arc<Self>) {
        let track = {
            let mut s = self.st.lock();
            if (!s.settings.resume_session && !self.launch.updated) || s.queue.current().is_some() {
                return;
            }
            let Some(ses) = s.account.as_ref().and_then(|a| store::load_session(a.uid)) else { return };
            s.wave = None;
            s.label = ses.label;
            s.queue.set(ses.tracks, ses.index as usize, ses.source.into(), Some(false));
            s.queue.repeat = s.settings.repeat;
            if s.settings.shuffle {
                s.queue.set_shuffle(true);
            }
            let Some(t) = s.queue.current().cloned() else { return };
            let mut p = ses.position_seconds.max(0.0);
            // почти доиграли — начнём трек сначала
            if t.duration_ms > 0 && p > t.seconds() - 10.0 {
                p = 0.0;
            }
            s.resume_at = Some((t.id.clone(), p));
            t
        };
        self.track_shown(&track);
        self.changed(STATE | QUEUE);
        if self.launch.resume_play {
            return self.toggle().await;
        }
        // скачиваем заранее, чтобы ▶ сработал мгновенно
        if let Some(api) = self.api().filter(|a| a.has_files() && track.available && track.origin() != Origin::Local) {
            self.spawn(|a| async move { drop(a.download(&api, &track).await) });
        }
    }
}
