// Что сейчас известно интерфейсу. Позицию между сообщениями ядра считаем сами.
import { call, on, run } from './api.js';
import { $fill, $add, $, closePop, icon, menu, ask, toast, fullTitle, h, shade, art, pills, plural } from './dom.js';

export const S = { state: {}, queue: { next: [], added: {} }, settings: {}, account: {}, offline: { items: {} }, friends: {}, liked: new Set(), playlists: [], platform: 'windows' };
let at = 0, base = 0;
export function setPos(p) { base = p; at = performance.now(); }
export const pos = () => {
  const s = S.state, p = base + (s.playing && !s.loading ? (performance.now() - at) / 1000 * (s.speed || 1) : 0);
  return Math.min(p, s.dur || p);
};
export const isLiked = id => S.liked.has(id);
export const set = (key, value) => { S.settings[key] = value; return run('set', { key, value }); };

let goImpl = () => {};
export const setGo = f => goImpl = f;
export const go = (page, arg) => goImpl(page, arg);
export const openPage = (kind, id, owner = 0) => id && go('coll', { kind, id, owner });
export const openArtist = a => a.Id ? openPage('artist', a.Id) : go('search', { q: a.Name });

export const artistLinks = (t, cls = '') => {
  const e = h('span', { class: cls });
  const refs = t.ArtistRefs?.length ? t.ArtistRefs : (t.Artists || []).map(Name => ({ Id: '', Name }));
  if (!refs.length) $add(e, 'Неизвестный исполнитель');
  refs.forEach((a, i) => $add(e, i ? ', ' : '', h('a', { onclick: ev => { ev.stopPropagation(); openArtist(a); } }, a.Name)));
  return e;
};

export async function loadPlaylists() {
  if (!S.account.in) S.playlists = [];
  else try { S.playlists = await call('playlists'); } catch { /* останутся прежние */ }
  document.dispatchEvent(new Event('playlists'));
}
export async function newPlaylist(track) {
  const title = await ask({ title: 'Новый плейлист', input: 'Название', ok: 'Создать' });
  if (!title) return;
  try {
    const p = await call('playlist', { op: 'create', title });
    if (track) await call('playlist', { op: 'add', playlist: p, id: track.Id });
    await loadPlaylists();
    if (!track) openPage('playlist', p.Kind, p.OwnerUid);
  } catch (e) { toast(String(e), 3.5); }
}
export function addToPlaylist(t) {
  const mine = S.playlists.filter(p => p.Editable);
  const s = shade(h('div.dlg', h('h3', 'Добавить в плейлист'), h('div', { style: 'margin:12px -10px 0' },
    h('button.ki', { onclick: () => { s.close(); newPlaylist(t); } }, h('div.art', { html: icon('plus', 20) }), h('b', 'Новый плейлист')),
    mine.map(p => h('button.ki', { onclick: () => { s.close(); run('playlist', { op: 'add', playlist: p, id: t.Id }).then(loadPlaylists); } }, art(p.CoverUri, 40), h('div.grow', h('b.cut', p.Title), h('small', `${p.TrackCount} ${plural(p.TrackCount, 'трек', 'трека', 'треков')}`)))))), { low: true });
}
/** Меню трека. ctx: {playlist, index, reload} — когда открыто внутри своего плейлиста. */
export function trackMenu(anchor, t, ctx = {}, onclose) {
  const local = t.Id.startsWith('local-'), liked = isLiked(t.Id), sp = t.Id.startsWith('sp-ep_');
  menu(anchor, [
    ctx.inQueue === undefined && ['next', 'Сыграть следующим', () => run('playNext', { id: t.Id })],
    ctx.inQueue === undefined && ['end', 'Добавить в очередь', () => run('addQueue', { id: t.Id })],
    ctx.inQueue === undefined && '-',
    !local && [liked ? 'hearted' : 'heart', liked ? 'Убрать из «Мне нравится»' : 'В «Мне нравится»', () => run('like', { id: t.Id })],
    !local && ['plus', 'Добавить в плейлист', () => addToPlaylist(t)],
    !local && !sp && S.account.wave && ['wave', 'Волна по треку', () => run('wave', { seeds: ['track:' + t.Id], label: `Волна по «${t.Title}»` })],
    !local && !sp && ['smart', 'Похожие треки', () => openPage('similar', t.Id)],
    (t.AlbumId || t.ArtistRefs?.some(a => a.Id)) && '-',
    ...(t.ArtistRefs || []).filter(a => a.Id).slice(0, 3).map(a => ['artist', a.Name, () => openArtist(a)]),
    t.AlbumId && ['album', t.Album || 'К альбому', () => openPage('album', t.AlbumId)],
    !local && ['link', 'Скопировать ссылку', () => copy(webUrl(t), 'Ссылка скопирована')],
    ctx.playlist && '-',
    ctx.playlist && ['trash', 'Убрать из плейлиста', () => run('playlist', { op: 'remove', kind: ctx.playlist.Kind, id: t.Id, index: ctx.index }).then(ctx.reload), { bad: true }],
    ctx.inQueue !== undefined && ['x', 'Убрать из очереди', () => run('queueRemove', { i: ctx.inQueue }), { bad: true }],
  ], { onclose });
}
export const webUrl = t => t.Permalink || (t.Id.startsWith('sp-') ? 'https://open.spotify.com/track/' + t.Id.slice(3) : `https://music.yandex.ru/${t.AlbumId ? `album/${t.AlbumId}/` : ''}track/${t.Id}`);
export const copy = (text, note) => navigator.clipboard.writeText(text).then(() => toast(note), () => toast('Буфер обмена занят, попробуй ещё раз'));
export { closePop, fullTitle };
