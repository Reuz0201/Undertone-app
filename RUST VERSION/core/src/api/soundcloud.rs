//! api.soundcloud.com (OAuth 2.1). «Артист» — загрузивший трек пользователь. Полные треки идут как HLS:
//! сегменты склеивает кэш. Сервис скрыт, пока нет ключей (см. api::soundcloud_enabled).
use super::http::*;
use super::yandex::nearest;
use crate::cache::AudioSource;
use crate::models::*;
use crate::util::*;
use futures_util::{stream, StreamExt};
use parking_lot::Mutex;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashMap;
use url::Url;

const BASE: &str = "https://api.soundcloud.com";

pub struct SoundCloud {
    http: Http,
    known: Mutex<HashMap<String, Track>>,
}

fn urn(id: &str, kind: &str) -> String {
    let id = bare_id(id);
    format!("soundcloud:{kind}:{}", id.strip_prefix("sc-").unwrap_or(id))
}
fn id_of(e: &Value) -> String {
    let u = first_non_empty([jstr(e, "urn"), jstr(e, "id")]);
    match u.rsplit(':').next() {
        Some(x) if !x.is_empty() => format!("sc-{x}"),
        _ => String::new(),
    }
}

impl SoundCloud {
    pub fn new(token: String, refresh: Option<Refresh>) -> Self {
        SoundCloud { http: Http::new(token, refresh, "OAuth", "SoundCloud").header("Accept", "application/json; charset=utf-8"), known: Default::default() }
    }
    async fn call(&self, m: Method, path: &str, body: Body) -> ApiResult<Value> {
        let url = if path.starts_with("http") { path.into() } else { format!("{BASE}{path}") };
        self.http.json(m, &url, body).await
    }
    async fn get(&self, path: &str) -> ApiResult<Value> {
        self.call(Method::GET, path, Body::None).await
    }
    async fn collection(&self, path: &str, max: usize) -> ApiResult<Vec<Value>> {
        let sep = if path.contains('?') { '&' } else { '?' };
        let mut next = Some(format!("{path}{sep}limit={}&linked_partitioning=true", max.min(200)));
        let mut out = vec![];
        while let Some(p) = next.take() {
            let r = self.get(&p).await?;
            match r.as_array() {
                Some(a) => out.extend(a.iter().cloned()),
                None => out.extend(jarr(&r, "collection").iter().cloned()),
            }
            next = jopt(&r, "next_href").filter(|_| out.len() < max);
        }
        out.truncate(max);
        Ok(out)
    }
    fn remember(&self, v: &[Value]) -> Vec<Track> {
        let mut k = self.known.lock();
        v.iter()
            .map(|e| parse_track(if e.get("title").is_none() && e["track"].is_object() { &e["track"] } else { e }))
            .filter(|t| !t.id.is_empty())
            .inspect(|t| {
                k.insert(t.id.clone(), t.clone());
            })
            .collect()
    }

    pub async fn account(&self) -> ApiResult<Account> {
        let me = self.get("/me").await?;
        let id = id_of(&me);
        if id.is_empty() {
            return Err(ApiError::http("Вход в SoundCloud истёк — нужно войти заново.", 401));
        }
        Ok(Account {
            uid: id[3..].parse::<i64>().map(|n| -n).unwrap_or(-1),
            login: first_non_empty([jstr(&me, "permalink"), jstr(&me, "username")]),
            name: first_non_empty([jstr(&me, "full_name"), jstr(&me, "username")]),
            has_plus: jopt(&me, "plan").is_some_and(|p| !p.eq_ignore_ascii_case("free")),
            avatar: cover_url(artwork(&jstr(&me, "avatar_url")).as_deref(), 200),
        })
    }
    pub async fn liked_ids(&self) -> ApiResult<(i64, Vec<String>)> {
        let v = self.collection("/me/likes/tracks?access=playable,preview,blocked", 5000).await?;
        Ok((0, self.remember(&v).into_iter().map(|t| t.id).collect()))
    }
    pub async fn tracks(&self, ids: &[String]) -> ApiResult<Vec<Track>> {
        let mine: Vec<&str> = ids.iter().map(|i| bare_id(i)).filter(|i| Origin::of(i) == Origin::SoundCloud).collect();
        let missing: Vec<&str> = {
            let k = self.known.lock();
            mine.iter().copied().filter(|i| !k.contains_key(*i)).collect()
        };
        let got: Vec<_> = stream::iter(missing.into_iter().map(|i| format!("/tracks/{}", urn(i, "tracks"))).collect::<Vec<_>>())
            .map(|p| async move { self.get(&p).await })
            .buffer_unordered(4)
            .collect()
            .await;
        for r in got {
            match r {
                Ok(v) => drop(self.remember(&[v])),
                Err(e) if e.is(&[403, 404]) => {}
                Err(e) => return Err(e),
            }
        }
        let k = self.known.lock();
        Ok(mine.iter().filter_map(|i| k.get(*i).cloned()).collect())
    }
    pub async fn search(&self, q: &str) -> ApiResult<SearchResult> {
        let q = enc(q);
        let (a, b, c) = (
            format!("/tracks?q={q}&access=playable,preview&limit=40&linked_partitioning=true"),
            format!("/users?q={q}&limit=12&linked_partitioning=true"),
            format!("/playlists?q={q}&show_tracks=false&limit=12&linked_partitioning=true"),
        );
        let (t, u, p) = tokio::join!(self.get(&a), self.get(&b), self.get(&c));
        let tracks = self.remember(jarr(&t?, "collection"));
        Ok(SearchResult {
            tracks_total: 1000,
            tracks,
            artists: u.iter().flat_map(|u| jarr(u, "collection")).map(parse_user).collect(),
            playlists: p.iter().flat_map(|p| jarr(p, "collection")).map(parse_playlist).collect(),
            ..Default::default()
        })
    }
    pub async fn search_tracks(&self, q: &str, page: usize) -> ApiResult<Vec<Track>> {
        let r = self.get(&format!("/tracks?q={}&access=playable,preview&limit=50&offset={}&linked_partitioning=true", enc(q), page * 50)).await?;
        Ok(self.remember(jarr(&r, "collection")))
    }
    pub async fn set_like(&self, t: &Track, like: bool) -> ApiResult<()> {
        let m = if like { Method::POST } else { Method::DELETE };
        self.call(m, &format!("/likes/tracks/{}", urn(&t.id, "tracks")), Body::None).await.map(drop)
    }

    /// /streams → HLS → список сегментов. Ссылки подписаны и живут недолго: кэш зовёт заново на каждую попытку.
    pub async fn audio(&self, t: &Track) -> ApiResult<AudioSource> {
        let s = self.get(&format!("/tracks/{}/streams", urn(&t.id, "tracks"))).await?;
        let keys = if t.is_preview {
            ["preview_mp3_128_url", "hls_mp3_128_url", "http_mp3_128_url"]
        } else {
            ["hls_mp3_128_url", "http_mp3_128_url", "preview_mp3_128_url"]
        };
        let mut url = keys.iter().find_map(|k| jopt(&s, k)).ok_or_else(|| ApiError::msg("SoundCloud не отдаёт этот трек сторонним плеерам"))?;
        for _ in 0..4 {
            let host = Url::parse(&url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
            // токен — только самому SoundCloud, адреса CDN уже подписаны
            let resp = if host.ends_with("api.soundcloud.com") {
                self.http.send(Method::GET, &url, Body::None, true).await?
            } else {
                client().get(route(&url)).send().await?
            };
            if !resp.status().is_success() {
                return Err(ApiError::http(format!("SoundCloud: HTTP {} у потока", resp.status().as_u16()), resp.status().as_u16()));
            }
            let base = resp.url().clone();
            let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
            if ct.starts_with("audio/") && !ct.contains("mpegurl") {
                return Ok(AudioSource::url(base.to_string()));
            }
            let text = resp.text().await?;
            let text = text.trim_start_matches('\u{feff}').trim_start();
            if text.starts_with('{') {
                url = serde_json::from_str::<Value>(text).ok().and_then(|v| jopt(&v, "url")).ok_or_else(|| ApiError::msg("SoundCloud не вернул поток"))?;
                continue;
            }
            match parse_hls(text, &base)? {
                Hls::Variant(u) => url = u,
                Hls::Segments(s) => return Ok(AudioSource { url: base.to_string(), key: None, segments: s }),
            }
        }
        Err(ApiError::msg("слишком много перенаправлений в потоке SoundCloud"))
    }
    pub async fn similar(&self, id: &str) -> ApiResult<Vec<Track>> {
        let r = self.get(&format!("/tracks/{}/related?limit=20&linked_partitioning=true", urn(id, "tracks"))).await?;
        Ok(self.remember(jarr(&r, "collection")))
    }
    pub async fn artist(&self, id: &str) -> ApiResult<ArtistPage> {
        let u = urn(id, "users");
        let user = self.get(&format!("/users/{u}")).await?;
        let t = self.collection(&format!("/users/{u}/tracks?access=playable,preview,blocked"), 200).await?;
        Ok(ArtistPage { artist: parse_user(&user), tracks: self.remember(&t), ..Default::default() })
    }
    pub async fn playlists(&self) -> ApiResult<Vec<Playlist>> {
        let v = self.collection("/me/playlists?show_tracks=false", 500).await?;
        Ok(v.iter().map(parse_playlist).map(|p| Playlist { editable: true, ..p }).collect())
    }
    pub async fn playlist(&self, kind: &str) -> ApiResult<(Playlist, Vec<Track>)> {
        let u = urn(kind, "playlists");
        let meta = self.get(&format!("/playlists/{u}?show_tracks=false")).await?;
        let t = self.collection(&format!("/playlists/{u}/tracks?access=playable,preview,blocked"), 5000).await?;
        Ok((parse_playlist(&meta), self.remember(&t)))
    }
    pub async fn create_playlist(&self, title: &str) -> ApiResult<Playlist> {
        let b = json!({"playlist": {"title": title, "sharing": "private"}});
        Ok(parse_playlist(&self.call(Method::POST, "/playlists", Body::Json(b)).await?))
    }
    async fn put(&self, kind: &str, fields: Value) -> ApiResult<Playlist> {
        let r = self.call(Method::PUT, &format!("/playlists/{}", urn(kind, "playlists")), Body::Json(json!({ "playlist": fields }))).await?;
        let mut p = parse_playlist(&r);
        p.kind = kind.into();
        p.editable = true;
        Ok(p)
    }
    pub async fn rename_playlist(&self, kind: &str, title: &str) -> ApiResult<Playlist> {
        self.put(kind, json!({ "title": title })).await
    }
    pub async fn delete_playlist(&self, kind: &str) -> ApiResult<()> {
        self.call(Method::DELETE, &format!("/playlists/{}", urn(kind, "playlists")), Body::None).await.map(drop)
    }
    /// SoundCloud меняет список целиком: берём свежий и правим его.
    async fn edit(&self, kind: &str, f: impl FnOnce(&mut Vec<String>) -> bool) -> ApiResult<Playlist> {
        let (_, t) = self.playlist(kind).await?;
        let mut ids: Vec<String> = t.into_iter().map(|t| t.id).collect();
        if !f(&mut ids) {
            return Err(ApiError::msg("трека уже нет в плейлисте"));
        }
        let n = ids.len() as i64;
        let tracks: Vec<Value> = ids.iter().map(|i| json!({"urn": urn(i, "tracks")})).collect();
        let mut p = self.put(kind, json!({ "tracks": tracks })).await?;
        p.track_count = p.track_count.max(n);
        Ok(p)
    }
    pub async fn add_to_playlist(&self, pl: &Playlist, t: &Track) -> ApiResult<Playlist> {
        let id = t.id.clone();
        self.edit(&pl.kind, |v| {
            v.insert(0, id);
            true
        })
        .await
    }
    pub async fn remove_from_playlist(&self, kind: &str, id: &str, hint: usize) -> ApiResult<Playlist> {
        self.edit(kind, |v| nearest(v, id, hint).map(|i| v.remove(i)).is_some()).await
    }
}

enum Hls {
    Variant(String),
    Segments(Vec<String>),
}
fn parse_hls(text: &str, base: &Url) -> ApiResult<Hls> {
    if !text.starts_with("#EXTM3U") {
        return Ok(Hls::Segments(vec![base.to_string()]));
    }
    let (mut seg, mut variant, mut is_variant) = (vec![], None, false);
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if l.starts_with("#EXT-X-STREAM-INF") {
            is_variant = true;
        } else if l.starts_with("#EXT-X-KEY") && !l.contains("METHOD=NONE") {
            return Err(ApiError::msg("трек защищён — SoundCloud не даёт играть его в сторонних плеерах"));
        } else if l.starts_with("#EXT-X-MAP") {
            return Err(ApiError::msg("этот поток SoundCloud в формате, который Undertone пока не умеет склеивать"));
        } else if !l.starts_with('#') {
            let u = base.join(l).map(|u| u.to_string()).unwrap_or_default();
            if std::mem::take(&mut is_variant) {
                variant.get_or_insert(u);
            } else {
                seg.push(u);
            }
        }
    }
    match variant {
        Some(v) if seg.is_empty() => Ok(Hls::Variant(v)),
        _ if seg.is_empty() => Err(ApiError::msg("пустой поток SoundCloud")),
        _ => Ok(Hls::Segments(seg)),
    }
}
fn artwork(url: &str) -> Option<String> {
    (!url.is_empty()).then(|| url.replacen("-large.", "-%%.", 1))
}
fn parse_track(e: &Value) -> Track {
    let user = &e["user"];
    let artist = first_non_empty([jstr(e, "metadata_artist"), jstr(user, "username")]);
    let access = jstr(e, "access");
    let title = jstr(e, "title");
    Track {
        id: id_of(e),
        available: !title.is_empty() && e["streamable"].as_bool().unwrap_or(true) && access != "blocked",
        title: if title.is_empty() { "Трек недоступен".into() } else { title },
        artist_refs: vec![ArtistRef { id: id_of(user), name: artist.clone() }],
        artists: vec![artist],
        duration_ms: jint(e, "duration"),
        cover_uri: artwork(&first_non_empty([jstr(e, "artwork_url"), jstr(user, "avatar_url")])),
        is_preview: access == "preview",
        permalink: jopt(e, "permalink_url"),
        ..Default::default()
    }
}
fn parse_playlist(e: &Value) -> Playlist {
    Playlist {
        kind: id_of(e),
        owner_uid: id_of(&e["user"]).get(3..).and_then(|s| s.parse::<i64>().ok()).map(|n| -n).unwrap_or(0),
        owner_name: jstr(&e["user"], "username"),
        title: jstr(e, "title"),
        track_count: jint(e, "track_count"),
        cover_uri: artwork(&jstr(e, "artwork_url")),
        duration_ms: jint(e, "duration"),
        ..Default::default()
    }
}
fn parse_user(e: &Value) -> Artist {
    let n = jint(e, "followers_count");
    Artist {
        id: id_of(e),
        name: first_non_empty([jstr(e, "username"), jstr(e, "full_name")]),
        cover_uri: artwork(&jstr(e, "avatar_url")),
        genres: if n > 0 { vec![format!("{n} {}", plural(n, "подписчик", "подписчика", "подписчиков"))] } else { vec![] },
        likes_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hls_kinds() {
        let b = Url::parse("https://cdn.x/a/list.m3u8").unwrap();
        assert!(matches!(parse_hls("#EXTM3U\n#EXTINF:1\n1.mp3\n#EXTINF:1\n/2.mp3", &b), Ok(Hls::Segments(s)) if s == ["https://cdn.x/a/1.mp3", "https://cdn.x/2.mp3"]));
        assert!(matches!(parse_hls("#EXTM3U\n#EXT-X-STREAM-INF:X\nv.m3u8", &b), Ok(Hls::Variant(v)) if v == "https://cdn.x/a/v.m3u8"));
        assert!(parse_hls("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128\n1.mp3", &b).is_err());
    }
    #[test]
    fn preview_and_blocked() {
        let t = parse_track(&json!({"id": 5, "title": "A", "access": "preview", "user": {"id": 1, "username": "u"}, "artwork_url": "https://i/a-large.jpg"}));
        assert!(t.is_preview && t.available);
        assert_eq!(t.cover(300).unwrap(), "https://i/a-t300x300.jpg");
        assert!(!parse_track(&json!({"id": 5, "title": "A", "access": "blocked"})).available);
    }
}
