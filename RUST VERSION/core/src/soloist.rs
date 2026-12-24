//! Официальный плеер Spotify без окна (Soloist): играет сам, а мы управляем им по WebSocket.
//! Программу и ключ человек берёт на сайте Spotify: раздавать их вместе с приложением нельзя.
use crate::util::*;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub const DOWNLOAD_PAGE: &str = "https://developer.spotify.com/personal/documentation/soloist/reference/downloads-and-updates";
pub const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";

#[derive(Clone, Debug, PartialEq)]
pub enum SoloistEvent {
    /// Вошёл ли в аккаунт (нет — выбери устройство «Undertone» в приложении Spotify).
    Auth(bool),
    /// uri, играет, позиция, длительность (секунды).
    State { uri: Option<String>, playing: bool, position: f64, duration: f64 },
    Ended,
    Error(String),
    Closed(String),
}
#[derive(Default)]
struct Shared {
    uri: Option<String>,
    playing: bool,
    pos: f64,
    dur: f64,
    logged_in: bool,
}
pub struct Soloist {
    tx: mpsc::UnboundedSender<Value>,
    st: Arc<Mutex<Shared>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Soloist {
    fn drop(&mut self) {
        self.task.abort(); // kill_on_drop завершит и сам плеер
    }
}

/// Где лежит soloist: путь из настроек, папка данных, папка приложения.
pub fn find(configured: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { "soloist.exe" } else { "soloist" };
    let given = PathBuf::from(configured);
    let near = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    [Some(given.clone()), Some(given.join(name)), Some(data_dir().join("soloist").join(name)), near.map(|d| d.join(name))].into_iter().flatten().find(|p| p.is_file())
}

impl Soloist {
    pub async fn start(exe: &Path, key: &str, on: impl Fn(SoloistEvent) + Send + Sync + 'static) -> Result<Soloist, String> {
        let dir = data_dir().join("soloist-data");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for f in ["ws.addr", "ws.port"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        let mut cmd = tokio::process::Command::new(exe);
        cmd.args(["-n", "Undertone", "-w", "127.0.0.1:0", "-k", key]).arg("-D").arg(&dir).arg("-C").arg(data_dir().join("soloist-cache"));
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // без чёрного окна консоли
        let mut child = cmd.spawn().map_err(|e| format!("Soloist не запустился: {e}"))?;
        let mut addr = None;
        for _ in 0..100 {
            if let Ok(Some(s)) = child.try_wait() {
                return Err(exit_text(s.code()));
            }
            if let Ok(p) = std::fs::read_to_string(dir.join("ws.port")) {
                if let Ok(port) = p.trim().parse::<u16>() {
                    let host = std::fs::read_to_string(dir.join("ws.addr")).unwrap_or_default();
                    let host = host.trim().split(':').next().filter(|h| !h.is_empty() && *h != "0.0.0.0").unwrap_or("127.0.0.1").to_string();
                    addr = Some(format!("ws://{host}:{port}"));
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let url = addr.ok_or("Soloist не открыл порт управления")?;
        Self::connect(&url, Some(child), on).await
    }

    async fn connect(url: &str, child: Option<tokio::process::Child>, on: impl Fn(SoloistEvent) + Send + Sync + 'static) -> Result<Soloist, String> {
        let (ws, _) = tokio_tungstenite::connect_async(url).await.map_err(|e| format!("Soloist не отвечает: {e}"))?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let st = Arc::new(Mutex::new(Shared::default()));
        let st2 = st.clone();
        let task = tokio::spawn(async move {
            let (mut w, mut r) = ws.split();
            let mut child = child;
            for c in ["get_auth_state", "get_state"] {
                let _ = w.send(Message::text(json!({"type": "command", "command": c}).to_string())).await;
            }
            loop {
                tokio::select! {
                    m = r.next() => match m {
                        Some(Ok(Message::Text(t))) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                                let ev = handle(&mut st2.lock(), &v);
                                ev.into_iter().for_each(&on);
                            }
                        }
                        Some(Ok(_)) => {}
                        _ => break,
                    },
                    c = rx.recv() => match c {
                        Some(v) => if w.send(Message::text(v.to_string())).await.is_err() { break },
                        None => return,
                    },
                }
            }
            let code = match &mut child {
                Some(c) => tokio::time::timeout(Duration::from_secs(2), c.wait()).await.ok().and_then(|r| r.ok()).and_then(|s| s.code()),
                None => None,
            };
            on(SoloistEvent::Closed(exit_text(code)));
        });
        Ok(Soloist { tx, st, task })
    }
    fn cmd(&self, name: &str, mut extra: Value) {
        extra["type"] = "command".into();
        extra["command"] = name.into();
        let _ = self.tx.send(extra);
    }
    pub fn logged_in(&self) -> bool {
        self.st.lock().logged_in
    }
    pub fn play(&self, uri: &str, at: f64) {
        self.cmd("activate", json!({}));
        self.cmd("play", json!({"uri": uri}));
        if at > 1.0 {
            self.seek(at);
        }
    }
    pub fn resume(&self) {
        self.cmd("play", json!({}));
    }
    pub fn pause(&self) {
        self.cmd("pause", json!({}));
    }
    pub fn seek(&self, secs: f64) {
        self.cmd("seek", json!({"position_ms": (secs.max(0.0) * 1000.0) as i64}));
    }
    pub fn volume(&self, v: f64) {
        self.cmd("set_volume", json!({"volume": (v.clamp(0.0, 1.0) * 100.0).round() as i64}));
    }
}
fn exit_text(code: Option<i32>) -> String {
    match code {
        Some(10) => "Эта сборка Soloist устарела (живут 90 дней) — скачай свежую на сайте Spotify".into(),
        Some(c) => format!("Soloist закрылся (код {c})"),
        None => "Soloist закрылся".into(),
    }
}
fn handle(s: &mut Shared, v: &Value) -> Vec<SoloistEvent> {
    let name = v["event"].as_str().or(v["type"].as_str()).unwrap_or("");
    let d = if v["data"].is_object() { &v["data"] } else { v };
    let pos = |p: &Value| p["position_ms"].as_f64().map(|x| x / 1000.0);
    let item = |s: &mut Shared, i: &Value| {
        if let Some(u) = i["uri"].as_str() {
            s.uri = Some(u.into());
        }
        if let Some(d) = i["duration_ms"].as_f64() {
            s.dur = d / 1000.0;
        }
    };
    let was = (s.uri.clone(), s.playing);
    match name {
        "auth_state" => {
            s.logged_in = jbool(d, "logged_in");
            return vec![SoloistEvent::Auth(s.logged_in)];
        }
        "error" => return vec![SoloistEvent::Error(jstr(d, "message"))],
        "playback_state" => {
            item(s, &d["item"]);
            s.pos = pos(&d["position"]).unwrap_or(s.pos);
            s.playing = matches!(d["status"].as_str(), Some("playing" | "buffering"));
        }
        "track_changed" => {
            item(s, &d["item"]);
            s.pos = 0.0;
        }
        "playback_changed" => s.playing = matches!(d["status"].as_str(), Some("playing" | "buffering")),
        "position_sync" => s.pos = pos(&d["position"]).or_else(|| pos(d)).unwrap_or(s.pos),
        _ => return vec![],
    }
    let status = d["status"].as_str().unwrap_or("");
    // включаем по одному треку: он кончился — плеер замолчал или перешёл к чужой автоподборке
    if was.1 && (status == "idle" || (name == "track_changed" && was.0.is_some() && was.0 != s.uri && s.dur > 0.0 && s.pos == 0.0)) {
        s.playing = false;
        return vec![SoloistEvent::Ended];
    }
    vec![SoloistEvent::State { uri: s.uri.clone(), playing: s.playing, position: s.pos, duration: s.dur }]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn events() {
        let mut s = Shared::default();
        assert_eq!(handle(&mut s, &json!({"type": "event", "event": "auth_state", "logged_in": true})), [SoloistEvent::Auth(true)]);
        let e = handle(&mut s, &json!({"event": "playback_state", "status": "playing", "item": {"uri": "spotify:track:1", "duration_ms": 60000}, "position": {"position_ms": 1500}}));
        assert_eq!(e, [SoloistEvent::State { uri: Some("spotify:track:1".into()), playing: true, position: 1.5, duration: 60.0 }]);
        assert_eq!(handle(&mut s, &json!({"event": "playback_changed", "status": "idle"})), [SoloistEvent::Ended]);
        assert!(handle(&mut s, &json!({"event": "queue_changed"})).is_empty());
    }
    #[tokio::test]
    async fn talks_over_websocket() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(l.accept().await.unwrap().0).await.unwrap();
            let mut got = vec![];
            while got.len() < 5 {
                if let Some(Ok(Message::Text(t))) = ws.next().await {
                    got.push(serde_json::from_str::<Value>(&t).unwrap());
                }
            }
            got
        });
        let s = Soloist::connect(&format!("ws://127.0.0.1:{port}"), None, |_| {}).await.unwrap();
        s.play("spotify:track:1", 30.0);
        let got = srv.await.unwrap();
        assert_eq!((&got[3]["uri"], &got[4]["position_ms"]), (&json!("spotify:track:1"), &json!(30000)));
    }
}
