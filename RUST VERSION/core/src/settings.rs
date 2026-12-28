//! settings.json — тот же файл, что у версии на C#. Незнакомые поля не теряются (extra).
use crate::smart::SmartPlaylist;
use crate::util::{data_dir, load_json, warn, write_atomic};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    // плеер
    pub volume: f64,
    pub muted: bool,
    pub shuffle: bool,
    /// 0 — нет, 1 — список, 2 — трек.
    pub repeat: u8,
    pub visualizer_mode: u8,
    pub live_background: bool,
    pub animations: bool,
    pub ambient_mode: u8,
    pub translate_lyrics: bool,
    /// Экономный режим: без живого фона и визуализаций, минимум перерисовок.
    pub low_power: bool,
    // хранение и воспроизведение
    pub cache_limit_mb: i64,
    pub close_to_tray: bool,
    pub tray_hint_shown: bool,
    pub prefetch_count: usize,
    pub stream_playback: bool,
    pub resume_session: bool,
    pub output_device_id: Option<String>,
    /// 0 — экономия, 1 — MP3 320, 2 — без потерь.
    pub quality: u8,
    /// -1 — с паузой, 0 — без паузы, N — кроссфейд N секунд.
    pub crossfade_seconds: i32,
    // DJ
    pub dj_mode: bool,
    /// Автоматически выбирать параметры перехода, не меняя сохранённые ручные настройки.
    pub dj_auto: bool,
    pub dj_bars: u32,
    pub dj_match_tempo: bool,
    pub dj_smart_order: bool,
    /// Держать высоту тона при подгоне темпа.
    pub dj_key_lock: bool,
    /// auto / blend / filter / echo / cut
    pub dj_style: String,
    /// flat / up / down — как меняется энергия по ходу сета.
    pub dj_energy: String,
    pub dj_look_ahead: usize,
    pub normalize: bool,
    // эквалайзер и эффекты
    pub eq_enabled: bool,
    pub eq_gains: Vec<f32>,
    pub fx_speed: f32,
    pub fx_reverb: f32,
    pub fx_spin: bool,
    pub recap_announced: String,
    // волна
    pub wave_diversity: String,
    pub wave_mood: String,
    pub wave_language: String,
    // интеграции
    pub report_plays: bool,
    pub beta_updates: bool,
    pub global_hotkeys: bool,
    pub hotkeys: BTreeMap<String, String>,
    pub discord_enabled: bool,
    pub discord_app_id: String,
    pub friends_enabled: bool,
    pub friends_code: String,
    pub friends_name: String,
    pub friends_member_id: String,
    pub smart_playlists: Option<Vec<SmartPlaylist>>,
    pub remote_enabled: bool,
    pub remote_token: String,
    pub remote_guest_token: String,
    pub local_folders: Vec<String>,
    pub mini_left: Option<f64>,
    pub mini_top: Option<f64>,
    pub active_service: String,
    pub account_names: BTreeMap<String, String>,
    // Spotify
    /// auto / soloist / sdk / connect
    pub spotify_engine: String,
    pub soloist_path: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            volume: 0.7,
            muted: false,
            shuffle: false,
            repeat: 0,
            visualizer_mode: 0,
            live_background: true,
            animations: true,
            ambient_mode: 1,
            translate_lyrics: false,
            low_power: false,
            cache_limit_mb: 2048,
            close_to_tray: true,
            tray_hint_shown: false,
            prefetch_count: 2,
            stream_playback: true,
            resume_session: true,
            output_device_id: None,
            quality: 1,
            crossfade_seconds: -1,
            dj_mode: false,
            dj_auto: false,
            dj_bars: 8,
            dj_match_tempo: true,
            dj_smart_order: true,
            dj_key_lock: true,
            dj_style: "auto".into(),
            dj_energy: "flat".into(),
            dj_look_ahead: 5,
            normalize: true,
            eq_enabled: false,
            eq_gains: vec![0.0; 10],
            fx_speed: 1.0,
            fx_reverb: 0.0,
            fx_spin: false,
            recap_announced: String::new(),
            wave_diversity: String::new(),
            wave_mood: String::new(),
            wave_language: String::new(),
            report_plays: true,
            beta_updates: false,
            global_hotkeys: true,
            hotkeys: BTreeMap::new(),
            discord_enabled: false,
            discord_app_id: String::new(),
            friends_enabled: false,
            friends_code: String::new(),
            friends_name: String::new(),
            friends_member_id: String::new(),
            smart_playlists: None,
            remote_enabled: false,
            remote_token: String::new(),
            remote_guest_token: String::new(),
            local_folders: vec![],
            mini_left: None,
            mini_top: None,
            active_service: "yandex".into(),
            account_names: BTreeMap::new(),
            spotify_engine: "auto".into(),
            soloist_path: String::new(),
            extra: Map::new(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let mut s: Settings = load_json(&data_dir().join("settings.json")).unwrap_or_default();
        s.sanitize();
        s
    }
    pub fn save(&self) {
        let r = serde_json::to_vec_pretty(self).map_err(std::io::Error::other);
        if let Err(e) = r.and_then(|d| write_atomic(&data_dir().join("settings.json"), &d)) {
            warn(format!("settings.json не сохранён: {e}"));
        }
    }
    pub fn sanitize(&mut self) {
        self.volume = if self.volume.is_finite() { self.volume.clamp(0.0, 1.0) } else { 0.7 };
        self.repeat = self.repeat.min(2);
        self.quality = self.quality.min(2);
        self.prefetch_count = self.prefetch_count.min(3);
        self.crossfade_seconds = self.crossfade_seconds.clamp(-1, 12);
        self.cache_limit_mb = self.cache_limit_mb.max(256);
        self.dj_bars = match self.dj_bars {
            0..=4 => 4,
            5..=8 => 8,
            9..=16 => 16,
            _ => 32,
        };
        self.dj_look_ahead = self.dj_look_ahead.clamp(2, 12);
        self.eq_gains.resize(10, 0.0);
        for g in &mut self.eq_gains {
            *g = if g.is_finite() { g.clamp(-12.0, 12.0) } else { 0.0 };
        }
        self.fx_speed = if self.fx_speed.is_finite() { self.fx_speed.clamp(0.6, 1.5) } else { 1.0 };
        self.fx_reverb = if self.fx_reverb.is_finite() { self.fx_reverb.clamp(0.0, 1.0) } else { 0.0 };
    }
    /// Меняет одно поле по имени (страница настроек). Ошибка — нет такого поля или не тот тип.
    pub fn patch(&mut self, key: &str, value: Value) -> Result<(), String> {
        let mut all = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        let map = all.as_object_mut().ok_or("settings")?;
        if !map.contains_key(key) {
            return Err(format!("нет настройки {key}"));
        }
        map.insert(key.to_string(), value);
        let mut fresh: Settings = serde_json::from_value(all).map_err(|e| format!("{key}: {e}"))?;
        fresh.sanitize();
        *self = fresh;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dotnet_settings_survive_roundtrip() {
        let json = r#"{"Volume":0.4,"WindowWidth":1200,"Repeat":2,"Quality":2,"EqGains":[1,2],"Hotkeys":{"Like":"Ctrl+Alt+K"},"DjBars":16,"SmartPlaylists":null}"#;
        let mut s: Settings = serde_json::from_str(json).unwrap();
        s.sanitize();
        assert_eq!((s.volume, s.repeat, s.quality, s.dj_bars, s.eq_gains.len()), (0.4, 2, 2, 16, 10));
        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(back["WindowWidth"], 1200);
        assert_eq!(back["Hotkeys"]["Like"], "Ctrl+Alt+K");
    }
    #[test]
    fn patch_checks_name_and_type() {
        let mut s = Settings::default();
        s.patch("DjBars", 16.into()).unwrap();
        assert_eq!(s.dj_bars, 16);
        assert!(s.patch("Nope", 1.into()).is_err());
        assert!(s.patch("DjMode", "да".into()).is_err());
        assert!(!s.dj_auto);
        s.patch("DjAuto", true.into()).unwrap();
        assert!(s.dj_auto);
        assert_eq!(s.dj_bars, 16);
        let back:Settings=serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert!(back.dj_auto);
        assert_eq!(back.dj_bars,16);
        assert!(!serde_json::from_str::<Settings>("{}").unwrap().dj_auto);
        assert!(s.patch("DjAuto","yes".into()).is_err());
    }
}
