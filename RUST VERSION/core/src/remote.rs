//! Пульт с телефона: крошечный HTTP-сервер в домашней сети. Доступ — по секретному токену из QR:
//! у хозяина полный, у гостя — только поиск и «предложить трек».
use crate::api::auth::split_target;
use crate::util::*;
use futures_util::future::BoxFuture;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub body: String,
    pub owner: bool,
}
pub struct Response {
    pub status: u16,
    pub kind: &'static str,
    pub body: Vec<u8>,
}
impl Response {
    pub fn json(v: serde_json::Value) -> Self {
        Response { status: 200, kind: "application/json; charset=utf-8", body: v.to_string().into_bytes() }
    }
    pub fn text(status: u16, s: impl Into<String>) -> Self {
        Response { status, kind: "text/plain; charset=utf-8", body: s.into().into_bytes() }
    }
    pub fn page() -> Self {
        Response { status: 200, kind: "text/html; charset=utf-8", body: include_bytes!("../assets/remote.html").to_vec() }
    }
}
pub type Handler = Arc<dyn Fn(Request) -> BoxFuture<'static, Response> + Send + Sync>;

pub struct Remote {
    pub port: u16,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Remote {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Remote {
    /// Первый свободный порт с 8686. Windows при первом запуске спросит про брандмауэр.
    pub async fn start(owner: String, guest: String, handler: Handler) -> Result<Remote, String> {
        for port in 8686..8696 {
            let Ok(l) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await else { continue };
            info(format!("Пульт: слушаю порт {port}"));
            let tokens = Arc::new((owner, guest));
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut s, _)) = l.accept().await else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    };
                    let (tokens, handler) = (tokens.clone(), handler.clone());
                    tokio::spawn(async move {
                        let work = async {
                            let r = match read_request(&mut s).await {
                                None => Response::text(400, "bad request"),
                                Some((method, target, body)) => {
                                    let (path, query) = split_target(&target);
                                    let t = query.get("t").cloned().unwrap_or_default();
                                    let owner = same(&t, &tokens.0);
                                    if owner || same(&t, &tokens.1) {
                                        handler(Request { method, path, query, body, owner }).await
                                    } else {
                                        Response::text(403, "Нужна ссылка из Undertone (QR в настройках)")
                                    }
                                }
                            };
                            let head = format!(
                                "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                                r.status,
                                r.kind,
                                r.body.len()
                            );
                            s.write_all(head.as_bytes()).await?;
                            s.write_all(&r.body).await?;
                            s.shutdown().await
                        };
                        let _ = tokio::time::timeout(Duration::from_secs(30), work).await;
                    });
                }
            });
            return Ok(Remote { port, task });
        }
        Err("Не нашлось свободного порта для пульта (8686–8695)".into())
    }
}
/// За одинаковое время, чтобы токен нельзя было подобрать по задержке ответа.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && !b.is_empty() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}
async fn read_request<R: AsyncRead + Unpin>(s: &mut R) -> Option<(String, String, String)> {
    let mut buf = Vec::with_capacity(2048);
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 16 << 10 || s.read_buf(&mut buf).await.ok()? == 0 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target) = (first.next()?.to_uppercase(), first.next()?.to_string());
    let len: usize = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0);
    if len > 64 << 10 {
        return None;
    }
    while buf.len() < end + 4 + len {
        if s.read_buf(&mut buf).await.ok()? == 0 {
            return None;
        }
    }
    Some((method, target, String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).into_owned()))
}

pub fn new_token() -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 12]>())
}

/// Адрес компьютера в домашней сети, без VPN-адаптеров.
pub fn lan_address() -> Option<String> {
    let skip = ["vpn", "tap", "wintun", "wireguard", "virtual", "hyper-v", "vethernet", "wsl", "vmware", "vbox", "tunnel", "docker", "tun", "br-", "wg"];
    // куда система отправила бы обычный пакет — у этого адаптера и есть выход в сеть
    let routed = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("192.168.255.254:9").and_then(|_| s.local_addr())).ok().map(|a| a.ip());
    let mut v: Vec<(i32, Ipv4Addr)> = if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .filter(|i| !i.is_loopback() && !skip.iter().any(|s| i.name.to_lowercase().contains(s)))
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(((routed != Some(IpAddr::V4(ip))) as i32 * 10 + (ip.octets()[0] != 192) as i32, ip)),
            _ => None,
        })
        .collect();
    v.sort();
    v.first().map(|x| x.1.to_string())
}

/// QR-код одним путём SVG: рисуется чётко в любом размере.
pub fn qr_svg(text: &str) -> String {
    let Ok(q) = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium) else { return String::new() };
    let n = q.size();
    let mut d = String::new();
    for y in 0..n {
        for x in 0..n {
            if q.get_module(x, y) {
                d.push_str(&format!("M{} {}h1v1h-1z", x + 2, y + 2));
            }
        }
    }
    let s = n + 4;
    format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {s} {s}" shape-rendering="crispEdges"><rect width="{s}" height="{s}" rx="2" fill="#fff"/><path d="{d}" fill="#0D0E12"/></svg>"##)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn tokens_decide_access() {
        let h: Handler = Arc::new(|r| Box::pin(async move { Response::text(200, format!("{} {} {}", r.owner, r.path, r.body)) }));
        let srv = Remote::start("own".into(), "gst".into(), h).await.unwrap();
        let ask = |q: &'static str| {
            let port = srv.port;
            async move {
                let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                s.write_all(format!("POST /a?t={q} HTTP/1.1\r\ncontent-length: 2\r\n\r\nhi").as_bytes()).await.unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).await.unwrap();
                out
            }
        };
        assert!(ask("own").await.ends_with("true /a hi"));
        assert!(ask("gst").await.ends_with("false /a hi"));
        assert!(ask("bad").await.starts_with("HTTP/1.1 403"));
        assert!(ask("").await.starts_with("HTTP/1.1 403"));
    }
    #[test]
    fn qr() {
        assert!(qr_svg("http://192.168.1.5:8686/?t=abc").contains("<path"));
    }
}
