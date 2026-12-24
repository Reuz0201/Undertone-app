//! «Итоги» месяца, года и за всё время. Месяц и год — точно по журналу, «всё время» — по статистике.
use crate::models::Track;
use crate::store::{PlayEvent, PlayStats, MIN_SECONDS};
use crate::util::plural;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Period {
    pub id: String,
    pub title: String,
}
const MONTHS: [&str; 12] = ["Январь", "Февраль", "Март", "Апрель", "Май", "Июнь", "Июль", "Август", "Сентябрь", "Октябрь", "Ноябрь", "Декабрь"];
pub fn month(y: i32, m: u32) -> Period {
    Period { id: format!("m{y}-{m:02}"), title: format!("{} {y}", MONTHS[(m as usize - 1) % 12]) }
}
pub fn year(y: i32) -> Period {
    Period { id: format!("y{y}"), title: format!("{y} год") }
}
/// Границы периода по его id; None — всё время.
pub fn range(id: &str) -> Option<(DateTime<Local>, DateTime<Local>)> {
    let day = |y, m| NaiveDate::from_ymd_opt(y, m, 1)?.and_hms_opt(0, 0, 0).and_then(|d| Local.from_local_datetime(&d).earliest());
    if let Some(y) = id.strip_prefix('y') {
        let y: i32 = y.parse().ok()?;
        return Some((day(y, 1)?, day(y + 1, 1)?));
    }
    let (y, m) = id.strip_prefix('m')?.split_once('-')?;
    let (y, m): (i32, u32) = (y.parse().ok()?, m.parse().ok()?);
    Some((day(y, m)?, if m == 12 { day(y + 1, 1)? } else { day(y, m + 1)? }))
}
/// Какие периоды есть в журнале: свежие первыми.
pub fn periods(log: &[PlayEvent]) -> Vec<Period> {
    let mut m: Vec<(i32, u32)> = log.iter().map(|e| (e.at.year(), e.at.month())).collect::<HashSet<_>>().into_iter().collect();
    m.sort_by(|a, b| b.cmp(a));
    let mut y: Vec<i32> = m.iter().map(|x| x.0).collect();
    y.dedup();
    let mut out: Vec<Period> = y.into_iter().map(year).collect();
    out.push(Period { id: "all".into(), title: "Всё время".into() });
    out.extend(m.into_iter().take(18).map(|(y, m)| month(y, m)));
    out
}

#[derive(Clone, Serialize)]
pub struct TopTrack {
    pub track: Track,
    pub plays: i64,
    pub minutes: i64,
}
#[derive(Clone, Serialize)]
pub struct TopArtist {
    pub name: String,
    pub plays: i64,
    pub minutes: i64,
    pub track: Track,
}
#[derive(Clone, Default, Serialize)]
pub struct Recap {
    pub minutes: i64,
    pub plays: i64,
    pub tracks: usize,
    pub artists: usize,
    pub new_tracks: usize,
    pub top_tracks: Vec<TopTrack>,
    pub top_artists: Vec<TopArtist>,
    /// Минуты по часам суток.
    pub hours: Vec<i64>,
    pub best_day: Option<String>,
    pub best_day_minutes: i64,
    pub streak: usize,
    pub active_days: usize,
    /// false — «всё время»: дни неизвестны, минуты примерные.
    pub exact: bool,
    pub chronotype: (String, String),
    pub taste: (String, String),
    pub compare: String,
}

pub fn build(id: &str, log: &[PlayEvent], stats: &PlayStats) -> Recap {
    let mut r = match range(id) {
        Some(range) => from_log(log, range, stats),
        None => from_stats(stats),
    };
    r.chronotype = chronotype(&r.hours);
    r.taste = taste(&r);
    r.compare = compare(r.minutes);
    r
}
fn from_log(log: &[PlayEvent], (from, to): (DateTime<Local>, DateTime<Local>), stats: &PlayStats) -> Recap {
    let ev: Vec<&PlayEvent> = log.iter().filter(|e| e.at >= from && e.at < to && e.seconds >= MIN_SECONDS).collect();
    let mut hours = vec![0i64; 24];
    let mut by: HashMap<&str, (i64, i64)> = HashMap::new();
    let mut days: HashMap<NaiveDate, i64> = HashMap::new();
    for e in &ev {
        let t = by.entry(&e.id).or_default();
        t.0 += 1;
        t.1 += e.seconds;
        *days.entry(e.at.date_naive()).or_default() += e.seconds;
        // длинный трек, начатый в 23:58, большей частью звучит уже в следующем часе
        let (mut at, mut left) = (e.at, e.seconds);
        while left > 0 {
            let chunk = left.min(3600 - (at.minute() * 60 + at.second()) as i64).max(1);
            hours[at.hour() as usize] += chunk;
            left -= chunk;
            at += Duration::seconds(chunk);
        }
    }
    let list: Vec<TopTrack> = by
        .iter()
        .filter_map(|(id, (p, s))| Some(TopTrack { track: stats.tracks.get(*id)?.track.clone(), plays: *p, minutes: (*s as f64 / 60.0).round() as i64 }))
        .collect();
    let best = days.iter().max_by_key(|d| (*d.1, std::cmp::Reverse(*d.0)));
    Recap {
        minutes: ev.iter().map(|e| e.seconds).sum::<i64>() / 60,
        plays: ev.len() as i64,
        tracks: by.len(),
        artists: artists(&list),
        new_tracks: by.keys().filter(|id| stats.tracks.get(**id).is_some_and(|s| s.first >= from && s.first < to)).count(),
        hours: hours.into_iter().map(|s| s / 60).collect(),
        best_day: best.map(|d| d.0.format("%Y-%m-%d").to_string()),
        best_day_minutes: best.map(|d| d.1 / 60).unwrap_or(0),
        streak: streak(days.keys().copied().collect()),
        active_days: days.len(),
        exact: true,
        top_artists: rank_artists(&list),
        top_tracks: rank_tracks(list),
        ..Default::default()
    }
}
fn from_stats(stats: &PlayStats) -> Recap {
    let mins = |t: &Track, n: i64| (n as f64 * t.seconds() / 60.0).round() as i64;
    let list: Vec<TopTrack> = stats.tracks.values().filter(|s| s.plays > 0).map(|s| TopTrack { track: s.track.clone(), plays: s.plays, minutes: mins(&s.track, s.plays) }).collect();
    let mut hours = vec![0; 24];
    for s in stats.tracks.values() {
        for (i, n) in s.hour_counts.iter().flatten().take(24).enumerate() {
            hours[i] += mins(&s.track, *n);
        }
    }
    Recap {
        minutes: list.iter().map(|t| t.minutes).sum(),
        plays: list.iter().map(|t| t.plays).sum(),
        tracks: list.len(),
        artists: artists(&list),
        new_tracks: list.len(),
        hours,
        top_artists: rank_artists(&list),
        top_tracks: rank_tracks(list),
        ..Default::default()
    }
}
fn artists(l: &[TopTrack]) -> usize {
    l.iter().flat_map(|t| &t.track.artists).map(|a| a.to_lowercase()).collect::<HashSet<_>>().len()
}
fn rank_tracks(mut l: Vec<TopTrack>) -> Vec<TopTrack> {
    l.sort_by(|a, b| (b.plays, b.minutes).cmp(&(a.plays, a.minutes)).then_with(|| a.track.title.cmp(&b.track.title)));
    l.truncate(5);
    l
}
/// Артисты — по минутам; у трека на двоих минуты идут обоим.
fn rank_artists(l: &[TopTrack]) -> Vec<TopArtist> {
    let mut m: HashMap<String, (TopArtist, i64)> = HashMap::new();
    for t in l {
        for a in &t.track.artists {
            let e = m.entry(a.to_lowercase()).or_insert_with(|| (TopArtist { name: a.clone(), plays: 0, minutes: 0, track: t.track.clone() }, 0));
            e.0.plays += t.plays;
            e.0.minutes += t.minutes;
            if t.plays > e.1 {
                e.1 = t.plays;
                e.0.track = t.track.clone();
            }
        }
    }
    let mut v: Vec<TopArtist> = m.into_values().map(|x| x.0).collect();
    v.sort_by(|a, b| (b.minutes, b.plays).cmp(&(a.minutes, a.plays)).then_with(|| a.name.cmp(&b.name)));
    v.truncate(5);
    v
}
fn streak(mut d: Vec<NaiveDate>) -> usize {
    d.sort();
    let (mut best, mut run) = (0, 0);
    for (i, x) in d.iter().enumerate() {
        run = if i > 0 && (*x - d[i - 1]).num_days() == 1 { run + 1 } else { 1 };
        best = best.max(run);
    }
    best
}
fn chronotype(h: &[i64]) -> (String, String) {
    // середина самого музыкального трёхчасового окна
    let peak = (0..24).rev().max_by_key(|i| h[(i + 23) % 24] + h[*i] + h[(i + 1) % 24]).unwrap_or(0);
    let (a, b) = match peak {
        5..=10 => ("Жаворонок", "Твоя музыка просыпается вместе с тобой — больше всего ты слушаешь утром."),
        11..=16 => ("Дневной слушатель", "Музыка — твой саундтрек к делам: пик приходится на день."),
        17..=22 => ("Вечерний мечтатель", "Вечер — твоё время: больше всего музыки после пяти."),
        _ => ("Ночная сова", "Пока все спят, у тебя играет музыка. Пик — глубокой ночью."),
    };
    (a.into(), b.into())
}
fn taste(r: &Recap) -> (String, String) {
    if r.tracks == 0 {
        return Default::default();
    }
    let rep = r.plays as f64 / r.tracks as f64;
    if rep >= 3.0 {
        return ("Однолюб".into(), format!("В среднем каждый трек звучал {} раза. Нашёл своё — и на повтор.", num(rep)));
    }
    if r.exact && r.new_tracks * 10 >= r.tracks * 6 {
        let n = r.new_tracks as i64;
        return ("Исследователь".into(), format!("{n} {} ты услышал впервые. Вечно в поиске нового.", plural(n, "трек", "трека", "треков")));
    }
    ("Золотая середина".into(), "Любимое на повторе, но и новому место находится.".into())
}
fn num(x: f64) -> String {
    let s = format!("{x:.1}");
    s.strip_suffix(".0").unwrap_or(&s).replace('.', ",")
}
fn compare(m: i64) -> String {
    let h = m as f64 / 60.0;
    if h >= 48.0 {
        format!("Это {} суток без перерыва.", num(h / 24.0))
    } else if h >= 3.0 {
        let n = (h / 2.2).round() as i64;
        format!("Это примерно {n} {} подряд.", plural(n, "фильм", "фильма", "фильмов"))
    } else if m >= 1 {
        let n = (m / 4).max(1);
        format!("Это {n} {} по 4 минуты.", plural(n, "трек", "трека", "треков"))
    } else {
        "Всё только начинается.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(s: &str) -> DateTime<Local> {
        crate::util::dotnet_time::parse(s).unwrap()
    }
    #[test]
    fn month_is_counted_from_log() {
        let mut st = PlayStats::default();
        for id in ["1", "2"] {
            st.count(&Track { id: id.into(), title: id.into(), artists: vec!["A".into()], duration_ms: 180_000, ..Default::default() }, at("2026-10-05T10:00:00"));
        }
        let e = |d: &str, id: &str, s| PlayEvent { at: at(d), id: id.into(), seconds: s };
        let log = [
            e("2026-09-30T23:00:00", "1", 200),
            e("2026-10-05T23:58:00", "1", 240),
            e("2026-10-06T12:00:00", "1", 180),
            e("2026-10-07T12:00:00", "2", 180),
            e("2026-10-07T13:00:00", "2", 10),
            e("2026-10-20T13:00:00", "2", 60),
        ];
        let r = build("m2026-10", &log, &st);
        assert_eq!((r.plays, r.minutes, r.tracks, r.streak, r.active_days, r.new_tracks), (4, 11, 2, 3, 4, 2));
        assert_eq!((r.hours[23], r.hours[0]), (2, 2));
        assert_eq!((r.top_tracks[0].track.id.as_str(), r.top_artists[0].minutes), ("1", 11));
        assert_eq!(r.best_day.as_deref(), Some("2026-10-05"));
        assert!(build("all", &log, &st).plays == 2 && build("y2025", &log, &st).plays == 0);
        assert_eq!(periods(&log).iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["y2026", "all", "m2026-10", "m2026-09"]);
        assert_eq!(month(2026, 12).title, "Декабрь 2026");
        assert!(range("m2026-12").unwrap().1 == at("2027-01-01T00:00:00"));
    }
}
