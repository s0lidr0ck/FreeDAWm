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
// Where to put a finger on `note` (the `nth` key with that note: a C can be on both banks): the
// middle of a hexagon, low on a white piano key, high on a black one.
async function keyPoint(note, nth = 0) {
  return evaluate(`(() => { const el = document.querySelectorAll('.key[data-note="${note}"]')[${nth}]; if (!el) return null; const b = el.getBoundingClientRect();
    const f = el.classList.contains('hex') || el.classList.contains('black') ? 0.5 : 0.85;
    return [b.x + b.width / 2, b.y + b.height * f]; })()`);
}
// "C3–C5" moved by `k` octaves.
const moved = (range, k) => range.replace(/-?\d+/g, (o) => String(+o + k));
const HONEY_RANGES = ['C3–C5', 'C2–C6']; // two one-octave banks, two two-octave or four one-octave banks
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
  check(d.mode === 'honeycomb', `the honeycomb is the default (${d.mode})`);
  const hexes = await evaluate("document.querySelectorAll('.key.hex').length");
  check(HONEY_RANGES.includes(d.range) && (hexes === 26 || hexes === 52), `portrait: one-octave banks of 13 hexagons around middle C (${d.range}, ${hexes} keys)`);
  const hexW = await evaluate("Math.min(...[...document.querySelectorAll('.key.hex')].map((k) => k.getBoundingClientRect().width + 3))");
  check(hexW >= 46, `hexagons at least as wide as the old piano keys (${hexW.toFixed(1)} px)`);
  check(d.readoutOpen === true && d.dropBase === null, 'readout open and dropouts not counting before the first note');
  report.dropsBeforeFirstNote = d.drops;

  report.burley = (await playChord('Burley portrait', shots && join(shots, 'honey-390x844.png')))?.stats;
  d = await debug();
  check(d.readoutOpen === false, 'the readout folds to one line at the first note');
  check(d.dropBase !== null, 'dropouts count from the first note');
  check((await evaluate("document.getElementById('rsum-t').textContent")).includes('load'), 'the folded line shows delay and load');
  await tapEl('rsum');
  check((await debug()).readoutOpen === true, 'tapping the line opens the readout');
  await tapEl('rsum');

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
  const piano = await evaluate(`(() => { const b = document.querySelectorAll('#keymode button')[1].getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
  await tap(piano[0], piano[1]);
  d = await debug();
  check(d.mode === 'piano' && d.range === 'C4–C5', `Keys: Piano shows the piano strip (${d.mode}, ${d.range})`);
  await playChord('Burley piano', shots && join(shots, 'piano-390x844.png'));
  const honey = await evaluate(`(() => { const b = document.querySelectorAll('#keymode button')[0].getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
  await tap(honey[0], honey[1]);
  check((await debug()).mode === 'honeycomb', 'and back to the honeycomb');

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
    await evaluate(`document.querySelectorAll('#synths button')[${i}].scrollIntoView()`);
    const r = await evaluate(`(() => { const b = document.querySelectorAll('#synths button')[${i}].getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
    await tap(r[0], r[1]);
    await sleep(500);
    d = await debug();
    check(d.synth === name && d.presetIndex === 0, `switch to ${name} (${d.synth}, ${d.preset})`);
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

  // Landscape: the controls in a column at the left, the keys the whole height and larger than
  // in portrait.
  for (const [w, h] of [[800, 330], [844, 390], [915, 412]]) {
    await phone(w, h);
    await sleep(500);
    const g = await evaluate(`(() => { const kb = document.getElementById('kb').getBoundingClientRect();
      const side = document.getElementById('side').getBoundingClientRect();
      const hex = document.querySelector('.key.hex').getBoundingClientRect();
      return { kbH: kb.height, kbX: kb.x, sideW: side.width, sideBottom: side.bottom, hexW: hex.width + 3,
        n: document.querySelectorAll('.key.hex').length }; })()`);
    report[`land${w}x${h}`] = `${(await debug()).range}, ${g.n} keys, hexagons ${g.hexW.toFixed(0)} px (portrait ${portraitHex.toFixed(0)})`;
    check(g.kbH >= h - 20, `${w}x${h}: the keys get the whole height (${g.kbH.toFixed(0)} of ${h})`);
    check(g.kbX >= g.sideW && g.sideW <= 220, `${w}x${h}: the controls sit in a column at the left (${g.sideW.toFixed(0)} px)`);
    check(g.sideBottom <= h + 1, `${w}x${h}: the folded controls fit the height`);
    check(g.hexW > portraitHex * 1.2, `${w}x${h}: hexagons larger than in portrait (${g.hexW.toFixed(0)} vs ${portraitHex.toFixed(0)} px)`);
    await playChord(`Steeple landscape ${w}x${h}`, shots && join(shots, `land-${w}x${h}.png`));
  }

  // "Add to Home screen": the manifest and its icons are served.
  const manifest = await evaluate(`(async () => { const m = await (await fetch('manifest.webmanifest')).json();
    const icons = await Promise.all(m.icons.map(async (i) => (await fetch(i.src)).status));
    return { display: m.display, name: m.name, icons, linked: !!document.querySelector('link[rel=manifest]') }; })()`);
  check(manifest.linked && manifest.display === 'standalone' && manifest.name === 'FreeDAWm Pocket', `the web-app manifest (${JSON.stringify(manifest)})`);
  check(manifest.icons.length >= 3 && manifest.icons.every((c) => c === 200), 'its icons are there');

  // Full screen, where the browser has it.
  if (!(await evaluate("document.getElementById('fs').hidden"))) {
    await tapEl('fs');
    await sleep(500);
    const on = (await debug()).fullscreen;
    report.fullscreen = on ? 'entered' : 'the browser refused (headless)';
    if (on) {
      await tapEl('fs');
      await sleep(400);
      check(!(await debug()).fullscreen, 'the full-screen button leaves full screen again');
    }
  } else {
    report.fullscreen = 'button hidden: not offered by this browser';
  }
  await tapEl('rsum');

  const readout = await evaluate(
    "['r-delay','r-load','r-drop','r-rate','r-level','r-state'].map((id) => id + ': ' + document.getElementById(id).textContent + ' | ' + document.getElementById(id + '-s').textContent)",
  );
  console.log('     readout as shown:\n       ' + readout.join('\n       '));
  console.log('     folded line: ' + (await evaluate("document.getElementById('rsum-t').textContent")));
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
