//! Свои файлы: теги и обложки из выбранных папок, индекс на диске.
use crate::models::{ArtistRef, Track};
use crate::util::*;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::Accessor;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const EXTS: [&str; 9] = ["mp3", "flac", "m4a", "aac", "wav", "ogg", "oga", "aiff", "aif"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Entry {
    pub id: String,
    pub path: String,
    pub size: u64,
    pub modified: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track_no: u32,
    pub duration_ms: i64,
    pub cover: String,
}
#[derive(Default)]
pub struct LocalLibrary {
    items: RwLock<HashMap<String, Entry>>,
}

fn index_path() -> PathBuf {
    data_dir().join("local-library.json")
}
pub fn cover_dir() -> PathBuf {
    data_dir().join("local-covers")
}

impl LocalLibrary {
    pub fn load() -> Self {
        let v: Vec<Entry> = load_json(&index_path()).unwrap_or_default();
        LocalLibrary { items: RwLock::new(v.into_iter().map(|e| (e.id.clone(), e)).collect()) }
    }
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        self.items.read().get(id).map(|e| PathBuf::from(&e.path)).filter(|p| p.is_file())
    }
    pub fn track(&self, id: &str) -> Option<Track> {
        self.items.read().get(id).map(to_track)
    }
    pub fn count(&self) -> usize {
        self.items.read().len()
    }
    pub fn tracks(&self) -> Vec<Track> {
        let all = self.items.read();
        let mut v: Vec<&Entry> = all.values().collect();
        v.sort_by_cached_key(|e| (e.artist.to_lowercase(), e.album.to_lowercase(), e.track_no, e.title.to_lowercase()));
        v.into_iter().map(to_track).collect()
    }
    pub fn search(&self, q: &str, max: usize) -> Vec<Track> {
        let q = q.to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut v: Vec<Track> = self
            .items
            .read()
            .values()
            .filter(|e| {
                let s = format!("{} {} {}", e.title, e.artist, e.album).to_lowercase();
                words.iter().all(|w| s.contains(w))
            })
            .map(to_track)
            .collect();
        v.sort_by(|a, b| a.title.cmp(&b.title));
        v.truncate(max);
        v
    }
    /// Пересканировать папки: неизменённые файлы берутся из индекса, удалённые пропадают. Блокирует поток.
    pub fn scan(&self, folders: &[String], progress: impl Fn(usize)) -> usize {
        let mut files = vec![];
        for f in folders {
            walk(Path::new(f), 0, &mut files);
        }
        let old = self.items.read().clone();
        let mut fresh = HashMap::new();
        let _ = std::fs::create_dir_all(cover_dir());
        for (i, p) in files.iter().enumerate() {
            let id = id_for(p);
            let Ok(m) = p.metadata() else { continue };
            let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
            let e = match old.get(&id).filter(|e| e.size == m.len() && e.modified == modified) {
                Some(e) => e.clone(),
                None => read(p, &id, m.len(), modified),
            };
            fresh.insert(id, e);
            if (i + 1) % 25 == 0 {
                progress(i + 1);
            }
        }
        let n = fresh.len();
        save_json(&index_path(), &fresh.values().collect::<Vec<_>>());
        *self.items.write() = fresh;
        progress(n);
        n
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 24 {
        return;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            walk(&p, depth + 1, out);
        } else if p.extension().is_some_and(|x| EXTS.contains(&x.to_string_lossy().to_lowercase().as_str())) && !out.contains(&p) {
            out.push(p);
        }
    }
}
/// Тот же id, что у версии на C#, — лайки и плейлисты со своими файлами не теряются.
pub fn id_for(p: &Path) -> String {
    let h = Sha1::digest(p.to_string_lossy().to_lowercase().as_bytes());
    format!("local-{}", hex::encode(&h[..8]))
}
fn read(p: &Path, id: &str, size: u64, modified: i64) -> Entry {
    let mut e = Entry {
        id: id.into(),
        path: p.to_string_lossy().into(),
        size,
        modified,
        title: p.file_stem().unwrap_or_default().to_string_lossy().trim().to_string(),
        ..Default::default()
    };
    match lofty::read_from_path(p) {
        Ok(f) => {
            e.duration_ms = f.properties().duration().as_millis() as i64;
            if let Some(t) = f.primary_tag().or_else(|| f.first_tag()) {
                let clean = |s: Option<std::borrow::Cow<str>>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                if let Some(s) = clean(t.title()) {
                    e.title = s;
                }
                e.artist = clean(t.artist()).unwrap_or_default();
                e.album = clean(t.album()).unwrap_or_default();
                e.track_no = t.track().unwrap_or(0);
                let pic = t.pictures().iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| t.pictures().first());
                if let Some(img) = pic.and_then(|p| image::load_from_memory(p.data()).ok()) {
                    let out = cover_dir().join(format!("{id}.jpg"));
                    if img.thumbnail(500, 500).to_rgb8().save(&out).is_ok() {
                        e.cover = out.to_string_lossy().into();
                    }
                }
            }
        }
        Err(err) => warn(format!("Теги не прочитаны: {}: {err}", p.display())),
    }
    // «Артист - Название.mp3» без тегов — разбираем имя
    if e.artist.is_empty() {
        if let Some((a, t)) = e.title.clone().split_once(" - ") {
            e.artist = a.trim().into();
            e.title = t.trim().into();
        }
    }
    e
}
fn to_track(e: &Entry) -> Track {
    let artists: Vec<String> = if e.artist.is_empty() { vec![] } else { vec![e.artist.clone()] };
    Track {
        id: e.id.clone(),
        title: e.title.clone(),
        artist_refs: artists.iter().map(|a| ArtistRef { id: String::new(), name: a.clone() }).collect(),
        artists,
        album: e.album.clone(),
        duration_ms: e.duration_ms,
        cover_uri: (!e.cover.is_empty()).then(|| format!("local-cover:{}", e.id)),
        ..Default::default()
    }
}
/// Файл обложки по id своего трека.
pub fn cover_file(id: &str) -> Option<PathBuf> {
    let ok = id.starts_with("local-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    Some(cover_dir().join(format!("{id}.jpg"))).filter(|p| ok && p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_without_tags_are_split() {
        let d = std::env::temp_dir().join(format!("ut-local-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Кино - Группа крови.mp3");
        std::fs::write(&p, b"not audio").unwrap();
        let e = read(&p, "local-1", 9, 0);
        assert_eq!((e.artist.as_str(), e.title.as_str()), ("Кино", "Группа крови"));
        let mut v = vec![];
        walk(&d, 0, &mut v);
        assert_eq!(v, [p]);
        std::fs::remove_dir_all(d).unwrap();
        assert!(cover_file("local-../../x").is_none());
    }
}
