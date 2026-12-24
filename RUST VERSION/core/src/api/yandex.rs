//! api.music.yandex.net — те же адреса, что у открытой библиотеки yandex-music.
use super::http::*;
use crate::cache::AudioSource;
use crate::models::*;
use crate::util::*;
use base64::Engine;
use futures_util::{stream, StreamExt};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};

const BASE: &str = "https://api.music.yandex.net";
const CHUNK: usize = 250;

pub struct Yandex {
    http: Http,
    uid: AtomicI64,
}

#[derive(Clone, Debug)]
pub struct FileInfo {
    pub url: String,
    pub codec: String,
    pub key: Option<String>,
    pub lufs: Option<f64>,
}

impl Yandex {
    pub fn new(token: String, refresh: Option<Refresh>) -> Self {
        let http = Http::new(token, refresh, "OAuth", "Яндекс Музыка")
            .header("X-Yandex-Music-Client", "YandexMusicAndroid/24023621")
            .header("Accept-Language", "ru");
        Yandex { http, uid: AtomicI64::new(0) }
    }
    pub fn uid(&self) -> i64 {
        self.uid.load(Ordering::Relaxed)
    }

    async fn call(&self, method: Method, path: &str, body: Body) -> ApiResult<Value> {
        let mut r = self.http.json(method, &format!("{BASE}{path}"), body).await?;
        Ok(match r.get_mut("result") {
            Some(v) => v.take(),
            None => r,
        })
    }
    async fn get(&self, path: &str) -> ApiResult<Value> {
        self.call(Method::GET, path, Body::None).await
    }
    async fn post(&self, path: &str, f: &[(&str, String)]) -> ApiResult<Value> {
        let f = f.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        self.call(Method::POST, path, Body::Form(f)).await
    }

    pub async fn account(&self) -> ApiResult<Account> {
        let r = self.get("/account/status").await?;
        let a = &r["account"];
        let uid = jint(a, "uid");
        if uid == 0 {
            return Err(ApiError::http("Токен недействителен — нужно войти заново.", 401));
        }
        self.uid.store(uid, Ordering::Relaxed);
        Ok(Account {
            uid,
            login: jstr(a, "login"),
            name: first_non_empty([jstr(a, "displayName"), jstr(a, "fullName"), jstr(a, "login")]),
            has_plus: jbool(&r["plus"], "hasPlus"),
            avatar: self.avatar().await,
        })
    }
    async fn avatar(&self) -> Option<String> {
        // 401 здесь значит «нет прав на аватар», а не протухший токен — обновлять его незачем
        let r = self.http.send(Method::GET, "https://login.yandex.ru/info?format=json", Body::None, false).await.ok()?;
        let v: Value = serde_json::from_str(&r.text().await.ok()?).ok()?;
        if jbool(&v, "is_avatar_empty") {
            return None;
        }
        jopt(&v, "default_avatar_id").map(|id| format!("https://avatars.yandex.net/get-yapic/{id}/islands-200"))
    }

    // ────────── треки ──────────

    pub async fn liked_ids(&self) -> ApiResult<(i64, Vec<String>)> {
        let r = self.get(&format!("/users/{}/likes/tracks?if-modified-since-revision=0", self.uid())).await?;
        let lib = &r["library"];
        let ids = jarr(lib, "tracks")
            .iter()
            .filter_map(|t| {
                let id = jopt(t, "id")?;
                Some(match jopt(t, "albumId") {
                    Some(a) => format!("{id}:{a}"),
                    None => id,
                })
            })
            .collect();
        Ok((jint(lib, "revision"), ids))
    }

    /// Порядок сохраняется; пачки по 250 идут по четыре сразу.
    pub async fn tracks(&self, ids: &[String]) -> ApiResult<Vec<Track>> {
        let ids: Vec<&String> = ids.iter().filter(|i| Origin::of(i) == Origin::Yandex && !i.is_empty()).collect();
        let packs: Vec<String> = ids.chunks(CHUNK).map(|c| c.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",")).collect();
        let parts: Vec<ApiResult<Value>> = stream::iter(packs)
            .map(|joined| async move { self.post("/tracks", &[("track-ids", joined), ("with-positions", "false".into())]).await })
            .buffered(4)
            .collect()
            .await;
        let mut by_id = HashMap::new();
        for p in parts {
            for t in p?.as_array().into_iter().flatten().map(parse_track) {
                by_id.insert(t.id.clone(), t);
            }
        }
        Ok(ids.iter().filter_map(|i| by_id.get(bare_id(i)).cloned()).collect())
    }

    pub async fn search(&self, q: &str) -> ApiResult<SearchResult> {
        let r = self.get(&format!("/search?text={}&type=all&page=0&nocorrect=false", enc(q))).await?;
        let sec = |n: &str| jarr(&r[n], "results").iter();
        let b = &r["best"];
        let best = match (jstr(b, "type").as_str(), &b["result"]) {
            ("artist", v) if v.is_object() => Some(("artist".into(), json!(parse_artist(v)))),
            ("album", v) if v.is_object() => Some(("album".into(), json!(parse_album(v)))),
            ("playlist", v) if v.is_object() => Some(("playlist".into(), json!(self.parse_playlist(v)))),
            _ => None,
        };
        Ok(SearchResult {
            best,
            tracks: sec("tracks").map(parse_track).collect(),
            tracks_total: jint(&r["tracks"], "total"),
            artists: sec("artists").map(parse_artist).collect(),
            albums: sec("albums").map(parse_album).collect(),
            playlists: sec("playlists").map(|p| self.parse_playlist(p)).collect(),
            ..Default::default()
        })
    }
    pub async fn search_tracks(&self, q: &str, page: usize) -> ApiResult<Vec<Track>> {
        let r = self.get(&format!("/search?text={}&type=track&page={page}&nocorrect=false", enc(q))).await?;
        Ok(jarr(&r["tracks"], "results").iter().map(parse_track).collect())
    }
    pub async fn set_like(&self, t: &Track, like: bool) -> ApiResult<()> {
        let op = if like { "add-multiple" } else { "remove" };
        self.post(&format!("/users/{}/likes/tracks/{op}", self.uid()), &[("track-ids", t.like_id())]).await.map(drop)
    }
    pub async fn dislike(&self, t: &Track) -> ApiResult<()> {
        self.post(&format!("/users/{}/dislikes/tracks/add-multiple", self.uid()), &[("track-ids", t.like_id())]).await.map(drop)
    }

    // ────────── звук ──────────

    /// MP3: самый высокий (или самый экономный) битрейт, что отдаёт сервер.
    pub async fn audio(&self, t: &Track, lowest: bool) -> ApiResult<AudioSource> {
        let r = self.get(&format!("/tracks/{}/download-info", t.id)).await?;
        let mut all: Vec<&Value> = r
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| jstr(i, "codec") == "mp3" && !jstr(i, "downloadInfoUrl").is_empty())
            .collect();
        all.sort_by_key(|i| (jbool(i, "preview"), if lowest { jint(i, "bitrateInKbps") } else { -jint(i, "bitrateInKbps") }));
        let info = all.first().ok_or_else(|| ApiError::msg("у этого трека нет звука для твоей подписки"))?;
        let resp = self.http.send(Method::GET, &jstr(info, "downloadInfoUrl"), Body::None, true).await?;
        let xml = resp.text().await?;
        let x = |tag: &str| {
            let a = xml.find(&format!("<{tag}>")).map(|i| i + tag.len() + 2);
            a.and_then(|a| xml[a..].find("</").map(|e| xml[a..a + e].to_string())).unwrap_or_default()
        };
        let (host, path, ts, s) = (x("host"), x("path"), x("ts"), x("s"));
        if host.is_empty() || path.is_empty() {
            return Err(ApiError::msg("сервер не вернул ссылку на файл"));
        }
        Ok(AudioSource::url(format!("https://{host}/get-mp3/{}/{ts}{path}", sign_mp3(&path, &s))))
    }

    /// Качество «без потерь»: FLAC (иногда в MP4), зашифрован AES-CTR, ключ приходит рядом со ссылкой.
    pub async fn file_info(&self, id: &str, quality: &str) -> ApiResult<FileInfo> {
        const CODECS: &str = "flac,flac-mp4,aac,he-aac,aac-mp4,he-aac-mp4,mp3";
        let ts = unix_secs();
        let sign = hmac_sign(&format!("{ts}{id}{quality}{}encraw", CODECS.replace(',', "")));
        let q = format!(
            "/get-file-info?ts={ts}&trackId={id}&quality={quality}&codecs={}&transports=encraw&sign={}",
            enc(CODECS),
            enc(sign.trim_end_matches('='))
        );
        let r = self.get(&q).await?;
        let d = r.get("downloadInfo").unwrap_or(&r);
        let url = jopt(d, "url")
            .or_else(|| jarr(d, "urls").iter().find_map(|u| u.as_str().map(String::from)))
            .ok_or_else(|| ApiError::msg("сервер не вернул ссылку на файл"))?;
        Ok(FileInfo { url, codec: jstr(d, "codec"), key: jopt(d, "key"), lufs: d["r128"]["i"].as_f64() })
    }

    pub async fn lyrics(&self, id: &str, sync: bool) -> ApiResult<Option<String>> {
        let id = bare_id(id);
        let ts = unix_secs();
        let sign = hmac_sign(&format!("{id}{ts}"));
        let fmt = if sync { "LRC" } else { "TEXT" };
        let r = match self.get(&format!("/tracks/{id}/lyrics?format={fmt}&timeStamp={ts}&sign={}", enc(&sign))).await {
            Err(e) if e.is(&[400, 404]) => return Ok(None),
            r => r?,
        };
        let Some(url) = jopt(&r, "downloadUrl") else { return Ok(None) };
        let resp = self.http.send(Method::GET, &url, Body::None, false).await?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        Ok(Some(resp.text().await?).filter(|t| !t.trim().is_empty()))
    }

    /// Чтобы рекомендации Яндекса учитывали то, что играло здесь. Ошибка — только в журнал.
    pub async fn report_play(&self, t: &Track, played: f64, play_id: &str) {
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let f = [
            ("track-id", t.id.clone()),
            ("from-cache", "False".into()),
            ("from", "desktop_win-undertone".into()),
            ("play-id", play_id.into()),
            ("uid", self.uid().to_string()),
            ("timestamp", now.clone()),
            ("track-length-seconds", t.seconds().round().to_string()),
            ("total-played-seconds", format!("{played:.1}")),
            ("end-position-seconds", format!("{played:.1}")),
            ("album-id", t.album_id.clone()),
            ("client-now", now),
        ];
        let _ = self.post("/play-audio", &f).await;
    }

    pub async fn similar(&self, id: &str) -> ApiResult<Vec<Track>> {
        let r = self.get(&format!("/tracks/{}/similar", bare_id(id))).await?;
        Ok(jarr(&r, "similarTracks").iter().map(parse_track).filter(|t| !t.id.is_empty()).collect())
    }

    // ────────── артисты, альбомы, плейлисты ──────────

    pub async fn artist(&self, id: &str) -> ApiResult<ArtistPage> {
        let (a, b) = (format!("/artists/{id}/brief-info"), format!("/artists/{id}/tracks?page=0&page-size=200"));
        let (brief, tracks) = tokio::join!(self.get(&a), self.get(&b));
        let brief = brief?;
        let mut page = ArtistPage { artist: parse_artist(&brief["artist"]), ..Default::default() };
        if page.artist.id.is_empty() {
            page.artist.id = id.into();
        }
        page.tracks = tracks.ok().map(|t| jarr(&t, "tracks").iter().map(parse_track).collect()).unwrap_or_default();
        if page.tracks.is_empty() {
            page.tracks = jarr(&brief, "popularTracks").iter().map(parse_track).collect();
        }
        for al in jarr(&brief, "albums").iter().map(parse_album) {
            if al.kind == "single" {
                page.singles.push(al)
            } else {
                page.albums.push(al)
            }
        }
        page.appears = jarr(&brief, "alsoAlbums").iter().map(parse_album).collect();
        page.similar = jarr(&brief, "similarArtists").iter().map(parse_artist).filter(|a| !a.id.is_empty()).collect();
        Ok(page)
    }
    pub async fn album(&self, id: &str) -> ApiResult<(Album, Vec<Track>)> {
        let r = self.get(&format!("/albums/{id}/with-tracks")).await?;
        let tracks = jarr(&r, "volumes").iter().filter_map(Value::as_array).flatten().map(parse_track).collect();
        Ok((parse_album(&r), tracks))
    }
    pub async fn playlists(&self) -> ApiResult<Vec<Playlist>> {
        let r = self.get(&format!("/users/{}/playlists/list", self.uid())).await?;
        Ok(r.as_array().into_iter().flatten().map(|p| self.parse_playlist(p)).collect())
    }
    pub async fn playlist(&self, owner: i64, kind: &str) -> ApiResult<(Playlist, Vec<Track>)> {
        let owner = if owner == 0 { self.uid() } else { owner };
        let r = self.get(&format!("/users/{owner}/playlists/{kind}")).await?;
        // позиция — либо полный трек, либо только id; догруженные встают на свои места
        let mut slots: Vec<Result<Track, String>> = vec![];
        for item in jarr(&r, "tracks") {
            if item["track"].is_object() {
                slots.push(Ok(parse_track(&item["track"])));
            } else if let Some(id) = jopt(item, "id") {
                slots.push(Err(jopt(item, "albumId").map(|a| format!("{id}:{a}")).unwrap_or(id)));
            }
        }
        let missing: Vec<String> = slots.iter().filter_map(|s| s.as_ref().err().cloned()).collect();
        let loaded: HashMap<String, Track> = if missing.is_empty() {
            HashMap::new()
        } else {
            self.tracks(&missing).await?.into_iter().map(|t| (t.id.clone(), t)).collect()
        };
        let tracks = slots
            .into_iter()
            .filter_map(|s| match s {
                Ok(t) => Some(t),
                Err(k) => loaded.get(bare_id(&k)).cloned(),
            })
            .collect();
        Ok((self.parse_playlist(&r), tracks))
    }
    pub async fn create_playlist(&self, title: &str) -> ApiResult<Playlist> {
        let r = self
            .post(&format!("/users/{}/playlists/create", self.uid()), &[("title", title.into()), ("visibility", "private".into())])
            .await?;
        Ok(self.parse_playlist(&r))
    }
    pub async fn rename_playlist(&self, kind: &str, title: &str) -> ApiResult<Playlist> {
        let r = self.post(&format!("/users/{}/playlists/{kind}/name", self.uid()), &[("value", title.into())]).await?;
        Ok(self.parse_playlist(&r))
    }
    pub async fn delete_playlist(&self, kind: &str) -> ApiResult<()> {
        self.post(&format!("/users/{}/playlists/{kind}/delete", self.uid()), &[]).await.map(drop)
    }
    async fn change(&self, kind: &str, revision: i64, diff: Value) -> ApiResult<Playlist> {
        let f = [("kind", kind.to_string()), ("revision", revision.to_string()), ("diff", diff.to_string())];
        let r = self.post(&format!("/users/{}/playlists/{kind}/change", self.uid()), &f).await?;
        Ok(self.parse_playlist(&r))
    }
    /// В начало плейлиста. Ревизия устарела (правили с телефона) — берём свежую и повторяем.
    pub async fn add_to_playlist(&self, pl: &Playlist, t: &Track) -> ApiResult<Playlist> {
        let diff = json!([{"op": "insert", "at": 0, "tracks": [{"id": t.id, "albumId": t.album_id}]}]);
        match self.change(&pl.kind, pl.revision, diff.clone()).await {
            Err(e) if !e.unauthorized() => {
                let fresh = self.get(&format!("/users/{}/playlists/{}", self.uid(), pl.kind)).await?;
                self.change(&pl.kind, jint(&fresh, "revision"), diff).await
            }
            r => r,
        }
    }
    /// Позицию ищем по id в свежем плейлисте: соседний трек не удалится, даже если список на экране старый.
    pub async fn remove_from_playlist(&self, kind: &str, id: &str, hint: usize) -> ApiResult<Playlist> {
        let r = self.get(&format!("/users/{}/playlists/{kind}", self.uid())).await?;
        let ids: Vec<String> = jarr(&r, "tracks").iter().map(|i| jopt(i, "id").unwrap_or_else(|| jstr(&i["track"], "id"))).collect();
        let at = nearest(&ids, id, hint).ok_or_else(|| ApiError::msg("трека уже нет в плейлисте"))?;
        self.change(kind, jint(&r, "revision"), json!([{"op": "delete", "from": at, "to": at + 1}])).await
    }

    // ────────── Моя волна ──────────

    pub async fn start_wave(&self, seeds: &[String]) -> ApiResult<WaveBatch> {
        let r = self
            .call(Method::POST, "/rotor/session/new", Body::Json(json!({"seeds": seeds, "includeTracksInResponse": true})))
            .await?;
        parse_wave(&r, "")
    }
    pub async fn wave_tracks(&self, session: &str, played: &[String]) -> ApiResult<WaveBatch> {
        let r = self.call(Method::POST, &format!("/rotor/session/{session}/tracks"), Body::Json(json!({"queue": played}))).await?;
        parse_wave(&r, session)
    }
    pub async fn wave_feedback(&self, session: &str, batch: Option<&str>, kind: &str, track: Option<&str>, played: Option<f64>) {
        let mut ev = json!({"type": kind, "timestamp": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.6f").to_string()});
        if let Some(t) = track {
            ev["trackId"] = t.into();
        }
        if let Some(p) = played {
            ev["totalPlayedSeconds"] = json!((p * 10.0).round() / 10.0);
        }
        let mut body = json!({ "event": ev });
        if let Some(b) = batch {
            body["batchId"] = b.into();
        }
        let _ = self.call(Method::POST, &format!("/rotor/session/{session}/feedback"), Body::Json(body)).await;
    }

    fn parse_playlist(&self, e: &Value) -> Playlist {
        let c = &e["cover"];
        let owner = &e["owner"];
        let uid = if jint(e, "uid") != 0 { jint(e, "uid") } else { jint(owner, "uid") };
        Playlist {
            kind: jstr(e, "kind"),
            owner_uid: uid,
            owner_name: first_non_empty([jstr(owner, "name"), jstr(owner, "login")]),
            title: jstr(e, "title"),
            track_count: jint(e, "trackCount"),
            revision: jint(e, "revision"),
            cover_uri: jopt(c, "uri")
                .or_else(|| jarr(c, "itemsUri").iter().find_map(|u| u.as_str().map(String::from)))
                .or_else(|| jopt(e, "ogImage")),
            duration_ms: jint(e, "durationMs"),
            about: jstr(e, "description"),
            editable: uid != 0 && uid == self.uid(),
        }
    }
}

pub fn nearest(ids: &[String], id: &str, hint: usize) -> Option<usize> {
    ids.iter().enumerate().filter(|(_, x)| *x == id).map(|(i, _)| i).min_by_key(|i| i.abs_diff(hint))
}

fn sign_mp3(path: &str, s: &str) -> String {
    hex::encode(Md5::digest(format!("XGRlBW9FXlekgbPrRHuSiA{}{s}", &path[1..])))
}
fn hmac_sign(msg: &str) -> String {
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(b"p93jhgh689SBReK6ghtw62").expect("ключ любой длины");
    m.update(msg.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes())
}

fn refs(e: &Value) -> Vec<ArtistRef> {
    jarr(e, "artists").iter().map(|a| ArtistRef { id: jstr(a, "id"), name: jstr(a, "name") }).filter(|a| !a.name.is_empty()).collect()
}
fn parse_artist(e: &Value) -> Artist {
    Artist {
        id: jstr(e, "id"),
        name: jstr(e, "name"),
        cover_uri: jopt(&e["cover"], "uri").or_else(|| jopt(e, "ogImage")),
        genres: jarr(e, "genres").iter().filter_map(|g| g.as_str().map(String::from)).collect(),
        likes_count: jint(e, "likesCount"),
    }
}
fn parse_album(e: &Value) -> Album {
    Album {
        id: jstr(e, "id"),
        title: jstr(e, "title"),
        year: jint(e, "year"),
        cover_uri: jopt(e, "coverUri").or_else(|| jopt(e, "ogImage")),
        track_count: jint(e, "trackCount"),
        kind: jstr(e, "type"),
        artists: refs(e),
        about: jstr(e, "shortDescription"),
    }
}
pub fn parse_track(e: &Value) -> Track {
    let al = e["albums"].get(0).unwrap_or(&Value::Null);
    let li = &e["lyricsInfo"];
    let sync = jbool(li, "hasAvailableSyncLyrics");
    let r = refs(e);
    Track {
        id: jstr(e, "id"),
        album_id: jstr(al, "id"),
        title: jstr(e, "title"),
        version: jstr(e, "version"),
        artists: r.iter().map(|a| a.name.clone()).collect(),
        artist_refs: r,
        album: jstr(al, "title"),
        duration_ms: jint(e, "durationMs"),
        cover_uri: jopt(e, "coverUri").or_else(|| jopt(al, "coverUri")).or_else(|| jopt(e, "ogImage")),
        available: e["available"].as_bool().unwrap_or(true),
        has_sync_lyrics: sync,
        has_lyrics: sync || jbool(li, "hasAvailableTextLyrics"),
        ..Default::default()
    }
}
fn parse_wave(r: &Value, session: &str) -> ApiResult<WaveBatch> {
    let session = jopt(r, "radioSessionId").unwrap_or_else(|| session.into());
    if session.is_empty() {
        return Err(ApiError::msg("волна не запустилась"));
    }
    let tracks = jarr(r, "sequence").iter().filter(|i| i["track"].is_object()).map(|i| parse_track(&i["track"])).collect();
    Ok(WaveBatch { session, batch: jopt(r, "batchId"), tracks })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_track() {
        let t = parse_track(&json!({"id": 42, "title": "T", "version": "Remix", "durationMs": 1000, "available": false,
            "artists": [{"id": 1, "name": "A"}, {"id": 2, "name": ""}], "albums": [{"id": 7, "title": "Al", "coverUri": "x/%%"}],
            "lyricsInfo": {"hasAvailableSyncLyrics": true}}));
        assert_eq!((t.id.as_str(), t.album_id.as_str(), t.available, t.has_lyrics), ("42", "7", false, true));
        assert_eq!(t.artists, ["A"]);
        assert_eq!(t.cover(50).unwrap(), "https://x/50x50");
    }
    #[test]
    fn nearest_occurrence_is_removed() {
        let ids: Vec<String> = ["a", "b", "a", "c", "a"].map(String::from).to_vec();
        assert_eq!(nearest(&ids, "a", 3), Some(2));
        assert_eq!(nearest(&ids, "a", 9), Some(4));
        assert_eq!(nearest(&ids, "z", 0), None);
    }
    #[test]
    fn wave_needs_session() {
        assert!(parse_wave(&json!({}), "").is_err());
        assert_eq!(parse_wave(&json!({"batchId": "b"}), "s").unwrap().session, "s");
    }
}
