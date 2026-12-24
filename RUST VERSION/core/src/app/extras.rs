//! Тексты, итоги, таймер сна, отчёт об ошибке.
use super::*;
use crate::{lyrics, recap, updater};
use once_cell::sync::Lazy;

type Found = Option<(Vec<lyrics::Line>, bool)>;
static LYRICS: Lazy<Mutex<VecDeque<(String, Found)>>> = Lazy::new(Default::default);
static TRANSLATED: Lazy<Mutex<HashMap<String, (String, Vec<String>)>>> = Lazy::new(Default::default);

impl App {
    // ────────── текст песни ──────────

    async fn find_lyrics(&self, id: &str) -> Result<Found, String> {
        if let Some(x) = LYRICS.lock().iter().find(|x| x.0 == id) {
            return Ok(x.1.clone());
        }
        let t = self.track(id).await?;
        let mut found: Option<(bool, String, bool)> = None;
        if let Some(api) = self.api().filter(|a| Kind::of(&t) == Some(a.kind())) {
            if t.has_sync_lyrics || !t.has_lyrics {
                found = api.lyrics(id, true).await.ok().flatten().map(|s| (true, s, false));
            }
            if found.is_none() {
                found = api.lyrics(id, false).await.ok().flatten().map(|s| (false, s, false));
            }
        }
        // у сервиса только текст без таймкодов — вдруг в открытой базе есть с ними
        if found.as_ref().is_none_or(|f| !f.0) {
            match lyrics::lrclib(&t).await {
                Ok(Some((sync, s))) if sync || found.is_none() => found = Some((sync, s, true)),
                Err(e) if found.is_none() => return Err(e.message),
                _ => {}
            }
        }
        let v = found.map(|(sync, s, open)| {
            let mut l = if sync { lyrics::parse_lrc(&s) } else { vec![] };
            if l.is_empty() {
                l = lyrics::parse_plain(&s);
            }
            (l, open)
        });
        let mut c = LYRICS.lock();
        c.push_front((id.into(), v.clone()));
        c.truncate(80);
        Ok(v)
    }
    pub(crate) async fn lyrics(&self, id: &str) -> Result<Value, String> {
        Ok(match self.find_lyrics(id).await? {
            Some((l, open)) => json!({"id": id, "lines": l, "open": open}),
            None => json!({"id": id, "lines": null}),
        })
    }
    pub(crate) async fn translate(&self, id: &str) -> Result<Value, String> {
        let known = TRANSLATED.lock().get(id).cloned();
        let (l, _) = self.find_lyrics(id).await?.ok_or("текста нет")?;
        let src: Vec<String> = l.into_iter().map(|l| if l.text == "♪" { String::new() } else { l.text }).collect();
        let (lang, out) = match known {
            Some(k) => k,
            None => {
                let r = lyrics::translate(&src, "ru").await.map_err(|_| "Переводчик не ответил, проверь интернет или VPN")?;
                TRANSLATED.lock().insert(id.into(), r.clone());
                r
            }
        };
        if lang.starts_with("ru") {
            return Ok(json!({"id": id, "russian": true}));
        }
        // перевод, совпавший с оригиналом («yeah»), не дублируем
        let out: Vec<String> = out.into_iter().zip(&src).map(|(t, s)| if s.is_empty() || t.eq_ignore_ascii_case(s) { String::new() } else { t }).collect();
        Ok(json!({"id": id, "lines": out}))
    }

    // ────────── итоги ──────────

    pub(crate) async fn recap(&self, id: &str) -> Result<Value, String> {
        let (uid, stats) = {
            let s = self.st.lock();
            (s.account.as_ref().map(|a| a.uid).ok_or("сначала войди в аккаунт")?, s.stats.clone())
        };
        let id = id.to_string();
        tokio::task::spawn_blocking(move || {
            let log = store::load_plays(uid);
            let periods = recap::periods(&log);
            // по умолчанию — свежий месяц, где уже есть что показать
            let id = if !id.is_empty() {
                id
            } else {
                periods.iter().filter(|p| p.id.starts_with('m')).find(|p| recap::build(&p.id, &log, &stats).plays >= 10).map(|p| p.id.clone()).unwrap_or_else(|| "all".into())
            };
            let r = recap::build(&id, &log, &stats);
            json!({"id": id, "title": periods.iter().find(|p| p.id == id).map(|p| p.title.clone()), "periods": periods, "data": r})
        })
        .await
        .map_err(|e| e.to_string())
    }
    pub(crate) fn announce_recap(&self) {
        use chrono::Datelike;
        let now = chrono::Local::now();
        let Some(uid) = self.st.lock().account.as_ref().map(|a| a.uid) else { return };
        if now.day() > 7 {
            return;
        }
        let prev = now.date_naive().with_day(1).and_then(|d| d.pred_opt()).unwrap_or(now.date_naive());
        let p = recap::month(prev.year(), prev.month());
        let key = format!("{uid}:{}", p.id);
        if self.st.lock().settings.recap_announced == key {
            return;
        }
        let Some((from, to)) = recap::range(&p.id) else { return };
        if store::load_plays(uid).iter().filter(|e| e.at >= from && e.at < to && e.seconds >= store::MIN_SECONDS).count() < 20 {
            return;
        }
        self.st.lock().settings.recap_announced = key;
        self.save_later(SAVE_SETTINGS);
        self.host.emit("recap", json!({"title": p.title, "id": p.id}));
    }

    // ────────── таймер сна ──────────

    /// Минуты; -1 — после текущего трека; 0 — выключить.
    pub(crate) fn set_sleep(self: &Arc<Self>, minutes: i64) {
        let text = {
            let mut s = self.st.lock();
            match minutes {
                0 => {
                    s.sleep = None;
                    "Таймер сна выключен".to_string()
                }
                -1 => {
                    s.sleep = Some(Sleep::TrackEnd);
                    "Остановлю после этого трека".into()
                }
                m => {
                    s.sleep = Some(Sleep::At(Instant::now() + Duration::from_secs(m as u64 * 60)));
                    format!("Музыка остановится в {}", (chrono::Local::now() + chrono::Duration::minutes(m)).format("%H:%M"))
                }
            }
        };
        self.forget_prepared();
        self.toast(text, 2.6);
        self.changed(STATE);
        self.tick_note.notify_one();
    }
    pub(crate) fn check_sleep(self: &Arc<Self>) {
        let fade = {
            let mut s = self.st.lock();
            let left = match s.sleep {
                Some(Sleep::At(t)) => t.saturating_duration_since(Instant::now()).as_secs_f64(),
                Some(Sleep::TrackEnd) if s.has_media => self.duration_of(&s) - self.position_of(&s),
                _ => return,
            };
            if left > 10.0 {
                return;
            }
            // до конца трека надо успеть: иначе следующий начнётся и сразу оборвётся
            let end = s.sleep == Some(Sleep::TrackEnd);
            s.sleep = None;
            (if end { left - 0.5 } else { left }).clamp(0.3, 10.0)
        };
        self.spawn(|a| async move {
            let v = a.settings();
            let gen = a.st.lock().gen;
            let begin = Instant::now();
            loop {
                let part = begin.elapsed().as_secs_f64() / fade;
                let same = {
                    let s = a.st.lock();
                    s.playing && s.gen == gen
                };
                if !same || part >= 1.0 {
                    break;
                }
                a.engine.set_volume(v.volume * (1.0 - part), v.muted);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // в комнате засыпаем только сами
            a.leave_room(true);
            a.set_playing(false);
            a.apply_audio();
            a.save_later(SAVE_SESSION);
            a.changed(STATE);
            a.toast("Спокойной ночи, музыка на паузе", 4.0);
        });
    }
    /// Трек кончился раньше, чем часы успели заметить.
    pub(crate) fn sleep_at_track_end(self: &Arc<Self>) -> bool {
        let hit = {
            let mut s = self.st.lock();
            let hit = s.sleep == Some(Sleep::TrackEnd);
            if hit {
                s.sleep = None;
            }
            hit
        };
        if hit {
            self.set_playing(false);
            self.toast("Спокойной ночи, музыка на паузе", 4.0);
            self.changed(STATE);
        }
        hit
    }

    // ────────── ошибка ──────────

    pub(crate) fn report_bug(&self) -> Result<Value, String> {
        let service = self.st.lock().service.map(|k| k.title()).unwrap_or("нет");
        let desktop = std::env::var_os("USERPROFILE").or(std::env::var_os("HOME")).map(|h| PathBuf::from(h).join("Desktop")).filter(|p| p.is_dir());
        let path = updater::bug_archive(&desktop.unwrap_or_else(std::env::temp_dir), service).map_err(|e| e.to_string())?;
        self.host.open_url(&updater::issue_url(&self.bug_repo(), service));
        Ok(json!(path.to_string_lossy()))
    }
}
