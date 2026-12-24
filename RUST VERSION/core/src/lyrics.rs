//! Тексты: разбор LRC, открытая база LRCLIB (для Spotify и своих файлов) и перевод.
use crate::api::http::{client, route, ApiError};
use crate::api::ApiResult;
use crate::models::Track;
use crate::util::*;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Line {
    /// Секунды; None — текст без таймкодов.
    pub t: Option<f64>,
    pub text: String,
}
static STAMP: Lazy<Regex> = Lazy::new(|| Regex::new(r"\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]").expect("re"));
static TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\[[a-zA-Z]+:.*\]$").expect("re"));

pub fn parse_lrc(s: &str) -> Vec<Line> {
    let mut v: Vec<(f64, String)> = vec![];
    for raw in s.lines() {
        let l = raw.trim();
        if l.is_empty() || TAG.is_match(l) {
            continue;
        }
        let text = STAMP.replace_all(l, "").trim().to_string();
        for m in STAMP.captures_iter(l) {
            let n = |i: usize| m.get(i).and_then(|x| x.as_str().parse::<f64>().ok()).unwrap_or(0.0);
            let frac = m.get(3).map(|x| n(3) / 10f64.powi(x.as_str().len() as i32)).unwrap_or(0.0);
            v.push((n(1) * 60.0 + n(2) + frac, if text.is_empty() { "♪".into() } else { text.clone() }));
        }
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Line> = vec![];
    for (t, text) in v {
        if text == "♪" && out.last().is_some_and(|l| l.text == "♪") {
            continue;
        }
        out.push(Line { t: Some(t), text });
    }
    out
}
pub fn parse_plain(s: &str) -> Vec<Line> {
    s.lines().map(|l| Line { t: None, text: l.trim_end().to_string() }).collect()
}

static CLEAN: Lazy<[Regex; 3]> = Lazy::new(|| {
    [
        r"(?i)\s*[\(\[](feat\.?|ft\.?|featuring|with)\s[^\)\]]*[\)\]]",
        r"(?i)\s+-\s+(\d{4}\s+)?(remaster(ed)?|radio edit|single version|mono|stereo)(\s+\d{4})?(\s+version)?\s*$",
        r"(?i)\s*[\(\[](radio edit|remaster(ed)?(\s+\d{4})?|\d{4}\s+remaster(ed)?)[\)\]]",
    ]
    .map(|r| Regex::new(r).expect("re"))
});
pub fn clean_title(t: &str) -> String {
    CLEAN.iter().fold(t.to_string(), |t, r| r.replace_all(&t, "").into_owned()).trim().to_string()
}
fn pick(v: &Value, secs: i64) -> Option<(bool, String)> {
    let one = std::slice::from_ref(v);
    let items = v.as_array().map(|a| a.as_slice()).unwrap_or(one);
    let mut plain = None;
    for i in items {
        let d = i["duration"].as_f64();
        if jbool(i, "instrumental") || (secs > 0 && d.is_some_and(|d| (d - secs as f64).abs() > 4.0)) {
            continue;
        }
        let text = |k| i[k].as_str().filter(|s| !s.trim().is_empty()).map(String::from);
        if let Some(s) = text("syncedLyrics") {
            return Some((true, s));
        }
        plain = plain.or_else(|| text("plainLyrics").map(|t| (false, t)));
    }
    plain
}
/// (с таймкодами?, текст). None — не нашёлся.
pub async fn lrclib(t: &Track) -> ApiResult<Option<(bool, String)>> {
    let title = clean_title(&t.title);
    let Some(artist) = t.artists.first().filter(|a| !a.is_empty() && !title.is_empty()) else { return Ok(None) };
    let secs = (t.seconds()).round() as i64;
    let q = format!("artist_name={}&track_name={}", enc(artist), enc(&title));
    let exact = if secs > 0 { format!("get?{q}&duration={secs}") } else { format!("get?{q}") };
    if let Some(hit) = get(&exact).await?.and_then(|v| pick(&v, secs)) {
        return Ok(Some(hit));
    }
    Ok(get(&format!("search?{q}")).await?.and_then(|v| pick(&v, secs)))
}
async fn get(path: &str) -> ApiResult<Option<Value>> {
    for attempt in 0..2 {
        let r = client()
            .get(route(&format!("https://lrclib.net/api/{path}")))
            .header("User-Agent", concat!("Undertone ", env!("CARGO_PKG_VERSION"), " (https://github.com/Reuz0201/Undertone-app)"))
            .timeout(std::time::Duration::from_secs(12))
            .send()
            .await?;
        match r.status().as_u16() {
            404 => return Ok(None),
            503 if attempt == 0 => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            s if s >= 400 => return Err(ApiError::http(format!("LRCLIB: ошибка {s}"), s)),
            _ => return Ok(r.json().await.ok()),
        }
    }
    Ok(None)
}

/// Перевод всех строк одним запросом: (исходный язык, строки).
pub async fn translate(lines: &[String], target: &str) -> ApiResult<(String, Vec<String>)> {
    let url = route(&format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={target}&dt=t"));
    let r = client().post(url).form(&[("q", lines.join("\n"))]).timeout(std::time::Duration::from_secs(15)).send().await?.error_for_status()?;
    Ok(parse_translation(&r.json().await?, lines.len()))
}
fn parse_translation(v: &Value, n: usize) -> (String, Vec<String>) {
    let text: String = v[0].as_array().into_iter().flatten().filter_map(|s| s[0].as_str()).collect();
    let mut out: Vec<String> = text.replace('\r', "").split('\n').map(|l| l.trim().to_string()).collect();
    out.resize(n, String::new());
    (v[2].as_str().unwrap_or("").to_string(), out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn lrc() {
        let l = parse_lrc("[ar:X]\n[00:12.50][01:02.5]Привет\n[00:20]\n[00:22.00]\n[0:30.123]Пока");
        assert_eq!(l.iter().map(|l| (l.t.unwrap(), l.text.as_str())).collect::<Vec<_>>(), [(12.5, "Привет"), (20.0, "♪"), (30.123, "Пока"), (62.5, "Привет")]);
    }
    #[test]
    fn titles() {
        assert_eq!(clean_title("Song (feat. Somebody) - 2011 Remaster"), "Song");
        assert_eq!(clean_title("Song (Slowed)"), "Song (Slowed)");
    }
    #[test]
    fn best_lyrics_win() {
        let v = json!([{"duration": 300, "syncedLyrics": "x"}, {"duration": 201, "plainLyrics": "p"}, {"duration": 199, "syncedLyrics": "s"}]);
        assert_eq!(pick(&v, 200), Some((true, "s".into())));
        assert_eq!(pick(&json!({"instrumental": true, "plainLyrics": "p"}), 0), None);
    }
    #[test]
    fn translation_keeps_line_count() {
        assert_eq!(parse_translation(&json!([[["Раз\n", "One\n"], ["Два", "Two"]], null, "en"]), 3), ("en".into(), vec!["Раз".into(), "Два".into(), "".into()]));
    }
}
