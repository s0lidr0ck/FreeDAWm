// FreeDAWm Pocket: the headless-Chrome check. Serves the built site, opens it in Chrome emulating
// a phone (touch, 390x844 portrait then 844x390 landscape), taps "Tap to start", plays chords
// and slides with several fingers on each synth on the honeycomb (and once on the piano keys),
// and checks that sound came out of the audio graph, the keys, octaves, presets and the folding
// readout respond, and nothing was logged as an error.
//
// Needs only Node 22+ (built-in WebSocket) and a Chrome or Chromium; no packages. It talks to
// Chrome over the DevTools protocol directly.
//
//   cargo xtask pocket
//   node apps/pocket/tests/browser.mjs [dist/pocket/public] [--shots DIR]
//
// CHROME=/path/to/chrome picks the browser (default: google-chrome, chromium, chromium-browser).
// Exit code 0 when every check passed. Real phones are not covered: no real audio device, and
// this computer's processor is not a phone's.

import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtempSync, readFileSync, writeFileSync, mkdirSync, rmSync, existsSync, readdirSync, copyFileSync } from 'node:fs';
import { join, extname, resolve, normalize, sep } from 'node:path';
import { tmpdir } from 'node:os';

const args = process.argv.slice(2);
const shotsAt = args.indexOf('--shots');
const shots = shotsAt >= 0 ? resolve(args[shotsAt + 1]) : null;
const site = resolve(args.find((a, i) => !a.startsWith('--') && i !== shotsAt + 1) || 'dist/pocket/public');
if (!existsSync(join(site, 'index.html'))) {
  console.error(`no site at ${site}: run \`cargo xtask pocket\` first`);
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const failures = [];
const check = (ok, what) => {
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`);
  if (!ok) failures.push(what);
};

// --- a static server ---------------------------------------------------------------------------
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.wasm': 'application/wasm', '.json': 'application/json', '.webmanifest': 'application/manifest+json', '.png': 'image/png', '.svg': 'image/svg+xml' };
const server = createServer((req, res) => {
  const path = decodeURIComponent((req.url || '/').split('?')[0]);
  const file = normalize(join(site, path === '/' ? 'index.html' : path));
  if (!file.startsWith(site + sep)) {
    res.writeHead(403).end();
    return;
  }
  try {
    const body = readFileSync(file);
    res.writeHead(200, { 'content-type': TYPES[extname(file)] || 'application/octet-stream' }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/`;

// --- Chrome ------------------------------------------------------------------------------------
const profile = mkdtempSync(join(tmpdir(), 'pocket-chrome-'));
const candidates = process.env.CHROME ? [process.env.CHROME] : ['google-chrome', 'chromium', 'chromium-browser'];
let chrome = null;
let wsUrl = null;
for (const bin of candidates) {
  const flags = ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', '--disable-background-networking', '--disable-component-update', '--mute-audio',
    // A fake microphone (Chrome's test beep), allowed without a prompt: the recording path runs.
    '--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', 'about:blank'];
  // Only our own local page is opened: Chrome's sandbox is off so it starts as root and on CI runners alike.
  flags.unshift('--no-sandbox');
  const p = spawn(bin, flags, { stdio: ['ignore', 'ignore', 'pipe'] });
  const got = await new Promise((r) => {
    let err = '';
    p.on('error', () => r(null));
    p.stderr.on('data', (d) => {
      err += d;
      const m = err.match(/DevTools listening on (ws:\/\/\S+)/);
      if (m) r(m[1]);
    });
    setTimeout(() => r(null), 20000);
  });
  if (got) {
    chrome = p;
    wsUrl = got;
    break;
  }
  p.kill();
}
if (!chrome) {
  console.error('no Chrome found (set CHROME=/path/to/chrome)');
  process.exit(2);
}

const ws = new WebSocket(wsUrl);
await new Promise((r, j) => {
  ws.addEventListener('open', r);
  ws.addEventListener('error', j);
});
let seq = 0;
const pending = new Map();
const listeners = [];
ws.addEventListener('message', (e) => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) {
    const { ok, no } = pending.get(m.id);
    pending.delete(m.id);
    if (m.error) no(new Error(`${m.error.message} (${m.error.code})`));
    else ok(m.result);
  } else if (m.method) listeners.forEach((f) => f(m));
});
const send = (method, params = {}, sessionId) =>
  new Promise((ok, no) => {
    const id = ++seq;
    pending.set(id, { ok, no });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });

const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
const page = (method, params) => send(method, params, sessionId);

const errors = [];
listeners.push((m) => {
  if (m.sessionId !== sessionId) return;
  if (m.method === 'Runtime.exceptionThrown') errors.push('exception: ' + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  if (m.method === 'Runtime.consoleAPICalled' && (m.params.type === 'error' || m.params.type === 'warning')) {
    errors.push(`console.${m.params.type}: ` + m.params.args.map((a) => a.value ?? a.description).join(' '));
  }
  if (m.method === 'Log.entryAdded' && m.params.entry.level === 'error') errors.push('log: ' + m.params.entry.text);
});
await page('Runtime.enable');
await page('Log.enable');
await page('Page.enable');

async function evaluate(expr) {
  const r = await page('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) throw new Error('evaluate: ' + (r.exceptionDetails.exception?.description || r.exceptionDetails.text));
  return r.result.value;
}
const debug = () => evaluate('window.pocket && window.pocket.debug()');
async function until(what, f, ms = 15000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await f()) return true;
    await sleep(100);
  }
  check(false, `${what} (timed out)`);
  return false;
}

async function phone(width, height) {
  await page('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 2,
    mobile: true,
    screenOrientation: width > height ? { type: 'landscapePrimary', angle: 90 } : { type: 'portraitPrimary', angle: 0 },
  });
  await sleep(400);
}

// Fingers: [{id, x, y}]. Chrome works out which went down, moved or lifted.
const touch = (type, points) => page('Input.dispatchTouchEvent', { type, touchPoints: points.map((p) => ({ x: p.x, y: p.y, id: p.id, radiusX: 8, radiusY: 8, force: 1 })) });
async function tap(x, y) {
  await touch('touchStart', [{ id: 9, x, y }]);
  await sleep(60);
  await touch('touchEnd', []);
  await sleep(150);
}
async function tapEl(id) {
  const r = await evaluate(`(() => { const el = document.getElementById(${JSON.stringify(id)}); el.scrollIntoView({ block: 'nearest', inline: 'nearest' }); const b = el.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
  await tap(r[0], r[1]);
}
// Where to put a finger on `note` (the `nth` key with that note: a C can be on both banks): the
// middle of a hexagon, low on a white piano key, high on a black one.
async function keyPoint(note, nth = 0) {
  return evaluate(`(() => { const el = document.querySelectorAll('.key[data-note="${note}"]')[${nth}]; if (!el) return null; const b = el.getBoundingClientRect();
    const f = el.classList.contains('hex') || el.classList.contains('black') ? 0.5 : 0.85;
    return [b.x + b.width / 2, b.y + b.height * f]; })()`);
}
// The middle of the first element matching `sel` (with `nth`), or null.
async function centreOf(sel, nth = 0) {
  return evaluate(`(() => { const el = document.querySelectorAll(${JSON.stringify(sel)})[${nth}]; if (!el) return null; el.scrollIntoView({ block: 'nearest' });
    const b = el.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
}
async function tapSel(sel, nth = 0) {
  const c = await centreOf(sel, nth);
  if (c) await tap(c[0], c[1]);
  return !!c;
}
// The loudest output while one key (the lowest C) is held for a moment.
async function holdOne() {
  const c = await lowestC();
  const p = await keyPoint(c);
  await evaluate('window.pocket.resetHeard()');
  await touch('touchStart', [{ id: 1, x: p[0], y: p[1] }]);
  await sleep(600);
  await touch('touchEnd', []);
  await sleep(200);
  return (await debug()).heard;
}

// The synth chooser (the header's synth chip opens it).
async function chooseSynth(i) {
  // The header chip opens the Layers sheet; its "Synth of this layer…" the synths.
  await tapEl('synth');
  await sleep(150);
  await tapEl('layersynth');
  await sleep(150);
  await tapSel('#synths button', i);
  await sleep(300);
}
// Something in the "…" menu, or the roll's "…" tools.
async function inMenu(sheetButton, id) {
  await tapEl(sheetButton);
  await sleep(150);
  await tapEl(id);
  await sleep(150);
  if (await evaluate("!document.getElementById('sheet').hidden")) {
    await tapEl(sheetButton === 'menu' ? 'mclose' : 'rclose');
  }
}
async function tapMenuIdx(sel, i) {
  await tapEl('menu');
  await sleep(150);
  await tapSel(sel, i);
  await sleep(150);
  await tapEl('mclose');
}

// "C3–C5" moved by `k` octaves.
const moved = (range, k) => range.replace(/-?\d+/g, (o) => String(+o + k));
const HONEY_RANGES = ['C2–C4', 'C1–C5', 'C1–C6']; // desktop names: middle C is C3 // two one-octave banks, two two-octave or four one-octave banks
async function lowestC() {
  return evaluate(`Math.min(...[...document.querySelectorAll('.key')].map((k) => +k.dataset.note))`);
}

async function playChord(label, shot) {
  const c = await lowestC();
  const notes = [c, c + 4, c + 7];
  const pts = [];
  for (const [i, n] of notes.entries()) {
    const p = await keyPoint(n);
    check(!!p, `${label}: key ${n} is on screen`);
    if (!p) return;
    pts.push({ id: i + 1, x: p[0], y: p[1] });
  }
  await evaluate('window.pocket.resetHeard()');
  // Three fingers, one after the other, then held.
  await touch('touchStart', pts.slice(0, 1));
  await touch('touchStart', pts.slice(0, 2));
  await touch('touchStart', pts);
  await sleep(700);
  let d = await debug();
  check(JSON.stringify(d.down) === JSON.stringify(notes), `${label}: three fingers hold a chord ${notes} (got ${d.down})`);
  if (shot) {
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(shot, Buffer.from(data, 'base64'));
    console.log(`     screenshot ${shot}`);
  }
  // The top finger slides up to the next white key (G -> A).
  const a = await keyPoint(c + 9);
  const steps = 6;
  for (let s = 1; s <= steps; s++) {
    const p = pts.map((q) => ({ ...q }));
    p[2].x = pts[2].x + ((a[0] - pts[2].x) * s) / steps;
    await touch('touchMove', p);
    await sleep(30);
  }
  await sleep(300);
  d = await debug();
  check(d.down.includes(c + 9) && !d.down.includes(c + 7) && d.down.length === 3, `${label}: sliding a finger moves its note (got ${d.down})`);
  await touch('touchEnd', []);
  await sleep(400);
  d = await debug();
  check(d.down.length === 0, `${label}: lifting the fingers lets go of every key`);
  check(d.heard > 0.01, `${label}: sound reached the output (peak ${d.heard.toFixed(3)})`);
  check(d.heard <= 1.0, `${label}: under full scale (peak ${d.heard.toFixed(3)})`);
  return d;
}

// --- the checks --------------------------------------------------------------------------------
const report = {};
try {
  await page('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
  await page('Emulation.setUserAgentOverride', {
    userAgent: 'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/153.0.0.0 Mobile Safari/537.36',
  });
  await phone(390, 844);
  await page('Page.navigate', { url });
  // (`?.`: right after navigating, the old blank page may still be the one answering.)
  await until('the page loads the synth', () => evaluate("!!document.getElementById('start')?.classList.contains('ready')"));
  let d = await debug();
  check(d.state === 'none', 'no sound before a tap');
  if (shots) {
    mkdirSync(shots, { recursive: true });
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'pocket-start-390x844.png'), Buffer.from(data, 'base64'));
  }
  await tap(195, 420);
  await until('the tap starts the sound', async () => {
    const s = await debug();
    return s.started && s.state === 'running' && s.stats && s.stats.blocks > 50;
  });
  d = await debug();
  check(await evaluate("document.getElementById('start').hidden"), 'the start screen goes away');
  check(d.synth === 'Burley', `starts on Burley (${d.synth})`);
  check(d.mode === 'honeycomb', `the honeycomb is the default (${d.mode})`);
  const hexes = await evaluate("document.querySelectorAll('.key.hex').length");
  check(HONEY_RANGES.includes(d.range) && [26, 52, 65].includes(hexes), `portrait: one-octave banks of 13 hexagons around middle C (${d.range}, ${hexes} keys)`);
  const hexW = await evaluate("Math.min(...[...document.querySelectorAll('.key.hex')].map((k) => k.getBoundingClientRect().width + 3))");
  check(hexW >= 46, `hexagons at least as wide as the old piano keys (${hexW.toFixed(1)} px)`);
  check(d.dropBase === null, 'dropouts not counting before the first note');
  report.dropsBeforeFirstNote = d.drops;

  report.burley = (await playChord('Burley portrait', shots && join(shots, 'honey-390x844.png')))?.stats;
  d = await debug();
  check(d.dropBase !== null, 'dropouts count from the first note');
  const labels = await evaluate("[...document.querySelectorAll('.key .lab')].map((l) => l.textContent)");
  check(labels.includes('C3') && !labels.includes('C-1'), `middle C is named C3, as on the desktop (${labels})`);

  // Both C4 hexagons (top of the lower bank, start of the upper) at once: one note.
  const c4a = await keyPoint(60, 0);
  const c4b = await keyPoint(60, 1);
  check(!!c4a && !!c4b && Math.abs(c4a[1] - c4b[1]) > 20, 'C4 is on both banks');
  await touch('touchStart', [{ id: 1, x: c4a[0], y: c4a[1] }]);
  await touch('touchStart', [{ id: 1, x: c4a[0], y: c4a[1] }, { id: 2, x: c4b[0], y: c4b[1] }]);
  await sleep(200);
  check(JSON.stringify((await debug()).down) === '[60]', `two fingers on the same note hold it once (${(await debug()).down})`);
  await touch('touchEnd', []);
  await sleep(200);
  check((await debug()).down.length === 0, 'and both lifting lets go');

  // A touch in the gap where E# would be still plays a key (no dead gaps).
  const gap = await evaluate(`(() => { const k = (n, i = 0) => document.querySelectorAll('.key[data-note="' + n + '"]')[i].getBoundingClientRect();
    const e = k(52), f = k(53), cs = k(49); return [(e.x + e.width / 2 + f.x + f.width / 2) / 2, cs.y + cs.height / 2]; })()`);
  await touch('touchStart', [{ id: 1, x: gap[0], y: gap[1] }]);
  await sleep(150);
  const gapNotes = (await debug()).down;
  await touch('touchEnd', []);
  check(gapNotes.length === 1, `a touch in a gap plays the nearest key (${gapNotes})`);
  await until('Burley: the 8-note load test ran', async () => typeof (await debug()).bench === 'number');
  report.burleyTest8 = (await debug()).bench;

  const before = (await debug()).range;
  await tapEl('octup');
  check((await debug()).range === moved(before, 1), `Oct + moves every bank up (${before} -> ${(await debug()).range})`);
  await tapEl('octdn');
  await tapEl('octdn');
  check((await debug()).range === moved(before, -1), `Oct - moves them down (${(await debug()).range})`);
  await tapEl('octup');

  // The piano keys are still there behind the toggle, and the toggle comes back.
  await tapMenuIdx('#keymode button', 1);
  d = await debug();
  check(d.mode === 'piano' && d.range === 'C3–C4', `Keys: Piano shows the piano strip (${d.mode}, ${d.range})`);
  await playChord('Burley piano', shots && join(shots, 'piano-390x844.png'));
  await tapMenuIdx('#keymode button', 0);
  check((await debug()).mode === 'honeycomb', 'and back to the honeycomb');

  // --- the preset browser ---
  await tapEl('pname');
  d = await debug();
  check(d.browserOpen, 'tapping the preset name opens the browser');
  const chips = await evaluate("[...document.querySelectorAll('#bgroups .chip')].map((c) => c.textContent)");
  check(chips[0] === 'All' && chips[1].includes('Favourites') && chips.includes('Bass') && chips.includes('Pad'), `groups as on the desktop (${chips.join(', ')})`);
  check(d.list.length === 81, `All lists every Burley preset (${d.list.length})`);
  check((await evaluate("document.querySelector('.brow.current .bname').textContent")) === d.preset, 'the current preset is highlighted');
  if (shots) {
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'browser-390x844.png'), Buffer.from(data, 'base64'));
  }
  await tapSel('#bgroups .chip', chips.indexOf('Bass'));
  d = await debug();
  const bass = d.list;
  check(bass.length >= 5 && bass.length < 81, `the Bass group (${bass.length} presets)`);
  await tapSel('#blist .brow', 1);
  await sleep(300);
  d = await debug();
  check(d.browserOpen && d.presetIndex === bass[1], `tapping a row loads it and the browser stays open (${d.preset})`);
  check((await evaluate("document.querySelector('.brow.current .bname').textContent")) === d.preset, 'and it is highlighted');
  await playChord(`audition "${d.preset}" with the browser open`, shots && join(shots, 'browser-audition-390x844.png'));
  // The arrows step within the group.
  await tapEl('bclose');
  await tapEl('next');
  d = await debug();
  check(d.presetIndex === bass[2], `the arrow steps to the next Bass preset (${d.preset})`);
  await tapEl('prev');
  await tapEl('prev');
  await tapEl('prev');
  d = await debug();
  check(d.presetIndex === bass[bass.length - 1], `and goes round within the group (${d.preset})`);
  // Favourites.
  await tapEl('pname');
  await tapSel('#blist .brow .star', 0);
  d = await debug();
  check(d.favourites.length === 1, `a star makes a favourite (${d.favourites})`);
  await tapSel('#bgroups .chip', 1);
  d = await debug();
  check(d.list.length === 1 && d.scope === -2, `the Favourites group lists it (${d.list})`);
  // Search.
  await tapSel('#bgroups .chip', 0);
  await tapEl('bsearch');
  await page('Input.insertText', { text: 'pad' });
  await sleep(200);
  d = await debug();
  const names = await evaluate("[...document.querySelectorAll('#blist .brow')].map((r) => r.textContent.toLowerCase())");
  check(d.list.length > 0 && d.list.length < 81 && names.some((n) => n.includes('pad')), `searching "pad" narrows the list (${d.list.length})`);
  await evaluate("(() => { const s = document.getElementById('bsearch'); s.value = ''; s.dispatchEvent(new Event('input')); })()");
  check((await debug()).list.length === 81, 'clearing the search shows everything again');
  await tapEl('bclose');
  check(!(await debug()).browserOpen, 'Done closes it');
  // Each synth keeps its own last preset.
  const burleyNow = (await debug()).presetIndex;
  await chooseSynth(1);
  await tapEl('next');
  await tapEl('next');
  const cicadaNow = (await debug()).presetIndex;
  await chooseSynth(0);
  check((await debug()).presetIndex === burleyNow, `back on Burley: its last preset (${(await debug()).preset})`);
  await chooseSynth(1);
  check((await debug()).presetIndex === cicadaNow, `back on Cicada: its last preset (${(await debug()).preset})`);
  await chooseSynth(0);

  // --- quick edit ---
  await tapEl('edit');
  d = await debug();
  check(d.editorOpen, 'Edit opens the quick-edit panel');
  const ckeys = d.controls.map((c) => c.key);
  check(['cutoff', 'resonance', 'filter_env_amount', 'amp_attack', 'amp_release', 'level'].every((k) => ckeys.includes(k)), `Burley's controls (${ckeys})`);
  const macros = d.controls.filter((c) => c.key.startsWith('macro'));
  report.burleyQuickEdit = d.controls.map((c) => `${c.label}=${c.value}`).join(', ');
  const cut = ckeys.indexOf('cutoff');
  const cutBefore = d.controls[cut];
  const track = await evaluate(`(() => { const r = document.querySelectorAll('#elist .strack')[${cut}]; r.scrollIntoView({ block: 'nearest' }); const b = r.getBoundingClientRect(); return [b.x, b.y + b.height / 2, b.width]; })()`);
  // Drag the cutoff down to near its bottom, screenshot while the finger is down.
  await touch('touchStart', [{ id: 5, x: track[0] + track[2] * 0.8, y: track[1] }]);
  for (let k = 1; k <= 6; k++) {
    await touch('touchMove', [{ id: 5, x: track[0] + track[2] * (0.8 - 0.12 * k), y: track[1] }]);
    await sleep(30);
  }
  if (shots) {
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'edit-390x844.png'), Buffer.from(data, 'base64'));
  }
  await touch('touchEnd', []);
  await sleep(100);
  d = await debug();
  check(d.controls[cut].pos < 0.15 && d.controls[cut].value !== cutBefore.value, `dragging moves the cutoff (${cutBefore.value} -> ${d.controls[cut].value})`);
  const json = JSON.parse(await evaluate("window.pocket.editJson('Pocket test')"));
  check(json.name === 'Pocket test' && Math.abs(json.values.cutoff - 20 * Math.pow(1000, d.controls[cut].pos)) < 5, `the edit saves in the desktop's preset format (cutoff ${json.values.cutoff.toFixed(0)} Hz)`);
  await sleep(450);
  await tap(track[0] + track[2] * 0.5, track[1]);
  await sleep(60);
  await tap(track[0] + track[2] * 0.5, track[1]);
  await sleep(150);
  d = await debug();
  check(Math.abs(d.controls[cut].pos - cutBefore.pos) < 1e-4 && d.controls[cut].value === cutBefore.value, `double tap brings back the preset's value (${d.controls[cut].value})`);
  // Changes are heard: the Level slider at its bottom makes it nearly silent.
  const lvl = ckeys.indexOf('level');
  const loud = await holdOne();
  const lt = await evaluate(`(() => { const r = document.querySelectorAll('#elist .strack')[${lvl}]; r.scrollIntoView({ block: 'nearest' }); const b = r.getBoundingClientRect(); return [b.x, b.y + b.height / 2]; })()`);
  await tap(lt[0] + 1, lt[1]);
  await sleep(400);
  const quiet = await holdOne();
  check(loud > 0.01 && quiet < loud / 20, `the Level slider is heard live (${loud.toFixed(3)} -> ${quiet.toFixed(4)})`);
  // Loading a preset resets the sliders (the panel covers the arrows: close it, step, reopen).
  await tapEl('eclose');
  await tapEl('next');
  await tapEl('prev');
  await tapEl('edit');
  d = await debug();
  const lvlAfter = d.controls.find((c) => c.key === 'level');
  check(lvlAfter && lvlAfter.pos > 0.5, `loading a preset puts the sliders back to it (level ${lvlAfter && lvlAfter.value})`);
  report.burleyMacros = macros.map((m) => m.label).join(', ') || '(this preset has none)';
  // Steeple's and Cicada's panels.
  for (const [i, name, want] of [[1, 'Cicada', ['position', 'warp_amount', 'cutoff']], [2, 'Steeple', ['attack', 'release', 'level']]]) {
    await tapEl('eclose');
    await chooseSynth(i);
    await tapEl('edit');
    d = await debug();
    const k = d.controls.map((c) => c.key);
    check(want.every((w) => k.includes(w)), `${name}'s controls (${d.controls.map((c) => c.label).join(', ')})`);
    report[name.toLowerCase() + 'QuickEdit'] = d.controls.map((c) => `${c.label}=${c.value}`).join(', ');
  }
  await tapEl('eclose');
  check(!(await debug()).editorOpen, 'Done closes the panel');
  await chooseSynth(0);
  // Back to Burley's first preset for the stepping checks below.
  await tapEl('pname');
  await tapSel('#blist .brow', 0);
  await tapEl('bclose');
  await sleep(300);

  const p0 = (await debug()).preset;
  await tapEl('next');
  d = await debug();
  check(d.presetIndex === 1 && d.preset !== p0, `next preset (${p0} -> ${d.preset})`);
  check((await evaluate("document.getElementById('ptitle').textContent")) === d.preset, 'its name is shown');
  await tapEl('prev');
  await tapEl('prev');
  d = await debug();
  check(d.presetIndex > 1, `previous from the first goes round to the last (${d.presetIndex}: ${d.preset})`);
  await sleep(300);
  report.burleyPresetPlayed = d.preset;
  await playChord(`Burley "${d.preset}"`, shots && join(shots, 'honey-390x844-folded.png'));

  for (const [i, name] of [[1, 'Cicada'], [2, 'Steeple']]) {
    await chooseSynth(i);
    await sleep(200);
    d = await debug();
    check(d.synth === name, `switch to ${name} (its last preset: ${d.preset})`);
    report[name.toLowerCase() + 'DropsAfterSwitch'] = d.drops && d.dropBase ? d.drops.events - d.dropBase.events : null;
    await evaluate("document.getElementById('reset').click()");
    report[name.toLowerCase()] = (await playChord(`${name} portrait`))?.stats;
    await until(`${name}: the 8-note load test ran`, async () => typeof (await debug()).bench === 'number');
    report[name.toLowerCase() + 'Test8'] = (await debug()).bench;
    d = await debug();
    report[name.toLowerCase() + 'DropsAfterChordAndTest'] = d.drops && d.dropBase ? d.drops.events - d.dropBase.events : null;
  }

  // Portrait on the owner's phone size, chord held.
  await phone(412, 800);
  await sleep(500);
  const portraitHex = await evaluate("document.querySelector('.key.hex').getBoundingClientRect().width + 3");
  await playChord('Steeple portrait 412x800', shots && join(shots, 'port-412x800.png'));
  check(
    (await evaluate("[...document.querySelectorAll('.key.hex')].some((k) => k.classList.contains('odd'))")) === true,
    'every other bank is tinted',
  );

  // Landscape: the header and the transport on one row, the keys the rest, larger than in
  // portrait.
  for (const [w, h] of [[800, 330], [844, 390], [915, 412]]) {
    await phone(w, h);
    await sleep(500);
    const g = await evaluate(`(() => { const kb = document.getElementById('kb').getBoundingClientRect();
      const top = document.getElementById('top').getBoundingClientRect();
      const tr = document.getElementById('transport').getBoundingClientRect();
      const hex = document.querySelector('.key.hex').getBoundingClientRect();
      return { kbH: kb.height, oneRow: Math.abs(top.top - tr.top) < 4, hexW: hex.width + 3,
        n: document.querySelectorAll('.key.hex').length }; })()`);
    report[`land${w}x${h}`] = `${(await debug()).range}, ${g.n} keys, hexagons ${g.hexW.toFixed(0)} px (portrait ${portraitHex.toFixed(0)})`;
    check(g.oneRow, `${w}x${h}: the header and the transport share one row`);
    check(g.kbH >= h - 66, `${w}x${h}: the keys get everything below it (${g.kbH.toFixed(0)} of ${h})`);
    check(g.hexW > portraitHex * 1.2, `${w}x${h}: hexagons larger than in portrait (${g.hexW.toFixed(0)} vs ${portraitHex.toFixed(0)} px)`);
    await playChord(`Steeple landscape ${w}x${h}`, shots && join(shots, `land-${w}x${h}.png`));
  }

  // The browser and the quick edit in landscape: a sheet down the left side, keys on the right.
  await tapEl('pname');
  await sleep(300);
  const sheetW = await evaluate("document.getElementById('sheet').getBoundingClientRect().width");
  check(sheetW < 915 * 0.7, `landscape: the browser leaves the right of the keys free (${sheetW.toFixed(0)} px)`);
  if (shots) {
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'browser-915x412.png'), Buffer.from(data, 'base64'));
  }
  await tapEl('bclose');
  await tapEl('edit');
  await sleep(300);
  check((await debug()).editorOpen, 'landscape: Edit opens the panel');
  check(await evaluate("(() => { const s = document.getElementById('heads'); return s.scrollWidth <= s.clientWidth + 1; })()"), 'landscape: the top row does not overflow sideways');
  if (shots) {
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'edit-915x412.png'), Buffer.from(data, 'base64'));
  }
  await tapEl('eclose');

  // "Add to Home screen": the manifest and its icons are served.
  const manifest = await evaluate(`(async () => { const m = await (await fetch('manifest.webmanifest')).json();
    const icons = await Promise.all(m.icons.map(async (i) => (await fetch(i.src)).status));
    return { display: m.display, name: m.name, icons, linked: !!document.querySelector('link[rel=manifest]') }; })()`);
  check(manifest.linked && manifest.display === 'standalone' && manifest.name === 'FreeDAWm Pocket', `the web-app manifest (${JSON.stringify(manifest)})`);
  check(manifest.icons.length >= 3 && manifest.icons.every((c) => c === 200), 'its icons are there');

  // --- the pattern and the piano roll ---
  await phone(390, 844);
  await sleep(400);
  await tapEl('view');
  await sleep(300);
  d = await debug();
  check(d.view === 'roll', `Roll shows the piano roll (${d.view})`);
  await inMenu('rmore', 'fit');
  const STRIP = 44;
  // Where (tick, pitch) is on the page, `dt` ticks into the cell.
  const cell = async (tick, pitch, dt = 0) => {
    const v = (await debug()).rollView;
    const r = await evaluate("(() => { const b = document.getElementById('roll').getBoundingClientRect(); return [b.x, b.y]; })()");
    return [r[0] + STRIP + (tick + dt - v.xTick) / v.tpp, r[1] + (v.top - pitch - 1) * v.row + v.row / 2];
  };
  const drag = async (from, to, steps = 8) => {
    await touch('touchStart', [{ id: 3, x: from[0], y: from[1] }]);
    for (let k = 1; k <= steps; k++) {
      await touch('touchMove', [{ id: 3, x: from[0] + ((to[0] - from[0]) * k) / steps, y: from[1] + ((to[1] - from[1]) * k) / steps }]);
      await sleep(20);
    }
    await touch('touchEnd', []);
    await sleep(150);
  };
  const notesOf = async () => (await debug()).notes.map((n) => n.join(','));
  let c = await cell(0, 60, 60);
  await tap(c[0], c[1]);
  c = await cell(1920, 64, 60);
  await tap(c[0], c[1]);
  c = await cell(3840, 67, 60);
  await tap(c[0], c[1]);
  check(JSON.stringify(await notesOf()) === JSON.stringify(['0,240,60,100', '1920,240,64,100', '3840,240,67,100']), `taps add notes on the 1/16 grid (${await notesOf()})`);
  // Move: the first note a beat later and a semitone up.
  const v0 = (await debug()).rollView;
  await drag(await cell(0, 60, 120), [(await cell(0, 60, 120))[0] + 960 / v0.tpp, (await cell(0, 60, 120))[1] - v0.row]);
  check((await notesOf())[0] === '960,240,61,100', `dragging a note moves it in time and pitch (${(await notesOf())[0]})`);
  // Length: the second note's right edge out to a quarter note.
  await drag(await cell(1920, 64, 236), await cell(2880, 64, 0));
  check((await notesOf())[1] === '1920,960,64,100', `dragging the right edge changes the length (${(await notesOf())[1]})`);
  // Delete: a double tap; undo brings it back; select + Del deletes it too.
  c = await cell(3840, 67, 120);
  await tap(c[0], c[1]);
  await sleep(80);
  await tap(c[0], c[1]);
  check((await notesOf()).length === 2, 'a double tap deletes a note');
  await tapEl('undo');
  check((await notesOf()).length === 3, 'undo brings it back');
  await tapEl('redo');
  check((await notesOf()).length === 2, 'redo deletes it again');
  await tapEl('undo');
  await sleep(400);
  await tap(c[0], c[1]);
  check((await debug()).selected === 2, 'a tap selects a note');
  check(!(await evaluate("document.getElementById('velrow').hidden")), 'its velocity slider shows');
  const vt = await evaluate("(() => { const b = document.getElementById('veltrack').getBoundingClientRect(); return [b.x, b.y + b.height / 2, b.width]; })()");
  await tap(vt[0] + vt[2] * 0.25, vt[1]);
  const vel = +(await notesOf())[2].split(',')[3];
  check(vel > 25 && vel < 40, `the slider sets its velocity (${vel})`);
  await tapEl('del');
  check((await notesOf()).length === 2, 'Del deletes the selected note');
  // A drag on empty space scrolls and never adds a note.
  const vBefore = (await debug()).rollView;
  const e0 = [(await cell(5000, 60))[0], await evaluate("(() => { const b = document.getElementById('roll').getBoundingClientRect(); return b.y + b.height / 2; })()")];
  await drag(e0, [e0[0], e0[1] + 120]);
  const vAfter = (await debug()).rollView;
  check((await notesOf()).length === 2 && vAfter.top !== vBefore.top, `dragging empty space scrolls without adding notes (top ${vBefore.top.toFixed(1)} -> ${vAfter.top.toFixed(1)})`);
  // Pinch: two fingers spreading zoom time in.
  const pc = await evaluate("(() => { const b = document.getElementById('roll').getBoundingClientRect(); return [b.x + b.width / 2 + 22, b.y + b.height / 2]; })()");
  await touch('touchStart', [{ id: 1, x: pc[0] - 40, y: pc[1] }]);
  await touch('touchStart', [{ id: 1, x: pc[0] - 40, y: pc[1] }, { id: 2, x: pc[0] + 40, y: pc[1] }]);
  for (let k = 1; k <= 6; k++) {
    await touch('touchMove', [{ id: 1, x: pc[0] - 40 - 15 * k, y: pc[1] }, { id: 2, x: pc[0] + 40 + 15 * k, y: pc[1] }]);
    await sleep(20);
  }
  await touch('touchEnd', []);
  await sleep(150);
  const zoomed = (await debug()).rollView;
  check(zoomed.tpp < vAfter.tpp * 0.7 && (await notesOf()).length === 2, `a pinch zooms time (${vAfter.tpp.toFixed(1)} -> ${zoomed.tpp.toFixed(1)} ticks/px)`);
  await inMenu('rmore', 'fit');

  // Play: one note on beat 3 (1 s in at 120 bpm): silence before it, sound after it.
  await tapEl('rmore');
  await sleep(150);
  await tapEl('clear');
  check((await evaluate("document.getElementById('clear').textContent")).startsWith('Sure'), 'Clear asks first');
  await tapEl('clear');
  await tapEl('rclose');
  check((await notesOf()).length === 0, 'Clear (asked twice) empties the pattern');
  for (const [t, p] of [[1920, 60], [2880, 64], [3840, 67], [4800, 72], [5760, 67], [6720, 64]]) {
    c = await cell(t, p, 60);
    await tap(c[0], c[1]);
  }
  await sleep(1200);
  await evaluate('window.pocket.resetHeard()');
  await tapEl('play');
  await sleep(650);
  const early = (await debug()).heard;
  await evaluate('window.pocket.resetHeard()');
  await sleep(800);
  d = await debug();
  check(d.playing && early < 0.003 && d.heard > 0.01, `the pattern plays in time: silent before beat 3 (${early.toFixed(4)}), sounding after (${d.heard.toFixed(3)})`);
  check(d.tick !== null && d.tick > 960, `the playhead moves (${d.tick && d.tick.toFixed(0)})`);
  if (shots) {
    await sleep(500);
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'roll-390x844.png'), Buffer.from(data, 'base64'));
  }
  // The browser and Edit sheets work while it plays.
  await tapEl('pname');
  await tapSel('#blist .brow', 3);
  await sleep(500);
  d = await debug();
  check(d.playing && d.presetIndex === (d.list[3] ?? 3), `loading a preset while the pattern plays (${d.preset}): it keeps playing`);
  await tapEl('bclose');
  await tapEl('play');
  await sleep(300);
  check(!(await debug()).playing, 'Stop stops it');
  await sleep(1500);
  await evaluate('window.pocket.resetHeard()');
  await sleep(400);
  check((await debug()).heard < 0.003, `and nothing keeps sounding (${(await debug()).heard.toFixed(4)})`);

  // Record from the keys: Rec from stopped counts in a bar, then what is played is written.
  const countBefore = (await notesOf()).length;
  await tapEl('rec');
  await sleep(300);
  check(!(await evaluate("document.getElementById('countin').hidden")), 'Rec from stopped counts in');
  await sleep(2200);
  const kc = await lowestC();
  const kp = await keyPoint(kc + 2);
  await touch('touchStart', [{ id: 4, x: kp[0], y: kp[1] }]);
  await sleep(300);
  await touch('touchEnd', []);
  await sleep(600);
  await tapEl('play');
  await sleep(400);
  const recNotes = (await debug()).notes;
  check(recNotes.length === countBefore + 1 && recNotes.some((n) => n[2] === kc + 2), `a key played while recording is written into the pattern (${recNotes.map((n) => n.join(','))})`);
  const recorded = recNotes.find((n) => n[2] === kc + 2);
  check(recorded && recorded[0] % 240 === 0, `quantized to the grid (start ${recorded && recorded[0]})`);
  await tapEl('rec');
  check(!(await debug()).armed, 'Rec off');

  // --- a tidy portrait: at most three rows above the roll, none wrapping ---
  const shot = async (name) => {
    if (!shots) return;
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, name), Buffer.from(data, 'base64'));
  };
  const rowsOk = (ids) =>
    evaluate(`(${JSON.stringify(ids)}).map((id) => { const el = document.getElementById(id); if (!el || el.offsetParent === null) return [id, 'hidden'];
      const kids = [...el.children].filter((k) => k.offsetParent !== null && getComputedStyle(k).display !== 'none');
      const tops = new Set(kids.map((k) => Math.round(k.getBoundingClientRect().top)));
      const r = el.getBoundingClientRect(); const right = Math.max(...kids.map((k) => k.getBoundingClientRect().right));
      return [id, tops.size === 1 && el.scrollWidth <= el.clientWidth + 1 && right <= r.right + 1 ? 'ok' : 'wraps ' + tops.size + ' ' + el.scrollWidth + '/' + el.clientWidth]; })`);
  for (const [w, h] of [[360, 780], [390, 844], [412, 800]]) {
    await phone(w, h);
    await sleep(500);
    const rows = await rowsOk(['top', 'transport', 'editbar']);
    check(rows.every(([, r]) => r === 'ok'), `${w}px roll view: no control row wraps (${rows.map((r) => r.join(' ')).join(', ')})`);
    const above = await evaluate(`(() => { const app = document.getElementById('app').getBoundingClientRect(); const box = document.getElementById('rollbox').getBoundingClientRect();
      const tops = new Set(['top', 'transport', 'editbar'].map((id) => Math.round(document.getElementById(id).getBoundingClientRect().top)));
      return { rows: tops.size, px: box.top - app.top }; })()`);
    check(above.rows === 3 && above.px < 160, `${w}px: three rows above the roll (${above.rows} rows, ${above.px.toFixed(0)} px)`);
    const v = (await debug()).rollView;
    check(v.row >= 16, `${w}px: finger-sized pitch rows (${v.row.toFixed(1)} px)`);
    if (w === 412) await shot('tidy-roll-412x800.png');
  }
  await tapEl('view');
  await sleep(300);
  for (const [w, h] of [[360, 780], [390, 844], [412, 800]]) {
    await phone(w, h);
    await sleep(500);
    // The keys view has the layer strip as its third row (it scrolls sideways past a few layers).
    const rows = await rowsOk(['top', 'layerstrip', 'transport']);
    check(rows.every(([, r]) => r === 'ok'), `${w}px keys view: no control row wraps (${rows.map((r) => r.join(' ')).join(', ')})`);
    const kbTop = await evaluate("document.getElementById('kbwrap').getBoundingClientRect().top");
    check(kbTop < 150, `${w}px: the keys start right under the three rows (${kbTop.toFixed(0)} px)`);
    if (w === 412) {
      await shot('tidy-keys-412x800.png');
      await tapEl('menu');
      await sleep(300);
      check(!(await evaluate("document.getElementById('menupane').hidden")), 'the "…" menu opens');
      await shot('tidy-menu-412x800.png');
      await tapEl('mclose');
    }
  }
  await tapEl('view');
  await sleep(300);

  // Landscape: the roll takes the keys' place.
  await phone(844, 390);
  await sleep(500);
  const kbShown = await evaluate("getComputedStyle(document.getElementById('kbwrap')).display !== 'none'");
  check(!kbShown && (await debug()).view === 'roll', 'landscape: the roll in place of the keys');
  await inMenu('rmore', 'fit');
  await tapEl('play');
  await sleep(1300);
  if (shots) {
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, 'roll-844x390.png'), Buffer.from(data, 'base64'));
    writeFileSync(join(shots, 'tidy-roll-844x390.png'), Buffer.from(data, 'base64'));
  }
  await tapEl('play');
  await tapEl('view');
  check((await debug()).view === 'keys', 'Keys brings the keys back');
  // --- sending to the desktop, and ideas ---
  const downloads = mkdtempSync(join(tmpdir(), 'pocket-dl-'));
  await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: downloads });
  const waitFile = async (ext) => {
    for (let k = 0; k < 50; k++) {
      const f = readdirSync(downloads).find((n) => n.endsWith(ext));
      if (f) return join(downloads, f);
      await sleep(100);
    }
    return null;
  };
  // A quick-edit change first: it goes with the layer, into the export and through a reload.
  await tapEl('edit');
  await sleep(200);
  const lvlIdx = (await debug()).controls.findIndex((c) => c.key === 'level');
  const lvlT = await evaluate(`(() => { const r = document.querySelectorAll('#elist .strack')[${lvlIdx}]; r.scrollIntoView({ block: 'nearest' }); const b = r.getBoundingClientRect(); return [b.x, b.y + b.height / 2, b.width]; })()`);
  await tap(lvlT[0] + lvlT[2] * 0.4, lvlT[1]);
  await sleep(200);
  const editedLevel = (await debug()).controls.find((c) => c.key === 'level');
  await tapEl('eclose');
  await tapEl('menu');
  await sleep(200);
  check((await debug()).idea === 'Idea 1', `the pattern from before ideas is the first idea (${(await debug()).idea})`);
  await tapEl('sendfd');
  const sessionFile = await waitFile('.fdawm');
  check(!!sessionFile, `Send to FreeDAWm hands over a .fdawm file (${sessionFile && sessionFile.split('/').pop()})`);
  if (sessionFile) {
    const sess = JSON.parse(readFileSync(sessionFile, 'utf8'));
    const tr = sess.tracks.filter((t) => t.kind === 'Instrument' || t.kind === 'instrument');
    const d0 = await debug();
    check(sess.format_version >= 3 && tr.length === 1, `a FreeDAWm session (format ${sess.format_version}) with one instrument track (${sess.tracks.length} tracks)`);
    const ins = tr[0] && tr[0].instrument;
    check(ins && ins.preset === d0.preset && Math.abs(ins.params.level - parseFloat(editedLevel.value)) < 0.06, `its instrument is the preset with the slider change (${ins && ins.preset}, level ${ins && ins.params.level.toFixed(2)} vs ${editedLevel.value})`);
    if (shots) {
      mkdirSync(join(shots, 'export-example'), { recursive: true });
      copyFileSync(sessionFile, join(shots, 'export-example', sessionFile.split('/').pop()));
    }
  }
  await tapEl('sendmid');
  const midiFile = await waitFile('.mid');
  check(!!midiFile && readFileSync(midiFile).subarray(0, 4).toString() === 'MThd', 'Export MIDI file hands over a standard MIDI file');
  if (shots) await (async () => { const { data } = await page('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, 'export-menu-412x800.png'), Buffer.from(data, 'base64')); })();
  // Ideas: a new one starts empty, rename, duplicate, back to the first, delete (asked).
  const firstNotes = await notesOf();
  await tapEl('ideanew');
  await sleep(300);
  d = await debug();
  check(d.ideas.length === 2 && d.notes.length === 0, `New starts an empty idea (${d.ideas})`);
  await tapEl('ideaname');
  await evaluate("(() => { const n = document.getElementById('ideaname'); n.value = 'Sketch B'; n.dispatchEvent(new Event('change')); })()");
  await tapEl('ideadup');
  await sleep(300);
  d = await debug();
  check(d.ideas.join('|') === 'Idea 1|Sketch B|Sketch B copy' && d.idea === 'Sketch B copy', `rename and duplicate (${d.ideas})`);
  await tapSel('#idealist button', 0);
  await sleep(400);
  check(JSON.stringify(await notesOf()) === JSON.stringify(firstNotes), 'opening the first idea brings its notes back');
  await tapSel('#idealist button', 2);
  await sleep(300);
  await tapEl('ideadel');
  check((await debug()).ideas.length === 3, 'Delete asks first');
  await tapEl('ideadel');
  await sleep(300);
  check((await debug()).ideas.length === 2, `then deletes (${(await debug()).ideas})`);
  await tapSel('#idealist button', 0);
  await sleep(300);
  await tapEl('mclose');
  rmSync(downloads, { recursive: true, force: true });
  const kept = await notesOf();

  // A reload keeps the pattern, its tempo and length.
  await page('Page.reload', {});
  await sleep(800);
  await until('the page reloads', async () => (await evaluate("!!(document.getElementById('start') && document.getElementById('start').classList.contains('ready') && window.pocket && window.pocket.debug().state === 'none')")));
  const reloaded = await notesOf();
  check(JSON.stringify(reloaded) === JSON.stringify(kept), `the pattern survives a reload (${kept.length} notes: ${kept} / ${reloaded})`);
  const lvlBack = (await debug()).controls.find((c) => c.key === 'level');
  check(lvlBack && lvlBack.value === editedLevel.value, `the slider change survives a reload (${lvlBack && lvlBack.value})`);
  check((await debug()).ideas.length === 2, 'and so do the ideas');
  await tap(422, 195);
  await until('the sound starts again', async () => (await debug()).state === 'running');
  await holdOne();

  // --- layers ---
  await phone(412, 800);
  await sleep(400);
  if ((await debug()).view !== 'keys') await tapEl('view');
  const lshot = async (name) => {
    if (!shots) return;
    const { data } = await page('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, name), Buffer.from(data, 'base64'));
  };
  check((await evaluate("document.querySelectorAll('#layerstrip .lchip').length")) === 2, 'the keys view shows the layer strip: one layer and +');
  await tapSel('#layerstrip .lchip', 1);
  await sleep(200);
  check((await evaluate("[...document.querySelectorAll('#layerstrip .lchip')].map((b) => b.textContent).join(',')")).includes('+ Synth,+ Audio'), '+ offers a synth or an audio layer');
  await tapSel('#layerstrip .lchip', 1);
  await sleep(500);
  d = await debug();
  check(d.layerList.length === 2 && d.current === 1, `+ Synth adds a layer and selects it (${d.layerList.length} layers, current ${d.current})`);
  check((await evaluate("document.getElementById('synth').textContent")).includes('2/2'), 'the header chip says which layer');
  // Its own synth: Cicada, through the Layers sheet.
  await tapEl('synth');
  await sleep(200);
  check(!(await evaluate("document.getElementById('layerpane').hidden")), 'the header chip opens the Layers sheet');
  await tapEl('layersynth');
  await sleep(150);
  await tapSel('#synths button', 1);
  await sleep(600);
  d = await debug();
  check(d.layerList[1].synth === 1 && d.layerList[0].synth !== 1 && d.synth === 'Cicada', `the selected layer gets its own synth (${d.layerList.map((l) => l.synth)})`);
  // Its synth is kept: stepping Cicada's presets and selecting the other layer and back build
  // nothing, so they cause no dropouts (making Cicada above may).
  await sleep(1500);
  const dropsAt = (await debug()).drops;
  for (let k = 0; k < 4; k++) {
    await tapEl('next');
    await sleep(350);
  }
  await tapSel('#layerstrip .lchip', 0);
  await sleep(400);
  await tapSel('#layerstrip .lchip', 1);
  await sleep(800);
  d = await debug();
  const stepDrops = d.drops && dropsAt ? d.drops.events - dropsAt.events : null;
  report.cicadaDropsStepAndSelect = stepDrops;
  check(stepDrops === 0 && d.current === 1 && d.synth === 'Cicada', `stepping Cicada presets and selecting layers cause no dropouts (${stepDrops})`);
  // The keys play the selected layer; record a note into it while the pattern plays.
  const before1 = d.layerList[1].notes;
  await tapEl('rec');
  await sleep(2400);
  // C4, near the first layer's notes (60–67), so the roll can frame both layers below.
  const kc1 = await lowestC();
  const kp1 = await keyPoint(kc1 <= 60 ? 72 : kc1 + 4);
  await touch('touchStart', [{ id: 4, x: kp1[0], y: kp1[1] }]);
  await sleep(300);
  await touch('touchEnd', []);
  await sleep(500);
  await tapEl('play');
  await tapEl('rec');
  await sleep(300);
  d = await debug();
  check(d.layerList[1].notes === before1 + 1 && d.layerList[0].notes === kept.length, `recording goes into the selected layer (${d.layerList.map((l) => l.notes)})`);
  await lshot('layers-keys-412x800.png');
  // Mute, solo, volume, duplicate, delete.
  await tapEl('synth');
  await sleep(200);
  await tapSel('#layerlist .lm', 0);
  d = await debug();
  check(d.layerList[0].mute && !d.layerList[1].mute, 'M mutes a layer');
  await tapSel('#layerlist .ls', 1);
  check((await debug()).layerList[1].solo, 'S solos one');
  await evaluate("(() => { const v = document.querySelectorAll('#layerlist .lvol')[1]; v.value = '-12'; v.dispatchEvent(new Event('input')); })()");
  check((await debug()).layerList[1].db === -12, 'the slider sets its volume');
  await tapSel('#layerlist .ldup', 1);
  await sleep(500);
  d = await debug();
  check(d.layerList.length === 3 && d.current === 2 && d.layerList[2].synth === 1 && d.layerList[2].notes === d.layerList[1].notes, `duplicate copies a layer (${d.layerList.length})`);
  await tapEl('synth');
  await sleep(200);
  await lshot('layers-sheet-412x800.png');
  await tapSel('#layerlist .ldel', 2);
  check((await debug()).layerList.length === 3, 'delete asks first');
  await tapSel('#layerlist .ldel', 2);
  await sleep(400);
  d = await debug();
  check(d.layerList.length === 2 && d.current === 1, `then deletes (${d.layerList.length}, current ${d.current})`);
  await tapSel('#layerlist .ls', 1);
  await tapSel('#layerlist .lm', 0);
  await tapEl('lclose');
  // Both layers play together.
  await evaluate('window.pocket.resetHeard()');
  await tapEl('play');
  await sleep(4200);
  d = await debug();
  check(d.heard > 0.01, `the layers play together (peak ${d.heard.toFixed(3)})`);
  await tapEl('play');
  // The roll edits the selected layer, the other's notes faint behind.
  await tapEl('view');
  await sleep(400);
  await inMenu('rmore', 'fit');
  await sleep(200);
  await lshot('layers-roll-412x800.png');
  check((await evaluate("document.getElementById('ghosts').getAttribute('aria-pressed')")) === 'true', 'the other layers show faintly (on by default)');
  await tapEl('view');
  // Send to FreeDAWm: one track per layer.
  const dl2 = mkdtempSync(join(tmpdir(), 'pocket-dl2-'));
  await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: dl2 });
  await tapEl('menu');
  await sleep(200);
  await tapEl('sendfd');
  let f2 = null;
  for (let k = 0; k < 50 && !f2; k++) {
    f2 = readdirSync(dl2).find((n) => n.endsWith('.fdawm'));
    await sleep(100);
  }
  await tapEl('mclose');
  if (f2) {
    const sess = JSON.parse(readFileSync(join(dl2, f2), 'utf8'));
    const tr = sess.tracks.filter((t) => t.instrument);
    check(tr.length === 2 && tr[1].instrument.plugin === 'wavetable_synth', `the export has a track per layer (${tr.map((t) => t.name + ':' + t.instrument.plugin)})`);
    if (shots) copyFileSync(join(dl2, f2), join(shots, 'export-example', 'two-layers.fdawm'));
  } else check(false, 'the two-layer export was handed over');
  rmSync(dl2, { recursive: true, force: true });

  // --- audio layers: recording from the microphone ---
  {
    await phone(412, 800);
    await sleep(300);
    if ((await debug()).view !== 'keys') await tapEl('view');
    const ashot = async (name) => {
      if (!shots) return;
      const { data } = await page('Page.captureScreenshot', { format: 'png' });
      writeFileSync(join(shots, name), Buffer.from(data, 'base64'));
    };
    const before = (await debug()).layerList.length;
    await tapSel('#layerstrip .lchip', before); // "+"
    await sleep(200);
    await tapSel('#layerstrip .lchip', before + 1); // "+ Audio"
    await sleep(500);
    d = await debug();
    const al = d.current;
    check(d.layerList.length === before + 1 && d.audio && d.audio.name === 'Audio 1', `+ Audio adds an audio layer and selects it (${JSON.stringify(d.audio)})`);
    check(await evaluate("document.body.classList.contains('audio') && document.getElementById('audiopane').offsetHeight > 200 && document.getElementById('kbwrap').offsetHeight === 0"), 'its pane takes the place of the keys');
    check((await evaluate("document.getElementById('edit').disabled && document.getElementById('prev').disabled")), 'presets and Edit are off for it');
    for (const [w, h] of [[360, 780], [390, 844], [412, 800]]) {
      await phone(w, h);
      await sleep(300);
      const rows = await evaluate(`[...document.querySelectorAll('#audiopane .bar, #top, #transport, #layerstrip')].map((el) => { const kids = [...el.children].filter((k) => k.offsetParent !== null);
        const mids = kids.map((k) => { const b = k.getBoundingClientRect(); return b.top + b.height / 2; });
        return Math.max(...mids) - Math.min(...mids) < 3 && el.scrollWidth <= el.clientWidth + 1; })`);
      check(rows.every(Boolean), `${w}px: no row of the audio pane wraps (${rows})`);
      const waveH = await evaluate("document.getElementById('wavebox').offsetHeight");
      check(waveH >= 90, `${w}px: the waveform has room (${waveH} px)`);
    }
    await ashot('audio-empty-360x780.png');
    await phone(412, 800);
    await sleep(300);

    // The microphone refused: a clear message, nothing recorded.
    let deniedWorked = false;
    try {
      await send('Browser.setPermission', { permission: { name: 'microphone' }, setting: 'denied', origin: url.replace(/\/$/, '') });
      deniedWorked = true;
    } catch (e) {
      report.micDenied = 'could not set the permission: ' + e.message;
    }
    if (deniedWorked) {
      await sleep(800);
      if ((await debug()).mic.on) await tapEl('micbtn'); // it opened by itself (already allowed): off first
      await sleep(300);
      await tapEl('micbtn');
      await sleep(800);
      d = await debug();
      report.micDenied = d.amsg;
      if (d.mic.on) {
        report.micDenied = 'the fake-UI flag let the microphone open anyway: the refusal message was not exercised';
        await tapEl('micbtn');
        await sleep(200);
      } else check(/refused/.test(d.amsg), `a refused microphone says how to allow it (${d.amsg})`);
      await send('Browser.setPermission', { permission: { name: 'microphone' }, setting: 'granted', origin: url.replace(/\/$/, '') });
    }
    // The fake microphone: its level shows.
    await sleep(500);
    if (!(await debug()).mic.on) await tapEl('micbtn');
    await sleep(1500);
    d = await debug();
    check(d.mic.on, `the microphone opens (${d.amsg || 'no message'}; settings ${JSON.stringify(d.mic.settings)})`);
    const mm = await evaluate('window.pocket.meterMax()');
    check(mm > 0.001, `its level reaches the meter (${mm.toFixed(3)})`);
    report.micSettings = d.mic.settings;
    // Calibrating with the fake microphone (a beep, not our clicks): it says it could not hear them.
    await tapEl('calib');
    await until('the calibration ends', async () => !(await evaluate("document.getElementById('calib').disabled")), 12000);
    d = await debug();
    check(d.cal.ms === null && d.cal.error, `calibration says when it cannot hear the clicks (${d.cal.error})`);
    // Through the check's loopback (the output fed back in, 80 ms later), it measures 80 ms.
    await evaluate('window.pocket.testLoopback(80)');
    await sleep(300);
    await tapEl('calib');
    await until('the calibration ends', async () => !(await evaluate("document.getElementById('calib').disabled")), 12000);
    d = await debug();
    check(d.cal.ms !== null && Math.abs(d.cal.ms - 80) < 1.5, `calibration finds the round trip (${d.cal.ms && d.cal.ms.toFixed(2)} ms for 80 ms)`);
    report.calLoopback80 = d.cal.ms;
    check(d.latency && d.latency.how === 'calibrated', 'and recording uses it');

    // Record through the loopback: the other layers come back through the "microphone" and must
    // line up with their notes. Stop in the middle of the third pass: two whole passes are kept.
    const recordPasses = async (passes, shot) => {
      d = await debug();
      const loopMs = (d.rollView.bars * 4 * 60000) / d.rollView.bpm;
      await tapEl('rec');
      const wait = loopMs * 0.25 + (4 * 60000) / d.rollView.bpm + loopMs * passes + 400;
      if (shot) {
        await sleep(wait - loopMs * 0.5);
        await ashot(shot);
        await sleep(loopMs * 0.5);
      } else await sleep(wait);
      await tapEl('play'); // Stop
      await until('the take is kept', async () => !(await debug()).rec.on && !/Recording/.test((await debug()).amsg), 8000);
      await sleep(500);
    };
    if ((await debug()).playing) await tapEl('play');
    check(!(await evaluate("document.getElementById('awarn').hidden")), 'recording with other layers heard warns to use headphones');
    await recordPasses(2, 'audio-recording-412x800.png');
    d = await debug();
    check(d.audio.take && d.audio.alternates.length === 1, `the last whole pass plays, the one before is an alternate (${d.amsg}; ${d.audio.alternates.length} alternates)`);
    let ti = await evaluate('window.pocket.takeInfo()');
    const first = await evaluate('window.pocket.firstNoteSample()');
    const expectN = Math.round(((d.rollView.bars * 4 * 60) / d.rollView.bpm) * d.sampleRate);
    check(ti && Math.abs(ti.frames - expectN) <= 1, `a take is one loop long (${ti && ti.frames} of ${expectN})`);
    const offMs = ((ti.onset - first) / d.sampleRate) * 1000;
    report.loopbackAlignMs80 = offMs;
    check(ti.onset >= 0 && Math.abs(offMs) < 6, `what was recorded lines up with the notes it heard (${offMs.toFixed(2)} ms off)`);
    await ashot('audio-take-412x800.png');
    // A different round trip, calibrated again: the take still lines up (the delay is taken off).
    await evaluate('window.pocket.testLoopback(150)');
    await tapEl('calib');
    await until('the calibration ends', async () => !(await evaluate("document.getElementById('calib').disabled")), 12000);
    d = await debug();
    check(d.cal.ms !== null && Math.abs(d.cal.ms - 150) < 1.5, `calibration follows a longer round trip (${d.cal.ms && d.cal.ms.toFixed(2)} ms)`);
    await recordPasses(1);
    ti = await evaluate('window.pocket.takeInfo()');
    const off2 = ((ti.onset - first) / d.sampleRate) * 1000;
    report.loopbackAlignMs150 = off2;
    check(Math.abs(off2) < 6 && Math.abs(off2 - offMs) < 1.5, `and the new take lines up the same (${off2.toFixed(2)} ms off)`);
    d = await debug();
    check(d.audio.alternates.length === 2, `the take before is kept as an alternate (${d.audio.alternates.length})`);
    // Stopped in the count-in: nothing kept, the take stays.
    const keptId = d.audio.take.id;
    await tapEl('rec');
    await sleep(600);
    await tapEl('play');
    await until('the recording ends', async () => !(await debug()).rec.on, 5000);
    await sleep(400);
    d = await debug();
    check(d.audio.take.id === keptId && /still there/.test(d.amsg), `a recording with no whole pass keeps the take (${d.amsg})`);
    // Failures, made to happen inside the page (the fake microphone always opens): the browser
    // refusing the microphone, finding none, an insecure page, and storage full while a take is
    // being kept. Each says so, and the take there was stays.
    {
      await evaluate("window.__gum = navigator.mediaDevices.getUserMedia; window.pocket.testLoopback(0)");
      if ((await debug()).mic.on) await tapEl('micbtn'); // the microphone off first
      for (const [name, want] of [['NotAllowedError', /refused.*Permissions/], ['NotFoundError', /No microphone/], ['NotReadableError', /busy/]]) {
        await evaluate(`navigator.mediaDevices.getUserMedia = () => Promise.reject(new DOMException('no', '${name}'))`);
        await tapEl('micbtn');
        await sleep(300);
        const dd = await debug();
        check(!dd.mic.on && want.test(dd.amsg), `${name}: "${dd.amsg}"`);
      }
      await tapEl('rec');
      await sleep(400);
      d = await debug();
      check(!d.rec.on && !d.playing && d.audio.take.id === keptId, 'Record without a microphone does not start, and the take stays');
      await evaluate("navigator.mediaDevices.getUserMedia = window.__gum");
      const insecure = await evaluate("(() => { try { Object.defineProperty(window, 'isSecureContext', { configurable: true, get: () => false }); return window.isSecureContext === false; } catch (_) { return false; } })()");
      if (insecure) {
        await tapEl('micbtn');
        await sleep(300);
        const dd = await debug();
        check(!dd.mic.on && /secure page.*https/.test(dd.amsg), `an insecure page: "${dd.amsg}"`);
        await evaluate("delete window.isSecureContext");
      } else report.insecure = 'could not pretend the page was insecure';
      await evaluate('window.pocket.testLoopback(150)');
      await evaluate("window.__write = FileSystemWritableFileStream.prototype.write; FileSystemWritableFileStream.prototype.write = function () { return Promise.reject(new DOMException('full', 'QuotaExceededError')); }");
      await recordPasses(1);
      d = await debug();
      check(d.audio.take.id === keptId && /storage for Pocket is full/.test(d.amsg) && /earlier take is still there/.test(d.amsg), `storage full: nothing lost (${d.amsg})`);
      await evaluate("FileSystemWritableFileStream.prototype.write = window.__write");
      const st2 = await evaluate('window.pocket.storedTakes()');
      check(st2.length === 3, `and no half-written file is left (${st2.length} stored)`);
    }
    // Mute other layers while recording: the loopback then hears nothing.
    await tapEl('muteothers');
    check(await evaluate("document.getElementById('awarn').hidden"), 'the warning goes when the others are muted for recording');
    await recordPasses(1);
    ti = await evaluate('window.pocket.takeInfo()');
    check(ti && ti.peak < 0.01, `with the others muted, they are not recorded (peak ${ti && ti.peak.toFixed(4)})`);
    d = await debug();
    check(d.layerList.every((l) => !l.mute), 'and they are heard again afterwards (the mutes were for the recording only)');
    await tapEl('muteothers');
    // Pick the earlier take back.
    await evaluate("(() => { const s = document.getElementById('takesel'); s.value = '1'; s.dispatchEvent(new Event('change')); })()");
    await sleep(400);
    ti = await evaluate('window.pocket.takeInfo()');
    check(ti && ti.peak > 0.05, `an alternate can be picked to play (peak ${ti && ti.peak.toFixed(3)})`);
    d = await debug();
    check(d.took[al] === ti.frames, `the audio thread has the picked take (${d.took[al]} samples)`);
    // Nudge and gain.
    for (let k = 0; k < 5; k++) await tapEl('nudgeup');
    await evaluate("(() => { const g = document.getElementById('again'); g.value = '-3'; g.dispatchEvent(new Event('input')); })()");
    d = await debug();
    check(d.audio.nudge_ms === 10 && d.audio.gain_db === -3, `nudge and gain are kept with the layer (${d.audio.nudge_ms} ms, ${d.audio.gain_db} dB)`);
    // Played back with the others: heard.
    await evaluate('window.pocket.testLoopback(0)');
    await evaluate('window.pocket.resetHeard()');
    await tapEl('play');
    await sleep(2500);
    await ashot('audio-playing-412x800.png');
    await tapEl('play');
    check((await debug()).heard > 0.02, 'the take plays with the pattern');

    // Kept across a reload (the takes are on the phone, not in the page).
    const stored = await evaluate('window.pocket.storedTakes()');
    d = await debug();
    const ids = [d.audio.take.id, ...d.audio.alternates.map((t) => t.id)];
    check(ids.every((id) => stored.includes(id)), `every take is stored (${d.store}: ${stored.length} files)`);
    await page('Page.reload', {});
    await sleep(800);
    await until('the page reloads', async () => !!(await evaluate("!!(window.pocket && document.getElementById('start').classList.contains('ready'))")));
    await tap(206, 400);
    await until('the sound starts again', async () => (await debug()).state === 'running');
    await sleep(1200);
    d = await debug();
    check(d.audio && d.audio.take && d.audio.take.id === ids[0] && d.took[al] > 0, `after a reload the audio layer and its take are back, in the audio thread too (${d.took[al]})`);
    report.storage = d.storage;

    // Send to FreeDAWm: a bundle with the recording.
    const dl3 = mkdtempSync(join(tmpdir(), 'pocket-dl3-'));
    await send('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: dl3 });
    await tapEl('menu');
    await sleep(300);
    await ashot('audio-menu-412x800.png');
    await tapEl('sendfd');
    let f3 = null;
    for (let k = 0; k < 80 && !f3; k++) {
      f3 = readdirSync(dl3).find((n) => n.endsWith('.fdawmz'));
      await sleep(100);
    }
    d = await debug();
    await tapEl('mclose');
    report.shareInfo = d.shareInfo;
    check(/Saved to Downloads: .*\.fdawmz/.test(d.toast), `a "saved to Downloads" note names the file (${d.toast})`);
    if (f3) {
      await sleep(300);
      const z = readFileSync(join(dl3, f3));
      // The zip's entries (stored, as the desktop writes them).
      const entries = {};
      for (let at = 0; at + 30 < z.length && z.readUInt32LE(at) === 0x04034b50; ) {
        const size = z.readUInt32LE(at + 18);
        const nl = z.readUInt16LE(at + 26);
        const xl = z.readUInt16LE(at + 28);
        const name = z.subarray(at + 30, at + 30 + nl).toString('utf8');
        entries[name] = z.subarray(at + 30 + nl + xl, at + 30 + nl + xl + size);
        at += 30 + nl + xl + size;
      }
      const names = Object.keys(entries);
      const sessName = names.find((n) => n.endsWith('.fdawm'));
      const wavs = names.filter((n) => n.startsWith('Audio Files/') && n.endsWith('.wav'));
      check(sessName && wavs.length === 1, `the bundle holds the session and the recording (${names})`);
      if (sessName) {
        const sess = JSON.parse(entries[sessName].toString('utf8'));
        const at = sess.tracks.find((t) => t.kind === 'Audio' || t.kind === 'audio');
        check(!!at && sess.sources.length === 1 && sess.sources[0].path === wavs[0], `with an audio track and its file (${at && at.name}, ${JSON.stringify(sess.sources.map((x) => x.path))})`);
      }
      if (shots) copyFileSync(join(dl3, f3), join(shots, 'export-example', 'audio-idea.fdawmz'));
      report.bundleBytes = z.length;
    } else check(false, 'the bundle was handed over');
    rmSync(dl3, { recursive: true, force: true });

    // Load: the audio layer copied to four, with the synth layers, playing.
    d = await debug();
    while ((await debug()).layerList.length < 6) {
      await tapEl('synth');
      await sleep(200);
      await tapSel('#layerlist .ldup', (await debug()).current);
      await sleep(400);
      await tapEl('lclose');
      await sleep(200);
    }
    await tapEl('play');
    await sleep(1200);
    await evaluate("document.getElementById('reset').click()");
    await sleep(2600);
    d = await debug();
    const stA = d.stats || {};
    const nAudio = d.layerList.filter((_, i) => d.audioLayers[i]).length;
    report.audioLoad = `${nAudio} audio + ${d.layerList.length - nAudio} synth layers: avg ${Math.round((stA.avg || 0) * 100)}% peak ${Math.round((stA.peak || 0) * 100)}% late ${stA.late}`;
    check(nAudio >= 4, `four audio layers play together (${report.audioLoad})`);
    await tapEl('play');

    // Deleting layers frees their audio once nothing holds it (copies share their takes).
    const held = (await debug()).audio.take.id;
    const audioIdx = () => debug().then((dd) => dd.audioLayers.map((a, i) => (a ? i : -1)).filter((i) => i >= 0));
    let list = await audioIdx();
    while (list.length > 1) {
      await tapEl('synth');
      await sleep(200);
      await tapSel('#layerlist .ldel', list[list.length - 1]);
      await tapSel('#layerlist .ldel', list[list.length - 1]);
      await sleep(500);
      await tapEl('lclose');
      list = await audioIdx();
    }
    check((await evaluate('window.pocket.storedTakes()')).includes(held), 'deleting copies keeps the audio the last one still plays');
    await tapEl('synth');
    await sleep(200);
    await tapSel('#layerlist .ldel', list[0]);
    await tapSel('#layerlist .ldel', list[0]);
    await sleep(800);
    await tapEl('lclose');
    await sleep(600);
    const left = await evaluate('window.pocket.storedTakes()');
    check(!ids.some((id) => left.includes(id)), `deleting the audio layer frees its takes (${left.length} files left)`);
    if ((await debug()).view !== 'keys') await tapEl('view');
  }

  // The load of 4 and 8 layers of each synth, an 8-note chord held on every layer (this
  // computer, not a phone).
  for (const synth of [0, 1, 2]) {
    for (const n of [4, 8]) {
      await evaluate(`window.pocket.loadTest(${synth}, ${n})`);
      await sleep(400);
      await tapEl('play');
      await sleep(1200);
      await evaluate("document.getElementById('reset').click()");
      await sleep(2600);
      d = await debug();
      const st8 = d.stats || {};
      report[`load_${['burley', 'cicada', 'steeple'][synth]}_${n}`] = `avg ${Math.round((st8.avg || 0) * 100)}% peak ${Math.round((st8.peak || 0) * 100)}% late ${st8.late} drops ${d.drops && d.dropBase ? d.drops.events - d.dropBase.events : '?'} heard ${d.heard.toFixed(2)}`;
      await tapEl('play');
      await sleep(300);
    }
  }
  check(Object.keys(report).filter((k) => k.startsWith('load_')).length === 6, 'the 4- and 8-layer loads were measured');

  // Full screen, where the browser has it.
  await tapEl('menu');
  await sleep(200);
  if (!(await evaluate("document.getElementById('fs').hidden"))) {
    await tapEl('fs');
    await sleep(500);
    const on = (await debug()).fullscreen;
    report.fullscreen = on ? 'entered' : 'the browser refused (headless)';
    if (on) {
      check(await evaluate("document.body.classList.contains('fs')"), 'full screen drops the status-bar margin');
      await tapEl('fs');
      await sleep(400);
      check(!(await debug()).fullscreen, 'the full-screen button leaves full screen again');
    }
  } else {
    report.fullscreen = 'button hidden: not offered by this browser';
  }

  const readout = await evaluate(
    "['r-delay','r-load','r-drop','r-rate','r-level','r-state'].map((id) => id + ': ' + document.getElementById(id).textContent + ' | ' + document.getElementById(id + '-s').textContent)",
  );
  console.log('     readout as shown:\n       ' + readout.join('\n       '));
  check(!readout.some((l) => l.includes('– |')), 'every readout field has a value');
  d = await debug();
  check(d.errors.length === 0, `the page reported no errors (${d.errors})`);
} catch (e) {
  check(false, 'the check ran to the end: ' + e.message);
}
check(errors.length === 0, `no console errors or exceptions${errors.length ? ':\n  ' + errors.join('\n  ') : ''}`);
console.log('     worklet stats (this computer, not a phone): ' + JSON.stringify(report));

try {
  await send('Browser.close');
} catch {
  /* already gone */
}
chrome.kill();
server.close();
try {
  rmSync(profile, { recursive: true, force: true });
} catch {
  /* Chrome may still hold it */
}
console.log(failures.length ? `${failures.length} check(s) failed` : 'all checks passed');
process.exit(failures.length ? 1 : 0);
