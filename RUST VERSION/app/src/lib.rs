//! Тонкая оболочка на Tauri: окна, трей, клавиши, системный плеер. Вся логика — в undertone-core.
#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(target_os = "android")]
mod mobile;
#[cfg(windows)]
mod smtc;

use parking_lot::RwLock;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter, Manager, RunEvent};
use undertone_core::app::{App, Host, Launch, NowPlaying};
use undertone_core::settings::Settings;

#[cfg(not(target_os = "android"))]
use desktop as os;
#[cfg(target_os = "android")]
use mobile as os;

pub(crate) struct Shell {
    pub handle: AppHandle,
    pub now: RwLock<NowPlaying>,
}
impl Host for Shell {
    fn emit(&self, event: &str, data: Value) {
        let _ = self.handle.emit("ut", json!({"event": event, "data": data}));
    }
    fn open_url(&self, url: &str) {
        use tauri_plugin_opener::OpenerExt;
        if let Err(e) = self.handle.opener().open_url(url, None::<&str>) {
            undertone_core::util::warn(format!("Браузер не открылся: {e}"));
        }
    }
    fn spotify_window(&self, open: bool) -> bool {
        os::spotify_window(&self.handle, open)
    }
    fn restart(&self, args: Vec<String>) {
        os::restart(&self.handle, args)
    }
    fn platform(&self) -> &'static str {
        std::env::consts::OS
    }
    #[cfg(target_os = "android")]
    fn install_apk(&self, file: &std::path::Path) -> Result<(), String> {
        os::install_apk(&self.handle, file)
    }
    fn now_playing(&self, np: &NowPlaying) {
        *self.now.write() = np.clone();
        os::now_playing(&self.handle, np)
    }
    fn setting_changed(&self, key: &str, s: &Settings) {
        os::setting_changed(&self.handle, key, s)
    }
}

pub(crate) static APP: OnceLock<Arc<App>> = OnceLock::new();
pub(crate) fn core() -> Option<&'static Arc<App>> {
    APP.get()
}
/// Команда ядру из трея, клавиш и системного плеера.
pub(crate) fn send(method: &'static str, args: Value) {
    if let Some(a) = core().cloned() {
        tauri::async_runtime::spawn(async move {
            if let Err(e) = a.call(method, args).await {
                a.toast(e, 3.0);
            }
        });
    }
}

#[tauri::command]
async fn call(method: String, args: Value) -> Result<Value, String> {
    core().ok_or("ещё запускаюсь")?.call(&method, args).await
}
#[tauri::command]
async fn viz(mode: u8, n: usize) -> tauri::ipc::Response {
    tauri::ipc::Response::new(core().map(|a| a.viz(mode, n)).unwrap_or_default())
}
#[tauri::command]
async fn shell(app: AppHandle, window: tauri::WebviewWindow, what: String, arg: Value) -> Result<Value, String> {
    if matches!(what.as_str(),"dj_stems_choose"|"dj_stems_clear"){
        let trusted=window.label()=="main"&&window.url().ok().is_some_and(|u|matches!((u.scheme(),u.host_str()),("http"|"https",Some("tauri.localhost"))|("tauri",Some("localhost")))&&matches!(u.path(),"/"|"/index.html"));
        if !trusted{return Err("Подключать дорожки можно только из основного окна Undertone".into());}
    }
    os::shell(&app, &what, arg).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let Some(launch) = os::prepare() else { return };
    let app = os::plugins(tauri::Builder::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![call, viz, shell])
        // обложки своих файлов: cover://localhost/<id>
        .register_uri_scheme_protocol("cover", |_, req| {
            let id = req.uri().path().trim_start_matches('/').to_string();
            let body = undertone_core::local::cover_file(&id).and_then(|p| std::fs::read(p).ok());
            let status = if body.is_some() { 200 } else { 404 };
            tauri::http::Response::builder().status(status).header("Content-Type", "image/jpeg").header("Cache-Control", "max-age=3600").body(body.unwrap_or_default()).expect("ответ")
        })
        .setup(move |app| {
            let h = app.handle().clone();
            os::before_core(&h)?;
            let host = Arc::new(Shell { handle: h.clone(), now: Default::default() });
            let launch: Launch = launch.clone();
            let core = tauri::async_runtime::block_on(async move { App::new(host, launch) });
            let _ = APP.set(core.clone());
            os::start(&h, &core)?;
            core.start_in_background();
            Ok(())
        })
        .build(tauri::generate_context!());
    let app = match app {
        Ok(a) => a,
        Err(e) => return os::fatal(&e.to_string()),
    };
    app.run(|h, e| match e {
        // окна закрыты, но приложение живёт в трее
        RunEvent::ExitRequested { code: None, api, .. } if os::keep_running(h) => api.prevent_exit(),
        RunEvent::Exit => {
            if let Some(a) = core() {
                a.close();
            }
            let _ = h.webview_windows();
        }
        _ => {}
    });
}
