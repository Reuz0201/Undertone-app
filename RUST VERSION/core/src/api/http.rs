//! Транспорт: токен, обновление по 401, повторы при обрывах и «слишком часто».
use crate::util::{info, warn};
use futures_util::future::BoxFuture;
use parking_lot::RwLock;
use reqwest::{header, Client, Method, Response};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ApiError {
    pub message: String,
    pub status: Option<u16>,
}
pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn msg(m: impl Into<String>) -> Self {
        ApiError { message: m.into(), status: None }
    }
    pub fn http(m: impl Into<String>, status: u16) -> Self {
        ApiError { message: m.into(), status: Some(status) }
    }
    /// Сервис не принял вход.
    pub fn unauthorized(&self) -> bool {
        matches!(self.status, Some(401 | 403))
    }
    pub fn is(&self, statuses: &[u16]) -> bool {
        self.status.is_some_and(|s| statuses.contains(&s))
    }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}
impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        let m = if e.is_timeout() {
            "сервер не отвечает".to_string()
        } else if e.is_connect() || e.is_request() {
            "нет связи с сервером".to_string()
        } else {
            e.without_url().to_string()
        };
        ApiError::msg(m)
    }
}

pub type Refresh = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

#[derive(Clone)]
pub enum Body {
    None,
    Form(Vec<(String, String)>),
    Json(Value),
    Raw(&'static str, Vec<u8>),
}

/// Один клиент на всё приложение: общие соединения и TLS-сессии.
pub fn client() -> Client {
    static C: once_cell::sync::Lazy<Client> = once_cell::sync::Lazy::new(|| {
        Client::builder()
            .user_agent(format!("Undertone/{} (https://github.com/Reuz0201/Undertone-app)", crate::VERSION))
            .connect_timeout(Duration::from_secs(12))
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .expect("HTTP-клиент")
    });
    C.clone()
}

/// Для проверки без интернета: UNDERTONE_MOCK=http://127.0.0.1:9999 направляет все запросы на заглушку
/// вида /<хост>/<путь>.
pub fn route(url: &str) -> String {
    static MOCK: once_cell::sync::Lazy<Option<String>> = once_cell::sync::Lazy::new(|| std::env::var("UNDERTONE_MOCK").ok().filter(|m| m.starts_with("http://127.0.0.1:")));
    match (&*MOCK, url.split_once("://")) {
        (Some(m), Some((_, rest))) if !url.starts_with(m.as_str()) => format!("{m}/{rest}"),
        _ => url.to_string(),
    }
}

pub struct Http {
    token: RwLock<String>,
    refresh: Option<Refresh>,
    scheme: &'static str,
    name: &'static str,
    headers: Vec<(&'static str, String)>,
}

impl Http {
    pub fn new(token: String, refresh: Option<Refresh>, scheme: &'static str, name: &'static str) -> Self {
        Http { token: RwLock::new(token), refresh, scheme, name, headers: vec![] }
    }
    pub fn header(mut self, k: &'static str, v: impl Into<String>) -> Self {
        self.headers.push((k, v.into()));
        self
    }
    pub fn token(&self) -> String {
        self.token.read().clone()
    }

    pub async fn send(&self, method: Method, url: &str, body: Body, may_refresh: bool) -> ApiResult<Response> {
        let token = self.token();
        let resp = self.attempt(&method, url, &body, &token).await?;
        if resp.status().as_u16() != 401 || !may_refresh {
            return Ok(resp);
        }
        let Some(refresh) = &self.refresh else { return Ok(resp) };
        match refresh(token).await {
            Some(fresh) => {
                *self.token.write() = fresh.clone();
                info(format!("Токен {} обновлён", self.name));
                self.attempt(&method, url, &body, &fresh).await
            }
            None => Err(ApiError::http("Вход больше не действует — нужно войти заново.", 401)),
        }
    }

    async fn attempt(&self, method: &Method, url: &str, body: &Body, token: &str) -> ApiResult<Response> {
        // повторяем только GET: он ничего не меняет на сервере
        let tries = if *method == Method::GET { 3 } else { 1 };
        let mut n = 1;
        loop {
            let mut req = client()
                .request(method.clone(), route(url))
                .timeout(Duration::from_secs(20))
                .header(header::AUTHORIZATION, format!("{} {token}", self.scheme));
            for (k, v) in &self.headers {
                req = req.header(*k, v);
            }
            req = match body {
                Body::None if *method == Method::GET => req,
                Body::None => req.header(header::CONTENT_LENGTH, "0"),
                Body::Form(f) => req.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(form(f)),
                Body::Json(j) => req.header(header::CONTENT_TYPE, "application/json").body(j.to_string()),
                Body::Raw(ct, d) => req.header(header::CONTENT_TYPE, *ct).body(d.clone()),
            };
            let pause = Duration::from_millis(400 * n * n);
            let path = url.split('?').next().unwrap_or(url);
            match req.send().await {
                Ok(r) => {
                    let s = r.status().as_u16();
                    if s == 429 && n < 5 {
                        let wait = r
                            .headers()
                            .get(header::RETRY_AFTER)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.parse::<u64>().ok())
                            .map(Duration::from_secs)
                            .unwrap_or(pause);
                        if wait > Duration::from_secs(12) {
                            return Ok(r);
                        }
                        warn(format!("{method} {path}: 429, жду {} с", wait.as_secs_f32()));
                        tokio::time::sleep(wait + Duration::from_millis(150)).await;
                        n += 1;
                        continue;
                    }
                    if s < 500 || n >= tries {
                        return Ok(r);
                    }
                    warn(format!("{method} {path}: HTTP {s}, повтор {n}"));
                }
                Err(e) if n >= tries => {
                    warn(format!("{method} {path}: {}", ApiError::from(e)));
                    return Err(ApiError::msg(format!("{} не отвечает — проверь интернет или VPN", self.name)));
                }
                Err(e) => warn(format!("{method} {path}: {}, повтор {n}", ApiError::from(e))),
            }
            tokio::time::sleep(pause).await;
            n += 1;
        }
    }

    /// Ответ как JSON; пустое тело — Null. Код ошибки и текст сервера попадают в ApiError.
    pub async fn json(&self, method: Method, url: &str, body: Body) -> ApiResult<Value> {
        let resp = self.send(method.clone(), url, body, true).await?;
        let status = resp.status();
        let text = resp.text().await.map_err(ApiError::from)?;
        let parsed = if text.trim().is_empty() { Ok(Value::Null) } else { serde_json::from_str::<Value>(&text) };
        if status.is_success() {
            return Ok(parsed.unwrap_or(Value::Null));
        }
        let message = parsed.ok().as_ref().and_then(error_text).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        warn(format!("{method} {}: {} {message}", url.split('?').next().unwrap_or(url), status.as_u16()));
        Err(ApiError::http(message, status.as_u16()))
    }
}

pub fn form(f: &[(String, String)]) -> String {
    f.iter().map(|(k, v)| format!("{}={}", crate::util::enc(k), crate::util::enc(v))).collect::<Vec<_>>().join("&")
}

fn error_text(v: &Value) -> Option<String> {
    use crate::util::jopt;
    if let Some(e) = v.get("error") {
        if let Some(m) = jopt(e, "message") {
            return Some(m);
        }
        if e.is_string() {
            return jopt(v, "error_description").or_else(|| jopt(v, "error"));
        }
    }
    jopt(v, "message").or_else(|| v.get("errors")?.as_array()?.iter().find_map(|e| jopt(e, "error_message")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn error_messages_of_all_services() {
        let t = |s: &str| error_text(&serde_json::from_str(s).unwrap());
        assert_eq!(t(r#"{"error":{"status":404,"message":"Not found"}}"#).unwrap(), "Not found");
        assert_eq!(t(r#"{"error":"invalid_grant","error_description":"expired"}"#).unwrap(), "expired");
        assert_eq!(t(r#"{"errors":[{"error_message":"nope"}]}"#).unwrap(), "nope");
        assert_eq!(t("{}"), None);
    }
}
