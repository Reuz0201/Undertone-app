//! Поиск, страницы альбомов, артистов и плейлистов, медиатека Spotify, офлайн, подборки, свои файлы.
use super::*;
use crate::api::spotify as sp;
use crate::smart::{self, SmartPlaylist};

type R = Result<Value, String>;
fn e2s(e: crate::api::ApiError) -> String {
    e.message
}
fn count_line(v: &[Track]) -> String {
    let n = v.len() as i64;
    let t: f64 = v.iter().map(|t| t.seconds()).sum();
    format!("{n} {}{}", plural(n, "трек", "трека", "треков"), if t > 0.0 { format!(" · {}", total_time(t)) } else { String::new() })
}
fn join(v: &[String]) -> String {
    v.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

impl App {
    fn need(&self) -> Result<Service, String> {
        self.api().ok_or_else(|| "сначала войди в аккаунт".into())
    }
    fn need_spotify(&self) -> Result<Arc<sp::Spotify>, String> {
        self.need()?.spotify().cloned().ok_or_else(|| "это есть только у Spotify".into())
    }

    // ────────── поиск ──────────

    pub(crate) async fn search(&self, q: &str) -> R {
        let r = self.need()?.search(q).await.map_err(e2s)?;
        let tracks = self.remember("search", r.tracks);
        let episodes = self.remember("search-episodes", r.episodes);
        Ok(json!({
            "query": q, "best": r.best.map(|(kind, v)| json!({"kind": kind, "item": v})), "tracks": tracks, "total": r.tracks_total,
            "artists": r.artists, "albums": r.albums, "playlists": r.playlists, "shows": r.shows, "books": r.books, "episodes": episodes,
        }))
    }
    /// Дальше по поиску: list дополняется, чтобы играть его целиком.
    pub(crate) async fn search_more(&self, q: &str, kind: &str, page: usize) -> R {
        let api = self.need()?;
        if kind != "track" && kind != "episode" {
            let Some(s) = api.spotify() else { return Ok(json!([])) };
            return s.search_cards(q, kind, page).await.map_err(e2s);
        }
        let more = match (kind, api.spotify()) {
            ("episode", Some(s)) => serde_json::from_value(s.search_cards(q, kind, page).await.map_err(e2s)?).unwrap_or_default(),
            _ => api.search_tracks(q, page).await.map_err(e2s)?,
        };
        let key = if kind == "track" { "search" } else { "search-episodes" };
        let mut all = self.list(key).map(|l| l.to_vec()).unwrap_or_default();
        let have: HashSet<String> = all.iter().map(|t| t.id.clone()).collect();
        let fresh: Vec<Track> = more.into_iter().filter(|t| !have.contains(&t.id)).collect();
        all.extend(fresh.clone());
        self.remember(key, all);
        Ok(json!(fresh))
    }
    /// Ctrl+K: коротко обо всём, свои файлы и ссылки тоже.
    pub(crate) async fn quick(&self, q: &str) -> R {
        let q = q.trim();
        if q.is_empty() {
            let v: Vec<Track> = {
                let s = self.st.lock();
                let cur = s.queue.current().map(|t| t.id.clone());
                s.history.iter().map(|h| h.track.clone()).filter(|t| Some(&t.id) != cur.as_ref()).take(6).collect()
            };
            return Ok(json!({"recent": self.remember("quick", v)}));
        }
        if let Some((kind, id)) = parse_link(q) {
            return Ok(json!({"link": {"kind": kind, "id": id}}));
        }
        let local = self.local.search(q, 3);
        let r = match self.need()?.search(q).await {
            Ok(r) => r,
            Err(_) if !local.is_empty() => Default::default(),
            Err(e) => return Err(e.message),
        };
        let tracks: Vec<Track> = r.tracks.into_iter().filter(|t| t.available).take(5).collect();
        Ok(json!({
            "best": r.best.filter(|b| b.0 != "track").map(|(kind, v)| json!({"kind": kind, "item": v})),
            "tracks": self.remember("quick", tracks), "local": self.remember("quick-local", local),
            "artists": r.artists.into_iter().take(3).collect::<Vec<_>>(), "albums": r.albums.into_iter().take(3).collect::<Vec<_>>(),
            "playlists": r.playlists.into_iter().take(2).collect::<Vec<_>>(),
        }))
    }

    // ────────── страницы ──────────

    pub(crate) async fn page(self: &Arc<Self>, kind: &str, id: &str, owner: i64) -> R {
        let key = format!("{kind}:{id}");
        let sp_uri = |k: &str| (Origin::of(id) == Origin::Spotify).then(|| sp::to_uri(id, k));
        Ok(match kind {
            "artist" => {
                let p = self.need()?.artist(id).await.map_err(e2s)?;
                let a = &p.artist;
                let likes = if a.likes_count > 0 { format!("{} {}", spaced(a.likes_count), plural(a.likes_count, "лайк", "лайка", "лайков")) } else { String::new() };
                let mut out = json!({
                    "kind": "artist", "head": "Артист", "title": a.name, "cover": a.cover_uri, "round": true, "sub": join(&[a.genres.iter().take(3).cloned().collect::<Vec<_>>().join(", "), likes]),
                    "label": a.name.clone(), "albums": p.albums, "singles": p.singles, "appears": p.appears, "similar": p.similar,
                    "followed": p.followed, "uri": sp_uri("artist"), "empty": "У артиста нет доступных треков",
                });
                out["tracks"] = self.remember(&key, p.tracks);
                out
            }
            "album" => {
                let (a, t) = self.need()?.album(id).await.map_err(e2s)?;
                let head = match a.kind.as_str() {
                    "single" => "Сингл",
                    "compilation" => "Сборник",
                    "show" => "Подкаст",
                    "book" => "Аудиокнига",
                    _ => "Альбом",
                };
                let saved = match self.need()?.spotify().zip(sp_uri("album")) {
                    Some((s, u)) => s.saved(&u).await,
                    None => None,
                };
                json!({
                    "kind": "album", "head": head, "title": a.title, "cover": a.cover_uri, "artists": a.artists, "about": a.about, "followed": saved, "uri": sp_uri("album"),
                    "sub": join(&[if a.year > 0 { a.year.to_string() } else { String::new() }, count_line(&t)]),
                    "label": format!("{head} «{}»", a.title), "empty": "Здесь нет доступных треков", "tracks": self.remember(&key, t),
                })
            }
            "playlist" => {
                let api = self.need()?;
                let (p, t) = api.playlist(owner, id).await.map_err(e2s)?;
                let saved = match api.spotify().zip(sp_uri("playlist")).filter(|_| !p.editable) {
                    Some((s, u)) => s.saved(&u).await,
                    None => None,
                };
                let key = format!("playlist:{owner}:{id}");
                self.offline_refresh(&key, &p.title, &t);
                json!({
                    "kind": "playlist", "head": "Плейлист", "title": p.title, "cover": p.cover_uri.clone().or_else(|| t.first().and_then(|t| t.cover_uri.clone())), "about": p.about,
                    "sub": join(&[p.owner_name.clone(), count_line(&t)]), "label": format!("Плейлист «{}»", p.title), "empty": "Плейлист пуст",
                    "editable": p.editable, "playlist": p, "followed": saved, "uri": sp_uri("playlist"), "tracks": self.remember(&key, t),
                })
            }
            "smart" => {
                let r = self.smart_rules().into_iter().find(|r| r.id == id).ok_or("подборки больше нет")?;
                let t = self.smart_tracks(&r);
                json!({
                    "kind": "smart", "head": "Подборка", "title": r.name, "cover": t.first().and_then(|t| t.cover_uri.clone()), "sub": join(&[describe(&r), count_line(&t)]),
                    "label": format!("Подборка «{}»", r.name), "rule": r, "empty": "Под эти правила пока ничего не подошло", "tracks": self.remember(&key, t),
                })
            }
            "mix" => {
                let s = self.need_spotify()?;
                let m = s.mixes().await.into_iter().find(|m| m.id == id).ok_or("такого микса нет")?;
                let t = s.mix_tracks(id).await.map_err(e2s)?;
                json!({
                    "kind": "mix", "head": "Микс", "title": m.title, "cover": m.cover, "sub": join(&[m.sub.clone(), count_line(&t)]), "label": m.title.clone(),
                    "empty": "Микс пока пуст: послушай что-нибудь в Spotify", "tracks": self.remember(&key, t),
                })
            }
            "company" => {
                let (t, common, theirs) = self.company_mix().await?;
                json!({
                    "kind": "company", "head": "Плейлист компании", "title": "Микс компании", "cover": t.first().and_then(|t| t.cover_uri.clone()),
                    "sub": join(&[count_line(&t), format!("общих {common}, от друзей {theirs}"), "обновится завтра".into()]), "label": "Микс компании", "empty": "Микс пуст", "tracks": self.remember(&key, t),
                })
            }
            "similar" => {
                let t = self.track(id).await?;
                let v = self.need()?.similar(&t).await.map_err(e2s)?;
                json!({
                    "kind": "similar", "head": "Похожее", "title": t.full_title(), "cover": t.cover_uri, "sub": count_line(&v), "label": format!("Похоже на «{}»", t.title),
                    "empty": "Похожего не нашлось", "tracks": self.remember(&key, v),
                })
            }
            _ => return Err("нет такой страницы".into()),
        })
    }
    pub(crate) async fn playlists(&self) -> R {
        Ok(json!(self.need()?.playlists().await.map_err(e2s)?))
    }
    pub(crate) async fn playlist_edit(self: &Arc<Self>, op: &str, a: &Value) -> R {
        let api = self.need()?;
        let kind = jstr(a, "kind");
        let out = match op {
            "create" => json!(api.create_playlist(jstr(a, "title").trim()).await.map_err(e2s)?),
            "rename" => json!(api.rename_playlist(&kind, jstr(a, "title").trim()).await.map_err(e2s)?),
            "about" => json!(self.need_spotify()?.edit_playlist(&kind, json!({"description": jstr(a, "text")})).await.map_err(e2s)?),
            "delete" => {
                api.delete_playlist(&kind).await.map_err(e2s)?;
                Value::Null
            }
            "add" => {
                let t = self.track(&jstr(a, "id")).await?;
                if t.origin() == Origin::Local {
                    return Err("свой файл в плейлист сервиса не добавить".into());
                }
                let p: Playlist = serde_json::from_value(a["playlist"].clone()).map_err(|e| e.to_string())?;
                let p = api.add_to_playlist(&p, &t).await.map_err(e2s)?;
                self.toast(format!("«{}» добавлен в «{}»", t.title, p.title), 2.6);
                json!(p)
            }
            "remove" => json!(api.remove_from_playlist(&kind, &jstr(a, "id"), jint(a, "index") as usize).await.map_err(e2s)?),
            "move" => {
                self.need_spotify()?.move_in_playlist(&kind, jint(a, "from") as usize, jint(a, "to") as usize).await.map_err(e2s)?;
                Value::Null
            }
            _ => return Err("нет такого действия".into()),
        };
        Ok(out)
    }

    // ────────── медиатека Spotify ──────────

    pub(crate) async fn spotify_library(&self, what: &str) -> R {
        let v = self.need_spotify()?.library(what).await.map_err(e2s)?;
        if let Some(t) = v.get("Tracks") {
            let t: Vec<Track> = serde_json::from_value(t.clone()).unwrap_or_default();
            return Ok(json!({"tracks": self.remember("sp-episodes", t)}));
        }
        Ok(json!({"albums": v.get("Albums"), "artists": v.get("Artists")}))
    }
    pub(crate) async fn spotify_save(&self, uri: &str, on: bool) -> R {
        self.need_spotify()?.save(uri, on).await.map_err(e2s)?;
        Ok(json!(on))
    }
    pub(crate) async fn mixes(&self) -> R {
        Ok(match self.need()?.spotify() {
            Some(s) => json!(s.mixes().await),
            None => json!([]),
        })
    }

    // ────────── подборки ──────────

    fn smart_tracks(&self, r: &SmartPlaylist) -> Vec<Track> {
        let local = self.local.tracks();
        let s = self.st.lock();
        // «случайно» меняется раз в день, а не при каждом открытии
        smart::evaluate(r, &s.liked, &local, &s.stats, chrono::Local::now(), today_seed() ^ str_seed(&r.id))
    }
    pub(crate) fn smart_view(&self) -> Value {
        json!(self
            .smart_rules()
            .iter()
            .map(|r| {
                let t = self.smart_tracks(r);
                json!({"rule": r, "sub": describe(r), "count": t.len(), "covers": t.iter().filter_map(|t| t.cover_uri.clone()).take(4).collect::<Vec<_>>()})
            })
            .collect::<Vec<_>>())
    }
    pub(crate) fn smart_preview(&self, a: &Value) -> R {
        let r: SmartPlaylist = serde_json::from_value(a["rule"].clone()).map_err(|e| e.to_string())?;
        Ok(json!(self.smart_tracks(&r).len()))
    }
    pub(crate) fn smart_save(&self, a: &Value) -> R {
        let mut r: SmartPlaylist = serde_json::from_value(a["rule"].clone()).map_err(|e| e.to_string())?;
        if r.id.is_empty() {
            r.id = SmartPlaylist::default().id;
        }
        if r.name.trim().is_empty() {
            r.name = "Моя подборка".into();
        }
        let mut v = self.smart_rules();
        match v.iter_mut().find(|x| x.id == r.id) {
            Some(x) => *x = r.clone(),
            None => v.push(r.clone()),
        }
        self.st.lock().settings.smart_playlists = Some(v);
        self.save_later(SAVE_SETTINGS);
        Ok(json!(r))
    }
    pub(crate) fn smart_delete(&self, id: &str) {
        let mut v = self.smart_rules();
        v.retain(|r| r.id != id);
        self.st.lock().settings.smart_playlists = Some(v);
        self.save_later(SAVE_SETTINGS);
    }

    // ────────── свои файлы ──────────

    pub(crate) fn local_view(&self) -> Value {
        let t = self.local.tracks();
        let (folders, scanning) = {
            let s = self.st.lock();
            (s.settings.local_folders.clone(), s.scanning)
        };
        json!({"folders": folders, "scanning": scanning, "sub": count_line(&t), "tracks": self.remember("local", t)})
    }
    pub(crate) fn scan_local(self: &Arc<Self>, quiet: bool) {
        let folders = {
            let mut s = self.st.lock();
            if s.scanning.is_some() {
                return;
            }
            s.scanning = Some(0);
            s.settings.local_folders.clone()
        };
        let a = self.clone();
        self.rt.spawn_blocking(move || {
            let was = a.local.count();
            let n = a.local.scan(&folders, |n| {
                a.st.lock().scanning = Some(n);
                a.host.emit("local", json!({"scanning": n}));
            });
            a.st.lock().scanning = None;
            a.host.emit("local", json!({"done": true}));
            if !quiet || n != was {
                a.toast(format!("Мои файлы: {n} {}", plural(n as i64, "трек", "трека", "треков")), 2.6);
            }
        });
    }
    pub(crate) fn local_folder(self: &Arc<Self>, path: &str, add: bool) -> Result<(), String> {
        if add && !std::path::Path::new(path).is_dir() {
            return Err("такой папки нет".into());
        }
        {
            let mut s = self.st.lock();
            s.settings.local_folders.retain(|f| f != path);
            if add {
                s.settings.local_folders.push(path.into());
            }
        }
        self.save_later(SAVE_SETTINGS);
        self.scan_local(false);
        Ok(())
    }

    // ────────── офлайн ──────────

    pub(crate) fn offline_view(&self) -> Value {
        let (all, running) = {
            let s = self.st.lock();
            (s.offline.collections.clone(), s.offline_running)
        };
        let m: HashMap<String, Value> = all
            .into_iter()
            .map(|(k, c)| {
                let ready = c.track_ids.iter().filter(|i| self.cache.find(i, &crate::cache::EXTS).is_some()).count();
                (k, json!({"title": c.title, "ready": ready, "total": c.track_ids.len()}))
            })
            .collect();
        json!({"items": m, "running": running})
    }
    pub(crate) fn offline_toggle(self: &Arc<Self>, key: &str, title: &str) -> Result<(), String> {
        if self.st.lock().offline.collections.remove(key).is_some() {
            self.offline_saved();
            self.toast(format!("«{title}» больше не хранится офлайн"), 2.6);
            return Ok(());
        }
        if let Some(a) = self.api().filter(|a| !a.has_files()) {
            return Err(format!("{} не разрешает скачивать музыку в сторонние плееры, офлайн есть только в его приложении", a.kind().title()));
        }
        let t: Vec<Track> = self.list(key).ok_or("список устарел, открой его ещё раз")?.iter().filter(|t| t.available && t.origin() != Origin::Local).cloned().collect();
        self.st.lock().offline.collections.insert(key.into(), store::OfflineItem { title: title.into(), track_ids: t.iter().map(|t| t.id.clone()).collect() });
        self.offline_saved();
        let n = t.iter().filter(|t| self.cache.find(&t.id, &crate::cache::EXTS).is_none()).count() as i64;
        self.toast(if n == 0 { format!("«{title}» уже на диске") } else { format!("Скачиваю «{title}»: {n} {}", plural(n, "трек", "трека", "треков")) }, 3.0);
        self.offline_queue(t);
        Ok(())
    }
    fn offline_saved(&self) {
        let pinned = {
            let s = self.st.lock();
            s.offline.save();
            s.offline.pinned()
        };
        self.cache.set_pinned(pinned);
        self.changed(OFFLINE);
    }
    /// Скачанный список пополнился — докачиваем новое.
    fn offline_refresh(self: &Arc<Self>, key: &str, title: &str, t: &[Track]) {
        let t: Vec<Track> = t.iter().filter(|t| t.available && t.origin() != Origin::Local).cloned().collect();
        {
            let mut s = self.st.lock();
            let Some(c) = s.offline.collections.get_mut(key) else { return };
            let ids: Vec<String> = t.iter().map(|t| t.id.clone()).collect();
            if c.track_ids != ids {
                *c = store::OfflineItem { title: title.into(), track_ids: ids };
            }
        }
        self.offline_saved();
        self.offline_queue(t);
    }
    pub(crate) fn liked_changed(self: &Arc<Self>) {
        self.publish_likes(false);
        let has = self.st.lock().offline.collections.contains_key("liked");
        if has {
            let l = self.st.lock().liked.clone();
            self.offline_refresh("liked", "Мне нравится", &l);
        }
    }
    fn offline_queue(self: &Arc<Self>, t: Vec<Track>) {
        {
            let mut s = self.st.lock();
            for t in t {
                if self.cache.find(&t.id, &crate::cache::EXTS).is_none() && s.offline_queue.iter().all(|q| q.id != t.id) {
                    s.offline_queue.push_back(t);
                }
            }
            if s.offline_running || s.offline_queue.is_empty() {
                return;
            }
            s.offline_running = true;
        }
        self.spawn(|a| async move {
            let (mut fails, mut shown) = (0, Instant::now());
            loop {
                let t = {
                    let mut s = a.st.lock();
                    let Some(t) = s.offline_queue.pop_front() else { break };
                    if !s.offline.collections.values().any(|c| c.track_ids.contains(&t.id)) {
                        continue;
                    }
                    t
                };
                let Some(api) = a.api().filter(|a| a.has_files()) else { break };
                match a.download(&api, &t).await {
                    Ok(_) => fails = 0,
                    Err(e) => {
                        warn(format!("Офлайн: {} не скачан: {e}", t.id));
                        fails += 1;
                        // сеть пропала — не крутим очередь вхолостую
                        if fails >= 3 {
                            break;
                        }
                    }
                }
                if shown.elapsed() > Duration::from_secs(1) {
                    shown = Instant::now();
                    a.changed(OFFLINE);
                }
            }
            {
                let mut s = a.st.lock();
                s.offline_running = false;
                s.offline_queue.clear();
            }
            a.changed(OFFLINE);
        });
    }
    pub(crate) fn history_view(&self) -> Value {
        let (h, t) = {
            let s = self.st.lock();
            (s.history.iter().map(|h| h.played_at.format("%Y-%m-%dT%H:%M:%S").to_string()).collect::<Vec<_>>(), s.history.iter().map(|h| h.track.clone()).collect())
        };
        json!({"at": h, "tracks": self.remember("history", t)})
    }
    pub(crate) fn clear_history(&self) {
        self.st.lock().history.clear();
        self.save_later(SAVE_HISTORY);
    }
}

fn spaced(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}
/// Вставили ссылку на трек, альбом, артиста или плейлист Яндекса или Spotify.
pub(crate) fn parse_link(s: &str) -> Option<(String, String)> {
    if let Some((k, id)) = sp::parse_link(s) {
        return Some((if k == "show" || k == "audiobook" { "album".into() } else if k == "episode" { "track".into() } else { k }, id));
    }
    let u = url::Url::parse(s.trim()).ok()?;
    if !u.host_str()?.starts_with("music.yandex.") {
        return None;
    }
    let p: Vec<&str> = u.path_segments()?.filter(|x| !x.is_empty()).collect();
    let num = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.to_string());
    match p.as_slice() {
        ["album", _, "track", t, ..] | ["track", t, ..] => Some(("track".into(), num(t)?)),
        ["album", a, ..] => Some(("album".into(), num(a)?)),
        ["artist", a, ..] => Some(("artist".into(), num(a)?)),
        _ => None,
    }
}
pub(crate) fn describe(r: &SmartPlaylist) -> String {
    use smart::{DayPart, Sort, Source};
    let mut v = vec![match r.source {
        Source::Liked => "Из лайков",
        Source::Played => "Из прослушанного",
        Source::Local => "Из моих файлов",
        Source::All => "Из всего",
    }
    .to_string()];
    if r.not_played_days > 0 {
        v.push(format!("не слушал {} дн.", r.not_played_days));
    }
    if r.played_within_days > 0 {
        v.push(format!("слушал за {} дн.", r.played_within_days));
    }
    if r.min_plays > 0 {
        v.push(format!("от {} раз", r.min_plays));
    }
    v.extend(match r.day_part {
        DayPart::Any => None,
        DayPart::Night => Some("ночью".into()),
        DayPart::Morning => Some("утром".into()),
        DayPart::Day => Some("днём".into()),
        DayPart::Evening => Some("вечером".into()),
    });
    if !r.artist_contains.trim().is_empty() {
        v.push(format!("артист «{}»", r.artist_contains.trim()));
    }
    v.push(
        match r.sort {
            Sort::Random => "вперемешку",
            Sort::MostPlayed => "сначала любимые",
            Sort::RecentlyPlayed => "сначала недавние",
            Sort::LongAgo => "сначала забытые",
            Sort::Newest => "сначала новые",
        }
        .into(),
    );
    v.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links() {
        assert_eq!(parse_link("https://music.yandex.ru/album/12/track/345?utm=x"), Some(("track".into(), "345".into())));
        assert_eq!(parse_link("https://music.yandex.kz/artist/9"), Some(("artist".into(), "9".into())));
        assert_eq!(parse_link("https://open.spotify.com/show/6mTel3azvnK8isLs4VujvF").unwrap().0, "album");
        assert_eq!(parse_link("просто поиск"), None);
        assert_eq!(spaced(1234567), "1\u{a0}234\u{a0}567");
    }
}
