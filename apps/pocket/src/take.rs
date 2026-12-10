//! Recording from the microphone: the arithmetic, kept apart from the browser so it is tested
//! natively.
//!
//! - **Time.** The audio thread counts every sample it renders (its *clock*). Each block of
//!   microphone input is stamped with the clock of the output block rendered in the same call,
//!   so a sound played at clock `c` that comes back through the microphone is stamped `c + r`,
//!   `r` being the round trip (the output's delay, the air, the input's delay). The pattern's
//!   musical zero (tick 0 of its first pass, after the count-in) has a clock value too.
//! - **Calibration** plays a few short noise bursts ([`pulse`]) at known clocks and finds `r` by
//!   cross-correlating them with what the microphone heard ([`round_trip`]).
//! - **Recording** ([`Recorder`]) moves each input sample back by `r` onto the pattern's time and
//!   cuts the stream into passes of the loop; only whole passes become takes.
//! - **Playing** a take loops it with the pattern, shifted by its nudge without changing the
//!   stored audio ([`placed`]); the same shift goes into the exported file.

/// Calibration bursts played, and how far apart (seconds).
pub const CAL_PULSES: usize = 6;
pub const CAL_PERIOD_SECS: f64 = 0.5;
/// The longest round trip calibration looks for (seconds): Bluetooth is longer, and is not
/// calibrated (it is not the speaker).
pub const CAL_MAX_SECS: f64 = 0.45;
/// How long a burst lasts (seconds) and how loud.
const PULSE_SECS: f32 = 0.003;
const PULSE_LEVEL: f32 = 0.6;

/// The calibration burst at `rate`: a few milliseconds of fixed white noise under a smooth
/// window (a click whose correlation has one sharp peak, unlike a tone's).
pub fn pulse(rate: f32) -> Vec<f32> {
    let n = ((PULSE_SECS * rate) as usize).max(16);
    let mut seed: u32 = 0x9E37_79B9;
    (0..n)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let white = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let w = (std::f32::consts::PI * i as f32 / (n - 1) as f32).sin();
            PULSE_LEVEL * white * w * w
        })
        .collect()
}

/// Why a calibration gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalError {
    /// The recording does not cover the bursts and the longest round trip after them.
    TooShort,
    /// Nothing like the bursts came back (volume down, microphone covered, headphones on).
    NotHeard,
    /// Several places match about as well (a noisy room, echoes).
    Unclear,
}

/// The round trip found by calibration, in samples, and how clearly it stood out (the peak
/// over the next best match away from it; 1 = no better than another place).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundTrip {
    pub samples: usize,
    pub clarity: f32,
}

/// Finds the round trip: `recorded` starts at clock `rec_start`; the bursts ([`pulse`] at `rate`)
/// were played at `first + k × period` (k < [`CAL_PULSES`]). Looks at every lag from 0 to
/// [`CAL_MAX_SECS`] for the one where the recording best matches all the bursts at once (either
/// polarity: a speaker or microphone may invert).
pub fn round_trip(recorded: &[f32], rec_start: f64, first: f64, rate: f32) -> Result<RoundTrip, CalError> {
    let p = pulse(rate);
    let period = CAL_PERIOD_SECS * f64::from(rate);
    let max_lag = (CAL_MAX_SECS * f64::from(rate)) as usize;
    let at = |k: usize| (first + k as f64 * period - rec_start).round();
    let last_end = at(CAL_PULSES - 1) + (max_lag + p.len()) as f64;
    if at(0) < 0.0 || last_end > recorded.len() as f64 {
        return Err(CalError::TooShort);
    }
    let starts: Vec<usize> = (0..CAL_PULSES).map(|k| at(k) as usize).collect();
    let corr: Vec<f32> = (0..=max_lag)
        .map(|lag| {
            let mut sum = 0.0f32;
            for &s in &starts {
                let seg = &recorded[s + lag..s + lag + p.len()];
                sum += seg.iter().zip(&p).map(|(a, b)| a * b).sum::<f32>();
            }
            sum.abs()
        })
        .collect();
    let (best, peak) = corr.iter().enumerate().fold((0, 0.0f32), |m, (i, &c)| if c > m.1 { (i, c) } else { m });
    // What a burst matching itself perfectly would give, at the level it came back: the peak
    // must be a real share of the energy there, not noise lining up.
    let energy: f32 = starts.iter().map(|&s| recorded[s + best..s + best + p.len()].iter().map(|x| x * x).sum::<f32>()).sum();
    let self_energy: f32 = p.iter().map(|x| x * x).sum::<f32>() * CAL_PULSES as f32;
    let fit = peak / (energy * self_energy).sqrt().max(1e-12);
    if peak < 1e-6 || fit < 0.3 {
        return Err(CalError::NotHeard);
    }
    // The next best match at least a burst's length away.
    let guard = p.len();
    let second = corr.iter().enumerate().filter(|(i, _)| i.abs_diff(best) > guard).map(|(_, &c)| c).fold(0.0f32, f32::max);
    let clarity = peak / second.max(1e-12);
    if clarity < 1.5 {
        return Err(CalError::Unclear);
    }
    Ok(RoundTrip { samples: best, clarity })
}

/// Records the microphone into passes of the loop. Input sample `i` of a block stamped `clock`
/// lies on the pattern's time at `clock + i − zero − latency` samples; pass `k` covers
/// `[round(k·n), round((k+1)·n))` there. A pass is kept only when every sample of it came in
/// (a gap, the count-in or a pass cut short by Stop is not a take). Keeps the newest passes,
/// at most `max_passes`, and at most `max_samples` samples in all (the newest is always kept).
#[derive(Debug, Clone)]
pub struct Recorder {
    zero: f64,
    latency: f64,
    n: f64,
    max_passes: usize,
    max_samples: usize,
    done: Vec<Vec<f32>>,
    cur: Vec<f32>,
    cur_pass: i64,
    broken: bool,
}

impl Recorder {
    /// `zero`: the clock of the pattern's musical zero; `latency`: the round trip in samples;
    /// `n`: the loop's length in samples (it may have a fraction).
    pub fn new(zero: f64, latency: f64, n: f64, max_passes: usize, max_samples: usize) -> Option<Recorder> {
        if !(zero.is_finite() && latency.is_finite() && (1.0..1e9).contains(&n)) {
            return None;
        }
        Some(Recorder { zero, latency, n, max_passes: max_passes.max(1), max_samples, done: Vec::new(), cur: Vec::new(), cur_pass: -1, broken: true })
    }

    fn bound(&self, k: i64) -> i64 {
        (k as f64 * self.n).round() as i64
    }

    fn pass_of(&self, s: i64) -> i64 {
        let mut k = (s as f64 / self.n).floor() as i64;
        while self.bound(k + 1) <= s {
            k += 1;
        }
        while self.bound(k) > s {
            k -= 1;
        }
        k
    }

    /// The samples of one block of input, the first stamped `clock`.
    pub fn push(&mut self, clock: f64, data: &[f32]) {
        if !clock.is_finite() {
            return;
        }
        let base = (clock - self.zero - self.latency).round() as i64;
        for (i, &x) in data.iter().enumerate() {
            let s = base + i as i64;
            if s < 0 {
                continue;
            }
            let k = self.pass_of(s);
            if k != self.cur_pass {
                self.close();
                self.cur_pass = k;
                self.cur.clear();
                // A pass is whole only if it starts at its first sample.
                self.broken = s != self.bound(k);
            }
            let idx = s - self.bound(k);
            if idx != self.cur.len() as i64 {
                self.broken = true;
            }
            if !self.broken {
                self.cur.push(if x.is_finite() { x } else { 0.0 });
                if self.cur.len() as i64 == self.bound(k + 1) - self.bound(k) {
                    self.close();
                    self.cur_pass = k;
                    self.broken = true;
                }
            }
        }
    }

    /// Keeps the current pass if it is whole.
    fn close(&mut self) {
        let want = self.bound(self.cur_pass + 1) - self.bound(self.cur_pass);
        if !self.broken && self.cur_pass >= 0 && self.cur.len() as i64 == want {
            self.done.push(std::mem::take(&mut self.cur));
            while self.done.len() > self.max_passes || (self.done.len() > 1 && self.done.iter().map(Vec::len).sum::<usize>() > self.max_samples) {
                self.done.remove(0);
            }
        }
        self.cur.clear();
    }

    /// Whole passes so far.
    pub fn passes(&self) -> usize {
        self.done.len()
    }

    /// The whole passes, oldest first (a pass still being recorded is dropped).
    pub fn finish(mut self) -> Vec<Vec<f32>> {
        self.broken = true;
        self.close();
        self.done
    }
}

/// A take as the loop plays it: `n` samples (cut, or padded with silence, to the loop) moved
/// `shift` samples later (earlier when negative), going round the loop's ends.
pub fn placed(take: &[f32], n: usize, shift: i64) -> Vec<f32> {
    if n == 0 {
        return Vec::new();
    }
    let nl = n as i64;
    (0..nl).map(|i| sample_at(take, nl, i - shift)).collect()
}

/// Sample `i` of a take looping every `n` samples (silence past its end).
pub fn sample_at(take: &[f32], n: i64, i: i64) -> f32 {
    if n <= 0 {
        return 0.0;
    }
    let j = i.rem_euclid(n);
    usize::try_from(j).ok().and_then(|j| take.get(j)).copied().unwrap_or(0.0)
}

/// `data` from `from` Hz to `to` Hz (linear: for a take recorded where the phone ran at another
/// rate; not a mastering resampler).
pub fn resample(data: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || from == 0 || to == 0 || data.is_empty() {
        return data.to_vec();
    }
    let n = ((data.len() as u64 * u64::from(to)) / u64::from(from)).max(1) as usize;
    let step = f64::from(from) / f64::from(to);
    (0..n)
        .map(|i| {
            let p = i as f64 * step;
            let k = p.floor() as usize;
            let f = (p - k as f64) as f32;
            let a = data.get(k).copied().unwrap_or(0.0);
            let b = data.get(k + 1).copied().unwrap_or(a);
            a + (b - a) * f
        })
        .collect()
}

/// A mono 32-bit float WAV of `data` at `rate`, with the desktop's own header
/// (`soundcraft_audio_io::wav_float_header`, what its bundles hold).
pub fn wav(data: &[f32], rate: u32) -> Result<Vec<u8>, String> {
    let mut out = soundcraft_audio_io::wav_float_header(1, rate, data.len() as u64).map_err(|e| e.to_string())?;
    out.reserve(data.len() * 4);
    for &x in data {
        let x = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
        out.extend_from_slice(&x.to_le_bytes());
    }
    Ok(out)
}

/// The loudest sample.
pub fn peak(data: &[f32]) -> f32 {
    data.iter().fold(0.0f32, |m, x| if x.is_finite() { m.max(x.abs()) } else { m })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recording of the bursts coming back `trip` samples later at `gain`, in noise.
    fn heard(trip: usize, gain: f32, noise: f32, rate: f32) -> (Vec<f32>, f64, f64) {
        let p = pulse(rate);
        let rec_start = 1000.0;
        let first = rec_start + 0.2 * f64::from(rate);
        let period = CAL_PERIOD_SECS * f64::from(rate);
        let len = (first - rec_start + period * CAL_PULSES as f64 + CAL_MAX_SECS * f64::from(rate)) as usize + 4096;
        let mut seed = 12345u32;
        let mut rec: Vec<f32> = (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                noise * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect();
        for k in 0..CAL_PULSES {
            let s = (first + k as f64 * period - rec_start).round() as usize + trip;
            for (j, v) in p.iter().enumerate() {
                rec[s + j] += gain * v;
            }
        }
        (rec, rec_start, first)
    }

    #[test]
    fn calibration_finds_the_round_trip() {
        for (trip, gain, noise) in [(0, 1.0, 0.0), (1234, 0.3, 0.01), (7_777, -0.05, 0.02), (20_000, 0.1, 0.03)] {
            let (rec, start, first) = heard(trip, gain, noise, 48_000.0);
            let r = round_trip(&rec, start, first, 48_000.0).unwrap_or_else(|e| panic!("{trip}: {e:?}"));
            assert_eq!(r.samples, trip, "gain {gain}, noise {noise}");
            assert!(r.clarity > 1.5);
        }
        // At 44.1 kHz too.
        let (rec, start, first) = heard(3_000, 0.2, 0.01, 44_100.0);
        assert_eq!(round_trip(&rec, start, first, 44_100.0).unwrap().samples, 3_000);
    }

    #[test]
    fn calibration_says_when_it_hears_nothing() {
        let (rec, start, first) = heard(500, 0.0, 0.02, 48_000.0);
        assert!(matches!(round_trip(&rec, start, first, 48_000.0), Err(CalError::NotHeard | CalError::Unclear)));
        let silent = vec![0.0; rec.len()];
        assert_eq!(round_trip(&silent, start, first, 48_000.0), Err(CalError::NotHeard));
        assert_eq!(round_trip(&rec[..1000], start, first, 48_000.0), Err(CalError::TooShort));
        // A steady tone (the fake microphone's beep) is not the bursts.
        let tone: Vec<f32> = (0..rec.len()).map(|i| 0.3 * (i as f32 * 0.06).sin()).collect();
        assert!(round_trip(&tone, start, first, 48_000.0).is_err());
    }

    #[test]
    fn passes_line_up_with_the_pattern_after_the_round_trip() {
        // Loop 1000.5 samples; musical zero at clock 5000; the round trip 300 samples. The input
        // is its own position on the pattern's time, so each pass must hold 0, 1, 2… exactly.
        let (zero, lat, n) = (5000.0, 300.0, 1000.5);
        let mut r = Recorder::new(zero, lat, n, 8, 1 << 20).unwrap();
        let mut clock = 4000.0;
        while clock < 5000.0 + 300.0 + 3.0 * n + 200.0 {
            let block: Vec<f32> = (0..128).map(|i| (clock + i as f64 - zero - lat) as f32).collect();
            r.push(clock, &block);
            clock += 128.0;
        }
        let passes = r.finish();
        assert_eq!(passes.len(), 3, "three whole passes; the fourth was cut short");
        for (k, p) in passes.iter().enumerate() {
            let b = (k as f64 * n).round() as f32;
            assert_eq!(p.len() as i64, ((k as f64 + 1.0) * n).round() as i64 - (k as f64 * n).round() as i64);
            assert_eq!(p[0], b, "pass {k} starts on the loop's start");
            assert!(p.iter().enumerate().all(|(i, &v)| v == b + i as f32));
        }
    }

    #[test]
    fn a_gap_or_a_short_pass_is_not_a_take_and_the_newest_are_kept() {
        let n = 500.0;
        let mut r = Recorder::new(0.0, 0.0, n, 2, 1 << 20).unwrap();
        r.push(0.0, &[0.1; 400]);
        r.push(450.0, &[0.1; 50]); // a 50-sample gap: pass 0 is broken
        r.push(500.0, &[0.2; 500]);
        r.push(1000.0, &[0.3; 500]);
        r.push(1500.0, &[0.4; 500]);
        r.push(2000.0, &[0.5; 100]); // cut short by Stop
        let p = r.finish();
        assert_eq!(p.iter().map(|p| p[0]).collect::<Vec<_>>(), [0.3, 0.4], "the newest two of three whole passes");
        // The storage cap keeps the newest even past it.
        let mut r = Recorder::new(0.0, 0.0, n, 8, 600).unwrap();
        for k in 0..3 {
            r.push(k as f64 * n, &[k as f32; 500]);
        }
        assert_eq!(r.finish().iter().map(|p| p[0]).collect::<Vec<_>>(), [2.0]);
        assert!(Recorder::new(0.0, f64::NAN, n, 8, 1).is_none());
    }

    #[test]
    fn a_take_is_shifted_round_the_loop_without_changing_it() {
        let take: Vec<f32> = (0..10).map(|i| i as f32).collect();
        assert_eq!(placed(&take, 10, 0), take);
        assert_eq!(placed(&take, 10, 3), [7.0, 8.0, 9.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0], "later");
        assert_eq!(placed(&take, 10, -2), [2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 0.0, 1.0], "earlier");
        assert_eq!(placed(&take, 12, 0)[10..], [0.0, 0.0], "a longer loop: silence after the take");
        assert_eq!(placed(&take, 4, 0), [0.0, 1.0, 2.0, 3.0], "a shorter loop: cut");
        assert_eq!(take, (0..10).map(|i| i as f32).collect::<Vec<_>>());
        assert_eq!(sample_at(&take, 10, -1), 9.0);
        assert_eq!(sample_at(&take, 0, 5), 0.0);
    }

    #[test]
    fn resampling_keeps_length_and_shape() {
        let a: Vec<f32> = (0..441).map(|i| (i as f32 * 0.05).sin()).collect();
        let b = resample(&a, 44_100, 48_000);
        assert_eq!(b.len(), 480);
        let k = 240;
        let t = k as f32 * 44_100.0 / 48_000.0;
        assert!((b[k] - (t * 0.05).sin()).abs() < 0.01);
        assert_eq!(resample(&a, 48_000, 48_000), a);
    }

    #[test]
    fn the_wav_is_what_the_desktop_decodes() {
        let data = [0.0, 0.5, -0.25, 2.0, f32::NAN];
        let bytes = wav(&data, 44_100).unwrap();
        let (_, buf) = soundcraft_audio_io::decode(&bytes, Some("wav")).unwrap();
        assert_eq!((buf.sample_rate, buf.channels.len(), buf.frames()), (44_100, 1, 5));
        assert_eq!(buf.channels[0], vec![0.0, 0.5, -0.25, 1.0, 0.0]);
    }
}
