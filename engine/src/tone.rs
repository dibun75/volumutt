//! Test tone, and a checker that finds clicks, gaps and repeats in it. Safe to call on the audio thread.

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Tone amplitude used by the tests: -60 dBFS.
pub const LEVEL: f64 = 0.001;
/// Smallest error that counts as a click, relative to the tone. One lost sample of a 997 Hz tone gives at least 0.0085.
pub const CLICK: f64 = 0.005;

pub struct Tone {
    freq: f64,
    rate: f64,
    level: f64,
    n: u64,
}

impl Tone {
    pub fn new(freq: f64, rate: f64, level: f64) -> Self {
        Self {
            freq,
            rate,
            level,
            n: 0,
        }
    }
    /// Samples played so far.
    pub fn position(&self) -> u64 {
        self.n
    }
    pub fn next_sample(&mut self) -> f32 {
        let turns = (self.n as f64 * self.freq / self.rate).fract();
        self.n += 1;
        ((TAU * turns).sin() * self.level) as f32
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Found {
    pub clicks: u64,
    /// Samples spent in dropouts, where the level is below half for 1 ms or more.
    pub dropout_samples: u64,
    pub samples: u64,
    /// Largest error seen, relative to the tone.
    pub worst: f64,
    /// Latest level, relative to `expected`.
    pub level: f64,
    /// Which sample of the source tone is playing at the middle of the last block. Known up to a whole cycle.
    pub source_position: f64,
}

/// Shares a [`Found`] with another thread without locks. Fields may come from two neighbouring blocks.
#[derive(Default)]
pub struct FoundCell([AtomicU64; 6]);

impl FoundCell {
    pub fn store(&self, f: &Found) {
        let v = [
            f.clicks,
            f.dropout_samples,
            f.samples,
            f.worst.to_bits(),
            f.level.to_bits(),
            f.source_position.to_bits(),
        ];
        self.0.iter().zip(v).for_each(|(a, v)| a.store(v, Relaxed));
    }
    pub fn load(&self) -> Found {
        let v = |i: usize| self.0[i].load(Relaxed);
        Found {
            clicks: v(0),
            dropout_samples: v(1),
            samples: v(2),
            worst: f64::from_bits(v(3)),
            level: f64::from_bits(v(4)),
            source_position: f64::from_bits(v(5)),
        }
    }
}

pub struct Checker {
    step: f64,
    k: f64,
    expected: f64,
    warmup: u64,
    x1: f64,
    x2: f64,
    hold: u32,
    quiet_run: u32,
    quiet_need: u32,
    phase: Option<f64>,
    pub found: Found,
}

impl Checker {
    /// `expected` is the tone's amplitude. The first `warmup` samples after the tone is first heard are not judged.
    pub fn new(freq: f64, rate: f64, expected: f64, warmup: u64) -> Self {
        let step = TAU * freq / rate;
        Self {
            step,
            k: 2.0 * step.cos(),
            expected,
            warmup,
            x1: 0.0,
            x2: 0.0,
            hold: 0,
            quiet_run: 0,
            quiet_need: (rate / 1000.0) as u32,
            phase: None,
            found: Found::default(),
        }
    }

    /// Feeds one block of one channel.
    pub fn feed(&mut self, block: impl ExactSizeIterator<Item = f32>) {
        let len = block.len();
        if len == 0 {
            return;
        }
        let start = self.found.samples;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, x) in block.enumerate() {
            let x = f64::from(x) / self.expected;
            if start == 0 && self.found.samples == 0 && x.abs() < 0.01 {
                continue; // not started yet
            }
            let n = self.found.samples;
            self.found.samples += 1;
            let err = (x - self.k * self.x1 + self.x2).abs();
            self.x2 = self.x1;
            self.x1 = x;
            // Hann window, so the phase reading isn't upset by a block that holds a part cycle.
            let w = 1.0 - (TAU * (i as f64 + 0.5) / len as f64).cos();
            let (s, c) = (self.step * n as f64).sin_cos();
            re += w * x * s;
            im += w * x * c;
            if n < self.warmup.max(2) {
                continue;
            }
            self.found.worst = self.found.worst.max(err);
            // NaN must count as a fault, hence the negated comparison.
            #[allow(clippy::neg_cmp_op_on_partial_ord)]
            if !(err <= CLICK) && self.hold == 0 {
                self.found.clicks += 1;
                self.hold = self.quiet_need * 10;
            }
            self.hold = self.hold.saturating_sub(1);
            if x.abs() < 0.5 {
                self.quiet_run += 1;
                if self.quiet_run == self.quiet_need {
                    self.found.dropout_samples += u64::from(self.quiet_run);
                } else if self.quiet_run > self.quiet_need {
                    self.found.dropout_samples += 1;
                }
            } else {
                self.quiet_run = 0;
            }
        }
        let used = self.found.samples - start;
        if used < len as u64 {
            return;
        }
        self.found.level = 2.0 * re.hypot(im) / len as f64;
        if self.found.level > 0.1 {
            let raw = im.atan2(re);
            let p = match self.phase {
                Some(old) => raw + TAU * ((old - raw) / TAU).round(),
                None => raw,
            };
            self.phase = Some(p);
            self.found.source_position = (start as f64 + len as f64 / 2.0) + p / self.step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, n: usize) -> Vec<f32> {
        let mut t = Tone::new(freq, 48_000.0, LEVEL);
        (0..n).map(|_| t.next_sample()).collect()
    }

    fn check(freq: f64, v: &[f32]) -> Found {
        let mut c = Checker::new(freq, 48_000.0, LEVEL, 4800);
        for b in v.chunks(512) {
            c.feed(b.iter().copied());
        }
        c.found
    }

    #[test]
    fn clean_tone_passes() {
        for f in [997.0, 1499.0] {
            let r = check(f, &tone(f, 480_000));
            assert_eq!((r.clicks, r.dropout_samples), (0, 0));
            assert!(r.worst < 1e-3 && (r.level - 1.0).abs() < 1e-3, "{r:?}");
        }
    }

    #[test]
    fn finds_one_lost_or_repeated_sample_anywhere_in_the_cycle() {
        for f in [997.0, 1499.0] {
            for at in 20_000..20_100 {
                let mut lost = tone(f, 40_000);
                lost.remove(at);
                assert_eq!(check(f, &lost).clicks, 1, "lost {at}");
                let mut twice = tone(f, 40_000);
                twice.insert(at, twice[at]);
                assert_eq!(check(f, &twice).clicks, 1, "repeated {at}");
            }
        }
    }

    #[test]
    fn finds_a_repeated_buffer_a_gap_and_nan() {
        let v = tone(997.0, 96_000);
        let mut rep = v.clone();
        rep.copy_within(48_000..48_512, 48_512);
        assert!(check(997.0, &rep).clicks >= 1);
        let mut gap = v.clone();
        gap[48_000..48_480].fill(0.0);
        let r = check(997.0, &gap);
        assert!(
            r.clicks >= 1 && (460..=520).contains(&r.dropout_samples),
            "{r:?}"
        );
        let mut nan = v;
        nan[50_000] = f32::NAN;
        assert!(check(997.0, &nan).clicks >= 1);
    }

    #[test]
    fn tolerates_and_measures_clock_drift() {
        // A tone played 100 ppm fast moves ahead by 48 samples in 10 s.
        let v: Vec<f32> = (0..480_000)
            .map(|n| ((TAU * 997.0 / 48_000.0 * 1.0001 * n as f64).sin() * LEVEL) as f32)
            .collect();
        let r = check(997.0, &v);
        assert_eq!(r.clicks, 0);
        let mid = 480_000.0 - 128.0; // the last block is 256 samples
        assert!((r.source_position - mid - 48.0).abs() < 1.0, "{r:?}");
    }

    #[test]
    fn does_not_allocate() {
        let v = tone(997.0, 48_000);
        let mut c = Checker::new(997.0, 48_000.0, LEVEL, 0);
        let before = crate::rt::allocs();
        crate::rt::guard(|| v.chunks(512).for_each(|b| c.feed(b.iter().copied())));
        assert_eq!(crate::rt::allocs(), before);
    }
}
