// Нижняя панель, эффекты, таймер сна, устройства.
import { $fill, $add, h, icon, ic, btn, art, setArt, $, time, range, pop, menu, pills, toggle, toast, clamp, debounce, closePop } from './dom.js';
import { call, run, shell } from './api.js';
import { S, pos, set, isLiked, artistLinks, go, trackMenu } from './store.js';

export function bar(onDj) {
  const cover = art(null, 56, { lazy: false }), title = h('b.cut'), who = h('span.cut'), heart = ic('heart', 'Мне нравится (L)', () => run('like', {}), 'heart', 19);
  cover.onclick = () => go('now');
  const pp = h('button.play', { title: 'Пробел', 'aria-label': 'Играть или пауза', onclick: () => run('toggle') }), pp2 = h('button.play', { 'aria-label': 'Играть или пауза', onclick: e => { e.stopPropagation(); run('toggle'); } });
  const sh = ic('shuffle', 'Вперемешку (S)', () => run('shuffle'), '', 18), rp = ic('repeat', 'Повтор (R)', () => run('repeat'), '', 18);
  const t0 = h('time.num', '0:00'), t1 = h('time.num', '0:00');
  const seek = range({ label: 'Позиция в треке', step: .02, onmove: v => t0.textContent = time(v * (S.state.dur || 0)), onset: v => run('seek', { t: v * S.state.dur }) });
  const volSet = debounce(v => set('Volume', v), 40), vol = range({ label: 'Громкость', onmove: v => { S.settings.Volume = v; volSet(v); }, onset: v => set('Volume', v) }); vol.classList.add('vol');
  const mute = ic('vol', 'Без звука (M)', () => run('mute'), '', 19), dev = ic('speakers', 'Куда играть', e => devices(e.currentTarget), '', 19);
  const fxb = ic('fx', 'Эффекты и эквалайзер (E)', e => fx(e.currentTarget), 'fxb', 19), dj = ic('dj', 'DJ (J)', onDj, 'djb', 19), slp = ic('moon', 'Таймер сна', e => sleep(e.currentTarget), 'slp', 19);
  const e = h('div#bar', h('div.b-l', cover, h('div.b-t.grow', title, who), heart),
    h('div.b-m', h('div.ctl', sh, ic('rew', 'Назад (P)', () => run('prev'), '', 20), pp, ic('fwd', 'Дальше (N)', () => run('next'), '', 20), rp), h('div.seek', t0, seek, t1)),
    h('div.b-r', dj, fxb, slp, S.platform !== 'android' && ic('mini', 'Мини-плеер', () => shell('mini'), '', 19), dev, mute, vol), h('div.b-p', pp2));
  e.onclick = ev => { if (matchMedia('(max-width: 760px)').matches && !ev.target.closest('button')) go('now'); };
  e.oncontextmenu = ev => { if (S.state.track && ev.target.closest('.b-l')) { ev.preventDefault(); trackMenu(ev, S.state.track); } };
  let shown;
  e.draw = () => {
    const s = S.state, t = s.track;
    if (shown !== t?.Id) {
      shown = t?.Id; setArt(cover, t?.CoverUri, 56);
      title.textContent = t ? t.Title + (t.Version ? ` (${t.Version})` : '') : 'Ничего не играет'; $fill(who, t ? artistLinks(t) : S.account.wave ? 'Включи Мою волну' : 'Выбери трек');
      document.title = t ? `${(t.Artists || []).join(', ')} — ${t.Title}` : 'Undertone';
    }
    const l = t && isLiked(t.Id); heart.hidden = !t; heart.classList.toggle('on', !!l); heart.innerHTML = icon(l ? 'hearted' : 'heart', 19);
    const g = s.playing ? 'pause' : 'play'; if (pp._g !== g) { pp._g = g; pp.innerHTML = icon(g, 21); pp2.innerHTML = icon(g, 25); }
    e.classList.toggle('busy', !!s.loading); t1.textContent = time(s.dur);
    sh.classList.toggle('on', s.shuffle && s.source !== 1); rp.classList.toggle('on', s.repeat > 0); if (rp._r !== s.repeat) { rp._r = s.repeat; rp.innerHTML = icon(s.repeat === 2 ? 'repeat1' : 'repeat', 18); }
    vol.set(s.muted ? 0 : s.volume); mute.innerHTML = icon(s.muted || !s.volume ? 'mute' : s.volume < .45 ? 'vol1' : 'vol', 19);
    fxb.classList.toggle('on', s.effects); dj.classList.toggle('on', s.dj); slp.classList.toggle('on', s.sleep !== null && s.sleep !== undefined);
    dev.title = s.external ? `Играет ${s.output}` : 'Куда играть'; e.tick();
  };
  let sec = -1;
  e.tick = () => {
    const d = S.state.dur || 1, p = pos(), k = clamp(p / d, 0, 1);
    e.style.setProperty('--p', k);
    if (seek.dragging) return;
    seek.set(k); const x = Math.floor(p); if (x !== sec) { sec = x; t0.textContent = time(p); seek.show(k); }
  };
  e.buffered = b => seek.style.setProperty('--b', b);
  e.fx = () => fx(fxb); e.sleep = () => sleep(slp);
  return e;
}

export async function devices(a) {
  if (S.state.external || S.account.service === 'spotify') {
    const r = await call('spotifyDevices').catch(e => toast(String(e), 3.5));
    if (!r) return;
    return menu(a, [`Сейчас: ${r.current || 'выберу сам'}`, ['refresh', 'Подобрать автоматически', () => run('spotifyDevice', { id: '' })], '-', ...r.devices.filter(d => !d.off).map(d => [d.kind === 'Smartphone' ? 'phone' : d.kind === 'Computer' ? 'pc' : 'speakers', d.name, () => run('spotifyDevice', { id: d.id, name: d.name }), { hint: d.active ? 'активно' : '' }])], { up: true });
  }
  if (S.platform === 'android') return toast('Звук идёт туда, куда его направил телефон. Сменить можно в шторке, в карточке плеера', 4);
  const r = await call('devices'), head = /наушник|headphone|headset|airpods|buds|wh-|wf-/i;
  menu(a, [`Звук идёт в: ${r.active || 'системное устройство'}`, [r.current ? 'speakers' : 'ok', 'Как в системе', () => set('OutputDeviceId', null)], '-', ...r.devices.map(d => [d === r.current ? 'ok' : head.test(d) ? 'headphones' : 'speakers', d, () => set('OutputDeviceId', d)])], { up: true });
}
export function sleep(a) {
  const s = S.state.sleep;
  menu(a, [s > 0 && `Остановлю через ${Math.ceil(s / 60)} мин`, s === -1 && 'Остановлю после этого трека', ...[15, 30, 45, 60, 90].map(m => ['clock', `Через ${m} мин`, () => run('sleep', { minutes: m })]), ['moon', 'Когда кончится этот трек', () => run('sleep', { minutes: -1 })], s != null && '-', s != null && ['x', 'Выключить таймер', () => run('sleep', { minutes: 0 })]], { up: true });
}

const PRESETS = [['Обычный', 1, 0], ['Slowed + reverb', .85, .45], ['Super slowed', .75, .6], ['Speed up', 1.15, 0], ['Nightcore', 1.25, .1]];
const EQ = { 'Ровно': [0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 'Бас': [6, 5, 4, 2, 0, 0, 0, 0, 0, 0], 'Рок': [4, 3, 1, 0, -1, 0, 1, 3, 4, 4], 'Электроника': [5, 4, 1, 0, -2, 1, 0, 2, 4, 5], 'Вокал': [-2, -2, -1, 1, 3, 4, 3, 1, 0, -1], 'Тихо ночью': [-3, -2, 0, 1, 2, 2, 1, 0, -1, -2] };
const HZ = ['31', '62', '125', '250', '500', '1к', '2к', '4к', '8к', '16к'];
export function fx(a) {
  const st = S.settings, el = h('div.pop.fx.sheet');
  const draw = () => {
    const ext = S.state.external, room = S.state.room, near = PRESETS.find(p => Math.abs(p[1] - st.FxSpeed) < .005 && Math.abs(p[2] - st.FxReverb) < .02);
    const sp = h('span.num'), rv = h('span.num'), txt = () => { sp.textContent = st.FxSpeed.toFixed(2).replace('.', ',') + '×'; rv.textContent = Math.round(st.FxReverb * 100) + '%'; };
    const later = debounce((k, v) => set(k, v), 30);
    const speed = range({ value: (st.FxSpeed - .6) / .9, label: 'Скорость', reset: 4 / 9, onmove: v => { st.FxSpeed = Math.round((.6 + v * .9) * 100) / 100; txt(); later('FxSpeed', st.FxSpeed); } });
    const verb = range({ value: st.FxReverb, label: 'Эхо', reset: 0, onmove: v => { st.FxReverb = v; txt(); later('FxReverb', v); } });
    txt();
    const gains = [...st.EqGains], eqz = h('div.eqz', { class: st.EqEnabled ? '' : 'off' }, gains.map((g, i) => { const v = h('div.vr', h('i')); const put = x => { gains[i] = Math.round(x * 2) / 2; v.style.setProperty('--v', (gains[i] + 12) / 24); }; put(g); const at = e => { const r = v.getBoundingClientRect(); put(clamp(1 - (e.clientY - r.top) / r.height, 0, 1) * 24 - 12); save(); }; v.onpointerdown = e => { v.setPointerCapture(e.pointerId); at(e); v.onpointermove = at; }; v.onpointerup = () => v.onpointermove = null; v.ondblclick = () => { put(0); save(); }; return h('label', v, HZ[i]); }));
    const save = debounce(async () => { if (!st.EqEnabled) { await set('EqEnabled', true); eqz.classList.remove('off'); $('.eqt', el)?.setAttribute('aria-checked', 'true'); } set('EqGains', [...gains]); }, 60);
    const sw = toggle(st.EqEnabled, v => { set('EqEnabled', v); eqz.classList.toggle('off', !v); }, 'Эквалайзер'); sw.classList.add('eqt');
    $fill(el, h('h3', 'Эффекты'), ext ? h('p.dim', { style: 'margin-top:6px' }, 'Spotify играет сам, на его звук эффекты не действуют.') : '', h('div', { style: 'margin:12px 0 10px' }, pills(PRESETS.map((p, i) => [p[0], i]), PRESETS.indexOf(near), async i => { await set('FxSpeed', PRESETS[i][1]); await set('FxReverb', PRESETS[i][2]); draw(); })),
      h('div.set', { style: 'padding:6px 0' }, h('div', 'Скорость', h('span.dim', room ? ' (в комнате у всех 1×)' : '')), sp), speed, h('div.set', { style: 'padding:6px 0' }, h('div', 'Эхо'), rv), verb,
      h('div.set', h('div', '8D-звук', h('p', 'Музыка кружит вокруг головы, лучше в наушниках')), toggle(st.FxSpin, v => set('FxSpin', v), '8D-звук')),
      h('div.set', { style: 'padding-bottom:0' }, h('div', h('h3', 'Эквалайзер')), sw), eqz, h('div', { style: 'margin-top:14px' }, pills(Object.keys(EQ).map(k => [k, k]), Object.keys(EQ).find(k => EQ[k].every((x, i) => x === st.EqGains[i])), async k => { await set('EqEnabled', true); await set('EqGains', EQ[k]); draw(); })));
  };
  draw(); pop(a, el, { up: true });
}
export { btn, closePop };
