// Списки треков и карточки.
import { $fill, $add, h, icon, ic, art, virtual, time, artists, phone, btn, plural, $, setArt, toast } from './dom.js';
import { run, call } from './api.js';
import { S, isLiked, artistLinks, trackMenu, openPage } from './store.js';

export const eq = () => h('span.eq', h('i'), h('i'), h('i'));
export function row(t, i, { play, ctx, showAlbum = true, numbers = true }) {
  const e = h('div.row', { class: t.Available ? '' : 'off', role: 'listitem', tabindex: -1 });
  const more = ic('more', 'Ещё', ev => { ev.stopPropagation(); open(more); });
  const open = a => { e.classList.add('held'); trackMenu(a, t, ctx?.(t, i), () => e.classList.remove('held')); };
  const heart = ic('heart', 'Мне нравится', ev => { ev.stopPropagation(); run('like', { id: t.Id }); }, 'heart');
  $add(e, h('span.n.num', numbers ? i + 1 : ''), (e._art = art(t.CoverUri, 42)),
    h('div.cut', h('b.cut', t.Title, t.Version && h('span', ' ' + t.Version)), artistLinks(t, 'sub cut')),
    h('span.alb.cut', showAlbum && t.Album ? h('a', { onclick: ev => { ev.stopPropagation(); openPage('album', t.AlbumId); } }, t.Album) : ''),
    h('div.end', !t.Id.startsWith('local-') && heart, more, h('time.num', time(t.DurationMs / 1000))));
  $add(e._art, h('span.go', { html: icon('play', 20) }));
  e._heart = heart;
  const go = () => t.Available ? play(i) : toast('Этот трек недоступен');
  e._art.onclick = ev => { ev.stopPropagation(); if (S.state.track?.Id === t.Id) run('toggle'); else go(); };
  e.ondblclick = ev => { if (!ev.target.closest('button,a')) go(); };
  e.onclick = ev => { if (phone() && !ev.target.closest('button,a')) { S.state.track?.Id === t.Id ? run('toggle') : go(); } };
  e.oncontextmenu = ev => { ev.preventDefault(); open(ev); };
  mark(e, t, i, numbers);
  return e;
}
/** Обновляет только то, что меняется: сердечко, «играет сейчас». */
export function mark(e, t, i, numbers = true) {
  const cur = S.state.track?.Id === t.Id, like = isLiked(t.Id);
  if (e._cur !== cur) {
    e._cur = cur; e.classList.toggle('cur', cur);
    $('.n', e).replaceChildren(cur ? eq() : String(numbers ? i + 1 : ''));
  }
  const p = cur && S.state.playing;
  if (e._p !== p) { e._p = p; const g = $('.go', e); if (g) g.innerHTML = icon(p ? 'pause' : 'play', 20); }
  if (e._like !== like) { e._like = like; e._heart.classList.toggle('on', like); e._heart.innerHTML = icon(like ? 'hearted' : 'heart', 18); }
}
/** Виртуальный список. meta: {list, source, label, ctx, filtered} */
export function trackList(scroller, meta) {
  let items = [];
  const play = i => run('play', { list: meta.list, id: items[i].Id, index: meta.filtered?.() ? 0 : i, ids: meta.filtered?.() ? items.map(t => t.Id) : undefined, source: meta.source || 4, label: meta.label || '' });
  const v = virtual({ scroller, height: () => phone() ? 60 : 56, row: (t, i) => row(t, i, { play, ctx: meta.ctx, showAlbum: meta.showAlbum, numbers: meta.numbers }) });
  v.role = 'list';
  const set = v.set;
  v.set = x => { items = x; set(x); };
  v.playAt = play;
  v.items = () => items;
  v.mark = () => v.each((e, t, i) => mark(e, t, i, meta.numbers));
  lists.add(v);
  return v;
}
const lists = new Set();
export const markAll = () => { for (const l of lists) l.isConnected ? l.mark() : lists.delete(l); };

export function card(o, { kind, onopen }) {
  const round = kind === 'artist';
  const sub = kind === 'artist' ? (o.Genres || []).slice(0, 2).join(', ') || 'Артист'
    : kind === 'playlist' ? o.OwnerName || `${o.TrackCount} ${plural(o.TrackCount, 'трек', 'трека', 'треков')}`
    : [o.Year || '', o.Type === 'single' ? 'сингл' : '', o.Type === 'show' || o.Type === 'book' ? (o.Artists || []).map(a => a.Name).join(', ') : ''].filter(Boolean).join(', ') || (o.Artists || []).map(a => a.Name).join(', ');
  return h('button.card', { onclick: onopen || (() => openPage(kind === 'playlist' ? 'playlist' : kind === 'artist' ? 'artist' : 'album', kind === 'playlist' ? o.Kind : o.Id, o.OwnerUid)) },
    art(o.CoverUri, 200, { round, glyph: kind === 'artist' ? 'artist' : kind === 'playlist' ? 'playlist' : o.Type === 'show' ? 'podcast' : o.Type === 'book' ? 'book' : 'album' }),
    h('b.cut', o.Title || o.Name), h('small.cut', sub));
}
export const trackCard = (t, play) => {
  const a = art(t.CoverUri, 200);
  return h('button.card', { onclick: play, oncontextmenu: e => { e.preventDefault(); trackMenu(e, t); } }, a, h('b.cut', t.Title), h('small.cut', artists(t)));
};
export const spinner = () => h('div.spin', { role: 'status', 'aria-label': 'Загрузка' });
export const empty = (title, text, action) => h('div.empty', h('h3', title), text && h('p', text), action);
export const failed = (e, retry) => empty('Не получилось загрузить', String(e?.message || e), retry && btn('Попробовать ещё раз', retry, { i: 'refresh' }));

/** «Скачать» у списка. */
export function offlineBtn(key, title) {
  const b = btn('Скачать', async () => { b.disabled = true; await run('offline', { key, title }); b.disabled = false; }, { i: 'download' });
  const draw = () => {
    if (!S.account.files) return b.hidden = true;
    b.hidden = false;
    const o = S.offline.items[key];
    b.title = o ? 'Убрать с диска' : 'Слушать без интернета';
    b.innerHTML = icon(o && o.ready >= o.total ? 'ok' : 'download', 18) + `<span>${!o ? 'Скачать' : o.ready >= o.total ? 'Скачано' : `Скачиваю, ${o.ready} из ${o.total}`}</span>`;
  };
  draw();
  document.addEventListener('offline', function f() { b.isConnected ? draw() : document.removeEventListener('offline', f); });
  return b;
}
export { call, setArt };
