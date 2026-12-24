//! Кэш звука: %LOCALAPPDATA%\Undertone\cache. Один трек качается один раз, даже если его просят плеер,
//! предзагрузка и офлайн сразу. Пока файл качается, его уже можно читать (Growing) — трек стартует сразу.
use crate::api::http::{client, route};
use crate::api::{ApiError, ApiResult};
use crate::util::{data_dir, error, info, warn};
use aes::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Откуда качать: ссылка; ключ AES для «без потерь»; сегменты — для HLS (SoundCloud).
#[derive(Clone, Debug, Default)]
pub struct AudioSource {
    pub url: String,
    pub key: Option<String>,
    pub segments: Vec<String>,
}
impl AudioSource {
    pub fn url(url: String) -> Self {
        AudioSource { url, ..Default::default() }
    }
}
/// Ссылки подписаны и живут недолго — на каждую попытку берём свежую.
pub type Resolver = Arc<dyn Fn() -> BoxFuture<'static, ApiResult<AudioSource>> + Send + Sync>;

#[derive(Clone, PartialEq, Debug)]
enum State {
    Running,
    Done,
    Failed(String),
}

pub struct Download {
    pub id: String,
    pub path: PathBuf,
    pub part: PathBuf,
    written: AtomicU64,
    total: AtomicI64,
    state: Mutex<State>,
    cv: Condvar,
    notify: tokio::sync::Notify,
    readers: AtomicUsize,
}

impl Download {
    fn new(id: &str, path: PathBuf) -> Self {
        let mut part = path.clone().into_os_string();
        part.push(".part");
        Download {
            id: id.into(),
            path,
            part: part.into(),
            written: AtomicU64::new(0),
            total: AtomicI64::new(-1),
            state: Mutex::new(State::Running),
            cv: Condvar::new(),
            notify: tokio::sync::Notify::new(),
            readers: AtomicUsize::new(0),
        }
    }
    pub fn written(&self) -> u64 {
        self.written.load(Acquire)
    }
    pub fn total(&self) -> Option<u64> {
        u64::try_from(self.total.load(Relaxed)).ok()
    }
    pub fn done(&self) -> bool {
        *self.state.lock() == State::Done
    }
    pub fn failed(&self) -> Option<String> {
        match &*self.state.lock() {
            State::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }
    pub fn fraction(&self) -> f64 {
        if self.done() {
            return 1.0;
        }
        self.total().filter(|t| *t > 0).map(|t| (self.written() as f64 / t as f64).min(1.0)).unwrap_or(0.0)
    }
    fn wake(&self) {
        let _g = self.state.lock();
        self.cv.notify_all();
        self.notify.notify_waiters();
    }
    fn finish(&self, s: State) {
        *self.state.lock() = s;
        self.wake();
    }
    /// Ждёт, пока наберётся bytes или закачка закончится.
    pub async fn wait_bytes(&self, bytes: u64) -> ApiResult<()> {
        loop {
            let n = self.notify.notified();
            if let Some(e) = self.failed() {
                return Err(ApiError::msg(e));
            }
            if self.done() || self.written() >= bytes {
                return Ok(());
            }
            n.await;
        }
    }
    pub async fn wait_done(&self) -> ApiResult<PathBuf> {
        self.wait_bytes(u64::MAX).await?;
        Ok(self.path.clone())
    }
}

/// Файл, который ещё качается. Чтение за краем скачанного ждёт данные.
pub struct Growing {
    d: Arc<Download>,
    f: std::fs::File,
    pos: u64,
    /// Докуда уже прочитано — по нему декодер решает, хватает ли данных на следующий кусок.
    pub read_pos: Arc<AtomicU64>,
}
impl Growing {
    pub fn open(d: Arc<Download>) -> std::io::Result<Growing> {
        let f = std::fs::File::open(&d.part).or_else(|_| std::fs::File::open(&d.path))?;
        d.readers.fetch_add(1, Relaxed);
        Ok(Growing { d, f, pos: 0, read_pos: Arc::new(AtomicU64::new(0)) })
    }
}
impl Drop for Growing {
    fn drop(&mut self) {
        self.d.readers.fetch_sub(1, Relaxed);
    }
}
impl Read for Growing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let until = Instant::now() + Duration::from_secs(12);
        loop {
            let have = self.d.written();
            if have > self.pos {
                let n = buf.len().min((have - self.pos) as usize);
                self.f.seek(SeekFrom::Start(self.pos))?;
                let n = self.f.read(&mut buf[..n])?;
                self.pos += n as u64;
                self.read_pos.store(self.pos, Relaxed);
                return Ok(n);
            }
            let mut st = self.d.state.lock();
            match &*st {
                State::Done => return Ok(0),
                State::Failed(e) => return Err(std::io::Error::other(e.clone())),
                State::Running => {}
            }
            if self.d.written() > self.pos {
                continue;
            }
            if self.d.cv.wait_until(&mut st, until).timed_out() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
        }
    }
}
impl Seek for Growing {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let len = self.d.total().unwrap_or_else(|| self.d.written()) as i64;
        let p = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => len + d,
        };
        if p < 0 {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        self.pos = p as u64;
        self.read_pos.store(self.pos, Relaxed);
        Ok(self.pos)
    }
}
impl symphonia::core::io::MediaSource for Growing {
    fn is_seekable(&self) -> bool {
        self.d.total().is_some()
    }
    fn byte_len(&self) -> Option<u64> {
        self.d.total()
    }
}

pub enum Entry {
    Ready(PathBuf),
    Loading(Arc<Download>),
}

pub struct AudioCache {
    pub dir: PathBuf,
    max: AtomicU64,
    pinned: RwLock<HashSet<String>>,
    inflight: Mutex<HashMap<String, Arc<Download>>>,
    since_trim: AtomicUsize,
}

pub const EXTS: [&str; 6] = ["mp3", "flac", "mp4", "m4a", "aac", "lq.mp3"];

/// 123.mp3, 123.lq.mp3 → 123.
fn id_of(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}
fn temp(name: &str) -> bool {
    name.ends_with(".part") || name.ends_with(".dec")
}

impl AudioCache {
    pub fn new(max: u64) -> Arc<Self> {
        Self::at(data_dir().join("cache"), max)
    }
    pub fn at(dir: PathBuf, max: u64) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        Arc::new(AudioCache {
            dir,
            max: AtomicU64::new(max),
            pinned: Default::default(),
            inflight: Default::default(),
            since_trim: AtomicUsize::new(0),
        })
    }
    pub fn set_max(&self, bytes: u64) {
        self.max.store(bytes, Relaxed);
    }
    pub fn max(&self) -> u64 {
        self.max.load(Relaxed)
    }
    /// Скачанное для офлайна: ни лимит, ни «Очистить» его не трогают.
    pub fn set_pinned(&self, ids: HashSet<String>) {
        *self.pinned.write() = ids;
    }
    pub fn path(&self, id: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }
    pub fn find(&self, id: &str, exts: &[&str]) -> Option<PathBuf> {
        exts.iter().map(|e| self.path(id, e)).find(|p| p.exists()).inspect(|p| touch(p))
    }

    pub fn open(self: &Arc<Self>, id: &str, ext: &str, resolve: Resolver) -> Entry {
        let path = self.path(id, ext);
        if path.exists() {
            touch(&path);
            return Entry::Ready(path);
        }
        let key = format!("{id}.{ext}");
        let mut all = self.inflight.lock();
        if let Some(d) = all.get(&key) {
            return Entry::Loading(d.clone());
        }
        let d = Arc::new(Download::new(id, path));
        all.insert(key.clone(), d.clone());
        let (me, dl) = (self.clone(), d.clone());
        tokio::spawn(async move {
            let r = fetch(&dl, resolve).await;
            me.inflight.lock().remove(&key);
            match r {
                Ok(()) => {
                    dl.finish(State::Done);
                    if me.since_trim.fetch_add(1, Relaxed) >= 5 {
                        me.since_trim.store(0, Relaxed);
                        let _ = tokio::task::spawn_blocking(move || me.trim()).await;
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&dl.part);
                    error(format!("Скачивание {}: {e}", dl.id));
                    dl.finish(State::Failed(e.message));
                }
            }
        });
        Entry::Loading(d)
    }
    pub async fn get(self: &Arc<Self>, id: &str, ext: &str, resolve: Resolver) -> ApiResult<PathBuf> {
        match self.open(id, ext, resolve) {
            Entry::Ready(p) => Ok(p),
            Entry::Loading(d) => d.wait_done().await,
        }
    }

    fn files(&self) -> Vec<(PathBuf, String, u64, SystemTime)> {
        std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                let used = m.modified().ok().into_iter().chain(m.accessed().ok()).max()?;
                m.is_file().then(|| (e.path(), e.file_name().to_string_lossy().into_owned(), m.len(), used))
            })
            .collect()
    }
    fn busy(&self) -> HashSet<PathBuf> {
        self.inflight.lock().values().map(|d| d.part.clone()).collect()
    }
    /// (байт в кэше, файлов, байт в офлайне).
    pub fn usage(&self) -> (u64, usize, u64) {
        let pinned = self.pinned.read();
        let (mut b, mut n, mut p) = (0, 0, 0);
        for (_, name, len, _) in self.files() {
            if pinned.contains(id_of(&name)) {
                p += len;
            } else {
                b += len;
                n += 1;
            }
        }
        (b, n, p)
    }
    fn remove(&self, pick: impl Fn(&str) -> bool) -> u64 {
        let busy = self.busy();
        self.files()
            .into_iter()
            .filter(|(p, n, ..)| !busy.contains(p) && pick(id_of(n)))
            .filter(|(p, ..)| std::fs::remove_file(p).is_ok())
            .map(|(_, _, len, _)| len)
            .sum()
    }
    pub fn clear(&self) -> u64 {
        let pinned = self.pinned.read().clone();
        let freed = self.remove(|id| !pinned.contains(id));
        info(format!("Кэш очищен: {} МБ", freed >> 20));
        freed
    }
    pub fn delete(&self, ids: &HashSet<String>) -> u64 {
        self.remove(|id| ids.contains(id))
    }
    /// Удаляет давно не игравшее, пока кэш больше лимита, и брошенные .part.
    pub fn trim(&self) {
        let (busy, pinned, max) = (self.busy(), self.pinned.read().clone(), self.max());
        let mut files = self.files();
        files.sort_by_key(|f| std::cmp::Reverse(f.3));
        let mut total = 0;
        for (p, name, len, _) in files {
            if temp(&name) {
                if !busy.contains(&p) {
                    let _ = std::fs::remove_file(p);
                }
                continue;
            }
            if pinned.contains(id_of(&name)) {
                continue;
            }
            total += len;
            if total > max {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

fn touch(p: &Path) {
    let now = SystemTime::now();
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(p) {
        let _ = f.set_times(std::fs::FileTimes::new().set_accessed(now).set_modified(now));
    }
}

type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;
type Aes256Ctr = ctr::Ctr128BE<aes::Aes256>;

/// Расшифровка «без потерь» прямо по ходу закачки: AES-CTR позволяет начать с любого байта.
fn decrypt(key: &[u8], offset: u64, data: &mut [u8]) -> ApiResult<()> {
    let iv = [0u8; 16];
    let bad = |_| ApiError::msg("неверный ключ файла");
    if key.len() == 32 {
        let mut c = Aes256Ctr::new_from_slices(key, &iv).map_err(bad)?;
        c.seek(offset);
        c.apply_keystream(data);
    } else {
        let mut c = Aes128Ctr::new_from_slices(key, &iv).map_err(bad)?;
        c.seek(offset);
        c.apply_keystream(data);
    }
    Ok(())
}

async fn fetch(d: &Download, resolve: Resolver) -> ApiResult<()> {
    let io = |e: std::io::Error| ApiError::msg(format!("не пишется на диск: {e}"));
    let mut f = std::fs::File::create(&d.part).map_err(io)?;
    let mut segments_done = 0;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let r = async {
            let src = resolve().await?;
            if src.segments.is_empty() {
                copy(d, &mut f, &src).await
            } else {
                copy_segments(d, &mut f, &src.segments, &mut segments_done).await
            }
        }
        .await;
        match r {
            Ok(()) => break,
            // «нет прав», «нет такого трека» — повторять незачем
            Err(e) if attempt >= 4 || e.is(&[401, 403, 404]) => return Err(e),
            Err(e) => {
                warn(format!("Скачивание {}: попытка {attempt}: {e}", d.id));
                tokio::time::sleep(Duration::from_secs(attempt)).await;
            }
        }
    }
    f.flush().map_err(io)?;
    drop(f);
    std::fs::rename(&d.part, &d.path).map_err(io)
}

async fn copy(d: &Download, f: &mut std::fs::File, src: &AudioSource) -> ApiResult<()> {
    let key = src.key.as_deref().map(hex::decode).transpose().map_err(|_| ApiError::msg("неверный ключ файла"))?;
    let from = d.written();
    let mut req = client().get(route(&src.url));
    if from > 0 {
        req = req.header("range", format!("bytes={from}-"));
    }
    let resp = tokio::time::timeout(Duration::from_secs(20), req.send()).await.map_err(|_| ApiError::msg("сервер молчит"))??;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        return Err(ApiError::http(format!("файл не отдаётся (HTTP {status})"), status));
    }
    let mut pos = from;
    if from > 0 && status != 206 {
        if d.readers.load(Relaxed) > 0 {
            return Err(ApiError::msg("сервер не умеет докачку"));
        }
        f.set_len(0).and_then(|_| f.rewind()).map_err(|e| ApiError::msg(e.to_string()))?;
        d.written.store(0, Release);
        pos = 0;
    }
    if let Some(len) = resp.content_length().filter(|l| *l > 0) {
        d.total.store((pos + len) as i64, Relaxed);
    }
    let mut body = resp.bytes_stream();
    loop {
        // обрыв — это когда сервер молчит 20 секунд, а не когда файл большой
        let next = tokio::time::timeout(Duration::from_secs(20), body.next()).await.map_err(|_| ApiError::msg("сервер перестал присылать данные"))?;
        let Some(chunk) = next else { break };
        let mut chunk = chunk?.to_vec();
        if let Some(k) = &key {
            decrypt(k, pos, &mut chunk)?;
        }
        f.write_all(&chunk).map_err(|e| ApiError::msg(format!("не пишется на диск: {e}")))?;
        pos += chunk.len() as u64;
        d.written.store(pos, Release);
        d.wake();
    }
    match d.total() {
        Some(t) if pos < t => Err(ApiError::msg("связь оборвалась")),
        _ => Ok(()),
    }
}

/// Сегмент целиком в память и только потом в файл: при обрыве не останется половины. ID3 в начале вырезаем.
async fn copy_segments(d: &Download, f: &mut std::fs::File, segs: &[String], done: &mut usize) -> ApiResult<()> {
    while *done < segs.len() {
        let get = async { client().get(route(&segs[*done])).send().await?.error_for_status()?.bytes().await };
        let data = tokio::time::timeout(Duration::from_secs(20), get).await.map_err(|_| ApiError::msg("сегмент не загрузился"))??;
        let data = strip_id3(&data);
        f.write_all(data).map_err(|e| ApiError::msg(e.to_string()))?;
        d.written.fetch_add(data.len() as u64, AcqRel);
        d.wake();
        *done += 1;
    }
    d.total.store(d.written() as i64, Relaxed);
    Ok(())
}
fn strip_id3(mut d: &[u8]) -> &[u8] {
    while d.len() >= 10 && &d[..3] == b"ID3" {
        let size = d[6..10].iter().fold(0usize, |a, b| a << 7 | (b & 0x7F) as usize);
        let next = 10 + size + if d[5] & 0x10 != 0 { 10 } else { 0 };
        if next > d.len() {
            break;
        }
        d = &d[next..];
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn dir() -> PathBuf {
        std::env::temp_dir().join(format!("ut-cache-{}", rand::random::<u64>()))
    }
    /// Сервер, который первый раз обрывает связь на середине, а дальше честно отдаёт Range.
    async fn flaky(data: Vec<u8>) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let mut first = true;
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut b = vec![0; 4096];
                let n = s.read(&mut b).await.unwrap();
                let req = String::from_utf8_lossy(&b[..n]).to_lowercase();
                let from = req.split("bytes=").nth(1).and_then(|x| x.split('-').next()).and_then(|x| x.parse::<usize>().ok());
                let part = &data[from.unwrap_or(0)..];
                let st = if from.is_some() { "206 Partial Content" } else { "200 OK" };
                let _ = s.write_all(format!("HTTP/1.1 {st}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len()).as_bytes()).await;
                let send = if std::mem::take(&mut first) { part.len() / 2 } else { part.len() };
                let _ = s.write_all(&part[..send]).await;
            }
        });
        format!("http://{addr}/f")
    }

    #[tokio::test]
    async fn resumes_and_decrypts_on_the_fly() {
        let plain: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let key = [7u8; 16];
        let mut enc = plain.clone();
        decrypt(&key, 0, &mut enc).unwrap();
        let url = flaky(enc).await;
        let c = AudioCache::at(dir(), 1 << 30);
        let src = AudioSource { url, key: Some(hex::encode(key)), segments: vec![] };
        let r: Resolver = Arc::new(move || {
            let s = src.clone();
            Box::pin(async move { Ok(s) })
        });
        let Entry::Loading(d) = c.open("1", "flac", r) else { panic!() };
        d.wait_bytes(1000).await.unwrap();
        // читаем, пока качается
        let g = d.clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut out = vec![];
            Growing::open(g).unwrap().read_to_end(&mut out).unwrap();
            out
        })
        .await
        .unwrap();
        assert!(read == plain);
        assert!(std::fs::read(d.wait_done().await.unwrap()).unwrap() == plain);
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn trim_keeps_recent_and_pinned() {
        let c = AudioCache::at(dir(), 250);
        for (i, id) in ["old", "pin", "mid", "new"].iter().enumerate() {
            let p = c.path(id, "mp3");
            std::fs::write(&p, [0u8; 100]).unwrap();
            let t = SystemTime::now() - Duration::from_secs(1000 - i as u64 * 100);
            std::fs::File::options().write(true).open(&p).unwrap().set_times(std::fs::FileTimes::new().set_accessed(t).set_modified(t)).unwrap();
        }
        std::fs::write(c.path("x", "mp3.part"), b"1").unwrap();
        c.set_pinned(HashSet::from(["pin".to_string()]));
        c.trim();
        let have = |i: &str| c.path(i, "mp3").exists();
        assert!(!have("old") && have("pin") && have("mid") && have("new") && !c.path("x", "mp3.part").exists());
        c.clear();
        assert!(have("pin") && !have("new"));
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn id3_is_cut() {
        let mut v = b"ID3\x04\0\0\0\0\0\x02ab".to_vec();
        v.extend(b"\xFF\xFBdata");
        assert_eq!(strip_id3(&v), b"\xFF\xFBdata");
    }
}
