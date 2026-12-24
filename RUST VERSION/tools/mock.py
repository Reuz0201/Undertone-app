#!/usr/bin/env python3
"""Заглушка Яндекс Музыки, Spotify, LRCLIB и GitHub — проверить приложение без интернета и аккаунтов.
UNDERTONE_MOCK=http://127.0.0.1:9999 направляет сюда все запросы ядра в виде /<хост>/<путь>."""
import hashlib, io, json, math, os, random, re, subprocess, sys, threading, time, urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 9999
DIR = os.environ.get("MOCK_DIR", "/tmp/ut-mock")
os.makedirs(DIR, exist_ok=True)
SR = 44100

ARTISTS = ["Полярный круг", "Mira Solen", "Дом у воды", "Kassette 84", "Лиса и порох", "Northwind Tapes", "Артём Ладо", "Glasshaus"]
WORDS = "Город засыпает|Медленный свет|Paper Moons|Кофе на крыше|Стеклянный январь|Low Orbit|Под тем же небом|Ночной экспресс|Satellite Hearts|Обратный билет|Тёплый шум|Neon Garden|Письма без марок|Дальше только снег|Echo Park|Сто первый километр|Слово на дорожку|Velvet Static|Мы из одного двора|Half Awake|Синий автобус|Последний трамвай|Afterglow|Не выключай|Маяк".split("|")
ALBUMS = ["Карта неба", "Soft Machines", "Берег", "Второй этаж", "Night Drive", "Черновики"]
BPM = [120, 124, 122, 128, 96, 126, 118, 140]
KEYS = [(9, 1), (0, 0), (4, 1), (7, 0), (2, 1), (5, 0), (9, 1), (11, 1)]
SECS = float(os.environ.get("MOCK_SECS", "75"))

def song(i):
    path = f"{DIR}/{i}-{SECS:g}.mp3"
    if os.path.exists(path):
        return path
    bpm, (root, minor) = BPM[i % 8], KEYS[i % 8]
    beat = 60 / bpm
    n = int(SECS * SR)
    t = np.arange(n) / SR
    bars = int(SECS / (beat * 4))
    out = np.zeros((n, 2), np.float32)
    kick_t = np.arange(int(.22 * SR)) / SR
    kick = np.sin(2 * np.pi * (48 * kick_t + 4 * (1 - np.exp(-35 * kick_t)))) * np.exp(-12 * kick_t) * .8
    rng = np.random.default_rng(i)
    hat = rng.normal(size=int(.05 * SR)) * np.exp(-90 * np.arange(int(.05 * SR)) / SR) * .1
    snare = rng.normal(size=int(.16 * SR)) * np.exp(-25 * np.arange(int(.16 * SR)) / SR) * .22
    def put(x, at, g=(1, 1)):
        a = int(at * SR)
        x = x[: max(0, n - a)]
        out[a:a + len(x), 0] += x * g[0]
        out[a:a + len(x), 1] += x * g[1]
    prog = [0, 5, 3, 4] if not minor else [0, 5, 2, 6]
    scale = [0, 2, 3, 5, 7, 8, 10] if minor else [0, 2, 4, 5, 7, 9, 11]
    for b in range(bars):
        full = 4 <= b < bars - 4
        for k in range(4):
            at = (b * 4 + k) * beat
            if full:
                put(kick, at)
                if k % 2: put(snare, at)
            put(hat, at + beat / 2, (.7, 1))
            put(hat * .6, at, (1, .7))
        deg = prog[b % 4]
        tt = np.arange(int(beat * 4 * SR)) / SR
        env = np.minimum(1, tt * 30) * np.minimum(1, (tt[-1] - tt) * 30 + .001)
        for j in (0, 2, 4):
            s = scale[(deg + j) % 7] + 12 * ((deg + j) // 7)
            f = 130.8 * 2 ** ((root + s) / 12)
            w = sum(np.sin(2 * np.pi * f * h * tt * (1 + .001 * j)) / h for h in (1, 2, 3)) * env
            put(w.astype(np.float32) * (.055 if full else .035), b * 4 * beat, (1 - .2 * j / 4, .8 + .2 * j / 4))
        if full:
            f = 65.4 * 2 ** ((root + scale[deg % 7]) / 12)
            put((np.sin(2 * np.pi * f * tt) * env * .22).astype(np.float32), b * 4 * beat)
            for q in range(8):
                s = scale[(deg + int(rng.integers(0, 5))) % 7]
                f = 523 * 2 ** ((root + s) / 12)
                tn = np.arange(int(beat / 2 * SR)) / SR
                put((np.sin(2 * np.pi * f * tn) * np.exp(-6 * tn) * .07).astype(np.float32), (b * 4 + q / 2) * beat, (.6, 1))
    out = np.tanh(out * 1.1)
    raw = (out * 32000).astype("<i2").tobytes()
    subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "s16le", "-ar", str(SR), "-ac", "2", "-i", "-", "-b:a", "192k", path + ".tmp.mp3"], input=raw, check=True)
    os.rename(path + ".tmp.mp3", path)
    return path

PAL = [((226, 88, 62), (38, 24, 48), (247, 190, 96)), ((40, 96, 148), (12, 24, 44), (150, 214, 226)), ((92, 140, 88), (20, 36, 30), (226, 214, 150)),
       ((172, 74, 120), (32, 16, 40), (244, 170, 160)), ((214, 164, 60), (52, 30, 20), (250, 232, 190)), ((96, 84, 190), (18, 16, 48), (190, 170, 250)),
       ((60, 150, 140), (12, 34, 40), (230, 236, 210)), ((190, 60, 60), (28, 14, 18), (240, 200, 170))]
def cover(i):
    path = f"{DIR}/c{i}.jpg"
    if not os.path.exists(path):
        r = random.Random(i * 7 + 3)
        a, b, c = PAL[i % len(PAL)]
        im = Image.new("RGB", (500, 500), b)
        d = ImageDraw.Draw(im)
        for _ in range(3):
            x, y, s = r.randint(-100, 500), r.randint(-100, 500), r.randint(200, 460)
            d.ellipse((x, y, x + s, y + s), fill=r.choice([a, c, a]))
        im = im.filter(ImageFilter.GaussianBlur(r.choice([0, 26, 60])))
        d = ImageDraw.Draw(im)
        k = i % 4
        if k == 0:
            for y in range(280, 500, 22): d.rectangle((0, y, 500, y + 7), fill=b)
        elif k == 1: d.ellipse((150, 150, 350, 350), fill=c)
        elif k == 2: d.polygon([(0, 500), (210, 190), (330, 330), (400, 260), (500, 420), (500, 500)], fill=b)
        else:
            for x in range(60, 460, 56): d.rectangle((x, 500 - r.randint(80, 380), x + 34, 500), fill=c)
        im.save(path, quality=88)
    return open(path, "rb").read()

N = 60
def track(i):
    r = random.Random(i)
    a = [ARTISTS[i % len(ARTISTS)]] + ([ARTISTS[(i + 3) % len(ARTISTS)]] if i % 5 == 4 else [])
    return dict(n=i, title=WORDS[i % len(WORDS)] + ("" if i < len(WORDS) else f" {i // len(WORDS) + 1}"), version="Live" if i % 11 == 7 else "",
                artists=a, album=ALBUMS[i % len(ALBUMS)], year=2016 + i % 10, ms=int(SECS * 1000))
def img(i): return f"http://127.0.0.1:{PORT}/cover/{i % 24}/%%.jpg"
def yt(i):
    t = track(i)
    return {"id": str(1000 + i), "title": t["title"], "version": t["version"], "artists": [{"id": str(ARTISTS.index(a) + 1), "name": a} for a in t["artists"]],
            "albums": [ya(i % len(ALBUMS))], "durationMs": t["ms"], "coverUri": img(i), "available": i % 23 != 22, "lyricsInfo": {"hasAvailableSyncLyrics": i % 3 != 2, "hasAvailableTextLyrics": True}}
def ya(a):
    return {"id": str(a + 1), "title": ALBUMS[a], "year": 2018 + a, "coverUri": img(a + 5), "trackCount": 10, "type": "single" if a == 3 else "album", "artists": [{"id": str(a + 1), "name": ARTISTS[a]}]}
def yar(a): return {"id": str(a + 1), "name": ARTISTS[a], "cover": {"uri": img(a + 9)}, "genres": ["инди", "электроника"], "likesCount": 18230 * (a + 1)}
def ypl(k): return {"kind": str(k), "uid": 42, "title": ["В дорогу", "Для работы", "Сборы", "Дождь"][k % 4], "trackCount": 12, "revision": 3, "owner": {"uid": 42, "name": "Никита"}, "cover": {"uri": img(k + 12)}, "durationMs": 1}
LIKES = [str(1000 + i) for i in range(0, N, 1)]

ID = lambda p, i: (p + hashlib.md5(f"{p}{i}".encode()).hexdigest())[:22]
TID = {ID("t", i): i for i in range(N)}
def simg(i): return [{"url": f"http://127.0.0.1:{PORT}/cover/{i % 24}/x.jpg", "width": 300, "height": 300}]
def sal(a): return {"id": ID("a", a), "name": ALBUMS[a % 6], "album_type": "single" if a % 3 == 2 else "album", "release_date": f"{2018 + a % 8}-01-01", "total_tracks": 10, "images": simg(a + 5), "artists": [sar(a % 8)], "label": "Mock Records", "type": "album"}
def sar(a): return {"id": ID("r", a), "name": ARTISTS[a], "images": simg(a + 9), "genres": ["indie", "electronic"], "followers": {"total": 90210}, "type": "artist"}
def st(i):
    t = track(i)
    return {"type": "track", "id": ID("t", i), "name": t["title"], "artists": [{"id": ID("r", ARTISTS.index(a)), "name": a} for a in t["artists"]], "album": sal(i % 6), "duration_ms": t["ms"], "is_playable": True}
def sep(i): return {"type": "episode", "id": ID("e", i), "name": f"Выпуск {i + 1}: {WORDS[i % 25]}", "duration_ms": 1800000, "images": simg(i + 2), "show": sshow(0)}
def sshow(i): return {"id": ID("w", i), "name": ["Разбор полётов", "Ночной эфир", "Как это звучит"][i % 3], "publisher": "Студия «Мост»", "description": "Подкаст о музыке", "images": simg(i + 15), "total_episodes": 12, "type": "show"}
def spl(k, own=True): return {"id": ID("p", k), "name": ["Вечер", "Бег", "Фокус", "Старое доброе"][k % 4], "description": "Собрано вручную", "owner": {"id": "nikita" if own else "olga", "display_name": "Никита" if own else "Ольга"}, "images": simg(k + 18), "items": {"total": 14}, "type": "playlist"}
def page(items, q):
    o, l = int(q.get("offset", 0)), int(q.get("limit", 20))
    return {"items": items[o:o + l], "total": len(items), "offset": o, "limit": l, "next": None}

LRC = "\n".join(f"[00:{2 + i * 4:02d}.00]{s}" for i, s in enumerate(["Lights go down along the river", "Every window holds a name", "", "I was counting all the bridges", "You were walking in the rain", "Hold the line and hear it hum", "We are nearly, nearly home", "Say it slowly, say it once", "I am learning how to stay", "", "Morning folds the maps away"]))
PLAYER = {"device": None, "playing": False, "track": None, "at": time.time(), "pos": 0}
LOG = []

KEY = bytes(range(16))


def lossless(i, codec):
    """FLAC, как его отдаёт Яндекс: зашифрован AES-CTR с нулевым счётчиком."""
    from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
    path = f"{DIR}/{i}.{codec}"
    if not os.path.exists(path):
        kind = ["-f", "mp4", "-strict", "-2"] if codec == "flac-mp4" else ["-f", "flac"]
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-i", song(int(i) % 8), "-c:a", "flac", "-sample_fmt", "s16", *kind, path], check=True)
    e = Cipher(algorithms.AES(KEY), modes.CTR(bytes(16))).encryptor()
    return e.update(open(path, "rb").read())


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def out(self, data, kind="application/json", code=200, extra=()):
        if not isinstance(data, bytes): data = json.dumps(data, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Access-Control-Allow-Origin", "*")
        for k, v in extra: self.send_header(k, v)
        self.end_headers()
        try: self.wfile.write(data)
        except OSError: pass
    def handle_any(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n).decode("utf8", "replace")
        u = urllib.parse.urlsplit(self.path)
        q = dict(urllib.parse.parse_qsl(u.query))
        host, _, p = urllib.parse.unquote(u.path[1:]).partition("/")
        p = "/" + p
        LOG.append(f"{self.command} {host}{p} {u.query} {body[:200]}")
        if host == "log": return self.out(LOG)
        if host == "cover": return self.out(cover(int(p.split("/")[1])), "image/jpeg", extra=[("Cache-Control", "max-age=3600")])
        if host == "lossless.mock":
            d = lossless(*p[1:].split(".", 1))
            if m := re.match(r"bytes=(\d+)-(\d*)", self.headers.get("Range") or ""):
                a, b = int(m[1]), min(int(m[2] or len(d) - 1), len(d) - 1)
                return self.out(d[a:b + 1], "audio/flac", 206, [("Content-Range", f"bytes {a}-{b}/{len(d)}")])
            return self.out(d, "audio/flac")
        if host == "audio" or host == "mp3.mock":
            i = int(re.search(r"(\d+)\.mp3", p).group(1))
            d = open(song(i % 8), "rb").read()
            m = re.match(r"bytes=(\d+)-", self.headers.get("Range") or "")
            if m:
                a = int(m.group(1))
                return self.out(d[a:], "audio/mpeg", 206, [("Content-Range", f"bytes {a}-{len(d) - 1}/{len(d)}")])
            return self.out(d, "audio/mpeg")
        f = {"api.music.yandex.net": self.ya, "api.spotify.com": self.sp}.get(host)
        if f: return f(p, q, body)
        if host == "login.yandex.ru": return self.out({"is_avatar_empty": True})
        if host == "oauth.yandex.ru":
            if p == "/device/code": return self.out({"device_code": "d", "user_code": "QK7F2M", "verification_url": "https://ya.ru/device", "interval": 5, "expires_in": 300})
            return self.out({"error": "authorization_pending"}, code=400)
        if host == "storage.mock":
            if p.startswith("/info/"): return self.out(f"<x><host>mp3.mock</host><path>/{p[6:]}.mp3</path><ts>1</ts><s>s</s></x>".encode(), "text/xml")
            return self.out(LRC.encode(), "text/plain; charset=utf-8")
        if host == "lrclib.net": return self.out({"duration": SECS, "syncedLyrics": LRC}) if "get" in p else self.out([])
        if host == "translate.googleapis.com":
            t = urllib.parse.parse_qs(body).get("q", [""])[0].split("\n")
            return self.out([[[("Перевод: " + x if x else "") + "\n", x + "\n"] for x in t], None, "en"])
        if host == "accounts.spotify.com": return self.out({"access_token": "sp-token", "expires_in": 3600, "refresh_token": "r"})
        self.out({"message": "not found"}, code=404)
    do_GET = do_POST = do_PUT = do_DELETE = handle_any

    def ya(self, p, q, body):
        ok = lambda v: self.out({"result": v})
        form = {k: v[0] for k, v in urllib.parse.parse_qs(body).items()} if body[:1] != "{" else {}
        if p == "/account/status": return ok({"account": {"uid": 42, "login": "nikita", "displayName": "Никита К."}, "plus": {"hasPlus": True}})
        if re.match(r"/users/\d+/likes/tracks$", p): return ok({"library": {"revision": 5, "tracks": [{"id": i, "albumId": "1"} for i in LIKES]}})
        if "/likes/tracks/" in p or "/dislikes/" in p: return ok({"revision": 6})
        if p == "/tracks": return ok([yt(int(i.split(":")[0]) - 1000) for i in form["track-ids"].split(",")])
        if m := re.match(r"/tracks/(\d+)/download-info", p): return ok([{"codec": "mp3", "bitrateInKbps": 320, "preview": False, "downloadInfoUrl": f"https://storage.mock/info/{int(m[1]) - 1000}"}])
        if p == "/get-file-info":
            i = int(q["trackId"]) - 1000
            codec = "flac-mp4" if i % 2 else "flac"
            return ok({"downloadInfo": {"codec": codec, "url": f"https://lossless.mock/{i}.{codec}", "key": KEY.hex(), "r128": {"i": -9.0}}})
        if m := re.match(r"/tracks/(\d+)/lyrics", p): return ok({"downloadUrl": "https://storage.mock/lrc"}) if q["format"] == "LRC" else self.out({}, code=404)
        if m := re.match(r"/tracks/(\d+)/similar", p): return ok({"similarTracks": [yt(i) for i in range(20, 32)]})
        if p == "/search":
            pg = int(q.get("page", 0))
            r = {"tracks": {"total": 48, "results": [yt((i + pg * 20) % N) for i in range(20)] if pg < 3 else []}}
            if q["type"] == "all":
                r |= {"best": {"type": "artist", "result": yar(1)}, "artists": {"results": [yar(i) for i in range(6)]}, "albums": {"results": [ya(i) for i in range(6)]}, "playlists": {"results": [ypl(i) | {"uid": 77, "owner": {"uid": 77, "name": "Ольга"}} for i in range(4)]}}
            return ok(r)
        if m := re.match(r"/artists/(\d+)/brief-info", p):
            a = int(m[1]) - 1
            return ok({"artist": yar(a % 8), "albums": [ya(i) for i in range(6)], "alsoAlbums": [ya(2)], "similarArtists": [yar(i) for i in range(4)]})
        if re.match(r"/artists/\d+/tracks", p): return ok({"tracks": [yt(i) for i in range(1, 25, 2)]})
        if m := re.match(r"/albums/(\d+)/with-tracks", p): return ok(ya(int(m[1]) - 1) | {"volumes": [[yt(i) for i in range(int(m[1]) - 1, N, 6)]]})
        if re.match(r"/users/\d+/playlists/list", p): return ok([ypl(i) for i in range(4)])
        if m := re.match(r"/users/\d+/playlists/(\d+)$", p): return ok(ypl(int(m[1])) | {"tracks": [{"id": str(1000 + i), "track": yt(i)} for i in range(int(m[1]), 40, 3)]})
        if "/playlists/" in p: return ok(ypl(1))
        if p == "/rotor/session/new" or p.endswith("/tracks"):
            r = random.Random(time.time())
            return ok({"radioSessionId": "w1", "batchId": "b", "sequence": [{"track": yt(i)} for i in r.sample(range(N - 40), 5)]})
        return ok("ok")

    def sp(self, p, q, body):
        p = p.removeprefix("/v1")
        o = self.out
        if p == "/me": return o({"id": "nikita", "display_name": "Никита", "product": "premium", "images": []})
        if p == "/me/tracks": return o(page([{"track": st(i)} for i in range(N)], q))
        if p == "/me/playlists": return o(page([spl(i) for i in range(4)] + [spl(5, False)], q))
        if p == "/me/albums": return o(page([{"album": sal(i)} for i in range(9)], q))
        if p == "/me/following": return o({"artists": {"items": [sar(i) for i in range(8)], "cursors": {}}})
        if p == "/me/shows": return o(page([{"show": sshow(i)} for i in range(3)], q))
        if p == "/me/audiobooks": return o(page([], q))
        if p == "/me/episodes": return o(page([{"episode": sep(i)} for i in range(5)], q))
        if p == "/me/library/contains": return o([True])
        if p == "/me/library": return o({})
        if p == "/me/top/artists": return o(page([sar(i) for i in range(8)], q))
        if p == "/me/top/tracks": return o(page([st(i) for i in range(5, 40)], q))
        if p == "/me/player/recently-played": return o({"items": [{"track": st(i)} for i in range(10)]})
        if p == "/me/player/devices": return o({"devices": [{"id": "pc", "name": "Мой ПК", "type": "Computer", "is_active": True, "is_restricted": False}, {"id": "ph", "name": "Телефон", "type": "Smartphone", "is_active": False, "is_restricted": False}]})
        if p == "/me/player":
            if self.command == "PUT": return o({})
            if not PLAYER["track"]: return o(b"", code=204)
            pos = PLAYER["pos"] + ((time.time() - PLAYER["at"]) * 1000 if PLAYER["playing"] else 0)
            t = st(TID.get(PLAYER["track"], 0))
            if pos >= t["duration_ms"]: PLAYER.update(playing=False, pos=0); pos = 0
            return o({"device": {"id": "pc"}, "is_playing": PLAYER["playing"], "progress_ms": int(pos), "item": t})
        if p.startswith("/me/player/"):
            pos = PLAYER["pos"] + ((time.time() - PLAYER["at"]) * 1000 if PLAYER["playing"] else 0)
            c = p.split("/")[-1]
            if c == "play":
                b = json.loads(body or "{}")
                if b.get("uris"): PLAYER.update(track=b["uris"][0].split(":")[-1], pos=b.get("position_ms", 0))
                else: PLAYER.update(pos=pos)
                PLAYER.update(playing=True)
            if c == "pause": PLAYER.update(playing=False, pos=pos)
            if c == "seek": PLAYER.update(pos=int(q["position_ms"]))
            PLAYER.update(at=time.time())
            return o(b"", code=204)
        if p == "/search":
            r = {}
            for k in q["type"].split(","):
                all_ = {"track": [st(i) for i in range(N)], "artist": [sar(i) for i in range(8)], "album": [sal(i) for i in range(20)], "playlist": [spl(i, False) for i in range(12)], "show": [sshow(i) for i in range(3)], "episode": [sep(i) for i in range(12)], "audiobook": []}[k]
                r[k + "s"] = page(all_, q)
            return o(r)
        if m := re.match(r"/artists/([^/]+)/albums", p): return o(page([sal(i) for i in range(14)], q))
        if m := re.match(r"/artists/([^/]+)$", p): return o(next((sar(i) for i in range(8) if ID("r", i) == m[1]), sar(0)))
        if m := re.match(r"/albums/([^/]+)$", p):
            a = next((i for i in range(30) if ID("a", i) == m[1]), 0)
            return o(sal(a) | {"tracks": page([st(i) for i in range(a % 6, N, 6)], {"limit": 50})})
        if m := re.match(r"/playlists/([^/]+)/items", p): return o(page([{"item": st(i)} for i in range(3, 45, 3)], q))
        if m := re.match(r"/playlists/([^/]+)$", p):
            k = next((i for i in range(20) if ID("p", i) == m[1]), 0)
            return o(spl(k, k < 4))
        if m := re.match(r"/shows/([^/]+)/episodes", p): return o(page([sep(i) for i in range(12)], q))
        if re.match(r"/shows/", p): return o(sshow(0))
        if p == "/tracks": return o({"tracks": [st(TID.get(i, 0)) for i in q["ids"].split(",")]})
        o({"error": {"status": 404, "message": "not found"}}, code=404)

if __name__ == "__main__":
    for i in range(8): song(i)
    print("готово", PORT, flush=True)
    ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
