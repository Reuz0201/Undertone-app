//! Друзья, комната «Слушать вместе», микс компании, Discord и пульт с телефона.
use super::*;
use crate::friends::{self, FriendsEvent, Presence, RoomEvent};
use crate::remote::{self, Handler, Request, Response};
use crate::smart;

const ROOM_QUEUE: usize = 20;
pub const REACTIONS: [&str; 6] = ["fire", "heart", "laugh", "mind", "clap", "skull"];

fn names(v: &[Presence]) -> String {
    let n: Vec<String> = v.iter().map(|p| public_name(&p.name)).collect();
    if n.len() <= 3 { n.join(", ") } else { format!("{} и ещё {}", n[..3].join(", "), n.len() - 3) }
}

impl App {
    pub(crate) fn my_name(&self) -> String {
        let s = self.st.lock();
        let n = s.settings.friends_name.trim();
        if !n.is_empty() {
            return n.into();
        }
        s.account.as_ref().map(|a| public_name(if a.name.is_empty() { &a.login } else { &a.name })).filter(|n| !n.is_empty()).unwrap_or_else(|| "Друг".into())
    }
    fn feed(&self) -> Option<Arc<Friends>> {
        self.st.lock().friends.clone()
    }
    pub(crate) fn apply_friends(self: &Arc<Self>) {
        self.leave_room(false);
        let (old, start) = {
            let mut s = self.st.lock();
            if s.settings.friends_member_id.is_empty() {
                s.settings.friends_member_id = hex::encode(rand::random::<[u8; 8]>());
            }
            if s.settings.friends_enabled && !friends::valid_code(&s.settings.friends_code) {
                s.settings.friends_code = friends::new_code();
            }
            let on = s.settings.friends_enabled && s.account.is_some();
            s.friends_sent = Default::default();
            (s.friends.take(), on.then(|| (s.settings.friends_code.clone(), s.settings.friends_member_id.clone())))
        };
        self.save_later(SAVE_SETTINGS);
        if let Some(f) = old {
            f.close();
        }
        if let Some((code, id)) = start {
            let w = Arc::downgrade(self);
            let f = Friends::start(&code, &id, &self.my_name(), move |e| {
                if let Some(a) = w.upgrade() {
                    a.friends_event(e);
                }
            });
            self.st.lock().friends = Some(f);
            friends::sync_time();
            self.publish_likes(true);
            self.publish_now();
        }
        self.changed(FRIENDS);
    }
    fn friends_event(self: &Arc<Self>, e: FriendsEvent) {
        match e {
            FriendsEvent::Changed | FriendsEvent::Likes => {}
            FriendsEvent::Room(r) => {
                if self.st.lock().room.inside {
                    self.apply_room(&r, false);
                    self.changed(QUEUE);
                }
            }
            FriendsEvent::Event(e) => self.room_event(e),
        }
        self.changed(FRIENDS);
    }
    /// Друзьям и Discord — только когда правда что-то поменялось.
    pub(crate) fn publish_presence(&self, np: &NowPlaying) {
        let name = self.my_name();
        let mut s = self.st.lock();
        let id = np.track.as_ref().map(|t| t.id.as_str()).unwrap_or("");
        // момент начала трека, округлённый до 2 с: перемотка его меняет, обычная игра — нет
        let start = if np.playing { (unix_ms() - (np.position * 1000.0) as i64) / 2000 } else { 0 };
        let key = format!("{id}|{}|{start}", np.playing);
        if s.discord_key.rsplit_once('|').map(|x| x.0) != key.rsplit_once('|').map(|x| x.0) || (s.discord_key != key && !near(&s.discord_key, start)) {
            s.discord_key = key;
            if let Some(d) = &s.discord {
                d.set(np.track.as_ref(), np.playing, np.position, np.duration);
            }
        }
        let inside = s.room.inside;
        let key = format!("{id}|{}|{name}|{inside}", np.playing);
        let old = s.friends_sent.1.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) && (np.playing || inside);
        if s.friends_sent.0 == key && !old {
            return;
        }
        let Some(f) = s.friends.clone() else { return };
        s.friends_sent = (key, Some(Instant::now()));
        drop(s);
        let t = np.track.clone().unwrap_or_default();
        f.publish(Presence {
            name,
            playing: np.playing,
            cover: t.cover_uri.clone().filter(|c| !c.starts_with("local")),
            title: t.full_title(),
            artists: if t.artists.is_empty() { String::new() } else { t.artists_text() },
            track_id: t.id,
            album_id: t.album_id,
            in_room: inside,
            ..Default::default()
        });
    }
    pub(crate) fn publish_likes(&self, force: bool) {
        let name = self.my_name();
        let mut s = self.st.lock();
        let Some(f) = s.friends.clone() else { return };
        if s.liked.is_empty() || (!force && s.likes_sent.is_some_and(|t| t.elapsed() < Duration::from_secs(2))) {
            return;
        }
        s.likes_sent = Some(Instant::now());
        let ids = s.liked.iter().take(300).map(|t| t.like_id()).collect();
        drop(s);
        f.publish_likes(&name, ids);
    }
    pub(crate) async fn tick_social(self: &Arc<Self>, n: u64) {
        let (feed, inside, playing) = {
            let s = self.st.lock();
            (s.friends.clone(), s.room.inside, s.playing)
        };
        let Some(f) = feed else { return };
        if n % if playing { 80 } else { 3 } == 0 {
            self.publish_now();
        }
        // раз в 4 секунды напоминаем состояние комнаты: пропустивший команду догонит
        if !inside || n % if playing { 16 } else { 4 } != 0 {
            return;
        }
        f.republish_room();
        let skip = {
            let mut s = self.st.lock();
            if s.room.pending.as_ref().is_some_and(|p| p.1.elapsed() > Duration::from_secs(25)) {
                s.room.pending = None;
            }
            s.buffering || s.room.pending.is_some() || s.room.wait_end_of.is_some()
        };
        if let Some(r) = f.room().filter(|r| r.active && !skip) {
            self.align(&r, false);
        }
        self.changed(FRIENDS);
    }

    // ────────── комната ──────────

    /// Кто сейчас держит управление, если не мы.
    pub(crate) fn locked_by(&self, s: &St) -> Option<String> {
        let f = s.friends.as_ref().filter(|_| s.room.inside)?;
        let r = f.room().filter(|r| r.active && r.host_only && r.host != f.member)?;
        // хозяин ушёл — замок снимается сам
        f.in_room().iter().any(|p| p.member == r.host).then(|| public_name(&r.host_name))
    }
    pub(crate) fn room_blocks(&self) -> bool {
        let by = { self.locked_by(&self.st.lock()) };
        if let Some(n) = &by {
            self.toast(format!("Сейчас управляет {n}, но можно предложить трек"), 3.0);
        }
        by.is_some()
    }
    pub(crate) fn suggest_instead(&self, t: &Track) -> bool {
        let (by, feed) = {
            let s = self.st.lock();
            (self.locked_by(&s), s.friends.clone())
        };
        let (Some(n), Some(f)) = (by, feed) else { return false };
        f.publish_event(RoomEvent { kind: "suggest".into(), name: self.my_name(), track: Some(t.clone()), ..Default::default() });
        self.toast(format!("Предложил «{}», {n} добавит в очередь", t.full_title()), 3.0);
        true
    }
    pub fn join_room(self: &Arc<Self>) {
        let Some(f) = self.feed() else { return self.toast("Сначала включи ленту друзей в настройках", 3.0) };
        friends::sync_time();
        {
            let mut s = self.st.lock();
            s.room = RoomState { inside: true, ..Default::default() };
        }
        self.forget_prepared(); // кроссфейд в комнате выключен: у всех трек меняется в одну секунду
        self.apply_audio();
        let others = f.in_room();
        match f.room().filter(|r| r.active && (!others.is_empty() || f.room_alive())) {
            Some(r) => {
                self.apply_room(&r, true);
                self.toast(if others.is_empty() { "Ты в комнате".into() } else { format!("Ты в комнате с {}", names(&others)) }, 3.0);
            }
            None => {
                self.room_publish();
                let any = self.st.lock().queue.current().is_some();
                self.toast(if any { "Комната открыта, друзья могут присоединиться" } else { "Комната открыта. Включи что-нибудь, и друзья услышат то же" }, 3.5);
            }
        }
        self.changed(FRIENDS | STATE | QUEUE);
        self.tick_note.notify_one();
    }
    pub fn leave_room(self: &Arc<Self>, announce: bool) {
        let feed = {
            let mut s = self.st.lock();
            if !s.room.inside {
                return;
            }
            s.room = RoomState::default();
            s.friends.clone()
        };
        self.apply_audio();
        // уходим последними — закрываем комнату
        if let Some(f) = feed.filter(|f| f.in_room().is_empty()) {
            let now = friends::time_now_ms();
            f.publish_room(Room { seq: now, at: now, by_name: self.my_name(), ..Default::default() });
        }
        if announce {
            self.toast("Ты вышел из комнаты, дальше играет только у тебя", 3.0);
        }
        self.changed(FRIENDS | STATE | QUEUE);
    }
    pub fn host_only(self: &Arc<Self>, on: bool) {
        let Some(f) = self.feed() else { return };
        let Some(r) = f.room().filter(|r| r.host.is_empty() || r.host == f.member) else { return };
        self.publish_room_as(Some(Room { host_only: on, ..r }));
        self.toast(if on { "Теперь управляешь только ты, друзья предлагают треки" } else { "Управлять снова могут все" }, 3.0);
    }
    /// Своё действие → всем в комнате.
    pub(crate) fn room_publish(self: &Arc<Self>) {
        self.publish_room_as(None)
    }
    fn publish_room_as(self: &Arc<Self>, base: Option<Room>) {
        let feed = {
            let s = self.st.lock();
            if !s.room.inside || s.room.applying {
                return;
            }
            s.friends.clone()
        };
        let Some(f) = feed else { return };
        let prev = base.or_else(|| f.room()).filter(|r| r.active);
        let locked = { self.locked_by(&self.st.lock()) };
        if let (Some(n), Some(r)) = (locked, &prev) {
            // управляет только хозяин — возвращаем как в комнате
            self.toast(format!("Сейчас управляет {n}, но можно предложить трек"), 3.0);
            return self.apply_room(r, true);
        }
        let name = self.my_name();
        let now = friends::time_now_ms();
        let room = {
            let mut s = self.st.lock();
            s.room.wait_end_of = None;
            let track = s.queue.current().cloned();
            let queue = s.queue.upcoming(ROOM_QUEUE);
            let added = added_map(prev.as_ref(), track.as_ref(), &queue, &mut s.room.suggested, &name);
            let hosted = prev.as_ref().filter(|p| !p.host.is_empty());
            Room {
                seq: now,
                at: now,
                by_name: name.clone(),
                active: true,
                playing: s.has_media && s.playing,
                position: self.position_of(&s),
                host: hosted.map(|p| p.host.clone()).unwrap_or_else(|| f.member.clone()),
                host_name: hosted.map(|p| p.host_name.clone()).unwrap_or(name),
                host_only: prev.as_ref().is_some_and(|p| p.host_only),
                track,
                queue,
                added,
                ..Default::default()
            }
        };
        f.publish_room(room);
        self.changed(FRIENDS);
    }
    pub(crate) fn room_track_started(self: &Arc<Self>, t: &Track) {
        let pending = {
            let mut s = self.st.lock();
            if !s.room.inside {
                return;
            }
            s.room.pending.take()
        };
        match pending {
            Some((r, _)) if r.track.as_ref().is_some_and(|x| x.id == t.id) => drop(self.align(&r, true)),
            _ => self.room_publish(),
        }
    }
    /// Следующий включает «ведущий» (участник с наименьшим id), остальные ждут его команду.
    pub(crate) fn room_defers_next(self: &Arc<Self>) -> bool {
        let (f, cur) = {
            let s = self.st.lock();
            match (&s.friends, s.queue.current()) {
                (Some(f), Some(t)) if s.room.inside => (f.clone(), t.id.clone()),
                _ => return false,
            }
        };
        if f.in_room().iter().all(|p| p.member > f.member) {
            return false;
        }
        self.st.lock().room.wait_end_of = Some(cur.clone());
        self.spawn(|a| async move {
            tokio::time::sleep(Duration::from_secs(8)).await;
            {
                let mut s = a.st.lock();
                if !s.room.inside || s.room.wait_end_of.as_ref() != Some(&cur) || s.queue.current().is_none_or(|t| t.id != cur) {
                    return;
                }
                s.room.wait_end_of = None;
            }
            a.next(true).await;
        });
        true
    }
    /// Трек комнаты не включился: пара попыток, потом ждём следующего.
    pub(crate) async fn room_retry(self: &Arc<Self>, streak: u32, gen: u64) -> bool {
        if !self.st.lock().room.inside {
            return false;
        }
        if streak >= 3 {
            self.st.lock().fail_streak = 0;
            self.toast("Этот трек у тебя не включается, подожду следующего", 4.0);
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if self.st.lock().gen == gen {
                self.play_current();
            }
        }
        true
    }
    fn apply_room(self: &Arc<Self>, r: &Room, joining: bool) {
        if !r.active {
            // кто-то решил, что ушёл последним, а мы ещё здесь
            return self.room_publish();
        }
        let was = std::mem::replace(&mut self.st.lock().room.applying, true);
        self.apply_room_inner(r, joining);
        self.st.lock().room.applying = was;
    }
    fn apply_room_inner(self: &Arc<Self>, r: &Room, joining: bool) {
        let by = public_name(&r.by_name);
        let Some(t) = &r.track else { return self.set_playing(false) };
        let same = self.st.lock().queue.current().is_some_and(|c| c.id == t.id);
        if !same {
            self.report_skip();
            {
                let mut s = self.st.lock();
                s.room.wait_end_of = None;
                s.wave = None;
                s.label = "Слушаем вместе".into();
                let list = std::iter::once(t.clone()).chain(r.queue.clone()).collect();
                s.queue.set(list, 0, Source::Collection, Some(false));
                s.queue.repeat = 0;
                s.room.pending = Some((r.clone(), Instant::now()));
            }
            self.play_current();
            if !joining {
                self.toast(format!("{by} включил «{}»", t.full_title()), 3.0);
            }
            return;
        }
        let ids = |v: &[Track]| v.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        let (media, playing, loading) = {
            let mut s = self.st.lock();
            if ids(&s.queue.upcoming(ROOM_QUEUE)) != ids(&r.queue) {
                s.queue.replace_upcoming(r.queue.clone());
            }
            (s.has_media, s.playing, s.loading_id.as_ref() == Some(&t.id))
        };
        self.changed(QUEUE);
        if !media {
            self.st.lock().room.pending = Some((r.clone(), Instant::now()));
            if !loading {
                self.play_current();
            }
            return;
        }
        let moved = self.align(r, false);
        if joining {
            return;
        }
        if playing != r.playing {
            self.toast(if r.playing { format!("{by} продолжил") } else { format!("{by} поставил на паузу") }, 2.4);
        } else if moved {
            self.toast(format!("{by} перемотал"), 2.4);
        }
    }
    /// Подгоняет паузу и позицию под комнату. true — перемотали.
    fn align(self: &Arc<Self>, r: &Room, force: bool) -> bool {
        let Some(f) = self.feed() else { return false };
        let (pos, dur) = {
            let s = self.st.lock();
            if !s.has_media || r.track.as_ref().map(|t| &t.id) != s.queue.current().map(|t| &t.id) {
                return false;
            }
            (self.position_of(&s), self.duration_of(&s))
        };
        let want = if f.room().is_some_and(|c| c.seq == r.seq) { f.room_position() } else { r.position };
        let was = std::mem::replace(&mut self.st.lock().room.applying, true);
        let mut moved = false;
        if want < dur - 1.5 {
            let drift = pos - want;
            self.st.lock().room.drift = Some(drift);
            if drift.abs() > if force { 0.4 } else { 1.0 } {
                info(format!("Комната: расхождение {drift:+.2} с, встаю на {want:.1} с"));
                self.seek_silently(want);
                self.st.lock().room.drift = Some(0.0);
                moved = true;
            }
        }
        self.set_playing(r.playing);
        self.st.lock().room.applying = was;
        moved
    }
    fn room_event(self: &Arc<Self>, e: RoomEvent) {
        let name = public_name(&e.name);
        let host = {
            let s = self.st.lock();
            if !s.room.inside {
                return;
            }
            s.friends.as_ref().and_then(|f| f.room().map(|r| r.host.is_empty() || r.host == f.member)).unwrap_or(false)
        };
        match (e.kind.as_str(), e.track) {
            ("react", _) if REACTIONS.contains(&e.emoji.as_str()) => self.host.emit("reaction", json!({"emoji": e.emoji, "name": name})),
            ("suggest", Some(t)) if host => {
                let empty = {
                    let mut s = self.st.lock();
                    if s.queue.current().is_some_and(|c| c.id == t.id) || s.queue.upcoming(ROOM_QUEUE).iter().any(|x| x.id == t.id) {
                        drop(s);
                        return self.toast(format!("{name} предлагает «{}», он уже в очереди", t.full_title()), 3.0);
                    }
                    s.room.suggested.insert(t.id.clone(), name.clone());
                    let empty = s.queue.current().is_none();
                    s.queue.add_end(t.clone());
                    empty
                };
                if empty { self.play_current() } else { self.queue_edited() }
                self.toast(format!("{name} предложил «{}», добавил в конец очереди", t.full_title()), 3.5);
            }
            _ => {}
        }
    }
    pub fn react(&self, emoji: &str) {
        let feed = {
            let mut s = self.st.lock();
            if !s.room.inside || !REACTIONS.contains(&emoji) || s.room.last_reaction.is_some_and(|t| t.elapsed() < Duration::from_millis(330)) {
                return;
            }
            s.room.last_reaction = Some(Instant::now());
            s.friends.clone()
        };
        if let Some(f) = feed {
            f.publish_event(RoomEvent { kind: "react".into(), name: self.my_name(), emoji: emoji.into(), ..Default::default() });
            self.host.emit("reaction", json!({"emoji": emoji, "name": ""}));
        }
    }
    pub fn friends_view(&self) -> Value {
        let (feed, inside, drift, locked, enabled, code) = {
            let s = self.st.lock();
            (s.friends.clone(), s.room.inside, s.room.drift, self.locked_by(&s), s.settings.friends_enabled, s.settings.friends_code.clone())
        };
        let Some(f) = feed else { return json!({"on": false, "enabled": enabled, "code": code}) };
        let list = f.list();
        let people = f.in_room();
        let now = unix_secs();
        let room = f.room().filter(|r| r.active);
        let alive = !people.is_empty() || f.room_alive();
        let sync = match (f.brokers(), drift) {
            (0, _) => "Нет связи с серверами, проверь интернет или VPN".to_string(),
            (_, Some(d)) if d.abs() >= 0.35 => format!("Расхождение {:.1} с, подправлю сам", d.abs()),
            (_, Some(_)) => "Синхронно".into(),
            _ => String::new(),
        };
        json!({
            "on": true, "enabled": true, "code": code, "brokers": f.brokers(),
            "friends": list.iter().map(|p| {
                let age = now - p.ts;
                let live = p.online && p.playing && age < 180;
                json!({"name": public_name(&p.name), "live": live, "online": p.online && age < 600, "ago": ago(age), "trackId": p.track_id, "albumId": p.album_id, "title": p.title, "artists": p.artists, "cover": p.cover, "inRoom": p.in_room && p.online && age < 180})
            }).collect::<Vec<_>>(),
            "mix": f.likes().iter().filter(|l| !l.ids.is_empty()).map(|l| public_name(&l.name)).collect::<Vec<_>>(),
            "room": {
                "inside": inside, "open": room.is_some() && alive, "people": names(&people), "count": people.len(), "sync": sync, "locked": locked,
                "host": inside && room.as_ref().is_some_and(|r| r.host.is_empty() || r.host == f.member),
                "hostOnly": room.as_ref().is_some_and(|r| r.host_only),
                "track": room.as_ref().and_then(|r| r.track.clone()),
            }
        })
    }
    /// «Микс компании»: у всех с одним кодом сегодня один и тот же плейлист.
    pub async fn company_mix(self: &Arc<Self>) -> Result<(Vec<Track>, usize, usize), String> {
        let f = self.feed().ok_or("сначала включи ленту друзей")?;
        let api = self.api().ok_or("нет входа")?;
        let friends: Vec<Vec<String>> = f.likes().into_iter().filter(|l| !l.ids.is_empty()).map(|l| l.ids).collect();
        if friends.is_empty() {
            return Err("пока нечего смешивать: друзьям нужно включить ленту".into());
        }
        let (mut known, mine): (HashMap<String, Track>, Vec<String>) = {
            let s = self.st.lock();
            (s.liked.iter().map(|t| (t.id.clone(), t.clone())).collect(), s.liked.iter().map(|t| t.like_id()).collect())
        };
        // треки другого сервиса текущий аккаунт не сыграет
        let kind = api.kind();
        let friends: Vec<Vec<String>> = friends.into_iter().map(|v| v.into_iter().filter(|i| Kind::of(&Track { id: i.clone(), ..Default::default() }) == Some(kind)).collect()).collect();
        let (ids, common, theirs) = smart::company_mix(&mine, &friends, 50, today_seed());
        let missing: Vec<String> = ids.iter().filter(|i| !known.contains_key(bare_id(i))).cloned().collect();
        if !missing.is_empty() {
            known.extend(api.tracks(&missing).await.map_err(|e| e.message)?.into_iter().map(|t| (t.id.clone(), t)));
        }
        Ok((ids.iter().filter_map(|i| known.get(bare_id(i)).filter(|t| t.available).cloned()).collect(), common, theirs))
    }

    // ────────── Discord ──────────

    pub(crate) fn apply_discord(self: &Arc<Self>) {
        {
            let mut s = self.st.lock();
            let id = s.settings.discord_app_id.trim().to_string();
            let on = s.settings.discord_enabled && id.len() >= 15 && id.bytes().all(|b| b.is_ascii_digit());
            s.discord = on.then(|| Discord::start(&id));
            s.discord_key.clear();
        }
        self.publish_now();
    }

    // ────────── пульт ──────────

    /// Возвращает коробку, а не async fn: пульт сам умеет менять настройки, и тип иначе замкнулся бы на себя.
    pub(crate) fn apply_remote(self: &Arc<Self>) -> futures_util::future::BoxFuture<'static, ()> {
        let a = self.clone();
        Box::pin(async move { a.start_remote().await })
    }
    async fn start_remote(self: &Arc<Self>) {
        let start = {
            let mut s = self.st.lock();
            s.remote = None;
            let on = s.settings.remote_enabled && s.account.is_some();
            if on && (s.settings.remote_token.is_empty() || s.settings.remote_guest_token.is_empty()) {
                s.settings.remote_token = remote::new_token();
                s.settings.remote_guest_token = remote::new_token();
                self.save_later(SAVE_SETTINGS);
            }
            on.then(|| (s.settings.remote_token.clone(), s.settings.remote_guest_token.clone()))
        };
        if let Some((o, g)) = start {
            tokio::time::sleep(Duration::from_millis(60)).await; // старый сервер отпускает порт
            let w = Arc::downgrade(self);
            let h: Handler = Arc::new(move |r| {
                let w = w.clone();
                Box::pin(async move {
                    match w.upgrade() {
                        Some(a) => a.remote_request(r).await.unwrap_or_else(|e| Response::text(500, e)),
                        None => Response::text(503, "закрываемся"),
                    }
                })
            });
            match Remote::start(o, g, h).await {
                Ok(r) => self.st.lock().remote = Some(r),
                Err(e) => self.toast(format!("Пульт не запустился: {e}"), 4.0),
            }
        }
        self.host.emit("remote", self.remote_view());
    }
    pub fn remote_view(&self) -> Value {
        let s = self.st.lock();
        let Some(r) = &s.remote else { return json!({"on": false}) };
        let Some(ip) = remote::lan_address() else { return json!({"on": true, "ip": null}) };
        let url = |t: &str| format!("http://{ip}:{}/?t={t}", r.port);
        let (o, g) = (url(&s.settings.remote_token), url(&s.settings.remote_guest_token));
        json!({"on": true, "ip": ip, "url": o, "guest": g, "qr": remote::qr_svg(&o), "guestQr": remote::qr_svg(&g)})
    }
    pub async fn remote_reset(self: &Arc<Self>) {
        {
            let mut s = self.st.lock();
            s.settings.remote_token.clear();
            s.settings.remote_guest_token.clear();
        }
        self.apply_remote().await;
    }
    async fn remote_request(self: &Arc<Self>, r: Request) -> Result<Response, String> {
        let post = r.method == "POST";
        let body: Value = serde_json::from_str(&r.body).unwrap_or(json!({}));
        let token = {
            let s = self.st.lock();
            if r.owner { s.settings.remote_token.clone() } else { s.settings.remote_guest_token.clone() }
        };
        let cover = |t: &Track| match (t.origin(), &t.cover_uri) {
            (Origin::Local, Some(_)) => format!("/cover?id={}&t={token}", t.id),
            (Origin::Local, None) => String::new(),
            _ => t.cover(400).unwrap_or_default(),
        };
        Ok(match r.path.as_str() {
            "/" | "/index.html" => Response::page(),
            "/api/state" => {
                let s = self.st.lock();
                let t = s.queue.current();
                let added = s.friends.as_ref().filter(|_| s.room.inside).and_then(|f| f.room()).map(|r| r.added).unwrap_or_default();
                let people = s.friends.as_ref().filter(|_| s.room.inside).map(|f| names(&f.in_room())).unwrap_or_default();
                Response::json(json!({
                    "owner": r.owner,
                    "title": t.map(|t| t.full_title()).unwrap_or_default(),
                    "artists": t.map(|t| t.artists_text()).unwrap_or_default(),
                    "cover": t.map(cover).unwrap_or_default(),
                    "source": if s.label.is_empty() { "Сейчас играет" } else { &s.label },
                    "playing": s.playing,
                    "position": self.position_of(&s),
                    "duration": self.duration_of(&s),
                    "liked": t.is_some_and(|t| s.liked_ids.contains(&t.id)),
                    "volume": s.settings.volume,
                    "accent": s.palette.1.accent,
                    "room": if s.room.inside { format!("Слушаем вместе: {people}") } else { String::new() },
                    "queue": s.queue.upcoming(25).iter().enumerate().map(|(i, q)| json!({
                        "i": i, "title": q.full_title(), "artists": q.artists_text(), "cover": cover(q),
                        "added": added.get(&q.id).map(|w| format!("добавил {}", public_name(w))).unwrap_or_default(),
                    })).collect::<Vec<_>>(),
                }))
            }
            "/api/cmd" if r.owner && post => {
                let v = body["v"].as_f64().unwrap_or(0.0);
                match body["a"].as_str().unwrap_or("") {
                    "toggle" => self.toggle().await,
                    "next" => self.next(false).await,
                    "prev" => self.prev().await,
                    "like" => {
                        let t = self.st.lock().queue.current().cloned();
                        if let Some(t) = t {
                            self.toggle_like(t).await;
                        }
                    }
                    "volume" => self.set_setting("Volume", json!(v.clamp(0.0, 1.0))).await?,
                    "seek" => self.seek(v),
                    "jump" => self.jump(v as usize + 1),
                    "remove" => {
                        if self.st.lock().queue.remove_upcoming(v as usize) {
                            self.queue_edited();
                        }
                    }
                    _ => {}
                }
                Response::json(json!({"ok": true}))
            }
            "/api/search" => {
                let q = r.query.get("q").map(|q| q.trim().to_string()).unwrap_or_default();
                let mut v = vec![];
                if !q.is_empty() {
                    if r.owner {
                        v.extend(self.local.search(&q, 3));
                    }
                    if let Some(api) = self.api() {
                        v.extend(api.search(&q).await.map_err(|e| e.message)?.tracks.into_iter().filter(|t| t.available).take(15));
                    }
                }
                let out: Vec<Value> = v.iter().map(|t| json!({"id": t.id, "albumId": t.album_id, "title": t.full_title(), "artists": t.artists_text(), "cover": cover(t), "duration": t.seconds()})).collect();
                self.remember("remote", v);
                Response::json(json!({ "tracks": out }))
            }
            "/api/add" if r.owner && post => {
                let t = self.track(&jstr(&body, "id")).await?;
                match jstr(&body, "mode").as_str() {
                    "now" => self.play_tracks(vec![t], 0, Source::Collection, "С телефона"),
                    "next" => self.play_next(t),
                    _ => self.add_queue(t),
                }
                Response::json(json!({"ok": true}))
            }
            "/api/suggest" if post => {
                let id = jstr(&body, "id");
                if id.is_empty() || Origin::of(&id) == Origin::Local {
                    return Ok(Response::text(400, "нет такого трека"));
                }
                let t = self.track(&id).await?;
                let name = public_name(jstr(&body, "name").trim());
                {
                    let mut s = self.st.lock();
                    // не больше двадцати карточек: гость не должен завалить хозяина
                    if s.guests.len() < 20 && s.guests.iter().all(|g| g.0.id != t.id) && s.queue.current().is_none_or(|c| c.id != t.id) {
                        s.guests.push_back((t, if name.is_empty() { "Гость".into() } else { name }));
                    }
                }
                self.show_guest();
                Response::json(json!({"ok": true}))
            }
            "/cover" => match r.query.get("id").and_then(|i| crate::local::cover_file(i)).and_then(|p| std::fs::read(p).ok()) {
                Some(b) => Response { status: 200, kind: "image/jpeg", body: b },
                None => Response::text(404, "no cover"),
            },
            _ => Response::text(404, "not found"),
        })
    }
    fn show_guest(&self) {
        let v = {
            let s = self.st.lock();
            s.guests.front().map(|(t, n)| json!({"track": t, "name": n, "more": s.guests.len() - 1}))
        };
        self.host.emit("guest", v.unwrap_or(Value::Null));
    }
    pub fn answer_guest(self: &Arc<Self>, accept: bool) {
        let g = self.st.lock().guests.pop_front();
        if let Some((t, name)) = g.filter(|_| accept) {
            self.st.lock().room.suggested.insert(t.id.clone(), name);
            self.add_queue(t);
        }
        self.show_guest();
    }
}
fn near(key: &str, start: i64) -> bool {
    key.rsplit('|').next().and_then(|s| s.parse::<i64>().ok()).is_some_and(|s| (s - start).abs() <= 1)
}
fn ago(secs: i64) -> String {
    let m = secs / 60;
    match m {
        ..=0 => "только что".into(),
        1..=59 => format!("{m} мин назад"),
        60..=1439 => format!("{} ч назад", m / 60),
        _ => format!("{} {} назад", m / 1440, plural(m / 1440, "день", "дня", "дней")),
    }
}
/// Кто что поставил: прежние отметки остаются, новые треки — наши или того, кто предложил.
fn added_map(prev: Option<&Room>, track: Option<&Track>, next: &[Track], suggested: &mut HashMap<String, String>, me: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(p) = prev else { return out };
    let id = |t: Option<&Track>| t.map(|t| t.id.clone());
    // включили другой список целиком — отметки начинаем заново
    if id(p.track.as_ref()) != id(track) && !p.queue.iter().any(|t| Some(&t.id) == track.map(|t| &t.id)) {
        return out;
    }
    let known: HashSet<&String> = p.queue.iter().chain(p.track.as_ref()).map(|t| &t.id).collect();
    for t in next {
        if let Some(who) = suggested.remove(&t.id).or_else(|| p.added.get(&t.id).cloned()) {
            out.insert(t.id.clone(), who);
        } else if !known.contains(&t.id) {
            out.insert(t.id.clone(), me.into());
        }
    }
    out
}
