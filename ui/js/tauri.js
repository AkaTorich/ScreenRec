// Bridge to Tauri. In a plain browser (layout preview) the calls do nothing.
const T = window.__TAURI__;

export const inTauri = !!T;
export const appWindow = T ? T.window.getCurrentWindow() : null;

export function invoke(cmd, args) {
  return T ? T.core.invoke(cmd, args) : Promise.resolve(null);
}

export function listen(name, cb) {
  return T ? T.event.listen(name, cb) : Promise.resolve(() => {});
}

export async function pickFolder() {
  if (!T) return null;
  const r = await T.dialog.open({ directory: true, multiple: false, title: 'Save recordings to' });
  return Array.isArray(r) ? r[0] || null : r;
}
