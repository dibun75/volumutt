//! Volume and channel mapping. Pure code, safe to call on the audio thread.

use crate::clean::Cleaner;
use crate::eq::{self, Eq};

/// One output buffer: `channels` interleaved channels.
pub struct OutBuf<'a> {
    pub channels: usize,
    pub data: &'a mut [f32],
}

/// How one app should sound right now. Plain numbers, so the audio thread can read them without waiting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sound {
    /// 0 to 1. See [`clamp`].
    pub volume: f32,
    /// -1 is only left, 0 the middle, 1 only right.
    pub balance: f32,
    /// Lets `volume` go up to [`MAX_BOOST`], with a limiter behind it.
    pub boost: bool,
    /// Turns loud passages down towards [`EVEN_LEVEL`].
    pub even: bool,
}

/// Average level of quiet to normal speech, -20 dB below full scale. Louder sound comes down to about this.
const EVEN_LEVEL: f32 = 0.1;

/// Twice the level, or 6 dB.
pub const MAX_BOOST: f32 = 2.0;

impl Default for Sound {
    fn default() -> Self {
        Self {
            volume: 1.0,
            balance: 0.0,
            boost: false,
            even: false,
        }
    }
}

impl Sound {
    /// Volume of the left and right side. Balance only ever lowers the other side.
    fn sides(&self) -> [f32; 2] {
        let v = if self.boost {
            clamp_to(self.volume, MAX_BOOST)
        } else {
            clamp(self.volume)
        };
        let b = if self.balance.is_nan() {
            0.0
        } else {
            self.balance.clamp(-1.0, 1.0)
        };
        [v * (1.0 - b).min(1.0), v * (1.0 + b).min(1.0)]
    }
}

/// Never above 1.0, so an app can't come out louder than it plays. NaN counts as silence.
pub fn clamp(volume: f32) -> f32 {
    clamp_to(volume, 1.0)
}

pub fn clamp_to(volume: f32, max: f32) -> f32 {
    if volume.is_nan() {
        0.0
    } else {
        volume.clamp(0.0, max)
    }
}

/// Follows how loud the sound is on average, and slowly turns down what is above [`EVEN_LEVEL`]. Never turns anything up.
struct Leveler {
    power: f32,
    gain: f32,
    /// Shares of the way per frame: for measuring, for turning down and for coming back.
    listen: f32,
    down: f32,
    up: f32,
}

impl Leveler {
    fn new(rate: f64) -> Self {
        let share = |seconds: f64| (1.0 - (-1.0 / (seconds * rate)).exp()) as f32;
        Self {
            power: 0.0,
            gain: 1.0,
            listen: share(0.3),
            down: share(0.1),
            up: share(1.5),
        }
    }

    fn run(&mut self, [l, r]: [f32; 2], on: bool) -> [f32; 2] {
        if !on && self.gain == 1.0 {
            return [l, r];
        }
        let now = (l * l).max(r * r);
        if now.is_finite() {
            self.power += (now - self.power) * self.listen;
        }
        let level = self.power.sqrt();
        let want = if on && level > EVEN_LEVEL {
            EVEN_LEVEL / level
        } else {
            1.0
        };
        let share = if want < self.gain { self.down } else { self.up };
        self.gain += (want - self.gain) * share;
        if self.gain > 0.9999 && want == 1.0 {
            self.gain = 1.0;
        }
        [l * self.gain, r * self.gain]
    }
}

/// Turns both sides down together the moment a sample would go above full scale, then slowly lets go.
struct Limiter {
    gain: f32,
    release: f32,
}

impl Limiter {
    fn new(rate: f64) -> Self {
        Self {
            gain: 1.0,
            release: (1.0 - (-1.0 / (0.1 * rate)).exp()) as f32,
        }
    }

    fn run(&mut self, [l, r]: [f32; 2], on: bool) -> [f32; 2] {
        if !on && self.gain >= 1.0 {
            return [l, r];
        }
        let peak = l.abs().max(r.abs());
        let most = if on && peak > 1.0 { 1.0 / peak } else { 1.0 };
        self.gain = (self.gain + (1.0 - self.gain) * self.release).min(most);
        if self.gain > 0.99999 {
            self.gain = 1.0;
        }
        let out = [l * self.gain, r * self.gain];
        // Only catches rounding.
        if on {
            out.map(|s| s.clamp(-1.0, 1.0))
        } else {
            out
        }
    }
}

/// A number that moves in a straight line, so changes never click.
struct Ramp {
    now: f32,
    step: f32,
}

impl Ramp {
    /// A move of 1 takes `ms`.
    fn new(now: f32, rate: f64, ms: f64) -> Self {
        Self {
            now,
            step: (1000.0 / (rate * ms)) as f32,
        }
    }

    fn next(&mut self, target: f32) -> f32 {
        let d = target - self.now;
        self.now = if d.abs() <= self.step {
            target
        } else {
            self.now + self.step.copysign(d)
        };
        self.now
    }
}

/// More than any device asks for at once. Frames beyond it would be silent.
pub const MAX_FRAMES: usize = 16_384;

/// Everything that happens to an app's sound between the tap and the output. Starts silent.
pub struct Chain {
    /// Takes background noise away, if the user asked for it.
    pub cleaner: Option<Cleaner>,
    gain: [Ramp; 2],
    leveler: Leveler,
    eq: Eq,
    limiter: Limiter,
    /// Finished stereo frames, waiting to be spread over the output's channels.
    done: Vec<[f32; 2]>,
}

impl Chain {
    pub fn new(rate: f64) -> Self {
        Self {
            cleaner: None,
            gain: [(); 2].map(|()| Ramp::new(0.0, rate, 20.0)),
            leveler: Leveler::new(rate),
            eq: Eq::new(rate),
            limiter: Limiter::new(rate),
            done: vec![[0.0; 2]; MAX_FRAMES],
        }
    }

    /// Shapes interleaved `input` and copies it to the outputs. Mono input goes to both sides, a mono output gets the
    /// average, and channels past the second are silent. Frames missing from the input are silent.
    pub fn render<'a>(
        &mut self,
        mut sound: Sound,
        eq: &eq::Shared,
        input: &[f32],
        in_ch: usize,
        outs: impl Iterator<Item = OutBuf<'a>>,
        total_out: usize,
    ) {
        if total_out == 1 {
            // Both sides meet in one speaker, so balance would only make it quieter.
            sound.balance = 0.0;
        }
        let sides = sound.sides();
        let in_ch = in_ch.max(1);
        let frames = (input.len() / in_ch).min(self.done.len());
        for (frame, out) in input.chunks_exact(in_ch).zip(&mut self.done) {
            let l = frame[0];
            let r = if in_ch > 1 { frame[1] } else { l };
            *out = [l, r];
        }
        if let Some(c) = &mut self.cleaner {
            c.run(&mut self.done[..frames]);
        }
        for out in &mut self.done[..frames] {
            *out = self.leveler.run(*out, sound.even);
        }
        let shaped = self.eq.run(eq, &mut self.done[..frames]);
        for out in &mut self.done[..frames] {
            let [l, r] = *out;
            let (a, b) = (self.gain[0].next(sides[0]), self.gain[1].next(sides[1]));
            // Also while a boost that was just switched off is still fading.
            let on = shaped || self.cleaner.is_some() || sound.boost || a > 1.0 || b > 1.0;
            *out = self.limiter.run([l * a, r * b], on);
        }
        let done = &self.done[..frames];
        let mut first = 0; // index of this buffer's first channel within the device
        for out in outs {
            let ch = out.channels.max(1);
            for (f, frame) in out.data.chunks_exact_mut(ch).enumerate() {
                let Some([l, r]) = done.get(f) else {
                    frame.fill(0.0);
                    continue;
                };
                for (c, s) in frame.iter_mut().enumerate() {
                    *s = match first + c {
                        _ if total_out == 1 => 0.5 * (l + r),
                        0 => *l,
                        1 => *r,
                        _ => 0.0,
                    };
                }
            }
            first += ch;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loud(volume: f32) -> Sound {
        Sound {
            volume,
            ..Sound::default()
        }
    }

    fn run(g: &mut Chain, s: Sound, input: &[f32], in_ch: usize, out_ch: usize) -> Vec<f32> {
        run_eq(g, s, &eq::Shared::default(), input, in_ch, out_ch)
    }

    fn run_eq(
        g: &mut Chain,
        s: Sound,
        eq: &eq::Shared,
        input: &[f32],
        in_ch: usize,
        out_ch: usize,
    ) -> Vec<f32> {
        let mut v = vec![9.0; input.len() / in_ch * out_ch];
        let out = OutBuf {
            channels: out_ch,
            data: &mut v,
        };
        g.render(s, eq, input, in_ch, [out].into_iter(), out_ch);
        v
    }

    /// A chain that has finished its first fade.
    fn full() -> Chain {
        let mut g = Chain::new(48_000.0);
        g.gain.iter_mut().for_each(|r| r.now = 1.0);
        g
    }

    #[test]
    fn starts_silent_ramps_without_steps_and_never_exceeds_one() {
        let mut g = Chain::new(48_000.0);
        let mut all = Vec::new();
        for t in [5.0, 5.0, 5.0, 0.3, 0.3, f32::NAN, 1.0] {
            all.extend(
                run(&mut g, loud(t), &[1.0; 1024], 2, 2)
                    .chunks(2)
                    .map(|c| c[0]),
            );
        }
        assert!(all[0] < 0.002);
        assert!(all.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(
            all.windows(2)
                .all(|w| (w[1] - w[0]).abs() <= 1.0 / 960.0 + 1e-6)
        );
        assert_eq!(all[1535], 1.0);
    }

    #[test]
    fn maps_channels() {
        let full = |input: &[f32], i, o| run(&mut full(), loud(1.0), input, i, o);
        assert_eq!(full(&[0.5, -0.25], 2, 2), [0.5, -0.25]);
        assert_eq!(full(&[0.5], 1, 2), [0.5, 0.5]);
        assert_eq!(full(&[0.5, -0.25], 2, 4), [0.5, -0.25, 0.0, 0.0]);
        assert_eq!(full(&[0.5, -0.25], 2, 1), [0.125]);
        // A hard-panned signal keeps playing on its own side (FineTune #429).
        assert_eq!(full(&[0.0, 0.5], 2, 2), [0.0, 0.5]);
    }

    #[test]
    fn fills_one_buffer_per_channel() {
        let (mut l, mut r) = ([9.0; 1], [9.0; 1]);
        let outs = [&mut l, &mut r].map(|b| OutBuf {
            channels: 1,
            data: b,
        });
        full().render(
            loud(1.0),
            &eq::Shared::default(),
            &[0.5, -0.25],
            2,
            outs.into_iter(),
            2,
        );
        assert_eq!((l, r), ([0.5], [-0.25]));
    }

    #[test]
    fn short_input_is_padded_with_silence() {
        let mut v = [9.0; 4];
        let out = OutBuf {
            channels: 2,
            data: &mut v,
        };
        Chain::new(48_000.0).render(
            loud(1.0),
            &eq::Shared::default(),
            &[],
            2,
            [out].into_iter(),
            2,
        );
        assert_eq!(v, [0.0; 4]);
    }

    #[test]
    fn balance_only_lowers_the_other_side() {
        let at = |b| Sound {
            volume: 0.5,
            balance: b,
            ..Sound::default()
        };
        assert_eq!(at(0.0).sides(), [0.5, 0.5]);
        assert_eq!(at(-1.0).sides(), [0.5, 0.0]);
        assert_eq!(at(0.5).sides(), [0.25, 0.5]);
        assert_eq!(at(9.0).sides(), [0.0, 0.5]);
        assert_eq!(at(f32::NAN).sides(), [0.5, 0.5]);
        // One speaker for both sides: balance has nothing to do.
        let right = Sound {
            balance: 1.0,
            ..loud(1.0)
        };
        assert_eq!(run(&mut full(), right, &[0.5, 0.5], 2, 1), [0.5]);
    }

    /// 100 ms of a full-scale tone, the same on both sides.
    fn tone(freq: f32) -> Vec<f32> {
        let w = std::f32::consts::TAU * freq / 48_000.0;
        (0..4800).flat_map(|i| [(w * i as f32).sin(); 2]).collect()
    }

    /// Goes through `sounds`, 100 ms each, and returns the left side.
    fn journey(sounds: &[Sound], freq: f32) -> Vec<f32> {
        let (mut g, input) = (full(), tone(freq));
        let mut all = Vec::new();
        for s in sounds {
            // Callbacks bring 512 frames at a time.
            for block in input.chunks(1024) {
                all.extend(run(&mut g, *s, block, 2, 2).chunks(2).map(|c| c[0]));
            }
        }
        all
    }

    fn boosted(volume: f32) -> Sound {
        Sound {
            boost: true,
            ..loud(volume)
        }
    }

    #[test]
    fn boost_is_louder_but_never_above_full_scale() {
        // Quiet sound really doubles.
        let quiet = run(&mut full(), boosted(2.0), &[0.1; 4000], 2, 2);
        assert!((quiet[3999] - 0.2).abs() < 1e-6);
        // Full-scale sound, a sudden burst, and broken samples stay within full scale.
        for f in [50.0, 997.0, 15_000.0] {
            let v = journey(&[boosted(2.0), loud(2.0), boosted(9.0), loud(0.5)], f);
            assert!(v.iter().all(|s| s.abs() <= 1.0), "{f} Hz");
        }
        let burst: Vec<f32> = (0..2000)
            .map(|i| if i < 1000 { 0.0 } else { 40.0 })
            .collect();
        let out = run(&mut full(), boosted(2.0), &burst, 2, 2);
        assert!(out.iter().all(|s| s.abs() <= 1.0));
        // Without boost a volume above 1 means 1.
        assert_eq!(run(&mut full(), loud(2.0), &[0.5; 2], 2, 2), [0.5; 2]);
    }

    #[test]
    fn changing_the_sound_never_clicks() {
        let left = Sound {
            balance: -1.0,
            ..loud(1.0)
        };
        let right = Sound {
            balance: 1.0,
            ..loud(1.0)
        };
        let all = [
            loud(1.0),
            right,
            left,
            boosted(2.0),
            loud(1.0),
            boosted(1.5),
            loud(0.0),
            loud(1.0),
        ];
        let v = journey(&all, 100.0);
        // The steepest a doubled 100 Hz tone gets, plus one step of the 20 ms fade.
        let most = 2.0 * std::f32::consts::TAU * 100.0 / 48_000.0 + 1.0 / 960.0;
        let step = v
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        // The tone restarts at zero every 100 ms, which is a whole number of waves, so it has no step of its own.
        assert!(step <= most, "{step} > {most}");
    }

    /// Ten bands that go up and down by `db`.
    fn curve(db: f32) -> Vec<eq::Filter> {
        (0..10)
            .map(|i| eq::Filter {
                kind: match i {
                    0 => eq::Kind::LowShelf,
                    9 => eq::Kind::HighShelf,
                    _ => eq::Kind::Peak,
                },
                freq: 31.25 * 2f32.powi(i),
                db: if i % 2 == 0 { db } else { -db },
                q: 1.41,
            })
            .collect()
    }

    #[test]
    fn the_equaliser_never_clicks_or_leaves_full_scale() {
        for f in [60.0, 100.0, 1000.0] {
            let (mut g, input) = (full(), tone(f));
            let shared = eq::Shared::default();
            let mut all = Vec::new();
            for (db, boost) in [
                (0.0, 1.0),
                (12.0, 1.0),
                (-12.0, 1.0),
                (12.0, 2.0),
                (3.0, 1.0),
                (0.0, 1.0),
            ] {
                shared.set(&curve(db));
                for block in input.chunks(1024) {
                    let out = run_eq(&mut g, boosted(boost), &shared, block, 2, 2);
                    all.extend(out.chunks(2).map(|c| c[0]));
                }
            }
            assert!(all.iter().all(|s| s.abs() <= 1.0));
            // A click is a jump in how steep the curve is. A clean tone at full scale bends by at most w squared.
            let w = std::f32::consts::TAU * f / 48_000.0;
            let bend = all
                .windows(3)
                .map(|v| (v[2] - 2.0 * v[1] + v[0]).abs())
                .fold(0.0, f32::max);
            assert!(bend < 0.002 + 1.1 * w * w, "{f} Hz: {bend}");
        }
    }

    #[test]
    fn evening_out_lowers_loud_sound_only() {
        let even = |on| Sound {
            even: on,
            ..loud(1.0)
        };
        let settle = |level: f32| {
            let mut g = full();
            let input: Vec<f32> = tone(997.0).iter().map(|s| s * level).collect();
            let mut last = 0.0f32;
            for _ in 0..40 {
                last = run(&mut g, even(true), &input, 2, 2)
                    .iter()
                    .fold(0.0, |m, s| m.max(s.abs()));
            }
            last / level
        };
        // Quiet sound stays exactly as it is. Full scale and half of it end up at the same level.
        assert_eq!(settle(0.05), 1.0);
        assert!((settle(1.0) - 0.5 * settle(0.5)).abs() < 0.01 && settle(1.0) < 0.2);

        // Going on, loud, quiet and off again: never louder than it came, and no clicks.
        let (mut g, w) = (full(), std::f32::consts::TAU * 100.0 / 48_000.0);
        let mut all = Vec::new();
        for (on, level) in [
            (true, 1.0),
            (true, 1.0),
            (false, 1.0),
            (true, 1.0),
            (false, 1.0),
        ] {
            let input: Vec<f32> = tone(100.0).iter().map(|s| s * level).collect();
            for (block, out) in input
                .chunks(1024)
                .map(|b| (b, run(&mut g, even(on), b, 2, 2)))
            {
                assert!(block.iter().zip(&out).all(|(i, o)| o.abs() <= i.abs()));
                all.extend(out.chunks(2).map(|c| c[0]));
            }
        }
        let bend = all
            .windows(3)
            .map(|v| (v[2] - 2.0 * v[1] + v[0]).abs())
            .fold(0.0, f32::max);
        assert!(bend < 1.5 * w * w, "{bend}");
        // A broken sample doesn't silence the app for good.
        run(&mut g, even(true), &[f32::NAN, f32::INFINITY], 2, 2);
        assert!(run(&mut g, even(true), &[0.05; 2], 2, 2)[0] > 0.0);
    }

    #[test]
    fn does_not_allocate() {
        let mut g = Chain::new(48_000.0);
        let input = [0.1; 1024];
        let mut out = [0.0; 1024];
        let shared = eq::Shared::default();
        shared.set(&curve(6.0));
        let before = crate::rt::allocs();
        crate::rt::guard(|| {
            for i in 0..100 {
                let o = OutBuf {
                    channels: 2,
                    data: &mut out,
                };
                let s = if i % 2 == 0 {
                    loud(0.5)
                } else {
                    Sound {
                        even: true,
                        ..boosted(2.0)
                    }
                };
                g.render(s, &shared, &input, 2, [o].into_iter(), 2);
            }
        });
        assert_eq!(crate::rt::allocs(), before);
    }
}
