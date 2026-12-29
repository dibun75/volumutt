//! Volume and channel mapping. Pure code, safe to call on the audio thread.

/// One output buffer: `channels` interleaved channels.
pub struct OutBuf<'a> {
    pub channels: usize,
    pub data: &'a mut [f32],
}

/// A volume that moves in a straight line, so changes never click. Starts silent.
pub struct Gain {
    now: f32,
    step: f32,
}

impl Gain {
    /// A full swing from 0 to 1 takes `ramp_ms`.
    pub fn new(rate: f64, ramp_ms: f64) -> Self {
        Self {
            now: 0.0,
            step: (1000.0 / (rate * ramp_ms)) as f32,
        }
    }

    /// Never above 1.0, so an app can't come out louder than it plays. NaN counts as silence.
    pub fn clamp(target: f32) -> f32 {
        if target.is_nan() {
            0.0
        } else {
            target.clamp(0.0, 1.0)
        }
    }

    fn at(&self, target: f32, frame: usize) -> f32 {
        let d = target - self.now;
        let reach = self.step * (frame + 1) as f32;
        if d.abs() <= reach {
            target
        } else {
            self.now + reach.copysign(d)
        }
    }

    /// Copies interleaved `input` to the outputs at volume `target`. Mono input goes to both sides, a mono output gets
    /// the average, and channels past the second are silent. Frames missing from the input are silent.
    pub fn render<'a>(
        &mut self,
        target: f32,
        input: &[f32],
        in_ch: usize,
        outs: impl Iterator<Item = OutBuf<'a>>,
        total_out: usize,
    ) {
        let target = Self::clamp(target);
        let in_ch = in_ch.max(1);
        let in_frames = input.len() / in_ch;
        let mut first = 0; // index of this buffer's first channel within the device
        let mut frames = 0;
        for out in outs {
            let ch = out.channels.max(1);
            frames = frames.max(out.data.len() / ch);
            for (f, frame) in out.data.chunks_exact_mut(ch).enumerate() {
                if f >= in_frames {
                    frame.fill(0.0);
                    continue;
                }
                let g = self.at(target, f);
                let l = input[f * in_ch];
                let r = if in_ch > 1 { input[f * in_ch + 1] } else { l };
                for (c, s) in frame.iter_mut().enumerate() {
                    let v = match first + c {
                        _ if total_out == 1 => 0.5 * (l + r),
                        0 => l,
                        1 => r,
                        _ => 0.0,
                    };
                    *s = v * g;
                }
            }
            first += ch;
        }
        if frames > 0 {
            self.now = self.at(target, frames - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(g: &mut Gain, t: f32, input: &[f32], in_ch: usize, out_ch: usize) -> Vec<f32> {
        let mut v = vec![9.0; input.len() / in_ch * out_ch];
        g.render(
            t,
            input,
            in_ch,
            [OutBuf {
                channels: out_ch,
                data: &mut v,
            }]
            .into_iter(),
            out_ch,
        );
        v
    }

    #[test]
    fn starts_silent_ramps_without_steps_and_never_exceeds_one() {
        let mut g = Gain::new(48_000.0, 20.0);
        let mut all = Vec::new();
        for t in [5.0, 5.0, 5.0, 0.3, 0.3, f32::NAN, 1.0] {
            all.extend(run(&mut g, t, &[1.0; 1024], 2, 2).chunks(2).map(|c| c[0]));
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
        let full = || {
            let mut g = Gain::new(48_000.0, 20.0);
            g.now = 1.0;
            g
        };
        assert_eq!(run(&mut full(), 1.0, &[0.5, -0.25], 2, 2), [0.5, -0.25]);
        assert_eq!(run(&mut full(), 1.0, &[0.5], 1, 2), [0.5, 0.5]);
        assert_eq!(
            run(&mut full(), 1.0, &[0.5, -0.25], 2, 4),
            [0.5, -0.25, 0.0, 0.0]
        );
        assert_eq!(run(&mut full(), 1.0, &[0.5, -0.25], 2, 1), [0.125]);
        // One buffer per channel.
        let (mut l, mut r) = ([9.0; 1], [9.0; 1]);
        let outs = [
            OutBuf {
                channels: 1,
                data: &mut l,
            },
            OutBuf {
                channels: 1,
                data: &mut r,
            },
        ];
        full().render(1.0, &[0.5, -0.25], 2, outs.into_iter(), 2);
        assert_eq!((l, r), ([0.5], [-0.25]));
        // A hard-panned signal keeps playing on its own side (FineTune #429).
        assert_eq!(run(&mut full(), 1.0, &[0.0, 0.5], 2, 2), [0.0, 0.5]);
    }

    #[test]
    fn short_input_is_padded_with_silence() {
        let mut g = Gain::new(48_000.0, 20.0);
        let mut v = [9.0; 4];
        g.render(
            1.0,
            &[],
            2,
            [OutBuf {
                channels: 2,
                data: &mut v,
            }]
            .into_iter(),
            2,
        );
        assert_eq!(v, [0.0; 4]);
    }

    #[test]
    fn does_not_allocate() {
        let mut g = Gain::new(48_000.0, 20.0);
        let input = [0.1; 1024];
        let mut out = [0.0; 1024];
        let before = crate::rt::allocs();
        crate::rt::guard(|| {
            for _ in 0..100 {
                g.render(
                    0.5,
                    &input,
                    2,
                    [OutBuf {
                        channels: 2,
                        data: &mut out,
                    }]
                    .into_iter(),
                    2,
                );
            }
        });
        assert_eq!(crate::rt::allocs(), before);
    }
}
