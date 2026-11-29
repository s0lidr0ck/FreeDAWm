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
    mode: 0, // 0 honeycomb, 1 piano
    scope: -1, // the browser's list: -1 all, -2 favourites, else a group
    query: '',
    entries: 0,
    groups: [],
    controls: 0,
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
    // Dropouts count from the first note (start-up hiccups are not playing) or from Reset counts.
    dropBase: null,
    dropSince: 'first note',
    readoutOpen: true,
    readoutTouched: false, // the player opened or closed it: no more automatic closing
    heard: 0, // loudest sample the analyser saw (tests read it)
    switchMs: null,
    errors: [],
  };

  const text = (len) => decoder.decode(new Uint8Array(x.memory.buffer, x.text_ptr(), len));
  const presetCount = () => x.preset_count(st.synth);
  const store = {
    get(k) {
      try {
        return localStorage.getItem('pocket.' + k);
      } catch (_) {
        return null;
      }
    },
    set(k, v) {
      try {
        localStorage.setItem('pocket.' + k, v);
      } catch (_) {
        /* private window: not remembered */
      }
    },
  };
  st.mode = store.get('keys') === 'piano' ? 1 : 0;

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
      b.addEventListener('click', () => {
        if (i !== st.synth) choose(i, lastPreset(i));
      });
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
    const newSynth = synth !== st.synth;
    st.synth = synth;
    st.preset = preset;
    rememberPreset(synth, preset);
    showPreset();
    letGoOfKeys();
    if (st.node) st.node.port.postMessage({ load: [synth, preset] });
    benchSoon();
    if (newSynth) openBrowseData();
    // Loading a preset starts its quick edit afresh (the sliders show the preset again).
    st.controls = x.edit_open(synth, preset);
    if (isOpen('editor')) buildEditor();
    if (isOpen('browser')) (newSynth ? buildBrowser() : markCurrent());
  }

  // --- each synth's last preset, the favourites -----------------------------------------------------

  function lastPreset(synth) {
    let all = {};
    try {
      all = JSON.parse(store.get('last') || '{}') || {};
    } catch (_) {
      all = {};
    }
    const i = all[st.synths[synth]];
    return Number.isInteger(i) && i >= 0 && i < x.preset_count(synth) ? i : 0;
  }
  function rememberPreset(synth, preset) {
    let all = {};
    try {
      all = JSON.parse(store.get('last') || '{}') || {};
    } catch (_) {
      all = {};
    }
    all[st.synths[synth]] = preset;
    store.set('last', JSON.stringify(all));
  }
  // Favourites are kept by preset name, per synth (names stay put when presets are added).
  function favNames(synth) {
    try {
      const v = JSON.parse(store.get('fav.' + st.synths[synth]) || '[]');
      return Array.isArray(v) ? v : [];
    } catch (_) {
      return [];
    }
  }
  function isFav(i) {
    return favNames(st.synth).includes(entryText(i, 0));
  }
  function toggleFav(i) {
    const name = entryText(i, 0);
    const list = favNames(st.synth);
    const at = list.indexOf(name);
    if (at >= 0) list.splice(at, 1);
    else list.push(name);
    store.set('fav.' + st.synths[st.synth], JSON.stringify(list));
  }

  // --- the preset browser ---------------------------------------------------------------------------

  const entryText = (i, field) => text(x.entry_text(i, field));
  const encoder = new TextEncoder();
  function putInput(str) {
    const bytes = encoder.encode(str.slice(0, 200));
    const ptr = x.input_buf(bytes.length);
    if (ptr) new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
  }
  function openBrowseData() {
    st.entries = x.browse_open(st.synth);
    st.groups = Array.from({ length: x.group_count() }, (_, g) => text(x.group_name(g)));
    if (st.scope >= st.groups.length) st.scope = -1;
  }
  // The presets the list (and the arrows) go through: the scope and the search, with favourites.
  function filtered() {
    const n = st.entries;
    const names = favNames(st.synth);
    const ptr = x.fav_buf(n);
    if (ptr) {
      const flags = new Uint8Array(x.memory.buffer, ptr, n);
      for (let i = 0; i < n; i++) flags[i] = names.includes(entryText(i, 0)) ? 1 : 0;
    }
    putInput(st.query);
    const count = x.browse_filter(st.scope);
    return Array.from(new Uint32Array(x.memory.buffer, x.list_ptr(), count));
  }
  function stepPreset(delta) {
    filtered();
    const to = x.list_step(st.preset, delta);
    choose(st.synth, to >= 0 ? to : x.preset_step(st.synth, st.preset, delta));
  }

  function isOpen(pane) {
    return !$('sheet').hidden && !$(pane).hidden;
  }
  function openSheet(pane) {
    $('sheet').hidden = false;
    $('browser').hidden = pane !== 'browser';
    $('editor').hidden = pane !== 'editor';
    $('edit').setAttribute('aria-pressed', String(pane === 'editor'));
    if (pane === 'browser') buildBrowser(true);
    else buildEditor();
  }
  function closeSheet() {
    $('sheet').hidden = true;
    $('edit').setAttribute('aria-pressed', 'false');
    if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
  }

  function chip(label, scope) {
    const b = document.createElement('button');
    b.className = 'chip';
    b.textContent = label;
    b.setAttribute('aria-pressed', String(st.scope === scope));
    b.addEventListener('click', () => {
      st.scope = scope;
      buildBrowser();
    });
    return b;
  }

  function buildBrowser(scrollToCurrent) {
    $('bsynth').textContent = st.synths[st.synth];
    const chips = $('bgroups');
    chips.textContent = '';
    chips.append(chip('All', -1), chip('\u2605 Favourites', -2));
    st.groups.forEach((g, i) => chips.append(chip(g, i)));
    const list = $('blist');
    list.textContent = '';
    const shown = filtered();
    let lastHead = null;
    for (const i of shown) {
      // A heading wherever the group or tier changes, as in the desktop's preset menu.
      const head = (st.scope === -1 || st.scope === -2 || st.query ? entryText(i, 1) + ' \u00b7 ' : '') + (entryText(i, 2) || '');
      if (head && head !== lastHead) {
        const h = document.createElement('div');
        h.className = 'bhead';
        h.textContent = head;
        list.append(h);
      }
      lastHead = head;
      const row = document.createElement('div');
      row.className = 'brow';
      row.dataset.i = String(i);
      const star = document.createElement('button');
      star.className = 'star';
      star.setAttribute('aria-label', 'Favourite');
      const fav = isFav(i);
      star.setAttribute('aria-pressed', String(fav));
      star.textContent = fav ? '\u2605' : '\u2606';
      star.addEventListener('click', (e) => {
        e.stopPropagation();
        toggleFav(i);
        const on = isFav(i);
        star.setAttribute('aria-pressed', String(on));
        star.textContent = on ? '\u2605' : '\u2606';
        if (st.scope === -2) buildBrowser();
      });
      const body = document.createElement('div');
      body.className = 'bbody';
      const name = document.createElement('div');
      name.className = 'bname';
      name.textContent = entryText(i, 0);
      const desc = document.createElement('div');
      desc.className = 'bdesc';
      desc.textContent = entryText(i, 3);
      body.append(name, desc);
      row.append(star, body);
      row.addEventListener('click', () => choose(st.synth, i));
      list.append(row);
    }
    if (!shown.length) {
      const none = document.createElement('div');
      none.className = 'bnone';
      none.textContent = st.scope === -2 && !st.query ? 'No favourites yet: tap a star to add one.' : 'Nothing matches.';
      list.append(none);
    }
    markCurrent(scrollToCurrent);
  }
  function markCurrent(scroll) {
    for (const r of $('blist').querySelectorAll('.brow')) {
      const on = Number(r.dataset.i) === st.preset;
      r.classList.toggle('current', on);
      if (on && scroll) r.scrollIntoView({ block: 'center' });
    }
  }

  $('pname').addEventListener('click', () => openSheet('browser'));
  $('bclose').addEventListener('click', closeSheet);
  $('bsearch').addEventListener('input', (e) => {
    st.query = e.target.value;
    buildBrowser();
  });

  // --- quick edit ------------------------------------------------------------------------------------

  function sendChanges(n) {
    if (!n) return;
    const c = new Float32Array(x.memory.buffer, x.changes_ptr(), n * 2).slice();
    for (let k = 0; k < n; k++) {
      if (st.node) st.node.port.postMessage({ param: [st.synth, c[k * 2], c[k * 2 + 1]] });
    }
  }

  function buildEditor() {
    $('etitle').textContent = `${st.synths[st.synth]} \u00b7 ${text(x.preset_name(st.synth, st.preset))}`;
    const list = $('elist');
    list.textContent = '';
    const count = st.controls;
    for (let c = 0; c < count; c++) list.append(slider(c));
    if (!count) {
      const none = document.createElement('div');
      none.className = 'bnone';
      none.textContent = 'Nothing to edit here.';
      list.append(none);
    }
  }

  // A thumb-sized horizontal slider: the finger's place on the track is the value; the value shows
  // above the finger while dragging; a double tap puts the preset's value back.
  function slider(c) {
    const row = document.createElement('div');
    row.className = 'srow' + (text(x.control_text(c, 3)) === 'macro' ? ' macro' : '');
    row.dataset.key = text(x.control_text(c, 2));
    const top = document.createElement('div');
    top.className = 'stop';
    const label = document.createElement('span');
    label.className = 'slabel';
    label.textContent = text(x.control_text(c, 0));
    const val = document.createElement('span');
    val.className = 'sval';
    top.append(label, val);
    const track = document.createElement('div');
    track.className = 'strack';
    const fill = document.createElement('div');
    fill.className = 'sfill';
    const thumb = document.createElement('div');
    thumb.className = 'sthumb';
    const bubble = document.createElement('div');
    bubble.className = 'sbubble';
    track.append(fill, thumb, bubble);
    row.append(top, track);
    const show = () => {
      const pos = x.control_pos(c);
      const t = text(x.control_text(c, 1));
      val.textContent = t;
      bubble.textContent = t;
      fill.style.width = pos * 100 + '%';
      thumb.style.left = pos * 100 + '%';
      bubble.style.left = pos * 100 + '%';
    };
    const at = (e) => {
      const r = track.getBoundingClientRect();
      return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
    };
    let lastUp = 0;
    let lastX = 0;
    let dragging = false;
    track.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      if (performance.now() - lastUp < 350 && Math.abs(e.clientX - lastX) < 30) {
        sendChanges(x.control_reset(c));
        lastUp = 0;
        show();
        return;
      }
      dragging = true;
      try {
        track.setPointerCapture(e.pointerId);
      } catch (_) {
        /* not every pointer can be captured */
      }
      row.classList.add('dragging');
      sendChanges(x.control_set(c, at(e)));
      show();
    });
    track.addEventListener('pointermove', (e) => {
      if (!dragging) return;
      sendChanges(x.control_set(c, at(e)));
      show();
    });
    const end = (e) => {
      if (!dragging) return;
      dragging = false;
      row.classList.remove('dragging');
      lastUp = performance.now();
      lastX = e.clientX;
    };
    track.addEventListener('pointerup', end);
    track.addEventListener('pointercancel', end);
    show();
    return row;
  }

  $('edit').addEventListener('click', () => (isOpen('editor') ? closeSheet() : openSheet('editor')));
  $('eclose').addEventListener('click', closeSheet);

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
  // It waits while keys are held and works in short slices, so the page never hogs the
  // processor while you play.
  function bench() {
    if (down.size > 0) {
      benchTimer = setTimeout(bench, 500);
      return;
    }
    const rate = st.ctx.sampleRate;
    const synth = st.synth;
    const preset = st.preset;
    if (x.bench_prepare(rate, synth, preset) !== 1) return;
    x.bench_run(20); // the attack, and warm caches
    let left = Math.max(1, Math.round((0.3 * rate) / 128));
    const total = left;
    let spent = 0;
    const slice = () => {
      if (synth !== st.synth || preset !== st.preset) return x.bench_done();
      const n = Math.min(16, left);
      const t0 = performance.now();
      x.bench_run(n);
      spent += performance.now() - t0;
      left -= n;
      if (left > 0) {
        benchTimer = setTimeout(slice, 4);
        return;
      }
      x.bench_done();
      st.bench = spent / ((total * 128 * 1000) / rate);
    };
    slice();
  }

  // The arrows step within the browser's current group, favourites or search.
  $('prev').addEventListener('click', () => stepPreset(-1));
  $('next').addEventListener('click', () => stepPreset(1));

  // --- keyboard ---------------------------------------------------------------------------------

  const keyEls = new Map(); // note -> its elements (on the honeycomb a C can be on both banks)
  const fingers = new Map(); // pointerId -> note (-1: off the keys)
  const down = new Map(); // note -> fingers on it

  function noteName(n) {
    return ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'][n % 12] + (Math.floor(n / 12) - 1);
  }

  function layoutKeys() {
    if (!x) return;
    const r = kb.getBoundingClientRect();
    const n = x.layout(r.width, r.height, st.shift, st.mode);
    st.shift = x.layout_shift();
    const f = new Float32Array(x.memory.buffer, x.keys_ptr(), n * 6).slice();
    kb.textContent = '';
    kb.classList.toggle('honey', st.mode === 0);
    keyEls.clear();
    for (let i = 0; i < n; i++) {
      const [kx, ky, kw, kh, note, kind] = f.subarray(i * 6, i * 6 + 6);
      const bank = Math.floor(kind / 4);
      const black = kind % 2 === 1;
      const hex = kind % 4 >= 2;
      const el = document.createElement('div');
      el.className = (hex ? 'key hex ' : 'key ') + (black ? 'black' : 'white') + (bank % 2 ? ' odd' : '');
      el.dataset.note = String(note);
      // Hexagons are drawn a little smaller than their cell, so the gaps show; touches use the
      // whole cell (nearest centre).
      const g = hex ? 1.5 : 0;
      el.style.cssText = `left:${kx + g}px;top:${ky + g}px;width:${kw - 2 * g}px;height:${kh - 2 * g}px`;
      if (!black && note % 12 === 0) {
        const lab = document.createElement('span');
        lab.className = 'lab';
        lab.textContent = noteName(note);
        el.append(lab);
      }
      if (down.get(note)) el.classList.add('down');
      if (!keyEls.has(note)) keyEls.set(note, []);
      keyEls.get(note).push(el);
      kb.append(el);
    }
    $('range').textContent = text(x.range_name());
    $('octdn').disabled = x.clamp_shift(r.width, r.height, st.shift - 1, st.mode) === st.shift;
    $('octup').disabled = x.clamp_shift(r.width, r.height, st.shift + 1, st.mode) === st.shift;
    [...$('keymode').children].forEach((b, i) => b.setAttribute('aria-pressed', String(i === st.mode)));
  }

  function light(note, on) {
    for (const el of keyEls.get(note) || []) el.classList.toggle('down', on);
  }

  function press(note) {
    if (note < 0) return;
    const c = (down.get(note) || 0) + 1;
    down.set(note, c);
    if (c === 1) {
      if (st.node) st.node.port.postMessage({ on: note });
      light(note, true);
      firstNote();
    }
  }

  function release(note) {
    const c = down.get(note) || 0;
    if (c <= 0) return;
    if (c === 1) {
      down.delete(note);
      if (st.node) st.node.port.postMessage({ off: note });
      light(note, false);
    } else down.set(note, c - 1);
  }

  // Fingers still down stay "on the keyboard" but sound nothing until they move to another key.
  function letGoOfKeys() {
    for (const id of fingers.keys()) fingers.set(id, -1);
    for (const note of down.keys()) light(note, false);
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
    if (st.foldPending && fingers.size === 0) {
      st.foldPending = false;
      if (!st.readoutTouched) showReadout(false);
    }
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
  [...$('keymode').children].forEach((b, i) =>
    b.addEventListener('click', () => {
      if (st.mode === i) return;
      letGoOfKeys();
      st.mode = i;
      store.set('keys', i === 0 ? 'honeycomb' : 'piano');
      layoutKeys();
    }),
  );
  new ResizeObserver(() => layoutKeys()).observe(kb);

  // Full screen (hides the browser's bar), where the browser offers it.
  const fsButton = $('fs');
  const fsEl = () => document.fullscreenElement || document.webkitFullscreenElement || null;
  if (document.fullscreenEnabled || document.webkitFullscreenEnabled) fsButton.hidden = false;
  fsButton.addEventListener('click', () => {
    const d = document.documentElement;
    const go = fsEl()
      ? (document.exitFullscreen || document.webkitExitFullscreen).call(document)
      : (d.requestFullscreen || d.webkitRequestFullscreen).call(d, { navigationUI: 'hide' });
    Promise.resolve(go).catch(() => {});
  });
  const fsShow = () => {
    fsButton.setAttribute('aria-pressed', String(!!fsEl()));
    fsButton.title = fsEl() ? 'Leave full screen' : 'Full screen';
  };
  document.addEventListener('fullscreenchange', fsShow);
  document.addEventListener('webkitfullscreenchange', fsShow);

  // The readout folds to one line so the keys get the room; it folds by itself after the first
  // note (when the fingers lift) unless the player has opened or closed it.
  function showReadout(open) {
    st.readoutOpen = open;
    $('readout').classList.toggle('open', open);
    $('rsum').setAttribute('aria-expanded', String(open));
  }
  $('rsum').addEventListener('click', () => {
    st.readoutTouched = true;
    showReadout(!st.readoutOpen);
  });

  function dropCounts() {
    const ps = st.ctx && st.ctx.playbackStats;
    return ps && typeof ps.underrunEvents === 'number' ? { events: ps.underrunEvents, secs: ps.underrunDuration || 0 } : null;
  }

  function firstNote() {
    if (st.dropBase === null && st.ctx) {
      st.dropBase = dropCounts() || { events: 0, secs: 0 };
      // Folded once every finger is up: the keys move when the readout folds.
      st.foldPending = !st.readoutTouched;
    }
  }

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
    if (ps && typeof ps.resetLatency === 'function') ps.resetLatency();
    if (st.ctx) {
      st.dropBase = dropCounts() || { events: 0, secs: 0 };
      st.dropSince = 'reset';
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
    // Bluetooth headphones and speakers report their own long delay as output delay.
    const high = outL > 0.1;
    if (high) sub = 'high delay: Bluetooth? · ' + sub;
    set('r-delay', total > 0 ? `${ms(total)} ms` : 'not reported', sub, high ? 'warn' : '');
    const sum = [total > 0 ? `${Math.round(total * 1000)} ms` : 'delay ?'];
    if (high) sum.push('Bluetooth?');

    const rate = ctx.sampleRate;
    const s = st.stats;
    const quantum = (s && s.frames) || 128;
    const device = base > 0 ? `device ≈ ${Math.round(base * rate)}` : 'device ?';
    set('r-rate', `${(rate / 1000).toFixed(1)} kHz · ${quantum}`, `${ms(quantum / rate)} ms blocks · ${device}`);

    if (s) {
      const t = typeof st.bench === 'number' ? st.bench : 0;
      const cls = s.peak >= 0.9 || s.avg >= 0.7 || t >= 0.7 ? 'bad' : s.peak >= 0.6 || s.avg >= 0.4 || t >= 0.4 ? 'warn' : '';
      const b = typeof st.bench === 'number' ? pct(st.bench) : 'testing';
      const all = s.peakAll > s.peak + 0.005 ? ` · all-time ${pct(s.peakAll)}` : '';
      set('r-load', `${pct(s.avg)} / ${pct(s.peak)}`, `8-note test ${b} · late ${s.late}${all}`, cls);
      sum.push(`load ${pct(s.avg)}/${pct(s.peak)}`);
      set('r-level', `${db(s.level)} dB`, s.limitMax > 0.05 ? `limiter now ${s.limit.toFixed(1)}, most ${s.limitMax.toFixed(1)} dB` : 'limiter idle');
    }
    const now = dropCounts();
    if (now && st.dropBase === null) {
      set('r-drop', '–', 'counted from the first note', '');
    } else if (now) {
      const n = now.events - st.dropBase.events;
      const secs = now.secs - st.dropBase.secs;
      set('r-drop', String(n), `since ${st.dropSince} · ${ms(secs)} ms filled in`, n > 0 ? 'bad' : '');
      sum.push(`drops ${n}`);
    } else {
      const late = s ? s.late : 0;
      set('r-drop', `≤ ${late}?`, 'browser does not count them; late blocks shown', late > 0 ? 'warn' : '');
    }
    const fresh = st.statsAt && performance.now() - st.statsAt < 1500;
    const state = ctx.state === 'running' ? (fresh ? 'running' : 'stalled') : ctx.state;
    const sw = st.switchMs === null ? '' : ` · last switch ${st.switchMs} ms`;
    set('r-state', state, st.wakeMsg + sw, state === 'running' ? '' : 'bad');
    if (state !== 'running') sum.push(state);
    $('rsum-t').textContent = sum.join(' · ');
    $('rsum-t').classList.toggle('warn', high);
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
    st.preset = lastPreset(st.synth);
    openBrowseData();
    st.controls = x.edit_open(st.synth, st.preset);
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
      mode: st.mode === 0 ? 'honeycomb' : 'piano',
      fullscreen: !!fsEl(),
      browserOpen: isOpen('browser'),
      editorOpen: isOpen('editor'),
      scope: st.scope,
      list: x ? filtered() : [],
      favourites: x ? favNames(st.synth) : [],
      controls: x
        ? Array.from({ length: st.controls }, (_, c) => ({ key: text(x.control_text(c, 2)), label: text(x.control_text(c, 0)), value: text(x.control_text(c, 1)), pos: x.control_pos(c) }))
        : [],

      shift: st.shift,
      readoutOpen: st.readoutOpen,
      drops: dropCounts(),
      dropBase: st.dropBase,
      errors: st.errors.slice(),
      sampleRate: st.ctx ? st.ctx.sampleRate : 0,
    }),
    // The quick edit as a desktop-format preset (for the check; saving comes later).
    editJson: (name) => {
      putInput(name);
      return text(x.edit_json());
    },
    resetHeard: () => {
      st.heard = 0;
    },
  };

  boot().catch(fail);
})();
