// Страницы: Мне нравится, Поиск, Подборки, Медиатека, Мои файлы, История, Друзья и общая страница альбома/артиста/плейлиста.
import { $fill, $add, h, icon, ic, btn, art, $, $$, debounce, plural, menu, ask, shade, pills, toast, time, phone, setArt } from './dom.js';
import { call, run, on, shell } from './api.js';
import { S, go, openPage, artistLinks, newPlaylist, loadPlaylists, set, copy, trackMenu } from './store.js';
import { trackList, card, trackCard, spinner, empty, failed, offlineBtn } from './tracks.js';

const tracks = n => `${n} ${plural(n, 'трек', 'трека', 'треков')}`;
const total = v => { const m = Math.round(v.reduce((s, t) => s + t.DurationMs, 0) / 60000); return m >= 60 ? `${Math.floor(m / 60)} ч ${m % 60} мин` : `${m} мин`; };
const filterBox = (place, oninput) => { const i = h('input', { placeholder: place, type: 'search', oninput: () => oninput(i.value.trim().toLowerCase()) }); return h('label.field', { style: 'width:260px;max-width:100%', html: icon('search', 17) }, i); };
const match = q => t => !q || `${t.Title} ${t.Version} ${(t.Artists || []).join(' ')} ${t.Album}`.toLowerCase().includes(q);
const playBtn = (f, title = 'Слушать') => h('button.play', { title, 'aria-label': title, onclick: f, html: icon('play', 22) });

// ── Мне нравится ──
export function liked(root) {
  root.className = 'page fix';
  const sub = h('p'), box = h('div.list');
  let all = [], q = '';
  const list = trackList(box, { list: 'liked', source: 2, filtered: () => q });
  const draw = () => {
    const v = all.filter(match(q));
    list.set(v);
    sub.textContent = all.length ? `${tracks(all.length)}, ${total(all)}` : '';
    $('.empty,.spin', box)?.remove();
    if (!v.length) $add(box, q ? empty(`По запросу «${q}» ничего нет`) : loading ? spinner() : empty('Здесь будут любимые треки', 'Нажми на сердечко у любого трека, и он появится тут.', btn('Найти музыку', () => go('search'), { i: 'search' })));
  };
  let loading = true;
  const load = async () => { try { const r = await call('liked'); all = r.tracks; loading = r.loading; draw(); } catch (e) { $add(box, failed(e, load)); } };
  $add(root, h('div.head', h('div.grow', h('h1', 'Мне нравится'), sub, h('div.acts', playBtn(() => q ? list.playAt(0) : run('playLiked', { shuffle: false })), ic('shuffle', 'Вперемешку', () => run('playLiked', { shuffle: true })), offlineBtn('liked', 'Мне нравится'), h('span.grow'), filterBox('Найти в любимых', x => { q = x; box.scrollTop = 0; draw(); })))), box);
  $add(box, list);
  load();
  return { on: { liked: load, like: ({ id, liked, track }) => { all = all.filter(t => t.Id !== id); if (liked) all.unshift(track); draw(); } } };
}

// ── Поиск ──
let last = { q: '', tab: 'tracks' };
export function search(root, arg = {}) {
  root.className = 'page fix';
  if (arg.q !== undefined && arg.q !== null) last = { q: arg.q, tab: 'tracks' };
  const input = h('input', { type: 'search', placeholder: `Трек, артист, альбом или ссылка`, value: last.q, autocomplete: 'off', spellcheck: false });
  const tabs = h('div.tabs', { role: 'tablist' }), box = h('div.list');
  let gen = 0, r = null;
  const TABS = [['tracks', 'Треки'], ['artists', 'Артисты', 'artist'], ['albums', 'Альбомы', 'album'], ['playlists', 'Плейлисты', 'playlist'], ['shows', 'Подкасты', 'show'], ['episodes', 'Выпуски', 'episode'], ['books', 'Аудиокниги', 'audiobook']];
  const items = k => k === 'tracks' || k === 'episodes' ? r[k].tracks : r[k];
  const drawTabs = () => $fill(tabs, ...(r ? TABS.filter(t => items(t[0]).length).map(([k, t]) => h('button.tab', { role: 'tab', class: k === last.tab ? 'on' : '', onclick: () => { last.tab = k; drawTabs(); show(); } }, t, k === 'tracks' && r.total > items(k).length ? h('small', r.total) : '')) : []));
  function show() {
    $fill(box, ); box.scrollTop = 0;
    const [k, , one] = TABS.find(t => t[0] === last.tab), v = items(k);
    let page = k === 'tracks' ? 1 : 1, busy = false, done = false;
    if (k === 'tracks' || k === 'episodes') {
      const b = r.best;
      if (k === 'tracks' && b) {
        const o = b.item, art_ = b.kind === 'artist';
        $add(box, h('button.best', { onclick: () => openPage(b.kind, b.kind === 'playlist' ? o.Kind : o.Id, o.OwnerUid) }, art(o.CoverUri, 100, { round: art_ }), h('div.grow', h('span.dim', { artist: 'Артист', album: 'Альбом', playlist: 'Плейлист' }[b.kind]), h('b.cut', o.Name || o.Title), h('span.dim.cut', art_ ? (o.Genres || []).join(', ') : (o.Artists || []).map(a => a.Name).join(', ') || o.OwnerName))));
      }
      let all = [...v];
      const list = trackList(box, { list: k === 'tracks' ? 'search' : 'search-episodes', source: 3, numbers: false });
      $add(box, list); list.set(all);
      list.onend = async () => {
        if (busy || done || k !== 'tracks' && !S.account.service.startsWith('sp')) return;
        busy = true;
        try { const more = await call('searchMore', { q: r.query, kind: k === 'tracks' ? 'track' : 'episode', page: page++ }); if (!more.length) done = true; else { all = all.concat(more); list.set(all); } } catch { done = true; }
        busy = false;
      };
    } else {
      const grid = h('div.grid', { style: 'padding:4px 12px' }, v.map(o => card(o, { kind: one })));
      $add(box, grid);
      box.onscroll = async () => {
        if (busy || done || S.account.service !== 'spotify' || box.scrollTop + box.clientHeight < box.scrollHeight - 700) return;
        busy = true;
        try { const more = await call('searchMore', { q: r.query, kind: one, page: page++ }); const have = new Set(v.map(o => o.Id || o.Kind)); const fresh = more.filter(o => !have.has(o.Id || o.Kind)); v.push(...fresh); $add(grid, ...fresh.map(o => card(o, { kind: one }))); if (!more.length) done = true; } catch { done = true; }
        busy = false;
      };
    }
  }
  const hint = () => { $fill(tabs, ); $fill(box, empty(`Ищи в ${S.account.title || 'каталоге'}`, S.account.service === 'spotify' ? 'Можно вставить ссылку на любой плейлист, альбом или подкаст, он откроется здесь.' : 'Можно вставить ссылку на трек, альбом или артиста, она откроется здесь.')); };
  const find = async () => {
    const q = input.value.trim();
    if (q.length < 2) return q || hint();
    if (r?.query === q) return;
    const g = ++gen;
    if (/^(https?:|spotify:)/.test(q)) { const l = await call('quick', { q }).catch(() => null); if (l?.link && g === gen) return follow(l.link); }
    last.q = q;
    if (!r) $fill(box, spinner());
    try {
      const x = await call('search', { q });
      if (g !== gen) return;
      r = x; r.query = q;
      if (!items(last.tab)?.length) last.tab = (TABS.find(t => items(t[0]).length) || TABS[0])[0];
      drawTabs();
      if (TABS.some(t => items(t[0]).length)) show(); else $fill(box, empty(`По запросу «${q}» ничего не нашлось`, 'Попробуй написать иначе или короче.'));
    } catch (e) { if (g === gen) { r = null; $fill(tabs, ); $fill(box, failed(e, find)); } }
  };
  const later = debounce(find, 350);
  input.oninput = later;
  input.onkeydown = e => { if (e.key === 'Enter') { r = null; find(); } };
  $add(root, h('label.field', { style: 'height:46px;flex:none;margin-bottom:12px;font-size:16px', html: icon('search', 19) }, input), tabs, box);
  last.q ? find() : hint();
  if (!phone() || !last.q) setTimeout(() => input.focus());
}
export function follow(l) {
  if (l.kind === 'track') call('track', { id: l.id }).then(t => run('play', { list: '', id: t.Id, source: 3, label: 'По ссылке' })).catch(e => toast(String(e), 3.5));
  else openPage(l.kind, l.id);
}

// ── страница альбома, артиста, плейлиста, подборки ──
export function coll(root, { kind, id, owner }) {
  const key = kind === 'playlist' ? `playlist:${owner || 0}:${id}` : `${kind}:${id}`;
  $add(root, spinner());
  const load = async () => {
    let p;
    try { p = await call('page', { kind, id, owner }); } catch (e) { return $fill(root, failed(e, load)); }
    if (!root.isConnected) return;
    const v = p.tracks.tracks, lk = p.tracks.list;
    const list = trackList(root, { list: lk, source: 4, label: p.label, showAlbum: kind !== 'album', ctx: p.editable ? (t, i) => ({ playlist: p.playlist, index: i, reload: load }) : undefined });
    const shuffled = async () => { if (!S.settings.Shuffle) await run('shuffle'); list.playAt(Math.floor(Math.random() * v.length)); };
    let saved = p.followed;
    const follow_ = p.uri && saved !== null && saved !== undefined && btn('', async () => { await call('save', { uri: p.uri, on: !saved }).then(() => { saved = !saved; label(); toast(saved ? 'Сохранено в медиатеке Spotify' : 'Убрано из медиатеки Spotify'); if (kind === 'playlist') loadPlaylists(); }, e => toast(String(e), 3.5)); });
    const label = () => follow_.innerHTML = icon(saved ? 'ok' : 'plus', 18) + `<span>${kind === 'artist' ? saved ? 'Подписан' : 'Подписаться' : saved ? 'В медиатеке' : 'В медиатеку'}</span>`;
    if (follow_) label();
    const more = ev => menu(ev.currentTarget, [
      kind === 'smart' && ['pencil', 'Изменить правила', () => smartEditor(p.rule, load)],
      kind === 'smart' && ['trash', 'Удалить подборку', async () => { if (await ask({ title: `Удалить «${p.title}»?`, ok: 'Удалить', bad: true })) { await run('smartDelete', { id }); go('smart'); } }, { bad: true }],
      p.editable && ['pencil', 'Переименовать', async () => { const t = await ask({ title: 'Новое название', input: 'Название', value: p.title, ok: 'Переименовать' }); if (t) { await run('playlist', { op: 'rename', kind: id, title: t }); load(); loadPlaylists(); } }],
      p.editable && S.account.service === 'spotify' && ['text', 'Описание', async () => { const t = await ask({ title: 'Описание плейлиста', input: 'Описание', value: p.about, ok: 'Сохранить' }); if (t) { await run('playlist', { op: 'about', kind: id, text: t }); load(); } }],
      p.editable && ['trash', 'Удалить плейлист', async () => { if (await ask({ title: `Удалить «${p.title}»?`, text: 'Плейлист пропадёт и из самого сервиса.', ok: 'Удалить', bad: true })) { await run('playlist', { op: 'delete', kind: id }); await loadPlaylists(); go('back'); } }, { bad: true }],
      p.uri && ['link', 'Скопировать ссылку', () => copy('https://open.spotify.com/' + p.uri.split(':').slice(1).join('/'), 'Ссылка скопирована')],
    ]);
    const has = p.editable || kind === 'smart' || p.uri;
    $fill(root, h('div.head', art(p.cover, 200, { round: p.round, glyph: kind === 'artist' ? 'artist' : 'playlist', lazy: false }),
      h('div.grow', h('span.dim', p.head), h('h1', p.title), p.artists?.length ? h('p', { style: 'color:var(--text)' }, artistLinks({ ArtistRefs: p.artists })) : '', h('p', p.sub), p.about ? h('p.about', { title: p.about }, p.about) : '',
        h('div.acts', v.length ? playBtn(() => list.playAt(Math.max(0, v.findIndex(t => t.Available)))) : '', v.length ? ic('shuffle', 'Вперемешку', shuffled) : '', follow_, kind === 'artist' && S.account.wave ? btn('Волна по артисту', () => run('wave', { seeds: ['artist:' + id], label: `Волна: ${p.title}` }), { i: 'wave' }) : '', v.length && !['company', 'similar'].includes(kind) ? offlineBtn(lk, p.title) : '', has ? ic('more', 'Ещё', more) : ''))));
    const shelf = (title, x, k) => x?.length && $add(root, h('h2', title, h('span.dim', x.length > 6 ? String(x.length) : '')), h('div.shelf', x.map(o => card(o, { kind: k }))));
    if (kind === 'artist') {
      // сначала музыка: десять треков, дальше — по кнопке
      if (v.length) $add(root, h('h2', 'Треки'));
      const box = h('div.list'); $add(root, box); $add(box, list);
      if (v.length > 10) { const b = btn(`Показать все ${v.length}`, () => { list.set(v); b.remove(); }, { cls: 'sm' }); list.set(v.slice(0, 10)); $add(root, b); } else list.set(v);
      shelf('Альбомы', p.albums, 'album'); shelf('Синглы', p.singles, 'album'); shelf('Участвует', p.appears, 'album'); shelf('Похожие артисты', p.similar, 'artist');
    } else { const box = h('div.list'); $add(root, box); $add(box, list); list.set(v); }
    if (!v.length && !(p.albums?.length)) $add(root, empty(p.empty));
  };
  load();
  return { key };
}

// ── Подборки ──
export function smart(root) {
  const mixes = h('div'), rules = h('div.grid');
  $add(root, h('h1', 'Подборки'), h('p.dim', { style: 'margin-top:6px' }, 'Плейлисты, которые собираются сами: что давно не играло, что на повторе, что слушаешь ночью.'), mixes, h('h2', 'По правилам'), rules);
  const load = async () => {
    const v = await call('smart').catch(() => []);
    $fill(rules, ...v.map(({ rule, sub, count, covers }) => {
      const a = covers.length > 3 ? h('div.art', h('div.four', covers.map(c => { const x = art(c, 100); return x.querySelector('img') || x; })), h('span.cnt', count)) : h('div.art', { html: icon('smart', 44) }, h('span.cnt', count));
      if (covers.length && covers.length < 4) { const x = art(covers[0], 200); $add(x, h('span.cnt', count)); a.replaceWith(x); return tile(rule, sub, x); }
      return tile(rule, sub, a);
    }), h('button.card', { onclick: () => smartEditor(null, load) }, h('div.art', { html: icon('plus', 40) }), h('b', 'Новая подборка'), h('small', 'Своё правило')));
  };
  const tile = (rule, sub, a) => h('button.card', { onclick: () => openPage('smart', rule.Id), oncontextmenu: e => { e.preventDefault(); menu(e, [['pencil', 'Изменить правила', () => smartEditor(rule, load)], ['trash', 'Удалить', async () => { await run('smartDelete', { id: rule.Id }); load(); }, { bad: true }]]); } }, a, h('b.cut', rule.Name), h('small', { title: sub }, sub));
  load();
  if (S.account.service === 'spotify') {
    $add(mixes, h('h2', 'Миксы Spotify'), spinner());
    call('mixes').then(v => $fill(mixes, h('h2', 'Миксы Spotify'), h('div.grid', v.map(m => card({ Title: m.Title, CoverUri: m.Cover, OwnerName: m.Sub }, { kind: 'playlist', onopen: () => openPage('mix', m.Id) })))), e => $fill(mixes, h('h2', 'Миксы Spotify'), failed(e)));
  }
}
function smartEditor(rule, done) {
  const r = { Id: '', Name: '', Source: 0, NotPlayedDays: 0, MinPlays: 0, PlayedWithinDays: 0, DayPart: 0, ArtistContains: '', Sort: 0, Limit: 50, ...rule };
  const n = h('p'), preview = debounce(async () => { const c = await call('smartPreview', { rule: r }).catch(() => 0); n.textContent = c ? `Сейчас подходит ${tracks(c)}` : 'Сейчас под эти правила ничего не подходит'; }, 200);
  const P = (t, k, o) => [h('h4', t), pills(o, r[k], v => { r[k] = v; preview(); })];
  const s = shade(h('div.dlg.wide', h('h3', rule ? 'Правила подборки' : 'Новая подборка'), h('div.field', h('input', { placeholder: 'Название', value: r.Name, oninput: e => r.Name = e.target.value })),
    P('Откуда брать', 'Source', [['Лайки', 0], ['Прослушанное', 1], ['Мои файлы', 2], ['Всё', 3]]),
    P('Не играли', 'NotPlayedDays', [['Не важно', 0], ['7 дней', 7], ['30 дней', 30], ['90 дней', 90]]),
    P('Играли за последние', 'PlayedWithinDays', [['Не важно', 0], ['7 дней', 7], ['14 дней', 14], ['30 дней', 30]]),
    P('Сколько раз играли', 'MinPlays', [['Не важно', 0], ['от 2', 2], ['от 3', 3], ['от 10', 10]]),
    P('Когда чаще слушаю', 'DayPart', [['Не важно', 0], ['Ночью', 1], ['Утром', 2], ['Днём', 3], ['Вечером', 4]]),
    h('h4', 'Артист'), h('div.field', { style: 'margin:0' }, h('input', { placeholder: 'Любой', value: r.ArtistContains, oninput: e => { r.ArtistContains = e.target.value; preview(); } })),
    P('Порядок', 'Sort', [['Случайно', 0], ['Чаще играли', 1], ['Недавно играли', 2], ['Давно не играли', 3], ['Новые лайки', 4]]),
    P('Сколько треков', 'Limit', [['25', 25], ['50', 50], ['100', 100], ['200', 200]]), n,
    h('div.foot', btn('Отмена', () => s.close()), btn('Сохранить', async () => { const x = await call('smartSave', { rule: r }).catch(e => toast(String(e))); s.close(); if (x) done?.(x); }, { cls: 'main' }))), { low: true });
  preview();
}

// ── Медиатека Spotify ──
let libTab = 'albums';
export function library(root) {
  const T = [['albums', 'Альбомы', 'album'], ['artists', 'Артисты', 'artist'], ['playlists', 'Плейлисты', 'playlist'], ['shows', 'Подкасты', 'show'], ['episodes', 'Выпуски', 'episode'], ['books', 'Аудиокниги', 'audiobook']];
  const tabs = h('div.tabs', { style: 'margin-top:14px' }), box = h('div');
  const draw = async () => {
    $fill(tabs, ...T.map(([k, t]) => h('button.tab', { class: k === libTab ? 'on' : '', onclick: () => { libTab = k; draw(); } }, t)));
    $fill(box, spinner());
    const [k, , one] = T.find(t => t[0] === libTab);
    try {
      const r = k === 'playlists' ? { v: S.playlists } : await call('library', { what: k });
      if (libTab !== k || !root.isConnected) return;
      if (k === 'episodes') { const l = h('div.list'), list = trackList(root, { list: 'sp-episodes', source: 4, label: 'Сохранённые выпуски' }); $add(l, list); $fill(box, l); list.set(r.tracks.tracks); if (r.tracks.tracks.length) return; }
      const v = r.v || r.albums || r.artists || [];
      if (v.length) $fill(box, h('div.grid', v.map(o => card(o, { kind: one })))); else $fill(box, empty('Здесь пока пусто', 'Сохраняй в Spotify, и всё появится тут. Открыть что угодно можно и по ссылке в поиске.', btn('В поиск', () => go('search'), { i: 'search' })));
    } catch (e) { $fill(box, failed(e, draw)); }
  };
  $add(root, h('h1', 'Медиатека'), tabs, box);
  draw();
}

// ── Мои файлы ──
export function local(root) {
  root.className = 'page fix';
  const sub = h('p'), box = h('div.list'); let all = [], q = '', folders = [];
  const list = trackList(box, { list: 'local', source: 4, label: 'Мои файлы', filtered: () => q });
  const draw = () => { const v = all.filter(match(q)); list.set(v); $('.empty', box)?.remove(); if (!v.length) $add(box, all.length ? empty(`По запросу «${q}» ничего нет`) : empty(folders.length ? 'В этих папках музыки не нашлось' : 'Своя музыка с диска', folders.length ? 'Ищу mp3, flac, m4a, aac, wav, ogg и aiff.' : 'Добавь папку, и треки появятся здесь, в быстром поиске и смогут играть в одной очереди с остальными.', btn('Добавить папку', add, { i: 'folderplus', cls: 'main' }))); };
  const load = async () => { const r = await call('local'); all = r.tracks.tracks; folders = r.folders; sub.textContent = r.scanning !== null ? `Читаю файлы: ${r.scanning}` : all.length ? r.sub : ''; draw(); };
  const add = async () => { const p = await shell('pick-folder') || (window.__TAURI__ ? null : await ask({ title: 'Папка с музыкой', input: '/home/me/music' })); if (p) run('localAdd', { path: p }); };
  $add(root, h('div.head', h('div.grow', h('h1', 'Мои файлы'), sub, h('div.acts', playBtn(() => all.length && list.playAt(0)), btn('Добавить папку', add, { i: 'folderplus' }),
    ic('files', 'Папки', e => menu(e.currentTarget, folders.length ? ['Нажми, чтобы убрать папку', ...folders.map(f => ['trash', f, () => run('localRemove', { path: f })])] : ['Папок пока нет'])), ic('refresh', 'Проверить папки заново', () => run('localScan')), h('span.grow'), filterBox('Найти в файлах', x => { q = x; box.scrollTop = 0; draw(); })))), box);
  $add(box, list); load();
  return { on: { local: d => d.done ? load() : sub.textContent = `Читаю файлы: ${d.scanning}` } };
}

// ── История ──
export function history(root) {
  root.className = 'page fix';
  const box = h('div.list'), sub = h('p');
  const list = trackList(box, { list: 'history', source: 4, label: 'История', numbers: false });
  const load = async () => {
    const r = await call('history');
    list.set(r.tracks.tracks); $('.empty', box)?.remove();
    sub.textContent = r.at.length ? `Последние ${tracks(r.at.length)}, свежее сверху: ${new Date(r.at[0]).toLocaleString('ru', { day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' })}` : '';
    if (!r.at.length) $add(box, empty('Пока ничего не играло', 'Здесь появятся треки, которые ты слушал в Undertone.'));
  };
  $add(root, h('div.head', h('div.grow', h('h1', 'История'), sub, h('div.acts', playBtn(() => list.items().length && list.playAt(0)), btn('Очистить', async () => { if (await ask({ title: 'Очистить историю?', text: 'Итоги и статистика останутся.', ok: 'Очистить', bad: true })) { await run('historyClear'); load(); } }, { i: 'trash' })))), box);
  $add(box, list); load();
}

// ── Друзья ──
export function friends(root) {
  const body = h('div');
  $add(root, h('h1', 'Друзья'), body);
  const draw = () => {
    const f = S.friends;
    if (!f.on) return $fill(body, empty('Слушай вместе с друзьями', 'Включи ленту и отправь друзьям код компании. Увидишь, кто что слушает, и сможете включать одну музыку на всех.', h('div', btn('Включить ленту', () => set('FriendsEnabled', true), { cls: 'main' }), ' ', btn('У меня есть код', joinCode))));
    const r = f.room, room = h('div.box', h('h3', r.inside ? 'Вы слушаете вместе' : r.open ? 'Друзья слушают вместе' : 'Слушать вместе'),
      h('p', r.inside ? [r.count ? `В комнате ты, ${r.people}.` : 'Пока ты один. Друзья увидят здесь кнопку «Присоединиться».', r.locked ? ` Управляет ${r.locked}, ты предлагаешь треки.` : '', r.sync ? ` ${r.sync}.` : ''].join('') : r.open ? `${r.people || 'Комната открыта'}${r.track ? `: «${r.track.Title}», ${(r.track.Artists || []).join(', ')}` : ''}` : 'Одна музыка на всех: пауза, перемотка и выбор трека сразу у всех.'),
      h('div.acts', btn(r.inside ? 'Выйти' : r.open ? 'Присоединиться' : 'Открыть комнату', () => run('room', { do: r.inside ? 'leave' : 'join' }), { cls: r.inside ? '' : 'main' }), r.host && r.count ? btn(r.hostOnly ? 'Вернуть управление всем' : 'Управлять буду только я', () => run('room', { do: 'host', on: !r.hostOnly })) : ''));
    const mix = h('div.box', h('h3', 'Микс компании'), h('p', f.mix.length ? `Общее и открытия от ${f.mix.join(', ')}. Каждый день новый, у всех одинаковый.` : 'Соберётся из лайков, когда друзья включат ленту.'), h('div.acts', btn('Открыть', () => openPage('company', 'today'), { i: 'party' })));
    $('button', mix).disabled = !f.mix.length;
    $fill(body, h('p.dim', { style: 'margin:6px 0 18px' }, f.brokers ? f.friends.length ? `${f.friends.length} ${plural(f.friends.length, 'друг', 'друга', 'друзей')}, слушают сейчас ${f.friends.filter(x => x.live).length}` : 'На связи' : 'Подключаюсь… Если долго не выходит, проверь интернет или VPN.'), h('div.duo', room, mix),
      f.friends.length ? f.friends.map(p => h('div.fr', { class: p.live ? '' : 'away' }, art(p.cover, 60), h('div.grow', h('b.cut', p.name, p.inRoom ? h('span.dim', ' в комнате') : ''), h('div.cut.dim', p.title ? `${p.title}, ${p.artists}` : 'Ничего не слушал')), p.live ? h('span.st', 'сейчас') : h('span.dim', p.ago),
        p.trackId && [ic('play', 'Включить', async () => { const id = p.albumId ? `${p.trackId}:${p.albumId}` : p.trackId; run('play', { list: '', id, source: 4, label: `Слушает ${p.name}` }); }), ic('end', 'В очередь', () => run('addQueue', { id: p.trackId }))])) :
        empty('Пока никого', 'Отправь друзьям код компании. Они появятся здесь, как только включат музыку.', btn('Скопировать код', () => copy(f.code, 'Код скопирован, отправь его друзьям'), { i: 'copy' })));
  };
  draw();
  return { on: { friends: draw } };
}
export async function joinCode() { const c = await ask({ title: 'Код компании', input: 'K7QM-2XRA-9PLD-H4WN-TC8E', ok: 'Вступить' }); if (c) run('friendsCode', { code: c }); }
export { trackCard, time, $$, on, shell, setArt, trackMenu, newPlaylist };
