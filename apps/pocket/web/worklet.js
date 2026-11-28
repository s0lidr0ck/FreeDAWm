// FreeDAWm Pocket: the audio thread. Runs the synth (our WebAssembly module, compiled on the page
// and handed over in processorOptions) one 128-frame block at a time, and measures how much of
// each block's time the rendering takes.
//
// The audio thread has no high-resolution clock (no `performance` here), only Date.now() in whole
// milliseconds. Summed over many blocks its rounding evens out, so the load is measured over
// windows of about 0.1 s: "avg" is the last second, "peak" the worst window since the counts were
// reset. A block counts as late when even the clock's rounding cannot explain it: it took at least
// one millisecond more than the block lasts.
'use strict';

const BLOCK = 128;
const RING = 10; // windows in the "avg" (10 x 0.1 s)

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
    this.reset();
    this.port.onmessage = (e) => this.message(e.data);
    this.port.postMessage({ ready: this.ok, error: this.error });
  }

  reset() {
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
      const t0 = Date.now();
      const ok = this.x.load(m.load[0], m.load[1]) === 1;
      this.port.postMessage({ loaded: m.load, ok, ms: Date.now() - t0 });
    } else if (m.panic) this.x.all_off();
    else if (m.reset) this.reset();
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    if (!this.ok || !out || !out[0]) return true;
    const frames = out[0].length;
    let spent = 0;
    for (let at = 0; at + BLOCK <= frames; at += BLOCK) {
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
      this.blocks++;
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
      this.winMs = 0;
      this.winBlocks = 0;
    }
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
