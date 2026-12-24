//! Вход: Яндекс — по коду, Spotify и SoundCloud — через браузер (OAuth + PKCE, ответ ловим на 127.0.0.1).
use super::http::{client, form, route};
use crate::envfile::{app_key, OAuthToken, SharedEnv};
use crate::util::{enc, jint, jopt, jstr, warn};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::RngCore;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct AuthError {
    pub message: String,
    pub code: String,
}
impl AuthError {
    fn new(m: impl Into<String>, code: impl Into<String>) -> Self {
        AuthError { message: m.into(), code: code.into() }
    }
}
type R<T> = Result<T, AuthError>;

async fn post(url: &str, f: &[(&str, &str)]) -> R<Value> {
    let f: Vec<_> = f.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let resp = client()
        .post(route(url))
        .timeout(Duration::from_secs(20))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&f))
        .send()
        .await
        .map_err(|e| AuthError::new(super::ApiError::from(e).message, "network"))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| AuthError::new(format!("сервер входа ответил HTTP {status}"), "http"))
}

fn token(r: &Value) -> R<OAuthToken> {
    match jopt(r, "access_token") {
        Some(access) => Ok(OAuthToken {
            access,
            refresh: jopt(r, "refresh_token"),
            expires_in: Some(jint(r, "expires_in")).filter(|x| *x > 0),
            scope: jopt(r, "scope"),
        }),
        None => {
            let code = jstr(r, "error");
            let m = jopt(r, "error_description").unwrap_or_else(|| if code.is_empty() { "неизвестная ошибка входа".into() } else { code.clone() });
            Err(AuthError::new(m, code))
        }
    }
}

// ────────── Яндекс ──────────

// ключ официального Android-клиента — тот же, что у открытой библиотеки yandex-music
const YA_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";
const YA_SECRET: &str = "53bc75238f0c4d08a118e51fe9203300";
const YA: &str = "https://oauth.yandex.ru";

#[derive(Clone, Debug)]
pub struct DeviceCode {
    pub code: String,
    pub user_code: String,
    pub url: String,
    interval: Duration,
    expires: Instant,
}

pub async fn yandex_code() -> R<DeviceCode> {
    let device = format!("{:032x}", rand::random::<u128>());
    let r = post(&format!("{YA}/device/code"), &[("client_id", YA_ID), ("device_id", &device), ("device_name", "Undertone")]).await?;
    if r.get("error").is_some() {
        token(&r)?;
    }
    Ok(DeviceCode {
        code: jstr(&r, "device_code"),
        user_code: jstr(&r, "user_code"),
        url: jopt(&r, "verification_url").unwrap_or_else(|| "https://ya.ru/device".into()),
        interval: Duration::from_secs(jint(&r, "interval").max(1) as u64),
        expires: Instant::now() + Duration::from_secs(jint(&r, "expires_in").max(60) as u64),
    })
}

/// Ждёт, пока код подтвердят на странице Яндекса.
pub async fn yandex_wait(c: &DeviceCode) -> R<OAuthToken> {
    let mut interval = c.interval;
    loop {
        if Instant::now() > c.expires {
            return Err(AuthError::new("код истёк", "expired_token"));
        }
        tokio::time::sleep(interval).await;
        let r = post(
            &format!("{YA}/token"),
            &[("grant_type", "device_code"), ("code", &c.code), ("client_id", YA_ID), ("client_secret", YA_SECRET)],
        )
        .await?;
        match token(&r) {
            Err(e) if e.code == "authorization_pending" => {}
            Err(e) if e.code == "slow_down" => interval += Duration::from_secs(2),
            other => return other,
        }
    }
}

pub async fn yandex_refresh(rt: &str) -> R<OAuthToken> {
    let r = post(
        &format!("{YA}/token"),
        &[("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", YA_ID), ("client_secret", YA_SECRET)],
    )
    .await?;
    token(&r)
}

// ────────── браузер + PKCE ──────────

#[derive(Clone, Debug)]
pub struct BrowserApp {
    pub client_id: String,
    pub secret: Option<String>,
    pub redirect: String,
    authorize: &'static str,
    token_url: &'static str,
    scopes: &'static str,
}

/// streaming — встроенный плеер; library/playlist/follow — медиатека, плейлисты и подписки;
/// playback — управление устройствами; top/recently — своя волна и миксы; playback-position — подкасты.
pub const SPOTIFY_SCOPES: &str = "streaming user-read-email user-read-private user-library-read user-library-modify \
playlist-read-private playlist-read-collaborative playlist-modify-private playlist-modify-public ugc-image-upload \
user-read-playback-state user-modify-playback-state user-read-currently-playing user-read-playback-position \
user-follow-read user-follow-modify user-top-read user-read-recently-played";

pub const SPOTIFY_REDIRECT: &str = "http://127.0.0.1:47824/callback";
pub const SOUNDCLOUD_REDIRECT: &str = "http://127.0.0.1:47823/callback";

/// Каких прав не хватает у сохранённого входа. Старая версия список прав не записывала — тогда None.
pub fn missing_scopes(granted: Option<&str>) -> Option<Vec<&'static str>> {
    let have: Vec<&str> = granted?.split_whitespace().collect();
    Some(SPOTIFY_SCOPES.split_whitespace().filter(|s| !have.contains(s)).collect())
}

pub fn spotify_app(env: &SharedEnv) -> Option<BrowserApp> {
    Some(BrowserApp {
        client_id: app_key(env, "spotify_client_id")?,
        secret: None,
        redirect: app_key(env, "spotify_redirect_uri").unwrap_or_else(|| SPOTIFY_REDIRECT.into()),
        authorize: "https://accounts.spotify.com/authorize",
        token_url: "https://accounts.spotify.com/api/token",
        scopes: SPOTIFY_SCOPES,
    })
}
pub fn soundcloud_app(env: &SharedEnv) -> Option<BrowserApp> {
    Some(BrowserApp {
        client_id: app_key(env, "soundcloud_client_id")?,
        secret: app_key(env, "soundcloud_client_secret"),
        redirect: app_key(env, "soundcloud_redirect_uri").unwrap_or_else(|| SOUNDCLOUD_REDIRECT.into()),
        authorize: "https://secure.soundcloud.com/authorize",
        token_url: "https://secure.soundcloud.com/oauth/token",
        scopes: "",
    })
}

fn random_b64(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

impl BrowserApp {
    /// Открывает браузер (open) и ждёт, пока сервис вернёт код на 127.0.0.1.
    pub async fn sign_in(&self, open: impl Fn(String)) -> R<OAuthToken> {
        let verifier = random_b64(32);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_b64(16);
        let mut q = vec![
            ("client_id", self.client_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", &self.redirect),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
            ("state", &state),
        ];
        if !self.scopes.is_empty() {
            q.push(("scope", self.scopes));
        }
        let query = q.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&");
        let url = format!("{}?{query}", self.authorize);
        let code = wait_code(&self.redirect, &state, || open(url)).await?;
        let mut f = vec![
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &self.redirect),
            ("client_id", &self.client_id),
            ("code_verifier", &verifier),
        ];
        if let Some(s) = &self.secret {
            f.push(("client_secret", s));
        }
        token(&post(self.token_url, &f).await?)
    }
    pub async fn refresh(&self, rt: &str) -> R<OAuthToken> {
        let mut f = vec![("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", &self.client_id)];
        if let Some(s) = &self.secret {
            f.push(("client_secret", s));
        }
        token(&post(self.token_url, &f).await?)
    }
}

pub fn split_target(target: &str) -> (String, HashMap<String, String>) {
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let dec = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
    let query = q
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (dec(k).to_lowercase(), dec(v))
        })
        .collect();
    (dec(path), query)
}

async fn wait_code(redirect: &str, state: &str, open: impl FnOnce()) -> R<String> {
    let uri = url::Url::parse(redirect).map_err(|_| AuthError::new("неверный redirect_uri", "redirect"))?;
    let (host, port) = (uri.host_str().unwrap_or(""), uri.port_or_known_default().unwrap_or(0));
    if uri.scheme() != "http" || !["127.0.0.1", "localhost"].contains(&host) {
        return Err(AuthError::new("redirect_uri должен быть вида http://127.0.0.1:порт/путь", "redirect"));
    }
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|_| AuthError::new(format!("порт {port} занят другой программой — закрой её и попробуй ещё раз"), "port"))?;
    open();
    loop {
        let Ok((mut s, _)) = listener.accept().await else { continue };
        let mut buf = vec![0u8; 8192];
        let mut n = 0;
        // ждём конец заголовков, чтобы браузер получил ответ на полный запрос
        while n < buf.len() && !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            match tokio::time::timeout(Duration::from_secs(10), s.read(&mut buf[n..])).await {
                Ok(Ok(k)) if k > 0 => n += k,
                _ => break,
            }
        }
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        let Some(target) = text.lines().next().and_then(|l| l.strip_prefix("GET ")).and_then(|l| l.split(' ').next()) else { continue };
        let (path, q) = split_target(target);
        if path.trim_end_matches('/') != uri.path().trim_end_matches('/') {
            respond(&mut s, "404 Not Found", "Не здесь", "").await;
            continue;
        }
        let get = |k: &str| q.get(k).cloned().unwrap_or_default();
        if !get("error").is_empty() {
            respond(&mut s, "200 OK", "Вход не выполнен", "Вкладку можно закрыть и вернуться в Undertone.").await;
            let e = get("error");
            let m = if e == "access_denied" { "доступ не разрешён".into() } else { e.clone() };
            return Err(AuthError::new(m, e));
        }
        if get("state") != state || get("code").is_empty() {
            respond(&mut s, "400 Bad Request", "Что-то пошло не так", "Ответ не совпал с запросом. Попробуй войти ещё раз.").await;
            warn("OAuth: чужой или пустой ответ на callback");
            continue;
        }
        respond(&mut s, "200 OK", "Готово!", "Вход выполнен — вкладку можно закрыть и вернуться в Undertone.").await;
        return Ok(get("code"));
    }
}

async fn respond(s: &mut tokio::net::TcpStream, status: &str, title: &str, text: &str) {
    let body = format!(
        "<!doctype html><html lang=ru><meta charset=utf-8><meta name=viewport content='width=device-width'><title>Undertone</title>\
<style>body{{margin:0;height:100vh;display:grid;place-items:center;background:#0d0e12;color:#eeeff2;font:16px/1.5 system-ui}}\
main{{max-width:400px;padding:32px}}h1{{margin:0 0 8px;font-size:26px}}p{{margin:0;color:#9295a1}}</style><main><h1>{title}</h1><p>{text}</p></main>"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(format!("{head}{body}").as_bytes()).await;
    let _ = s.flush().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scopes_check() {
        assert!(missing_scopes(None).is_none());
        assert!(missing_scopes(Some(SPOTIFY_SCOPES)).unwrap().is_empty());
        assert!(missing_scopes(Some("streaming")).unwrap().contains(&"user-top-read"));
    }
    #[tokio::test]
    async fn loopback_ignores_wrong_state_and_returns_code() {
        let redirect = "http://127.0.0.1:47999/callback";
        let wait = wait_code(redirect, "good", || {
            tokio::spawn(async {
                for path in ["/favicon.ico", "/callback?code=x&state=bad", "/callback?code=a%2Bb&state=good"] {
                    let mut s = tokio::net::TcpStream::connect("127.0.0.1:47999").await.unwrap();
                    s.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes()).await.unwrap();
                    let mut out = String::new();
                    let _ = s.read_to_string(&mut out).await;
                }
            });
        });
        let code = tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
        assert_eq!(code, "a+b");
    }
}
