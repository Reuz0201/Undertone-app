//! Общие модели всех сервисов. Имена полей в JSON — как у версии на C#: файлы истории, лайков и
//! сообщения комнат «Слушать вместе» взаимно понятны.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct ArtistRef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct Track {
    pub id: String,
    pub album_id: String,
    pub title: String,
    pub version: String,
    pub artists: Vec<String>,
    pub artist_refs: Vec<ArtistRef>,
    pub album: String,
    pub duration_ms: i64,
    pub cover_uri: Option<String>,
    pub available: bool,
    pub has_sync_lyrics: bool,
    pub has_lyrics: bool,
    pub is_preview: bool,
    pub permalink: Option<String>,
}

impl Default for Track {
    fn default() -> Self {
        Track {
            id: String::new(),
            album_id: String::new(),
            title: String::new(),
            version: String::new(),
            artists: vec![],
            artist_refs: vec![],
            album: String::new(),
            duration_ms: 0,
            cover_uri: None,
            available: true,
            has_sync_lyrics: false,
            has_lyrics: false,
            is_preview: false,
            permalink: None,
        }
    }
}

impl Track {
    pub fn full_title(&self) -> String {
        if self.version.trim().is_empty() {
            self.title.clone()
        } else {
            format!("{} ({})", self.title, self.version)
        }
    }
    pub fn artists_text(&self) -> String {
        if self.artists.is_empty() {
            "Неизвестный исполнитель".into()
        } else {
            self.artists.join(", ")
        }
    }
    /// id:albumId — так Яндекс ждёт треки в лайках.
    pub fn like_id(&self) -> String {
        if self.album_id.is_empty() {
            self.id.clone()
        } else {
            format!("{}:{}", self.id, self.album_id)
        }
    }
    pub fn seconds(&self) -> f64 {
        self.duration_ms as f64 / 1000.0
    }
    pub fn cover(&self, size: u32) -> Option<String> {
        cover_url(self.cover_uri.as_deref(), size)
    }
    pub fn origin(&self) -> Origin {
        Origin::of(&self.id)
    }
    pub fn web_url(&self) -> Option<String> {
        if let Some(p) = self.permalink.as_ref().filter(|p| !p.is_empty()) {
            return Some(p.clone());
        }
        match self.origin() {
            Origin::Spotify => Some(format!("https://open.spotify.com/track/{}", &self.id[3..])),
            Origin::Yandex if self.album_id.is_empty() => Some(format!("https://music.yandex.ru/track/{}", self.id)),
            Origin::Yandex => Some(format!("https://music.yandex.ru/album/{}/track/{}", self.album_id, self.id)),
            _ => None,
        }
    }
}

/// Чей это трек — видно по id: sc-…, sp-…, local-…, остальное — Яндекс.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Yandex,
    SoundCloud,
    Spotify,
    Local,
}
impl Origin {
    pub fn of(id: &str) -> Origin {
        if id.starts_with("sc-") {
            Origin::SoundCloud
        } else if id.starts_with("sp-") {
            Origin::Spotify
        } else if id.starts_with("local-") {
            Origin::Local
        } else {
            Origin::Yandex
        }
    }
}

pub fn bare_id(id: &str) -> &str {
    id.split(':').next().unwrap_or(id)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Album {
    pub id: String,
    pub title: String,
    pub year: i64,
    pub cover_uri: Option<String>,
    pub track_count: i64,
    #[serde(rename = "Type")]
    pub kind: String,
    pub artists: Vec<ArtistRef>,
    pub about: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub cover_uri: Option<String>,
    pub genres: Vec<String>,
    pub likes_count: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Playlist {
    pub kind: String,
    pub owner_uid: i64,
    pub owner_name: String,
    pub title: String,
    pub track_count: i64,
    pub revision: i64,
    pub cover_uri: Option<String>,
    pub duration_ms: i64,
    pub about: String,
    /// Можно менять: свой или совместный.
    pub editable: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ArtistPage {
    pub artist: Artist,
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub singles: Vec<Album>,
    pub appears: Vec<Album>,
    pub similar: Vec<Artist>,
    pub followed: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Account {
    pub uid: i64,
    pub login: String,
    pub name: String,
    pub has_plus: bool,
    pub avatar: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct SearchResult {
    /// artist / album / playlist + сам объект — карточка «Лучший результат».
    pub best: Option<(String, serde_json::Value)>,
    pub tracks: Vec<Track>,
    pub tracks_total: i64,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
    pub shows: Vec<Album>,
    pub episodes: Vec<Track>,
    pub books: Vec<Album>,
}

#[derive(Clone, Debug, Default)]
pub struct WaveBatch {
    pub session: String,
    pub batch: Option<String>,
    pub tracks: Vec<Track>,
}

/// Ссылка на обложку нужного размера: у Яндекса шаблон «%%» → «200x200», у SoundCloud «%%» → «t300x300»,
/// у Spotify размер зашит в id картинки, у своих файлов — путь как есть.
pub fn cover_url(uri: Option<&str>, size: u32) -> Option<String> {
    let uri = uri.filter(|u| !u.is_empty())?;
    if uri.starts_with("file:") {
        return Some(uri.to_string());
    }
    const SP: &str = "https://i.scdn.co/image/ab67616d";
    if let Some(rest) = uri.strip_prefix(SP) {
        if rest.len() > 8 && ["00004851", "00001e02", "0000b273"].contains(&&rest[..8]) {
            let want = match size {
                0..=64 => "00004851",
                65..=300 => "00001e02",
                _ => "0000b273",
            };
            return Some(format!("{SP}{want}{}", &rest[8..]));
        }
        return Some(uri.to_string());
    }
    if uri.starts_with("http") {
        let sc = match size {
            0..=67 => "t67x67",
            68..=100 => "large",
            101..=300 => "t300x300",
            _ => "t500x500",
        };
        return Some(uri.replace("%%", sc));
    }
    Some(format!("https://{}", uri.replace("%%", &format!("{size}x{size}"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn covers_of_every_service() {
        assert_eq!(cover_url(Some("avatars.yandex.net/a/%%"), 200).unwrap(), "https://avatars.yandex.net/a/200x200");
        assert_eq!(cover_url(Some("https://i1.sndcdn.com/a-%%.jpg"), 300).unwrap(), "https://i1.sndcdn.com/a-t300x300.jpg");
        assert_eq!(
            cover_url(Some("https://i.scdn.co/image/ab67616d00001e02ffff"), 600).unwrap(),
            "https://i.scdn.co/image/ab67616d0000b273ffff"
        );
        assert_eq!(cover_url(Some(""), 100), None);
    }
    #[test]
    fn reads_track_saved_by_dotnet() {
        let t: Track = serde_json::from_str(
            r#"{"Id":"1","AlbumId":"2","Title":"A","Version":"Live","Artists":["B"],"ArtistRefs":[{"Id":"3","Name":"B"}],"Album":"C","DurationMs":1000,"CoverUri":null,"Available":true,"HasSyncLyrics":false,"HasLyrics":true,"IsPreview":false,"Permalink":null}"#,
        )
        .unwrap();
        assert_eq!(t.full_title(), "A (Live)");
        assert_eq!(t.like_id(), "1:2");
        assert_eq!(t.web_url().unwrap(), "https://music.yandex.ru/album/2/track/1");
    }
}
