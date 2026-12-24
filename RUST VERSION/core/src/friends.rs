//! Лента друзей и комната «Слушать вместе» без своего сервера: каждый шлёт свой статус в два публичных
//! MQTT-брокера. Тема — хэш кода компании, содержимое — AES-GCM ключом из того же кода. Формат сообщений
//! тот же, что у версии на C#: старые и новые клиенты видят друг друга.
use crate::models::Track;
use crate::mqtt;
use crate::util::*;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Presence {
    pub member: String,
    pub name: String,
    pub online: bool,
    pub playing: bool,
    pub track_id: String,
    pub album_id: String,
    pub title: String,
    pub artists: String,
    pub cover: Option<String>,
    pub ts: i64,
    pub in_room: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Likes {
    pub member: String,
    pub name: String,
    pub ids: Vec<String>,
    pub ts: i64,
}
/// react — реакция, suggest — предложить трек хозяину. На брокере не хранится.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct RoomEvent {
    pub id: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub by: String,
    pub name: String,
    pub emoji: String,
    pub track: Option<Track>,
}
/// Общее состояние комнаты. Побеждает самое свежее изменение (Seq — точное время в мс).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Room {
    pub seq: i64,
    pub by: String,
    pub by_name: String,
    pub active: bool,
    pub track: Option<Track>,
    pub playing: bool,
    pub position: f64,
    pub at: i64,
    pub queue: Vec<Track>,
    pub host: String,
    pub host_name: String,
    pub host_only: bool,
    pub added: HashMap<String, String>,
}
impl Room {
    pub fn newer(a: &Room, b: Option<&Room>) -> bool {
        b.is_none_or(|b| a.seq > b.seq || (a.seq == b.seq && a.by > b.by))
    }
}

/// Часы комнаты по НАШИМ часам. Повторы от участников могут только подтянуть позицию вперёд:
/// сеть делает сообщение запоздавшим, поэтому самое «позднее» из них правдивее всего.
#[derive(Default)]
struct Clock {
    pos: f64,
    at: f64,
    playing: bool,
}
impl Clock {
    fn set(&mut self, pos: f64, playing: bool, now: f64) {
        *self = Clock { pos, at: now, playing };
    }
    fn refine(&mut self, pos: f64, playing: bool, now: f64) {
        if playing && self.playing && pos > self.predict(now) + 0.03 {
            self.set(pos, true, now);
        }
    }
    fn predict(&self, now: f64) -> f64 {
        (self.pos + if self.playing { (now - self.at).max(0.0) } else { 0.0 }).max(0.0)
    }
}
/// Секунды, не зависящие от перевода часов.
fn tick() -> f64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}

#[derive(Clone, Debug)]
pub enum FriendsEvent {
    Changed,
    Room(Room),
    Event(RoomEvent),
    Likes,
}

const BROKERS: [&str; 2] = ["broker.hivemq.com", "broker.emqx.io"];
const KEEP_ALIVE: u16 = 60;
const ROOM_ALIVE: f64 = 15.0;

#[derive(Default)]
struct State {
    me: Presence,
    friends: HashMap<String, Presence>,
    likes: HashMap<String, Likes>,
    my_likes: Option<Vec<u8>>,
    room: Option<Room>,
    room_seen: Option<f64>,
    clock: Clock,
    seen: (VecDeque<String>, HashSet<String>),
    links: HashMap<String, mpsc::UnboundedSender<Vec<u8>>>,
}

pub struct Friends {
    key: Vec<u8>,
    base: String,
    pub member: String,
    st: Mutex<State>,
    on: Box<dyn Fn(FriendsEvent) + Send + Sync>,
    closed: AtomicBool,
}

impl Friends {
    pub fn start(code: &str, member: &str, name: &str, on: impl Fn(FriendsEvent) + Send + Sync + 'static) -> Arc<Friends> {
        let code = normalize(code);
        let f = Arc::new(Friends {
            key: derive_key(&code),
            base: format!("undertone/v1/{}", topic_id(&code)),
            member: member.into(),
            st: Mutex::new(State { me: Presence { member: member.into(), name: name.into(), online: true, ..Default::default() }, ..Default::default() }),
            on: Box::new(on),
            closed: AtomicBool::new(false),
        });
        let brokers = std::env::var("UNDERTONE_MQTT").map(|b| b.split(',').map(String::from).collect()).unwrap_or_else(|_| BROKERS.map(String::from).to_vec());
        for b in brokers {
            tokio::spawn(f.clone().run(b));
        }
        f
    }

    async fn run(self: Arc<Self>, host: String) {
        let mut delay = 5;
        while !self.closed.load(Relaxed) {
            if let Err(e) = self.session(&host, &mut delay).await {
                warn(format!("Друзья: нет связи с {host}: {e}"));
            }
            self.st.lock().links.remove(&host);
            if self.closed.load(Relaxed) {
                return;
            }
            (self.on)(FriendsEvent::Changed);
            tokio::time::sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(120);
        }
    }
    async fn session(&self, host: &str, delay: &mut u64) -> std::io::Result<()> {
        let mut s = mqtt::dial(host).await?;
        let me = self.st.lock().me.clone();
        let client: String = format!("undertone-{}-{:032x}", self.member, rand::random::<u128>()).chars().take(40).collect();
        let will = self.seal(&offline(&me));
        mqtt::connect(&mut s, &client, KEEP_ALIVE, mqtt::Will { topic: &self.topic(&self.member), payload: &will }, &format!("{}/+", self.base)).await?;
        let (mut r, mut w) = tokio::io::split(s);
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        {
            let mut st = self.st.lock();
            st.me.ts = unix_secs();
            let _ = tx.send(mqtt::encode_publish(&self.topic(&self.member), &self.seal(&st.me), true));
            if let Some(l) = &st.my_likes {
                let _ = tx.send(mqtt::encode_publish(&self.topic(&format!("likes-{}", self.member)), l, true));
            }
            st.links.insert(host.into(), tx);
        }
        info(format!("Друзья: подключено к {host}"));
        *delay = 5;
        (self.on)(FriendsEvent::Changed);
        let writer = async {
            loop {
                let p = match tokio::time::timeout(Duration::from_secs(KEEP_ALIVE as u64 / 2), rx.recv()).await {
                    Ok(Some(p)) => p,
                    Ok(None) => return Ok(()),
                    Err(_) => mqtt::ping(),
                };
                w.write_all(&p).await?;
                w.flush().await?;
            }
        };
        let reader = async {
            loop {
                // молчит дольше двух пингов — соединение мертво, хотя TCP этого ещё не заметил
                let (k, body) = tokio::time::timeout(Duration::from_secs(KEEP_ALIVE as u64 * 3 / 2), mqtt::read_packet(&mut r)).await??;
                if k & 0xF0 == mqtt::PUBLISH {
                    if let Some((t, p)) = mqtt::decode_publish(k, &body) {
                        self.message(&t, p);
                    }
                }
            }
        };
        tokio::select! { r = writer => r, r = reader => r }
    }

    fn topic(&self, name: &str) -> String {
        format!("{}/{name}", self.base)
    }
    fn seal<T: Serialize>(&self, v: &T) -> Vec<u8> {
        encrypt(&self.key, &serde_json::to_vec(v).unwrap_or_default())
    }
    fn send(&self, topic: &str, payload: &[u8], retain: bool) {
        let p = mqtt::encode_publish(&self.topic(topic), payload, retain);
        self.st.lock().links.values().for_each(|l| drop(l.send(p.clone())));
    }

    fn message(&self, topic: &str, payload: &[u8]) {
        let Some(name) = topic.strip_prefix(&self.base).and_then(|t| t.strip_prefix('/')) else { return };
        let Some(json) = decrypt(&self.key, payload) else { return };
        if name.starts_with("likes-") {
            let Ok(l) = serde_json::from_slice::<Likes>(&json) else { return };
            if l.member.is_empty() || l.member == self.member {
                return;
            }
            let mut st = self.st.lock();
            if st.likes.get(&l.member).is_none_or(|o| l.ts >= o.ts) {
                st.likes.insert(l.member.clone(), l);
                drop(st);
                (self.on)(FriendsEvent::Likes);
            }
        } else if name == "event" {
            let Ok(e) = serde_json::from_slice::<RoomEvent>(&json) else { return };
            // то же событие приходит от каждого брокера
            if e.by != self.member && self.remember(&e.id) {
                (self.on)(FriendsEvent::Event(e));
            }
        } else if name == "room" {
            let Ok(r) = serde_json::from_slice::<Room>(&json) else { return };
            let now = tick();
            let mut st = self.st.lock();
            if st.room.as_ref().is_some_and(|c| c.seq == r.seq && c.by == r.by) {
                if r.active {
                    st.room_seen = Some(now);
                }
                st.clock.refine(r.position, r.playing, now);
                return;
            }
            if !Room::newer(&r, st.room.as_ref()) {
                return;
            }
            st.clock.set(r.position, r.playing, now);
            if r.active {
                st.room_seen = Some(now);
            }
            st.room = Some(r.clone());
            drop(st);
            (self.on)(FriendsEvent::Room(r));
        } else {
            let Ok(p) = serde_json::from_slice::<Presence>(&json) else { return };
            if p.member.is_empty() || p.member == self.member {
                return;
            }
            let mut st = self.st.lock();
            if st.friends.get(&p.member).is_none_or(|o| p.ts >= o.ts) {
                st.friends.insert(p.member.clone(), p);
                drop(st);
                (self.on)(FriendsEvent::Changed);
            }
        }
    }
    fn remember(&self, id: &str) -> bool {
        let seen = &mut self.st.lock().seen;
        if !seen.1.insert(id.into()) {
            return false;
        }
        seen.0.push_back(id.into());
        if seen.0.len() > 200 {
            if let Some(old) = seen.0.pop_front() {
                seen.1.remove(&old);
            }
        }
        true
    }

    // ────────── что видно ──────────

    pub fn list(&self) -> Vec<Presence> {
        let mut v: Vec<_> = self.st.lock().friends.values().cloned().collect();
        v.sort_by(|a, b| b.ts.cmp(&a.ts).then(a.member.cmp(&b.member)));
        v
    }
    /// Друзья, которые сейчас в комнате и на связи.
    pub fn in_room(&self) -> Vec<Presence> {
        let now = unix_secs();
        self.list().into_iter().filter(|f| f.in_room && f.online && now - f.ts < 180).collect()
    }
    pub fn likes(&self) -> Vec<Likes> {
        self.st.lock().likes.values().cloned().collect()
    }
    pub fn brokers(&self) -> usize {
        self.st.lock().links.len()
    }
    pub fn room(&self) -> Option<Room> {
        self.st.lock().room.clone()
    }
    /// Состояние приходило недавно — значит, комната жива.
    pub fn room_alive(&self) -> bool {
        let st = self.st.lock();
        st.room.as_ref().is_some_and(|r| r.active) && st.room_seen.is_some_and(|t| tick() - t < ROOM_ALIVE)
    }
    /// Где сейчас должен быть трек комнаты.
    pub fn room_position(&self) -> f64 {
        self.st.lock().clock.predict(tick())
    }

    // ────────── что шлём ──────────

    pub fn publish(&self, mut me: Presence) {
        me.member = self.member.clone();
        me.online = true;
        me.ts = unix_secs();
        let p = self.seal(&me);
        self.st.lock().me = me;
        self.send(&self.member, &p, true);
    }
    pub fn publish_likes(&self, name: &str, ids: Vec<String>) {
        let p = self.seal(&Likes { member: self.member.clone(), name: name.into(), ids: ids.into_iter().take(300).collect(), ts: unix_secs() });
        self.st.lock().my_likes = Some(p.clone());
        self.send(&format!("likes-{}", self.member), &p, true);
    }
    pub fn publish_event(&self, mut e: RoomEvent) {
        e.by = self.member.clone();
        e.id = format!("{:032x}", rand::random::<u128>());
        self.remember(&e.id);
        self.send("event", &self.seal(&e), false);
    }
    pub fn publish_room(&self, mut r: Room) {
        r.by = self.member.clone();
        {
            let mut st = self.st.lock();
            if let Some(c) = st.room.as_ref().filter(|c| !Room::newer(&r, Some(c))) {
                r.seq = c.seq + 1;
            }
            let now = tick();
            st.clock.set(r.position, r.playing, now);
            st.room_seen = Some(now);
            st.room = Some(r.clone());
        }
        self.send("room", &self.seal(&r), true);
    }
    /// Повтор текущего состояния с позицией «на сейчас»: сообщения идут без подтверждения и иногда теряются.
    pub fn republish_room(&self) {
        let copy = {
            let mut st = self.st.lock();
            let Some(r) = st.room.clone() else { return };
            let now = tick();
            st.room_seen = Some(now);
            Room { position: st.clock.predict(now), at: time_now_ms(), ..r }
        };
        self.send("room", &self.seal(&copy), true);
    }
    /// Уходим по-хорошему: статус «не в сети» сразу, а не через минуту «последней волей».
    pub fn close(&self) {
        if self.closed.swap(true, Relaxed) {
            return;
        }
        let me = self.st.lock().me.clone();
        self.send(&self.member, &self.seal(&offline(&me)), true);
        let mut st = self.st.lock();
        st.links.values().for_each(|l| drop(l.send(mqtt::disconnect())));
        st.links.clear();
    }
}
fn offline(me: &Presence) -> Presence {
    Presence { online: false, playing: false, in_room: false, ts: unix_secs(), ..me.clone() }
}

// ────────── код компании и шифрование ──────────

const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// 20 символов без похожих букв: K7QM-2XRA-9PLD-H4WN-TC8E.
pub fn new_code() -> String {
    let mut rng = rand::rngs::OsRng;
    (0..5).map(|_| (0..4).map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char).collect::<String>()).collect::<Vec<_>>().join("-")
}
pub fn normalize(code: &str) -> String {
    code.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).collect()
}
pub fn valid_code(code: &str) -> bool {
    normalize(code).chars().count() >= 12
}
fn derive_key(code: &str) -> Vec<u8> {
    Sha256::digest(format!("undertone-friends-key|{code}")).to_vec()
}
fn topic_id(code: &str) -> String {
    hex::encode(Sha256::digest(format!("undertone-friends-topic|{code}")))[..32].to_string()
}
fn encrypt(key: &[u8], plain: &[u8]) -> Vec<u8> {
    let nonce: [u8; 12] = rand::random();
    let mut out = nonce.to_vec();
    if let Ok(c) = Aes256Gcm::new_from_slice(key).map_err(|_| ()).and_then(|a| a.encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| ())) {
        out.extend(c);
    }
    out
}
fn decrypt(key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 28 {
        return None;
    }
    Aes256Gcm::new_from_slice(key).ok()?.decrypt(Nonce::from_slice(&data[..12]), &data[12..]).ok()
}

// ────────── точное время (SNTP) ──────────

static OFFSET: AtomicI64 = AtomicI64::new(0);
static SYNCED: AtomicBool = AtomicBool::new(false);
pub fn time_now_ms() -> i64 {
    unix_ms() + OFFSET.load(Relaxed)
}
pub fn sync_time() {
    if SYNCED.swap(true, Relaxed) {
        return;
    }
    tokio::spawn(async {
        for host in ["time.windows.com", "pool.ntp.org", "time.google.com"] {
            match tokio::time::timeout(Duration::from_secs(3), sntp(host)).await {
                Ok(Ok(o)) => {
                    OFFSET.store(o, Relaxed);
                    info(format!("Время сверено с {host}: поправка {o} мс"));
                    return;
                }
                _ => warn(format!("SNTP {host} не ответил")),
            }
        }
        SYNCED.store(false, Relaxed);
    });
}
async fn sntp(host: &str) -> std::io::Result<i64> {
    let u = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
    u.connect((host, 123)).await?;
    let mut b = [0u8; 48];
    b[0] = 0x1B;
    let (t0, w) = (unix_ms(), Instant::now());
    u.send(&b).await?;
    if u.recv(&mut b).await? < 48 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let t3 = t0 + w.elapsed().as_millis() as i64;
    Ok(((ntp_ms(&b[32..40]) - t0) + (ntp_ms(&b[40..48]) - t3)) / 2)
}
fn ntp_ms(s: &[u8]) -> i64 {
    let n = |i: usize| u32::from_be_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]]) as i64;
    (n(0) - 2_208_988_800) * 1000 + ((n(4) * 1000) >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn code_is_forgiving_and_crypto_roundtrips() {
        assert_eq!(normalize("k7qm 2xra-9pld"), "K7QM2XRA9PLD");
        assert!(valid_code(&new_code()) && !valid_code("abc"));
        let k = derive_key("AAAABBBBCCCC");
        let c = encrypt(&k, b"hello");
        assert_eq!(decrypt(&k, &c).unwrap(), b"hello");
        assert!(decrypt(&derive_key("OTHER"), &c).is_none());
    }
    #[test]
    fn room_json_is_dotnet_shaped() {
        let v = serde_json::to_value(Room { by_name: "Н".into(), host_only: true, track: Some(Track::default()), ..Default::default() }).unwrap();
        assert!(v["ByName"] == "Н" && v["HostOnly"] == true && v["Track"]["DurationMs"] == 0);
        assert_eq!(serde_json::to_value(RoomEvent { kind: "react".into(), ..Default::default() }).unwrap()["Type"], "react");
    }
    #[test]
    fn clock_only_moves_forward() {
        let mut c = Clock::default();
        c.set(10.0, true, 0.0);
        c.refine(10.5, true, 1.0);
        assert!((c.predict(1.0) - 11.0).abs() < 1e-9);
        c.refine(11.4, true, 1.0);
        assert!((c.predict(2.0) - 12.4).abs() < 1e-9);
    }
    #[test]
    fn ntp_epoch() {
        assert_eq!(ntp_ms(&[0x83, 0xAA, 0x7E, 0x80, 0x80, 0, 0, 0]), 500);
    }
    #[tokio::test]
    async fn two_friends_share_a_room() {
        std::env::set_var("UNDERTONE_MQTT_PLAIN", "1");
        let port = mqtt::test_broker().await;
        std::env::set_var("UNDERTONE_MQTT", format!("127.0.0.1:{port}"));
        let code = new_code();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let a = Friends::start(&code, "a", "Аня", |_| {});
        let b = Friends::start(&code.to_lowercase(), "b", "Боря", move |e| drop(tx.send(e)));
        let until = Instant::now() + Duration::from_secs(5);
        while (b.list().is_empty() || a.list().is_empty()) && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(b.list()[0].name, "Аня");
        a.publish_room(Room { seq: 5, active: true, playing: true, position: 30.0, ..Default::default() });
        a.publish_event(RoomEvent { kind: "react".into(), emoji: "fire".into(), ..Default::default() });
        let (mut room, mut ev) = (false, false);
        while !(room && ev) {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap() {
                FriendsEvent::Room(r) => room = r.position == 30.0,
                FriendsEvent::Event(e) => ev = e.emoji == "fire",
                _ => {}
            }
        }
        assert!(b.room_alive() && b.room_position() >= 30.0);
        a.close();
        while b.list()[0].online {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
