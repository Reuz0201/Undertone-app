// Связь с ядром: в приложении — Tauri, в браузере разработчика — обычный HTTP.
const T = window.__TAURI__;
export const native = !!T;
const subs = {};
export const on = (name, f) => (subs[name] ||= []).push(f);
const fire = (name, data) => (subs[name] || []).forEach(f => f(data));

export async function call(method, args = {}) {
  if (T) return T.core.invoke('call', { method, args });
  const r = await (await fetch('call/' + method, { method: 'POST', body: JSON.stringify(args) })).json();
  if ('error' in r) throw r.error;
  return r.ok;
}
/** Команда, ответ которой не нужен; ошибка — всплывающей строкой. */
export const run = (m, a) => call(m, a).catch(e => fire('toast', { text: String(e?.message || e), secs: 3.5 }));
/** Действия окна: свернуть, развернуть, мини-плеер, папка… Вне приложения — ничего. */
export const shell = (what, arg = null) => T ? T.core.invoke('shell', { what, arg }).catch(() => null) : Promise.resolve(null);

export async function viz(mode, n) {
  if (T) return new Uint8Array(await T.core.invoke('viz', { mode, n }));
  return new Uint8Array(await (await fetch(`viz?mode=${mode}&n=${n}`)).arrayBuffer());
}
export async function listen() {
  if (T) return T.event.listen('ut', e => fire(e.payload.event, e.payload.data));
  const es = new EventSource('events');
  es.onmessage = m => { const { event, data } = JSON.parse(m.data); fire(event, data); };
  await new Promise(r => { es.onopen = r; setTimeout(r, 500); });
}
export const localCover = id => T ? T.core.convertFileSrc(id, 'cover') : 'local-cover/' + id;
