//! Spotify Web API, уровень Personal (декабрь 2026). Берём всё, что он отдаёт: каталог целиком — треки, артисты,
//! альбомы, плейлисты (в том числе чужие), подкасты и аудиокниги, — медиатеку, подписки, топ и историю,
//! устройства и правку плейлистов. Чего API не даёт никому (рекомендации, «похожие», топ-треки артиста),
//! собираем сами — см. radio.rs. Звук Spotify играет только своим плеером.
//!
//! id внутри приложения: sp-<id> у трека, sp-ep_<id> у выпуска подкаста, sp-show_<id> / sp-book_<id> вместо альбома.
use super::http::*;
use super::radio::{Radio, Taste};
use crate::models::*;
use crate::util::*;
use futures_util::{stream, StreamExt};
use parking_lot::Mutex;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const BASE: &str = "https://api.spotify.com/v1";
const MAX_LIKES: usize = 10_000;
const MAX_PLAYLIST: usize = 10_000;
/// Каталог меняется редко: повторно открытая страница не тратит лимит запросов.
const CACHE_TTL: Duration = Duration::from_secs(600);

pub struct Spotify {
    http: Http,
    gate: Semaphore,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
    pub(super) known: Mutex<HashMap<String, Track>>,
    pub(super) liked: Mutex<Vec<Track>>,
    pub(super) radio: Radio,
    user: Mutex<String>,
    /// Вход старый: нет прав на топ и историю.
    pub no_history: AtomicBool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub active: bool,
    pub restricted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Remote {
    pub device: Option<String>,
    pub track: Option<String>,
    pub playing: bool,
    pub progress_ms: i64,
    pub duration_ms: i64,
}

pub fn to_id(uri: &str) -> String {
    if uri.is_empty() || uri.starts_with("sp-") {
        return uri.into();
    }
    let parts: Vec<&str> = uri.split(':').collect();
    match parts.as_slice() {
        [_, "episode", id] | [_, "chapter", id] => format!("sp-ep_{id}"),
        [.., id] => format!("sp-{id}"),
        _ => String::new(),
    }
}
pub fn raw(id: &str) -> &str {
    let b = bare_id(id);
    let b = b.strip_prefix("sp-").unwrap_or(b);
    b.split_once('_').map(|(_, x)| x).unwrap_or(b)
}
/// spotify:track:… для трека, spotify:episode:… для выпуска; kind — для альбомов, артистов, плейлистов.
pub fn to_uri(id: &str, kind: &str) -> String {
    if id.starts_with("spotify:") {
        return id.into();
    }
    let kind = match id.strip_prefix("sp-").and_then(|r| r.split_once('_')).map(|(p, _)| p) {
        Some("ep") => "episode",
        Some("show") => "show",
        Some("book") => "audiobook",
        _ => kind,
    };
    format!("spotify:{kind}:{}", raw(id))
}

/// Ссылка или URI из Spotify → что открыть: ("playlist", "sp-…").
pub fn parse_link(text: &str) -> Option<(String, String)> {
    let t = text.trim();
    let (kind, id) = if let Some(rest) = t.strip_prefix("spotify:") {
        let mut p = rest.split(':');
        (p.next()?.to_string(), p.next()?.to_string())
    } else {
        let u = url::Url::parse(t).ok()?;
        if u.host_str()? != "open.spotify.com" {
            return None;
        }
        let mut p = u.path_segments()?.filter(|s| !s.starts_with("intl-") && *s != "embed");
        (p.next()?.to_string(), p.next()?.to_string())
    };
    if id.len() < 10 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let id = match kind.as_str() {
        "track" | "artist" | "album" | "playlist" => format!("sp-{id}"),
        "episode" => format!("sp-ep_{id}"),
        "show" => format!("sp-show_{id}"),
        "audiobook" => format!("sp-book_{id}"),
        _ => return None,
    };
    Some((kind, id))
}

/// Номер аккаунта для локальных файлов — тот же, что считала версия на C#: история и лайки подхватятся.
pub fn uid_for(user: &str) -> i64 {
    let mut h: u64 = 14695981039346656037;
    for b in user.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    -(1_000_000_000_000_000i64 + (h % 1_000_000_000_000_000) as i64)
}

fn friendly(e: ApiError) -> ApiError {
    let m = e.message.to_lowercase();
    let text = match e.status {
        _ if m.contains("premium") => "нужен Spotify Premium — без него сторонние плееры Spotify не играют",
        Some(403) if m.contains("not registered") => "этот аккаунт не добавлен в приложение Spotify — добавь его в Dashboard → User Management",
        Some(403) if m.contains("scope") => "не хватает прав — выйди из Spotify в меню профиля и войди снова",
        Some(404) if m.contains("device") => "устройство Spotify не найдено — открой приложение Spotify",
        Some(429) => "Spotify просит подождать — слишком много запросов",
        _ => return e,
    };
    ApiError { message: text.into(), status: e.status }
}

impl Spotify {
    pub fn new(token: String, refresh: Option<Refresh>) -> Self {
        Spotify {
            http: Http::new(token, refresh, "Bearer", "Spotify"),
            gate: Semaphore::new(6),
            cache: Default::default(),
            known: Default::default(),
            liked: Default::default(),
            radio: Radio::default(),
            user: Default::default(),
            no_history: AtomicBool::new(false),
        }
    }

    async fn call(&self, method: Method, path: &str, body: Body) -> ApiResult<Value> {
        let url = if path.starts_with("http") { path.to_string() } else { format!("{BASE}{path}") };
        let _permit = self.gate.acquire().await;
        self.http.json(method, &url, body).await.map_err(friendly)
    }
    pub(super) async fn get(&self, path: &str) -> ApiResult<Value> {
        self.call(Method::GET, path, Body::None).await
    }
    /// То же, но каталожные ответы помним десять минут.
    pub(super) async fn get_cached(&self, path: &str) -> ApiResult<Value> {
        if let Some((at, v)) = self.cache.lock().get(path) {
            if at.elapsed() < CACHE_TTL {
                return Ok(v.clone());
            }
        }
        let v = self.get(path).await?;
        let mut c = self.cache.lock();
        if c.len() > 400 {
            c.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
            if c.len() > 400 {
                c.clear();
            }
        }
        c.insert(path.into(), (Instant::now(), v.clone()));
        Ok(v)
    }
    fn forget(&self, part: &str) {
        self.cache.lock().retain(|k, _| !k.contains(part));
    }

    /// Все страницы (items + next). Если сервер считает limit слишком большим — повторяем с десятью.
    async fn paged(&self, path: &str, max: usize) -> ApiResult<Vec<Value>> {
        let mut out = vec![];
        let mut next = Some(path.to_string());
        let mut pages = 0;
        while let Some(p) = next.take() {
            let r = match self.get(&p).await {
                Err(e) if e.is(&[400]) && pages == 0 && !p.contains("limit=10") => {
                    let small = regex::Regex::new(r"limit=\d+").expect("шаблон").replace(&p, "limit=10").into_owned();
                    self.get(&small).await?
                }
                r => r?,
            };
            out.extend(jarr(&r, "items").iter().filter(|x| x.is_object()).cloned());
            pages += 1;
            next = jopt(&r, "next").filter(|_| out.len() < max && pages < 400);
        }
        out.truncate(max);
        Ok(out)
    }

    pub(super) fn remember(&self, tracks: Vec<Track>) -> Vec<Track> {
        let mut k = self.known.lock();
        if k.len() > 30_000 {
            k.clear();
        }
        tracks
            .into_iter()
            .filter(|t| !t.id.is_empty())
            .inspect(|t| {
                k.insert(t.id.clone(), t.clone());
            })
            .collect()
    }

    /// Свежий токен для встроенного плеера: лёгкий запрос обновит его, если истёк.
    pub async fn fresh_token(&self) -> ApiResult<String> {
        self.get("/me").await?;
        Ok(self.http.token())
    }

    pub async fn account(&self) -> ApiResult<Account> {
        let me = self.get("/me").await?;
        let id = jstr(&me, "id");
        if id.is_empty() {
            return Err(ApiError::http("Вход в Spotify истёк — нужно войти заново.", 401));
        }
        *self.user.lock() = id.clone();
        let premium = jopt(&me, "product").is_none_or(|p| p == "premium");
        Ok(Account {
            uid: uid_for(&id),
            name: jopt(&me, "display_name").unwrap_or_else(|| id.clone()),
            login: id,
            has_plus: premium,
            avatar: pick_image(&me, 200),
        })
    }

    // ────────── медиатека ──────────

    pub async fn liked_ids(&self) -> ApiResult<(i64, Vec<String>)> {
        // первая страница говорит, сколько всего, — остальные берём параллельно
        let first = self.get("/me/tracks?limit=50").await?;
        let total = (jint(&first, "total") as usize).min(MAX_LIKES);
        let rest: Vec<ApiResult<Value>> = stream::iter((50..total).step_by(50))
            .map(|o| async move { self.get(&format!("/me/tracks?limit=50&offset={o}")).await })
            .buffered(4)
            .collect()
            .await;
        let mut items: Vec<Track> = jarr(&first, "items").iter().filter_map(unwrap_item).collect();
        for p in rest {
            items.extend(jarr(&p?, "items").iter().filter_map(unwrap_item));
        }
        let liked = self.remember(items);
        let ids = liked.iter().map(|t| t.id.clone()).collect();
        *self.liked.lock() = liked;
        Ok((0, ids))
    }

    /// Каталог пачкой: треки и выпуски по 20 за раз; если пачка не прошла — по одному.
    pub async fn tracks(&self, ids: &[String]) -> ApiResult<Vec<Track>> {
        let mine: Vec<&str> = ids.iter().map(|i| bare_id(i)).filter(|i| Origin::of(i) == Origin::Spotify).collect();
        let missing: HashSet<&str> = {
            let k = self.known.lock();
            mine.iter().copied().filter(|i| !k.contains_key(*i)).collect()
        };
        let (eps, trs): (Vec<&str>, Vec<&str>) = missing.into_iter().partition(|i| i.starts_with("sp-ep_"));
        for (path, key, list) in [("/tracks", "tracks", trs), ("/episodes", "episodes", eps)] {
            for chunk in list.chunks(20) {
                let q = chunk.iter().map(|i| raw(i)).collect::<Vec<_>>().join(",");
                match self.get(&format!("{path}?ids={q}")).await {
                    Ok(r) => {
                        self.remember(jarr(&r, key).iter().filter_map(any_track).collect());
                    }
                    Err(e) if e.is(&[400, 403, 404]) => {
                        let one: Vec<_> = stream::iter(chunk.iter().map(|i| format!("{path}/{}", raw(i))).collect::<Vec<_>>())
                            .map(|p| async move { self.get(&p).await })
                            .buffer_unordered(4)
                            .collect()
                            .await;
                        self.remember(one.into_iter().flatten().filter_map(|v| any_track(&v)).collect());
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        let k = self.known.lock();
        Ok(mine.iter().filter_map(|i| k.get(*i).cloned()).collect())
    }

    /// Сохранить/убрать что угодно: трек, альбом, плейлист, шоу, аудиокнигу; артиста — подписаться.
    pub async fn save(&self, uri: &str, on: bool) -> ApiResult<()> {
        let m = if on { Method::PUT } else { Method::DELETE };
        self.call(m, &format!("/me/library?uris={}", enc(uri)), Body::None).await?;
        self.forget("/me/");
        Ok(())
    }
    pub async fn saved(&self, uri: &str) -> Option<bool> {
        let r = self.get(&format!("/me/library/contains?uris={}", enc(uri))).await.ok()?;
        r.get(0)?.as_bool()
    }
    pub async fn set_like(&self, t: &Track, like: bool) -> ApiResult<()> {
        self.save(&to_uri(&t.id, "track"), like).await
    }

    /// Страница «Медиатека»: альбомы, подписки, подкасты, аудиокниги, отложенные выпуски.
    pub async fn library(&self, what: &str) -> ApiResult<Value> {
        Ok(match what {
            "albums" => {
                let v = self.paged("/me/albums?limit=50", 2000).await?;
                json!({"Albums": v.iter().map(|x| parse_album(&x["album"])).collect::<Vec<_>>()})
            }
            "artists" => {
                // здесь постранично не по offset, а по последнему id
                let mut out: Vec<Artist> = vec![];
                let mut after = String::new();
                loop {
                    let a = if after.is_empty() { String::new() } else { format!("&after={after}") };
                    let r = self.get(&format!("/me/following?type=artist&limit=50{a}")).await?;
                    let page: Vec<Artist> = jarr(&r["artists"], "items").iter().map(parse_artist).collect();
                    after = jstr(&r["artists"]["cursors"], "after");
                    let end = page.is_empty() || after.is_empty();
                    out.extend(page);
                    if end || out.len() > 2000 {
                        break;
                    }
                }
                json!({ "Artists": out })
            }
            "shows" => {
                let v = self.paged("/me/shows?limit=50", 500).await?;
                json!({"Albums": v.iter().map(|x| parse_show(&x["show"], "show")).collect::<Vec<_>>()})
            }
            "books" => {
                let v = self.paged("/me/audiobooks?limit=50", 500).await?;
                json!({"Albums": v.iter().map(|x| parse_show(x.get("audiobook").unwrap_or(x), "book")).collect::<Vec<_>>()})
            }
            "episodes" => {
                let v = self.paged("/me/episodes?limit=50", 500).await?;
                json!({"Tracks": self.remember(v.iter().filter_map(|x| any_track(&x["episode"])).collect())})
            }
            _ => return Err(ApiError::msg("нет такого раздела")),
        })
    }

    // ────────── поиск ──────────

    pub async fn search(&self, q: &str) -> ApiResult<SearchResult> {
        let q = enc(&q.chars().take(240).collect::<String>());
        let main = format!("/search?q={q}&type=track,artist,album,playlist&limit=10&best_match=true");
        let more = format!("/search?q={q}&type=show,episode,audiobook&limit=10");
        let second = format!("/search?q={q}&type=track&limit=10&offset=10");
        let (r, extra, page2) = tokio::join!(self.get_cached(&main), self.get_cached(&more), self.get_cached(&second));
        let r = match r {
            // best_match появился в декабре 2026: не принят — ищем без него
            Err(e) if e.is(&[400]) => self.get_cached(&main.replace("&best_match=true", "")).await?,
            r => r?,
        };
        let extra = extra.unwrap_or(Value::Null);
        let best = r["best_match"]["items"].get(0).and_then(|b| {
            let kind = jstr(b, "type");
            let v = match kind.as_str() {
                "artist" => json!(parse_artist(b)),
                "album" => json!(parse_album(b)),
                "playlist" => json!(self.parse_playlist(b)),
                "show" => json!(parse_show(b, "show")),
                _ => return None,
            };
            Some((if kind == "show" { "album".into() } else { kind }, v))
        });
        let mut tracks: Vec<Track> = items(&r, "tracks").filter_map(any_track).collect();
        tracks.extend(page2.iter().flat_map(|p| items(p, "tracks")).filter_map(any_track));
        dedup(&mut tracks);
        Ok(SearchResult {
            best,
            tracks: self.remember(tracks),
            tracks_total: jint(&r["tracks"], "total").min(1000),
            artists: items(&r, "artists").map(parse_artist).filter(|a| !a.id.is_empty()).collect(),
            albums: items(&r, "albums").map(parse_album).filter(|a| !a.id.is_empty()).collect(),
            playlists: items(&r, "playlists").map(|p| self.parse_playlist(p)).filter(|p| !p.kind.is_empty()).collect(),
            shows: items(&extra, "shows").map(|s| parse_show(s, "show")).collect(),
            episodes: self.remember(items(&extra, "episodes").filter_map(any_track).collect()),
            books: items(&extra, "audiobooks").map(|s| parse_show(s, "book")).collect(),
        })
    }
    /// Дальше по поиску: страницы по 20 (сам Spotify отдаёт по 10), до тысячи результатов.
    pub async fn search_tracks(&self, q: &str, page: usize) -> ApiResult<Vec<Track>> {
        let v = self.search_more(q, "track", page).await?;
        Ok(self.remember(v.iter().filter_map(any_track).collect()))
    }
    async fn search_more(&self, q: &str, kind: &str, page: usize) -> ApiResult<Vec<Value>> {
        let q = enc(&q.chars().take(240).collect::<String>());
        let start = page * 20;
        if start >= 1000 {
            return Ok(vec![]);
        }
        let p = |o: usize| format!("/search?q={q}&type={kind}&limit=10&offset={o}");
        let (pa, pb) = (p(start), p((start + 10).min(990)));
        let (a, b) = tokio::join!(self.get_cached(&pa), self.get_cached(&pb));
        let key = format!("{kind}s");
        let mut out: Vec<Value> = items(&a?, &key).cloned().collect();
        if out.len() == 10 {
            out.extend(b.iter().flat_map(|b| items(b, &key)).cloned());
        }
        Ok(out)
    }
    /// Ещё карточки: артисты, альбомы, плейлисты, подкасты, книги — бесконечной лентой.
    pub async fn search_cards(&self, q: &str, kind: &str, page: usize) -> ApiResult<Value> {
        let v = self.search_more(q, kind, page).await?;
        Ok(match kind {
            "artist" => json!(v.iter().map(parse_artist).collect::<Vec<_>>()),
            "album" => json!(v.iter().map(parse_album).collect::<Vec<_>>()),
            "playlist" => json!(v.iter().map(|p| self.parse_playlist(p)).collect::<Vec<_>>()),
            "show" => json!(v.iter().map(|s| parse_show(s, "show")).collect::<Vec<_>>()),
            "audiobook" => json!(v.iter().map(|s| parse_show(s, "book")).collect::<Vec<_>>()),
            "episode" => json!(self.remember(v.iter().filter_map(any_track).collect())),
            _ => Value::Null,
        })
    }

    // ────────── артисты и альбомы ──────────

    /// Дискография целиком: альбомы, синглы, сборники и участия — все страницы.
    pub async fn artist(&self, id: &str) -> ApiResult<ArtistPage> {
        let r = raw(id).to_string();
        let info = self.get_cached(&format!("/artists/{r}")).await;
        let artist = match info {
            Ok(v) => parse_artist(&v),
            Err(e) if e.is(&[401]) => return Err(e),
            Err(e) => {
                // карточка не отдалась — имя известно по трекам
                let name = self.known.lock().values().flat_map(|t| &t.artist_refs).find(|a| raw(&a.id) == r).map(|a| a.name.clone());
                Artist { id: format!("sp-{r}"), name: name.ok_or(e)?, ..Default::default() }
            }
        };
        self.radio.info.lock().insert(artist.id.clone(), artist.clone());
        let q = enc(&format!("artist:\"{}\"", artist.name));
        let found = stream::iter(0..5usize)
            .map(|p| {
                let u = format!("/search?q={q}&type=track&limit=10&offset={}", p * 10);
                async move { self.get_cached(&u).await }
            })
            .buffered(5)
            .collect::<Vec<_>>();
        let (pa, pb) = (
            format!("/artists/{r}/albums?include_groups=album,single,compilation&limit=50"),
            format!("/artists/{r}/albums?include_groups=appears_on&limit=50"),
        );
        let uri = format!("spotify:artist:{r}");
        let (found, own, guest, followed) = tokio::join!(found, self.paged(&pa, 400), self.paged(&pb, 100), self.saved(&uri));
        let mut tracks: Vec<Track> = found
            .iter()
            .flatten()
            .flat_map(|p| items(p, "tracks"))
            .filter_map(any_track)
            .filter(|t| t.artist_refs.iter().any(|a| a.id == artist.id))
            .collect();
        dedup(&mut tracks);
        let (mut albums, mut singles) = (vec![], vec![]);
        let mut seen = HashSet::new();
        for a in own.unwrap_or_default().iter().map(parse_album) {
            // один и тот же релиз часто выложен несколько раз (чистая и «грязная» версии)
            if !seen.insert((a.title.to_lowercase(), a.year, a.track_count)) {
                continue;
            }
            if a.kind == "single" {
                singles.push(a)
            } else {
                albums.push(a)
            }
        }
        for a in albums.iter().chain(&singles).take(3) {
            if tracks.len() >= 10 {
                break;
            }
            if let Ok((_, t)) = self.album(&a.id).await {
                tracks.extend(t);
                dedup(&mut tracks);
            }
        }
        let tracks = self.remember(tracks);
        let similar = self.similar_artists(&artist, &tracks).await;
        Ok(ArtistPage {
            artist,
            tracks,
            albums,
            singles,
            appears: guest.unwrap_or_default().iter().map(parse_album).collect(),
            similar,
            followed,
        })
    }

    pub async fn album(&self, id: &str) -> ApiResult<(Album, Vec<Track>)> {
        let r = raw(id);
        if let Some((path, key, kind)) = match id {
            i if i.starts_with("sp-show_") => Some(("shows", "episodes", "show")),
            i if i.starts_with("sp-book_") => Some(("audiobooks", "chapters", "book")),
            _ => None,
        } {
            let head = self.get_cached(&format!("/{path}/{r}")).await?;
            let album = parse_show(&head, kind);
            let list = self.paged(&format!("/{path}/{r}/{key}?limit=50"), 2000).await?;
            let tracks = list
                .iter()
                .filter_map(any_track)
                .map(|mut t| {
                    t.album = album.title.clone();
                    t.album_id = album.id.clone();
                    t.artists = album.artists.iter().map(|a| a.name.clone()).collect();
                    t.cover_uri = t.cover_uri.or_else(|| album.cover_uri.clone());
                    t
                })
                .collect();
            return Ok((album, self.remember(tracks)));
        }
        let a = self.get_cached(&format!("/albums/{r}")).await?;
        let mut list: Vec<Value> = items(&a, "tracks").cloned().collect();
        if let Some(next) = jopt(&a["tracks"], "next") {
            list.extend(self.paged(&next, 1000).await?);
        }
        let tracks = list.iter().map(|t| parse_track(t, Some(&a))).collect();
        Ok((parse_album(&a), self.remember(tracks)))
    }

    // ────────── плейлисты ──────────

    pub async fn playlists(&self) -> ApiResult<Vec<Playlist>> {
        let v = self.paged("/me/playlists?limit=50", 2000).await?;
        Ok(v.iter().map(|p| self.parse_playlist(p)).filter(|p| !p.kind.is_empty()).collect())
    }
    /// Любой плейлист, свой или чужой. С декабря 2026 треки чужих плейлистов снова видны.
    pub async fn playlist(&self, kind: &str) -> ApiResult<(Playlist, Vec<Track>)> {
        let r = raw(kind);
        let head = self.get(&format!("/playlists/{r}")).await?;
        let mut meta = self.parse_playlist(&head);
        if meta.kind.is_empty() {
            meta.kind = format!("sp-{r}");
        }
        let first = self.get(&format!("/playlists/{r}/items?limit=50")).await;
        let first = match first {
            Err(e) if e.is(&[403, 404]) => {
                let own = jstr(&head["owner"], "id") == "spotify";
                return Err(ApiError::http(
                    if own {
                        "это плейлист самого Spotify — их содержимое он сторонним плеерам не отдаёт. Плейлисты людей открываются"
                    } else {
                        "Spotify не отдаёт треки этого плейлиста: он закрыт или удалён"
                    },
                    403,
                ));
            }
            r => r?,
        };
        let total = (jint(&first, "total") as usize).min(MAX_PLAYLIST);
        let rest: Vec<ApiResult<Value>> = stream::iter((50..total).step_by(50))
            .map(|o| async move { self.get(&format!("/playlists/{r}/items?limit=50&offset={o}")).await })
            .buffered(4)
            .collect()
            .await;
        let mut tracks: Vec<Track> = jarr(&first, "items").iter().filter_map(unwrap_item).collect();
        for p in rest {
            tracks.extend(jarr(&p?, "items").iter().filter_map(unwrap_item));
        }
        meta.track_count = total as i64;
        Ok((meta, self.remember(tracks)))
    }
    async fn meta(&self, kind: &str) -> ApiResult<Playlist> {
        Ok(self.parse_playlist(&self.get(&format!("/playlists/{}", raw(kind))).await?))
    }
    pub async fn create_playlist(&self, title: &str) -> ApiResult<Playlist> {
        let r = self.call(Method::POST, "/me/playlists", Body::Json(json!({"name": title, "public": false}))).await?;
        Ok(self.parse_playlist(&r))
    }
    pub async fn rename_playlist(&self, kind: &str, title: &str) -> ApiResult<Playlist> {
        self.edit_playlist(kind, json!({ "name": title })).await
    }
    /// name, description, public, collaborative.
    pub async fn edit_playlist(&self, kind: &str, fields: Value) -> ApiResult<Playlist> {
        self.call(Method::PUT, &format!("/playlists/{}", raw(kind)), Body::Json(fields)).await?;
        self.meta(kind).await
    }
    /// Удалить плейлист Spotify не даёт — убирает из медиатеки (для своего это и есть «удалить»).
    pub async fn delete_playlist(&self, kind: &str) -> ApiResult<()> {
        self.save(&to_uri(kind, "playlist"), false).await
    }
    pub async fn add_to_playlist(&self, pl: &Playlist, t: &Track) -> ApiResult<Playlist> {
        self.call(
            Method::POST,
            &format!("/playlists/{}/items", raw(&pl.kind)),
            Body::Json(json!({"uris": [to_uri(&t.id, "track")], "position": 0})),
        )
        .await?;
        self.meta(&pl.kind).await
    }
    pub async fn remove_from_playlist(&self, kind: &str, id: &str, _hint: usize) -> ApiResult<Playlist> {
        self.call(
            Method::DELETE,
            &format!("/playlists/{}/items", raw(kind)),
            Body::Json(json!({"items": [{"uri": to_uri(id, "track")}]})),
        )
        .await?;
        self.meta(kind).await
    }
    pub async fn move_in_playlist(&self, kind: &str, from: usize, to: usize) -> ApiResult<()> {
        let before = if to > from { to + 1 } else { to };
        self.call(
            Method::PUT,
            &format!("/playlists/{}/items", raw(kind)),
            Body::Json(json!({"range_start": from, "insert_before": before, "range_length": 1})),
        )
        .await
        .map(drop)
    }

    // ────────── устройства (Spotify Connect) ──────────

    pub async fn devices(&self) -> ApiResult<Vec<Device>> {
        let r = self.get("/me/player/devices").await?;
        Ok(jarr(&r, "devices")
            .iter()
            .map(|d| Device {
                id: jstr(d, "id"),
                name: jstr(d, "name"),
                kind: jstr(d, "type"),
                active: jbool(d, "is_active"),
                restricted: jbool(d, "is_restricted"),
            })
            .filter(|d| !d.id.is_empty())
            .collect())
    }
    pub async fn remote_state(&self) -> ApiResult<Option<Remote>> {
        let r = self.get("/me/player?additional_types=track,episode").await?;
        if !r.is_object() {
            return Ok(None);
        }
        let i = &r["item"];
        Ok(Some(Remote {
            device: jopt(&r["device"], "id"),
            track: any_track(i).map(|t| t.id),
            playing: jbool(&r, "is_playing"),
            progress_ms: jint(&r, "progress_ms"),
            duration_ms: jint(i, "duration_ms"),
        }))
    }
    pub async fn play_on(&self, device: &str, id: &str, pos_ms: i64) -> ApiResult<()> {
        let b = json!({"uris": [to_uri(id, "track")], "position_ms": pos_ms.max(0)});
        self.call(Method::PUT, &format!("/me/player/play?device_id={}", enc(device)), Body::Json(b)).await.map(drop)
    }
    pub async fn player_cmd(&self, method: Method, cmd: &str, device: &str) -> ApiResult<()> {
        let sep = if cmd.contains('?') { '&' } else { '?' };
        self.call(method, &format!("/me/player/{cmd}{sep}device_id={}", enc(device)), Body::None).await.map(drop)
    }
    pub async fn transfer(&self, device: &str, play: bool) -> ApiResult<()> {
        self.call(Method::PUT, "/me/player", Body::Json(json!({"device_ids": [device], "play": play}))).await.map(drop)
    }

    // ────────── вкус слушателя ──────────

    pub(super) async fn top(&self, what: &str, range: &str) -> Vec<Value> {
        self.history(&format!("/me/top/{what}?time_range={range}&limit=50")).await
    }
    pub(super) async fn recent(&self) -> Vec<Track> {
        self.history("/me/player/recently-played?limit=50").await.iter().filter_map(unwrap_item).collect()
    }
    async fn history(&self, path: &str) -> Vec<Value> {
        match self.get(path).await {
            Ok(r) => jarr(&r, "items").to_vec(),
            Err(e) => {
                if e.unauthorized() {
                    self.no_history.store(true, Ordering::Relaxed);
                }
                vec![]
            }
        }
    }
    pub async fn taste(&self) -> std::sync::Arc<Taste> {
        self.radio.taste(self).await
    }

    fn parse_playlist(&self, e: &Value) -> Playlist {
        let owner = &e["owner"];
        let oid = jstr(owner, "id");
        let total = match jint(&e["items"], "total") {
            0 => jint(&e["tracks"], "total"),
            n => n,
        };
        Playlist {
            kind: jopt(e, "id").map(|i| format!("sp-{i}")).unwrap_or_default(),
            owner_uid: if oid.is_empty() { 0 } else { uid_for(&oid) },
            owner_name: jopt(owner, "display_name").unwrap_or_else(|| oid.clone()),
            title: jstr(e, "name"),
            track_count: total,
            cover_uri: pick_image(e, 300),
            about: strip_tags(&jstr(e, "description")),
            editable: !oid.is_empty() && (oid == *self.user.lock() || jbool(e, "collaborative")),
            ..Default::default()
        }
    }
}

pub(super) fn dedup(v: &mut Vec<Track>) {
    let mut seen = HashSet::new();
    v.retain(|t| !t.id.is_empty() && seen.insert(t.id.clone()));
}
pub(super) fn items<'a>(r: &'a Value, section: &str) -> impl Iterator<Item = &'a Value> {
    jarr(&r[section], "items").iter().filter(|x| x.is_object())
}
fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&#x27;", "'").replace("&quot;", "\"").replace("&#x2F;", "/")
}

/// Элемент лайков или плейлиста: {"item": …} (новое имя) или {"track": …}.
fn unwrap_item(e: &Value) -> Option<Track> {
    ["item", "track", "episode"].iter().find_map(|k| e.get(*k).filter(|v| v.is_object())).and_then(any_track)
}
pub(super) fn any_track(e: &Value) -> Option<Track> {
    if !e.is_object() {
        return None;
    }
    let t = match jstr(e, "type").as_str() {
        "episode" | "chapter" => parse_episode(e),
        _ => parse_track(e, None),
    };
    Some(t).filter(|t| !t.id.is_empty())
}
fn refs(e: &Value) -> Vec<ArtistRef> {
    jarr(e, "artists")
        .iter()
        .map(|a| ArtistRef { id: jopt(a, "id").map(|i| format!("sp-{i}")).unwrap_or_default(), name: jstr(a, "name") })
        .filter(|a| !a.name.is_empty())
        .collect()
}
fn parse_track(e: &Value, album: Option<&Value>) -> Track {
    let al = if e["album"].is_object() { &e["album"] } else { album.unwrap_or(&Value::Null) };
    let r = refs(e);
    let id = jstr(e, "id");
    Track {
        available: !id.is_empty() && e["is_playable"].as_bool().unwrap_or(true) && !jbool(e, "is_local"),
        id: if id.is_empty() { id } else { format!("sp-{id}") },
        album_id: jopt(al, "id").map(|i| format!("sp-{i}")).unwrap_or_default(),
        title: jstr(e, "name"),
        artists: r.iter().map(|a| a.name.clone()).collect(),
        artist_refs: r.into_iter().filter(|a| !a.id.is_empty()).collect(),
        album: jstr(al, "name"),
        duration_ms: jint(e, "duration_ms"),
        cover_uri: pick_image(al, 300),
        permalink: jopt(&e["external_urls"], "spotify"),
        ..Default::default()
    }
}
fn parse_episode(e: &Value) -> Track {
    let show = if e["show"].is_object() { &e["show"] } else { &e["audiobook"] };
    let name = jstr(show, "name");
    let id = jstr(e, "id");
    Track {
        available: !id.is_empty() && e["is_playable"].as_bool().unwrap_or(true),
        id: if id.is_empty() { id } else { format!("sp-ep_{id}") },
        album_id: jopt(show, "id").map(|i| format!("sp-show_{i}")).unwrap_or_default(),
        title: jstr(e, "name"),
        artists: if name.is_empty() { vec![] } else { vec![name.clone()] },
        album: name,
        duration_ms: jint(e, "duration_ms"),
        cover_uri: pick_image(e, 300).or_else(|| pick_image(show, 300)),
        permalink: jopt(&e["external_urls"], "spotify"),
        ..Default::default()
    }
}
pub(super) fn parse_artist(e: &Value) -> Artist {
    Artist {
        id: jopt(e, "id").map(|i| format!("sp-{i}")).unwrap_or_default(),
        name: jstr(e, "name"),
        cover_uri: pick_image(e, 300),
        genres: jarr(e, "genres").iter().filter_map(|g| g.as_str().map(String::from)).take(3).collect(),
        likes_count: jint(&e["followers"], "total"),
    }
}
fn parse_album(e: &Value) -> Album {
    Album {
        id: jopt(e, "id").map(|i| format!("sp-{i}")).unwrap_or_default(),
        title: jstr(e, "name"),
        year: jstr(e, "release_date").get(..4).and_then(|y| y.parse().ok()).unwrap_or(0),
        cover_uri: pick_image(e, 300),
        track_count: jint(e, "total_tracks"),
        kind: jstr(e, "album_type"),
        artists: refs(e),
        about: jstr(e, "label"),
    }
}
/// Подкаст или аудиокнига показываются как альбом: выпуски и главы — его «треки».
fn parse_show(e: &Value, kind: &str) -> Album {
    let mut by: Vec<String> = jarr(e, "authors").iter().map(|a| jstr(a, "name")).collect();
    if by.is_empty() {
        by = vec![jstr(e, "publisher")];
    }
    Album {
        id: jopt(e, "id").map(|i| format!("sp-{kind}_{i}")).unwrap_or_default(),
        title: jstr(e, "name"),
        year: 0,
        cover_uri: pick_image(e, 300),
        track_count: jint(e, "total_episodes").max(jint(e, "total_chapters")),
        kind: kind.into(),
        artists: by.into_iter().filter(|n| !n.is_empty()).map(|name| ArtistRef { id: String::new(), name }).collect(),
        about: strip_tags(&jstr(e, "description")),
    }
}
/// Самая маленькая картинка, что не меньше нужной.
fn pick_image(e: &Value, size: i64) -> Option<String> {
    let l: Vec<(i64, String)> = jarr(e, "images").iter().filter_map(|i| Some((jint(i, "width"), jopt(i, "url")?))).collect();
    l.iter().filter(|(w, _)| *w >= size).min_by_key(|(w, _)| *w).or(l.first()).map(|(_, u)| u.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_uris() {
        assert_eq!(to_id("spotify:track:abc"), "sp-abc");
        assert_eq!(to_id("spotify:episode:abc"), "sp-ep_abc");
        assert_eq!(to_uri("sp-abc", "track"), "spotify:track:abc");
        assert_eq!(to_uri("sp-ep_abc", "track"), "spotify:episode:abc");
        assert_eq!(to_uri("sp-show_x", "album"), "spotify:show:x");
        assert_eq!(raw("sp-abc:sp-alb"), "abc");
    }
    #[test]
    fn links_open_everything() {
        let id = "37i9dQZF1DXcBWIGoYBM5M";
        assert_eq!(parse_link(&format!("https://open.spotify.com/intl-ru/playlist/{id}?si=1")).unwrap(), ("playlist".into(), format!("sp-{id}")));
        assert_eq!(parse_link(&format!("spotify:show:{id}")).unwrap().1, format!("sp-show_{id}"));
        assert!(parse_link("https://example.com/track/123").is_none());
        assert!(parse_link("просто текст").is_none());
    }
    #[test]
    fn uid_is_stable_and_negative() {
        assert_eq!(uid_for("abc"), uid_for("abc"));
        assert!(uid_for("abc") <= -1_000_000_000_000_000);
    }
    #[test]
    fn new_and_old_playlist_items() {
        let t = json!({"type": "track", "id": "a", "name": "T", "artists": [{"id": "x", "name": "X"}]});
        assert_eq!(unwrap_item(&json!({"item": t})).unwrap().id, "sp-a");
        assert_eq!(unwrap_item(&json!({"track": t})).unwrap().id, "sp-a");
        let ep = unwrap_item(&json!({"item": {"type": "episode", "id": "e", "name": "E", "show": {"id": "s", "name": "Шоу"}}})).unwrap();
        assert_eq!((ep.id.as_str(), ep.album_id.as_str(), ep.artists_text().as_str()), ("sp-ep_e", "sp-show_s", "Шоу"));
        assert!(unwrap_item(&json!({"item": null})).is_none());
    }
    #[test]
    fn local_and_unplayable_tracks_are_grey() {
        assert!(!parse_track(&json!({"id": "a", "is_playable": false}), None).available);
        assert!(!parse_track(&json!({"id": "a", "is_local": true}), None).available);
        assert!(parse_track(&json!({"id": "a"}), None).available);
    }
    #[test]
    fn picks_smallest_sufficient_image() {
        let e = json!({"images": [{"url": "b", "width": 640}, {"url": "m", "width": 300}, {"url": "s", "width": 64}]});
        assert_eq!(pick_image(&e, 200).unwrap(), "m");
        assert_eq!(pick_image(&e, 1000).unwrap(), "b");
    }
}
