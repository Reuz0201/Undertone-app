//! Обновления из GitHub Releases и откат неудачных. Имена файлов и формат подписи — как у версии на C#:
//! старые сборки обновятся на эту сами. На Android качаем apk и отдаём системе: она сверит ключ и спросит разрешение.
use crate::api::http::{client, route};
use crate::util::*;
use base64::Engine;
use futures_util::StreamExt;
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub const ZIP: &str = "Undertone-win-x64.zip";
pub const APK: &str = "Undertone-android.apk";
const OLD: &str = "old";
const BAD: &str = "bad";
pub const DEFAULT_REPO: &str = "Reuz0201/Undertone-app";

/// X.Y.Z.N: четвёртая часть — номер бета-сборки.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub [u32; 4]);
impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let s = s.split(['-', '+', ' ']).next()?;
        let mut v = [0; 4];
        let p: Vec<&str> = s.split('.').collect();
        if p.len() > 4 {
            return None;
        }
        for (i, x) in p.iter().enumerate() {
            v[i] = x.parse().ok()?;
        }
        Some(Version(v))
    }
    pub fn current() -> Version {
        Version::parse(option_env!("UNDERTONE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))).unwrap_or_default()
    }
    pub fn beta(self) -> bool {
        self.0[3] > 0
    }
    pub fn display(self) -> String {
        let [a, b, c, n] = self.0;
        if n > 0 { format!("{a}.{b}.{c} бета {n}") } else { format!("{a}.{b}.{c}") }
    }
}
impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let [a, b, c, n] = self.0;
        write!(f, "{a}.{b}.{c}.{n}")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: Version,
    pub url: String,
    pub sha: Option<String>,
    pub sig: Option<String>,
    pub apk: Option<String>,
    /// Сумма apk, которую GitHub считает сам: «sha256:…».
    pub apk_sha: Option<String>,
    pub apk_size: u64,
    pub notes: String,
    pub page: String,
    pub title: String,
    pub size: u64,
    pub beta: bool,
}
fn parse_release(r: &Value) -> Option<Release> {
    if jbool(r, "draft") {
        return None;
    }
    let mut out = Release {
        version: Version::parse(r["tag_name"].as_str()?)?,
        notes: jstr(r, "body").trim().into(),
        page: jstr(r, "html_url"),
        title: jstr(r, "name"),
        beta: jbool(r, "prerelease"),
        ..Default::default()
    };
    for a in jarr(r, "assets") {
        let (name, url) = (jstr(a, "name").to_lowercase(), jstr(a, "browser_download_url"));
        let zip = ZIP.to_lowercase();
        if name == zip {
            out.url = url;
            out.size = jint(a, "size") as u64;
        } else if name == format!("{zip}.sha256") {
            out.sha = Some(url);
        } else if name == format!("{zip}.sig") {
            out.sig = Some(url);
        } else if name == APK.to_lowercase() {
            out.apk = Some(url);
            out.apk_sha = parse_sha(&jstr(a, "digest"));
            out.apk_size = jint(a, "size") as u64;
        }
    }
    let usable = if cfg!(target_os = "android") { out.apk.is_some() } else { !out.url.is_empty() };
    usable.then_some(out)
}
/// Самая новая, если новее текущей. Стоит бета, а бета выключена — последний релиз, даже если он «старше».
fn choose(list: Vec<Release>, cur: Version, beta: bool, skip: &[Version]) -> Option<Release> {
    let best = list.into_iter().filter(|r| (beta || !r.beta) && !skip.contains(&r.version)).max_by_key(|r| r.version)?;
    (best.version > cur || (!beta && cur.beta() && best.version != cur)).then_some(best)
}

static ETAGS: Mutex<Option<HashMap<String, (String, Value)>>> = Mutex::new(None);

pub async fn check(repo: &str, beta: bool) -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases{}", if beta { "?per_page=30" } else { "/latest" });
    let known = ETAGS.lock().as_ref().and_then(|m| m.get(&url).cloned());
    let mut q = client().get(route(&url)).header("User-Agent", "Undertone-Updater").header("Accept", "application/vnd.github+json");
    // пока релиз не менялся, GitHub отвечает 304 и не тратит лимит запросов
    if let Some((tag, _)) = &known {
        q = q.header("If-None-Match", tag);
    }
    let r = q.send().await.map_err(|_| "Нет связи с GitHub".to_string())?;
    let v = match (r.status().as_u16(), known) {
        (304, Some((_, v))) => v,
        (404, _) => return Ok(None),
        (403 | 429, _) => return Err("GitHub временно ограничил запросы, проверю позже".into()),
        (200, _) => {
            let tag = r.headers().get("etag").and_then(|e| e.to_str().ok()).map(String::from);
            let v: Value = r.json().await.map_err(|_| "GitHub ответил непонятно".to_string())?;
            if let Some(t) = tag {
                ETAGS.lock().get_or_insert_with(HashMap::new).insert(url, (t, v.clone()));
            }
            v
        }
        (s, _) => return Err(format!("GitHub: ошибка {s}")),
    };
    let list = match v {
        Value::Array(a) => a.iter().filter_map(parse_release).collect(),
        v => parse_release(&v).into_iter().collect(),
    };
    Ok(choose(list, Version::current(), beta, &bad_versions()))
}

async fn fetch(url: &str, size: u64, progress: impl Fn(f64)) -> Result<Vec<u8>, String> {
    let fail = |e: reqwest::Error| format!("Не удалось скачать обновление: {e}");
    let resp = client().get(route(url)).send().await.and_then(|r| r.error_for_status()).map_err(fail)?;
    let total = resp.content_length().unwrap_or(size).max(1) as f64;
    let mut data = Vec::with_capacity(total as usize);
    let mut s = resp.bytes_stream();
    while let Some(c) = s.next().await {
        data.extend_from_slice(&c.map_err(fail)?);
        progress(data.len() as f64 / total);
    }
    Ok(data)
}

/// Внутри cache: на Android это системная папка кэша, из неё установщику можно отдать файл.
fn apk_dir() -> PathBuf {
    data_dir().join("cache").join("update")
}
pub fn forget_apk() {
    let _ = std::fs::remove_dir_all(apk_dir());
}
fn apk_ok(data: &[u8], r: &Release) -> bool {
    (r.apk_size == 0 || data.len() as u64 == r.apk_size) && r.apk_sha.as_ref().is_none_or(|s| *s == hex::encode(Sha256::digest(data)))
}
/// Скачивает apk и сверяет сумму. Уже скачанный второй раз не качает.
pub async fn download_apk(r: &Release, progress: impl Fn(f64)) -> Result<PathBuf, String> {
    let url = r.apk.as_ref().ok_or("В релизе нет apk")?;
    let file = apk_dir().join(format!("Undertone-{}.apk", r.version));
    if r.apk_sha.is_some() && std::fs::read(&file).is_ok_and(|d| apk_ok(&d, r)) {
        return Ok(file);
    }
    forget_apk();
    let data = fetch(url, r.apk_size, progress).await?;
    if !apk_ok(&data, r) {
        return Err("Контрольная сумма не совпала — файл повреждён или подменён".into());
    }
    std::fs::create_dir_all(apk_dir()).and_then(|_| std::fs::write(&file, data)).map_err(|e| format!("Не удалось сохранить обновление: {e}"))?;
    Ok(file)
}

/// Скачивает, сверяет сумму и подпись, распаковывает. Возвращает папку с файлами новой версии.
pub async fn download(r: &Release, progress: impl Fn(f64)) -> Result<PathBuf, String> {
    let work = std::env::temp_dir().join("Undertone-update").join(r.version.to_string());
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let fail = |e: reqwest::Error| format!("Не удалось скачать обновление: {e}");
    let data = fetch(&r.url, r.size, progress).await?;
    let text = |url: String| async move { client().get(route(&url)).send().await.and_then(|r| r.error_for_status()).map_err(fail)?.text().await.map_err(fail) };
    if let Some(u) = r.sha.clone() {
        let want = parse_sha(&text(u).await?).ok_or("Неверный формат файла .sha256")?;
        if want != hex::encode(Sha256::digest(&data)) {
            return Err("Контрольная сумма не совпала — файл повреждён или подменён".into());
        }
    }
    if let Some(key) = option_env!("UNDERTONE_UPDATE_PUBLIC_KEY").filter(|k| !k.trim().is_empty()) {
        let Some(u) = r.sig.clone() else { return Err("Обновление не подписано — установка отменена".into()) };
        if !verify(&data, &text(u).await?, key) {
            return Err("Подпись обновления не совпала — файл подменён, установка отменена".into());
        }
    }
    let files = work.join("files");
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| format!("Архив обновления повреждён: {e}"))?;
    z.extract(&files).map_err(|e| format!("Архив обновления не распаковался: {e}"))?;
    let mut all = vec![];
    list(&files, &mut all);
    let exe = all.iter().find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Undertone.exe"))).ok_or("В архиве нет Undertone.exe")?;
    Ok(exe.parent().unwrap_or(&files).to_path_buf())
}
/// ECDSA P-256 / SHA-256, подпись — r‖s в base64, ключ — SubjectPublicKeyInfo в base64.
pub fn verify(data: &[u8], sig: &str, key: &str) -> bool {
    let b = |s: &str| base64::engine::general_purpose::STANDARD.decode(s.trim()).ok();
    let run = || {
        let k = VerifyingKey::from_public_key_der(&b(key)?).ok()?;
        let s = Signature::from_slice(&b(sig)?).ok()?;
        k.verify(data, &s).ok()
    };
    run().is_some()
}
fn parse_sha(s: &str) -> Option<String> {
    s.split([' ', '\t', '\r', '\n', ':', '*']).find(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).map(|t| t.to_lowercase())
}

fn list(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { list(&p, out) } else { out.push(p) }
    }
}
fn with_ext(p: &Path, ext: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    s.into()
}
fn protected(name: &str) -> bool {
    let n = name.to_lowercase();
    n == ".env" || n.ends_with(".old") || n.ends_with(".bad")
}
/// Подменяет файлы: занятый exe нельзя перезаписать, но можно переименовать в *.old. Ошибка — всё назад.
pub fn apply(staging: &Path, app: &Path) -> Result<(), String> {
    let mut files = vec![];
    list(staging, &mut files);
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = vec![];
    let mut step = |src: &Path| -> std::io::Result<()> {
        let rel = src.strip_prefix(staging).map_err(std::io::Error::other)?;
        if protected(&src.file_name().unwrap_or_default().to_string_lossy()) {
            return Ok(());
        }
        let target = app.join(rel);
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut backup = None;
        if target.exists() {
            let b = with_ext(&target, OLD);
            let _ = std::fs::remove_file(&b);
            std::fs::rename(&target, &b)?;
            backup = Some(b);
        }
        done.push((target.clone(), backup));
        std::fs::copy(src, &target).map(|_| ())
    };
    let r = files.iter().try_for_each(|f| step(f));
    if let Err(e) = r {
        for (t, b) in done.into_iter().rev() {
            let _ = std::fs::remove_file(&t);
            if let Some(b) = b {
                let _ = std::fs::rename(b, t);
            }
        }
        return Err(match e.kind() {
            std::io::ErrorKind::PermissionDenied => format!("Нет прав на запись в {}. Перенеси приложение в свою папку.", app.display()),
            _ => format!("Не удалось установить обновление: {e}"),
        });
    }
    Ok(())
}
pub fn cleanup(app: &Path) {
    let mut v = vec![];
    // только рядом с приложением: рекурсия по чужой папке (рабочий стол) ни к чему
    for e in std::fs::read_dir(app).into_iter().flatten().flatten() {
        v.push(e.path());
    }
    for p in v.into_iter().filter(|p| p.is_file() && p.extension().is_some_and(|x| x == OLD || x == BAD)) {
        let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        if stem.ends_with(".exe") || stem.ends_with(".dll") || stem.ends_with(".pdb") {
            let _ = std::fs::remove_file(p);
        }
    }
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("Undertone-update"));
}

// ────────── проверка после обновления и откат ──────────

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Pending {
    to: String,
    from: String,
    launches: u32,
}
static VERIFYING: AtomicBool = AtomicBool::new(false);
fn pending() -> PathBuf {
    data_dir().join("update-pending.json")
}
fn bad_file() -> PathBuf {
    data_dir().join("update-bad.txt")
}
pub fn bad_versions() -> Vec<Version> {
    std::fs::read_to_string(bad_file()).unwrap_or_default().lines().filter_map(Version::parse).collect()
}
pub fn mark_installed(to: Version) {
    save_json(&pending(), &Pending { to: to.to_string(), from: Version::current().to_string(), launches: 0 });
}
/// При старте, до окна. true — версия трижды не дожила до проверки, пора откатываться.
pub fn on_startup(app: &Path) -> bool {
    let cur = Version::current();
    let state: Option<Pending> = if pending().exists() { load_json(&pending()) } else { None };
    let Some(mut s) = state.filter(|s| Version::parse(&s.to) == Some(cur)) else {
        let _ = std::fs::remove_file(pending());
        cleanup(app);
        return false;
    };
    s.launches += 1;
    if bad_versions().contains(&cur) || s.launches > 3 {
        warn(format!("Версия {} не прошла проверку — откат", cur.display()));
        return with_ext(&app.join("Undertone.exe"), OLD).exists();
    }
    save_json(&pending(), &s);
    VERIFYING.store(true, Relaxed);
    false
}
/// Версия проработала 20 секунд или нормально закрылась — старые файлы больше не нужны.
pub fn mark_healthy(app: &Path) {
    if VERIFYING.swap(false, Relaxed) {
        let _ = std::fs::remove_file(pending());
        cleanup(app);
        info(format!("Обновление до {} прошло проверку", Version::current().display()));
    }
}
/// Возвращает прошлую версию на место и запускает её. true — этому процессу пора выйти.
pub fn roll_back(app: &Path) -> bool {
    let cur = Version::current();
    let mut lines: Vec<String> = bad_versions().iter().map(|v| v.to_string()).filter(|v| *v != cur.to_string()).collect();
    lines.push(cur.to_string());
    let tail = lines.len().saturating_sub(20);
    let _ = std::fs::write(bad_file(), lines[tail..].join("\n"));
    let _ = std::fs::remove_file(pending());
    let mut any = false;
    for old in std::fs::read_dir(app).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == OLD)) {
        let target = old.with_extension("");
        if target.exists() {
            let bad = with_ext(&target, BAD);
            let _ = std::fs::remove_file(&bad);
            let _ = std::fs::rename(&target, bad);
        }
        any |= std::fs::rename(&old, &target).is_ok();
    }
    any && std::process::Command::new(app.join("Undertone.exe"))
        .current_dir(app)
        .args(["--updated", &std::process::id().to_string(), "--rolled-back", &cur.to_string()])
        .spawn()
        .is_ok()
}

// ────────── отчёт об ошибке ──────────

pub fn system_info(service: &str) -> String {
    let mut s = format!("Undertone: {} (Rust)\nСистема: {} {}\nСервис: {service}", Version::current().display(), std::env::consts::OS, std::env::consts::ARCH);
    let bad = bad_versions();
    if !bad.is_empty() {
        s += &format!("\nОткаченные версии: {}", bad.iter().map(|v| v.display()).collect::<Vec<_>>().join(", "));
    }
    s
}
/// Архив с журналами за три дня и сведениями о системе. Токенов в журналах нет.
pub fn bug_archive(folder: &Path, service: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let path = folder.join(format!("Undertone-ошибка-{}.zip", chrono::Local::now().format("%Y-%m-%d-%H%M")));
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path)?);
    let opt = zip::write::SimpleFileOptions::default();
    z.start_file("system.txt", opt)?;
    z.write_all(system_info(service).as_bytes())?;
    let mut logs: Vec<PathBuf> = std::fs::read_dir(log_dir()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect();
    logs.sort();
    for p in logs.iter().rev().take(3) {
        z.start_file(p.file_name().unwrap_or_default().to_string_lossy(), opt)?;
        z.write_all(&std::fs::read(p)?)?;
    }
    z.finish()?;
    Ok(path)
}
pub fn issue_url(repo: &str, service: &str) -> String {
    let body = format!("**Что случилось**\n\n<!-- опиши, что делал и что пошло не так -->\n\n**Журналы:** перетащи сюда архив `Undertone-ошибка-….zip`.\n\n```\n{}\n```", system_info(service));
    format!("https://github.com/{repo}/issues/new?title={}&body={}&labels=bug", enc("Ошибка: "), enc(&body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }
    fn rel(s: &str, beta: bool) -> Release {
        Release { version: v(s), beta, ..Default::default() }
    }
    #[test]
    fn versions() {
        assert!(v("v5.0.0") < v("5.0.0.12") && v("5.0.0.12") < v("5.0.1") && v("5") == v("5.0.0-rc1"));
        assert_eq!(v("4.3.0.57").display(), "4.3.0 бета 57");
        assert!(Version::parse("abc").is_none());
    }
    #[test]
    fn chooses_release() {
        let all = || vec![rel("5.0.0", false), rel("5.0.0.7", true), rel("4.9.0", false)];
        assert_eq!(choose(all(), v("4.9.0"), false, &[]).unwrap().version, v("5.0.0"));
        assert_eq!(choose(all(), v("5.0.0"), true, &[]).unwrap().version, v("5.0.0.7"));
        assert!(choose(all(), v("5.0.0"), false, &[]).is_none());
        assert_eq!(choose(all(), v("5.0.0.7"), false, &[]).unwrap().version, v("5.0.0"));
        assert!(choose(all(), v("4.9.0"), false, &[v("5.0.0")]).is_none());
    }
    #[test]
    fn release_needs_asset() {
        let r = json!({"tag_name": "v5.1.0", "assets": [{"name": ZIP, "browser_download_url": "u", "size": 5}, {"name": format!("{ZIP}.sig"), "browser_download_url": "s"}]});
        let p = parse_release(&r).unwrap();
        assert_eq!((p.url.as_str(), p.sig.as_deref(), p.size), ("u", Some("s"), 5));
        assert!(parse_release(&json!({"tag_name": "v5.1.0", "assets": []})).is_none());
    }
    #[test]
    fn apk_sum_from_github() {
        let sum = hex::encode(Sha256::digest(b"apk"));
        let r = json!({"tag_name": "v5.1.0", "assets": [{"name": ZIP, "browser_download_url": "u"}, {"name": APK, "browser_download_url": "a", "size": 3, "digest": format!("sha256:{sum}")}]});
        let p = parse_release(&r).unwrap();
        assert_eq!((p.apk.as_deref(), p.apk_sha.as_deref(), p.apk_size), (Some("a"), Some(sum.as_str()), 3));
        assert!(apk_ok(b"apk", &p) && !apk_ok(b"apq", &p) && !apk_ok(b"ap", &p));
    }
    #[test]
    fn signature_from_dotnet_format() {
        use p256::ecdsa::{signature::Signer, SigningKey};
        use p256::pkcs8::EncodePublicKey;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let k = SigningKey::random(&mut rand::rngs::OsRng);
        let s: Signature = k.sign(b"zip");
        let pk = b64(k.verifying_key().to_public_key_der().unwrap().as_bytes());
        assert!(verify(b"zip", &b64(&s.to_bytes()), &pk));
        assert!(!verify(b"zap", &b64(&s.to_bytes()), &pk) && !verify(b"zip", "мусор", &pk));
    }
    #[test]
    fn apply_replaces_and_keeps_env() {
        let d = std::env::temp_dir().join(format!("ut-upd-{}", std::process::id()));
        let (new, app) = (d.join("new"), d.join("app"));
        std::fs::create_dir_all(&new).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        for (p, t) in [("new/Undertone.exe", "2"), ("new/.env", "x"), ("app/Undertone.exe", "1"), ("app/.env", "мой")] {
            std::fs::write(d.join(p), t).unwrap();
        }
        apply(&new, &app).unwrap();
        let read = |p: &str| std::fs::read_to_string(app.join(p)).unwrap();
        assert_eq!((read("Undertone.exe"), read("Undertone.exe.old"), read(".env")), ("2".into(), "1".into(), "мой".into()));
        cleanup(&app);
        assert!(!app.join("Undertone.exe.old").exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
