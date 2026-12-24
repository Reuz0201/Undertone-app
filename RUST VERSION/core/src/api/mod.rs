//! Музыкальные сервисы за одним лицом: приложение не знает, Яндекс это, Spotify или SoundCloud.
pub mod auth;
pub mod http;
pub mod radio;
pub mod soundcloud;
pub mod spotify;
pub mod yandex;

use crate::cache::AudioSource;
use crate::models::*;
pub use http::{ApiError, ApiResult};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Yandex,
    SoundCloud,
    Spotify,
}

/// Ключей SoundCloud пока нет (их дают только с платным Artist Pro) — сервис скрыт, код на месте.
/// Включить для пробы: переменная окружения UNDERTONE_SOUNDCLOUD=1.
pub fn soundcloud_enabled() -> bool {
    std::env::var_os("UNDERTONE_SOUNDCLOUD").is_some()
}

impl Kind {
    pub fn all() -> Vec<Kind> {
        let mut v = vec![Kind::Yandex, Kind::Spotify];
        if soundcloud_enabled() {
            v.push(Kind::SoundCloud);
        }
        v
    }
    pub fn id(self) -> &'static str {
        match self {
            Kind::Yandex => "yandex",
            Kind::SoundCloud => "soundcloud",
            Kind::Spotify => "spotify",
        }
    }
    pub fn parse(id: &str) -> Kind {
        match id.to_ascii_lowercase().as_str() {
            "spotify" => Kind::Spotify,
            "soundcloud" if soundcloud_enabled() => Kind::SoundCloud,
            _ => Kind::Yandex,
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Kind::Yandex => "Яндекс Музыка",
            Kind::SoundCloud => "SoundCloud",
            Kind::Spotify => "Spotify",
        }
    }
    pub fn genitive(self) -> &'static str {
        match self {
            Kind::Yandex => "Яндекс Музыки",
            _ => self.title(),
        }
    }
    pub fn of(track: &Track) -> Option<Kind> {
        match track.origin() {
            Origin::Yandex => Some(Kind::Yandex),
            Origin::Spotify => Some(Kind::Spotify),
            Origin::SoundCloud => Some(Kind::SoundCloud),
            Origin::Local => None,
        }
    }
}

#[derive(Clone)]
pub enum Service {
    Yandex(Arc<yandex::Yandex>),
    SoundCloud(Arc<soundcloud::SoundCloud>),
    Spotify(Arc<spotify::Spotify>),
}

macro_rules! each {
    ($self:ident, $s:ident => $e:expr) => {
        match $self {
            Service::Yandex($s) => $e,
            Service::SoundCloud($s) => $e,
            Service::Spotify($s) => $e,
        }
    };
}

impl Service {
    pub fn kind(&self) -> Kind {
        match self {
            Service::Yandex(_) => Kind::Yandex,
            Service::SoundCloud(_) => Kind::SoundCloud,
            Service::Spotify(_) => Kind::Spotify,
        }
    }
    pub fn spotify(&self) -> Option<&Arc<spotify::Spotify>> {
        match self {
            Service::Spotify(s) => Some(s),
            _ => None,
        }
    }
    pub fn yandex(&self) -> Option<&Arc<yandex::Yandex>> {
        match self {
            Service::Yandex(s) => Some(s),
            _ => None,
        }
    }
    pub fn has_wave(&self) -> bool {
        self.kind() != Kind::SoundCloud
    }
    pub fn has_dislike(&self) -> bool {
        self.kind() == Kind::Yandex
    }
    pub fn has_lossless(&self) -> bool {
        self.kind() == Kind::Yandex
    }
    /// Звук приходит файлом (значит, работают эквалайзер, эффекты, DJ и офлайн). Spotify играет сам.
    pub fn has_files(&self) -> bool {
        self.kind() != Kind::Spotify
    }

    pub async fn account(&self) -> ApiResult<Account> {
        each!(self, s => s.account().await)
    }
    pub async fn liked_ids(&self) -> ApiResult<(i64, Vec<String>)> {
        each!(self, s => s.liked_ids().await)
    }
    pub async fn tracks(&self, ids: &[String]) -> ApiResult<Vec<Track>> {
        each!(self, s => s.tracks(ids).await)
    }
    pub async fn search(&self, q: &str) -> ApiResult<SearchResult> {
        each!(self, s => s.search(q).await)
    }
    pub async fn search_tracks(&self, q: &str, page: usize) -> ApiResult<Vec<Track>> {
        each!(self, s => s.search_tracks(q, page).await)
    }
    pub async fn set_like(&self, t: &Track, like: bool) -> ApiResult<()> {
        each!(self, s => s.set_like(t, like).await)
    }
    pub async fn dislike(&self, t: &Track) -> ApiResult<()> {
        match self {
            Service::Yandex(s) => s.dislike(t).await,
            _ => Err(ApiError::msg("здесь нет «Не нравится»")),
        }
    }
    pub async fn audio(&self, t: &Track, lowest: bool) -> ApiResult<AudioSource> {
        match self {
            Service::Yandex(s) => s.audio(t, lowest).await,
            Service::SoundCloud(s) => s.audio(t).await,
            Service::Spotify(_) => Err(ApiError::msg("Spotify не отдаёт файлы — трек играет плеер Spotify")),
        }
    }
    pub async fn lyrics(&self, id: &str, sync: bool) -> ApiResult<Option<String>> {
        match self {
            Service::Yandex(s) => s.lyrics(id, sync).await,
            _ => Ok(None),
        }
    }
    pub async fn similar(&self, t: &Track) -> ApiResult<Vec<Track>> {
        match self {
            Service::Yandex(s) => s.similar(&t.id).await,
            Service::SoundCloud(s) => s.similar(&t.id).await,
            Service::Spotify(s) => s.similar(&t.id).await,
        }
    }
    pub async fn artist(&self, id: &str) -> ApiResult<ArtistPage> {
        each!(self, s => s.artist(id).await)
    }
    pub async fn album(&self, id: &str) -> ApiResult<(Album, Vec<Track>)> {
        match self {
            Service::Yandex(s) => s.album(id).await,
            Service::Spotify(s) => s.album(id).await,
            Service::SoundCloud(_) => Err(ApiError::msg("в SoundCloud нет альбомов")),
        }
    }
    pub async fn playlists(&self) -> ApiResult<Vec<Playlist>> {
        each!(self, s => s.playlists().await)
    }
    pub async fn playlist(&self, owner: i64, kind: &str) -> ApiResult<(Playlist, Vec<Track>)> {
        match self {
            Service::Yandex(s) => s.playlist(owner, kind).await,
            Service::SoundCloud(s) => s.playlist(kind).await,
            Service::Spotify(s) => s.playlist(kind).await,
        }
    }
    pub async fn create_playlist(&self, title: &str) -> ApiResult<Playlist> {
        each!(self, s => s.create_playlist(title).await)
    }
    pub async fn rename_playlist(&self, kind: &str, title: &str) -> ApiResult<Playlist> {
        each!(self, s => s.rename_playlist(kind, title).await)
    }
    pub async fn delete_playlist(&self, kind: &str) -> ApiResult<()> {
        each!(self, s => s.delete_playlist(kind).await)
    }
    pub async fn add_to_playlist(&self, pl: &Playlist, t: &Track) -> ApiResult<Playlist> {
        each!(self, s => s.add_to_playlist(pl, t).await)
    }
    pub async fn remove_from_playlist(&self, kind: &str, id: &str, hint: usize) -> ApiResult<Playlist> {
        each!(self, s => s.remove_from_playlist(kind, id, hint).await)
    }
    pub async fn start_wave(&self, seeds: &[String]) -> ApiResult<WaveBatch> {
        match self {
            Service::Yandex(s) => s.start_wave(seeds).await,
            Service::Spotify(s) => s.start_wave(seeds).await,
            Service::SoundCloud(_) => Err(ApiError::msg("в SoundCloud нет Моей волны")),
        }
    }
    pub async fn wave_tracks(&self, session: &str, played: &[String]) -> ApiResult<WaveBatch> {
        match self {
            Service::Yandex(s) => s.wave_tracks(session, played).await,
            Service::Spotify(s) => s.wave_tracks(session, played).await,
            Service::SoundCloud(_) => Err(ApiError::msg("в SoundCloud нет Моей волны")),
        }
    }
    pub async fn wave_feedback(&self, session: &str, batch: Option<&str>, kind: &str, track: Option<&str>, played: Option<f64>) {
        match self {
            Service::Yandex(s) => s.wave_feedback(session, batch, kind, track, played).await,
            Service::Spotify(s) => s.wave_feedback(session, kind, track, played),
            Service::SoundCloud(_) => {}
        }
    }
}
