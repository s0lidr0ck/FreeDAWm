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
    readoutTouched: true, // the readout lives in the "…" menu, always open there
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
        closeSheet();
        if (i !== st.synth) choose(i, lastPreset(i));
      });
      box.append(b);
    });
  }

  function showPreset() {
    if (x && curAudio()) {
      const a = audioOf(x.roll_current());
      $('ptitle').textContent = a.name || 'Audio';
      const t = a.take;
      $('pnum').textContent = t ? `take ${(t.frames / t.rate).toFixed(1)} s` + (a.alternates.length ? ` \u00b7 ${a.alternates.length + 1} takes` : '') : 'no take yet: press \u25cf to record';
      for (const id of ['prev', 'next', 'edit']) $(id).disabled = true;
      document.body.classList.add('audio');
      $('layersynth').hidden = true;
      showLayers();
      showAudio();
      return;
    }
    document.body.classList.remove('audio');
    for (const id of ['prev', 'next', 'edit']) $(id).disabled = false;
    $('layersynth').hidden = false;
    const n = presetCount();
    $('ptitle').textContent = text(x.preset_name(st.synth, st.preset)) || '(no preset)';
    $('pnum').textContent = `${st.preset + 1} of ${n}`;
    if (x) showLayers();
    [...$('synths').children].forEach((b, i) => b.setAttribute('aria-pressed', String(i === st.synth)));
  }

  function choose(synth, preset) {
    if (curAudio()) return;
    const newSynth = synth !== st.synth;
    st.synth = synth;
    st.preset = preset;
    rememberPreset(synth, preset);
    x.roll_layer_sound(x.roll_current(), synth, preset);
    savePatternSoon();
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
    const bytes = encoder.encode(str).subarray(0, 1 << 20); // the module takes at most 1 MB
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
    if (curAudio()) return;
    filtered();
    const to = x.list_step(st.preset, delta);
    choose(st.synth, to >= 0 ? to : x.preset_step(st.synth, st.preset, delta));
  }

  function isOpen(pane) {
    return !$('sheet').hidden && !$(pane).hidden;
  }
  const PANES = ['browser', 'editor', 'menupane', 'synthpane', 'rmorepane', 'layerpane'];
  function openSheet(pane) {
    $('sheet').hidden = false;
    for (const p of PANES) $(p).hidden = p !== pane;
    $('edit').setAttribute('aria-pressed', String(pane === 'editor'));
    $('menu').setAttribute('aria-pressed', String(pane === 'menupane'));
    if (pane === 'browser') buildBrowser(true);
    else if (pane === 'editor') buildEditor();
    else if (pane === 'menupane') {
      tick();
      showStorage();
    }
    else if (pane === 'layerpane') buildLayerList();
  }
  function closeSheet() {
    $('sheet').hidden = true;
    $('edit').setAttribute('aria-pressed', 'false');
    $('menu').setAttribute('aria-pressed', 'false');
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

  $('pname').addEventListener('click', () => openSheet(curAudio() ? 'layerpane' : 'browser'));
  $('synth').addEventListener('click', () => openSheet('layerpane'));
  $('menu').addEventListener('click', () => (isOpen('menupane') ? closeSheet() : openSheet('menupane')));
  $('rmore').addEventListener('click', () => (isOpen('rmorepane') ? closeSheet() : openSheet('rmorepane')));
  for (const id of ['mclose', 'sclose', 'rclose']) $(id).addEventListener('click', closeSheet);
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
      if (st.node) st.node.port.postMessage({ param: [x.roll_current(), st.synth, c[k * 2], c[k * 2 + 1]] });
    }
    x.edit_store();
    savePatternSoon();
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

  // One name for a note everywhere (the module's: the desktop's names, middle C = "C3").
  const nameCache = new Map();
  function noteName(n) {
    if (!nameCache.has(n)) nameCache.set(n, text(x.note_label(n)));
    return nameCache.get(n);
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
    if (st.node) st.node.port.postMessage({ keys_off: 1 });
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
    document.body.classList.toggle('fs', !!fsEl());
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
          // One mono input: the microphone, when recording (never connected otherwise).
          numberOfInputs: 1,
          channelCount: 1,
          channelCountMode: 'explicit',
          channelInterpretation: 'speakers',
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
        seqInit();
        benchSoon();
        if (curAudio()) maybeOpenMic();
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
    if (m.pos !== undefined) return onTransport(m);
    if (m.mic) return onMic(m);
    if (m.meter !== undefined) return onMeter(m.meter);
    if (m.zero !== undefined) return onZero(m.zero);
    if (m.cal_first !== undefined) {
      cal.first = m.cal_first;
      return;
    }
    if (m.capture_done) {
      const w = capWaiters.splice(0);
      for (const f of w) f();
      return;
    }
    if (m.took !== undefined) {
      st.took[m.took] = m.frames;
      return;
    }
    if (m.rec) return onRecorded(m.rec);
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
      if (rec.on) finishRecording();
      if (cal.on) cal.abort = true;
      closeMic();
      letGoOfKeys();
      if (st.node) st.node.port.postMessage({ panic: 1 });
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


  // --- the pattern: transport, piano roll, recording ---------------------------------------------
  //
  // The page keeps the pattern (in the module's Roll: the desktop's note format, 960 ticks a beat)
  // and sends it to the audio thread whenever it changes; the audio thread plays it on exact
  // samples. Gestures on the roll: tap an empty place to add a note (on the finger lifting, so a
  // scroll never adds one), tap a note to select it, double-tap to delete it, drag a note to move
  // it, drag its right edge to change its length, drag empty space to scroll, pinch to zoom.

  const roll = $('roll');
  const STRIP = 44; // the pitch strip at the roll's left, px
  const SLOP = 8; // px a finger may wander before a tap becomes a drag
  const seq = {
    playing: false,
    armed: false,
    view: 'keys',
    follow: true,
    pos: 0,
    frame: 0,
    posAt: 0,
    click: false,
    qrec: true,
    ghosts: true,
    dirty: false,
  };
  const rget = (f) => x.roll_get(f);
  const NAMES = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'];
  const isBlack = (p) => [1, 3, 6, 8, 10].includes(p % 12);

  // The middle of the keys' range (where an empty roll opens).
  function keysCentre() {
    const notes = [...document.querySelectorAll('.key')].map((k) => +k.dataset.note);
    return notes.length ? Math.round((Math.min(...notes) + Math.max(...notes)) / 2) : 60;
  }
  function notesNow() {
    const n = x.roll_notes();
    return new Float64Array(x.memory.buffer, x.roll_notes_ptr(), n * 4).slice();
  }
  // After every change: the audio thread gets the notes, the page redraws, the pattern is kept.
  function patternChanged() {
    sendPattern();
    drawRoll();
    showRollButtons();
    savePatternSoon();
  }
  function sendPattern() {
    if (!st.node) return;
    const n = x.roll_all();
    const notes = new Float64Array(x.memory.buffer, x.roll_notes_ptr(), n * 5).slice();
    st.node.port.postMessage({ pattern: notes, length: rget(5) }, [notes.buffer]);
  }
  let saveTimer = 0;
  function savePatternSoon() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(saveIdeaNow, 300);
  }
  function saveIdeaNow() {
    clearTimeout(saveTimer);
    const it = ideas.list.find((i) => i.id === ideas.cur);
    if (it) it.json = text(x.roll_json());
    store.set('ideas', JSON.stringify(ideas.list));
    store.set('idea', ideas.cur);
  }

  // --- ideas: several patterns kept on the phone -------------------------------------------------
  const ideas = { list: [], cur: null };
  const newId = () => Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
  function loadIdeas() {
    try {
      const l = JSON.parse(store.get('ideas') || '[]');
      ideas.list = Array.isArray(l) ? l.filter((i) => i && i.id) : [];
    } catch (_) {
      ideas.list = [];
    }
    if (!ideas.list.length) {
      // The one pattern kept before there were ideas becomes the first idea.
      ideas.list.push({ id: newId(), name: 'Idea 1', json: store.get('pattern') || null });
    }
    const cur = store.get('idea');
    ideas.cur = ideas.list.some((i) => i.id === cur) ? cur : ideas.list[0].id;
  }
  // Puts idea `id` into the roll and the sound: its layers, tempo, length and grid.
  function openIdea(id) {
    const it = ideas.list.find((i) => i.id === id);
    if (!it) return;
    ideas.cur = id;
    let r = 0;
    if (it.json) {
      putInput(it.json);
      r = x.roll_load();
    }
    if (r === 0) x.roll_new(st.synth, st.preset);
    if (r === 2) x.roll_layer_sound(0, st.synth, lastPreset(st.synth));
    applyIdea();
    saveIdeaNow();
  }
  // After an idea is loaded: the selected layer's sound and slider changes, the pattern, the
  // transport's settings, all shown and sent to the audio thread.
  function applyIdea() {
    const cur = x.roll_current();
    const synth = x.roll_layer_get(cur, 0);
    const preset = x.roll_layer_get(cur, 1);
    const newSynth = synth !== st.synth;
    st.synth = synth;
    st.preset = preset;
    if (newSynth && st.entries !== undefined) openBrowseData();
    showPreset();
    st.controls = x.edit_open(synth, preset);
    const changed = x.edit_restore();
    void changed;
    if (st.node) {
      letGoOfKeys();
      seqInit();
    }
    showLayers();
    $('bars').value = String(rget(0));
    $('bpm').value = String(Math.round(rget(1)));
    $('grid').value = String(rget(2));
    if (roll.width) {
      x.roll_resize(roll.clientWidth - STRIP, roll.clientHeight);
      x.roll_fit(keysCentre());
    }
    showRollButtons();
    drawRoll();
    showIdeas();
  }
  // --- layers --------------------------------------------------------------------------------------
  const lget = (i, f) => x.roll_layer_get(i, f);
  function layerColour(i, a) {
    return `rgba(${lget(i, 5)},${lget(i, 6)},${lget(i, 7)},${a})`;
  }
  function layerName(i) {
    if (isAudio(i)) return `Audio \u00b7 ${audioOf(i).name || ''}`;
    return `${st.synths[lget(i, 0)] || ''} · ${text(x.preset_name(lget(i, 0), lget(i, 1)))}`;
  }
  // The short label of a layer's chip.
  function layerLabel(i) {
    return isAudio(i) ? audioOf(i).name || 'Audio' : st.synths[lget(i, 0)] || '';
  }
  // What the audio thread gets for a layer's mix: an audio layer's take gain is added to its volume.
  function mixOf(i) {
    return [i, lget(i, 2) + (isAudio(i) ? lget(i, 11) : 0), lget(i, 3), lget(i, 4)];
  }
  // Every layer to the audio thread: sounds, mix, the slider changes of each; then the quick edit
  // back on the selected one.
  function syncLayers() {
    if (!st.node) return;
    const n = x.roll_layer_count();
    const cur = x.roll_current();
    const list = Array.from({ length: n }, (_, i) => [lget(i, 0), lget(i, 1), mixOf(i)[1], lget(i, 3) === 1, lget(i, 4) === 1, isAudio(i)]);
    st.node.port.postMessage({ layers: list, sel: cur });
    for (let i = 0; i < n; i++) {
      if (isAudio(i)) sendTake(i);
      else sendParams(i, list[i][0], x.edit_layer(i));
    }
    if (!isAudio(cur)) st.controls = x.edit_layer(cur);
  }
  function sendParams(layer, synth, n) {
    if (!n || !st.node) return;
    const c = new Float32Array(x.memory.buffer, x.changes_ptr(), n * 2).slice();
    for (let k = 0; k < n; k++) st.node.port.postMessage({ param: [layer, synth, c[k * 2], c[k * 2 + 1]] });
  }
  // Fingers lift from the keys' view of things (the audio thread lets go of the old layer's notes).
  function forgetFingers() {
    for (const id of fingers.keys()) fingers.set(id, -1);
    for (const note of down.keys()) light(note, false);
    down.clear();
  }
  // The roll, the keys, the preset, Edit and Record now act on layer `i`.
  function useLayer(i) {
    forgetFingers();
    if (isAudio(i)) {
      if (st.node) st.node.port.postMessage({ layer_select: i });
      if (isOpen('editor') || isOpen('browser') || isOpen('synthpane')) closeSheet();
      showPreset();
      showRollButtons();
      maybeOpenMic();
      return;
    }
    document.body.classList.remove('audio');
    const synth = lget(i, 0);
    const newSynth = synth !== st.synth;
    st.synth = synth;
    st.preset = lget(i, 1);
    if (newSynth) openBrowseData();
    showPreset();
    st.controls = x.edit_layer(i);
    if (st.node) st.node.port.postMessage({ layer_select: i });
    if (isOpen('editor')) buildEditor();
    showRollButtons();
    drawRoll();
    showLayers();
    benchSoon();
  }
  function selectLayer(i) {
    if (x.roll_layer_select(i)) {
      useLayer(i);
      savePatternSoon();
    }
  }
  function addAudioLayer() {
    const i = x.roll_layer_add_audio();
    if (i < 0) return;
    if (st.node) st.node.port.postMessage({ layer_add_audio: 1 });
    selectLayer(i);
    sendPattern();
    showLayers();
  }
  function addLayer() {
    const i = x.roll_layer_add(st.synth, 0);
    if (i < 0) return;
    if (st.node) {
      st.node.port.postMessage({ layer_add: [st.synth, 0] });
    }
    selectLayer(i);
    sendPattern();
  }
  function duplicateLayer(i) {
    const j = x.roll_layer_dup(i);
    if (j < 0) return;
    if (st.node) {
      if (isAudio(j)) {
        st.node.port.postMessage({ layer_add_audio: 1 });
        st.node.port.postMessage({ layer_mix: mixOf(j) });
        sendTake(j);
      } else {
        st.node.port.postMessage({ layer_add: [lget(j, 0), lget(j, 1)] });
        st.node.port.postMessage({ layer_mix: mixOf(j) });
        sendParams(j, lget(j, 0), x.edit_layer(j));
      }
    }
    selectLayer(j);
    sendPattern();
  }
  function removeLayer(i) {
    if (!x.roll_layer_remove(i)) return;
    if (st.node) st.node.port.postMessage({ layer_remove: i });
    useLayer(x.roll_current());
    sendPattern();
    saveIdeaNow();
    gcTakes();
  }
  function setMix(i, db, mute, solo) {
    x.roll_layer_mix(i, db, mute ? 1 : 0, solo ? 1 : 0);
    if (st.node) st.node.port.postMessage({ layer_mix: mixOf(i) });
    showLayers();
    savePatternSoon();
  }
  // The header's chip, the keys' strip and the Layers sheet.
  function showLayers() {
    if (!x) return;
    const n = x.roll_layer_count();
    const cur = x.roll_current();
    const chip = $('synth');
    chip.innerHTML = '';
    const dot = document.createElement('span');
    dot.className = 'ldot';
    dot.style.background = layerColour(cur, 1);
    chip.append(dot, document.createTextNode(isAudio(cur) ? 'Audio' : st.synths[st.synth] || ''));
    if (n > 1) {
      const sm = document.createElement('small');
      sm.textContent = ` ${cur + 1}/${n}`;
      chip.append(sm);
    }
    const strip = $('layerstrip');
    strip.textContent = '';
    for (let i = 0; i < n; i++) {
      const b = document.createElement('button');
      b.className = 'lchip' + (lget(i, 3) === 1 ? ' muted' : '');
      b.setAttribute('aria-pressed', String(i === cur));
      const d = document.createElement('span');
      d.className = 'ldot';
      d.style.background = layerColour(i, 1);
      b.append(d, document.createTextNode(layerLabel(i)));
      let held = 0;
      b.addEventListener('pointerdown', () => {
        held = setTimeout(() => {
          held = -1;
          openSheet('layerpane');
        }, 550);
      });
      b.addEventListener('pointerup', () => {
        if (held !== -1) clearTimeout(held);
      });
      b.addEventListener('click', () => {
        if (held === -1) return;
        selectLayer(i);
      });
      strip.append(b);
    }
    if (n < 8) {
      // "+" offers the two kinds of layer for a few seconds.
      const plus = document.createElement('button');
      plus.className = 'lchip add';
      plus.textContent = '+';
      plus.setAttribute('aria-label', 'Add a layer');
      plus.addEventListener('click', () => {
        const syn = document.createElement('button');
        syn.className = 'lchip add';
        syn.textContent = '+ Synth';
        syn.addEventListener('click', addLayer);
        const aud = document.createElement('button');
        aud.className = 'lchip add';
        aud.textContent = '+ Audio';
        aud.addEventListener('click', addAudioLayer);
        plus.replaceWith(syn, aud);
        aud.scrollIntoView({ inline: 'end', block: 'nearest' });
        setTimeout(() => {
          if (syn.isConnected) showLayers();
        }, 5000);
      });
      strip.append(plus);
    }
    if (isOpen('layerpane')) buildLayerList();
  }
  function buildLayerList() {
    const list = $('layerlist');
    list.textContent = '';
    const n = x.roll_layer_count();
    const cur = x.roll_current();
    for (let i = 0; i < n; i++) {
      const row = document.createElement('div');
      row.className = 'lrow' + (i === cur ? ' current' : '');
      const sw = document.createElement('span');
      sw.className = 'lswatch';
      sw.style.background = layerColour(i, 1);
      const name = document.createElement('button');
      name.className = 'lname';
      name.textContent = layerName(i);
      name.addEventListener('click', () => selectLayer(i));
      const m = document.createElement('button');
      m.textContent = 'M';
      m.className = 'lm';
      m.setAttribute('aria-pressed', String(lget(i, 3) === 1));
      m.setAttribute('aria-label', 'Mute');
      m.addEventListener('click', () => setMix(i, lget(i, 2), lget(i, 3) !== 1, lget(i, 4) === 1));
      const so = document.createElement('button');
      so.textContent = 'S';
      so.className = 'ls';
      so.setAttribute('aria-pressed', String(lget(i, 4) === 1));
      so.setAttribute('aria-label', 'Solo');
      so.addEventListener('click', () => setMix(i, lget(i, 2), lget(i, 3) === 1, lget(i, 4) !== 1));
      const vol = document.createElement('input');
      vol.type = 'range';
      vol.min = '-40';
      vol.max = '6';
      vol.step = '0.5';
      vol.value = String(lget(i, 2));
      vol.className = 'lvol';
      vol.setAttribute('aria-label', 'Volume');
      vol.addEventListener('input', () => {
        x.roll_layer_mix(i, Number(vol.value), lget(i, 3), lget(i, 4));
        if (st.node) st.node.port.postMessage({ layer_mix: mixOf(i) });
        savePatternSoon();
      });
      const dup = document.createElement('button');
      dup.textContent = '⧉';
      dup.setAttribute('aria-label', 'Duplicate');
      dup.className = 'ldup';
      dup.disabled = n >= 8;
      dup.addEventListener('click', () => duplicateLayer(i));
      const del = document.createElement('button');
      del.textContent = '✕';
      del.setAttribute('aria-label', 'Delete');
      del.className = 'ldel';
      del.disabled = n <= 1;
      del.addEventListener('click', () => {
        if (!del.classList.contains('sure')) {
          del.classList.add('sure');
          del.textContent = 'Sure?';
          setTimeout(() => {
            if (del.isConnected) {
              del.classList.remove('sure');
              del.textContent = '✕';
            }
          }, 3000);
          return;
        }
        removeLayer(i);
      });
      row.append(sw, name, m, so, vol, dup, del);
      list.append(row);
    }
    $('layeradd').disabled = n >= 8;
    $('layeraddaudio').disabled = n >= 8;
  }
  $('layeradd').addEventListener('click', addLayer);
  $('layeraddaudio').addEventListener('click', addAudioLayer);
  $('layersynth').addEventListener('click', () => openSheet('synthpane'));
  $('lclose').addEventListener('click', closeSheet);
  $('ghosts').addEventListener('click', () => {
    seq.ghosts = !seq.ghosts;
    $('ghosts').setAttribute('aria-pressed', String(seq.ghosts));
    savePrefs();
    drawRoll();
  });

  function showIdeas() {
    const it = ideas.list.find((i) => i.id === ideas.cur);
    const name = $('ideaname');
    if (document.activeElement !== name) name.value = it ? it.name : '';
    const box = $('idealist');
    box.textContent = '';
    for (const i of ideas.list) {
      const b = document.createElement('button');
      b.textContent = i.name || 'Untitled';
      b.setAttribute('aria-pressed', String(i.id === ideas.cur));
      b.addEventListener('click', () => {
        if (i.id === ideas.cur) return;
        saveIdeaNow();
        openIdea(i.id);
      });
      box.append(b);
    }
  }
  $('ideanew').addEventListener('click', () => {
    saveIdeaNow();
    const id = newId();
    ideas.list.push({ id, name: `Idea ${ideas.list.length + 1}`, json: null });
    openIdea(id);
  });
  $('ideadup').addEventListener('click', () => {
    saveIdeaNow();
    const it = ideas.list.find((i) => i.id === ideas.cur);
    const id = newId();
    ideas.list.push({ id, name: `${it ? it.name : 'Idea'} copy`, json: it ? it.json : null });
    openIdea(id);
  });
  $('ideaname').addEventListener('change', (e) => {
    const it = ideas.list.find((i) => i.id === ideas.cur);
    if (it) it.name = e.target.value.trim().slice(0, 60) || it.name;
    saveIdeaNow();
    showIdeas();
  });
  // Delete asks once, as Clear does.
  let delTimer = 0;
  $('ideadel').addEventListener('click', () => {
    const b = $('ideadel');
    if (!b.classList.contains('sure')) {
      b.classList.add('sure');
      b.textContent = 'Sure?';
      delTimer = setTimeout(() => {
        b.classList.remove('sure');
        b.textContent = 'Delete';
      }, 3000);
      return;
    }
    clearTimeout(delTimer);
    b.classList.remove('sure');
    b.textContent = 'Delete';
    ideas.list = ideas.list.filter((i) => i.id !== ideas.cur);
    if (!ideas.list.length) ideas.list.push({ id: newId(), name: 'Idea 1', json: null });
    openIdea(ideas.list[0].id);
    gcTakes();
  });

  // --- audio layers: storage, microphone, recording, calibration ---------------------------------
  const isAudio = (i) => !!x && x.roll_layer_get(i, 9) === 1;
  const curAudio = () => !!x && isAudio(x.roll_current());
  function audioOf(i) {
    try {
      return JSON.parse(text(x.roll_audio_json(i)) || 'null') || { name: '', take: null, alternates: [], nudge_ms: 0, gain_db: 0 };
    } catch (_) {
      return { name: '', take: null, alternates: [], nudge_ms: 0, gain_db: 0 };
    }
  }
  st.took = {};

  // Takes are kept on the phone, one file each (raw 32-bit float, mono), in the page's private
  // storage: the origin private file system where the browser has it, else IndexedDB.
  const takeStore = {
    kind: '',
    dirP: null,
    dbP: null,
    async init() {
      try {
        if (navigator.storage && navigator.storage.getDirectory && window.FileSystemFileHandle && 'createWritable' in FileSystemFileHandle.prototype) {
          await this.dir();
          this.kind = 'opfs';
          return;
        }
      } catch (_) {
        /* no OPFS here */
      }
      this.kind = window.indexedDB ? 'idb' : 'none';
    },
    dir() {
      if (!this.dirP) this.dirP = navigator.storage.getDirectory().then((root) => root.getDirectoryHandle('takes', { create: true }));
      return this.dirP;
    },
    db() {
      if (!this.dbP) {
        this.dbP = new Promise((ok, no) => {
          const r = indexedDB.open('pocket-takes', 1);
          r.onupgradeneeded = () => r.result.createObjectStore('takes');
          r.onsuccess = () => ok(r.result);
          r.onerror = () => no(r.error);
        });
      }
      return this.dbP;
    },
    async tx(mode, f) {
      const db = await this.db();
      return new Promise((ok, no) => {
        const t = db.transaction('takes', mode);
        const req = f(t.objectStore('takes'));
        t.oncomplete = () => ok(req && req.result);
        t.onerror = () => no(t.error);
        t.onabort = () => no(t.error);
      });
    },
    async put(id, data) {
      if (this.kind === 'opfs') {
        const dir = await this.dir();
        const fh = await dir.getFileHandle(id + '.f32', { create: true });
        try {
          const w = await fh.createWritable();
          try {
            await w.write(data);
            await w.close();
          } catch (e) {
            try {
              await w.abort();
            } catch (_) {
              /* already gone */
            }
            throw e;
          }
        } catch (e) {
          // No empty file left behind.
          try {
            await dir.removeEntry(id + '.f32');
          } catch (_) {
            /* not there */
          }
          throw e;
        }
      } else if (this.kind === 'idb') {
        await this.tx('readwrite', (os) => os.put(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength), id));
      } else throw new Error('This browser cannot keep recordings.');
    },
    async get(id) {
      try {
        if (this.kind === 'opfs') {
          const fh = await (await this.dir()).getFileHandle(id + '.f32');
          return new Float32Array(await (await fh.getFile()).arrayBuffer());
        }
        if (this.kind === 'idb') {
          const b = await this.tx('readonly', (os) => os.get(id));
          return b ? new Float32Array(b) : null;
        }
      } catch (_) {
        /* not there */
      }
      return null;
    },
    async del(id) {
      try {
        if (this.kind === 'opfs') await (await this.dir()).removeEntry(id + '.f32');
        else if (this.kind === 'idb') await this.tx('readwrite', (os) => os.delete(id));
      } catch (_) {
        /* not there */
      }
    },
    async list() {
      const ids = [];
      try {
        if (this.kind === 'opfs') {
          for await (const name of (await this.dir()).keys()) if (name.endsWith('.f32')) ids.push(name.slice(0, -4));
        } else if (this.kind === 'idb') {
          const keys = await this.tx('readonly', (os) => os.getAllKeys());
          for (const k of keys || []) ids.push(String(k));
        }
      } catch (_) {
        /* nothing listed */
      }
      return ids;
    },
  };
  const takeCache = new Map(); // id -> Float32Array (as recorded)
  async function getTake(id) {
    if (takeCache.has(id)) return takeCache.get(id);
    const d = await takeStore.get(id);
    if (d) {
      takeCache.set(id, d);
      if (takeCache.size > 12) takeCache.delete(takeCache.keys().next().value);
    }
    return d;
  }
  // Frees the audio of takes no idea holds any more (a layer, an idea or old alternates deleted).
  let gcBusy = false;
  async function gcTakes() {
    if (gcBusy || rec.on || rec.saving) return;
    gcBusy = true;
    try {
      saveIdeaNow();
      const held = new Set(JSON.parse(text(x.roll_take_ids()) || '[]'));
      for (const it of ideas.list) for (const m of String(it.json || '').matchAll(/"id":"(tk[0-9a-z]+)"/g)) held.add(m[1]);
      for (const id of await takeStore.list()) {
        if (!held.has(id)) {
          await takeStore.del(id);
          takeCache.delete(id);
        }
      }
    } finally {
      gcBusy = false;
      showStorage();
    }
  }
  async function showStorage() {
    let line = takeStore.kind === 'opfs' ? 'Recordings are kept in this browser’s private files' : takeStore.kind === 'idb' ? 'Recordings are kept in this browser’s database' : 'This browser cannot keep recordings';
    try {
      if (navigator.storage && navigator.storage.estimate) {
        const e = await navigator.storage.estimate();
        st.storage = { usage: e.usage || 0, quota: e.quota || 0 };
        line += `: Pocket uses ${(st.storage.usage / 1e6).toFixed(1)} MB of ${(st.storage.quota / 1e9).toFixed(1)} GB allowed`;
      }
      if (navigator.storage && navigator.storage.persisted) {
        st.persisted = await navigator.storage.persisted();
        line += st.persisted ? ' (kept: the browser will not clear it on its own).' : ' (the browser may clear it if the phone runs short of space).';
      }
    } catch (_) {
      /* no estimate */
    }
    $('storemsg').textContent = line;
  }
  // A take into the audio thread: at the context's rate, its nudge as a shift.
  async function sendTake(i) {
    if (!st.node || !isAudio(i)) return;
    const a = audioOf(i);
    st.node.port.postMessage({ shift: [i, shiftOf(a)] });
    if (!a.take) {
      st.node.port.postMessage({ take: { layer: i, data: new Float32Array(0), shift: 0 } });
      return;
    }
    const id = a.take.id;
    const d = await getTake(id);
    const now = isAudio(i) ? audioOf(i) : null;
    if (!d || !now || !now.take || now.take.id !== id) {
      if (!d) audioMsg('This take’s audio is missing on this phone (the browser may have cleared its storage).', true);
      return;
    }
    let data = d;
    const sr = st.ctx.sampleRate;
    if (a.take.rate !== sr) {
      const p = x.audio_buf(d.length);
      new Float32Array(x.memory.buffer, p, d.length).set(d);
      const n = x.audio_resample(a.take.rate, sr, d.length);
      data = new Float32Array(x.memory.buffer, x.audio_ptr(), n).slice();
    } else data = d.slice();
    st.node.port.postMessage({ take: { layer: i, data, shift: shiftOf(a) } }, [data.buffer]);
  }
  const shiftOf = (a) => Math.round(((a.nudge_ms || 0) / 1000) * (st.ctx ? st.ctx.sampleRate : 48000));

  function audioMsg(msg, bad) {
    const m = $('amsg');
    m.textContent = msg || '';
    m.classList.toggle('bad', !!bad);
  }
  function toast(msg) {
    const t = $('toast');
    t.textContent = msg;
    t.hidden = false;
    clearTimeout(toast.timer);
    toast.timer = setTimeout(() => (t.hidden = true), 4000);
  }

  // The microphone: opened raw (no echo cancelling, noise suppression or automatic gain: they
  // change the sound and its timing), mono, at the sound's own rate; into the audio thread only.
  const mic = { on: false, stream: null, src: null, settings: null, error: '', peak: 0, shown: 0, clipAt: 0 };
  function micProblem(e) {
    const n = e && e.name;
    if (n === 'NotAllowedError' || n === 'SecurityError') return 'The microphone was refused. Allow it for this site (the lock or settings icon by the address › Permissions › Microphone), then tap Mic.';
    if (n === 'NotFoundError' || n === 'OverconstrainedError') return 'No microphone was found.';
    if (n === 'NotReadableError' || n === 'AbortError') return 'The microphone is busy or not working (another app may be using it).';
    return 'The microphone could not be opened: ' + String((e && e.message) || e);
  }
  async function openMic() {
    if (mic.on) return true;
    mic.error = '';
    if (!st.node) {
      mic.error = 'Tap to start the sound first.';
    } else if (!window.isSecureContext) {
      mic.error = 'Recording needs a secure page: open Pocket from its https:// address.';
    } else if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
      mic.error = 'This browser cannot record from a microphone here.';
    }
    if (mic.error) {
      audioMsg(mic.error, true);
      return false;
    }
    const raw = { echoCancellation: false, noiseSuppression: false, autoGainControl: false };
    let stream = null;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { ...raw, channelCount: 1, sampleRate: st.ctx.sampleRate } });
    } catch (e) {
      if (e && e.name === 'OverconstrainedError') {
        try {
          stream = await navigator.mediaDevices.getUserMedia({ audio: raw });
        } catch (e2) {
          mic.error = micProblem(e2);
        }
      } else mic.error = micProblem(e);
    }
    if (!stream) {
      audioMsg(mic.error, true);
      $('micbtn').setAttribute('aria-pressed', 'false');
      return false;
    }
    const track = stream.getAudioTracks()[0];
    mic.stream = stream;
    mic.settings = track && track.getSettings ? track.getSettings() : null;
    mic.src = st.ctx.createMediaStreamSource(stream);
    mic.src.connect(st.node);
    mic.on = true;
    st.node.port.postMessage({ mic_on: true });
    if (track) track.addEventListener('ended', () => closeMic('The microphone was disconnected.'));
    $('micbtn').setAttribute('aria-pressed', 'true');
    const s = mic.settings || {};
    audioMsg(s.echoCancellation || s.noiseSuppression || s.autoGainControl ? 'The browser kept some voice processing on the microphone; the sound may be thinner.' : '');
    return true;
  }
  function closeMic(why) {
    if (!mic.on && !mic.stream) return;
    if (mic.src) mic.src.disconnect();
    if (mic.stream) for (const t of mic.stream.getTracks()) t.stop();
    mic.stream = null;
    mic.src = null;
    mic.on = !!st.loopback;
    if (st.node) st.node.port.postMessage({ mic_on: false });
    if (st.node && seq.monitor) {
      seq.monitor = false;
      st.node.port.postMessage({ monitor: 0 });
    }
    $('micbtn').setAttribute('aria-pressed', 'false');
    if (typeof why === 'string') audioMsg(why, true);
  }
  // Opens the microphone without asking when the browser already allows it (the level shows).
  async function maybeOpenMic() {
    try {
      if (!st.node || mic.on || !navigator.permissions) return;
      const p = await navigator.permissions.query({ name: 'microphone' });
      if (p.state === 'granted' && curAudio()) openMic();
    } catch (_) {
      /* cannot tell: wait for a tap */
    }
  }
  function onMeter(v) {
    mic.peak = Math.max(mic.peak, v);
    st.meterMax = Math.max(st.meterMax || 0, v);
    if (v >= 0.99) mic.clipAt = performance.now();
  }
  function showMeter() {
    if (!document.body.classList.contains('audio')) return;
    mic.shown = Math.max(mic.peak, mic.shown * 0.85);
    mic.peak = 0;
    const db = mic.shown > 1e-5 ? 20 * Math.log10(mic.shown) : -100;
    const w = Math.max(0, Math.min(1, (db + 60) / 60));
    const box = $('meter');
    box.style.setProperty('--mw', box.clientWidth + 'px');
    $('meterfill').style.width = (w * 100).toFixed(1) + '%';
    $('meterlab').textContent = mic.on ? (db > -99 ? `${db.toFixed(0)} dB` : 'Mic on') : 'Mic off';
    $('clipled').classList.toggle('on', performance.now() - mic.clipAt < 2000);
  }

  // Where recorded audio lines up: the round trip (sound out, back through the microphone) in ms.
  // Calibrated per output route where measured, else the browser's reported delays.
  function routeKey() {
    const sink = st.ctx && typeof st.ctx.sinkId === 'string' && st.ctx.sinkId ? st.ctx.sinkId : 'default';
    const out = Math.round(((st.ctx && st.ctx.outputLatency) || 0) * 100) * 10;
    return `${sink}|${out}`;
  }
  function calibrations() {
    try {
      return JSON.parse(store.get('cal') || '{}') || {};
    } catch (_) {
      return {};
    }
  }
  function latencyMs() {
    const c = calibrations()[routeKey()];
    if (typeof c === 'number' && isFinite(c)) return { ms: c, how: 'calibrated' };
    const s = mic.settings || {};
    const ms = ((st.ctx.baseLatency || 0) + (st.ctx.outputLatency || 0) + (typeof s.latency === 'number' ? s.latency : 0)) * 1000;
    return { ms, how: 'estimated' };
  }

  // Recording: Record on an audio layer. A bar of count-in (from stopped), then every whole pass of
  // the loop until Stop; the last whole pass becomes the take, earlier ones alternates.
  const MAX_REC_SAMPLES = 6000000; // about two minutes at 48 kHz kept per recording
  const rec = { on: false, saving: false, layer: -1, zero: null, pending: [], latency: 0, n: 0, passes: 0, muted: [] };
  const capWaiters = [];
  function othersAudible(layer) {
    const n = x.roll_layer_count();
    const solo = Array.from({ length: n }, (_, i) => lget(i, 4) === 1).some(Boolean);
    return Array.from({ length: n }, (_, i) => i).filter((i) => i !== layer && lget(i, 3) !== 1 && (!solo || lget(i, 4) === 1));
  }
  async function startRecording() {
    if (!st.node || rec.on || rec.saving) return;
    const layer = x.roll_current();
    if (!isAudio(layer)) return;
    if (!(await openMic())) return;
    const sr = st.ctx.sampleRate;
    const lat = latencyMs();
    rec.on = true;
    rec.layer = layer;
    rec.zero = null;
    rec.pending = [];
    rec.passes = 0;
    rec.latency = (lat.ms / 1000) * sr;
    rec.n = rget(5) / ((rget(1) * 960) / 60 / sr);
    // The layer being recorded is not heard meanwhile (its take is being replaced); the others are
    // muted too when asked.
    rec.muted = [layer];
    st.node.port.postMessage({ layer_mix: [layer, mixOf(layer)[1], 1, mixOf(layer)[3]] });
    if (seq.muteOthers) {
      for (const i of othersAudible(layer)) {
        const m = mixOf(i);
        st.node.port.postMessage({ layer_mix: [i, m[1], 1, m[3]] });
        rec.muted.push(i);
      }
    }
    st.node.port.postMessage({ capture: true });
    audioMsg(`Recording: delay ${lat.how} at ${lat.ms.toFixed(0)} ms. Each whole pass of the loop is kept; Stop when done.`);
    if (seq.playing && st.zero !== null && st.zero !== undefined) {
      rec.zero = st.zero;
      beginPasses();
    } else {
      seq.playing = true;
      seq.follow = true;
      st.node.port.postMessage({ play: true });
    }
    showRollButtons();
    showAudio();
  }
  function onZero(z) {
    st.zero = z;
    if (rec.on && rec.zero === null) {
      rec.zero = z;
      beginPasses();
    }
  }
  function beginPasses() {
    x.mic_begin(rec.zero, rec.latency, rec.n, 8, MAX_REC_SAMPLES);
    for (const m of rec.pending.splice(0)) pushMic(m);
  }
  function pushMic(m) {
    const p = x.audio_buf(m.mic.length);
    new Float32Array(x.memory.buffer, p, m.mic.length).set(m.mic);
    rec.passes = x.mic_push(m.clock, m.mic.length);
  }
  function onMic(m) {
    if (cal.on) cal.chunks.push(m);
    if (rec.on) {
      if (rec.zero === null) rec.pending.push(m);
      else pushMic(m);
    }
  }
  function captureOff() {
    return new Promise((ok) => {
      capWaiters.push(ok);
      st.node.port.postMessage({ capture: false });
      setTimeout(ok, 1500);
    });
  }
  async function finishRecording() {
    if (!rec.on) return;
    rec.on = false;
    rec.saving = true;
    showRollButtons();
    try {
      // The last chunk comes in before capture_done; it is pushed by onMic as rec.on was true…
      // so keep taking it until the end arrives.
      rec.on = true;
      await captureOff();
      rec.on = false;
      for (const i of rec.muted) if (st.node) st.node.port.postMessage({ layer_mix: mixOf(i) });
      rec.muted = [];
      const layer = rec.layer;
      const k = rec.zero === null ? 0 : x.mic_end();
      if (!k) {
        const had = isAudio(layer) && audioOf(layer).take;
        audioMsg(`Nothing kept: a take is one whole pass of the loop.${had ? ' The take you had is still there.' : ''}`, true);
        return;
      }
      const sr = st.ctx.sampleRate;
      const takes = [];
      const datas = [];
      for (let p = 0; p < k; p++) {
        const n = x.mic_pass_len(p);
        const data = new Float32Array(x.memory.buffer, x.mic_pass_ptr(p), n).slice();
        let peak = 0;
        for (let i = 0; i < n; i++) peak = Math.max(peak, Math.abs(data[i]));
        takes.push({ id: 'tk' + newId(), frames: n, rate: sr, peak });
        datas.push(data);
      }
      const saved = [];
      try {
        for (let p = 0; p < k; p++) {
          await takeStore.put(takes[p].id, datas[p]);
          saved.push(takes[p].id);
        }
      } catch (e) {
        for (const id of saved) await takeStore.del(id);
        const full = e && (e.name === 'QuotaExceededError' || /quota|space/i.test(String(e.message)));
        audioMsg(full ? 'The phone’s storage for Pocket is full: this recording was not kept (your earlier take is still there). Delete ideas or layers you no longer need.' : 'The recording could not be kept: ' + String((e && e.message) || e) + '. Your earlier take is still there.', true);
        return;
      }
      for (let p = 0; p < k; p++) takeCache.set(takes[p].id, datas[p]);
      putInput(JSON.stringify(takes));
      text(x.roll_takes_add(layer));
      saveIdeaNow();
      sendTake(layer);
      const clipped = takes[k - 1].peak >= 0.99;
      audioMsg(`Kept ${k} pass${k > 1 ? 'es' : ''}: the last one plays${k > 1 ? ', the others are in the take list' : ''}.${clipped ? ' It clipped: move the phone further away or play softer.' : ''}`, clipped);
      if (navigator.storage && navigator.storage.persist && !st.askedPersist) {
        st.askedPersist = true;
        navigator.storage.persist().then(showStorage, () => {});
      }
    } finally {
      rec.saving = false;
      showPreset();
      showRollButtons();
      gcTakes();
    }
  }

  // Calibration: a few clicks through the speaker, heard back through the microphone; the round
  // trip is where they line up best (worked out in the module).
  const CAL = { pulses: 6, period: 0.5, max: 0.45 };
  const cal = { on: false, chunks: [], first: null, ms: null, error: '', abort: false };
  async function calibrate() {
    if (!st.node || cal.on || rec.on) return;
    if (seq.playing) stop();
    if (!(await openMic())) return;
    const was = seq.monitor;
    if (was) st.node.port.postMessage({ monitor: 0 });
    Object.assign(cal, { on: true, chunks: [], first: null, error: '', abort: false });
    $('calib').disabled = true;
    audioMsg('Listening for the clicks… keep it quiet, the volume up, on the speaker.');
    st.node.port.postMessage({ capture: true });
    st.node.port.postMessage({ cal: 1 });
    const sr = st.ctx.sampleRate;
    const t0 = performance.now();
    const need = () => cal.first !== null && cal.chunks.length && cal.chunks[cal.chunks.length - 1].clock + 4096 >= cal.first + ((CAL.pulses - 1) * CAL.period + CAL.max + 0.15) * sr;
    while (!need() && !cal.abort && performance.now() - t0 < 8000) await new Promise((ok) => setTimeout(ok, 50));
    cal.on = false;
    await captureOff();
    $('calib').disabled = false;
    if (was) st.node.port.postMessage({ monitor: 1 });
    if (!need()) {
      cal.error = 'The calibration did not finish (the sound may have stopped).';
      return audioMsg(cal.error, true);
    }
    const chunks = cal.chunks;
    const start = chunks[0].clock;
    const end = chunks[chunks.length - 1].clock + chunks[chunks.length - 1].mic.length;
    const n = end - start;
    const p = x.audio_buf(n);
    const buf = new Float32Array(x.memory.buffer, p, n);
    for (const c of chunks) buf.set(c.mic, c.clock - start);
    const r = x.cal_measure(sr, start, cal.first, n);
    if (r >= 0) {
      cal.ms = (r / sr) * 1000;
      const all = calibrations();
      all[routeKey()] = cal.ms;
      store.set('cal', JSON.stringify(all));
      audioMsg(`Round trip ${cal.ms.toFixed(0)} ms (the browser reports ${(((st.ctx.baseLatency || 0) + (st.ctx.outputLatency || 0)) * 1000).toFixed(0)} ms out). Kept for this output.`);
    } else {
      cal.error =
        r === -2
          ? 'The clicks were not heard. Use the speaker (not headphones), turn the volume up and keep the microphone uncovered.'
          : r === -3
            ? 'Too noisy or echoey to be sure: try again somewhere quieter.'
            : 'The recording was too short: try again.';
      audioMsg(cal.error, true);
    }
    showAudio();
  }

  // The audio pane: what the selected audio layer has, and its controls.
  function showAudio() {
    if (!x || !curAudio()) return;
    const i = x.roll_current();
    const a = audioOf(i);
    if (document.activeElement !== $('aname')) $('aname').value = a.name || '';
    $('nudgeval').textContent = `${a.nudge_ms > 0 ? '+' : ''}${Math.round(a.nudge_ms)} ms`;
    if (document.activeElement !== $('again')) $('again').value = String(a.gain_db || 0);
    const sel = $('takesel');
    sel.textContent = '';
    const all = a.take ? [a.take, ...a.alternates] : [];
    const label = (t, k) => `${k === 0 ? 'Playing' : 'Earlier ' + k}: ${(t.frames / t.rate).toFixed(1)} s, peak ${t.peak > 1e-6 ? (20 * Math.log10(t.peak)).toFixed(0) : '-∞'} dB`;
    if (!all.length) {
      const o = document.createElement('option');
      o.textContent = 'No take yet';
      sel.append(o);
    }
    all.forEach((t, k) => {
      const o = document.createElement('option');
      o.value = String(k);
      o.textContent = label(t, k);
      sel.append(o);
    });
    sel.disabled = all.length < 2 || rec.on;
    $('muteothers').setAttribute('aria-pressed', String(!!seq.muteOthers));
    $('monitor').setAttribute('aria-pressed', String(!!seq.monitor));
    $('awarn').hidden = !!seq.muteOthers || othersAudible(i).length === 0;
    $('calib').disabled = rec.on || cal.on;
  }
  $('micbtn').addEventListener('click', () => (mic.on && !st.loopback ? closeMic() : openMic()));
  $('calib').addEventListener('click', calibrate);
  $('monitor').addEventListener('click', async () => {
    if (!seq.monitor && !(await openMic())) return;
    seq.monitor = !seq.monitor;
    if (st.node) st.node.port.postMessage({ monitor: seq.monitor ? 1 : 0 });
    audioMsg(seq.monitor ? 'Monitoring: wear headphones. On the speaker it feeds back (howls), and you hear yourself late by the round trip.' : '');
    showAudio();
  });
  $('muteothers').addEventListener('click', () => {
    seq.muteOthers = !seq.muteOthers;
    savePrefs();
    showAudio();
  });
  function nudge(by) {
    const i = x.roll_current();
    const a = audioOf(i);
    x.roll_audio_set(i, (a.nudge_ms || 0) + by, a.gain_db || 0);
    if (st.node) st.node.port.postMessage({ shift: [i, shiftOf(audioOf(i))] });
    savePatternSoon();
    showAudio();
  }
  $('nudgedn').addEventListener('click', () => nudge(-2));
  $('nudgeup').addEventListener('click', () => nudge(2));
  $('again').addEventListener('input', (e) => {
    const i = x.roll_current();
    const a = audioOf(i);
    x.roll_audio_set(i, a.nudge_ms || 0, Number(e.target.value));
    if (st.node) st.node.port.postMessage({ layer_mix: mixOf(i) });
    savePatternSoon();
  });
  $('aname').addEventListener('change', (e) => {
    putInput(e.target.value);
    if (x.roll_audio_rename(x.roll_current())) {
      saveIdeaNow();
      showPreset();
    }
  });
  $('takesel').addEventListener('change', (e) => {
    const i = x.roll_current();
    const k = Number(e.target.value);
    if (k > 0 && x.roll_take_choose(i, k - 1)) {
      saveIdeaNow();
      sendTake(i);
      showPreset();
    }
  });

  // The take as a waveform, over the loop as it plays (nudge included), with the playhead.
  const wave = $('wave');
  const peaksCache = { key: '', mins: null, maxs: null };
  function drawWave() {
    if (!x || !curAudio()) return;
    const w = wave.clientWidth;
    const h = wave.clientHeight;
    if (!w || !h) return;
    const d2 = window.devicePixelRatio || 1;
    if (wave.width !== Math.round(w * d2) || wave.height !== Math.round(h * d2)) {
      wave.width = Math.round(w * d2);
      wave.height = Math.round(h * d2);
    }
    const g = wave.getContext('2d');
    g.setTransform(d2, 0, 0, d2, 0, 0);
    g.fillStyle = '#18181a';
    g.fillRect(0, 0, w, h);
    const i = x.roll_current();
    const len = rget(5);
    // Bars and beats.
    for (let t = 0; t <= len; t += 960) {
      const px = Math.round((t / len) * w) + 0.5;
      g.fillStyle = t % 3840 === 0 ? '#4a4a50' : '#2c2c31';
      g.fillRect(px, 0, 1, h);
    }
    g.fillStyle = '#2c2c31';
    g.fillRect(0, h / 2, w, 1);
    const a = audioOf(i);
    const data = a.take ? takeCache.get(a.take.id) : null;
    if (a.take && !data) getTake(a.take.id);
    if (data) {
      const rate = a.take.rate;
      const n = Math.round((len / 960) * (60 / rget(1)) * rate);
      const shift = Math.round(((a.nudge_ms || 0) / 1000) * rate);
      const key = `${a.take.id}|${n}|${shift}|${w}`;
      if (peaksCache.key !== key) {
        const mins = new Float32Array(w);
        const maxs = new Float32Array(w);
        for (let c = 0; c < w; c++) {
          const s0 = Math.floor((c * n) / w);
          const s1 = Math.max(s0 + 1, Math.floor(((c + 1) * n) / w));
          const step = Math.max(1, Math.floor((s1 - s0) / 64));
          let lo = 0;
          let hi = 0;
          for (let s = s0; s < s1; s += step) {
            const j = (((s - shift) % n) + n) % n;
            const v = j < data.length ? data[j] : 0;
            if (v < lo) lo = v;
            if (v > hi) hi = v;
          }
          mins[c] = lo;
          maxs[c] = hi;
        }
        Object.assign(peaksCache, { key, mins, maxs });
      }
      g.fillStyle = layerColour(i, 0.9);
      const gain = Math.pow(10, (a.gain_db || 0) / 20);
      for (let c = 0; c < w; c++) {
        const y0 = h / 2 - Math.min(1, peaksCache.maxs[c] * gain) * (h / 2 - 2);
        const y1 = h / 2 - Math.max(-1, peaksCache.mins[c] * gain) * (h / 2 - 2);
        g.fillRect(c, y0, 1, Math.max(1, y1 - y0));
      }
    } else {
      g.fillStyle = '#7a7a7e';
      g.font = '13px system-ui, sans-serif';
      g.textAlign = 'center';
      if (!rec.on) g.fillText(a.take ? 'Loading the take…' : 'No take yet: press ● to record', w / 2, h / 2 - 8);
      g.textAlign = 'start';
    }
    const t = tickNow();
    if (t !== null && t >= 0) {
      const px = ((t % len) / len) * w;
      g.fillStyle = '#68dc78';
      g.fillRect(px - 1, 0, 2, h);
    }
    const r = $('arec');
    r.hidden = !rec.on;
    if (rec.on) r.textContent = t !== null && t < 0 ? `Count-in ${Math.min(4, Math.floor((t + 3840) / 960) + 1)}` : `● Recording · ${rec.passes} whole pass${rec.passes === 1 ? '' : 'es'}`;
  }

  async function sendBundle(name) {
    sendStatus('Packing the recordings…');
    x.export_clear();
    const n = x.roll_layer_count();
    let missing = 0;
    for (let i = 0; i < n; i++) {
      if (!isAudio(i)) continue;
      const a = audioOf(i);
      if (!a.take) continue;
      const d = await getTake(a.take.id);
      if (!d) {
        missing++;
        continue;
      }
      const p = x.audio_buf(d.length);
      new Float32Array(x.memory.buffer, p, d.length).set(d);
      x.export_take(i, a.take.rate, d.length);
    }
    putInput(name);
    const size = x.export_bundle();
    x.export_clear();
    if (!size) return sendStatus('Could not make the session (the recordings may be too large for one file).');
    const bytes = new Uint8Array(x.memory.buffer, x.bytes_ptr(), size).slice();
    st.lastBundle = bytes.length;
    st.lastBundleBytes = bytes.length < 64e6 ? bytes : null;
    const how = await deliver(`${fileBase()}.fdawmz`, bytes, 'application/zip', true);
    const miss = missing ? ` ${missing} take${missing > 1 ? 's were' : ' was'} missing on this phone and left out.` : '';
    sendStatus((how === 'shared' ? 'Sent.' : how === 'downloaded' ? 'Saved to your downloads: open it in FreeDAWm (File › Open).' : '') + miss);
  }

  // --- sending to the desktop ---------------------------------------------------------------------
  // The phone's share sheet where the browser can share the file, else a download.
  // `share`: try the share sheet first (Android's refused the .fdawm type, so that one is only
  // downloaded). What the page can know is recorded in st.shareInfo: whether the browser says it
  // could share the file, and how the share ended; it cannot see which app took it.
  async function deliver(name, data, type, share) {
    const file = new File([data], name, { type });
    st.shareInfo = { name, type, canShare: null, result: null };
    if (share && navigator.canShare && navigator.share) {
      try {
        st.shareInfo.canShare = navigator.canShare({ files: [file] });
        if (st.shareInfo.canShare) {
          await navigator.share({ files: [file], title: name });
          st.shareInfo.result = 'shared';
          return 'shared';
        }
      } catch (e) {
        st.shareInfo.result = (e && e.name) || 'error';
        if (e && e.name === 'AbortError') return 'cancelled';
      }
    }
    st.shareInfo.result = 'downloaded';
    toast(`Saved to Downloads: ${name}`);
    const url = URL.createObjectURL(file);
    const a = document.createElement('a');
    a.href = url;
    a.download = name;
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 30000);
    return 'downloaded';
  }
  function fileBase() {
    const d = new Date();
    const date = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    const preset = text(x.preset_name(st.synth, st.preset)) || 'Pocket';
    return `${preset} ${date}`.replace(/[\\/:*?"<>|]+/g, '-').trim();
  }
  function sendStatus(msg) {
    $('sendmsg').textContent = msg;
  }
  $('sendfd').addEventListener('click', async () => {
    saveIdeaNow();
    const it = ideas.list.find((i) => i.id === ideas.cur);
    putInput((it && it.name) || 'Pocket idea');
    if (x.export_has_audio()) return sendBundle((it && it.name) || 'Pocket idea');
    const json = text(x.export_session());
    if (!json) return sendStatus('Could not make the session.');
    st.lastExport = json;
    const how = await deliver(`${fileBase()}.fdawm`, json, 'application/octet-stream', false);
    sendStatus(how === 'shared' ? 'Sent.' : how === 'downloaded' ? 'Saved to your downloads: open it in FreeDAWm (File › Open).' : '');
  });
  $('sendmid').addEventListener('click', async () => {
    const n = x.export_midi();
    if (!n) return sendStatus('Could not make the MIDI file.');
    const bytes = new Uint8Array(x.memory.buffer, x.bytes_ptr(), n).slice();
    st.lastMidi = bytes.length;
    const how = await deliver(`${fileBase()}.mid`, bytes, 'audio/midi', true);
    sendStatus(how === 'shared' ? 'Sent.' : how === 'downloaded' ? 'Saved to your downloads.' : '');
  });
  function savePrefs() {
    store.set('seqprefs', JSON.stringify({ click: seq.click, qrec: seq.qrec, view: seq.view, ghosts: seq.ghosts, muteOthers: !!seq.muteOthers }));
  }

  function rollInit() {
    loadIdeas();
    const it = ideas.list.find((i) => i.id === ideas.cur);
    let r = 0;
    if (it && it.json) {
      putInput(it.json);
      r = x.roll_load();
    }
    if (r === 0) x.roll_new(st.synth, st.preset);
    if (r === 2) x.roll_layer_sound(0, st.synth, st.preset);
    try {
      const p = JSON.parse(store.get('seqprefs') || '{}') || {};
      seq.click = !!p.click;
      seq.qrec = p.qrec !== false;
      seq.ghosts = p.ghosts !== false;
      seq.muteOthers = !!p.muteOthers;
      if (p.view === 'roll') seq.view = 'roll';
    } catch (_) {
      /* defaults */
    }
    const grid = $('grid');
    grid.textContent = '';
    for (const [t, name] of [[960, '1/4'], [480, '1/8'], [240, '1/16'], [120, '1/32'], [640, '1/4T'], [320, '1/8T'], [160, '1/16T']]) {
      const o = document.createElement('option');
      o.value = String(t);
      o.textContent = name;
      grid.append(o);
    }
    grid.value = String(rget(2));
    $('bars').value = String(rget(0));
    $('bpm').value = String(Math.round(rget(1)));
    showView();
    showRollButtons();
  }

  function seqInit() {
    syncLayers();
    sendPattern();
    st.node.port.postMessage({ tempo: rget(1) });
    st.node.port.postMessage({ click: seq.click });
  }

  function showRollButtons() {
    if (!x) return;
    $('snap').setAttribute('aria-pressed', String(rget(3) === 1));
    $('qrec').setAttribute('aria-pressed', String(seq.qrec));
    $('ghosts').setAttribute('aria-pressed', String(seq.ghosts));
    $('click').setAttribute('aria-pressed', String(seq.click));
    $('undo').disabled = rget(10) !== 1;
    $('redo').disabled = rget(11) !== 1;
    const sel = rget(4);
    $('del').disabled = sel < 0;
    $('velrow').hidden = sel < 0;
    if (sel >= 0) showVelocity(x.roll_note_velocity(sel));
    $('play').setAttribute('aria-pressed', String(seq.playing));
    $('play').innerHTML = seq.playing ? '&#9632;' : '&#9654;';
    $('rec').setAttribute('aria-pressed', String(seq.armed || rec.on));
  }

  function showView() {
    document.body.classList.toggle('rollview', seq.view === 'roll');
    $('rollpane').hidden = seq.view !== 'roll';
    $('view').textContent = seq.view === 'roll' ? 'Keys' : 'Roll';
    $('view').setAttribute('aria-label', seq.view === 'roll' ? 'Show only the keys' : 'Show the piano roll');
    requestAnimationFrame(() => {
      sizeRoll();
      layoutKeys();
    });
  }
  $('view').addEventListener('click', () => {
    seq.view = seq.view === 'roll' ? 'keys' : 'roll';
    savePrefs();
    showView();
  });

  // --- transport ---
  function play(countIn) {
    if (!st.node) return;
    seq.playing = true;
    seq.follow = true;
    if (seq.armed) setRecording(true);
    st.node.port.postMessage({ play: !!countIn });
    showRollButtons();
  }
  function stop() {
    if (!st.node) return;
    if (rec.on) finishRecording();
    seq.playing = false;
    setRecording(false);
    st.node.port.postMessage({ stop: 1 });
    $('countin').hidden = true;
    showRollButtons();
    drawRoll();
  }
  function setRecording(on) {
    if (!st.node) return;
    // The player plays to what they hear: their notes are written that much earlier.
    const delay = on && st.ctx ? (st.ctx.baseLatency || 0) + (st.ctx.outputLatency || 0) : 0;
    st.node.port.postMessage({ record: on, delay });
  }
  $('play').addEventListener('click', () => (seq.playing ? stop() : play(seq.armed)));
  $('rec').addEventListener('click', () => {
    if (curAudio() || rec.on) {
      if (rec.on) finishRecording();
      else startRecording();
      return;
    }
    seq.armed = !seq.armed;
    if (seq.playing) setRecording(seq.armed);
    else if (seq.armed) play(true); // from stopped: a bar of count-in, then recording
    showRollButtons();
  });
  $('click').addEventListener('click', () => {
    seq.click = !seq.click;
    if (st.node) st.node.port.postMessage({ click: seq.click });
    savePrefs();
    showRollButtons();
  });
  function setTempo(bpm) {
    const kept = x.roll_bpm(bpm);
    $('bpm').value = String(Math.round(kept));
    if (st.node) st.node.port.postMessage({ tempo: kept });
    savePatternSoon();
  }
  $('bpm').addEventListener('change', (e) => setTempo(Number(e.target.value)));
  $('tap').addEventListener('click', () => {
    const bpm = x.tap(performance.now() / 1000);
    if (bpm > 0) setTempo(bpm);
  });
  $('bars').addEventListener('change', (e) => {
    x.roll_bars(Number(e.target.value));
    x.roll_resize(roll.clientWidth - STRIP, roll.clientHeight);
    patternChanged();
  });
  $('grid').addEventListener('change', (e) => {
    x.roll_grid(Number(e.target.value));
    savePatternSoon();
    drawRoll();
  });
  $('snap').addEventListener('click', () => {
    x.roll_snap(rget(3) === 1 ? 0 : 1);
    savePatternSoon();
    showRollButtons();
  });
  $('qrec').addEventListener('click', () => {
    seq.qrec = !seq.qrec;
    savePrefs();
    showRollButtons();
  });
  $('undo').addEventListener('click', () => {
    if (x.roll_undo()) patternChanged();
  });
  $('redo').addEventListener('click', () => {
    if (x.roll_redo()) patternChanged();
  });
  $('fit').addEventListener('click', () => {
    x.roll_fit(keysCentre());
    seq.follow = true;
    drawRoll();
  });
  $('del').addEventListener('click', () => {
    const sel = rget(4);
    if (sel >= 0 && x.roll_delete(sel)) patternChanged();
  });
  // Clear asks once: the button turns red, a second tap within three seconds clears.
  let clearTimer = 0;
  $('clear').addEventListener('click', () => {
    const b = $('clear');
    if (!b.classList.contains('sure')) {
      b.classList.add('sure');
      b.textContent = 'Sure? Tap again';
      clearTimer = setTimeout(() => {
        b.classList.remove('sure');
        b.textContent = 'Clear pattern';
      }, 3000);
      return;
    }
    clearTimeout(clearTimer);
    b.classList.remove('sure');
    b.textContent = 'Clear pattern';
    x.roll_clear();
    patternChanged();
  });

  // --- the playhead ---
  function onTransport(m) {
    seq.pos = m.pos;
    seq.frame = m.frame;
    seq.posAt = performance.now();
    if (!m.playing && seq.playing) {
      seq.playing = false;
      showRollButtons();
    }
  }
  // The tick being heard now: the audio thread's last report moved on by the audio clock, less
  // the output's delay.
  function tickNow() {
    if (!st.ctx || !seq.playing) return null;
    const sr = st.ctx.sampleRate;
    const tps = (rget(1) * 960) / 60 / sr;
    const lat = ((st.ctx.baseLatency || 0) + (st.ctx.outputLatency || 0)) * sr;
    return seq.pos + (st.ctx.currentTime * sr - seq.frame - lat) * tps;
  }
  function animate() {
    if (seq.playing) {
      const t = tickNow();
      if (t !== null) {
        const len = rget(5);
        const ci = $('countin');
        if (t < 0) {
          ci.hidden = false;
          ci.textContent = String(Math.min(4, Math.floor((t + 3840) / 960) + 1));
        } else ci.hidden = true;
        if (t >= 0 && seq.follow && seq.view === 'roll') x.roll_follow(t % len);
      }
      drawRoll();
    }
    if (document.body.classList.contains('audio')) drawWave();
    showMeter();
    requestAnimationFrame(animate);
  }

  // --- recorded notes from the keys ---
  function onRecorded(rec) {
    for (const [p, start, len, vel, layer] of rec) x.roll_recorded_to(layer, p, start, len, vel, seq.qrec ? 1 : 0);
    patternChanged();
    showLayers();
  }

  // --- drawing ---
  let dpr = 1;
  function sizeRoll() {
    if (seq.view !== 'roll') return;
    dpr = window.devicePixelRatio || 1;
    const w = roll.clientWidth;
    const h = roll.clientHeight;
    if (!w || !h) return;
    roll.width = Math.round(w * dpr);
    roll.height = Math.round(h * dpr);
    const first = !seq.sized;
    x.roll_resize(w - STRIP, h);
    if (first) {
      x.roll_fit(keysCentre());
      seq.sized = true;
    }
    drawRoll();
  }
  new ResizeObserver(() => sizeRoll()).observe($('rollbox'));

  function drawRoll() {
    if (!x || seq.view !== 'roll' || !roll.width) return;
    const g = roll.getContext('2d');
    const W = roll.width / dpr;
    const H = roll.height / dpr;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    const xt = rget(6);
    const tpp = rget(7);
    const top = rget(8);
    const row = rget(9);
    const len = rget(5);
    const grid = rget(2);
    const X = (t) => STRIP + (t - xt) / tpp;
    const Y = (p) => (top - p - 1) * row;
    g.fillStyle = '#18181a';
    g.fillRect(0, 0, W, H);
    // Rows, shaded like the keys.
    const pHi = Math.min(127, Math.ceil(top));
    const pLo = Math.max(0, Math.floor(top - H / row) - 1);
    for (let p = pLo; p <= pHi; p++) {
      const y = Y(p);
      g.fillStyle = isBlack(p) ? '#18181b' : '#2d2d31';
      g.fillRect(STRIP, y, W - STRIP, row);
      if (p % 12 === 0) {
        g.fillStyle = '#3c3c40';
        g.fillRect(STRIP, y + row - 1, W - STRIP, 1);
      }
    }
    // Past the pattern's end.
    const endX = X(len);
    if (endX < W) {
      g.fillStyle = 'rgba(0,0,0,.45)';
      g.fillRect(Math.max(STRIP, endX), 0, W - Math.max(STRIP, endX), H);
    }
    // The grid: its lines faint, beats stronger, bars strongest.
    const t0 = Math.max(0, Math.floor(xt / grid) * grid);
    const t1 = Math.min(len, xt + (W - STRIP) * tpp);
    const step = grid / tpp < 5 ? 960 : grid;
    for (let t = t0 - (t0 % step); t <= t1; t += step) {
      const lx = Math.round(X(t)) + 0.5;
      if (lx < STRIP) continue;
      g.fillStyle = t % 3840 === 0 ? '#5a5a60' : t % 960 === 0 ? '#3d3d42' : '#2e2e33';
      g.fillRect(lx, 0, 1, H);
      if (t % 3840 === 0) {
        g.fillStyle = '#8a8a90';
        g.font = '10px system-ui, sans-serif';
        g.fillText(String(t / 3840 + 1), lx + 3, 11);
      }
    }
    // The other layers' notes, faint, in their colours.
    if (seq.ghosts) {
      const n = x.roll_others();
      const o = new Float64Array(x.memory.buffer, x.roll_others_ptr(), n * 4).slice();
      for (let i = 0; i < n; i++) {
        const [start, nl, p, layer] = o.subarray(i * 4, i * 4 + 4);
        const nx = X(start);
        const nw = Math.max(3, nl / tpp);
        const ny = Y(p);
        if (nx > W || nx + nw < STRIP || ny > H || ny + row < 0) continue;
        g.fillStyle = layerColour(layer, 0.28);
        g.fillRect(Math.max(STRIP, nx) + 0.5, ny + 2, nw - 1 - Math.max(0, STRIP - nx), row - 4);
      }
    }
    // Notes: brighter when louder; the selected one outlined, with a grip on its right edge.
    const notes = notesNow();
    const sel = rget(4);
    const cur = x.roll_current();
    for (let i = 0; i < notes.length / 4; i++) {
      const [start, nl, p, vel] = notes.subarray(i * 4, i * 4 + 4);
      const nx = X(start);
      const nw = Math.max(3, nl / tpp);
      const ny = Y(p);
      if (nx > W || nx + nw < STRIP || ny > H || ny + row < 0) continue;
      const a = 0.45 + (0.55 * vel) / 127;
      g.fillStyle = i === sel ? `rgba(235,240,245,${a})` : layerColour(cur, a);
      g.fillRect(Math.max(STRIP, nx) + 0.5, ny + 1, nw - 1 - Math.max(0, STRIP - nx), row - 2);
      if (i === sel) {
        g.strokeStyle = '#ffffff';
        g.lineWidth = 1.5;
        g.strokeRect(nx + 0.5, ny + 1, nw - 1, row - 2);
        g.fillStyle = '#ffffff';
        g.fillRect(nx + nw - 5, ny + row * 0.25, 3, row * 0.5);
      }
    }
    // The playhead.
    const t = tickNow();
    if (t !== null && t >= 0) {
      const px = X(t % len);
      if (px >= STRIP && px <= W) {
        g.fillStyle = '#68dc78';
        g.fillRect(px - 1, 0, 2, H);
      }
    }
    // The pitch strip (does not scroll sideways): tap it to hear a pitch.
    for (let p = pLo; p <= pHi; p++) {
      const y = Y(p);
      g.fillStyle = isBlack(p) ? '#161617' : '#d8d8d6';
      g.fillRect(0, y, STRIP - 2, row - 1);
      const size = Math.max(9, Math.min(13, row - 4));
      if (p % 12 === 0) {
        g.fillStyle = '#202022';
        g.font = `600 ${size}px system-ui, sans-serif`;
        g.fillText(noteName(p), 4, y + row / 2 + size * 0.36);
      } else if (!isBlack(p) && row >= 22) {
        g.fillStyle = '#7a7a7e';
        g.font = `${size - 1}px system-ui, sans-serif`;
        g.fillText(NAMES[p % 12], 4, y + row / 2 + size * 0.36);
      }
    }
    if (strip.on >= 0) {
      g.fillStyle = 'rgba(64,132,196,.8)';
      g.fillRect(0, Y(strip.on), STRIP - 2, row - 1);
    }
  }

  // --- touches on the roll ---
  const touches = new Map(); // pointerId -> {x, y}
  let gesture = null; // {kind, id, x0, y0, hit, note, lastX, lastY, pitch}
  const strip = { on: -1, id: null };
  let lastTap = { t: 0, note: -1 };
  const local = (e) => {
    const r = roll.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  function audition(p, ms) {
    if (!st.node || p < 0) return;
    st.node.port.postMessage({ aud_on: p });
    setTimeout(() => st.node.port.postMessage({ aud_off: p }), ms);
  }
  function stripTo(p) {
    if (p === strip.on) return;
    if (strip.on >= 0 && st.node) st.node.port.postMessage({ aud_off: strip.on });
    strip.on = p;
    if (p >= 0 && st.node) st.node.port.postMessage({ aud_on: p });
    drawRoll();
  }
  function pinchState() {
    const [a, b] = [...touches.values()];
    return { dx: Math.abs(a.x - b.x), dy: Math.abs(a.y - b.y), cx: (a.x + b.x) / 2, cy: (a.y + b.y) / 2 };
  }
  function endDrag() {
    if (gesture && (gesture.kind === 'move' || gesture.kind === 'edge')) {
      x.roll_end();
      if (gesture.pitch >= 0 && st.node) st.node.port.postMessage({ aud_off: gesture.pitch });
      patternChanged();
    }
  }

  roll.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    if (!x) return;
    try {
      roll.setPointerCapture(e.pointerId);
    } catch (_) {
      /* not every pointer can be captured */
    }
    const [lx, ly] = local(e);
    touches.set(e.pointerId, { x: lx, y: ly });
    if (touches.size === 2) {
      // A second finger: pinch (whatever the first was doing ends here).
      endDrag();
      stripTo(-1);
      gesture = { kind: 'pinch', last: pinchState() };
      return;
    }
    if (touches.size > 2) return;
    if (lx < STRIP) {
      strip.id = e.pointerId;
      stripTo(x.roll_pitch_at(ly));
      gesture = { kind: 'strip', id: e.pointerId };
      return;
    }
    gesture = { kind: 'pending', id: e.pointerId, x0: lx, y0: ly, lastX: lx, lastY: ly, hit: x.roll_hit(lx - STRIP, ly), pitch: -1 };
  });

  roll.addEventListener('pointermove', (e) => {
    if (!touches.has(e.pointerId) || !gesture) return;
    const [lx, ly] = local(e);
    touches.set(e.pointerId, { x: lx, y: ly });
    if (gesture.kind === 'pinch') {
      if (touches.size < 2) return;
      const now = pinchState();
      const last = gesture.last;
      const fx = last.dx > 30 && now.dx > 30 ? now.dx / last.dx : 1;
      const fy = last.dy > 30 && now.dy > 30 ? now.dy / last.dy : 1;
      x.roll_zoom(fx, now.cx - STRIP, fy, now.cy);
      x.roll_scroll(now.cx - last.cx, now.cy - last.cy);
      gesture.last = now;
      seq.follow = false;
      drawRoll();
      return;
    }
    if (gesture.id !== e.pointerId) return;
    if (gesture.kind === 'strip') {
      stripTo(x.roll_pitch_at(ly));
      return;
    }
    if (gesture.kind === 'pending') {
      if (Math.hypot(lx - gesture.x0, ly - gesture.y0) < SLOP) return;
      const h = gesture.hit;
      if (h > 0) {
        const i = Math.floor((h - 1) / 2);
        gesture.note = i;
        gesture.kind = h % 2 === 1 ? 'move' : 'edge';
        x.roll_begin(i);
        gesture.pitch = x.roll_note_pitch(i);
        if (gesture.kind === 'move' && st.node) st.node.port.postMessage({ aud_on: gesture.pitch });
        showRollButtons();
      } else gesture.kind = 'scroll';
    }
    if (gesture.kind === 'move') {
      const p = x.roll_move(gesture.note, lx - gesture.x0, ly - gesture.y0);
      if (p >= 0 && p !== gesture.pitch && st.node) {
        // Hear the pitch change while dragging.
        st.node.port.postMessage({ aud_off: gesture.pitch });
        st.node.port.postMessage({ aud_on: p });
        gesture.pitch = p;
      }
      drawRoll();
    } else if (gesture.kind === 'edge') {
      x.roll_edge(gesture.note, lx - STRIP);
      drawRoll();
    } else if (gesture.kind === 'scroll') {
      x.roll_scroll(lx - gesture.lastX, ly - gesture.lastY);
      seq.follow = false;
      drawRoll();
    }
    gesture.lastX = lx;
    gesture.lastY = ly;
  });

  const rollUp = (e) => {
    if (!touches.has(e.pointerId)) return;
    touches.delete(e.pointerId);
    if (!gesture) return;
    if (gesture.kind === 'pinch') {
      if (touches.size === 0) gesture = null;
      return;
    }
    if (gesture.id !== e.pointerId) return;
    if (gesture.kind === 'strip') stripTo(-1);
    else if (gesture.kind === 'pending' && e.type === 'pointerup') {
      // A tap: on a note, select it (twice quickly: delete it); on an empty place, add a note.
      const h = gesture.hit;
      if (h > 0) {
        const i = Math.floor((h - 1) / 2);
        const now = performance.now();
        if (lastTap.note === i && now - lastTap.t < 350) {
          x.roll_delete(i);
          lastTap = { t: 0, note: -1 };
          patternChanged();
        } else {
          x.roll_select(i);
          lastTap = { t: now, note: i };
          audition(x.roll_note_pitch(i), 200);
          showRollButtons();
          drawRoll();
        }
      } else {
        const i = x.roll_add(gesture.x0 - STRIP, gesture.y0);
        if (i >= 0) {
          lastTap = { t: performance.now(), note: i };
          audition(x.roll_note_pitch(i), 250);
          patternChanged();
        } else {
          x.roll_select(-1);
          showRollButtons();
          drawRoll();
        }
      }
    } else endDrag();
    gesture = null;
  };
  roll.addEventListener('pointerup', rollUp);
  roll.addEventListener('pointercancel', rollUp);
  roll.addEventListener('contextmenu', (e) => e.preventDefault());

  // --- velocity of the selected note ---
  function showVelocity(v) {
    const pos = (v - 1) / 126;
    const t = $('veltrack');
    t.querySelector('.sfill').style.width = pos * 100 + '%';
    t.querySelector('.sthumb').style.left = pos * 100 + '%';
    $('velval').textContent = String(v);
  }
  {
    const t = $('veltrack');
    let on = false;
    const set = (e) => {
      const r = t.getBoundingClientRect();
      const v = Math.round(1 + 126 * Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)));
      const sel = rget(4);
      if (sel < 0) return;
      x.roll_velocity(sel, v);
      showVelocity(v);
      drawRoll();
    };
    t.addEventListener('pointerdown', (e) => {
      const sel = rget(4);
      if (sel < 0) return;
      on = true;
      try {
        t.setPointerCapture(e.pointerId);
      } catch (_) {
        /* fine */
      }
      x.roll_begin(sel);
      set(e);
    });
    t.addEventListener('pointermove', (e) => on && set(e));
    const up = () => {
      if (!on) return;
      on = false;
      x.roll_end();
      patternChanged();
    };
    t.addEventListener('pointerup', up);
    t.addEventListener('pointercancel', up);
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
    rollInit();
    {
      const cur = x.roll_current();
      st.synth = x.roll_layer_get(cur, 0);
      st.preset = x.roll_layer_get(cur, 1);
      openBrowseData();
      showPreset();
      st.controls = x.edit_open(st.synth, st.preset);
      x.edit_restore();
      saveIdeaNow();
      showIdeas();
    }
    layoutKeys();
    requestAnimationFrame(animate);
    takeStore.init().then(() => {
      showStorage();
      gcTakes();
    });
    showPreset();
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
      ideas: ideas.list.map((i) => i.name),
      idea: (ideas.list.find((i) => i.id === ideas.cur) || {}).name,
      layers: x ? x.roll_layer_count() : 0,
      lastExport: st.lastExport || null,
      lastMidi: st.lastMidi || 0,
      browserOpen: isOpen('browser'),
      view: seq.view,
      playing: seq.playing,
      armed: seq.armed,
      tick: tickNow(),
      notes: x ? (() => { const f = notesNow(); return Array.from({ length: f.length / 4 }, (_, i) => Array.from(f.subarray(i * 4, i * 4 + 4))); })() : [],
      selected: x ? rget(4) : -1,
      current: x ? x.roll_current() : 0,
      layerList: x ? Array.from({ length: x.roll_layer_count() }, (_, i) => ({ synth: x.roll_layer_get(i, 0), preset: x.roll_layer_get(i, 1), db: x.roll_layer_get(i, 2), mute: x.roll_layer_get(i, 3) === 1, solo: x.roll_layer_get(i, 4) === 1, notes: x.roll_layer_get(i, 8) })) : [],
      rollView: x ? { xTick: rget(6), tpp: rget(7), top: rget(8), row: rget(9), bars: rget(0), bpm: rget(1), grid: rget(2) } : null,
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
      audio: x && curAudio() ? audioOf(x.roll_current()) : null,
      audioLayers: x ? Array.from({ length: x.roll_layer_count() }, (_, i) => (isAudio(i) ? audioOf(i) : null)) : [],
      mic: { on: mic.on, error: mic.error, settings: mic.settings, peak: mic.shown },
      rec: { on: rec.on, passes: rec.passes, zero: rec.zero, latency: rec.latency, n: rec.n },
      cal: { ms: cal.ms, error: cal.error, route: st.ctx ? routeKey() : '' },
      latency: st.ctx ? latencyMs() : null,
      amsg: $('amsg').textContent,
      storage: st.storage,
      store: takeStore.kind,
      took: st.took,
      shareInfo: st.shareInfo || null,
      toast: $('toast').hidden ? '' : $('toast').textContent,
      lastBundle: st.lastBundle || 0,
    }),
    // For the automated check: the microphone replaced by the output itself, `ms` later (0: off).
    testLoopback: (ms) => {
      if (st.node) st.node.port.postMessage({ loopback: ms > 0 ? Math.round((ms / 1000) * st.ctx.sampleRate) : 0 });
      st.loopback = ms > 0;
      mic.on = ms > 0 || mic.on;
    },
    storedTakes: () => takeStore.list(),
    // The selected audio layer's take: its length, rate, peak, and the first sample at a tenth of
    // the peak (where its first sound starts), read back from storage.
    takeInfo: async () => {
      const a = curAudio() ? audioOf(x.roll_current()) : null;
      if (!a || !a.take) return null;
      const d = await takeStore.get(a.take.id);
      if (!d) return { id: a.take.id, missing: true };
      let peak = 0;
      for (let i = 0; i < d.length; i++) peak = Math.max(peak, Math.abs(d[i]));
      let onset = -1;
      for (let i = 0; i < d.length; i++) {
        if (Math.abs(d[i]) >= peak * 0.1 && peak > 1e-4) {
          onset = i;
          break;
        }
      }
      return { id: a.take.id, frames: d.length, rate: a.take.rate, peak, onset };
    },
    // The earliest note of every layer, in samples at the sound's rate.
    firstNoteSample: () => {
      const n = x.roll_all();
      const f = new Float64Array(x.memory.buffer, x.roll_notes_ptr(), n * 5);
      let t = Infinity;
      for (let i = 0; i < n; i++) t = Math.min(t, f[i * 5]);
      return isFinite(t) ? t / ((rget(1) * 960) / 60 / st.ctx.sampleRate) : null;
    },
    meterMax: () => st.meterMax || 0,
    lastBundleBytes: () => (st.lastBundleBytes ? Array.from(st.lastBundleBytes) : null),
    // For the automated check: a new idea of `n` layers of `synth`, each holding an 8-note chord
    // through the whole pattern (the heaviest case), sent to the audio thread.
    loadTest: (synth, n) => {
      saveIdeaNow();
      const id = newId();
      ideas.list.push({ id, name: `Load test ${n}x`, json: null });
      ideas.cur = id;
      x.roll_new(synth, 0);
      for (let i = 1; i < n; i++) x.roll_layer_add(synth, 0);
      const len = rget(5);
      for (let i = 0; i < n; i++) for (const p of [48, 55, 60, 64, 67, 72, 76, 79]) x.roll_recorded_to(i, p, 0, len, 100, 0);
      applyIdea();
      saveIdeaNow();
    },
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
