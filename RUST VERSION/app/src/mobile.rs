//! Android: одно окно, плеер в шторке, своя папка данных.
use crate::{core, send};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, Wry};
use undertone_core::app::{App, Launch, NowPlaying};
use undertone_core::settings::Settings;
use undertone_core::util::warn;
use undertone_media::{Media, Now};

static HANDLE: Mutex<Option<AppHandle>> = Mutex::new(None);

pub fn prepare() -> Option<Launch> {
    Some(Launch::default())
}
pub fn fatal(e: &str) {
    warn(format!("Не запустился: {e}"));
}
pub fn plugins(b: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    b.plugin(undertone_media::init(|action, v| {
        let playing = core().is_some_and(|a| a.state_view()["playing"] == true);
        match action {
            "play" if !playing => send("toggle", json!({})),
            "pause" if playing => send("toggle", json!({})),
            "next" => send("next", json!({})),
            "prev" => send("prev", json!({})),
            "like" => send("like", json!({})),
            "seek" => send("seek", json!({"t": v})),
            "back" => {
                if let Some(h) = &*HANDLE.lock() {
                    let _ = h.emit("ut", json!({"event": "navigate", "data": "back"}));
                }
            }
            _ => {}
        }
    }))
}
pub fn before_core(h: &AppHandle) -> Result<(), Box<dyn Error>> {
    undertone_core::util::set_data_dir(h.path().app_data_dir()?);
    *HANDLE.lock() = Some(h.clone());
    Ok(())
}
pub fn start(h: &AppHandle, _app: &Arc<App>) -> Result<(), Box<dyn Error>> {
    WebviewWindowBuilder::new(h, "main", WebviewUrl::App("index.html".into())).use_https_scheme(true).build()?;
    Ok(())
}
pub fn keep_running(_h: &AppHandle) -> bool {
    false
}
pub fn spotify_window(_h: &AppHandle, _open: bool) -> bool {
    false
}
pub fn restart(_h: &AppHandle, _args: Vec<String>) {}
pub fn install_apk(h: &AppHandle, file: &std::path::Path) -> Result<(), String> {
    h.state::<Media<Wry>>().install(&file.to_string_lossy())
}
pub fn setting_changed(_h: &AppHandle, _key: &str, _s: &Settings) {}
pub fn now_playing(h: &AppHandle, np: &NowPlaying) {
    static LAST: Mutex<Option<NowPlaying>> = Mutex::new(None);
    {
        let mut l = LAST.lock();
        // шторка сама считает время — тревожим её, только когда что-то правда поменялось
        if l.as_ref().is_some_and(|o| o.track == np.track && o.playing == np.playing && o.liked == np.liked && (o.position - np.position).abs() < 0.01) {
            return;
        }
        *l = Some(np.clone());
    }
    let Some(m) = h.try_state::<Media<Wry>>() else { return };
    let t = np.track.clone().unwrap_or_default();
    let cover = undertone_core::local::cover_file(&t.id).map(|p| p.to_string_lossy().into_owned()).or_else(|| t.cover(400)).unwrap_or_default();
    let n = Now {
        title: t.full_title(),
        artist: if np.track.is_some() { t.artists_text() } else { String::new() },
        album: t.album,
        cover,
        playing: np.playing,
        liked: np.liked,
        position: np.position,
        duration: np.duration,
        empty: np.track.is_none(),
    };
    let h = h.clone();
    drop(m);
    // вызов в Kotlin ждёт ответа — не держим поток ядра
    tauri::async_runtime::spawn_blocking(move || h.state::<Media<Wry>>().update(n));
}
pub async fn shell(h: &AppHandle, what: &str, _arg: Value) -> Result<Value, String> {
    match what {
        "minimize" => {
            let h = h.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || h.state::<Media<Wry>>().background()).await;
            Ok(Value::Null)
        }
        "ready" => Ok(Value::Null),
        _ => Ok(Value::Null),
    }
}
