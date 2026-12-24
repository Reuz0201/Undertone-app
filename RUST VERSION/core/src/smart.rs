//! «Подборки»: умные плейлисты по правилам, считаются заново при каждом открытии.
use crate::models::{Origin, Track};
use crate::store::PlayStats;
use chrono::{DateTime, Local};
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};
use std::collections::{HashMap, HashSet};

macro_rules! num_enum {
    ($n:ident { $($v:ident),* }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
        #[repr(u8)]
        pub enum $n { #[default] $($v),* }
    };
}
num_enum!(Source { Liked, Played, Local, All });
num_enum!(DayPart { Any, Night, Morning, Day, Evening });
num_enum!(Sort { Random, MostPlayed, RecentlyPlayed, LongAgo, Newest });

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SmartPlaylist {
    pub id: String,
    pub name: String,
    pub source: Source,
    pub not_played_days: i64,
    pub min_plays: i64,
    pub played_within_days: i64,
    pub day_part: DayPart,
    pub artist_contains: String,
    pub sort: Sort,
    pub limit: usize,
}
impl Default for SmartPlaylist {
    fn default() -> Self {
        SmartPlaylist {
            id: format!("{:010x}", rand::random::<u64>() >> 24),
            name: "Новая подборка".into(),
            source: Source::Liked,
            not_played_days: 0,
            min_plays: 0,
            played_within_days: 0,
            day_part: DayPart::Any,
            artist_contains: String::new(),
            sort: Sort::Random,
            limit: 50,
        }
    }
}

pub fn defaults() -> Vec<SmartPlaylist> {
    let d = SmartPlaylist::default;
    vec![
        SmartPlaylist { name: "Забытые лайки".into(), not_played_days: 30, ..d() },
        SmartPlaylist { name: "На повторе".into(), source: Source::Played, played_within_days: 14, min_plays: 3, sort: Sort::MostPlayed, limit: 40, ..d() },
        SmartPlaylist { name: "Ночное".into(), source: Source::All, day_part: DayPart::Night, min_plays: 2, sort: Sort::MostPlayed, ..d() },
        SmartPlaylist { name: "Свежие лайки".into(), sort: Sort::Newest, ..d() },
    ]
}

fn in_part(h: usize, p: DayPart) -> bool {
    match p {
        DayPart::Any => true,
        DayPart::Night => !(5..23).contains(&h),
        DayPart::Morning => (5..11).contains(&h),
        DayPart::Day => (11..18).contains(&h),
        DayPart::Evening => (18..23).contains(&h),
    }
}

/// liked — свежие первыми. Одно и то же зерно — один и тот же «случайный» порядок.
pub fn evaluate(r: &SmartPlaylist, liked: &[Track], local: &[Track], stats: &PlayStats, now: DateTime<Local>, seed: u64) -> Vec<Track> {
    let rank: HashMap<&str, usize> = liked.iter().enumerate().map(|(i, t)| (t.id.as_str(), i)).collect();
    let played = stats.tracks.values().map(|s| &s.track);
    let pool: Vec<&Track> = match r.source {
        Source::Liked => liked.iter().collect(),
        Source::Played => played.collect(),
        Source::Local => local.iter().collect(),
        Source::All => liked.iter().chain(local).chain(played).collect(),
    };
    let artist = r.artist_contains.trim().to_lowercase();
    let mut seen = HashSet::new();
    let mut list: Vec<_> = pool
        .into_iter()
        .filter(|t| !t.id.is_empty() && t.available && seen.insert(t.id.as_str()))
        .filter_map(|t| {
            let s = stats.tracks.get(&t.id);
            let days = s.map(|s| (now - s.last).num_days());
            let ok = (r.not_played_days == 0 || days.is_none_or(|d| d >= r.not_played_days))
                && (r.played_within_days == 0 || days.is_some_and(|d| d <= r.played_within_days))
                && s.map(|s| s.plays).unwrap_or(0) >= r.min_plays
                && (artist.is_empty() || t.artists_text().to_lowercase().contains(&artist))
                && (r.day_part == DayPart::Any
                    || s.and_then(|s| s.hour_counts.as_ref()).is_some_and(|h| {
                        // «ночное» — если больше половины прослушиваний пришлось на это время
                        let part: i64 = h.iter().enumerate().filter(|(i, _)| in_part(*i, r.day_part)).map(|x| *x.1).sum();
                        part > 0 && part * 2 >= h.iter().sum::<i64>()
                    }));
            ok.then_some((t, s))
        })
        .collect();
    // порядок в HashMap случаен — сначала приводим к постоянному
    list.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    match r.sort {
        Sort::Random => list.shuffle(&mut StdRng::seed_from_u64(seed)),
        Sort::MostPlayed => list.sort_by_key(|x| std::cmp::Reverse(x.1.map(|s| (s.plays, s.last)))),
        Sort::RecentlyPlayed => list.sort_by_key(|x| std::cmp::Reverse(x.1.map(|s| s.last))),
        Sort::LongAgo => list.sort_by_key(|x| x.1.map(|s| s.last)),
        Sort::Newest => list.sort_by_key(|x| rank.get(x.0.id.as_str()).copied().unwrap_or(usize::MAX)),
    }
    list.into_iter().take(r.limit.clamp(1, 500)).map(|x| x.0.clone()).collect()
}

/// «Микс компании»: общее + понемногу от каждого друга + чуть своего. Один день — один микс у всех.
pub fn company_mix(mine: &[String], friends: &[Vec<String>], size: usize, seed: u64) -> (Vec<String>, usize, usize) {
    use crate::models::bare_id;
    let mut rng = StdRng::seed_from_u64(seed);
    let mut full: HashMap<&str, &String> = HashMap::new();
    let mut fans: HashMap<&str, usize> = HashMap::new();
    for l in std::iter::once(mine).chain(friends.iter().map(|f| f.as_slice())) {
        let mut once = HashSet::new();
        for like in l {
            let id = bare_id(like);
            if once.insert(id) {
                full.entry(id).or_insert(like);
                *fans.entry(id).or_default() += 1;
            }
        }
    }
    let mut used: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = vec![];
    let mut take = |id: &str, out: &mut Vec<String>| {
        if let Some((k, v)) = full.get_key_value(id) {
            if used.insert(k) {
                out.push(v.to_string());
            }
        }
    };
    let mut shared: Vec<&str> = fans.iter().filter(|f| *f.1 >= 2).map(|f| *f.0).collect();
    shared.sort();
    shared.shuffle(&mut rng);
    shared.sort_by_key(|i| std::cmp::Reverse(fans[i]));
    for id in shared.into_iter().take(size * 2 / 5) {
        take(id, &mut out);
    }
    let common = out.len();
    let own: HashSet<&str> = mine.iter().map(|l| bare_id(l)).collect();
    let mut pools: Vec<Vec<&str>> = friends
        .iter()
        .map(|f| {
            let mut v: Vec<&str> = f.iter().map(|l| bare_id(l)).filter(|i| !own.contains(i)).collect();
            v.sort();
            v.dedup();
            v.shuffle(&mut rng);
            v
        })
        .collect();
    while out.len() < size * 17 / 20 && pools.iter().any(|p| !p.is_empty()) {
        for p in &mut pools {
            if out.len() < size * 17 / 20 {
                if let Some(id) = p.pop() {
                    take(id, &mut out);
                }
            }
        }
    }
    let theirs = out.len() - common;
    let mut rest: Vec<&str> = own.into_iter().collect();
    rest.sort();
    rest.shuffle(&mut rng);
    for id in rest {
        if out.len() >= size {
            break;
        }
        take(id, &mut out);
    }
    out.shuffle(&mut rng);
    (out, common, theirs)
}

pub fn is_local(t: &Track) -> bool {
    t.origin() == Origin::Local
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(id: &str) -> Track {
        Track { id: id.into(), artists: vec![format!("Артист {id}")], ..Default::default() }
    }
    #[test]
    fn rules_filter_and_sort() {
        let now = Local::now();
        let mut st = PlayStats::default();
        for (id, n, ago) in [("a", 5, 2), ("b", 1, 40), ("c", 3, 5)] {
            for _ in 0..n {
                st.count(&t(id), now - chrono::Duration::days(ago));
            }
        }
        let liked = [t("a"), t("b"), t("c"), t("d")];
        let ids = |r: &SmartPlaylist| evaluate(r, &liked, &[], &st, now, 1).into_iter().map(|t| t.id).collect::<Vec<_>>();
        let d = SmartPlaylist::default;
        assert_eq!(ids(&SmartPlaylist { played_within_days: 14, min_plays: 3, sort: Sort::MostPlayed, ..d() }), ["a", "c"]);
        let mut forgotten = ids(&SmartPlaylist { not_played_days: 30, ..d() });
        forgotten.sort();
        assert_eq!(forgotten, ["b", "d"]);
        assert_eq!(ids(&SmartPlaylist { sort: Sort::Newest, limit: 2, ..d() }), ["a", "b"]);
        assert_eq!(ids(&SmartPlaylist { artist_contains: "артист C".to_lowercase(), ..d() }), ["c"]);
        assert_eq!(ids(&d()), ids(&d()));
    }
    #[test]
    fn dotnet_rule_is_understood() {
        let r: SmartPlaylist = serde_json::from_str(r#"{"Id":"x","Name":"N","Source":3,"DayPart":1,"Sort":1,"Limit":10}"#).unwrap();
        assert_eq!((r.source, r.day_part, r.sort), (Source::All, DayPart::Night, Sort::MostPlayed));
    }
    #[test]
    fn mix_is_same_for_everyone_with_same_seed() {
        let v = |r: std::ops::Range<i32>| r.map(|i| format!("{i}:1")).collect::<Vec<_>>();
        let (a, common, theirs) = company_mix(&v(0..40), &[v(30..80), v(35..90)], 50, 7);
        assert_eq!(a, company_mix(&v(0..40), &[v(30..80), v(35..90)], 50, 7).0);
        assert_eq!(a.len(), 50);
        assert!(common >= 10 && theirs > 0);
        assert_eq!(a.iter().collect::<HashSet<_>>().len(), 50);
    }
}
