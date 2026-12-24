// Пульт DJ: две деки с настоящими волнами треков, план сведения и настройки.
import { $fill, $add, h, icon, ic, btn, art, setArt, pills, toggle, $, clamp, fullTitle, artists } from './dom.js';
import { call, run } from './api.js';
import { S, set, pos } from './store.js';
import { drawWave } from './now.js';

let panel = null;
export const djOpen = () => !!panel;
export function toggleDj(host) {
  if (panel) { panel.remove(); panel = null; return; }
  const st = S.settings, status = h('p.cut'), now = btn('Свести сейчас', () => run('djNow'), { i: 'dj', cls: 'main' });
  const deck = () => { const a = art(null, 44, { lazy: false }), t = h('b.cut'), s = h('small.cut'), cv = h('canvas'); return { el: h('div.deck', a, h('div.cut', t, s), cv), a, t, s, cv }; };
  const A = deck(), B = deck(); let d = null, raf;
  const opt = (label, key, o) => h('div', h('label', label), pills(o, st[key], v => set(key, v)));
  const sw = (label, key, note) => h('div.set', h('div', label, h('p', note)), toggle(st[key], v => set(key, v), label));
  panel = h('div#dj.dj', { role: 'region', 'aria-label': 'DJ' }, h('div.dj-h', h('h3', 'DJ'), toggle(st.DjMode, v => set('DjMode', v), 'DJ-режим'), status, now, ic('x', 'Закрыть', () => toggleDj())), A.el, B.el,
    h('div.dj-s', opt('Стиль перехода', 'DjStyle', [['Сам решит', 'auto'], ['Смена баса', 'blend'], ['Фильтр', 'filter'], ['Эхо', 'echo'], ['Резко', 'cut']]), opt('Длина, тактов', 'DjBars', [['4', 4], ['8', 8], ['16', 16], ['32', 32]]), opt('Энергия сета', 'DjEnergy', [['Ровно', 'flat'], ['Разгон', 'up'], ['Остываем', 'down']]), opt('Смотреть вперёд, треков', 'DjLookAhead', [['3', 3], ['5', 5], ['8', 8], ['12', 12]]),
      sw('Подгонять темп', 'DjMatchTempo', 'Чтобы биты совпали'), sw('Держать высоту тона', 'DjKeyLock', 'Голос не «поедет» от скорости'), sw('Умный порядок', 'DjSmartOrder', 'Ставит следующим того, кто лучше ляжет')));
  const info = x => { const a = x?.a; if (!x) return 'Очередь пуста'; if (!a) return 'слушаю трек…'; return [a.beat ? `${a.bpm.toFixed(1).replace('.0', '').replace('.', ',')} BPM` : 'без бита', a.key && `${a.key} (${a.camelot})`, `${a.lufs.toFixed(0)} LUFS`].filter(Boolean).join(', '); };
  const fill = (D, x) => { setArt(D.a, x?.track.CoverUri, 44); D.t.textContent = x ? fullTitle(x.track) : 'Дальше пусто'; D.t.title = x ? artists(x.track) : ''; D.s.textContent = info(x); };
  const load = async () => { d = await call('dj').catch(() => d); if (!panel || !d) return; status.textContent = d.status; now.disabled = d.now || d.progress >= 0 || S.state.external; now.lastChild.textContent = d.now ? 'Готовлю…' : 'Свести сейчас'; fill(A, d.cur); fill(B, d.next); };
  // видно сорок секунд вокруг «сейчас»; нижняя дека стоит там, где войдёт в верхнюю
  const SPAN = 44, LEAD = 11;
  const paint = () => {
    raf = requestAnimationFrame(paint); if (!d || document.hidden) return;
    const p = pos(), live = S.state.palette?.accent || '#BFC3D0', a = d.cur?.a, b = d.next?.a, x = d.plan, t0 = p - LEAD;
    const strip = (D, an, from, rate, color) => {
      const g = D.cv.getContext('2d'); if (!an) { drawWave(D.cv, null, { color: '#ffffff22' }); return; }
      drawWave(D.cv, an, { from: from / an.dur, to: (from + SPAN * rate) / an.dur, color, low: '#ffffff66', gap: 1 });
      const W = D.cv.clientWidth, H = D.cv.clientHeight; if (an.beat) { const bar = an.bar * 4; g.fillStyle = '#ffffff40'; for (let k = Math.ceil((from - an.phrase) / bar); ; k++) { const t = an.phrase + k * bar; if (t > from + SPAN * rate || t > an.dur) break; if (t >= 0) g.fillRect((t - from) / (SPAN * rate) * W, 0, 1, H); } }
    };
    strip(A, a, t0, 1, live);
    const start = x ? x.nextStart - (x.mixOut - t0) * x.rate : 0; strip(B, b, x ? start : -SPAN * .5, x ? x.rate : 1, x ? '#ffffffb0' : '#ffffff50');
    for (const D of [A, B]) { const g = D.cv.getContext('2d'), W = D.cv.clientWidth, H = D.cv.clientHeight; if (x) { const l = (x.mixOut - t0) / SPAN * W, w = Math.max(3, x.length / SPAN * W); g.fillStyle = '#ffffff1f'; g.fillRect(l, 0, w, H); } if (D === A || x) { g.fillStyle = '#fff'; g.fillRect(LEAD / SPAN * W - 1, 0, 2, H); } }
  };
  $add(host, panel); load(); paint();
  const every = setInterval(() => { if (!panel?.isConnected) { clearInterval(every); cancelAnimationFrame(raf); return; } load(); }, 700);
}
export { icon, $, clamp };
