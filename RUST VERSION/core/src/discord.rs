//! «Слушает …» в профиле Discord через локальный RPC. Нужен Application ID своего приложения «Undertone».
use crate::models::{Origin, Track};
use crate::util::*;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

pub struct Discord {
    tx: watch::Sender<Option<Value>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Discord {
    fn drop(&mut self) {
        self.task.abort(); // канал закроется, и Discord сам уберёт статус
    }
}
impl Discord {
    pub fn start(app_id: &str) -> Discord {
        let (tx, rx) = watch::channel(None);
        Discord { tx, task: tokio::spawn(run(app_id.trim().to_string(), rx)) }
    }
    pub fn set(&self, track: Option<&Track>, playing: bool, pos: f64, dur: f64) {
        self.tx.send_replace(track.filter(|_| playing).map(|t| activity(t, unix_ms(), pos, dur)));
    }
}
fn cut(s: &str) -> String {
    match s.chars().count() {
        0 | 1 => format!("{s}  "),
        n if n > 120 => s.chars().take(117).chain(['…']).collect(),
        _ => s.into(),
    }
}
fn activity(t: &Track, now: i64, pos: f64, dur: f64) -> Value {
    let start = now - (pos * 1000.0) as i64;
    let mut a = json!({
        "type": 2,
        "details": cut(&t.full_title()),
        "state": cut(&t.artists_text()),
        "timestamps": {"start": start, "end": start + (dur * 1000.0) as i64},
        "assets": {
            "large_image": t.cover(400).filter(|c| c.starts_with("http")).unwrap_or_else(|| "undertone".into()),
            "large_text": cut(if t.album.is_empty() { &t.title } else { &t.album }),
        }
    });
    if let Some(url) = t.web_url() {
        let label = match t.origin() {
            Origin::SoundCloud => "Слушать в SoundCloud",
            Origin::Spotify => "Слушать в Spotify",
            _ => "Слушать в Яндекс Музыке",
        };
        a["buttons"] = json!([{"label": label, "url": url}]);
    }
    a
}
async fn write<W: AsyncWrite + Unpin>(w: &mut W, op: u32, v: &Value) -> std::io::Result<()> {
    let b = v.to_string().into_bytes();
    let mut f = op.to_le_bytes().to_vec();
    f.extend((b.len() as u32).to_le_bytes());
    f.extend(b);
    w.write_all(&f).await?;
    w.flush().await
}
async fn read<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<u32> {
    let op = r.read_u32_le().await?;
    let len = r.read_u32_le().await?;
    if len > 1 << 20 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    r.read_exact(&mut vec![0; len as usize]).await?;
    if op == 2 {
        return Err(std::io::Error::other("Discord закрыл подключение (проверь Application ID)"));
    }
    Ok(op)
}
#[cfg(windows)]
async fn dial() -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    (0..10).find_map(|i| tokio::net::windows::named_pipe::ClientOptions::new().open(format!(r"\\.\pipe\discord-ipc-{i}")).ok())
}
#[cfg(unix)]
async fn dial() -> Option<tokio::net::UnixStream> {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    for i in 0..10 {
        if let Ok(s) = tokio::net::UnixStream::connect(format!("{dir}/discord-ipc-{i}")).await {
            return Some(s);
        }
    }
    None
}
async fn run(id: String, mut rx: watch::Receiver<Option<Value>>) {
    loop {
        if let Some(s) = dial().await {
            if let Err(e) = session(s, &id, &mut rx).await {
                warn(format!("Discord: связь потеряна: {e}"));
            }
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}
async fn session<S: AsyncRead + AsyncWrite>(s: S, id: &str, rx: &mut watch::Receiver<Option<Value>>) -> std::io::Result<()> {
    let (mut r, mut w) = tokio::io::split(s);
    write(&mut w, 0, &json!({"v": 1, "client_id": id})).await?;
    read(&mut r).await?;
    info("Discord: подключено");
    rx.mark_changed();
    // ответы нужно вычитывать, иначе канал переполнится
    let reader = async {
        loop {
            if let Err(e) = read(&mut r).await {
                return Err::<(), _>(e);
            }
        }
    };
    let writer = async {
        while rx.changed().await.is_ok() {
            let a = rx.borrow_and_update().clone();
            let mut args = json!({"pid": std::process::id()});
            if let Some(a) = a {
                args["activity"] = a;
            }
            write(&mut w, 1, &json!({"cmd": "SET_ACTIVITY", "args": args, "nonce": format!("{:x}", rand::random::<u64>())})).await?;
            // чаще раза в четыре секунды Discord не принимает
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
        Ok(())
    };
    tokio::select! { r = reader => r, r = writer => r }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn sends_activity_frames() {
        let (a, mut b) = tokio::io::duplex(1 << 16);
        let (tx, mut rx) = watch::channel(None);
        let t = Track { id: "1".into(), title: "Я".into(), ..Default::default() };
        tx.send_replace(Some(activity(&t, 100_000, 10.0, 60.0)));
        tokio::spawn(async move { session(a, "42", &mut rx).await });
        let mut frame = async || {
            let op = b.read_u32_le().await.unwrap();
            let n = b.read_u32_le().await.unwrap();
            let mut v = vec![0; n as usize];
            b.read_exact(&mut v).await.unwrap();
            if op == 0 {
                write(&mut b, 1, &json!({})).await.unwrap();
            }
            serde_json::from_slice::<Value>(&v).unwrap()
        };
        assert_eq!(frame().await["client_id"], "42");
        let v = frame().await;
        assert_eq!(v["args"]["activity"]["details"], "Я  ");
        assert_eq!(v["args"]["activity"]["timestamps"]["end"], 150_000);
    }
}
