// Быстрый поиск, вход, итоги, обновление, реакции, предложения гостей.
import { $fill, $add, h, icon, ic, btn, art, $, $$, shade, debounce, time, artists, fullTitle, toast, ask, pills, plural, coverUrl } from './dom.js';
import { call, run, shell } from './api.js';
import { S, go, openPage, trackMenu, copy } from './store.js';
import { follow } from './pages.js';

// ── Ctrl+K ──
export function quick() {
  if ($('.kq')) return;
  const input = h('input', { placeholder: 'Трек, артист, альбом или ссылка', autocomplete: 'off', spellcheck: false }), res = h('div.res'); let items = [], sel = 0, gen = 0;
  const s = shade(h('div.kq', { role: 'dialog', 'aria-label': 'Быстрый поиск' }, h('label.field', { html: icon('search', 20) }, input, h('kbd', 'Esc')), res, h('footer', '↑ ↓ выбрать, Enter включить, Ctrl+Enter сыграть следующим')));
  const mark = () => { $$('.ki', res).forEach((e, i) => { e.classList.toggle('on', i === sel); if (i === sel) e.scrollIntoView({ block: 'nearest' }); }); };
  const act = (i, next) => { const x = items[i]; if (!x) return; s.close(); x.go(next); };
  const show = (groups, note) => {
    items = []; sel = 0;
    $fill(res, ...groups.filter(g => g[1]?.length).flatMap(([t, v]) => [h('h4', t), ...v.map(x => { const i = items.push(x) - 1; return h('button.ki', { onclick: e => act(i, e.ctrlKey), onmousemove: () => { if (sel !== i) { sel = i; mark(); } }, oncontextmenu: e => { if (x.track) { e.preventDefault(); trackMenu(e, x.track); } } }, x.icon ? h('div.art', { html: icon(x.icon, 20) }) : art(x.cover, 40, { round: x.round }), h('div.grow', h('b.cut', x.title), h('small.cut', x.sub)), x.time && h('span.dim.num', x.time)); })]));
    if (!items.length) $add(res, h('p.dim', { style: 'padding:18px 12px' }, note)); mark();
  };
  const T = (l, label) => (l?.tracks || []).map((t, i) => ({ track: t, cover: t.CoverUri, title: fullTitle(t), sub: artists(t), time: time(t.DurationMs / 1000), go: next => next ? run('playNext', { id: t.Id }) : run('play', { list: l.list, id: t.Id, index: i, source: 3, label }) }));
  const O = (v, kind) => (v || []).map(o => ({ cover: o.CoverUri, round: kind === 'artist', title: o.Name || o.Title, sub: kind === 'artist' ? 'Артист' : kind === 'album' ? `Альбом, ${(o.Artists || []).map(a => a.Name).join(', ')}` : `Плейлист, ${o.OwnerName}`, go: () => openPage(kind, kind === 'playlist' ? o.Kind : o.Id, o.OwnerUid) }));
  const find = async () => {
    const q = input.value.trim(), g = ++gen;
    try {
      const r = await call('quick', { q }); if (g !== gen) return;
      if (r.link) return show([['Ссылка', [{ icon: 'link', title: 'Открыть ссылку', sub: { track: 'Трек', album: 'Альбом', artist: 'Артист', playlist: 'Плейлист' }[r.link.kind], go: () => follow(r.link) }]]]);
      if (r.recent) return show([['Недавно слушали', T(r.recent, 'Недавнее')]], 'Начни печатать: найду треки, артистов и альбомы');
      show([['Лучшее совпадение', r.best ? O([r.best.item], r.best.kind) : []], ['Треки', T(r.tracks, '')], ['Мои файлы', T(r.local, 'Мои файлы')], ['Артисты', O(r.artists, 'artist')], ['Альбомы', O(r.albums, 'album')], ['Плейлисты', O(r.playlists, 'playlist')], ['Ещё', [{ icon: 'search', title: `Все результаты по «${q}»`, sub: 'Открыть страницу поиска', go: () => go('search', { q }) }]]]);
    } catch (e) { if (g === gen) show([], String(e)); }
  };
  input.oninput = debounce(find, 200);
  input.onkeydown = e => { const n = items.length, d = { ArrowDown: 1, ArrowUp: -1 }[e.key]; if (d && n) { e.preventDefault(); sel = (sel + d + n) % n; mark(); } if (e.key === 'Enter') { e.preventDefault(); act(sel, e.ctrlKey); } };
  input.focus(); find();
}

// ── вход ──
let authEl = null;
export function auth(v) {
  if (!v?.open) { authEl?.close(); authEl = null; return; }
  const old = authEl; authEl = null; old?.close();
  const x = v.cancelable ? ic('x', 'Закрыть', () => run('authCancel')) : '';
  const back = h('button.dim', { style: 'margin-top:18px', onclick: () => run('auth', {}) }, 'Другой сервис');
  let body;
  if (!v.service) {
    const NOTE = { yandex: 'Моя волна, лайки, плейлисты. Вход по коду', spotify: 'Медиатека, миксы, подкасты. Нужен Premium', soundcloud: 'Лайки и поиск. Вход через браузер' };
    body = [h('p', v.cancelable ? 'Между аккаунтами можно переключаться в меню профиля.' : 'Выбери, откуда слушать музыку. Второй сервис можно подключить потом.'), v.services.map(s => h('button.svc', { onclick: () => run('auth', { service: s.id }) }, h('div.grow', h('b', s.title), h('small', s.connected ? 'Вход уже есть' : NOTE[s.id])), h('span', { html: icon('right', 20) })))];
  } else if (v.service === 'yandex') {
    const t = h('input', { placeholder: 'или вставь access_token', onkeydown: e => e.key === 'Enter' && run('authToken', { token: t.value }) });
    body = [h('p', v.reason || 'Открой страницу Яндекса на любом устройстве и введи код:'), h('div.code', { 'aria-live': 'polite' }, v.code || '······'), h('div.acts', { style: 'justify-content:center' }, btn('Открыть ' + (v.url || 'ya.ru/device').replace('https://', ''), () => run('openUrl', { url: v.url || 'https://ya.ru/device' }), { cls: 'main', i: 'open' }), btn('Скопировать код', () => copy(v.code, 'Код скопирован'), { i: 'copy' })), h('p', { style: 'text-align:center' }, v.status), h('div.field', t, btn('Войти', () => run('authToken', { token: t.value }), { cls: 'sm' })), back];
  } else if (v.key) {
    const id = h('input', { placeholder: 'Client ID', value: v.key.id || '', spellcheck: false }), sec = h('input', { placeholder: 'Client Secret', spellcheck: false });
    const save = () => call('authKey', { service: v.service, id: id.value, secret: sec.value }).catch(e => toast(String(e), 4));
    body = [h('p', v.key.reason || (v.service === 'spotify' ? 'Один раз нужен свой ключ Spotify. В Dashboard создай приложение: Redirect URI как ниже, APIs — Web API и Web Playback SDK, а в User Management добавь свою почту. Потом вставь сюда Client ID, он останется только на этом устройстве.' : 'Зарегистрируй приложение SoundCloud с Redirect URI ниже и вставь ключи, они останутся только на этом устройстве.')),
      h('div.field', h('span.grow.cut', { style: 'user-select:text' }, v.key.redirect), btn('Скопировать', () => copy(v.key.redirect, 'Redirect URI скопирован'), { cls: 'sm' })), h('div.field', id), v.key.secret && h('div.field', sec), h('div.foot', btn('Открыть Dashboard', () => run('openUrl', { url: v.key.dashboard }), { i: 'open' }), btn('Сохранить и войти', save, { cls: 'main' })), back];
  } else {
    body = [h('p', v.reason || `Откроется браузер. Войди в ${v.title} и разреши доступ Undertone.`), h('p', v.status), v.service === 'spotify' && h('p', 'Без Premium Spotify в сторонних плеерах не играет. Эквалайзер, эффекты, DJ и офлайн на Spotify не действуют.'), h('div.foot', { style: 'justify-content:flex-start' }, v.url && btn('Открыть браузер снова', () => run('openUrl', { url: v.url }), { i: 'open' }), v.retry && btn('Повторить', () => run('authAgain', { service: v.service }), { i: 'refresh' }), btn('Ключ приложения', () => run('authKey', { service: v.service }), { i: 'key' })), back];
  }
  const s = shade(h('div.dlg', { role: 'dialog', 'aria-modal': 'true' }, h('div', { style: 'display:flex;align-items:center' }, h('h3.grow', v.service ? `Вход в ${v.title === 'Яндекс Музыка' ? 'Яндекс Музыку' : v.title}` : 'Вход в Undertone'), x), body), { onclose: () => { if (authEl === s) { authEl = null; if (v.cancelable) run('authCancel'); } } });
  if (!v.cancelable) s.onpointerdown = null;
  authEl = s;
}

// ── обновление ──
let updEl = null;
export function updateDialog(v) {
  const foot = h('div'), draw = v => $fill(foot, v.status && h('p', v.status), h('div.foot', btn('Закрыть', () => s.close()),
    v.apk ? !v.busy && btn('Обновить', () => run('updateNow'), { cls: 'main', i: 'download' })
      : v.manual ? btn('Скачать', () => { run('openUrl', { url: v.url }); s.close(); }, { cls: 'main', i: 'download' }) : v.ready && btn('Перезапустить сейчас', () => run('updateNow'), { cls: 'main' })));
  const s = shade(h('div.dlg.wide', h('h3', `Undertone ${v.version}`), h('p', { style: 'max-height:46vh;overflow:auto' }, (v.notes || 'Исправления и улучшения.').replace(/^#+\s*/gm, '').replace(/\*\*/g, '')), foot), { low: true, onclose: () => { if (updEl === s) updEl = null; } });
  s.draw = draw; updEl = s; draw(v);
}
/** Новости об обновлении. На телефоне боковой панели нет, поэтому о каждой версии один раз говорит окно. */
export function updateNews(v) {
  if (updEl) return v ? updEl.draw(v) : updEl.close();
  if (!v?.apk || v.busy || (!v.open && localStorage.updSeen === v.version)) return;
  if (!v.open && $('#shade')) return setTimeout(() => updateNews(v), 5000); // не перебиваем вход и вопросы
  localStorage.updSeen = v.version; updateDialog(v);
}
export function reaction({ emoji, name }) {
  const f = $('#fly') || document.body.appendChild(h('div#fly'));
  const e = h('div', { style: `left:${12 + Math.random() * 60}%` }, h('img', { src: `img/${emoji}.png`, alt: emoji }), name); $add(f, e); setTimeout(() => e.remove(), 2700);
}
export function guest(g) {
  $('#guest')?.remove(); if (!g) return;
  $add(document.body, h('div#guest.pop', h('span.dim', `${g.name} предлагает${g.more ? ` и ещё ${g.more}` : ''}`), h('div.ki', art(g.track.CoverUri, 44), h('div.grow', h('b.cut', fullTitle(g.track)), h('small.cut', artists(g.track)))), h('div.foot', btn('Нет', () => run('guest', { accept: false })), btn('В очередь', () => run('guest', { accept: true }), { cls: 'main' }))));
}

// ── итоги ──
export async function recap(id = '') {
  if ($('#recap') && !id) return;
  let r; try { r = await call('recap', { id }); } catch (e) { return toast(String(e), 3.5); }
  $('#recap')?._close();
  const d = r.data, name = d.top_artists[0], t1 = d.top_tracks[0], P = (n, a, b, c) => `${n.toLocaleString('ru')} ${plural(n, a, b, c)}`;
  const slides = !d.plays ? [() => [h('h1', 'За это время пусто'), h('p', 'Послушай музыку, и здесь появятся итоги.')]] : [
    () => [h('p', r.title), count(d.minutes), h('h1', `${plural(d.minutes, 'минута', 'минуты', 'минут')} музыки`), h('p', d.compare)],
    name && (() => [art(name.track.CoverUri, 400, { round: true, lazy: false }), h('p', 'Артист номер один'), h('h1', name.name), h('p', `${P(name.minutes, 'минута', 'минуты', 'минут')}, ${P(name.plays, 'прослушивание', 'прослушивания', 'прослушиваний')}`)]),
    t1 && (() => [art(t1.track.CoverUri, 400, { lazy: false }), h('p', 'Главный трек'), h('h1', t1.track.Title), h('p', `${artists(t1.track)}. Звучал ${P(t1.plays, 'раз', 'раза', 'раз')}`)]),
    d.top_tracks.length > 1 && (() => [h('h1', 'Топ треков'), h('div.top5', d.top_tracks.map((x, i) => h('div.fr', h('span.n', i + 1), art(x.track.CoverUri, 48, { lazy: false }), h('div.grow', h('b.cut', x.track.Title), h('div.dim.cut', artists(x.track))), h('span.dim', P(x.plays, 'раз', 'раза', 'раз')))))]),
    d.top_artists.length > 1 && (() => [h('h1', 'Топ артистов'), h('div.top5', d.top_artists.map((x, i) => h('div.fr', h('span.n', i + 1), art(x.track.CoverUri, 48, { round: true, lazy: false }), h('div.grow', h('b.cut', x.name)), h('span.dim', P(x.minutes, 'минута', 'минуты', 'минут')))))]),
    () => { const m = Math.max(1, ...d.hours), pk = d.hours.indexOf(m); return [h('h1', d.chronotype[0]), h('p', d.chronotype[1]), h('div.hrs', { 'aria-label': 'Минуты по часам суток' }, d.hours.map((x, i) => h('i', { class: i === pk ? 'pk' : '', title: `${i}:00, ${x} мин`, style: `height:${x / m * 100}%` }))), h('p', `Самый музыкальный час: ${pk}:00`)]; },
    d.taste[0] && (() => [h('h1', d.taste[0]), h('p', d.taste[1]), h('p', `${P(d.tracks, 'трек', 'трека', 'треков')}, ${P(d.artists, 'артист', 'артиста', 'артистов')}`)]),
    d.exact && d.best_day && (() => [h('p', 'Рекордный день'), h('h1', new Date(d.best_day).toLocaleDateString('ru', { day: 'numeric', month: 'long' })), h('p', `${P(d.best_day_minutes, 'минута', 'минуты', 'минут')} за день. Дольше всего подряд: ${P(d.streak, 'день', 'дня', 'дней')}`)]),
    () => { const cv = poster(r); return [cv, btn('Сохранить картинку', async () => { const url = cv.toDataURL('image/png'); if (await shell('save-image', { name: `Undertone ${r.title || 'итоги'}.png`, data: url.split(',')[1] }) === null) h('a', { href: url, download: 'undertone.png' }).click(); }, { cls: 'main', i: 'image' })]; },
  ].filter(Boolean);
  let i = 0, timer, held = false, left = 6500, t0;
  const bars = h('div.bars', slides.map(() => h('i'))), stage = h('div.slide');
  const el = h('div#recap', { tabindex: -1 }, bars, h('header', pills(r.periods.map(p => [p.title, p.id]), r.id, x => recap(x)), ic('x', 'Закрыть', () => el._close(), '', 24)), stage);
  const show = n => { if (n >= slides.length) return el._close(); i = Math.max(0, n); $$('i', bars).slice(0, slides.length).forEach((b, k) => b.className = k < i ? 'done' : k === i ? 'now' : ''); stage.replaceWith(stage); const fresh = h('div.slide', slides[i]()); $('.slide', el).replaceWith(fresh); clearTimeout(timer); left = 6500; if (i < slides.length - 1) arm(); };
  const arm = () => { t0 = performance.now(); timer = setTimeout(() => show(i + 1), left); };
  const hold = v => { if (held === v) return; held = v; el.classList.toggle('hold', v); if (v) { clearTimeout(timer); left -= performance.now() - t0; } else if (i < slides.length - 1) arm(); };
  const keys = e => { const k = e.key; if (['Escape', 'ArrowRight', 'ArrowLeft', ' '].includes(k)) { e.preventDefault(); e.stopPropagation(); } if (k === 'Escape') el._close(); if (k === 'ArrowRight') show(i + 1); if (k === 'ArrowLeft') show(i - 1); if (k === ' ') hold(!held); };
  el._close = () => { clearTimeout(timer); document.removeEventListener('keydown', keys, true); el.remove(); };
  el.onclick = e => { if (!e.target.closest('button,header')) show(i + (e.clientX < innerWidth * .3 ? -1 : 1)); };
  document.addEventListener('keydown', keys, true); $add(document.body, el); show(0);
}
function count(n) {
  const e = h('div.big', '0'), t0 = performance.now(); if (document.body.classList.contains('still')) { e.textContent = n.toLocaleString('ru'); return e; }
  const f = t => { const k = Math.min(1, (t - t0) / 1300); e.textContent = Math.round(n * (1 - (1 - k) ** 4)).toLocaleString('ru'); if (k < 1 && e.isConnected || k < .05) requestAnimationFrame(f); }; requestAnimationFrame(f); return e;
}
/** Итоговая карточка 1080×1350, рисуется целиком здесь: ничего никуда не уходит. */
function poster(r) {
  const c = h('canvas', { width: 1080, height: 1350, style: 'height:min(62vh,150vw);border-radius:18px' }), g = c.getContext('2d'), d = r.data, live = S.state.palette?.accent || '#BFC3D0';
  g.fillStyle = '#0D0E12'; g.fillRect(0, 0, 1080, 1350); const gr = g.createRadialGradient(900, 100, 50, 900, 100, 1100); gr.addColorStop(0, live); gr.addColorStop(1, 'transparent'); g.globalAlpha = .5; g.fillStyle = gr; g.fillRect(0, 0, 1080, 1350); g.globalAlpha = 1;
  const T = (t, x, y, px, w, col = '#fff', max = 920) => { g.font = `${w} ${px}px Onest`; g.fillStyle = col; let s = String(t); while (g.measureText(s).width > max && s.length > 2) s = s.slice(0, -2) + '…'; g.fillText(s, x, y); };
  T(r.title || 'Итоги', 80, 130, 40, 500, '#ffffffb0'); T(d.minutes.toLocaleString('ru'), 72, 340, 210, 800); T(`${plural(d.minutes, 'минута', 'минуты', 'минут')} музыки`, 80, 410, 48, 600);
  T('Артисты', 80, 540, 34, 500, '#ffffff90', 440); d.top_artists.forEach((a, i) => T(`${i + 1}  ${a.name}`, 80, 600 + i * 62, 42, 620, '#fff', 440)); T('Треки', 570, 540, 34, 500, '#ffffff90', 440); d.top_tracks.forEach((a, i) => T(`${i + 1}  ${a.track.Title}`, 570, 600 + i * 62, 42, 620, '#fff', 440));
  T(d.chronotype[0], 80, 1010, 54, 720); if (d.taste[0]) T(d.taste[0], 80, 1080, 54, 720, live); T('Undertone', 80, 1270, 40, 680); return c;
}
export { ask, coverUrl };
