//! Интерфейс в обычном браузере поверх настоящего ядра: cargo run --features dev-server --bin undertone-dev
//! Переменные: PORT (по умолчанию 8080), UNDERTONE_DATA, UNDERTONE_MOCK, UNDERTONE_PLATFORM.
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::broadcast;
use undertone_core::app::{App, Host, Launch};

struct Dev(broadcast::Sender<String>);
impl Host for Dev {
    fn emit(&self, event: &str, data: Value) {
        let _ = self.0.send(json!({"event": event, "data": data}).to_string());
    }
    fn open_url(&self, url: &str) {
        self.emit("open-url", json!(url));
        println!("открыть: {url}");
    }
    fn platform(&self) -> &'static str {
        if std::env::var("UNDERTONE_PLATFORM").is_ok_and(|p| p == "android") { "android" } else { "windows" }
    }
}

#[tokio::main]
async fn main() {
    if std::env::var_os("UNDERTONE_BROKER").is_some() {
        let port = undertone_core::mqtt::test_broker().await;
        println!("mqtt {port}");
        return std::future::pending().await;
    }
    let (tx, _) = broadcast::channel(256);
    let app = App::new(Arc::new(Dev(tx.clone())), Launch::default());
    app.start_in_background();
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8080);
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("порт занят");
    println!("http://127.0.0.1:{port}");
    loop {
        tokio::select! {
            c = l.accept() => if let Ok((s, _)) = c {
                tokio::spawn(serve(s, app.clone(), tx.clone()));
            },
            _ = tokio::signal::ctrl_c() => { app.close(); return; }
        }
    }
}

async fn serve(mut s: tokio::net::TcpStream, app: Arc<App>, tx: broadcast::Sender<String>) -> Option<()> {
    let mut buf = vec![];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if s.read_buf(&mut buf).await.ok()? == 0 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
    let line = String::from_utf8_lossy(&buf[..end]).lines().next()?.to_string();
    let target = line.split(' ').nth(1)?.to_string();
    let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    while buf.len() < end + 4 + len {
        s.read_buf(&mut buf).await.ok()?;
    }
    let body = &buf[end + 4..];
    let (path, query) = undertone_core::api::auth::split_target(&target);
    let (kind, data): (&str, Vec<u8>) = match path.as_str() {
        "/events" => {
            let mut rx = tx.subscribe();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\r\n:\n\n").await.ok()?;
            loop {
                match rx.recv().await {
                    Ok(m) => s.write_all(format!("data: {m}\n\n").as_bytes()).await.ok()?,
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return None,
                }
            }
        }
        "/viz" => {
            let n = |k: &str| query.get(k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            ("application/octet-stream", app.viz(n("mode") as u8, n("n")))
        }
        p if p.starts_with("/call/") => {
            let r = app.call(&p[6..], serde_json::from_slice(body).unwrap_or(json!({}))).await;
            let v = match r {
                Ok(v) => json!({"ok": v}),
                Err(e) => json!({"error": e}),
            };
            ("application/json", v.to_string().into_bytes())
        }
        p if p.starts_with("/local-cover/") => ("image/jpeg", undertone_core::local::cover_file(&p[13..]).and_then(|f| std::fs::read(f).ok()).unwrap_or_default()),
        p => {
            let root = std::env::var("UNDERTONE_UI").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("ui"));
            let rel = if p == "/" { "index.html" } else { &p[1..] };
            let f = root.join(rel);
            let data = if rel.contains("..") { vec![] } else { std::fs::read(&f).unwrap_or_default() };
            let kind = match f.extension().and_then(|e| e.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("svg") => "image/svg+xml",
                Some("png") => "image/png",
                Some("woff2") => "font/woff2",
                _ => "application/octet-stream",
            };
            (kind, data)
        }
    };
    let status = if data.is_empty() && !path.starts_with("/call") { "404 Not Found" } else { "200 OK" };
    s.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", data.len()).as_bytes()).await.ok()?;
    s.write_all(&data).await.ok()?;
    s.shutdown().await.ok()
}
