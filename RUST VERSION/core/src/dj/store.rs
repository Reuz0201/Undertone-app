//! Готовые анализы — dj-analysis-v2.json. Анализ трека не меняется, поэтому храним насовсем (до 5000).
use super::analysis::{Analysis, VERSION};
use crate::util::{load_json, save_json, unix_secs};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    a: Analysis,
    used: i64,
}
pub struct DjStore {
    path: PathBuf,
    items: Mutex<HashMap<String, Entry>>,
}
const MAX: usize = 5000;

impl DjStore {
    pub fn open(path: PathBuf) -> Self {
        let items: HashMap<String, Entry> = load_json(&path).unwrap_or_default();
        DjStore { path, items: Mutex::new(items) }
    }
    pub fn get(&self, id: &str) -> Option<Analysis> {
        let mut all = self.items.lock();
        let e = all.get_mut(id).filter(|e| e.a.version == VERSION)?;
        e.used = unix_secs();
        Some(e.a.clone())
    }
    pub fn put(&self, id: &str, a: Analysis) {
        let mut all = self.items.lock();
        all.insert(id.into(), Entry { a, used: unix_secs() });
        if all.len() > MAX {
            let mut v: Vec<(String, i64)> = all.iter().map(|(k, e)| (k.clone(), e.used)).collect();
            v.sort_by_key(|x| x.1);
            for (k, _) in v.into_iter().take(MAX / 10) {
                all.remove(&k);
            }
        }
    }
    pub fn save(&self) {
        let copy = self.items.lock().clone();
        save_json(&self.path, &copy);
    }
}
