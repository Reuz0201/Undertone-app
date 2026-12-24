import { icon } from './icons.js';
import { localCover } from './api.js';
export { icon };
export const $ = (s, r = document) => r.querySelector(s);
export const $$ = (s, r = document) => [...r.querySelectorAll(s)];
/** h('div.box#id', {onclick, 'aria-label'}, дети…) — строка в детях становится текстом, html: — разметкой. */
export function h(sel, p, ...kids) {
  const [, tag, rest] = sel.match(/^([a-z0-9]*)(.*)$/i);
  const e = document.createElement(tag || 'div');
  for (const m of rest.matchAll(/([.#])([^.#]+)/g)) m[1] === '.' ? e.classList.add(m[2]) : e.id = m[2];
  if (p !== undefined && p !== null && (typeof p !== 'object' || p instanceof Node || Array.isArray(p))) { kids.unshift(p); p = null; }
  for (const [k, v] of Object.entries(p || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === 'html') e.innerHTML = v;
    else if (k === 'class') e.className += (e.className ? ' ' : '') + v;
    else if (k === 'style') e.style.cssText = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k in e && typeof v !== 'string' && k !== 'role') e[k] = v;
    else e.setAttribute(k, v === true ? '' : v);
  }
  $add(e, ...kids);
  return e;
}
const flat = k => k.flat(9).filter(x => x !== null && x !== undefined && x !== false && x !== '');
/** Как replaceChildren и append, но понимают вложенные списки и пропускают пустое. */
export const $fill = (e, ...k) => e.replaceChildren(...flat(k));
export const $add = (e, ...k) => e.append(...flat(k));
export const ic = (name, title, onclick, cls = '', size = 20) => h('button.ic', { class: cls, title, 'aria-label': title, onclick, html: icon(name, size) });
export const btn = (text, onclick, { i, cls = '' } = {}) => h('button.btn', { class: cls, onclick, html: i ? icon(i, 18) : '' }, h('span', text));

export function coverUrl(uri, size) {
  if (!uri) return null;
  if (uri.startsWith('local-cover:')) return localCover(uri.slice(12));
  const SP = 'https://i.scdn.co/image/ab67616d';
  if (uri.startsWith(SP)) {
    const r = uri.slice(SP.length);
    return /^(00004851|00001e02|0000b273)/.test(r) ? SP + (size <= 64 ? '00004851' : size <= 300 ? '00001e02' : '0000b273') + r.slice(8) : uri;
  }
  if (uri.startsWith('http')) return uri.replace('%%', size <= 67 ? 't67x67' : size <= 100 ? 'large' : size <= 300 ? 't300x300' : 't500x500');
  return 'https://' + uri.replace('%%', `${size}x${size}`);
}
const dpr = Math.min(2, window.devicePixelRatio || 1);
const STEP = [50, 100, 200, 300, 400, 600, 800];
/** Обложка; картинка проявляется, когда догрузилась, и берётся не больше нужного размера. */
export function art(uri, size, { round, glyph = 'album', lazy = true, cls = '' } = {}) {
  const e = h('div.art', { class: cls + (round ? ' round' : ''), html: icon(glyph, Math.max(16, Math.min(56, size * .34))) });
  setArt(e, uri, size, lazy);
  return e;
}
export function setArt(e, uri, size, lazy = false) {
  if (e._uri === uri) return;
  e._uri = uri;
  const old = $('img:last-of-type', e);
  const url = coverUrl(uri, STEP.find(s => s >= size * dpr) || 800);
  if (!url) { old?.remove(); return; }
  const img = new Image();
  img.alt = ''; img.draggable = false; img.decoding = 'async'; if (lazy) img.loading = 'lazy';
  img.onload = () => { img.classList.add('in'); setTimeout(() => old?.remove(), 260); };
  img.onerror = () => { img.remove(); old?.remove(); };
  img.src = url;
  if (img.complete && img.naturalWidth) img.classList.add('in');
  e.insertBefore(img, old ? old.nextSibling : e.firstChild.nextSibling);
}

export const time = s => { s = Math.max(0, Math.floor(s || 0)); const m = Math.floor(s / 60), p = x => String(x).padStart(2, '0'); return m >= 60 ? `${Math.floor(m / 60)}:${p(m % 60)}:${p(s % 60)}` : `${m}:${p(s % 60)}`; };
export const plural = (n, a, b, c) => { const x = n % 100; return x > 10 && x < 15 ? c : x % 10 === 1 ? a : x % 10 > 1 && x % 10 < 5 ? b : c; };
export const fullTitle = t => t.Version ? `${t.Title} (${t.Version})` : t.Title;
export const artists = t => t.Artists?.length ? t.Artists.join(', ') : 'Неизвестный исполнитель';
export const bytes = b => b >= 1 << 30 ? (b / (1 << 30)).toFixed(1).replace('.', ',') + ' ГБ' : Math.round(b / 1048576) + ' МБ';
export const debounce = (f, ms) => { let t; return (...a) => { clearTimeout(t); t = setTimeout(() => f(...a), ms); }; };
export const clamp = (x, a, b) => Math.min(b, Math.max(a, x));
export const phone = () => matchMedia('(max-width: 760px)').matches;

// ── ползунок ──
export function range({ value = 0, onmove, onset, label, reset, step = .05 }) {
  const e = h('div.rng', { role: 'slider', tabindex: 0, 'aria-label': label, 'aria-valuemin': 0, 'aria-valuemax': 100 }, h('u'), h('i'), h('div.at', h('s')));
  let drag = false;
  const at = ev => { const r = e.getBoundingClientRect(); return clamp((ev.clientX - r.left) / r.width, 0, 1); };
  e.set = (v, force) => { if (drag && !force) return; e.v = v; e.style.setProperty('--v', v); };
  e.show = v => e.setAttribute('aria-valuenow', Math.round(v * 100));
  e.onpointerdown = ev => { if (ev.button) return; drag = true; e.classList.add('drag'); e.setPointerCapture(ev.pointerId); const v = at(ev); e.set(v, true); onmove?.(v); };
  e.onpointermove = ev => { if (!drag) return; const v = at(ev); e.set(v, true); onmove?.(v); };
  e.onpointerup = e.onpointercancel = () => { if (!drag) return; drag = false; e.classList.remove('drag'); onset?.(e.v); };
  e.onkeydown = ev => {
    const d = { ArrowLeft: -step, ArrowDown: -step, ArrowRight: step, ArrowUp: step }[ev.key];
    if (d && !ev.ctrlKey) { ev.preventDefault(); ev.stopPropagation(); e.set(clamp(e.v + d, 0, 1)); onmove?.(e.v); onset?.(e.v); }
  };
  if (reset !== undefined) e.ondblclick = () => { e.set(reset, true); onmove?.(reset); onset?.(reset); };
  Object.defineProperty(e, 'dragging', { get: () => drag });
  e.set(value);
  return e;
}
export const toggle = (value, onset, label) => {
  const b = h('button.sw', { role: 'switch', 'aria-checked': String(!!value), 'aria-label': label });
  b.onclick = () => { const v = b.getAttribute('aria-checked') !== 'true'; b.setAttribute('aria-checked', String(v)); onset(v); };
  return b;
};
export function pills(options, value, onset) {
  const e = h('div.pills');
  const draw = v => $fill(e, ...options.map(([t, x]) => h('button.pill', { class: x === v ? 'on' : '', 'aria-pressed': String(x === v), onclick: () => { draw(x); onset(x); } }, t)));
  draw(value);
  return e;
}

// ── меню, окна, строка-сообщение ──
let open = null;
export function closePop() { open?.off(); }
/** Всплывающее окно у кнопки; второй клик по той же кнопке закрывает. */
export function pop(anchor, el, { onclose, up } = {}) {
  const again = open?.anchor === anchor && !(anchor instanceof Event);
  closePop();
  if (again) return null;
  $add(document.body, el);
  const off = () => { if (open?.el !== el) return; open = null; el.remove(); document.removeEventListener('pointerdown', out, true); onclose?.(); };
  const out = e => { if (!el.contains(e.target) && !(anchor instanceof Element && anchor.contains(e.target))) off(); };
  open = { el, off, anchor };
  setTimeout(() => document.addEventListener('pointerdown', out, true));
  const r = anchor instanceof Event ? { left: anchor.clientX, right: anchor.clientX, top: anchor.clientY, bottom: anchor.clientY, width: 0 } : anchor.getBoundingClientRect();
  const w = el.offsetWidth, ht = el.offsetHeight;
  const x = clamp(anchor instanceof Event ? r.left : r.left + r.width / 2 - w / 2, 8, innerWidth - w - 8);
  const above = up || r.bottom + ht + 12 > innerHeight;
  el.style.left = x + 'px';
  el.style.top = clamp(above ? r.top - ht - 8 : r.bottom + 8, 8, Math.max(8, innerHeight - ht - 8)) + 'px';
  el.style.setProperty('--ox', r.left + r.width / 2 - x + 'px');
  return el;
}
/** [[иконка, текст, действие, {bad, hint}] | '-' | 'подпись'] */
export function menu(anchor, items, opt) {
  const el = h('div.pop.menu', { role: 'menu' }, items.filter(Boolean).map(i => i === '-' ? h('hr') : typeof i === 'string' ? h('p', i) :
    h('button', { role: 'menuitem', class: i[3]?.bad ? 'bad' : '', html: icon(i[0], 18), onclick: () => { closePop(); i[2](); } }, h('span.cut', i[1]), i[3]?.hint && h('small', i[3].hint))));
  const r = pop(anchor, el, opt);
  if (r) { const b = $('button', el); b?.focus({ preventScroll: true }); el.onkeydown = e => { const d = { ArrowDown: 1, ArrowUp: -1 }[e.key]; if (!d) return; e.preventDefault(); const all = $$('button', el); all[(all.indexOf(document.activeElement) + d + all.length) % all.length].focus(); }; }
  return r;
}
let toastTimer;
export function toast(text, secs = 2.6) {
  const t = $('#toast');
  t.textContent = text; t.classList.add('in');
  clearTimeout(toastTimer); toastTimer = setTimeout(() => t.classList.remove('in'), secs * 1000);
}
export function shade(el, { onclose, low } = {}) {
  const s = h('div#shade', { class: low ? 'low' : '' }, el);
  s.close = () => { if (!s.isConnected) return; s.remove(); onclose?.(); };
  s.onpointerdown = e => { if (e.target === s) s.close(); };
  $('#shade')?.close();
  $add(document.body, s);
  return s;
}
/** Вопрос. input: подпись поля. → строка, true или null. */
export function ask({ title, text, input, value = '', ok = 'Готово', bad }) {
  return new Promise(done => {
    let result = null;
    const f = input && h('input', { value, placeholder: input, maxlength: 120, onkeydown: e => e.key === 'Enter' && yes() });
    const yes = () => { result = f ? f.value.trim() : true; if (result) s.close(); };
    const s = shade(h('div.dlg', { role: 'dialog', 'aria-modal': 'true' }, h('h3', title), text && h('p', text), f && h('div.field', f),
      h('div.foot', btn('Отмена', () => s.close()), btn(ok, yes, { cls: bad ? 'bad' : 'main' }))), { onclose: () => done(result), low: true });
    (f || $('.foot button:last-child', s)).focus(); f?.select();
  });
}

// ── длинный список: в странице живут только видимые строки ──
export function virtual({ row, height, scroller, top = 0 }) {
  const box = h('div.vl');
  let items = [], first = -1, last = -1, live = new Map(), hgt = height();
  const draw = force => {
    const off = box.offsetTop - (scroller === box.parentElement ? 0 : 0);
    const y = scroller.scrollTop - off, a = clamp(Math.floor(y / hgt) - 6, 0, items.length), b = clamp(Math.ceil((y + scroller.clientHeight) / hgt) + 6, a, items.length);
    if (!force && a === first && b === last) return;
    first = a; last = b;
    for (const [i, e] of live) if (force || i < a || i >= b) { e.remove(); live.delete(i); }
    const add = [];
    for (let i = a; i < b; i++) if (!live.has(i)) { const e = row(items[i], i); e.style.transform = `translateY(${i * hgt}px)`; live.set(i, e); add.push(e); }
    $add(box, ...add);
    box.after?.length;
    if (y + scroller.clientHeight > items.length * hgt - 900) box.onend?.();
  };
  scroller.addEventListener('scroll', () => draw(), { passive: true });
  const ro = new ResizeObserver(() => { const n = height(); if (n !== hgt) { hgt = n; box.set(items); } else draw(); });
  ro.observe(scroller);
  box.set = v => { items = v; box.style.height = v.length * hgt + 'px'; first = -1; draw(true); };
  box.each = f => live.forEach((e, i) => f(e, items[i], i));
  box.redraw = () => draw(true);
  box.to = i => { scroller.scrollTop = box.offsetTop + i * hgt - scroller.clientHeight / 3; };
  return box;
}
