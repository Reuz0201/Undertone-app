//! Своя «Моя волна», миксы и «похожие» для Spotify: рекомендаций и похожих артистов его API не даёт никому.
//! Собираем из топа и истории слушателя, лайков, поиска по артистам и жанрам, соавторов и чужих плейлистов.
//! Пропуски и дослушивания меняют, кого ставить дальше.
use super::http::*;
use super::spotify::*;
use crate::models::*;
use crate::util::*;
use parking_lot::Mutex;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MY_WAVE: &str = "user:onyourwave";

#[derive(Default)]
pub struct Radio {
    taste: tokio::sync::Mutex<Option<(Instant, Arc<Taste>)>>,
    sessions: Mutex<HashMap<String, Session>>,
    built: Mutex<HashMap<String, (Instant, Vec<Track>)>>,
    pub(super) info: Mutex<HashMap<String, Artist>>,
}

#[derive(Default, Clone)]
pub struct Taste {
    pub artists: Vec<Artist>,
    pub short: Vec<Track>,
    pub medium: Vec<Track>,
    pub long: Vec<Track>,
    pub recent: Vec<Track>,
    pub liked: Vec<Track>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Mix {
    pub id: String,
    pub title: String,
    pub sub: String,
    pub cover: Option<String>,
}

impl Taste {
    /// Знакомое без повторов: самое актуальное первым.
    pub fn familiar(&self) -> Vec<Track> {
        let mut v: Vec<Track> =
            [&self.short, &self.recent, &self.medium, &self.liked, &self.long].into_iter().flatten().filter(|t| t.available).cloned().collect();
        dedup(&mut v);
        v
    }
    pub fn weights(&self) -> Vec<(String, String, f64)> {
        let mut w: HashMap<String, (String, f64)> = HashMap::new();
        let mut add = |id: &str, name: &str, x: f64| {
            if !id.is_empty() && !name.is_empty() {
                w.entry(id.into()).or_insert_with(|| (name.into(), 0.0)).1 += x;
            }
        };
        let n = self.artists.len() as f64 + 1.0;
        for (i, a) in self.artists.iter().enumerate() {
            add(&a.id, &a.name, 3.0 * (1.0 - i as f64 / n));
        }
        for (list, x) in [(&self.short[..], 1.0), (&self.recent, 0.6), (&self.liked[..self.liked.len().min(300)], 0.4)] {
            for a in list.iter().filter_map(|t| t.artist_refs.first()) {
                add(&a.id, &a.name, x);
            }
        }
        let mut v: Vec<_> = w.into_iter().map(|(id, (n, x))| (id, n, x)).collect();
        v.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        v
    }
    pub fn genres(&self) -> Vec<(String, f64)> {
        let mut w: HashMap<String, f64> = HashMap::new();
        for (i, a) in self.artists.iter().enumerate() {
            for g in &a.genres {
                *w.entry(g.to_lowercase()).or_default() += 1.0 / (1.0 + i as f64 * 0.15);
            }
        }
        let mut v: Vec<_> = w.into_iter().collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }
}

/// Кто с кем записывал треки: артист → соавтор → (имя, сколько раз).
fn collaborators(tracks: &[Track]) -> HashMap<String, HashMap<String, (String, usize)>> {
    let mut m: HashMap<String, HashMap<String, (String, usize)>> = HashMap::new();
    for t in tracks {
        for a in &t.artist_refs {
            for b in t.artist_refs.iter().filter(|b| b.id != a.id && !b.id.is_empty()) {
                m.entry(a.id.clone()).or_default().entry(b.id.clone()).or_insert_with(|| (b.name.clone(), 0)).1 += 1;
            }
        }
    }
    m
}

/// Одна волна (или сборка микса): что уже было, кого пропускают, откуда брать новое.
#[derive(Clone)]
struct Session {
    rng: StdRng,
    familiar_ratio: f64,
    exclude_liked: bool,
    prefer_popular: bool,
    pool: Vec<Track>,
    artists: Vec<(String, String, f64)>,
    genres: Vec<(String, f64)>,
    seen: HashSet<String>,
    penalty: HashMap<String, f64>,
    liked: HashSet<String>,
}

fn main_artist(t: &Track) -> String {
    t.artist_refs.first().map(|a| a.id.clone()).filter(|i| !i.is_empty()).unwrap_or_else(|| t.artists_text())
}

impl Session {
    fn add_artist(&mut self, id: &str, name: &str, w: f64) {
        if id.is_empty() || name.is_empty() {
            return;
        }
        match self.artists.iter_mut().find(|a| a.0 == id) {
            Some(a) => a.2 = a.2.max(w),
            None => self.artists.push((id.into(), name.into(), w)),
        }
    }
    fn feedback(&mut self, t: &Track, skipped: bool) {
        *self.penalty.entry(main_artist(t)).or_default() += if skipped { 1.0 } else { -0.5 };
        if !skipped {
            for a in &t.artist_refs {
                let w = self.artists.iter().find(|x| x.0 == a.id).map(|x| x.2 + 0.5).unwrap_or(1.0);
                self.add_artist(&a.id, &a.name, w);
            }
        }
    }
    fn pick(&mut self, weights: &[f64]) -> Option<usize> {
        let total: f64 = weights.iter().map(|w| w.max(0.0)).sum();
        if total <= 0.0 {
            return None;
        }
        let mut x = self.rng.gen::<f64>() * total;
        for (i, w) in weights.iter().enumerate() {
            x -= w.max(0.0);
            if x <= 0.0 && *w > 0.0 {
                return Some(i);
            }
        }
        weights.iter().rposition(|w| *w > 0.0)
    }
    /// Пачка из знакомого и нового: не больше двух треков артиста, без сыгранного и «забаненных» пропусками.
    fn compose(&mut self, fresh: Vec<Track>, size: usize) -> Vec<Track> {
        let mut per: HashMap<String, usize> = HashMap::new();
        let mut pool = self.pool.clone();
        pool.shuffle(&mut self.rng);
        let want_known = (size as f64 * self.familiar_ratio).round() as usize;
        let (mut known, mut new) = (vec![], vec![]);
        let (seen, penalty, liked, exclude) = (&mut self.seen, &self.penalty, &self.liked, self.exclude_liked);
        let mut take = |t: &Track, discovery: bool| {
            let key = main_artist(t);
            if !t.available || seen.contains(&t.id) || penalty.get(&key).copied().unwrap_or(0.0) >= 2.0 {
                return false;
            }
            if (discovery && exclude && liked.contains(&t.id)) || per.get(&key).copied().unwrap_or(0) >= 2 {
                return false;
            }
            *per.entry(key).or_default() += 1;
            seen.insert(t.id.clone());
            true
        };
        for t in &pool {
            if known.len() >= want_known {
                break;
            }
            if take(t, false) {
                known.push(t.clone());
            }
        }
        for t in fresh {
            if new.len() + known.len() >= size {
                break;
            }
            if take(&t, true) {
                new.push(t);
            }
        }
        // нового не хватило — добираем знакомым, чтобы волна не обрывалась
        if !exclude {
            for t in &pool {
                if known.len() + new.len() >= size {
                    break;
                }
                if take(t, false) {
                    known.push(t.clone());
                }
            }
        }
        // знакомое — через равные промежутки среди нового
        let mut out = new;
        if !known.is_empty() {
            let step = ((out.len() + known.len()) / known.len()).max(1);
            for (i, t) in known.into_iter().enumerate() {
                let jitter = self.rng.gen_range(0..(step / 2).max(1));
                let at = (i * step + jitter).min(out.len());
                out.insert(at, t);
            }
        }
        out
    }
}

impl Radio {
    pub(super) async fn taste(&self, api: &Spotify) -> Arc<Taste> {
        let mut slot = self.taste.lock().await;
        if let Some((at, t)) = &*slot {
            if at.elapsed() < Duration::from_secs(1800) {
                return t.clone();
            }
        }
        let (a1, a2, t1, t2, t3, recent) = tokio::join!(
            api.top("artists", "short_term"),
            api.top("artists", "medium_term"),
            api.top("tracks", "short_term"),
            api.top("tracks", "medium_term"),
            api.top("tracks", "long_term"),
            api.recent()
        );
        let mut seen = HashSet::new();
        let mut artists: Vec<Artist> =
            a1.iter().chain(&a2).map(parse_artist).filter(|a| !a.id.is_empty() && seen.insert(a.id.clone())).collect();
        let tr = |v: Vec<serde_json::Value>| api.remember(v.iter().filter_map(any_track).collect());
        let mut taste =
            Taste { short: tr(t1), medium: tr(t2), long: tr(t3), recent: api.remember(recent), liked: api.liked.lock().clone(), ..Default::default() };
        if artists.is_empty() {
            for (id, ..) in taste.weights().into_iter().take(8) {
                artists.extend(self.artist_info(api, &id).await);
            }
        }
        for a in &artists {
            self.info.lock().insert(a.id.clone(), a.clone());
        }
        taste.artists = artists;
        let t = Arc::new(taste);
        *slot = Some((Instant::now(), t.clone()));
        t
    }
    async fn artist_info(&self, api: &Spotify, id: &str) -> Option<Artist> {
        if let Some(a) = self.info.lock().get(id) {
            return Some(a.clone());
        }
        let a = parse_artist(&api.get_cached(&format!("/artists/{}", raw(id))).await.ok()?);
        self.info.lock().insert(a.id.clone(), a.clone());
        Some(a)
    }
}

impl Spotify {
    async fn find_tracks(&self, q: &str, offset: usize) -> Vec<Track> {
        match self.get_cached(&format!("/search?q={}&type=track&limit=10&offset={offset}", enc(q))).await {
            Ok(r) => self.remember(items(&r, "tracks").filter_map(any_track).collect()),
            Err(_) => vec![],
        }
    }
    async fn artist_tracks(&self, id: &str, name: &str, s: &mut Session) -> Vec<Track> {
        let q = format!("artist:\"{name}\"");
        let offset = if s.prefer_popular { 0 } else { s.rng.gen_range(0..4) * 10 };
        let of = |v: Vec<Track>| v.into_iter().filter(|t| t.artist_refs.iter().any(|a| a.id == id)).collect::<Vec<_>>();
        let mut mine = of(self.find_tracks(&q, offset).await);
        if mine.is_empty() && offset > 0 {
            mine = of(self.find_tracks(&q, 0).await);
        }
        for a in mine.iter().flat_map(|t| &t.artist_refs).filter(|a| a.id != id) {
            if !s.artists.iter().any(|x| x.0 == a.id) {
                s.artists.push((a.id.clone(), a.name.clone(), 0.7));
            }
        }
        mine
    }
    async fn genre_artists(&self, genre: &str, offset: usize) -> Vec<Artist> {
        let r = self.get_cached(&format!("/search?q={}&type=artist&limit=10&offset={offset}", enc(&format!("genre:\"{genre}\"")))).await;
        let v: Vec<Artist> = r.iter().flat_map(|r| items(r, "artists")).map(parse_artist).filter(|a| !a.id.is_empty()).collect();
        let mut info = self.radio.info.lock();
        for a in &v {
            info.entry(a.id.clone()).or_insert_with(|| a.clone());
        }
        v
    }
    /// Чужой плейлист с этим артистом: люди, которые ставят его рядом с другими, — лучшие рекомендации.
    async fn playlist_neighbours(&self, name: &str, s: &mut Session) -> Vec<Track> {
        let r = self.get_cached(&format!("/search?q={}&type=playlist&limit=10", enc(name))).await;
        let ids: Vec<String> =
            r.iter().flat_map(|r| items(r, "playlists")).filter(|p| jstr(&p["owner"], "id") != "spotify").map(|p| jstr(p, "id")).collect();
        let Some(id) = ids.choose(&mut s.rng) else { return vec![] };
        match self.get_cached(&format!("/playlists/{id}/items?limit=50")).await {
            Ok(r) => {
                let v = jarr(&r, "items").iter().filter_map(|e| e.get("item").or(e.get("track")).and_then(any_track)).collect();
                self.remember(v).into_iter().filter(|t| !t.id.starts_with("sp-ep_")).collect()
            }
            Err(_) => vec![],
        }
    }

    async fn discover(&self, s: &mut Session, need: usize) -> Vec<Track> {
        let mut fresh: Vec<Track> = vec![];
        for _ in 0..8 {
            if fresh.iter().filter(|t| !s.seen.contains(&t.id)).count() >= need * 2 {
                break;
            }
            let (a, g) = (!s.artists.is_empty(), !s.genres.is_empty());
            let w = [if a { 3.0 } else { 0.0 }, if g { 1.5 } else { 0.0 }, if g { 1.0 } else { 0.0 }, if a { 2.0 } else { 0.0 }];
            let Some(src) = s.pick(&w) else { break };
            let aw: Vec<f64> = s
                .artists
                .iter()
                .map(|(id, _, w)| {
                    let p = s.penalty.get(id).copied().unwrap_or(0.0);
                    if p >= 2.0 { 0.0 } else { w - p * 0.5 }
                })
                .collect();
            let gw: Vec<f64> = s.genres.iter().map(|g| g.1).collect();
            match src {
                0 | 3 => {
                    let Some(i) = s.pick(&aw) else { continue };
                    let (id, name, _) = s.artists[i].clone();
                    fresh.extend(if src == 0 { self.artist_tracks(&id, &name, s).await } else { self.playlist_neighbours(&name, s).await });
                }
                1 => {
                    let Some(i) = s.pick(&gw) else { continue };
                    let deep = if s.prefer_popular { 3 } else { 15 };
                    let off = s.rng.gen_range(0..deep) * 10;
                    let q = format!("genre:\"{}\"", s.genres[i].0);
                    fresh.extend(self.find_tracks(&q, off).await);
                }
                _ => {
                    let Some(i) = s.pick(&gw) else { continue };
                    let genre = s.genres[i].0.clone();
                    let off = s.rng.gen_range(0..4) * 10;
                    let mut peers = self.genre_artists(&genre, off).await;
                    peers.retain(|p| !s.artists.iter().any(|a| a.0 == p.id));
                    if let Some(p) = peers.choose(&mut s.rng).cloned() {
                        s.add_artist(&p.id, &p.name, 0.8);
                        fresh.extend(self.artist_tracks(&p.id, &p.name, s).await);
                    }
                }
            }
        }
        dedup(&mut fresh);
        fresh.shuffle(&mut s.rng);
        fresh
    }

    async fn session(&self, seeds: &[String], rng: StdRng) -> Session {
        let taste = self.taste().await;
        let liked = self.liked.lock().iter().map(|t| t.id.clone()).collect();
        let diversity = seeds.iter().find_map(|s| s.strip_prefix("settingDiversity:")).unwrap_or("").to_string();
        let main = seeds.iter().find(|s| !s.starts_with("setting")).cloned().unwrap_or_else(|| MY_WAVE.into());
        let known = taste.familiar();
        let mut s = Session {
            rng,
            familiar_ratio: 0.25,
            exclude_liked: false,
            prefer_popular: false,
            pool: vec![],
            artists: vec![],
            genres: vec![],
            seen: HashSet::new(),
            penalty: HashMap::new(),
            liked,
        };
        let ranked = |g: &[String]| g.iter().enumerate().map(|(i, g)| (g.clone(), 1.0 / (1.0 + i as f64))).collect::<Vec<_>>();
        if let Some(id) = main.strip_prefix("artist:") {
            s.pool = known.iter().filter(|t| t.artist_refs.iter().any(|a| a.id == id)).cloned().collect();
            if let Some(a) = self.radio.artist_info(self, id).await {
                s.genres = ranked(&a.genres);
                s.add_artist(id, &a.name, 4.0);
            }
            for (cid, (n, c)) in collaborators(&known).remove(id).unwrap_or_default() {
                s.add_artist(&cid, &n, 1.0 + c as f64 * 0.5);
            }
        } else if let Some(id) = main.strip_prefix("track:") {
            s.familiar_ratio = 0.15;
            if let Some(t) = self.tracks(&[id.to_string()]).await.ok().and_then(|v| v.into_iter().next()) {
                s.seen.insert(t.id.clone());
                s.pool = known.iter().filter(|k| k.artist_refs.iter().any(|a| t.artist_refs.contains(a))).cloned().collect();
                for (i, a) in t.artist_refs.iter().enumerate() {
                    s.add_artist(&a.id, &a.name, if i == 0 { 3.0 } else { 2.0 });
                }
                if let Some(lead) = t.artist_refs.first() {
                    if let Some(a) = self.radio.artist_info(self, &lead.id).await {
                        s.genres = ranked(&a.genres);
                    }
                }
            }
        } else if let Some(g) = main.strip_prefix("genre:") {
            s.familiar_ratio = 0.3;
            let info = self.radio.info.lock();
            let has = |id: &str| info.get(id).is_some_and(|a| a.genres.iter().any(|x| x.eq_ignore_ascii_case(g)));
            s.pool = known.iter().filter(|t| t.artist_refs.iter().any(|a| has(&a.id))).cloned().collect();
            s.genres = vec![(g.into(), 1.0)];
            for a in taste.artists.iter().filter(|a| has(&a.id)).take(10) {
                s.add_artist(&a.id, &a.name, 2.0);
            }
        } else {
            s.familiar_ratio = match diversity.as_str() {
                "favorite" => 0.7,
                "discover" => 0.0,
                _ => 0.35,
            };
            s.exclude_liked = diversity == "discover";
            s.prefer_popular = diversity == "popular";
            s.genres = taste.genres().into_iter().take(8).collect();
            for (id, n, w) in taste.weights().into_iter().take(30) {
                s.add_artist(&id, &n, w);
            }
            for (cid, (n, _)) in collaborators(&known).into_values().flatten() {
                if !s.artists.iter().any(|a| a.0 == cid) {
                    s.add_artist(&cid, &n, 0.6);
                }
            }
            s.pool = known;
        }
        s
    }
    async fn next_batch(&self, s: &mut Session, size: usize) -> Vec<Track> {
        let need = (size - (size as f64 * s.familiar_ratio).round() as usize).max(1);
        let fresh = self.discover(s, need).await;
        s.compose(fresh, size)
    }

    pub async fn start_wave(&self, seeds: &[String]) -> ApiResult<WaveBatch> {
        let mut s = self.session(seeds, StdRng::from_entropy()).await;
        let tracks = self.next_batch(&mut s, 10).await;
        if tracks.is_empty() {
            return Err(ApiError::msg("мало данных о вкусе — лайкни пару треков или перезайди в Spotify, чтобы Undertone видел историю"));
        }
        let id = format!("{:016x}", rand::random::<u64>());
        self.radio.sessions.lock().insert(id.clone(), s);
        Ok(WaveBatch { session: id, batch: None, tracks })
    }
    pub async fn wave_tracks(&self, session: &str, played: &[String]) -> ApiResult<WaveBatch> {
        let saved = self.radio.sessions.lock().get(session).cloned();
        let mut s = match saved {
            Some(s) => s,
            None => self.session(&[MY_WAVE.into()], StdRng::from_entropy()).await,
        };
        s.seen.extend(played.iter().map(|p| bare_id(p).to_string()));
        let tracks = self.next_batch(&mut s, 8).await;
        // пока подбирали, могли прийти пропуски — их не теряем
        let mut all = self.radio.sessions.lock();
        if let Some(cur) = all.get(session) {
            s.penalty = cur.penalty.clone();
        }
        all.insert(session.into(), s);
        Ok(WaveBatch { session: session.into(), batch: None, tracks })
    }
    /// Пропуск в первые 30 секунд — минус артисту; дослушал — плюс, и его соавторы идут в источники.
    pub fn wave_feedback(&self, session: &str, kind: &str, track: Option<&str>, played: Option<f64>) {
        let Some(t) = track.and_then(|t| self.known.lock().get(bare_id(t)).cloned()) else { return };
        if let Some(s) = self.radio.sessions.lock().get_mut(session) {
            match kind {
                "skip" if played.unwrap_or(0.0) < 30.0 => s.feedback(&t, true),
                "trackFinished" => s.feedback(&t, false),
                _ => {}
            }
        }
    }

    pub async fn similar(&self, id: &str) -> ApiResult<Vec<Track>> {
        if id.starts_with("sp-ep_") {
            return Ok(vec![]);
        }
        let key = format!("similar:{id}");
        if let Some((at, v)) = self.radio.built.lock().get(&key) {
            if at.elapsed() < Duration::from_secs(1800) {
                return Ok(v.clone());
            }
        }
        let mut s = self.session(&[format!("track:{id}")], StdRng::seed_from_u64(today_seed() ^ str_seed(id))).await;
        let v = self.next_batch(&mut s, 20).await;
        self.radio.built.lock().insert(key, (Instant::now(), v.clone()));
        Ok(v)
    }
    pub(super) async fn similar_artists(&self, a: &Artist, tracks: &[Track]) -> Vec<Artist> {
        let mut collab: Vec<_> = collaborators(tracks).remove(&a.id).unwrap_or_default().into_iter().collect();
        collab.sort_by(|x, y| y.1 .1.cmp(&x.1 .1).then(x.0.cmp(&y.0)));
        let mut out: Vec<Artist> = vec![];
        for (id, (name, _)) in collab.into_iter().take(8) {
            out.push(self.radio.info.lock().get(&id).cloned().unwrap_or(Artist { id, name, ..Default::default() }));
        }
        if let Some(g) = a.genres.first() {
            out.extend(self.genre_artists(g, 0).await);
        }
        let mut seen = HashSet::from([a.id.clone()]);
        out.retain(|x| seen.insert(x.id.clone()));
        out.truncate(14);
        // соавторам не хватает картинок — догружаем карточки
        for x in out.iter_mut().filter(|x| x.cover_uri.is_none()).take(6) {
            if let Some(full) = self.radio.artist_info(self, &x.id).await {
                *x = full;
            }
        }
        out
    }

    // ────────── миксы ──────────

    pub async fn mixes(&self) -> Vec<Mix> {
        let t = self.taste().await;
        let cover = |v: &[Track], i: usize| v.get(i).or(v.first()).and_then(|t| t.cover(300));
        let mix = |id: &str, title: &str, sub: &str, cover: Option<String>| Mix { id: id.into(), title: title.into(), sub: sub.into(), cover };
        let known = t.familiar();
        let mut v = vec![
            mix("daily", "Ежедневный микс", "Любимое вперемешку с новым", cover(&known, 0)),
            mix("discover", "Открытия", "Новое по твоим жанрам и артистам", cover(&known, 3)),
        ];
        for (id, title, sub, list) in [
            ("top-short", "Твой топ месяца", "Последние 4 недели", &t.short),
            ("top-medium", "Твой топ за полгода", "Что держится дольше месяца", &t.medium),
            ("recent", "Недавно играли", "Последнее, что звучало в Spotify", &t.recent),
            ("top-long", "Любимое за всё время", "С тобой дольше всех", &t.long),
        ] {
            if !list.is_empty() {
                v.push(mix(id, title, sub, cover(list, 0)));
            }
        }
        for (g, _) in t.genres().into_iter().take(5) {
            let mut c = g.chars();
            let name = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
            let img = t.artists.iter().find(|a| a.genres.iter().any(|x| x.eq_ignore_ascii_case(&g))).and_then(|a| a.cover_uri.clone());
            v.push(mix(&format!("genre:{g}"), &name, "Знакомое и новое в жанре", img));
        }
        for (id, name, _) in t.weights().into_iter().take(5) {
            let img = self.radio.info.lock().get(&id).and_then(|a| a.cover_uri.clone());
            v.push(mix(&format!("artist:{id}"), &format!("{name} и похожие"), "Артист, соавторы и близкие", img));
        }
        v
    }
    /// Собранный микс не меняется весь день: зерно — от даты.
    pub async fn mix_tracks(&self, id: &str) -> ApiResult<Vec<Track>> {
        let key = format!("mix:{}:{id}", today_seed());
        if let Some((_, v)) = self.radio.built.lock().get(&key) {
            return Ok(v.clone());
        }
        let t = self.taste().await;
        let list = |v: &Vec<Track>| {
            let mut v = v.clone();
            v.retain(|t| t.available);
            dedup(&mut v);
            v
        };
        let v = match id {
            "top-short" => list(&t.short),
            "top-medium" => list(&t.medium),
            "top-long" => list(&t.long),
            "recent" => list(&t.recent),
            _ => {
                let seeds: Vec<String> = match id {
                    "daily" => vec![MY_WAVE.into()],
                    "discover" => vec![MY_WAVE.into(), "settingDiversity:discover".into()],
                    other => vec![other.into()],
                };
                let mut s = self.session(&seeds, StdRng::seed_from_u64(today_seed() ^ str_seed(id))).await;
                if id == "daily" {
                    s.familiar_ratio = 0.5;
                }
                let mut out = vec![];
                for _ in 0..6 {
                    let b = self.next_batch(&mut s, 10).await;
                    if b.is_empty() || out.len() >= 40 {
                        break;
                    }
                    out.extend(b);
                }
                out
            }
        };
        self.radio.built.lock().insert(key, (Instant::now(), v.clone()));
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(id: &str, artist: &str) -> Track {
        Track { id: id.into(), title: id.into(), artist_refs: vec![ArtistRef { id: artist.into(), name: artist.into() }], artists: vec![artist.into()], ..Default::default() }
    }
    fn session(pool: Vec<Track>) -> Session {
        Session {
            rng: StdRng::seed_from_u64(1),
            familiar_ratio: 0.5,
            exclude_liked: false,
            prefer_popular: false,
            pool,
            artists: vec![],
            genres: vec![],
            seen: HashSet::new(),
            penalty: HashMap::new(),
            liked: HashSet::new(),
        }
    }
    #[test]
    fn no_more_than_two_per_artist_and_no_repeats() {
        let pool = (0..10).map(|i| t(&format!("k{i}"), &format!("a{}", i % 5))).collect();
        let mut s = session(pool);
        let fresh = (0..10).map(|i| t(&format!("n{i}"), "one")).collect();
        let v = s.compose(fresh, 10);
        assert!(v.iter().filter(|t| t.artists[0] == "one").count() <= 2);
        let ids: HashSet<_> = v.iter().map(|t| &t.id).collect();
        assert_eq!(ids.len(), v.len());
        let again = s.compose(vec![], 10);
        assert!(again.iter().all(|t| !v.iter().any(|o| o.id == t.id)));
    }
    #[test]
    fn two_early_skips_ban_artist() {
        let mut s = session(vec![t("a", "x"), t("b", "x"), t("c", "y")]);
        s.feedback(&t("q", "x"), true);
        s.feedback(&t("w", "x"), true);
        assert!(s.compose(vec![], 5).iter().all(|t| t.artists[0] != "x"));
    }
    #[test]
    fn collaborators_are_mutual() {
        let mut a = t("1", "x");
        a.artist_refs.push(ArtistRef { id: "y".into(), name: "y".into() });
        let c = collaborators(&[a.clone(), a]);
        assert_eq!(c["x"]["y"].1, 2);
        assert_eq!(c["y"]["x"].1, 2);
    }
}
