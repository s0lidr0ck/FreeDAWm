// FreeDAWm Pocket: the page. Loads our WebAssembly module once and uses it twice: here for the
// keyboard layout and preset names, and in the audio worklet (worklet.js) for the sound. No
// libraries, no frameworks.
'use strict';
(() => {
  const $ = (id) => document.getElementById(id);
  const cfg = document.body.dataset;
  const decoder = new TextDecoder();
  const kb = $('kb');

  let x = null; // this page's instance of the module
  let mod = null; // the compiled module, handed to the audio thread
  const st = {
    synth: 0,
    preset: 0,
    shift: 0,
    synths: [],
    ctx: null,
    node: null,
    analyser: null,
    abuf: null,
    starting: false,
    started: false,
    stats: null,
    statsAt: 0,
    wake: null,
    wakeMsg: 'not asked',
    dropBase: { events: 0, secs: 0 },
    heard: 0, // loudest sample the analyser saw (tests read it)
    switchMs: null,
    errors: [],
  };

  const text = (len) => decoder.decode(new Uint8Array(x.memory.buffer, x.text_ptr(), len));
  const presetCount = () => x.preset_count(st.synth);

  function say(go, msg, bad) {
    $('startgo').textContent = go;
    const m = $('startmsg');
    m.textContent = msg;
    m.classList.toggle('bad', !!bad);
  }

  function fail(e) {
    const msg = String((e && e.message) || e);
    st.errors.push(msg);
    $('start').hidden = false;
    $('start').classList.remove('ready');
    say('Something went wrong', msg, true);
  }

  // --- synth and preset ------------------------------------------------------------------------

  function buildSynths() {
    const box = $('synths');
    box.textContent = '';
    st.synths.forEach((name, i) => {
      const b = document.createElement('button');
      b.textContent = name;
      b.setAttribute('aria-pressed', String(i === st.synth));
      b.addEventListener('click', () => choose(i, 0));
      box.append(b);
    });
  }

  function showPreset() {
    const n = presetCount();
    $('ptitle').textContent = text(x.preset_name(st.synth, st.preset)) || '(no preset)';
    $('pnum').textContent = `${st.synths[st.synth]} · preset ${st.preset + 1} of ${n}`;
    [...$('synths').children].forEach((b, i) => b.setAttribute('aria-pressed', String(i === st.synth)));
  }

  function choose(synth, preset) {
    st.synth = synth;
    st.preset = preset;
    showPreset();
    letGoOfKeys();
    if (st.node) st.node.port.postMessage({ load: [synth, preset] });
    benchSoon();
  }

  // The load test: the same synth and preset rendering an 8-note chord here on the page, timed
  // with the page's fine clock (the audio thread only has whole milliseconds). It runs on the
  // page's thread, which a phone may put on a different core than the audio, so it is an estimate
  // of the audio thread's work, shown next to the live reading.
  let benchTimer = 0;
  function benchSoon() {
    if (!st.ctx) return;
    clearTimeout(benchTimer);
    st.bench = null;
    benchTimer = setTimeout(bench, 400);
  }
  function bench() {
    const rate = st.ctx.sampleRate;
    if (x.bench_prepare(rate, st.synth, st.preset) !== 1) return;
    x.bench_run(20); // the attack, and warm caches
    const blocks = Math.max(1, Math.round((0.3 * rate) / 128));
    const t0 = performance.now();
    x.bench_run(blocks);
    const spent = performance.now() - t0;
    x.bench_done();
    st.bench = spent / ((blocks * 128 * 1000) / rate);
  }

  $('prev').addEventListener('click', () => choose(st.synth, x.preset_step(st.synth, st.preset, -1)));
  $('next').addEventListener('click', () => choose(st.synth, x.preset_step(st.synth, st.preset, 1)));

  // --- keyboard ---------------------------------------------------------------------------------

  const keyEls = new Map(); // note -> element
  const fingers = new Map(); // pointerId -> note (-1: off the keys)
  const down = new Map(); // note -> fingers on it

  function noteName(n) {
    return ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'][n % 12] + (Math.floor(n / 12) - 1);
  }

  function layoutKeys() {
    if (!x) return;
    const r = kb.getBoundingClientRect();
    st.shift = x.clamp_shift(r.width, st.shift);
    const n = x.layout(r.width, r.height, st.shift);
    const f = new Float32Array(x.memory.buffer, x.keys_ptr(), n * 6).slice();
    kb.textContent = '';
    keyEls.clear();
    for (let i = 0; i < n; i++) {
      const [kx, ky, kw, kh, note, black] = f.subarray(i * 6, i * 6 + 6);
      const el = document.createElement('div');
      el.className = black ? 'key black' : 'key white';
      el.dataset.note = String(note);
      el.style.cssText = `left:${kx}px;top:${ky}px;width:${kw}px;height:${kh}px`;
      if (!black && note % 12 === 0) {
        const lab = document.createElement('span');
        lab.className = 'lab';
        lab.textContent = noteName(note);
        el.append(lab);
      }
      if (down.get(note)) el.classList.add('down');
      keyEls.set(note, el);
      kb.append(el);
    }
    $('range').textContent = text(x.range_name());
    $('octdn').disabled = x.clamp_shift(r.width, st.shift - 1) === st.shift;
    $('octup').disabled = x.clamp_shift(r.width, st.shift + 1) === st.shift;
  }

  function press(note) {
    if (note < 0) return;
    const c = (down.get(note) || 0) + 1;
    down.set(note, c);
    if (c === 1) {
      if (st.node) st.node.port.postMessage({ on: note });
      const el = keyEls.get(note);
      if (el) el.classList.add('down');
    }
  }

  function release(note) {
    const c = down.get(note) || 0;
    if (c <= 0) return;
    if (c === 1) {
      down.delete(note);
      if (st.node) st.node.port.postMessage({ off: note });
      const el = keyEls.get(note);
      if (el) el.classList.remove('down');
    } else down.set(note, c - 1);
  }

  // Fingers still down stay "on the keyboard" but sound nothing until they move to another key.
  function letGoOfKeys() {
    for (const id of fingers.keys()) fingers.set(id, -1);
    for (const note of down.keys()) {
      const el = keyEls.get(note);
      if (el) el.classList.remove('down');
    }
    down.clear();
    if (st.node) st.node.port.postMessage({ panic: 1 });
  }

  function noteAt(e) {
    const r = kb.getBoundingClientRect();
    return x.note_at(e.clientX - r.left, e.clientY - r.top);
  }

  kb.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    if (!x) return;
    try {
      kb.setPointerCapture(e.pointerId);
    } catch (_) {
      /* not every pointer can be captured */
    }
    const n = noteAt(e);
    fingers.set(e.pointerId, n);
    press(n);
  });
  kb.addEventListener('pointermove', (e) => {
    if (!fingers.has(e.pointerId)) return;
    const n = noteAt(e);
    const old = fingers.get(e.pointerId);
    if (n === old) return;
    fingers.set(e.pointerId, n);
    press(n); // the new key first: a slide is legato on a mono patch
    release(old);
  });
  const lift = (e) => {
    if (!fingers.has(e.pointerId)) return;
    release(fingers.get(e.pointerId));
    fingers.delete(e.pointerId);
  };
  kb.addEventListener('pointerup', lift);
  kb.addEventListener('pointercancel', lift);
  kb.addEventListener('lostpointercapture', lift);
  kb.addEventListener('contextmenu', (e) => e.preventDefault());

  $('octdn').addEventListener('click', () => {
    letGoOfKeys();
    st.shift -= 1;
    layoutKeys();
  });
  $('octup').addEventListener('click', () => {
    letGoOfKeys();
    st.shift += 1;
    layoutKeys();
  });
  new ResizeObserver(() => layoutKeys()).observe(kb);

  // --- audio --------------------------------------------------------------------------------------

  async function start() {
    if (st.starting || !mod) return;
    st.starting = true;
    try {
      if (!st.ctx) {
        // Made inside the tap: browsers only let sound start from a touch.
        const ctx = new AudioContext({ latencyHint: 'interactive' });
        st.ctx = ctx;
        const resumed = ctx.resume();
        say('Starting…', 'Starting the audio thread.');
        await ctx.audioWorklet.addModule(cfg.worklet);
        const node = new AudioWorkletNode(ctx, 'pocket', {
          numberOfInputs: 0,
          numberOfOutputs: 1,
          outputChannelCount: [2],
          processorOptions: { module: mod, synth: st.synth, preset: st.preset },
        });
        const ready = new Promise((ok, no) => {
          node.port.onmessage = (e) => {
            const m = e.data;
            if (m.ready !== undefined) {
              if (m.ready) ok();
              else no(new Error('The synth did not start in the audio thread: ' + m.error));
            } else onWorklet(m);
          };
        });
        node.onprocessorerror = () => fail('The audio thread stopped with an error.');
        const an = ctx.createAnalyser();
        an.fftSize = 2048;
        node.connect(an);
        an.connect(ctx.destination);
        st.node = node;
        st.analyser = an;
        st.abuf = new Float32Array(an.fftSize);
        ctx.onstatechange = showState;
        await ready;
        await resumed;
        benchSoon();
        setInterval(tick, 250);
        setInterval(listen, 50);
      } else {
        await st.ctx.resume();
      }
      st.started = true;
      if (st.ctx.state === 'running') $('start').hidden = true;
      keepAwake();
      showState();
    } catch (e) {
      fail(e);
    } finally {
      st.starting = false;
    }
  }

  // A click (not pointerdown): on a touch screen the browser counts the finger lifting as the gesture.
  $('start').addEventListener('click', start);

  function onWorklet(m) {
    if (m.loaded) {
      st.switchMs = m.ms;
      return;
    }
    st.stats = m;
    st.statsAt = performance.now();
  }

  function listen() {
    if (!st.analyser) return;
    st.analyser.getFloatTimeDomainData(st.abuf);
    let p = 0;
    for (let i = 0; i < st.abuf.length; i++) p = Math.max(p, Math.abs(st.abuf[i]));
    if (p > st.heard) st.heard = p;
  }

  async function keepAwake() {
    if (!('wakeLock' in navigator)) {
      st.wakeMsg = 'screen lock: not available';
      return;
    }
    if (st.wake && !st.wake.released) return;
    try {
      st.wake = await navigator.wakeLock.request('screen');
      st.wakeMsg = 'screen kept on';
      st.wake.addEventListener('release', () => {
        st.wakeMsg = 'screen may lock';
      });
    } catch (_) {
      st.wakeMsg = 'screen lock: refused';
    }
  }

  function showState() {
    if (!st.ctx || !st.started) return;
    if (st.ctx.state !== 'running') {
      $('start').hidden = false;
      $('start').classList.add('ready');
      say('Tap to resume', 'The sound was stopped (the page went to the background or the phone paused it).');
    } else {
      $('start').hidden = true;
    }
  }

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      letGoOfKeys();
      fingers.clear();
    } else if (st.ctx) {
      st.ctx.resume().catch(() => {});
      keepAwake();
    }
  });

  $('reset').addEventListener('click', () => {
    if (st.node) st.node.port.postMessage({ reset: 1 });
    const ps = st.ctx && st.ctx.playbackStats;
    if (ps) {
      st.dropBase = { events: ps.underrunEvents || 0, secs: ps.underrunDuration || 0 };
      if (typeof ps.resetLatency === 'function') ps.resetLatency();
    }
    st.stats = null;
    st.switchMs = null;
  });

  // --- the readout ---------------------------------------------------------------------------------

  const ms = (s) => (s * 1000).toFixed(1);
  const pct = (v) => Math.round(v * 100) + '%';
  const db = (v) => (v > 1e-6 ? (20 * Math.log10(v)).toFixed(1) : '-∞');

  function set(id, v, sub, cls) {
    const el = $(id);
    el.textContent = v;
    el.classList.remove('warn', 'bad');
    if (cls) el.classList.add(cls);
    if (sub !== undefined) $(id + '-s').textContent = sub;
  }

  function tick() {
    const ctx = st.ctx;
    if (!ctx) return;
    const base = ctx.baseLatency || 0;
    const outL = ctx.outputLatency || 0;
    const ps = ctx.playbackStats;
    const total = base + outL;
    let sub = `base ${ms(base)} + out ${ms(outL)}`;
    if (ps && typeof ps.averageLatency === 'number' && ps.averageLatency > 0) sub += ` · measured ${ms(ps.averageLatency)}`;
    set('r-delay', total > 0 ? `${ms(total)} ms` : 'not reported', sub);

    const rate = ctx.sampleRate;
    const s = st.stats;
    const quantum = (s && s.frames) || 128;
    const device = base > 0 ? `device ≈ ${Math.round(base * rate)}` : 'device ?';
    set('r-rate', `${(rate / 1000).toFixed(1)} kHz · ${quantum}`, `${ms(quantum / rate)} ms blocks · ${device}`);

    if (s) {
      const t = typeof st.bench === 'number' ? st.bench : 0;
      const cls = s.peak >= 0.9 || s.avg >= 0.7 || t >= 0.7 ? 'bad' : s.peak >= 0.6 || s.avg >= 0.4 || t >= 0.4 ? 'warn' : '';
      const b = typeof st.bench === 'number' ? pct(st.bench) : 'testing';
      set('r-load', `${pct(s.avg)} / ${pct(s.peak)}`, `8-note test ${b} · late blocks ${s.late}`, cls);
      set('r-level', `${db(s.level)} dB`, s.limitMax > 0.05 ? `limiter now ${s.limit.toFixed(1)}, most ${s.limitMax.toFixed(1)} dB` : 'limiter idle');
    }
    if (ps && typeof ps.underrunEvents === 'number') {
      const n = ps.underrunEvents - st.dropBase.events;
      const secs = (ps.underrunDuration || 0) - st.dropBase.secs;
      set('r-drop', String(n), `${ms(secs)} ms of silence filled in`, n > 0 ? 'bad' : '');
    } else {
      const late = s ? s.late : 0;
      set('r-drop', `≤ ${late}?`, 'browser does not count them; late blocks shown', late > 0 ? 'warn' : '');
    }
    const fresh = st.statsAt && performance.now() - st.statsAt < 1500;
    const state = ctx.state === 'running' ? (fresh ? 'running' : 'stalled') : ctx.state;
    const sw = st.switchMs === null ? '' : ` · last switch ${st.switchMs} ms`;
    set('r-state', state, st.wakeMsg + sw, state === 'running' ? '' : 'bad');
  }

  // --- start-up ------------------------------------------------------------------------------------

  async function boot() {
    if (!window.AudioContext || !window.AudioWorkletNode || !window.WebAssembly) {
      throw new Error('This browser cannot run the synth (it needs AudioWorklet and WebAssembly). Try Chrome.');
    }
    const resp = await fetch(cfg.wasm);
    if (!resp.ok) throw new Error(`Could not load the synth (${resp.status}).`);
    mod = await WebAssembly.compile(await resp.arrayBuffer());
    x = new WebAssembly.Instance(mod, {}).exports;
    st.synths = Array.from({ length: x.synth_count() }, (_, i) => text(x.synth_name(i)));
    buildSynths();
    showPreset();
    layoutKeys();
    $('start').classList.add('ready');
    say('Tap to start', 'Then play the keys. Use wired headphones or the speaker: Bluetooth adds its own delay.');
  }

  // For the automated browser check (and curious people): what the page sees.
  window.pocket = {
    debug: () => ({
      state: st.ctx ? st.ctx.state : 'none',
      started: st.started,
      synth: st.synths[st.synth],
      preset: x ? text(x.preset_name(st.synth, st.preset)) : '',
      presetIndex: st.preset,
      range: $('range').textContent,
      down: [...down.keys()].sort((a, b) => a - b),
      heard: st.heard,
      stats: st.stats,
      bench: st.bench,
      errors: st.errors.slice(),
      sampleRate: st.ctx ? st.ctx.sampleRate : 0,
    }),
    resetHeard: () => {
      st.heard = 0;
    },
  };

  boot().catch(fail);
})();
