//! Очередь воспроизведения: перемешивание, повтор, «Далее», бесконечное дополнение волны.
use crate::models::Track;
use rand::seq::SliceRandom;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Source {
    #[default]
    None,
    Wave,
    Liked,
    Search,
    Collection,
}
impl From<u8> for Source {
    fn from(v: u8) -> Self {
        [Source::None, Source::Wave, Source::Liked, Source::Search, Source::Collection].get(v as usize).copied().unwrap_or(Source::Collection)
    }
}

#[derive(Default)]
pub struct Queue {
    items: Vec<Track>,
    order: Vec<usize>,
    pos: Option<usize>,
    pub source: Source,
    pub shuffle: bool,
    /// 0 — нет, 1 — список, 2 — трек.
    pub repeat: u8,
    /// Порядок следующего круга известен заранее: иначе на стыке нечего предзагрузить.
    next_round: Option<Vec<usize>>,
}

impl Queue {
    pub fn set(&mut self, tracks: Vec<Track>, start: usize, source: Source, shuffle: Option<bool>) {
        self.items = tracks;
        self.source = source;
        self.shuffle = shuffle.unwrap_or(self.shuffle) && source != Source::Wave;
        self.next_round = None;
        let start = start.min(self.items.len().saturating_sub(1));
        self.build((!self.items.is_empty()).then_some(start));
    }
    fn build(&mut self, first: Option<usize>) {
        self.order = (0..self.items.len()).collect();
        if self.shuffle {
            self.order.shuffle(&mut rand::thread_rng());
            if let Some(p) = first.and_then(|f| self.order.iter().position(|x| *x == f)) {
                self.order.swap(0, p);
            }
        }
        self.pos = first.and_then(|f| self.order.iter().position(|x| *x == f));
    }
    pub fn clear(&mut self) {
        *self = Queue { shuffle: self.shuffle, repeat: self.repeat, ..Default::default() };
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn current(&self) -> Option<&Track> {
        self.items.get(*self.order.get(self.pos?)?)
    }
    /// Первый ещё не игравший.
    fn ahead(&self) -> usize {
        self.pos.map(|p| p + 1).unwrap_or(0)
    }
    pub fn remaining(&self) -> usize {
        self.order.len() - self.ahead().min(self.order.len())
    }
    pub fn append(&mut self, tracks: Vec<Track>) {
        for t in tracks {
            self.items.push(t);
            self.order.push(self.items.len() - 1);
        }
        self.next_round = None;
    }
    pub fn add_end(&mut self, t: Track) {
        self.append(vec![t]);
        self.pos.get_or_insert(0);
    }
    pub fn insert_next(&mut self, t: Track) {
        let at = self.ahead().min(self.order.len());
        self.items.push(t);
        self.order.insert(at, self.items.len() - 1);
        self.pos.get_or_insert(0);
        self.next_round = None;
    }
    pub fn set_shuffle(&mut self, on: bool) -> bool {
        let on = on && self.source != Source::Wave;
        if on != self.shuffle {
            self.shuffle = on;
            self.next_round = None;
            let cur = self.pos.and_then(|p| self.order.get(p).copied());
            self.build(cur);
        }
        self.shuffle
    }
    fn wraps(&self) -> bool {
        self.repeat != 0 && self.source != Source::Wave
    }
    fn round(&mut self) -> Vec<usize> {
        if !self.shuffle {
            return self.order.clone();
        }
        if let Some(r) = self.next_round.as_ref().filter(|r| r.len() == self.order.len()) {
            return r.clone();
        }
        let mut r = self.order.clone();
        r.shuffle(&mut rand::thread_rng());
        // не начинать круг тем же треком, которым закончился прошлый
        if r.len() > 1 && r.first() == self.order.last() {
            r.swap(0, 1);
        }
        self.next_round = Some(r.clone());
        r
    }
    /// auto — трек доиграл сам: тогда работает «повтор трека».
    pub fn next(&mut self, auto: bool) -> Option<&Track> {
        if self.order.is_empty() || (auto && self.repeat == 2 && self.pos.is_some()) {
            return self.current();
        }
        if self.ahead() < self.order.len() {
            self.pos = Some(self.ahead());
        } else if self.wraps() {
            self.order = self.round();
            self.next_round = None;
            self.pos = Some(0);
        } else {
            return None;
        }
        self.current()
    }
    pub fn prev(&mut self) -> Option<&Track> {
        match self.pos {
            Some(p) if p > 0 => self.pos = Some(p - 1),
            Some(_) if self.repeat == 1 && self.source != Source::Wave => self.pos = Some(self.order.len() - 1),
            _ => {}
        }
        self.current()
    }
    pub fn peek_next(&mut self) -> Option<Track> {
        if self.repeat == 2 {
            return self.current().cloned();
        }
        self.peek_ahead(1).into_iter().next().or_else(|| if self.wraps() { self.current().cloned() } else { None })
    }
    /// До n треков, которые пойдут следом, с переходом на новый круг.
    pub fn peek_ahead(&mut self, n: usize) -> Vec<Track> {
        let mut idx: Vec<usize> = self.order.iter().skip(self.ahead()).take(n).copied().collect();
        if idx.len() < n && self.wraps() {
            let cur = self.pos.map(|p| self.order[p]);
            let left = n - idx.len();
            idx.extend(self.round().into_iter().filter(|i| Some(*i) != cur).take(left));
        }
        idx.into_iter().map(|i| self.items[i].clone()).collect()
    }
    pub fn upcoming(&self, max: usize) -> Vec<Track> {
        self.order.iter().skip(self.ahead()).take(max).map(|i| self.items[*i].clone()).collect()
    }
    /// Кусок вокруг текущего трека — для сохранения сессии. (треки, место текущего)
    pub fn snapshot(&self, before: usize, after: usize) -> (Vec<Track>, usize) {
        let Some(p) = self.pos else { return (vec![], 0) };
        let from = p.saturating_sub(before);
        (self.order[from..(p + after + 1).min(self.order.len())].iter().map(|i| self.items[*i].clone()).collect(), p - from)
    }
    pub fn played_ids(&self) -> Vec<String> {
        self.order.iter().take(self.ahead()).map(|i| self.items[*i].like_id()).collect()
    }
    /// Перепрыгнуть на steps вперёд (клик по «Далее»).
    pub fn skip_ahead(&mut self, steps: usize) -> Option<&Track> {
        let p = self.pos.map(|p| p + steps).unwrap_or(steps.checked_sub(1)?);
        if steps == 0 || p >= self.order.len() {
            return None;
        }
        self.pos = Some(p);
        self.current()
    }
    pub fn remove_upcoming(&mut self, offset: usize) -> bool {
        let p = self.ahead() + offset;
        let ok = p < self.order.len();
        if ok {
            self.order.remove(p);
            self.next_round = None;
        }
        ok
    }
    pub fn move_upcoming(&mut self, from: usize, to: usize) -> bool {
        let n = self.remaining();
        if from >= n || to >= n || from == to {
            return false;
        }
        let a = self.ahead();
        let x = self.order.remove(a + from);
        self.order.insert(a + to, x);
        self.next_round = None;
        true
    }
    pub fn clear_upcoming(&mut self) {
        self.order.truncate(self.ahead());
        self.next_round = None;
    }
    pub fn replace_upcoming(&mut self, tracks: Vec<Track>) {
        self.clear_upcoming();
        self.append(tracks);
    }
    /// Убрать ещё не игравшие с этим id («Не нравится»).
    pub fn remove_id(&mut self, id: &str) {
        let a = self.ahead();
        let (items, mut p) = (&self.items, 0);
        self.order.retain(|i| {
            p += 1;
            p <= a || items[*i].id != id
        });
        self.next_round = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(ids: &str) -> Vec<Track> {
        ids.chars().map(|c| Track { id: c.to_string(), ..Default::default() }).collect()
    }
    fn s(v: Vec<Track>) -> String {
        v.into_iter().map(|t| t.id).collect()
    }
    fn q(ids: &str, start: usize) -> Queue {
        let mut q = Queue::default();
        q.set(v(ids), start, Source::Collection, Some(false));
        q
    }
    #[test]
    fn walks_and_stops() {
        let mut q = q("abc", 1);
        assert_eq!(q.next(true).unwrap().id, "c");
        assert!(q.next(true).is_none());
        assert_eq!(q.prev().unwrap().id, "b");
    }
    #[test]
    fn repeat_one_only_when_auto() {
        let mut q = q("ab", 0);
        q.repeat = 2;
        assert_eq!(q.next(true).unwrap().id, "a");
        assert_eq!(q.next(false).unwrap().id, "b");
        assert_eq!(q.peek_next().unwrap().id, "b");
    }
    #[test]
    fn shuffled_round_is_known_in_advance() {
        let mut q = q("abcdefgh", 0);
        q.set_shuffle(true);
        q.repeat = 1;
        assert_eq!(q.current().unwrap().id, "a");
        for _ in 0..40 {
            let next = q.peek_next().unwrap().id;
            assert_eq!(q.next(true).unwrap().id, next);
        }
    }
    #[test]
    fn editing_upcoming() {
        let mut q = q("abcde", 1);
        q.insert_next(v("X").remove(0));
        q.add_end(v("Y").remove(0));
        assert_eq!(s(q.upcoming(9)), "XcdeY");
        assert!(q.move_upcoming(0, 3) && q.remove_upcoming(1) && !q.remove_upcoming(9));
        assert_eq!(s(q.upcoming(9)), "ceXY");
        assert_eq!(q.skip_ahead(2).unwrap().id, "e");
        q.replace_upcoming(v("kl"));
        q.remove_id("k");
        assert_eq!(s(q.upcoming(9)), "l");
        let (t, i) = q.snapshot(1, 1);
        assert_eq!((s(t), i), ("cel".into(), 1));
    }
    #[test]
    fn empty_queue_is_safe() {
        let mut q = Queue::default();
        assert!(q.next(false).is_none() && q.prev().is_none() && q.peek_next().is_none() && q.skip_ahead(1).is_none());
        q.add_end(v("a").remove(0));
        assert_eq!(q.current().unwrap().id, "a");
    }
}
