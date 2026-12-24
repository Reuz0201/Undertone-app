//! Мелочи, которые нужны всем: папка данных, журнал, запись файлов, разбор JSON, время.
use parking_lot::Mutex;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Android передаёт сюда свою папку приложения; на ПК можно не вызывать.
pub fn set_data_dir(dir: PathBuf) {
    let _ = DATA_DIR.set(dir);
}

/// %LOCALAPPDATA%\Undertone — та же папка, что у версии на C#: вход, история и настройки подхватываются.
pub fn data_dir() -> &'static Path {
    DATA_DIR.get_or_init(|| {
        if let Some(d) = std::env::var_os("UNDERTONE_DATA") {
            return PathBuf::from(d);
        }
        #[cfg(windows)]
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(not(windows))]
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        base.unwrap_or_else(std::env::temp_dir).join("Undertone")
    })
}

/// Через временный файл и переименование: обрыв питания не оставит половину файла.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

pub fn load_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = fs::read(path).ok()?;
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&text);
    match serde_json::from_slice(text) {
        Ok(v) => Some(v),
        Err(e) => {
            warn(format!("{} не прочитан: {e}", path.display()));
            None
        }
    }
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) {
    let r = serde_json::to_vec(value).map_err(std::io::Error::other).and_then(|d| write_atomic(path, &d));
    if let Err(e) = r {
        warn(format!("{} не сохранён: {e}", path.display()));
    }
}

// ────────── журнал ──────────

static LOG: Mutex<bool> = Mutex::new(false);

pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

fn log(level: &str, msg: &str) {
    let mut cleaned = LOG.lock();
    let now = chrono::Local::now();
    let dir = log_dir();
    let _ = fs::create_dir_all(&dir);
    if !*cleaned {
        *cleaned = true;
        let mut old: Vec<_> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "log"))
            .collect();
        old.sort();
        for p in old.iter().rev().skip(7) {
            let _ = fs::remove_file(p);
        }
    }
    let path = dir.join(format!("undertone-{}.log", now.format("%Y-%m-%d")));
    // защита от лавины одинаковых ошибок
    if fs::metadata(&path).map(|m| m.len() > 5 << 20).unwrap_or(false) {
        return;
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {level} {msg}", now.format("%H:%M:%S%.3f"));
    }
    if cfg!(debug_assertions) || std::env::var_os("UNDERTONE_LOG").is_some() {
        eprintln!("{level} {msg}");
    }
}
pub fn info(msg: impl AsRef<str>) {
    log("INFO ", msg.as_ref())
}
pub fn warn(msg: impl AsRef<str>) {
    log("WARN ", msg.as_ref())
}
pub fn error(msg: impl AsRef<str>) {
    log("ERROR", msg.as_ref())
}

// ────────── JSON: «нет поля» — это пусто, а не ошибка ──────────

pub fn jstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}
pub fn jopt(v: &Value, key: &str) -> Option<String> {
    Some(jstr(v, key)).filter(|s| !s.is_empty())
}
pub fn jint(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}
pub fn jbool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}
pub fn jarr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}
pub fn first_non_empty<const N: usize>(values: [String; N]) -> String {
    values.into_iter().find(|v| !v.trim().is_empty()).unwrap_or_default()
}

pub fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

pub fn plural(n: i64, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    let n = n.abs() % 100;
    if (11..=14).contains(&n) {
        return many;
    }
    match n % 10 {
        1 => one,
        2..=4 => few,
        _ => many,
    }
}

/// Без технического хвоста: сообщение влезает во всплывашку.
pub fn short(s: &str) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    if line.chars().count() <= 110 {
        line.to_string()
    } else {
        line.chars().take(107).collect::<String>() + "…"
    }
}

/// «Иван Петров» → «Иван П.»: полное имя друзьям не показываем.
pub fn public_name(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    match parts.as_slice() {
        [first, last, ..] => format!("{first} {}.", last.chars().next().unwrap_or(' ')),
        [one] => one.to_string(),
        _ => "Друг".into(),
    }
}

// ────────── время ──────────

pub fn unix_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
pub fn unix_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Даты в файлах пишет и .NET («2026-11-04T20:31:05.1234567+03:00»), и мы — читаем оба вида.
pub mod dotnet_time {
    use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn parse(s: &str) -> Option<DateTime<Local>> {
        if let Ok(d) = DateTime::parse_from_rfc3339(s) {
            return Some(d.with_timezone(&Local));
        }
        let n = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
        Local.from_local_datetime(&n).earliest()
    }
    pub fn serialize<S: Serializer>(d: &DateTime<Local>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&d.format("%Y-%m-%dT%H:%M:%S%.6f%:z").to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Local>, D::Error> {
        let s = String::deserialize(d)?;
        Ok(parse(&s).unwrap_or_else(|| DateTime::<chrono::Utc>::UNIX_EPOCH.with_timezone(&Local)))
    }
}

/// Своё зерно «на сегодня»: подборки стабильны в течение дня.
pub fn today_seed() -> u64 {
    use chrono::Datelike;
    let now = chrono::Local::now();
    now.year() as u64 * 1000 + now.ordinal() as u64
}
pub fn str_seed(s: &str) -> u64 {
    s.chars().fold(17u64, |h, c| h.wrapping_mul(31).wrapping_add(c as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plurals() {
        for (n, w) in [(1, "трек"), (3, "трека"), (5, "треков"), (11, "треков"), (21, "трек"), (112, "треков")] {
            assert_eq!(plural(n, "трек", "трека", "треков"), w);
        }
    }
    #[test]
    fn reads_dotnet_dates() {
        assert!(dotnet_time::parse("2026-11-04T20:31:05.1234567+03:00").is_some());
        assert!(dotnet_time::parse("2026-11-04T20:31:05.1234567").is_some());
        assert!(dotnet_time::parse("0001-01-01T00:00:00").is_some());
    }
    #[test]
    fn names_are_shortened() {
        assert_eq!(public_name("Иван Петров"), "Иван П.");
        assert_eq!(public_name("Reuz"), "Reuz");
    }
}
