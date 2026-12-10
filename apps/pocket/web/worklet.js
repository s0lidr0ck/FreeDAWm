// FreeDAWm Pocket: the audio thread. Runs the synth (our WebAssembly module, compiled on the page
// and handed over in processorOptions) one 128-frame block at a time, and measures how much of
// each block's time the rendering takes.
//
// The audio thread has no high-resolution clock (no `performance` here), only Date.now() in whole
// milliseconds. Summed over many blocks its rounding evens out, so the load is measured over
// windows of about 0.1 s: "avg" is the last second, "peak" the worst window since the counts were
// reset. A block counts as late when even the clock's rounding cannot explain it: it took at least
// one millisecond more than the block lasts.
//
// Microphone input arrives on the node's input. Each block of it is copied into the module before
// the block is rendered (for monitoring), and, while the page asks for it (recording,
// calibration), sent to the page in chunks stamped with the module's sample clock: the clock of
// the output block rendered in the same call. A sound played at clock c that comes back through
// the microphone is therefore stamped c + the round trip, which is what the page measures and
// takes off. For the automated check only, a "loopback" replaces the microphone with the output
// itself, a set number of samples later.
'use strict';

const BLOCK = 128;
const RING = 10; // windows in the "avg" (10 x 0.1 s)
const FADE = 4; // blocks of fade-out before a synth or preset switch (about 10 ms)
const CHUNK = 4096; // microphone samples per message to the page
const LOOP = 1 << 17; // the loopback's memory (samples)

class PocketProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const o = (options && options.processorOptions) || {};
    this.ok = false;
    this.error = null;
    try {
      this.x = new WebAssembly.Instance(o.module, {}).exports;
      this.ok = this.x.init(sampleRate, o.synth | 0, o.preset | 0) === 1;
      if (!this.ok) this.error = 'the synth could not be made';
    } catch (e) {
      this.error = String(e);
    }
    this.mem = null;
    this.ptr = 0;
    this.left = null;
    this.right = null;
    this.blockMs = (BLOCK * 1000) / sampleRate;
    this.win = Math.max(1, Math.round((0.1 * sampleRate) / BLOCK));
    this.every = Math.max(1, Math.round((0.25 * sampleRate) / BLOCK));
    this.ring = new Float64Array(RING);
    this.peakAll = 0;
    this.pending = null; // a synth/preset switch waiting for its fade-out
    this.untilPos = 0;
    this.wasPlaying = false;
    this.fade = 0;
    this.inMem = null;
    this.inView = null;
    this.micOn = false;
    this.capture = false;
    this.chunk = null;
    this.chunkAt = 0;
    this.chunkClock = 0;
    this.meter = 0;
    this.meterLeft = 8;
    this.loop = null; // the check's loopback: { ring, delay }
    this.reset();
    this.port.onmessage = (e) => this.message(e.data);
    this.port.postMessage({ ready: this.ok, error: this.error });
  }

  // Since Reset counts, or since the last synth/preset switch (a new sound is a new measurement;
  // the all-time peak is kept, and cleared only by Reset counts).
  reset(all = true) {
    if (all) this.peakAll = 0;
    this.blocks = 0;
    this.winMs = 0;
    this.winBlocks = 0;
    this.ring.fill(0);
    this.ringN = 0;
    this.ringAt = 0;
    this.peak = 0;
    this.late = 0;
    this.worstMs = 0;
    this.limitMax = 0;
    this.untilReport = this.every;
  }

  message(m) {
    if (!this.ok || !m) return;
    if (m.on !== undefined) this.x.note_on(m.on, m.vel === undefined ? 100 : m.vel);
    else if (m.off !== undefined) this.x.note_off(m.off);
    else if (m.load) {
      // Fade the old sound out over a few blocks, then switch (in process()).
      this.pending = m.load;
      this.fade = FADE;
    } else if (m.param) this.x.set_param(m.param[0], m.param[1], m.param[2], m.param[3]);
    else if (m.keys_off) this.x.keys_off();
    else if (m.layers) {
      // The idea's layers, all at once (a reload, another idea): layer 0 takes the first sound,
      // the others are made again.
      while (this.x.layer_count() > 1) this.x.layer_remove(this.x.layer_count() - 1);
      m.layers.forEach((l, i) => {
        // l: synth, preset, dB, mute, solo, audio
        if (i === 0) {
          if (l[5]) this.x.layer_audio(0);
          else if (this.x.load_layer(0, l[0], l[1]) !== 1) this.x.layer_make_synth(0, l[0], l[1]);
        } else if (l[5]) this.x.layer_add_audio();
        else this.x.layer_add(l[0], l[1]);
        this.x.layer_mix(i, l[2], l[3] ? 1 : 0, l[4] ? 1 : 0);
      });
      this.x.layer_select(m.sel);
    } else if (m.layer_add) this.x.layer_add(m.layer_add[0], m.layer_add[1]);
    else if (m.layer_add_audio) this.x.layer_add_audio();
    else if (m.take) {
      // An audio layer's take: into the module's room for it, then moved to the layer.
      const d = m.take.data;
      const ptr = this.x.audio_buf(d.length);
      if (ptr) {
        new Float32Array(this.x.memory.buffer, ptr, d.length).set(d);
        this.x.take_set(m.take.layer);
        this.x.take_shift(m.take.layer, m.take.shift || 0);
      }
      this.port.postMessage({ took: m.take.layer, frames: this.x.take_len(m.take.layer) });
    } else if (m.shift) this.x.take_shift(m.shift[0], m.shift[1]);
    else if (m.monitor !== undefined) this.x.monitor(m.monitor);
    else if (m.mic_on !== undefined) this.micOn = !!m.mic_on;
    else if (m.capture !== undefined) {
      if (m.capture && !this.capture) {
        this.chunk = new Float32Array(CHUNK);
        this.chunkAt = 0;
      } else if (!m.capture && this.capture) {
        // What is left, then the end: the page finishes when this arrives.
        if (this.chunk && this.chunkAt) this.port.postMessage({ mic: this.chunk.slice(0, this.chunkAt), clock: this.chunkClock });
        this.chunk = null;
        this.port.postMessage({ capture_done: true });
      }
      this.capture = !!m.capture;
    } else if (m.cal) this.port.postMessage({ cal_first: this.x.cal_start() });
    else if (m.loopback !== undefined) this.loop = m.loopback ? { ring: new Float32Array(LOOP), delay: Math.max(BLOCK, m.loopback | 0) } : null;
    else if (m.layer_remove !== undefined) this.x.layer_remove(m.layer_remove);
    else if (m.layer_select !== undefined) this.x.layer_select(m.layer_select);
    else if (m.layer_mix) this.x.layer_mix(m.layer_mix[0], m.layer_mix[1], m.layer_mix[2] ? 1 : 0, m.layer_mix[3] ? 1 : 0);
    else if (m.panic) this.x.all_off();
    else if (m.reset) this.reset();
    else if (m.aud_on !== undefined) this.x.preview_on(m.aud_on, m.vel === undefined ? 100 : m.vel);
    else if (m.aud_off !== undefined) this.x.preview_off(m.aud_off);
    else if (m.pattern) {
      // The pattern's notes into the module's own room for them (made beforehand: no allocation).
      const n = m.pattern.length / 5;
      const ptr = this.x.seq_stage(n);
      if (ptr) new Float64Array(this.x.memory.buffer, ptr, n * 5).set(m.pattern.subarray(0, n * 5));
      this.x.seq_load(m.length);
    } else if (m.tempo !== undefined) this.x.seq_tempo(m.tempo);
    else if (m.play !== undefined) {
      this.x.seq_play(m.play ? 1 : 0);
      this.untilPos = 0;
      this.port.postMessage({ zero: this.x.seq_zero() });
    } else if (m.stop) {
      this.x.seq_stop();
      this.untilPos = 0;
    } else if (m.click !== undefined) this.x.seq_click(m.click ? 1 : 0);
    else if (m.record !== undefined) this.x.seq_record(m.record ? 1 : 0, m.delay || 0);
  }

  // Where the pattern is, for the page's playhead (the tick at the start of the next block and
  // that block's first frame), and the notes recorded from the keys.
  transport(frames) {
    if (--this.untilPos > 0) return;
    this.untilPos = 8;
    const playing = this.x.seq_playing() === 1;
    if (playing || this.wasPlaying) this.port.postMessage({ pos: this.x.seq_pos(), frame: currentFrame + frames, playing });
    this.wasPlaying = playing;
    const n = this.x.rec_count();
    if (n > 0) {
      const rec = [];
      for (let i = 0; i < n; i++) rec.push([0, 1, 2, 3, 4].map((f) => this.x.rec_get(i, f)));
      this.x.rec_clear();
      this.port.postMessage({ rec });
    }
  }

  // The microphone's block (or the loopback's) into the module, and to the page when asked.
  input(src, at, clock) {
    const mem = this.x.memory.buffer;
    if (mem !== this.inMem || !this.inView) {
      this.inMem = mem;
      this.inView = new Float32Array(mem, this.x.input_ptr(), BLOCK);
    }
    const view = this.inView;
    if (this.loop) {
      const { ring, delay } = this.loop;
      for (let i = 0; i < BLOCK; i++) view[i] = ring[(clock + i - delay) & (LOOP - 1)];
    } else if (src) view.set(src.subarray(at, at + BLOCK));
    else view.fill(0);
    if (this.micOn || this.loop) {
      for (let i = 0; i < BLOCK; i++) {
        const v = Math.abs(view[i]);
        if (v > this.meter) this.meter = v;
      }
      if (--this.meterLeft <= 0) {
        this.meterLeft = 8;
        this.port.postMessage({ meter: this.meter });
        this.meter = 0;
      }
    }
    if (this.capture && this.chunk) {
      if (this.chunkAt === 0) this.chunkClock = clock;
      this.chunk.set(view, this.chunkAt);
      this.chunkAt += BLOCK;
      if (this.chunkAt >= CHUNK) {
        const c = this.chunk;
        this.port.postMessage({ mic: c, clock: this.chunkClock }, [c.buffer]);
        this.chunk = new Float32Array(CHUNK);
        this.chunkAt = 0;
      }
    }
  }

  process(inputs, outputs) {
    const out = outputs[0];
    if (!this.ok || !out || !out[0]) return true;
    const mic = inputs && inputs[0] && inputs[0][0] && inputs[0][0].length ? inputs[0][0] : null;
    if (this.pending && this.fade <= 0) {
      const t0 = Date.now();
      const ok = this.x.load(this.pending[0], this.pending[1]) === 1;
      this.port.postMessage({ loaded: this.pending, ok, ms: Date.now() - t0 });
      this.pending = null;
      this.reset(false);
    }
    const frames = out[0].length;
    let spent = 0;
    for (let at = 0; at + BLOCK <= frames; at += BLOCK) {
      const clock = this.x.clock();
      this.input(mic, at, clock);
      const t0 = Date.now();
      const ptr = this.x.process();
      spent += Date.now() - t0;
      if (!ptr) break;
      const mem = this.x.memory.buffer;
      if (mem !== this.mem || ptr !== this.ptr) {
        // Only when the module's memory grew or moved: no garbage per block.
        this.mem = mem;
        this.ptr = ptr;
        this.left = new Float32Array(mem, ptr, BLOCK);
        this.right = new Float32Array(mem, ptr + BLOCK * 4, BLOCK);
      }
      out[0].set(this.left, at);
      if (out[1]) out[1].set(this.right, at);
      if (this.loop) this.loop.ring.set(this.left, clock & (LOOP - 1));
      this.blocks++;
    }
    if (this.pending) {
      // The fade: a straight line from this block's start to its end, down to silence.
      const from = this.fade / FADE;
      const to = (this.fade - 1) / FADE;
      for (const ch of out) {
        for (let i = 0; i < ch.length; i++) ch[i] *= from + ((to - from) * i) / ch.length;
      }
      this.fade--;
    }
    const budget = (frames * 1000) / sampleRate;
    if (spent - 1 >= budget) this.late++;
    if (spent > this.worstMs) this.worstMs = spent;
    this.winMs += spent;
    this.winBlocks++;
    if (this.winBlocks >= this.win) {
      const load = this.winMs / (this.winBlocks * budget);
      this.ring[this.ringAt] = load;
      this.ringAt = (this.ringAt + 1) % RING;
      if (this.ringN < RING) this.ringN++;
      if (load > this.peak) this.peak = load;
      if (load > this.peakAll) this.peakAll = load;
      this.winMs = 0;
      this.winBlocks = 0;
    }
    this.transport(frames);
    if (--this.untilReport <= 0) {
      this.untilReport = this.every;
      let sum = 0;
      for (let i = 0; i < this.ringN; i++) sum += this.ring[i];
      const limit = this.x.take_reduction_db();
      if (limit > this.limitMax) this.limitMax = limit;
      this.port.postMessage({
        blocks: this.blocks,
        avg: this.ringN ? sum / this.ringN : 0,
        peak: this.peak,
        peakAll: this.peakAll,
        late: this.late,
        worstMs: this.worstMs,
        level: this.x.take_peak(),
        limit,
        limitMax: this.limitMax,
        frames,
      });
    }
    return true;
  }
}

registerProcessor('pocket', PocketProcessor);
