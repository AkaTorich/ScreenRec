// ScreenRec window: settings, live screen, recording states (idle → counting → recording ⇄ paused →
// finishing → idle), readouts and sound meters from rec-stats, the recordings list, hotkeys F9/F10.
import { appWindow, inTauri, invoke, listen, pickFolder } from './tauri.js';
import { initGuard } from './guard.js';
import { initShape } from './shape.js';
import { makeSelect } from './select.js';
import { size, sizeParts, clock, length, kbps, date } from './format.js';

const $ = (id) => document.getElementById(id);
const KEY = 'screenrec.settings';

initGuard();
const shape = initShape();

// ── settings ──
const settings = {
  monitor: 0,
  fps: 30,
  quality: 'medium',
  height: 0,
  format: 'mp4',
  systemAudio: true,
  mic: false,
  sysDevice: '',
  micDevice: '',
  cursor: true,
  delay: 3,
  hide: false,
  outDir: '',
};
try { Object.assign(settings, JSON.parse(localStorage.getItem(KEY) || '{}')); } catch { /* defaults */ }
const save = () => localStorage.setItem(KEY, JSON.stringify(settings));

const onOff = (on, off = 'OFF') => [{ value: true, label: on }, { value: false, label: off }];
const selects = {};
function bind(id, key, items, after) {
  selects[key] = makeSelect($(id), items, settings[key], (v) => {
    settings[key] = v;
    save();
    if (after) after(v);
    paintIdle();
  });
}
bind('selFps', 'fps', [60, 30, 24, 15].map((v) => ({ value: v, label: `${v} FPS` })));
bind('selQuality', 'quality', [
  { value: 'high', label: 'HIGH' },
  { value: 'medium', label: 'MEDIUM' },
  { value: 'low', label: 'LOW · SMALL FILES' , short: 'LOW' },
]);
bind('selHeight', 'height', [
  { value: 0, label: 'ORIGINAL' },
  { value: 1440, label: '1440P' },
  { value: 1080, label: '1080P' },
  { value: 720, label: '720P' },
  { value: 480, label: '480P' },
]);
bind('selFormat', 'format', [
  { value: 'mp4', label: 'MP4 · H.264 + AAC', short: 'MP4' },
  { value: 'mkv', label: 'MKV · SURVIVES A CRASH', short: 'MKV' },
]);

// ── sound devices: one list per source — OFF, the default, Windows devices, ASIO channels ──
// ids: '' default, 'o:<name>' output loopback, 'w:<name>' Windows input, 'a:<l>:<r>:<driver>' ASIO inputs
let devs = { outputs: [], inputs: [], asio: [] };
const up = (t) => String(t).toUpperCase();
function asioItems() {
  const out = [];
  for (const card of devs.asio || []) {
    const n = card.inputs.length;
    const head = `ASIO · ${up(card.name)}`;
    for (let i = 0; i + 1 < n; i += 2) {
      out.push({ value: `a:${i}:${i + 1}:${card.name}`, label: `${head} · ${up(card.inputs[i])} + ${up(card.inputs[i + 1])}`, short: `ASIO · ${up(card.inputs[i])} + ${up(card.inputs[i + 1])}` });
    }
    for (let i = 0; i < n; i++) {
      out.push({ value: `a:${i}:${i}:${card.name}`, label: `${head} · ${up(card.inputs[i])}`, short: `ASIO · ${up(card.inputs[i])}` });
    }
  }
  return out;
}
function deviceSelect(id, onKey, devKey, items) {
  const cur = settings[onKey] ? settings[devKey] : 'off';
  // a device that is gone falls back to the default
  if (cur !== 'off' && !items.some((it) => it.value === cur)) {
    settings[devKey] = '';
  }
  $(id).replaceChildren();
  selects[devKey] = makeSelect($(id), [{ value: 'off', label: 'OFF' }, ...items], settings[onKey] ? settings[devKey] : 'off', (v) => {
    settings[onKey] = v !== 'off';
    if (v !== 'off') settings[devKey] = v;
    save();
    paintMeters();
    paintIdle();
  });
}
function buildSoundSelects() {
  deviceSelect('selSys', 'systemAudio', 'sysDevice', [
    { value: '', label: `DEFAULT OUTPUT · ${up(devs.output || 'NONE')}`, short: 'DEFAULT OUTPUT' },
    ...devs.outputs.map((n) => ({ value: `o:${n}`, label: `OUTPUT · ${up(n)}`, short: up(n) })),
    ...asioItems(),
  ]);
  deviceSelect('selMic', 'mic', 'micDevice', [
    { value: '', label: `DEFAULT INPUT · ${up(devs.input || 'NONE')}`, short: 'DEFAULT INPUT' },
    ...devs.inputs.map((n) => ({ value: `w:${n}`, label: `INPUT · ${up(n)}`, short: up(n) })),
    ...asioItems(),
  ]);
  paintMeters();
}
function deviceName(id, isSys) {
  if (!id) return isSys ? devs.output || 'NO OUTPUT DEVICE' : devs.input || 'NO MICROPHONE';
  if (id.startsWith('a:')) {
    const [, l, r, ...rest] = id.split(':');
    const card = (devs.asio || []).find((c) => c.name === rest.join(':'));
    const ch = (i) => (card && card.inputs[+i]) || `IN ${+i + 1}`;
    return `ASIO ${rest.join(':')} · ${l === r ? ch(l) : `${ch(l)} + ${ch(r)}`}`;
  }
  return id.slice(2);
}
bind('selCursor', 'cursor', onOff('SHOW', 'HIDE'));
bind('selDelay', 'delay', [{ value: 0, label: 'OFF' }, { value: 3, label: '3 SECONDS' }, { value: 5, label: '5 SECONDS' }]);
bind('selHide', 'hide', [{ value: false, label: 'STAYS OPEN' }, { value: true, label: 'MINIMIZE ON REC' }]);

let defaultDir = '';
function paintOut() {
  const el = $('outPath');
  el.textContent = settings.outDir || defaultDir || 'VIDEOS\\SCREENREC';
  el.title = el.textContent;
}
$('btnOutChoose').addEventListener('click', async () => {
  const d = await pickFolder();
  if (d) {
    settings.outDir = d;
    save();
    paintOut();
    loadRecordings();
  }
});
$('btnOutDefault').addEventListener('click', () => {
  settings.outDir = '';
  save();
  paintOut();
  loadRecordings();
});

// ── monitors and live picture ──
let monitors = [];
let monitorSelect = null;
function monitorLabel(m) {
  return `${m.index + 1} · ${m.w}×${m.h}${m.primary ? ' · PRIMARY' : ''}`;
}
async function loadMonitors() {
  monitors = (await invoke('list_monitors')) || [];
  if (!inTauri) monitors = [{ index: 0, name: 'DISPLAY1', x: 0, y: 0, w: 2560, h: 1440, primary: true }];
  if (!monitors.some((m) => m.index === settings.monitor)) settings.monitor = 0;
  const items = monitors.map((m) => ({ value: m.index, label: monitorLabel(m) }));
  if (!items.length) items.push({ value: 0, label: 'NO SCREEN' });
  $('selMonitor').replaceChildren();
  monitorSelect = makeSelect($('selMonitor'), items, settings.monitor, (v) => {
    settings.monitor = v;
    save();
    $('view').classList.remove('live');
    preview();
    paintIdle();
  });
}
const monitor = () => monitors.find((m) => m.index === settings.monitor) || monitors[0];

function preview() {
  const on = document.visibilityState === 'visible';
  invoke('set_preview', { monitor: on ? settings.monitor : null }).catch(() => {});
}
document.addEventListener('visibilitychange', preview);
listen('preview', (e) => {
  if (e.payload.monitor !== settings.monitor) return;
  $('shot').src = e.payload.url;
  $('view').classList.add('live');
});

// output size as the recorder computes it (capture.rs out_size)
function outSize(m) {
  let w = m.w, h = m.h;
  if (settings.height && h > settings.height) { w = (w * settings.height) / h; h = settings.height; }
  const k = Math.min(3840 / Math.max(w, h), 2160 / Math.min(w, h), 1);
  const even = (v) => Math.max(2, Math.floor(Math.round(v * k) / 2) * 2);
  return [even(w), even(h)];
}
function bitrate(w, h) {
  const bpp = { high: 0.11, medium: 0.06, low: 0.035 }[settings.quality] || 0.06;
  const f = settings.fps;
  const frames = Math.min(f, 30) + Math.max(f - 30, 0) * 0.5;
  return Math.min(Math.max(w * h * bpp * frames, 300000), 60000000);
}

// ── state ──
let state = 'idle'; // idle | counting | recording | finishing
let paused = false;
let started = null; // answer of start_recording
let minimizedByUs = false;
let selectedRec = null;
let recordings = [];
let lastStats = null;

function setState(s) {
  state = s;
  const b = document.body.classList;
  b.toggle('idle', s === 'idle');
  b.toggle('counting', s === 'counting');
  b.toggle('recording', s === 'recording' || s === 'finishing');
  b.toggle('paused', paused && s === 'recording');
  $('btnRec').disabled = s === 'finishing';
  $('btnPause').disabled = s !== 'recording';
  $('btnStop').disabled = !(s === 'recording' || s === 'counting');
  $('pauseLabel').textContent = paused ? 'RESUME' : 'PAUSE';
  $('btnRec').title = s === 'idle' ? 'Start recording (F9)' : 'Recording…';
}

function flash(el, text) {
  el.dataset.text = text;
  el.textContent = text;
}

function note(text, kind = '') {
  const n = document.createElement('div');
  n.className = 'note ' + kind;
  n.textContent = text;
  $('notes').appendChild(n);
  while ($('notes').children.length > 4) $('notes').firstChild.remove();
}
const clearNotes = () => $('notes').replaceChildren();

// readouts and status bar when not recording
function paintIdle() {
  const m = monitor();
  if (!m) return;
  const [w, h] = outSize(m);
  $('monName').textContent = `${m.index + 1}`;
  $('view').style.setProperty('--ar', `${m.w} / ${m.h}`);
  $('geom').innerHTML = `<b>${m.w}×${m.h}</b> → <em>${w}×${h}</em> · <i>${settings.fps} FPS</i>`;
  if (state !== 'idle') return;
  flash($('rTime'), '00:00:00');
  $('rTimeSub').textContent = settings.delay ? `COUNTDOWN ${settings.delay} S` : 'READY';
  const per = (bitrate(w, h) + ((settings.systemAudio || settings.mic) ? 160000 : 0)) / 8 * 60;
  const [n, u] = sizeParts(per);
  flash($('rSize'), n);
  $('rSizeUnit').textContent = u;
  $('rSizeSub').innerHTML = `PER MINUTE · <b>${kbps(bitrate(w, h))}</b>`;
  flash($('rFps'), String(settings.fps));
  $('rFpsSub').textContent = `${w}×${h} · ${settings.format.toUpperCase()}`;
  $('sbProg').style.setProperty('--p', 0);
  $('sbPct').textContent = '0%';
  $('sbProg').classList.remove('active');
  $('sbText').innerHTML = `IDLE · SCREEN <b>${m.index + 1}</b> · <b>F9</b> START · <b>F10</b> PAUSE`;
}

function paintMeters() {
  $('mSys').classList.toggle('off', !settings.systemAudio);
  $('mMic').classList.toggle('off', !settings.mic);
  $('devOut').textContent = up(deviceName(settings.sysDevice, true));
  $('devIn').textContent = up(deviceName(settings.micDevice, false));
  $('devOut').title = $('devOut').textContent;
  $('devIn').title = $('devIn').textContent;
}
function meter(el, v) {
  // decibel-like scale: −48 dB … 0 dB
  const db = v > 0 ? 20 * Math.log10(v) : -96;
  const p = Math.max(0, Math.min(100, ((db + 48) / 48) * 100));
  const vu = el.querySelector('.vu');
  vu.style.setProperty('--v', p.toFixed(1));
  const pk = Math.max(p, (+vu.dataset.pk || 0) - 3);
  vu.dataset.pk = pk;
  vu.style.setProperty('--pk', pk.toFixed(1));
}

// ── recording ──
let countdownTimer = null;
async function startFlow() {
  if (state !== 'idle') return;
  clearNotes();
  if (settings.delay > 0) {
    setState('counting');
    let n = settings.delay;
    const cd = $('cdNum');
    const tick = () => {
      if (state !== 'counting') return;
      if (n === 0) {
        countdownTimer = null;
        begin();
        return;
      }
      flash(cd, String(n));
      cd.classList.remove('burst');
      void cd.offsetWidth;
      cd.classList.add('burst');
      $('rTimeSub').textContent = `STARTING IN ${n}`;
      n--;
      countdownTimer = setTimeout(tick, 1000);
    };
    tick();
  } else {
    begin();
  }
}

async function begin() {
  setState('recording');
  paused = false;
  lastStats = null;
  const args = {
    monitor: settings.monitor,
    fps: settings.fps,
    height: settings.height,
    quality: settings.quality,
    systemAudio: settings.systemAudio,
    mic: settings.mic,
    sysDevice: settings.sysDevice,
    micDevice: settings.micDevice,
    cursor: settings.cursor,
    format: settings.format,
    outDir: settings.outDir,
  };
  try {
    started = await invoke('start_recording', { settings: args });
    if (!inTauri) started = { path: 'demo.mp4', width: 1920, height: 1080, fps: 30, bitrate: 4e6, notes: [] };
  } catch (e) {
    setState('idle');
    note(String(e).toUpperCase(), 'err');
    paintIdle();
    return;
  }
  (started.notes || []).forEach((n) => note(n));
  $('rFpsSub').textContent = `${started.width}×${started.height} · ${kbps(started.bitrate)}`;
  $('rTimeSub').innerHTML = '<em>●</em> RECORDING';
  setState('recording');
  if (settings.hide && inTauri) {
    minimizedByUs = true;
    appWindow.minimize();
  }
}

function stopFlow() {
  if (state === 'counting') {
    clearTimeout(countdownTimer);
    countdownTimer = null;
    setState('idle');
    paintIdle();
    return;
  }
  if (state !== 'recording') return;
  setState('finishing');
  $('rTimeSub').textContent = 'WRITING FILE';
  $('sbText').innerHTML = 'FINISHING · WRITING FILE<span class="blink">_</span>';
  invoke('stop_recording');
  if (!inTauri) setTimeout(() => done({ path: 'demo.mp4', bytes: 12345678, duration: 42, frames: 1260, dropped: 0, notes: [] }), 400);
}

function pauseFlow() {
  if (state !== 'recording') return;
  paused = !paused;
  invoke('pause_recording', { paused });
  setState('recording');
  $('rTimeSub').innerHTML = paused ? 'PAUSED' : '<em>●</em> RECORDING';
}

$('btnRec').addEventListener('click', startFlow);
$('btnStop').addEventListener('click', stopFlow);
$('btnPause').addEventListener('click', pauseFlow);
listen('hotkey', (e) => {
  if (e.payload === 'toggle') {
    if (state === 'idle') startFlow(); else stopFlow();
  } else if (e.payload === 'pause') {
    pauseFlow();
  }
});

listen('rec-stats', (e) => {
  if (state !== 'recording' && state !== 'finishing') return;
  const s = e.payload;
  const prev = lastStats;
  lastStats = s;
  const t = clock(s.time);
  if ($('rTime').dataset.text !== t) flash($('rTime'), t);
  $('badgeText').textContent = (s.paused ? 'PAUSED ' : 'REC ') + t;
  const [n, u] = sizeParts(s.bytes);
  flash($('rSize'), n);
  $('rSizeUnit').textContent = u;
  $('rSizeSub').innerHTML = s.time > 1 ? `AVERAGE <b>${kbps((s.bytes * 8) / s.time)}</b>` : 'STARTING';
  // real frame rate over the last quarter second
  if (prev && s.time > prev.time) {
    const fps = Math.round((s.frames - prev.frames) / (s.time - prev.time));
    flash($('rFps'), String(Math.max(0, Math.min(fps, 240))));
  } else if (s.paused) {
    flash($('rFps'), '0');
  }
  $('rFpsSub').innerHTML = `${started ? started.width + '×' + started.height : ''} · ${s.frames} FRAMES${s.dropped ? ` · <em>${s.dropped} DROPPED</em>` : ''}`;
  if (settings.systemAudio) meter($('mSys'), s.sys);
  if (settings.mic) meter($('mMic'), s.mic);
  const load = Math.round(Math.min(s.load, 2) * 100);
  $('sbProg').style.setProperty('--p', Math.min(load, 100));
  $('sbProg').classList.toggle('active', !s.paused);
  $('sbProg').classList.toggle('error', load > 95);
  $('sbPct').textContent = load + '%';
  if (state === 'recording') {
    const name = started ? started.path.split(/[\\/]/).pop() : '';
    $('sbText').innerHTML = `${s.paused ? '<b>PAUSED</b>' : '<em>● REC</em>'} <b>${t}</b> · ${size(s.bytes)} · <i></i>`;
    $('sbText').querySelector('i').textContent = name;
  }
});

function done(d) {
  const wasMin = minimizedByUs;
  minimizedByUs = false;
  paused = false;
  setState('idle');
  meter($('mSys'), 0);
  meter($('mMic'), 0);
  (d.notes || []).forEach((n) => { if (!(started && started.notes || []).includes(n)) note(n); });
  if (d.error) {
    note('RECORDING FAILED: ' + String(d.error).toUpperCase(), 'err');
  } else {
    note(`SAVED · ${length(d.duration)} · ${size(d.bytes)}${d.dropped ? ` · ${d.dropped} FRAMES DROPPED` : ''}`, 'ok');
    selectedRec = d.path;
  }
  started = null;
  paintIdle();
  if (!d.error) {
    flash($('rTime'), clock(d.duration));
    $('rTimeSub').textContent = 'SAVED';
    const [n, u] = sizeParts(d.bytes);
    flash($('rSize'), n);
    $('rSizeUnit').textContent = u;
    $('rSizeSub').innerHTML = `<b>${d.frames}</b> FRAMES WRITTEN`;
    $('sbText').innerHTML = `SAVED <b>${length(d.duration)}</b> · ${size(d.bytes)} · <i></i>`;
    $('sbText').querySelector('i').textContent = d.path.split(/[\\/]/).pop();
  }
  loadRecordings(d.error ? null : d.path);
  if (wasMin && inTauri) {
    appWindow.unminimize().then(() => appWindow.setFocus()).catch(() => {});
  }
  const p = $('prism');
  p.classList.remove('go');
  void p.offsetWidth;
  p.classList.add('go');
}
listen('rec-done', (e) => done(e.payload));

// ── recordings ──
async function loadRecordings(fresh = null) {
  recordings = (await invoke('list_recordings', { dir: settings.outDir })) || [];
  if (!inTauri) {
    recordings = [
      { path: 'a.mp4', name: 'ScreenRec 2026-12-11 14-03-22.mp4', bytes: 48234123, modified: 1765450000, duration: 312, width: 2560, height: 1440 },
      { path: 'b.mkv', name: 'ScreenRec 2026-12-10 09-11-05.mkv', bytes: 9234123, modified: 1765350000, duration: 64, width: 1920, height: 1080 },
    ];
  }
  if (selectedRec && !recordings.some((r) => r.path === selectedRec)) selectedRec = null;
  renderRecordings(fresh);
}

function renderRecordings(fresh) {
  const list = $('recList');
  list.replaceChildren();
  recordings.forEach((r) => {
    const row = document.createElement('div');
    row.className = 'rrow' + (r.path === selectedRec ? ' sel' : '') + (r.path === fresh ? ' fresh' : '');
    row.innerHTML = '<span class="r-name"></span><span class="r-len"></span><span class="r-sub"></span><span class="r-size"></span>';
    row.querySelector('.r-name').textContent = r.name.replace(/\.(mp4|mkv)$/i, '');
    row.querySelector('.r-len').textContent = r.duration ? length(r.duration) : '—';
    row.querySelector('.r-sub').textContent = `${date(r.modified)} · ${r.width ? r.width + '×' + r.height + ' · ' : ''}${r.name.split('.').pop().toUpperCase()}`;
    row.querySelector('.r-size').textContent = size(r.bytes);
    row.title = r.path;
    row.addEventListener('click', () => {
      selectedRec = r.path;
      renderRecordings();
    });
    row.addEventListener('dblclick', () => invoke('open_path', { path: r.path }));
    list.appendChild(row);
  });
  $('recCount').textContent = recordings.length;
  $('recs').classList.toggle('empty', recordings.length === 0);
  $('recs').classList.toggle('has-sel', !!selectedRec);
}
$('btnPlay').addEventListener('click', () => selectedRec && invoke('open_path', { path: selectedRec }));
$('btnReveal').addEventListener('click', () => selectedRec && invoke('reveal_path', { path: selectedRec }));
$('btnFolder').addEventListener('click', () => invoke('open_path', { path: settings.outDir || defaultDir }));

// ── window buttons ──
$('btnMin').addEventListener('click', () => inTauri && appWindow.minimize());
$('btnMax').addEventListener('click', () => inTauri && appWindow.toggleMaximize());
$('btnClose').addEventListener('click', async () => {
  if (!inTauri) return;
  // a recording in progress is completed first, then the window closes
  if (state === 'recording' || state === 'finishing') {
    const off = await listen('rec-done', () => { off(); appWindow.close(); });
    stopFlow();
    return;
  }
  appWindow.close();
});

// ── start-up: steps go to the splash (promises only, no timers — a hidden window throttles them) ──
async function boot() {
  const step = (progress, label) => (inTauri ? invoke('boot_step', { progress, label }).catch(() => {}) : Promise.resolve());
  await step(0.12, 'INITIALIZING CORE');
  await step(0.28, 'LOADING FONT');
  try {
    await Promise.all([document.fonts.load('400 16px ScreenRec'), document.fonts.load('700 16px ScreenRec')]);
  } catch { /* the fallback font stays */ }
  await document.fonts.ready;
  await step(0.42, 'FINDING SCREENS');
  await loadMonitors();
  await step(0.56, 'OPENING SOUND DEVICES');
  devs = { outputs: [], inputs: [], asio: [], ...((await invoke('audio_devices')) || {}) };
  buildSoundSelects();
  defaultDir = (await invoke('default_dir')) || '';
  paintOut();
  await step(0.7, 'READING RECORDINGS');
  await loadRecordings();
  await step(0.84, 'DRAWING PANELS');
  setState('idle');
  paintMeters();
  paintIdle();
  preview();
  await step(0.94, 'SHAPING WINDOW');
  await shape.ready;
  await step(1, 'READY');
}
boot();
