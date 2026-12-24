//! Минимальный клиент MQTT 3.1.1: подключиться с «последней волей», подписаться, публиковать QoS 0, пинговать.
use std::io::{Error, ErrorKind};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

type Io<T> = std::io::Result<T>;
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

const CONNECT: u8 = 0x10;
const CONNACK: u8 = 0x20;
pub const PUBLISH: u8 = 0x30;
const SUBSCRIBE: u8 = 0x82;
const PINGREQ: u8 = 0xC0;
const DISCONNECT: u8 = 0xE0;

fn bad(m: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, m.into())
}

/// host или host:port. UNDERTONE_MQTT_PLAIN=1 — без TLS (для проверки на своём компьютере).
pub async fn dial(addr: &str) -> Io<Box<dyn Stream>> {
    let (host, port) = addr.split_once(':').map(|(h, p)| (h, p.parse().unwrap_or(8883))).unwrap_or((addr, 8883));
    let tcp = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host, port))).await??;
    tcp.set_nodelay(true)?;
    if std::env::var_os("UNDERTONE_MQTT_PLAIN").is_some() {
        return Ok(Box::new(tcp));
    }
    let roots = tokio_rustls::rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    #[allow(deprecated)]
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let cfg = tokio_rustls::rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| bad(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls_pki_types::ServerName::try_from(host.to_string()).map_err(|e| bad(e.to_string()))?;
    let tls = tokio::time::timeout(Duration::from_secs(10), tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp)).await??;
    Ok(Box::new(tls))
}

pub struct Will<'a> {
    pub topic: &'a str,
    pub payload: &'a [u8],
}

fn string(b: &mut Vec<u8>, s: &[u8]) {
    b.extend((s.len() as u16).to_be_bytes());
    b.extend(s);
}
pub fn encode(header: u8, body: &[u8]) -> Vec<u8> {
    let mut p = vec![header];
    let mut n = body.len();
    loop {
        let d = (n % 128) as u8;
        n /= 128;
        p.push(if n > 0 { d | 0x80 } else { d });
        if n == 0 {
            break;
        }
    }
    p.extend(body);
    p
}
fn encode_connect(client: &str, keep_alive: u16, will: &Will) -> Vec<u8> {
    let mut b = vec![];
    string(&mut b, b"MQTT");
    // версия 3.1.1; чистая сессия + воля + retain у воли
    b.extend([4, 0x02 | 0x04 | 0x20]);
    b.extend(keep_alive.to_be_bytes());
    string(&mut b, client.as_bytes());
    string(&mut b, will.topic.as_bytes());
    string(&mut b, will.payload);
    encode(CONNECT, &b)
}
pub fn encode_publish(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut b = vec![];
    string(&mut b, topic.as_bytes());
    b.extend(payload);
    encode(PUBLISH | retain as u8, &b)
}
pub fn decode_publish(header: u8, body: &[u8]) -> Option<(String, &[u8])> {
    let len = u16::from_be_bytes([*body.first()?, *body.get(1)?]) as usize;
    let topic = String::from_utf8_lossy(body.get(2..2 + len)?).into_owned();
    let skip = if (header >> 1) & 3 > 0 { 2 } else { 0 };
    Some((topic, body.get(2 + len + skip..)?))
}
pub async fn read_packet<R: AsyncRead + Unpin>(r: &mut R) -> Io<(u8, Vec<u8>)> {
    let kind = r.read_u8().await?;
    let (mut len, mut shift) = (0usize, 0);
    loop {
        if shift > 21 {
            return Err(bad("MQTT: неверная длина пакета"));
        }
        let b = r.read_u8().await?;
        len |= ((b & 0x7F) as usize) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    if len > 1 << 20 {
        return Err(bad("MQTT: слишком большой пакет"));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    Ok((kind, body))
}

/// Подключается и подписывается. Дальше сообщения читают read_packet'ом, а пишут готовыми пакетами.
pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, client: &str, keep_alive: u16, will: Will<'_>, filter: &str) -> Io<()> {
    s.write_all(&encode_connect(client, keep_alive, &will)).await?;
    s.flush().await?;
    let (kind, body) = tokio::time::timeout(Duration::from_secs(10), read_packet(s)).await??;
    if kind & 0xF0 != CONNACK || body.len() < 2 {
        return Err(bad("MQTT: брокер не ответил на подключение"));
    }
    if body[1] != 0 {
        return Err(bad(format!("MQTT: брокер отказал в подключении (код {})", body[1])));
    }
    let mut b = vec![0, 1];
    string(&mut b, filter.as_bytes());
    b.push(0);
    s.write_all(&encode(SUBSCRIBE, &b)).await?;
    s.flush().await
}
pub fn ping() -> Vec<u8> {
    encode(PINGREQ, &[])
}
pub fn disconnect() -> Vec<u8> {
    encode(DISCONNECT, &[])
}

/// Крошечный брокер: для тестов и чтобы проверить «Слушать вместе» на одном компьютере.
#[cfg(any(test, feature = "dev-server"))]
pub async fn test_broker() -> u16 {
    use parking_lot::Mutex;
    use std::collections::HashMap;
    use tokio::sync::mpsc;
    type Peers = Arc<Mutex<(Vec<mpsc::UnboundedSender<Vec<u8>>>, HashMap<String, Vec<u8>>)>>;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("порт");
    let port = l.local_addr().expect("адрес").port();
    let peers: Peers = Default::default();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let peers = peers.clone();
            tokio::spawn(async move {
                let (mut r, mut w) = s.into_split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                tokio::spawn(async move {
                    while let Some(p) = rx.recv().await {
                        if w.write_all(&p).await.is_err() {
                            return;
                        }
                    }
                });
                while let Ok((k, body)) = read_packet(&mut r).await {
                    match k & 0xF0 {
                        CONNECT => drop(tx.send(encode(CONNACK, &[0, 0]))),
                        0x80 => {
                            let _ = tx.send(encode(0x90, &[body[0], body[1], 0]));
                            let mut p = peers.lock();
                            p.1.values().for_each(|m| drop(tx.send(m.clone())));
                            p.0.push(tx.clone());
                        }
                        PUBLISH => {
                            let packet = encode(k, &body);
                            let mut p = peers.lock();
                            if k & 1 == 1 {
                                if let Some((t, _)) = decode_publish(k, &body) {
                                    p.1.insert(t, packet.clone());
                                }
                            }
                            p.0.retain(|c| c.send(packet.clone()).is_ok());
                        }
                        PINGREQ => drop(tx.send(encode(0xD0, &[]))),
                        _ => return,
                    }
                }
            });
        }
    });
    port
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn packets_roundtrip() {
        for n in [0usize, 100, 127, 128, 20000] {
            let p = encode_publish("t/1", &vec![7; n], true);
            let (k, body) = read_packet(&mut &p[..]).await.unwrap();
            let (topic, payload) = decode_publish(k, &body).unwrap();
            assert_eq!((topic.as_str(), payload.len(), k), ("t/1", n, 0x31));
        }
        assert!(decode_publish(0x30, &[0, 9, 1]).is_none());
    }
}
