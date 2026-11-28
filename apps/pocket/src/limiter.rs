//! The output safety limiter: big chords on some presets peak over full scale (up to about
//! +1 dB in the preset lab), and a phone speaker or a headphone amp should never get that. It
//! leaves anything under the ceiling untouched, turns louder peaks down at once (no look-ahead,
//! so it adds no delay) and lets go slowly; a hard clip at full scale is the last guard.

/// The loudest the output gets: −1 dBFS.
pub const CEILING: f32 = 0.891_250_9;

/// How long the limiter takes to let go after a peak (to about 63 % of the way back).
pub const RELEASE_SECS: f32 = 0.15;

#[derive(Debug, Clone)]
pub struct Limiter {
    gain: f32,
    release: f32,
    /// The lowest gain since [`Limiter::take_reduction_db`] last read it.
    lowest: f32,
}

impl Limiter {
    pub fn new(sample_rate: f32) -> Limiter {
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 };
        Limiter { gain: 1.0, release: 1.0 - (-1.0 / (RELEASE_SECS * rate)).exp(), lowest: 1.0 }
    }

    /// Limits a stereo block in place. Samples that are not numbers become silence. Never
    /// allocates.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if !l.is_finite() {
                *l = 0.0;
            }
            if !r.is_finite() {
                *r = 0.0;
            }
            let peak = l.abs().max(r.abs());
            self.gain += (1.0 - self.gain) * self.release;
            if peak * self.gain > CEILING {
                self.gain = CEILING / peak;
            }
            if self.gain < self.lowest {
                self.lowest = self.gain;
            }
            if self.gain < 1.0 {
                *l *= self.gain;
                *r *= self.gain;
            }
            *l = l.clamp(-1.0, 1.0);
            *r = r.clamp(-1.0, 1.0);
        }
    }

    /// The most the limiter turned the sound down since the last call, in dB (0 = not at all),
    /// and starts counting again.
    pub fn take_reduction_db(&mut self) -> f32 {
        let db = -20.0 * self.lowest.max(1e-6).log10();
        self.lowest = self.gain;
        db.max(0.0)
    }

    /// Back to no reduction (a new synth or preset).
    pub fn reset(&mut self) {
        self.gain = 1.0;
        self.lowest = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 0.05).sin()).collect()
    }

    #[test]
    fn quiet_sound_passes_untouched() {
        let mut lim = Limiter::new(48_000.0);
        let src = sine(0.8, 4800);
        let (mut l, mut r) = (src.clone(), src.clone());
        lim.process(&mut l, &mut r);
        assert_eq!(l, src, "bit for bit");
        assert_eq!(r, src);
        assert_eq!(lim.take_reduction_db(), 0.0);
    }

    #[test]
    fn loud_chords_never_pass_the_ceiling() {
        let mut lim = Limiter::new(48_000.0);
        for amp in [1.0, 1.14, 2.0, 10.0, 1000.0] {
            let (mut l, mut r) = (sine(amp, 9600), sine(amp * 0.5, 9600));
            lim.process(&mut l, &mut r);
            let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak <= CEILING + 1e-6, "{amp}: {peak}");
            assert!(peak > CEILING * 0.9, "{amp}: still loud, {peak}");
        }
        assert!(lim.take_reduction_db() > 50.0, "1000x is 60 dB over");
    }

    #[test]
    fn it_lets_go_after_a_peak() {
        let mut lim = Limiter::new(48_000.0);
        let (mut l, mut r) = (vec![2.0; 1], vec![0.0; 1]);
        lim.process(&mut l, &mut r);
        assert!((l[0] - CEILING).abs() < 1e-6);
        let db = lim.take_reduction_db();
        assert!((db - 7.02).abs() < 0.05, "{db}");
        // A second later the gain is back to (almost) one.
        let (mut l, mut r) = (vec![0.5; 48_000], vec![0.5; 48_000]);
        lim.process(&mut l, &mut r);
        assert!((l[47_999] - 0.5).abs() < 1e-3, "{}", l[47_999]);
        assert!(l[0] < 0.5, "right after the peak it is still down");
    }

    #[test]
    fn broken_samples_become_silence() {
        let mut lim = Limiter::new(f32::NAN);
        let (mut l, mut r) = (vec![f32::NAN, f32::INFINITY, 0.25], vec![f32::NEG_INFINITY, 0.1, 0.25]);
        lim.process(&mut l, &mut r);
        assert_eq!(l, vec![0.0, 0.0, 0.25]);
        assert_eq!(r, vec![0.0, 0.1, 0.25]);
    }
}
