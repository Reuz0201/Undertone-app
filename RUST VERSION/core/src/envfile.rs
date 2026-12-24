//! .env с токенами и ключами: тот же файл и то же шифрование DPAPI, что у версии на C#, —
//! после перехода входить заново не нужно.
use crate::util::{self, data_dir, warn, write_atomic};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub struct EnvFile {
    pub path: PathBuf,
    lines: Vec<String>,
}

pub type SharedEnv = Arc<Mutex<EnvFile>>;

impl EnvFile {
    pub fn open(path: PathBuf) -> EnvFile {
        let mut e = EnvFile { path, lines: vec![] };
        e.reload();
        e
    }
    pub fn locate() -> SharedEnv {
        let path = std::env::var_os("UNDERTONE_ENV").map(PathBuf::from).unwrap_or_else(|| data_dir().join(".env"));
        Arc::new(Mutex::new(EnvFile::open(path)))
    }
    pub fn reload(&mut self) {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        self.lines = text.trim_start_matches('\u{feff}').lines().map(String::from).collect();
    }
    pub fn get(&self, key: &str) -> Option<String> {
        self.lines
            .iter()
            .rev()
            .filter_map(|l| parse_line(l))
            .find(|(k, _, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v, _)| v)
            .filter(|v| !v.trim().is_empty())
    }
    /// Меняет значения на месте: комментарии, порядок строк и разделители сохраняются.
    pub fn set(&mut self, values: &[(&str, String)]) {
        for (key, value) in values {
            let mut found = false;
            for line in &mut self.lines {
                if let Some((k, _, sep)) = parse_line(line) {
                    if k.eq_ignore_ascii_case(key) {
                        *line = if sep == '=' { format!("{k}={value}") } else { format!("{k}: {value}") };
                        found = true;
                    }
                }
            }
            if !found {
                self.lines.push(format!("{key}: {value}"));
            }
        }
        if let Err(e) = write_atomic(&self.path, (self.lines.join("\n") + "\n").as_bytes()) {
            warn(format!(".env не сохранён: {e}"));
        }
    }
}

/// Понимает и «key: value», и «key=value»: разделитель — тот, что встретился раньше.
fn parse_line(line: &str) -> Option<(String, String, char)> {
    let s = line.trim();
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    let s = s.strip_prefix("export ").unwrap_or(s).trim_start();
    let i = s.find(['=', ':'])?;
    let sep = s[i..].chars().next()?;
    let key = s[..i].trim();
    if key.is_empty() {
        return None;
    }
    let mut v = s[i + 1..].trim();
    if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
        v = &v[1..v.len() - 1];
    }
    Some((key.to_string(), v.to_string(), sep))
}

// ────────── шифрование ──────────

const PREFIX: &str = "dpapi:";

/// На Windows — DPAPI (расшифрует только этот пользователь на этом ПК). На Android файл лежит в закрытой
/// папке приложения, куда другие программы не имеют доступа.
pub fn protect(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    #[cfg(windows)]
    if let Some(data) = dpapi::transform(plain.as_bytes(), true) {
        use base64::Engine;
        return format!("{PREFIX}{}", base64::engine::general_purpose::STANDARD.encode(data));
    }
    plain.to_string()
}

pub fn unprotect(stored: &str) -> Option<String> {
    let Some(b64) = stored.strip_prefix(PREFIX) else {
        return Some(stored.to_string());
    };
    #[cfg(windows)]
    {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        let plain = dpapi::transform(&data, false);
        if plain.is_none() {
            warn("Токен не расшифровался: файл с другого компьютера или пользователя");
        }
        plain.and_then(|p| String::from_utf8(p).ok())
    }
    #[cfg(not(windows))]
    {
        let _ = b64;
        None
    }
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    const ENTROPY: &[u8] = b"Undertone.Tokens.v1";
    pub fn transform(input: &[u8], protect: bool) -> Option<Vec<u8>> {
        let blob = |d: &[u8]| CRYPT_INTEGER_BLOB { cbData: d.len() as u32, pbData: d.as_ptr() as *mut u8 };
        let (inp, ent) = (blob(input), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: все указатели живут до конца вызова; буфер ответа выделяет система, освобождаем LocalFree.
        unsafe {
            let ok = if protect {
                CryptProtectData(&inp, std::ptr::null(), &ent, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&inp, std::ptr::null_mut(), &ent, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            };
            if ok == 0 || out.pbData.is_null() {
                return None;
            }
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData as _);
            Some(v)
        }
    }
}

// ────────── токены ──────────

#[derive(Clone, Debug, Default)]
pub struct OAuthToken {
    pub access: String,
    /// None — сервер не прислал новый, оставляем старый; Some("") — стереть.
    pub refresh: Option<String>,
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
}

/// access_token / refresh_token одного сервиса; у Spotify и SoundCloud ключи с приставкой.
#[derive(Clone)]
pub struct TokenStore {
    env: SharedEnv,
    prefix: &'static str,
}

impl TokenStore {
    pub fn new(env: SharedEnv, prefix: &'static str) -> Self {
        let s = TokenStore { env, prefix };
        s.encrypt_plain();
        s
    }
    fn k(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
    fn read(&self, key: &str) -> Option<String> {
        let v = self.env.lock().get(&self.k(key))?;
        unprotect(&v).filter(|s| !s.is_empty())
    }
    pub fn access(&self) -> Option<String> {
        if self.prefix.is_empty() {
            if let Ok(t) = std::env::var("TOKEN") {
                if !t.trim().is_empty() {
                    return Some(t.trim().to_string());
                }
            }
        }
        self.read("access_token")
    }
    pub fn refresh(&self) -> Option<String> {
        self.read("refresh_token")
    }
    pub fn scope(&self) -> Option<String> {
        self.env.lock().get(&self.k("scope"))
    }
    pub fn reload(&self) {
        self.env.lock().reload()
    }
    pub fn save(&self, t: &OAuthToken) {
        let refresh = t.refresh.clone().or_else(|| self.refresh()).unwrap_or_default();
        let (a, r, e, s) = (self.k("access_token"), self.k("refresh_token"), self.k("expires_in"), self.k("scope"));
        let mut values = vec![
            (a.as_str(), protect(&t.access)),
            (r.as_str(), protect(&refresh)),
            (e.as_str(), t.expires_in.map(|x| x.to_string()).unwrap_or_default()),
        ];
        if let Some(scope) = &t.scope {
            values.push((s.as_str(), scope.clone()));
        }
        self.env.lock().set(&values);
    }
    pub fn clear(&self) {
        let keys = ["access_token", "refresh_token", "expires_in", "scope"].map(|k| self.k(k));
        let values: Vec<_> = keys.iter().map(|k| (k.as_str(), String::new())).collect();
        self.env.lock().set(&values);
    }
    fn encrypt_plain(&self) {
        if !cfg!(windows) {
            return;
        }
        for key in ["access_token", "refresh_token"] {
            let k = self.k(key);
            let v = self.env.lock().get(&k);
            if let Some(v) = v.filter(|v| !v.starts_with(PREFIX)) {
                self.env.lock().set(&[(k.as_str(), protect(&v))]);
                util::info(format!("{k} в .env зашифрован"));
            }
        }
    }
}

/// Ключ приложения: окружение → .env → вшитое при сборке (CI передаёт переменной окружения).
pub fn app_key(env: &SharedEnv, key: &str) -> Option<String> {
    let baked: HashMap<&str, Option<&str>> = HashMap::from([
        ("spotify_client_id", option_env!("SPOTIFY_CLIENT_ID")),
        ("soundcloud_client_id", option_env!("SOUNDCLOUD_CLIENT_ID")),
        ("soundcloud_client_secret", option_env!("SOUNDCLOUD_CLIENT_SECRET")),
        ("update_repo", option_env!("UPDATE_REPO")),
        ("update_public_key", option_env!("UPDATE_PUBLIC_KEY")),
    ]);
    std::env::var(key.to_uppercase())
        .ok()
        .or_else(|| env.lock().get(key).and_then(|v| unprotect(&v)))
        .or_else(|| baked.get(key).copied().flatten().map(String::from))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp(text: &str) -> EnvFile {
        let p = std::env::temp_dir().join(format!("ut-env-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::write(&p, text).unwrap();
        EnvFile::open(p)
    }
    #[test]
    fn keeps_comments_and_separators() {
        let mut e = temp("# мой файл\naccess_token: abc\nTOKEN2=\"x y\"\n");
        assert_eq!(e.get("ACCESS_TOKEN").unwrap(), "abc");
        assert_eq!(e.get("token2").unwrap(), "x y");
        e.set(&[("token2", "z".into()), ("new", "1".into())]);
        let text = std::fs::read_to_string(&e.path).unwrap();
        assert_eq!(text, "# мой файл\naccess_token: abc\nTOKEN2=z\nnew: 1\n");
    }
    #[test]
    fn url_value_with_colon_and_equals() {
        let e = temp("redirect=http://127.0.0.1:1/cb\nr2: a=b\n");
        assert_eq!(e.get("redirect").unwrap(), "http://127.0.0.1:1/cb");
        assert_eq!(e.get("r2").unwrap(), "a=b");
    }
    #[test]
    fn protect_roundtrip() {
        assert_eq!(unprotect(&protect("секрет")).unwrap(), "секрет");
        assert_eq!(unprotect("открытый").unwrap(), "открытый");
    }
    #[test]
    fn refresh_token_is_kept_when_server_sends_none() {
        let e = temp("");
        let s = TokenStore::new(Arc::new(Mutex::new(e)), "spotify_");
        s.save(&OAuthToken { access: "a".into(), refresh: Some("r".into()), ..Default::default() });
        s.save(&OAuthToken { access: "b".into(), refresh: None, ..Default::default() });
        assert_eq!((s.access().unwrap(), s.refresh().unwrap()), ("b".into(), "r".into()));
        s.clear();
        assert!(s.access().is_none());
    }
}
