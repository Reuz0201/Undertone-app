// Пульт DJ: две деки с настоящими волнами треков, план сведения и настройки.
import { $fill, $add, h, icon, ic, btn, art, setArt, pills, toggle, $, clamp, fullTitle, artists, toast } from './dom.js';
import { call, run, shell, native } from './api.js';
import { S, set, pos } from './store.js';
import { drawWave } from './now.js';

let panel = null;
export const djOpen = () => !!panel;
export function toggleDj(host) {
  if (panel) { panel.remove(); panel = null; return; }
  const st = S.settings, status = h('p.cut'), now = btn('Свести сейчас', () => run('djNow'), { i: 'dj', cls: 'main' });
  const deck = () => { const a = art(null, 44, { lazy: false }), t = h('b.cut'), s = h('small.cut'), cv = h('canvas'); return { el: h('div.deck', a, h('div.cut', t, s), cv), a, t, s, cv }; };
  const A = deck(), B = deck(); let d = null, raf, loading = false, autoPending = false, stemBusy = false;
  const opt = (label, key, o) => h('div', h('label', label), pills(o, st[key], v => set(key, v)));
  const sw = (label, key, note) => h('div.set', h('div', label, h('p', note)), toggle(st[key], v => set(key, v), label));
  const modeSwitch=toggle(st.DjMode,v=>set('DjMode',v),'DJ-режим');
  const manual = h('fieldset.dj-s.dj-manual', { 'aria-label':'Ручные параметры DJ' },
    opt('Стиль перехода', 'DjStyle', [['Сам решит', 'auto'], ['Смена баса', 'blend'], ['Фильтр', 'filter'], ['Эхо', 'echo'], ['Резко', 'cut']]),
    opt('Длина, тактов', 'DjBars', [['4', 4], ['8', 8], ['16', 16], ['32', 32]]),
    opt('Энергия сета', 'DjEnergy', [['Ровно', 'flat'], ['Разгон', 'up'], ['Остываем', 'down']]),
    opt('Смотреть вперёд, треков', 'DjLookAhead', [['3', 3], ['5', 5], ['8', 8], ['12', 12]]),
    sw('Подгонять темп', 'DjMatchTempo', 'Чтобы биты совпали'), sw('Держать высоту тона', 'DjKeyLock', 'Голос не «поедет» от скорости'), sw('Умный порядок', 'DjSmartOrder', 'Ставит следующим того, кто лучше ляжет'));
  const autoBadge=h('span.dj-auto-badge'), autoNote=h('p.dj-auto-note'), reason=h('p.dj-auto-reason');
  const metric=(label)=>{const value=h('strong','—');return {value,el:h('div.dj-auto-metric',h('small',label),value)};};
  const style=metric('Переход'),bars=metric('Длительность'),energy=metric('Энергия'),source=metric('Источник');
  const metrics=h('div.dj-auto-metrics',style.el,bars.el,energy.el,source.el);
  const stemStatus=h('p.dj-stem-status');
  const bindStems=btn('Выбрать 2 дорожки',async()=>{
    if(stemBusy||!d?.stems?.eligible)return;
    stemBusy=true;syncAuto();
    try{
      const result=await shell('dj_stems_choose');
      if(result?.ok)toast('Раздельные дорожки подключены');else if(!result?.canceled)toast(String(result?.message||'Не удалось подключить дорожки'));
      await load();
    }finally{stemBusy=false;syncAuto();}
  },{cls:'sm'});
  const clearStems=btn('Отключить дорожки',async()=>{if(stemBusy)return;stemBusy=true;syncAuto();try{const result=await shell('dj_stems_clear');if(!result?.ok)toast('Не удалось отключить дорожки');await load();}finally{stemBusy=false;syncAuto();}},{cls:'sm'});
  const stems=h('details.dj-stems',h('summary','Раздельные дорожки — необязательно'),h('p','Если у тебя уже есть инструментал и вокал текущего трека, подключи их вручную. Undertone не извлекает вокал из обычной записи и не ищет файлы автоматически.'),stemStatus,h('div.acts',bindStems,clearStems));
  const autoSwitch=toggle(!!st.DjAuto,async value=>{
    if(autoPending)return;const previous=!!S.settings.DjAuto;
    autoPending=true;S.settings.DjAuto=value;syncAuto();
    try{await call('set',{key:'DjAuto',value});}
    catch(e){S.settings.DjAuto=previous;toast(String(e?.message||e));}
    finally{autoPending=false;syncAuto();load();}
  },'DJ Auto — автоматический выбор параметров');
  const autoCard=h('section.dj-auto', { 'aria-label':'Автоматический DJ' },
    h('div.dj-auto-head',h('div.dj-auto-mark','✦'),h('div.grow',h('b','DJ Auto'),h('p','Темп, стиль, длительность и энергия перехода — без ручных настроек.')),autoBadge,autoSwitch),
    autoNote,metrics,reason,stems);
  panel = h('div#dj.dj', { role:'region','aria-label':'DJ' }, h('div.dj-h',h('h3','DJ'),modeSwitch,status,now,ic('x','Закрыть',()=>toggleDj())), autoCard,A.el,B.el,manual);
  const owner=panel;
  function text(el,value){if(el.textContent!==value)el.textContent=value;}
  function syncAuto(){
    if(panel!==owner)return;
    const enabled=!!S.settings.DjAuto, playing=!!S.settings.DjMode;
    autoSwitch.setAttribute('aria-checked',String(enabled));autoSwitch.disabled=autoPending;
    modeSwitch.setAttribute('aria-checked',String(playing));
    manual.hidden=enabled;manual.disabled=enabled;autoCard.classList.toggle('on',enabled);
    metrics.hidden=!enabled;reason.hidden=!enabled;
    text(autoBadge,enabled?(playing?'АВТО · ВКЛ':'АВТО · ОЖИДАЕТ'):'РУЧНОЙ');
    text(autoNote,enabled?(playing?'Ручные параметры сохранены и не применяются, пока работает Auto.':'Auto готов: включи общий DJ-режим, чтобы он управлял переходами. Ручные параметры сохранены.'):'Включи Auto, чтобы Undertone сам выбирал параметры. Выключи — вернутся твои ручные настройки.');
    const stem=d?.stems, decision=d?.auto===true?d.decision:null, plan=d?.auto===true?d.plan:null;
    const energyName={up:'Разгон',down:'Остываем',flat:'Ровно',unknown:'Не определена'}[decision?.energy]||'—';
    const target=typeof decision?.targetEnergy==='number'&&Number.isFinite(decision.targetEnergy)&&decision.targetEnergy>=0&&decision.targetEnergy<=1 ? ' · '+Math.round(decision.targetEnergy*100)+'%' : '';
    text(style.value,plan?.title?String(plan.title):'Ожидает анализа');
    text(bars.value,plan?(plan.matched&&Number.isFinite(plan.bars)&&plan.bars>0 ? plan.bars+' тактов' : Number.isFinite(plan.length)?plan.length.toFixed(1).replace('.',',')+' с':'—'):(Number.isFinite(decision?.requestedBars)?'Цель: '+decision.requestedBars+' тактов':'—'));
    text(energy.value,energyName+target);
    text(source.value,decision?.source==='stems'?'Раздельные дорожки':'Обычный микс');
    text(reason,decision?.reason?String(decision.reason)+(decision.queuePreserved?' · Порядок очереди сохранён.':''):'План появится после анализа пары треков. Без отдельных дорожек Auto работает с полным стереомиксом — это не выделение вокала.');
    stems.hidden=!enabled||!native||S.platform==='android'||typeof stem!=='object'||!stem?.eligible;
    text(stemStatus,stem?.pending?'Проверяю дорожки…':stem?.error?String(stem.error):stem?.linked?'Две отдельные дорожки подключены для текущего трека.':'Раздельные дорожки не подключены. Используется обычный микс.');
    bindStems.disabled=stemBusy||!!stem?.pending;clearStems.hidden=!stem?.linked&&!stem?.pending;clearStems.disabled=stemBusy;
  }
  const info = x => { const a = x?.a; if (!x) return 'Очередь пуста'; if (!a) return 'слушаю трек…'; return [a.beat ? `${a.bpm.toFixed(1).replace('.0', '').replace('.', ',')} BPM` : 'без бита', a.key && `${a.key} (${a.camelot})`, `${a.lufs.toFixed(0)} LUFS`].filter(Boolean).join(', '); };
  const fill = (D, x) => { setArt(D.a, x?.track.CoverUri, 44); D.t.textContent = x ? fullTitle(x.track) : 'Дальше пусто'; D.t.title = x ? artists(x.track) : ''; D.s.textContent = info(x); };
  const load = async () => { if(loading||panel!==owner)return;loading=true;try{const next=await call('dj');if(panel!==owner)return;d=next;}catch{}finally{loading=false;}if(panel!==owner||!d)return;status.textContent=d.status;now.disabled=d.now||d.progress>=0||S.state.external;now.lastChild.textContent=d.now?'Готовлю…':'Свести сейчас';fill(A,d.cur);fill(B,d.next);syncAuto(); };
  // видно сорок секунд вокруг «сейчас»; нижняя дека стоит там, где войдёт в верхнюю
  const SPAN = 44, LEAD = 11;
  const paint = () => {
    if(panel!==owner||!owner.isConnected)return;raf=requestAnimationFrame(paint);if(!d||document.hidden)return;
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
  $add(host, panel);syncAuto();load();paint();
  const every = setInterval(() => { if (panel!==owner||!owner.isConnected) { clearInterval(every); cancelAnimationFrame(raf); return; } load(); }, 700);
}
export { icon, $, clamp };
