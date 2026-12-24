import { $fill, $add, h, icon, ic, btn, art, setArt, $, $$, toast, menu, ask, closePop, phone, time, range, plural, fullTitle, artists, clamp } from './dom.js';
import { call, run, on, listen, shell, native, localCover } from './api.js';
import { S, go, setGo, setPos, pos, openPage, loadPlaylists, newPlaylist, artistLinks } from './store.js';
import * as pages from './pages.js';
import { now, glow, nowApi, lyricsView } from './now.js';
import { settings } from './settings.js';
import { bar as makeBar } from './bar.js';
import { toggleDj, djOpen } from './djpanel.js';
import { quick, auth, recap, updateDialog, updateNews, reaction, guest } from './overlays.js';
import { markAll } from './tracks.js';

const PAGES = { now, liked: pages.liked, search: pages.search, smart: pages.smart, library: pages.library, local: pages.local, history: pages.history, friends: pages.friends, settings, coll: pages.coll };
const mode = location.hash.slice(1);
let cur = { name: '', arg: null, api: null }, stack = [], main, bar, bg, side;

function show(name, arg, { back } = {}) {
  closePop();
  if (name === 'back') { const b = stack.pop(); return show(b?.name || 'now', b?.arg, { back: true }); }
  if (cur.name === name && JSON.stringify(arg || null) === JSON.stringify(cur.arg || null)) return;
  if (cur.name && !back) { stack.push({ name: cur.name, arg: cur.arg, top: $('.page')?.scrollTop }); if (stack.length > 40) stack.shift(); }
  const swap = () => {
    cur.api?.off?.(); $('.page', main)?.remove();
    const el = h('div.page'); main.insertBefore(el, $('#dj', main));
    cur = { name, arg, api: null }; cur.api = PAGES[name](el, arg || {}) || {};
    $('#app').classList.toggle('at-now', name === 'now'); bg.show(name === 'now' && !!S.state.track); drawSide(); drawTabs();
    if (name === 'coll' && stack.length) { const b = ic('back', 'Назад', () => go('back'), 'backb', 22); b.style.cssText = 'margin:-12px 0 8px -8px'; const put = () => { if (el.isConnected && el.firstChild !== b) el.prepend(b); }; put(); new MutationObserver(put).observe(el, { childList: true }); }
    return el;
  };
  const still = document.body.classList.contains('still'), hero = (cur.name === 'now') !== (name === 'now') && S.state.track;
  // обложка перелетает между панелью и большой страницей, остальное просто проявляется
  if (hero && !still && document.startViewTransition && !document.hidden) { const c = $('.b-l .art'); if (name === 'now' && c) c.style.viewTransitionName = 'cover'; document.startViewTransition(() => { if (c) c.style.viewTransitionName = ''; swap(); if (name !== 'now' && c) { c.style.viewTransitionName = 'cover'; setTimeout(() => c.style.viewTransitionName = '', 400); } }); }
  else { const el = swap(); if (!still) el.animate([{ opacity: 0, transform: `translateY(${back ? -6 : 8}px)` }, { opacity: 1, transform: 'none' }], { duration: 170, easing: 'cubic-bezier(.22,.8,.24,1)' }); }
}

const NAV = () => [['now', 'Сейчас играет', 'now'], ['liked', 'Мне нравится', 'heart'], ['search', 'Поиск', 'search'], S.account.service === 'spotify' && ['library', 'Медиатека', 'library'], ['smart', 'Подборки', 'smart'], ['local', 'Мои файлы', 'files'], ['history', 'История', 'history'], ['friends', 'Друзья', 'friends'], ['settings', 'Настройки', 'settings']].filter(Boolean);
function drawSide() {
  const a = S.account, w = S.state.wave?.startsWith('user:onyourwave') && S.state.source === 1;
  const pls = $('.pls', side), top = pls?.scrollTop || 0, list = h('div.pls', S.playlists.map(p => h('button.pl', { class: cur.name === 'coll' && cur.arg.kind === 'playlist' && cur.arg.id === p.Kind ? 'on' : '', onclick: () => openPage('playlist', p.Kind, p.OwnerUid) }, art(p.CoverUri, 34, { glyph: 'playlist' }), h('div.grow', h('span.cut', { style: 'display:block' }, p.Title), h('small.cut', p.Editable ? `${p.TrackCount} ${plural(p.TrackCount, 'трек', 'трека', 'треков')}` : p.OwnerName)))));
  $fill(side, h('div.brand', h('img', { src: 'img/logo-mark.png', alt: '' }), 'Undertone', h('small', S.version)),
    a.wave ? h('button#wave.nav', { title: 'W', onclick: () => run('wave', {}) }, h('span.go', { html: icon(w && S.state.playing ? 'pause' : 'play', 18) }), h('span', 'Моя волна', h('small', waveBusy ? 'Настраиваю…' : w ? S.state.playing ? 'Играет' : 'На паузе' : 'Музыка под твой вкус'))) : '',
    NAV().map(([k, t, i], n) => h('button.nav', { class: cur.name === k ? 'on' : '', 'aria-current': cur.name === k ? 'page' : null, onclick: () => go(k) }, h('span', { html: icon(i, 19) }), t, k === 'search' ? h('kbd', 'Ctrl K') : '')), h('button.nav', { onclick: () => recap() }, h('span', { html: icon('recap', 19) }), 'Итоги'),
    h('div.pls-h', 'Плейлисты', a.in ? ic('plus', 'Новый плейлист', () => newPlaylist(), '', 17) : ''), list, updateBanner(),
    h('button.me', { onclick: e => account(e.currentTarget) }, a.avatar ? art(a.avatar, 34) : h('div.art', (a.name || '?')[0].toUpperCase()), h('div.grow', h('span.cut', { style: 'display:block' }, a.name || (a.connecting ? 'Подключение…' : 'Не выполнен вход')), h('small.cut', a.note || a.title)), h('span.dim', { html: icon('swap', 17) })));
  list.scrollTop = top;
}
let waveBusy = false, sideKey = '';
const sideSoon = () => { const s = S.state, k = [s.wave, s.source, s.playing, waveBusy].join(); if (k !== sideKey) { sideKey = k; drawSide(); } };
function drawTabs() { $fill($('#tabs'), ...[['now', 'Сейчас', 'now'], ['liked', 'Любимое', 'heart'], ['search', 'Поиск', 'search'], ['smart', 'Подборки', 'smart'], ['more', 'Ещё', 'menu']].map(([k, t, i]) => h('button', { class: cur.name === k ? 'on' : '', onclick: e => k === 'more' ? more(e.currentTarget) : go(k) }, h('span', { html: icon(i, 22) }), t))); }
function more(a) {
  menu(a, [...(upd ? [['download', `Обновить до ${upd.version}`, () => updateDialog(upd)], '-'] : []), ...NAV().filter(n => !['now', 'liked', 'search', 'smart'].includes(n[0])).map(([k, t, i]) => [i, t, () => go(k)]), ['playlist', 'Плейлисты', () => menu(a, [['plus', 'Новый плейлист', () => newPlaylist()], '-', ...S.playlists.map(p => ['playlist', p.Title, () => openPage('playlist', p.Kind, p.OwnerUid)])])], ['recap', 'Итоги', () => recap()], ['dj', 'DJ', () => toggleDj(main)], ['fx', 'Эффекты', () => bar.fx()], ['moon', 'Таймер сна', () => bar.sleep()], '-', ['swap', S.account.name || 'Аккаунт', () => account(a)]]);
}
function account(a) {
  const x = S.account; if (!x.in && !x.connecting) return run(x.services?.some(s => s.connected) ? 'retry' : 'auth', {});
  menu(a, [...(x.services || []).map(s => [s.active ? 'ok' : s.connected ? 'swap' : 'plus', s.connected ? `${s.title}${s.name ? `, ${s.name}` : ''}` : `Подключить ${s.title}`, () => s.connected ? run('switch', { service: s.id }) : run('auth', { service: s.id })]), '-', ['refresh', 'Подключиться заново', () => run('retry')], ['out', `Выйти из ${x.genitive}`, async () => { if (await ask({ title: `Выйти из ${x.genitive}?`, text: 'Вход, лайки и история этого аккаунта удалятся с устройства. В самом сервисе всё останется.', ok: 'Выйти', bad: true })) run('logout'); }, { bad: true }]]);
}
let upd = null;
function updateBanner() { if (!upd) return ''; const i = upd.progress > 0 && upd.progress < 1 && h('i'); if (i) i.style.transform = `scaleX(${upd.progress})`; return h('button#upd', { style: 'text-align:left', onclick: () => updateDialog(upd) }, h('b', `Версия ${upd.version}`), h('div.dim', upd.status || 'Можно скачать'), i); }

const typing = e => /INPUT|TEXTAREA/.test(e.target.tagName);
function keys(e) {
  if (e.key === 'Escape') { if ($('.pop.menu,.pop.fx')) return closePop(); if ($('#shade')) return $('#shade').onpointerdown ? $('#shade').close() : 0; if (djOpen()) return toggleDj(main); }
  const c = e.ctrlKey || e.metaKey, k = e.code;
  if (c && k === 'KeyK') { e.preventDefault(); return quick(); }
  if (c && k === 'KeyF') { e.preventDefault(); return go('search'); }
  if (typing(e) || $('#shade')) return;
  const K = { Space: () => run('toggle'), ArrowLeft: () => c ? run('prev') : run('seekBy', { d: e.shiftKey ? -15 : -5 }), ArrowRight: () => c ? run('next') : run('seekBy', { d: e.shiftKey ? 15 : 5 }), ...(c ? { ArrowUp: () => run('volumeBy', { d: .05 }), ArrowDown: () => run('volumeBy', { d: -.05 }) } : { KeyN: () => run('next'), KeyP: () => run('prev'), KeyL: () => run('like', {}), KeyD: () => run('dislike'), KeyS: () => run('shuffle'), KeyR: () => run('repeat'), KeyM: () => run('mute'), KeyW: () => run('wave', {}), KeyT: () => { if (nowApi) nowApi.text(); else { sessionStorage.tab = 'text'; go('now'); } }, KeyE: () => bar.fx(), KeyJ: () => toggleDj(main), KeyY: () => recap(), KeyV: () => shell('party'), Backspace: () => stack.length && go('back'), Digit1: () => go('now'), Digit2: () => go('liked'), Digit3: () => go('search'), Digit4: () => go('history'), Digit5: () => go('friends'), Digit6: () => go('settings') }) };
  if (!K[k] || e.altKey) return;
  if (k === 'Space' && e.target.closest?.('button') && e.target.matches(':focus-visible')) return;
  e.preventDefault(); K[k]();
}
const applyLook = () => { document.body.classList.toggle('still', S.settings.Animations === false); bg?.wake(); };
function takeState(s) { const t = S.state.track?.Id; S.state = s; setPos(s.pos); $('#app')?.classList.toggle('playing', s.playing); document.body.classList.toggle('playing', s.playing); return t !== s.track?.Id; }

async function boot() {
  await listen(); const b = await call('boot');
  Object.assign(S, { settings: b.settings, account: b.account, queue: b.queue, offline: b.offline, friends: b.friends, platform: b.platform, version: b.version, dataDir: b.dataDir, reactions: b.reactions });
  $add(document.body, h('div#toast', { role: 'status' })); on('toast', t => toast(t.text, t.secs)); on('settings', s => { S.settings = s; applyLook(); });
  if (mode === 'mini') return mini(b); if (mode === 'party') return party(b);
  side = h('nav#side', { 'aria-label': 'Разделы' }); main = h('main#main'); bar = makeBar(() => toggleDj(main)); bg = glow(); $add(main, bg);
  $add(document.body, h('div#app', side, main, bar, h('nav#tabs', { 'aria-label': 'Разделы' })));
  takeState(b.state); upd = b.update; setGo(show); applyLook(); bar.draw(); show('now');
  const emit = (n, d) => cur.api?.on?.[n]?.(d);
  on('state', s => { const other = takeState(s); bar.draw(); bg.wake(); bg.show(cur.name === 'now' && !!s.track); markAll(); sideSoon(); emit('state', other); if (other && cur.name === 'now') bar.buffered(0); });
  on('queue', q => { S.queue = q; emit('queue', q); });
  on('pos', p => { if (Math.abs(p.pos - pos()) > .12) setPos(p.pos); bar.buffered(p.buffered < 1 ? p.buffered : 0); });
  on('like', d => { d.liked ? S.liked.add(d.id) : S.liked.delete(d.id); markAll(); bar.draw(); emit('like', d); });
  on('liked', async d => { await likes(); markAll(); bar.draw(); emit('liked', d); });
  on('account', a => { const was = S.account; S.account = a; drawSide(); bar.draw(); emit('account', a); if (a.in && (!was.in || was.service !== a.service || was.name !== a.name)) loadPlaylists(); if (!a.in && was.in) { S.playlists = []; stack = []; if (cur.name !== 'settings') show('now'); drawSide(); } });
  on('friends', f => { S.friends = f; emit('friends', f); }); on('offline', o => { S.offline = o; document.dispatchEvent(new Event('offline')); });
  on('auth', auth); on('update', u => { upd = u; drawSide(); updateNews(u); }); on('reaction', reaction); on('guest', guest); on('local', d => emit('local', d)); on('dj', d => emit('dj', d));
  on('wave', w => { waveBusy = w.loading; drawSide(); }); on('goto', g => go(g.page)); on('recap', r => toast(`Готовы итоги: ${r.title.toLowerCase()}. Нажми Y`, 6));
  on('scopes', s => { if (localStorage.scopes === '1') return; localStorage.scopes = '1'; toast('Spotify теперь отдаёт больше: войди заново в Настройках, чтобы открыть подкасты, подписки и аудиокниги', 8); }); on('open-url', u => { if (!native) window.open(u); });
  on('navigate', n => n === 'back' ? stack.length ? go('back') : shell('minimize') : go(n));
  document.addEventListener('playlists', drawSide); document.addEventListener('keydown', keys); document.addEventListener('contextmenu', e => { if (!typing(e)) e.preventDefault(); });
  // шкалу двигаем раз в кадр, только если окно видно
  const loop = () => { requestAnimationFrame(loop); if (!document.hidden && S.state.playing) bar.tick(); }; requestAnimationFrame(loop);
  if (b.auth) auth(b.auth); updateNews(b.update); await likes(); markAll(); bar.draw(); if (b.account.in) loadPlaylists();
  emit('state', true); shell('ready');
}
const likes = async () => { try { S.liked = new Set((await call('liked')).tracks.map(t => t.Id)); } catch { /* ещё не вошли */ } };

// ── мини-плеер ──
function mini(b) {
  const cover = art(null, 76, { lazy: false }), t = h('b.cut'), a = h('small.cut'), pp = h('button.play', { 'aria-label': 'Играть или пауза', onclick: () => run('toggle') }), heart = ic('heart', 'Мне нравится', () => run('like', {}), 'heart', 18);
  const seek = range({ label: 'Позиция', onset: v => run('seek', { t: v * S.state.dur }) });
  $add(document.body, h('div.mini', { 'data-tauri-drag-region': true }, cover, h('div.cut', { 'data-tauri-drag-region': true }, t, a), h('div.ctl', heart, ic('rew', 'Назад', () => run('prev'), '', 18), pp, ic('fwd', 'Дальше', () => run('next'), '', 18)), h('div.top', ic('full', 'Большое окно', () => shell('main'), '', 14), ic('x', 'Закрыть', () => shell('mini'), '', 14)), seek));
  const draw = s => { takeState(s); const x = s.track; setArt(cover, x?.CoverUri, 76); t.textContent = x ? fullTitle(x) : 'Ничего не играет'; a.textContent = x ? artists(x) : ''; pp.innerHTML = icon(s.playing ? 'pause' : 'play', 21); heart.classList.toggle('on', s.liked); heart.innerHTML = icon(s.liked ? 'hearted' : 'heart', 18); document.body.style.setProperty('--live', s.palette.accent); };
  on('state', draw); on('pos', p => setPos(p.pos)); draw(b.state); applyLook(); setInterval(() => { if (!document.hidden) seek.set(clamp(pos() / (S.state.dur || 1), 0, 1)); }, 250);
}
// ── вечеринка: на весь экран, с караоке и гостевым QR ──
function party(b) {
  bg = glow(); const cover = art(null, 600, { lazy: false }), t = h('h1'), a = h('div.who'), ly = lyricsView({ party: true }), seek = range({ label: 'Позиция', onset: v => run('seek', { t: v * S.state.dur }) }), qr = h('div.qrp');
  $add(document.body, h('div#app.playing', { style: 'display:block' }, h('div.party', bg, h('div', cover, t, a, seek), ly.el, qr))); bg.show(true);
  const draw = s => { takeState(s); const x = s.track; setArt(cover, x?.CoverUri, 600); t.textContent = x ? fullTitle(x) : 'Включи музыку'; a.textContent = x ? artists(x) : ''; bg.wake(); ly.load(); };
  const rem = r => $fill(qr, ...(r?.guestQr ? [h('div', { html: r.guestQr }), 'Предложи трек с телефона'] : [])); rem(b.remote); on('remote', rem);
  on('state', draw); on('reaction', reaction); on('pos', p => setPos(p.pos)); draw(b.state); applyLook();
  document.addEventListener('keydown', e => { if (e.key === 'Escape') shell('party'); if (e.code === 'Space') run('toggle'); if (e.code === 'ArrowRight') run('next'); });
  const loop = () => { requestAnimationFrame(loop); if (document.hidden) return; ly.tick(); seek.set(clamp(pos() / (S.state.dur || 1), 0, 1)); }; loop();
}
boot().catch(e => { $add(document.body, h('div.empty', h('h3', 'Undertone не запустился'), h('p', String(e)), btn('Перезагрузить', () => location.reload()))); });
export { $$, setPos, time, phone, artistLinks, localCover };
