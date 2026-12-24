// Страница «Сейчас играет»: обложка, волна трека, очередь, текст, фон.
import { $fill, $add, h, icon, ic, btn, art, setArt, $, $$, time, artists, range, menu, clamp, toast, phone, fullTitle, debounce } from './dom.js';
import { call, run, viz } from './api.js';
import { S, pos, set, isLiked, artistLinks, trackMenu, openPage } from './store.js';
import { trackCard } from './tracks.js';

// ── волна трека: её рисует анализ DJ; нет анализа — ровная полоса ──
const waves = new Map();
export async function waveOf(id) {
  if (waves.has(id)) return waves.get(id);
  const d = await call('dj').catch(() => null);
  for (const x of [d?.cur, d?.next]) if (x?.a) waves.set(x.track.Id, x.a);
  if (waves.size > 60) waves.delete(waves.keys().next().value);
  return waves.get(id);
}
export function drawWave(cv, a, { from = 0, to = 1, color, low, gap = 1, half } = {}) {
  const d = Math.min(2, devicePixelRatio || 1), w = cv.clientWidth, ht = cv.clientHeight;
  if (!w) return;
  if (cv.width !== Math.round(w * d) || cv.height !== Math.round(ht * d)) { cv.width = Math.round(w * d); cv.height = Math.round(ht * d); }
  const g = cv.getContext('2d'); g.setTransform(d, 0, 0, d, 0, 0); g.clearRect(0, 0, w, ht);
  const bw = 3, n = Math.floor(w / (bw + gap)), v = a?.wave, m = v ? v.length / 2 : 0;
  for (let i = 0; i < n; i++) {
    const p = from + (to - from) * i / n; let l = 0, hi = 0;
    if (v && p >= 0 && p < 1) { const s = Math.floor(p * m), e = Math.max(s + 1, Math.floor((from + (to - from) * (i + 1) / n) * m)); for (let k = s; k < e && k < m; k++) { l = Math.max(l, v[k * 2]); hi = Math.max(hi, v[k * 2 + 1]); } }
    const H = v ? p < 0 || p >= 1 ? 0 : Math.max(2, Math.max(l, hi) / 255 * ht) : 3, L = v ? Math.min(H, l / 255 * ht * .8) : 0, x = i * (bw + gap);
    g.fillStyle = color; g.beginPath(); half ? g.roundRect(x, ht - H, bw, H, 1.5) : g.roundRect(x, (ht - H) / 2, bw, H, 1.5); g.fill();
    if (low && L > 3) { g.fillStyle = low; g.beginPath(); half ? g.roundRect(x, ht - L, bw, L, 1.5) : g.roundRect(x, (ht - L) / 2, bw, L, 1.5); g.fill(); }
  }
}
const live = () => S.state.palette?.accent || '#BFC3D0';

function waveform() {
  const under = h('canvas'), over = h('canvas.top'), box = h('div.wf', { role: 'slider', tabindex: 0, 'aria-label': 'Позиция в треке' }, under, over), t0 = h('span.num', '0:00'), t1 = h('span.num');
  let id, a, drag = null;
  const paint = () => { drawWave(under, a, { color: '#ffffff30', low: '#ffffff22' }); drawWave(over, a, { color: live(), low: '#ffffff59' }); };
  const at = e => { const r = box.getBoundingClientRect(); return clamp((e.clientX - r.left) / r.width, 0, 1); };
  box.onpointerdown = e => { if (e.button) return; box.setPointerCapture(e.pointerId); drag = at(e); tick(); };
  box.onpointermove = e => { if (drag !== null) { drag = at(e); tick(); } };
  box.onpointerup = () => { if (drag === null) return; run('seek', { t: drag * S.state.dur }); drag = null; };
  box.onpointercancel = () => drag = null;
  let shown = -1;
  const tick = () => {
    const d = S.state.dur || 1, p = drag !== null ? drag * d : pos(), k = clamp(p / d, 0, 1);
    over.style.setProperty('--p', k);
    const s = Math.floor(p); if (s !== shown) { shown = s; t0.textContent = time(p); t1.textContent = '−' + time(d - p); box.setAttribute('aria-valuetext', time(p)); }
  };
  const load = async () => { const t = S.state.track; if (!t) return; id = t.Id; a = waves.get(id); paint(); shown = -1; tick(); const x = await waveOf(id); if (id === t.Id && x && x !== a) { a = x; paint(); } };
  const ro = new ResizeObserver(paint); ro.observe(box);
  return { el: h('div', box, h('div.wf-t', t0, t1)), load, tick, paint, dj: () => { if (!a) { waves.delete(id); load(); } } };
}

// ── текст ──
export function lyricsView({ party } = {}) {
  const box = h('div.ly'), foot = h('div.ly-f'); let id = null, lines = [], el = [], cur = -2, touched = 0;
  box.onwheel = box.ontouchmove = () => touched = performance.now();
  const tr = async () => {
    if (!S.settings.TranslateLyrics || !lines.length) return $$('small', box).forEach(x => x.remove());
    const my = id, r = await call('translate', { id }).catch(e => { if (!party) toast(String(e)); });
    if (!r?.lines || my !== id) return;
    $$('small', box).forEach(x => x.remove());
    r.lines.forEach((t, i) => t && el[i]?.append(h('small', t)));
  };
  const load = async () => {
    const t = S.state.track;
    if (!t) return $fill(box, h('p.plain', 'Сейчас ничего не играет'));
    if (t.Id === id) return;
    id = t.Id; lines = []; el = []; cur = -2; $fill(foot, ); $fill(box, h('p.plain', 'Ищу текст…')); box.scrollTop = 0;
    let r; try { r = await call('lyrics', { id: t.Id }); } catch (e) { if (id === t.Id) { $fill(box, h('p.plain', 'Текст не загрузился: ' + e)); id = null; } return; }
    if (id !== r.id) return;
    if (!r.lines) return $fill(box, h('p.plain', 'Текста нет ни в сервисе, ни в открытой базе LRCLIB.'));
    lines = r.lines;
    el = lines.map(l => h(l.t === null ? 'p.plain' : 'p', { onclick: l.t !== null && (() => run('seek', { t: l.t })) }, l.text || ' '));
    $fill(box, ...el);
    if (!party) $fill(foot, h('span', r.open ? 'Текст: LRCLIB' : ''), btn(S.settings.TranslateLyrics ? 'Скрыть перевод' : 'Перевести', async e => { await set('TranslateLyrics', !S.settings.TranslateLyrics); S.settings.TranslateLyrics; e.target.closest('button').lastChild.textContent = S.settings.TranslateLyrics ? 'Скрыть перевод' : 'Перевести'; tr(); }, { i: 'translate', cls: 'sm' }));
    tr(); tick();
  };
  const tick = () => {
    if (!lines.length || lines[0].t === null) return;
    const p = pos() + .15; let i = cur; if (i < 0 || lines[i].t > p || lines[i + 1]?.t <= p) { i = -1; for (let k = 0; k < lines.length && lines[k].t <= p; k++) i = k; }
    if (i === cur) return;
    el[cur]?.classList.remove('on'); el[i]?.classList.add('on'); cur = i;
    if (performance.now() - touched > 3500) glide(box, el[Math.max(0, i)]);
  };
  return { el: party ? box : h('div', { style: 'display:contents' }, box, foot), load, tick };
}
/** Плавная прокрутка своей кривой: родная у разных систем дёргается по-разному. */
function glide(box, line) {
  if (!line) return;
  const a = box.scrollTop, b = line.offsetTop - box.offsetTop - box.clientHeight * .38, t0 = performance.now(), my = box._g = {};
  if (document.body.classList.contains('still') || Math.abs(b - a) < 2) return void (box.scrollTop = b);
  const step = t => { if (box._g !== my) return; const k = clamp((t - t0) / 520, 0, 1), e = 1 - (1 - k) ** 3; box.scrollTop = a + (b - a) * e; if (k < 1) requestAnimationFrame(step); };
  requestAnimationFrame(step);
}

// ── очередь ──
function queueView() {
  const note = h('div.q-n'), box = h('div.q', { role: 'list' });
  const draw = () => {
    if (box.classList.contains('sorting')) return;
    const { next, added } = S.queue; note.textContent = S.queue.note || '';
    const top = box.scrollTop;
    $fill(box, ...next.map((t, i) => {
      const grip = ic('grip', 'Перетащить', null, 'grip', 16), a = art(t.CoverUri, 40);
      const e = h('div.qi', { role: 'listitem', ondblclick: () => run('jump', { n: i }), oncontextmenu: ev => { ev.preventDefault(); trackMenu(ev, t, { inQueue: i }); }, onclick: ev => phone() && !ev.target.closest('button') && run('jump', { n: i }) }, a, h('div.cut', h('b.cut', fullTitle(t)), h('small.cut', artists(t), added[t.Id] && h('em', `, добавил ${added[t.Id]}`))), h('div', { style: 'display:flex' }, ic('x', 'Убрать из очереди', () => run('queueRemove', { i }), '', 16), grip));
      a.style.cursor = 'pointer'; a.onclick = () => run('jump', { n: i });
      grip.onpointerdown = ev => drag(ev, e, i);
      return e;
    }));
    box.scrollTop = top;
  };
  function drag(ev, e, from) {
    ev.preventDefault();
    const grip = ev.target.closest('.grip'), y0 = ev.clientY + box.scrollTop, all = $$('.qi', box), H = 54; let to = from;
    grip.setPointerCapture(ev.pointerId); box.classList.add('sorting'); e.classList.add('lift');
    grip.onpointermove = m => {
      const r = box.getBoundingClientRect(); if (m.clientY > r.bottom - 40) box.scrollTop += 8; if (m.clientY < r.top + 40) box.scrollTop -= 8;
      const dy = m.clientY + box.scrollTop - y0; to = clamp(from + Math.round(dy / H), 0, all.length - 1);
      e.style.transform = `translateY(${dy}px)`;
      all.forEach((x, k) => { if (x !== e) x.style.transform = k > from && k <= to ? `translateY(${-H}px)` : k < from && k >= to ? `translateY(${H}px)` : ''; });
    };
    grip.onpointerup = grip.onpointercancel = () => { grip.onpointermove = grip.onpointerup = null; box.classList.remove('sorting'); if (to !== from) run('queueMove', { from, to }); else draw(); };
  }
  return { el: [note, box], draw };
}

// ── фон ──
export function glow() {
  const cv = h('canvas'), e = h('div#glow', h('b'), h('b'), h('b'), cv); let raf = 0, busy = false, level = [], hit = 0, dust = [], lastT = 0;
  const modes = ['', 'dust', 'waves', 'pulse', 'bars'];
  const mode = () => S.settings.LowPower || S.state.external ? '' : modes[S.settings.AmbientMode] || '';
  const paint = () => {
    const c = S.state.palette?.bg || [];
    $$('b', e).forEach((b, i) => b.style.setProperty('--c', c.length ? c[i % c.length] : '#2C303E'));
    document.body.style.setProperty('--live', live());
    document.body.classList.toggle('live', !!S.settings.LiveBackground && !S.settings.LowPower);
  };
  const frame = t => {
    raf = 0;
    if (!e.isConnected || !e.classList.contains('on') || document.hidden || !mode() || (!S.state.playing && level.every(x => x < .01))) { cv.getContext('2d').clearRect(0, 0, cv.width, cv.height); return; }
    raf = requestAnimationFrame(frame);
    if (!busy && S.state.playing) { busy = true; viz(0, 48).then(v => { const n = [...v].map(x => x / 255); n.forEach((x, i) => { level[i] = Math.max(x, (level[i] || 0) * .86); }); const b = (n[0] + n[1] + n[2] + n[3]) / 4; hit = b > hit + .12 ? b : hit * .93; busy = false; }, () => busy = false); }
    else if (!S.state.playing) { level = level.map(x => x * .9); hit *= .9; }
    draw(t);
  };
  const draw = t => {
    const w = e.clientWidth, H = e.clientHeight, g = cv.getContext('2d'), dt = Math.min(.05, (t - lastT) / 1000); lastT = t;
    if (cv.width !== w || cv.height !== H) { cv.width = w; cv.height = H; }
    g.clearRect(0, 0, w, H); const c = live(); g.fillStyle = g.strokeStyle = c;
    if (mode() === 'dust') {
      if (dust.length < 90) dust = Array.from({ length: 90 }, () => ({ x: Math.random(), y: Math.random(), r: .6 + Math.random() * 1.3, v: .006 + Math.random() * .02, b: Math.floor(Math.random() * 40), p: Math.random() * 7 }));
      for (const d of dust) { d.y -= d.v * dt * (1 + hit * 5); d.x += Math.sin(t / 4000 + d.p) * .0001; if (d.y < -.02) { d.y = 1.02; d.x = Math.random(); } const l = level[d.b] || 0; g.globalAlpha = .12 + l * .75; g.beginPath(); g.arc(d.x * w, d.y * H, d.r * (1 + l * 1.6), 0, 7); g.fill(); }
    } else if (mode() === 'waves') {
      for (let k = 0; k < 3; k++) { g.globalAlpha = .1 + k * .05; g.beginPath(); g.moveTo(0, H); for (let x = 0; x <= w; x += 14) { const l = level[Math.floor(x / w * 14) + k * 8] || 0; g.lineTo(x, H - 40 - k * 26 - Math.sin(x / (170 + k * 60) + t / (1500 + k * 500)) * 22 - l * 110); } g.lineTo(w, H); g.fill(); }
    } else if (mode() === 'pulse') {
      const R = Math.min(w, H) * .32; for (let k = 0; k < 4; k++) { g.globalAlpha = .22 - k * .045; g.lineWidth = 1.5 + hit * 5; g.beginPath(); g.arc(w * .3, H * .42, R * (1 + k * .28 + hit * .2 * (k + 1)), 0, 7); g.stroke(); }
    } else { const n = 48, bw = w / n; g.globalAlpha = .2; for (let i = 0; i < n; i++) { const l = level[i] || 0; g.beginPath(); g.roundRect(i * bw + 3, H - l * H * .34, bw - 6, l * H * .34 + 8, 4); g.fill(); } }
    g.globalAlpha = 1;
  };
  e.wake = () => { paint(); if (!raf && mode()) raf = requestAnimationFrame(frame); };
  e.show = on => { e.classList.toggle('on', on); if (on) e.wake(); };
  document.addEventListener('visibilitychange', () => e.wake());
  return e;
}

// ── сама страница ──
export let nowApi = null;
export function now(root) {
  root.className = 'page now';
  let tab = sessionStorage.tab || 'queue', shown = null;
  const w = waveform(), ly = lyricsView(), q = queueView();
  const cover = art(null, 380, { lazy: false }), from = h('div.from.cut'), title = h('h1'), who = h('div.who'), alb = h('div.alb.cut'), acts = h('div.acts'), rx = h('div.react'), shelves = h('div'), big = h('div.big-ctl');
  const right = h('div.now-r'), left = h('div.now-l', h('div.hero', cover, h('div', { style: 'min-width:0' }, from, title, who, alb, acts, rx)), w.el, big, shelves);
  const side = () => {
    right.classList.toggle('text', tab === 'text');
    $fill(right, h('div.q-h', h('div.tabs', [['queue', 'Далее'], ['text', 'Текст']].map(([k, t]) => h('button.tab', { class: tab === k ? 'on' : '', onclick: () => pick(k) }, t))), tab === 'queue' && ic('x', 'Очистить очередь', () => run('queueClear'), '', 18)), ...(tab === 'text' ? [ly.el] : q.el));
    if (tab === 'text') ly.load(); else q.draw();
  };
  const pick = k => { tab = sessionStorage.tab = k; side(); };
  const heart = ic('heart', 'Мне нравится (L)', () => run('like', {}), 'heart', 22);
  const pp = h('button.play', { 'aria-label': 'Играть или пауза', onclick: () => run('toggle') }), sh = ic('shuffle', 'Вперемешку', () => run('shuffle')), rp = ic('repeat', 'Повтор', () => run('repeat'));
  $add(big, sh, ic('rew', 'Назад', () => run('prev'), '', 26), pp, ic('fwd', 'Дальше', () => run('next'), '', 26), rp);
  const draw = () => {
    const t = S.state.track;
    if (!t) { shown = null; $fill(root, start()); return; }
    if (!left.isConnected) { $fill(root, left, right); side(); }
    if (shown !== t.Id) {
      const first = shown === null; shown = t.Id;
      setArt(cover, t.CoverUri, 380); title.textContent = fullTitle(t); title.style.fontSize = ''; $fill(who, artistLinks(t));
      $fill(alb, t.AlbumId ? h('a', { onclick: () => openPage('album', t.AlbumId) }, t.Album) : t.Album || '');
      if (!first && !document.body.classList.contains('still')) [title, who, alb].forEach((x, i) => x.animate([{ opacity: 0, transform: 'translateX(18px)' }, { opacity: 1, transform: 'none' }], { duration: 320, delay: i * 35, easing: 'cubic-bezier(.22,.8,.24,1)', fill: 'backwards' }));
      w.load(); if (tab === 'text') ly.load(); similar(t);
    }
    from.textContent = S.state.label;
    const l = isLiked(t.Id); heart.classList.toggle('on', l); heart.innerHTML = icon(l ? 'hearted' : 'heart', 22);
    pp.innerHTML = icon(S.state.playing ? 'pause' : 'play', 32); sh.classList.toggle('on', S.state.shuffle); rp.classList.toggle('on', S.state.repeat > 0); rp.innerHTML = icon(S.state.repeat === 2 ? 'repeat1' : 'repeat', 20);
    rx.hidden = !S.state.room; if (S.state.room && !rx.firstChild) $add(rx, ...S.reactions.map(r => h('button', { 'aria-label': r, onclick: () => run('react', { emoji: r }) }, h('img', { src: `img/${r}.png`, alt: '' }))));
  };
  $add(acts, heart, ic('ban', 'Больше не рекомендовать (D)', () => run('dislike'), 'ban', 20), ic('text', 'Текст песни (T)', () => pick(tab === 'text' ? 'queue' : 'text'), 'txt', 20), ic('more', 'Ещё', e => trackMenu(e.currentTarget, S.state.track)));
  let simFor;
  const similar = debounce(async t => {
    if (phone() || t.Id.startsWith('local-') || simFor === t.Id) return; simFor = t.Id;
    const r = await call('page', { kind: 'similar', id: t.Id }).catch(() => null);
    if (simFor !== t.Id || !r) return;
    const v = r.tracks.tracks.slice(0, 16);
    $fill(shelves, ...(v.length ? [h('h2', 'Похожие треки'), h('div.shelf', v.map((x, i) => trackCard(x, () => run('play', { list: r.tracks.list, id: x.Id, index: i, source: 4, label: r.label }))))] : []));
  }, 1200);
  const start = () => {
    const wave = S.account.wave;
    return h('div.start', { style: 'grid-column:1/-1' }, h('button.play', { 'aria-label': 'Слушать', onclick: () => run('wave', {}), html: icon('play', 38) }), h('h1', S.account.in ? wave ? 'Моя волна' : S.account.title : 'Undertone'), h('p', S.account.in ? wave ? 'Бесконечный поток музыки под твой вкус. Или выбери трек в любимых, поиске и плейлистах.' : 'Включи любимое или найди что-нибудь в поиске.' : 'Войди в аккаунт, чтобы включить музыку.'));
  };
  draw();
  nowApi = { text: () => pick(tab === 'text' ? 'queue' : 'text') };
  $('.ban', acts).hidden = !S.account.dislike;
  let raf; const loop = () => { if (!root.isConnected) return; raf = requestAnimationFrame(loop); if (document.hidden) return; w.tick(); if (tab === 'text') ly.tick(); };
  raf = requestAnimationFrame(loop);
  return { on: { state: () => { draw(); w.paint(); }, queue: () => tab === 'queue' && left.isConnected && q.draw(), dj: () => w.dj(), like: draw, account: () => { $('.ban', acts).hidden = !S.account.dislike; draw(); } }, off: () => { cancelAnimationFrame(raf); nowApi = null; } };
}
export { range, menu };
