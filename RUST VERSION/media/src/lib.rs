//! Мост к Kotlin: показать, что играет, и получать нажатия из шторки, с наушников и кнопку «Назад».
#![cfg(target_os = "android")]
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{Manager, Runtime};

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Now {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: String,
    pub playing: bool,
    pub liked: bool,
    pub position: f64,
    pub duration: f64,
    pub empty: bool,
}
pub struct Media<R: Runtime>(PluginHandle<R>);
impl<R: Runtime> Media<R> {
    pub fn update(&self, n: Now) {
        let _ = self.0.run_mobile_plugin::<()>("update", n);
    }
    pub fn install(&self, path: &str) -> Result<(), String> {
        self.0.run_mobile_plugin::<()>("install", serde_json::json!({ "path": path })).map_err(|e| e.to_string())
    }
    pub fn background(&self) {
        let _ = self.0.run_mobile_plugin::<()>("background", ());
    }
}
#[derive(Serialize)]
struct Handler {
    handler: Channel,
}
/// on(действие, число): play, pause, next, prev, like, seek (секунды), stop, back.
pub fn init<R: Runtime>(on: impl Fn(&str, f64) + Send + Sync + Clone + 'static) -> TauriPlugin<R> {
    Builder::new("undertone-media")
        .setup(move |app, api| {
            let h = api.register_android_plugin("app.undertone.media", "MediaPlugin")?;
            let on = on.clone();
            let handler = Channel::new(move |b| {
                if let InvokeResponseBody::Json(s) = b {
                    if let Ok(v) = serde_json::from_str::<Value>(&s) {
                        on(v["action"].as_str().unwrap_or(""), v["value"].as_f64().unwrap_or(0.0));
                    }
                }
                Ok(())
            });
            h.run_mobile_plugin::<()>("listen", Handler { handler })?;
            app.manage(Media(h));
            Ok(())
        })
        .build()
}
