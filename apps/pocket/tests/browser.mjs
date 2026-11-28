// FreeDAWm Pocket: the headless-Chrome check. Serves the built site, opens it in Chrome emulating
// a phone (touch, 390x844 portrait then 844x390 landscape), taps "Tap to start", plays chords
// and slides with several fingers on each synth, and checks that sound came out of the audio
// graph, the keys and presets respond, and nothing was logged as an error.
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
import { mkdtempSync, readFileSync, writeFileSync, mkdirSync, rmSync, existsSync } from 'node:fs';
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
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.wasm': 'application/wasm', '.json': 'application/json' };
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
  const flags = ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', '--disable-background-networking', '--disable-component-update', '--mute-audio', 'about:blank'];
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
  const r = await evaluate(`(() => { const b = document.getElementById(${JSON.stringify(id)}).getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
  await tap(r[0], r[1]);
}
// Where to put a finger on `note`: low on a white key, high on a black one.
async function keyPoint(note) {
  return evaluate(`(() => { const el = document.querySelector('.key[data-note="${note}"]'); if (!el) return null; const b = el.getBoundingClientRect();
    return [b.x + b.width / 2, b.y + b.height * (el.classList.contains('black') ? 0.5 : 0.85)]; })()`);
}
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
  await until('the page loads the synth', () => evaluate("document.getElementById('start').classList.contains('ready')"));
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
  check(d.range === 'C4–C5', `portrait shows one octave from middle C (${d.range})`);

  report.burley = (await playChord('Burley portrait', shots && join(shots, 'pocket-390x844.png')))?.stats;
  await until('Burley: the 8-note load test ran', async () => typeof (await debug()).bench === 'number');
  report.burleyTest8 = (await debug()).bench;

  const before = (await debug()).range;
  await tapEl('octup');
  check((await debug()).range === 'C5–C6', `Oct + moves the keys up (${before} -> ${(await debug()).range})`);
  await tapEl('octdn');
  await tapEl('octdn');
  check((await debug()).range === 'C3–C4', `Oct - moves them down (${(await debug()).range})`);
  await tapEl('octup');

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
  await playChord(`Burley "${d.preset}"`);

  for (const [i, name] of [[1, 'Cicada'], [2, 'Steeple']]) {
    await evaluate(`document.querySelectorAll('#synths button')[${i}].scrollIntoView()`);
    const r = await evaluate(`(() => { const b = document.querySelectorAll('#synths button')[${i}].getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
    await tap(r[0], r[1]);
    await sleep(500);
    d = await debug();
    check(d.synth === name && d.presetIndex === 0, `switch to ${name} (${d.synth}, ${d.preset})`);
    await evaluate("document.getElementById('reset').click()");
    report[name.toLowerCase()] = (await playChord(`${name} portrait`))?.stats;
    await until(`${name}: the 8-note load test ran`, async () => typeof (await debug()).bench === 'number');
    report[name.toLowerCase() + 'Test8'] = (await debug()).bench;
  }

  await phone(844, 390);
  await until('landscape relayout', async () => (await debug()).range === 'C3–C5');
  check((await debug()).range === 'C3–C5', 'landscape shows two octaves');
  await playChord('Steeple landscape', shots && join(shots, 'pocket-844x390.png'));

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
