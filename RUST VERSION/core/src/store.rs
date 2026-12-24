//! То, что копится на диске по каждому аккаунту: лайки, история, статистика, журнал итогов, сессия, офлайн.
use crate::api::{ApiResult, Service};
use crate::models::{bare_id, Track};
use crate::util::*;
use chrono::{DateTime, Local, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;

fn file(kind: &str, uid: i64, ext: &str) -> PathBuf {
    data_dir().join(format!("{kind}-{uid}.{ext}"))
}

// ────────── «Мне нравится» ──────────

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LibraryFile {
    version: i32,
    revision: i64,
    liked: Vec<Track>,
}
pub fn load_library(uid: i64) -> Option<(i64, Vec<Track>)> {
    let f: LibraryFile = load_json(&file("library", uid, "json"))?;
    (f.version == 2).then_some((f.revision, f.liked.into_iter().filter(|t| !t.id.is_empty()).collect()))
}
pub fn save_library(uid: i64, revision: i64, liked: &[Track]) {
    save_json(&file("library", uid, "json"), &LibraryFile { version: 2, revision, liked: liked.to_vec() });
}
/// Порядок — как на сервере, данные — из копии на диске, недостающее догружается.
pub async fn merge_library(api: &Service, ids: &[String], cached: Vec<Track>) -> ApiResult<Vec<Track>> {
    let mut known: HashMap<String, Track> = cached.into_iter().map(|t| (t.id.clone(), t)).collect();
    let missing: Vec<String> = ids.iter().filter(|i| !known.contains_key(bare_id(i))).cloned().collect();
    if !missing.is_empty() {
        known.extend(api.tracks(&missing).await?.into_iter().map(|t| (t.id.clone(), t)));
    }
    Ok(ids.iter().filter_map(|i| known.get(bare_id(i)).cloned()).collect())
}

// ────────── история ──────────

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct HistoryEntry {
    pub track: Track,
    #[serde(with = "dotnet_time")]
    pub played_at: DateTime<Local>,
}
pub const HISTORY_MAX: usize = 300;
pub fn load_history(uid: i64) -> Vec<HistoryEntry> {
    let mut v: Vec<HistoryEntry> = load_json(&file("history", uid, "json")).unwrap_or_default();
    v.retain(|e| !e.track.id.is_empty());
    v.truncate(HISTORY_MAX);
    v
}
pub fn save_history(uid: i64, v: &[HistoryEntry]) {
    save_json(&file("history", uid, "json"), &v);
}

// ────────── статистика ──────────

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PlayStats {
    pub tracks: HashMap<String, TrackStat>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TrackStat {
    pub track: Track,
    pub plays: i64,
    #[serde(with = "dotnet_time")]
    pub first: DateTime<Local>,
    #[serde(with = "dotnet_time")]
    pub last: DateTime<Local>,
    #[serde(default)]
    pub hour_counts: Option<Vec<i64>>,
}
impl PlayStats {
    pub fn load(uid: i64) -> Self {
        load_json(&file("stats", uid, "json")).unwrap_or_default()
    }
    pub fn save(&self, uid: i64) {
        save_json(&file("stats", uid, "json"), self);
    }
    pub fn count(&mut self, t: &Track, at: DateTime<Local>) {
        let s = self.tracks.entry(t.id.clone()).or_insert_with(|| TrackStat { track: t.clone(), plays: 0, first: at, last: at, hour_counts: None });
        s.track = t.clone();
        s.plays += 1;
        s.last = at;
        let h = s.hour_counts.get_or_insert_with(|| vec![0; 24]);
        h.resize(24, 0);
        h[at.hour() as usize] += 1;
    }
}

// ────────── журнал для «Итогов» ──────────

#[derive(Clone, Debug, PartialEq)]
pub struct PlayEvent {
    pub at: DateTime<Local>,
    pub id: String,
    pub seconds: i64,
}
/// Меньше — это не прослушивание, а пролистывание.
pub const MIN_SECONDS: i64 = 30;

pub fn parse_play(line: &str) -> Option<PlayEvent> {
    let mut p = line.trim_end().split('\t');
    let at = dotnet_time::parse(p.next()?)?;
    let id = p.next().filter(|i| !i.is_empty())?.to_string();
    let seconds = p.next()?.parse().ok().filter(|s| *s >= 0)?;
    Some(PlayEvent { at, id, seconds })
}
pub fn append_play(uid: i64, e: &PlayEvent) {
    let line = format!("{}\t{}\t{}\n", e.at.format("%Y-%m-%dT%H:%M:%S"), e.id, e.seconds);
    let r = std::fs::create_dir_all(data_dir())
        .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(file("plays", uid, "log")))
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = r {
        warn(format!("Прослушивание не записано: {e}"));
    }
}
pub fn load_plays(uid: i64) -> Vec<PlayEvent> {
    std::fs::read_to_string(file("plays", uid, "log")).unwrap_or_default().lines().filter_map(parse_play).collect()
}

// ────────── сессия ──────────

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Session {
    pub uid: i64,
    pub tracks: Vec<Track>,
    pub index: i64,
    pub position_seconds: f64,
    pub source: u8,
    pub label: String,
}
pub fn load_session(uid: i64) -> Option<Session> {
    let s: Session = load_json(&data_dir().join("session.json"))?;
    (s.uid == uid && s.index >= 0 && (s.index as usize) < s.tracks.len()).then_some(s)
}
pub fn save_session(s: &Session) {
    save_json(&data_dir().join("session.json"), s);
}
pub fn clear_session() {
    let _ = std::fs::remove_file(data_dir().join("session.json"));
}

/// Выход из аккаунта: убираем его лайки и историю. Статистика и журнал итогов остаются.
pub fn forget(uid: i64) {
    for k in ["library", "history"] {
        let _ = std::fs::remove_file(file(k, uid, "json"));
    }
    if load_session(uid).is_some() {
        clear_session();
    }
}

// ────────── офлайн ──────────

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Offline {
    pub collections: HashMap<String, OfflineItem>,
    #[serde(skip)]
    uid: i64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct OfflineItem {
    pub title: String,
    pub track_ids: Vec<String>,
}
impl Offline {
    pub fn load(uid: i64) -> Self {
        let mut o: Offline = load_json(&file("offline", uid, "json")).unwrap_or_default();
        o.uid = uid;
        o
    }
    pub fn save(&self) {
        if self.uid != 0 {
            save_json(&file("offline", self.uid, "json"), self);
        }
    }
    pub fn pinned(&self) -> HashSet<String> {
        self.collections.values().flat_map(|c| c.track_ids.iter().cloned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn play_log_lines() {
        let e = parse_play("2026-10-24T20:31:05\t12345\t187").unwrap();
        assert_eq!((e.id.as_str(), e.seconds, e.at.hour()), ("12345", 187, 20));
        for bad in ["", "x\ty\t1", "2026-10-24T20:31:05\t\t5", "2026-10-24T20:31:05\t1\t-5"] {
            assert!(parse_play(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn stats_count_hours() {
        let mut s = PlayStats::default();
        let t = Track { id: "1".into(), ..Default::default() };
        let now = Local::now();
        s.count(&t, now);
        s.count(&t, now);
        assert_eq!(s.tracks["1"].plays, 2);
        assert_eq!(s.tracks["1"].hour_counts.as_ref().unwrap()[now.hour() as usize], 2);
    }
}
