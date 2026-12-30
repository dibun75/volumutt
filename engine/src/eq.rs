//! Tone control: up to [`MAX_FILTERS`] filters in a row. The mixer decides which, and the audio thread fades to them.
//!
//! A filter with 0 dB lets sound through unchanged. So a filter fades to 0 dB before it changes frequency or shape, and
//! nothing ever jumps.

use std::f64::consts::TAU;

use crate::rt::Table;

pub const MAX_FILTERS: usize = 40;
/// Frames between two small steps of a fade.
const STEP_FRAMES: usize = 8;
/// How fast a filter's gain moves.
const DB_PER_SECOND: f64 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Peak,
    LowShelf,
    HighShelf,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Filter {
    pub kind: Kind,
    pub freq: f32,
    pub db: f32,
    pub q: f32,
}

impl Filter {
    const OFF: Self = Self {
        kind: Kind::Peak,
        freq: 1000.0,
        db: 0.0,
        q: 1.0,
    };

    fn is_sensible(&self) -> bool {
        self.db.is_finite()
            && self.db.abs() <= 30.0
            && (10.0..=22_000.0).contains(&self.freq)
            && (0.05..=20.0).contains(&self.q)
    }

    fn same_shape(&self, o: &Self) -> bool {
        (self.kind, self.freq, self.q) == (o.kind, o.freq, o.q)
    }

    /// The usual formulas from Robert Bristow-Johnson's "Audio EQ Cookbook". Only to work out the curve.
    fn coefficients(&self, rate: f64) -> Biquad {
        let a = 10f64.powf(f64::from(self.db) / 40.0);
        let (sin, cos) = (TAU * f64::from(self.freq) / rate).sin_cos();
        let alpha = sin / (2.0 * f64::from(self.q));
        let (b, a) = match self.kind {
            Kind::Peak => (
                [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
            ),
            Kind::LowShelf | Kind::HighShelf => {
                // A high shelf is a low shelf with the direction of the cosine turned round.
                let c = if self.kind == Kind::LowShelf {
                    cos
                } else {
                    -cos
                };
                let s = if self.kind == Kind::LowShelf {
                    1.0
                } else {
                    -1.0
                };
                let (p, m, r) = (a + 1.0, a - 1.0, 2.0 * a.sqrt() * alpha);
                (
                    [
                        a * (p - m * c + r),
                        s * 2.0 * a * (m - p * c),
                        a * (p - m * c - r),
                    ],
                    [p + m * c + r, s * -2.0 * (m + p * c), p + m * c - r],
                )
            }
        };
        Biquad {
            b: b.map(|x| x / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    /// How much this filter changes a tone, in dB.
    fn db_at(&self, freq: f64, rate: f64) -> f64 {
        let w = TAU * freq / rate;
        let size = |c0: f64, c1: f64, c2: f64| {
            let re = c0 + c1 * w.cos() + c2 * (2.0 * w).cos();
            let im = c1 * w.sin() + c2 * (2.0 * w).sin();
            re * re + im * im
        };
        10.0 * (size(self.b[0], self.b[1], self.b[2]) / size(1.0, self.a[0], self.a[1])).log10()
    }
}

/// The same curve as a state variable filter. Its memory keeps its meaning while the settings move, where the usual form
/// jumps. At 0 dB both `mix` values are 0 and sound passes through untouched.
#[derive(Debug, Clone, Copy)]
struct Mover {
    a: [f64; 3],
    mix: [f64; 3],
}

impl Mover {
    fn new(f: &Filter, rate: f64) -> Self {
        let a = 10f64.powf(f64::from(f.db) / 40.0);
        let t = (TAU / 2.0 * f64::from(f.freq) / rate).tan();
        let q = f64::from(f.q);
        let (g, k, mix) = match f.kind {
            Kind::Peak => {
                let k = 1.0 / (q * a);
                (t, k, [1.0, k * (a * a - 1.0), 0.0])
            }
            Kind::LowShelf => {
                let k = 1.0 / q;
                (t / a.sqrt(), k, [1.0, k * (a - 1.0), a * a - 1.0])
            }
            Kind::HighShelf => {
                let k = 1.0 / q;
                (t * a.sqrt(), k, [a * a, k * (1.0 - a) * a, 1.0 - a * a])
            }
        };
        let a1 = 1.0 / (1.0 + g * (g + k));
        Self {
            a: [a1, g * a1, g * g * a1],
            mix,
        }
    }

    fn run(&self, s: &mut [f64; 2], x: f64) -> f64 {
        let ([a1, a2, a3], [m0, m1, m2]) = (self.a, self.mix);
        let v3 = x - s[1];
        let v1 = a1 * s[0] + a2 * v3;
        let v2 = s[1] + a2 * s[0] + a3 * v3;
        *s = [2.0 * v1 - s[0], 2.0 * v2 - s[1]];
        m0 * x + m1 * v1 + m2 * v2
    }
}

/// The highest point of all filters together, in dB. Never below 0.
fn highest(filters: &[Filter]) -> f64 {
    const RATE: f64 = 48_000.0;
    let all: Vec<Biquad> = filters.iter().map(|f| f.coefficients(RATE)).collect();
    let at = |freq: f64| all.iter().map(|b| b.db_at(freq, RATE)).sum::<f64>();
    // From 10 Hz to 23.9 kHz in steps of about a 24th of an octave, and at each filter's own frequency.
    let grid = (0..270).map(|i| 10.0 * 2f64.powf(f64::from(i) / 24.0));
    grid.chain(filters.iter().map(|f| f64::from(f.freq)))
        .filter(|f| *f < RATE / 2.0)
        .map(at)
        .fold(0.0, f64::max)
}

const WORDS: usize = 2 + 4 * MAX_FILTERS;

/// The wanted filters, handed from the mixer to the audio thread.
#[derive(Default)]
pub struct Shared(Table<WORDS>);

impl Shared {
    /// Call from one thread at a time. Filters that make no sense are left out. The whole sound goes down by as much as
    /// the filters lift their loudest frequency, so an equaliser never makes an app louder.
    pub fn set(&self, filters: &[Filter]) {
        let good: Vec<Filter> = filters
            .iter()
            .filter(|f| f.db != 0.0 && f.is_sensible())
            .copied()
            .take(MAX_FILTERS)
            .collect();
        let mut w = [0f32; WORDS];
        w[0] = good.len() as f32;
        w[1] = -highest(&good) as f32;
        for (f, w) in good.iter().zip(w[2..].as_chunks_mut::<4>().0) {
            *w = [f.kind as u8 as f32, f.freq, f.db, f.q];
        }
        self.0.store(&w);
    }
}

/// Ten bands, an octave apart.
pub const BANDS: [f32; 10] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16_000.0,
];

/// The user's ten sliders.
#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Bands {
    pub on: bool,
    /// In dB, from -12 to 12.
    pub db: [f32; 10],
}

impl Bands {
    pub fn clamped(mut self) -> Self {
        self.db = self.db.map(|d| {
            if d.is_nan() {
                0.0
            } else {
                d.clamp(-12.0, 12.0)
            }
        });
        self
    }

    /// It changes the sound.
    pub fn is_active(&self) -> bool {
        self.on && self.db.iter().any(|d| *d != 0.0)
    }

    pub fn filters(&self) -> impl Iterator<Item = Filter> {
        let on = self.on;
        // One octave wide.
        let one = |(freq, db)| Filter {
            kind: Kind::Peak,
            freq,
            db,
            q: 1.41,
        };
        BANDS.into_iter().zip(self.db).filter(move |_| on).map(one)
    }
}

/// Two times ten bands leave room for this many.
const MAX_CORRECTION: usize = MAX_FILTERS - 2 * BANDS.len();

/// Reads a headphone correction in the text form that Equalizer APO and AutoEq use:
/// `Filter 1: ON PK Fc 105 Hz Gain -2.5 dB Q 0.70`. The `Preamp` line isn't needed, because we work that out ourselves.
pub fn read_correction(text: &str) -> Result<Vec<Filter>, String> {
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.to_ascii_lowercase().starts_with("filter") {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let after = |name: &str| {
            let i = words.iter().position(|w| w.eq_ignore_ascii_case(name))?;
            words.get(i + 1)?.replace(',', ".").parse::<f32>().ok()
        };
        let Some(on) = words.iter().position(|w| w.eq_ignore_ascii_case("on")) else {
            continue;
        };
        let bad = || format!("can't read this line: {line}");
        let kind = match words.get(on + 1).map(|w| w.to_ascii_uppercase()).as_deref() {
            Some("PK" | "PEQ") => Kind::Peak,
            Some("LS" | "LSC" | "LSQ") => Kind::LowShelf,
            Some("HS" | "HSC" | "HSQ") => Kind::HighShelf,
            _ => return Err(bad()),
        };
        let f = Filter {
            kind,
            freq: after("Fc").ok_or_else(bad)?,
            db: after("Gain").ok_or_else(bad)?,
            q: after("Q").unwrap_or(std::f32::consts::FRAC_1_SQRT_2),
        };
        if !f.is_sensible() {
            return Err(bad());
        }
        found.push(f);
    }
    match found.len() {
        0 => Err("no filters found. Volumutt reads parametric files, with lines such as \"Filter 1: ON PK Fc 105 Hz Gain \
                  -2.5 dB Q 0.70\""
            .into()),
        n if n > MAX_CORRECTION => Err(format!("{n} filters are too many, {MAX_CORRECTION} is the most")),
        _ => Ok(found),
    }
}

struct Slot {
    now: Filter,
    math: Mover,
    /// Memory of the filter for the left and right side.
    state: [[f64; 2]; 2],
}

/// The audio thread's side.
pub struct Eq {
    rate: f64,
    words: [f32; WORDS],
    seen: u32,
    slots: [Slot; MAX_FILTERS],
    /// Slots before this one may be doing something.
    used: usize,
    /// How far everything is turned down now.
    level_db: f32,
}

impl Eq {
    fn level(&self) -> f32 {
        10f32.powf(self.level_db / 20.0)
    }

    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            words: [0.0; WORDS],
            seen: 0,
            slots: std::array::from_fn(|_| Slot {
                now: Filter::OFF,
                math: Mover::new(&Filter::OFF, rate),
                state: [[0.0; 2]; 2],
            }),
            used: 0,
            level_db: 0.0,
        }
    }

    fn wanted(&self, i: usize) -> Filter {
        if i >= self.words[0] as usize {
            return Filter::OFF;
        }
        let w = &self.words[2 + 4 * i..][..4];
        let f = Filter {
            kind: match w[0] as u8 {
                0 => Kind::Peak,
                1 => Kind::LowShelf,
                _ => Kind::HighShelf,
            },
            freq: w[1],
            db: w[2],
            q: w[3],
        };
        // Headsets in a call run at 16 or 24 kHz. Leave out what they can't play.
        if f64::from(f.freq) < 0.45 * self.rate {
            f
        } else {
            Filter::OFF
        }
    }

    /// Shapes the frames in place. Returns whether it changed anything, so the caller knows to limit the result.
    pub fn run(&mut self, shared: &Shared, frames: &mut [[f32; 2]]) -> bool {
        if shared.0.load_new(&mut self.seen, &mut self.words) {
            self.used = self.used.max(self.words[0] as usize);
        }
        if self.used == 0 && self.level_db == 0.0 && self.words[1] == 0.0 {
            return false;
        }
        let max_db = (DB_PER_SECOND * STEP_FRAMES as f64 / self.rate) as f32;
        for part in frames.chunks_mut(STEP_FRAMES) {
            // Down ahead of the filters and up in step with them. Otherwise bands that lift would be too loud for a moment.
            let from = self.level();
            self.level_db += (self.words[1] - self.level_db).clamp(-3.0 * max_db, max_db);
            let slope = (self.level() - from) / part.len() as f32;
            for (i, f) in part.iter_mut().enumerate() {
                let g = from + slope * (i + 1) as f32;
                // One broken sample would stay in the filters for ever.
                *f = f.map(|s| if s.is_finite() { s * g } else { 0.0 });
            }
            for i in 0..self.used {
                let want = self.wanted(i);
                let s = &mut self.slots[i];
                if s.now.db == 0.0 && !s.now.same_shape(&want) {
                    s.now = Filter { db: 0.0, ..want };
                    s.state = [[0.0; 2]; 2];
                }
                let goal = if s.now.same_shape(&want) {
                    want.db
                } else {
                    0.0
                };
                if s.now.db != goal {
                    s.now.db += (goal - s.now.db).clamp(-max_db, max_db);
                    s.math = Mover::new(&s.now, self.rate);
                }
                if s.now.db == 0.0 {
                    continue;
                }
                for f in part.iter_mut() {
                    for (side, x) in f.iter_mut().enumerate() {
                        *x = s.math.run(&mut s.state[side], f64::from(*x)) as f32;
                    }
                }
            }
            while self.used > self.words[0] as usize && self.slots[self.used - 1].now.db == 0.0 {
                self.used -= 1;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn peak(freq: f32, db: f32) -> Filter {
        Filter {
            kind: Kind::Peak,
            freq,
            db,
            q: 1.41,
        }
    }

    /// Level of a tone after the filters have settled, in dB.
    fn measure(filters: &[Filter], freq: f64) -> f64 {
        let (shared, mut eq) = (Shared::default(), Eq::new(RATE));
        shared.set(filters);
        let mut v: Vec<[f32; 2]> = (0..48_000)
            .map(|i| [(0.5 * (TAU * freq * f64::from(i) / RATE).sin()) as f32; 2])
            .collect();
        v.chunks_mut(512).for_each(|c| {
            eq.run(&shared, c);
        });
        let end = &v[24_000..];
        let power = end.iter().map(|f| f64::from(f[0]).powi(2)).sum::<f64>() / end.len() as f64;
        10.0 * (power / 0.125).log10()
    }

    #[test]
    fn filters_do_what_they_say_and_never_add_level() {
        // A cut works as asked.
        assert!((measure(&[peak(1000.0, -6.0)], 1000.0) + 6.0).abs() < 0.05);
        assert!(measure(&[peak(1000.0, -6.0)], 50.0).abs() < 0.1);
        // A lift keeps its own frequency at the level it had, and turns the rest down.
        assert!(measure(&[peak(1000.0, 6.0)], 1000.0).abs() < 0.05);
        assert!((measure(&[peak(1000.0, 6.0)], 50.0) + 6.0).abs() < 0.1);
        let shelf = |kind, freq| Filter {
            kind,
            freq,
            db: -9.0,
            q: 0.7,
        };
        let low = [shelf(Kind::LowShelf, 200.0)];
        assert!((measure(&low, 20.0) + 9.0).abs() < 0.1 && measure(&low, 8000.0).abs() < 0.1);
        let high = [shelf(Kind::HighShelf, 4000.0)];
        assert!((measure(&high, 18_000.0) + 9.0).abs() < 0.2 && measure(&high, 100.0).abs() < 0.1);
        // Neighbours that add up are counted together.
        let many: Vec<_> = [500.0, 700.0, 1000.0, 1400.0].map(|f| peak(f, 12.0)).into();
        for f in [100.0, 500.0, 840.0, 1000.0, 5000.0] {
            assert!(measure(&many, f) < 0.05, "{f} Hz");
        }
    }

    #[test]
    fn reads_correction_files() {
        let f = read_correction(
            "Preamp: -6.2 dB\r\nFilter 1: ON LSC Fc 105 Hz Gain 6.5 dB Q 0.70\r\n\
             Filter 2: ON PK Fc 2,050.5 Hz Gain 1 dB Q 1\nFilter 3: OFF PK Fc 9 Hz Gain 1 dB Q 1\n\
             Filter 4: ON HS Fc 10000 Hz Gain -4 dB\n",
        );
        assert!(f.unwrap_err().contains("Filter 2"));
        let f = read_correction(
            "# note\nPreamp: -6.2 dB\nFilter 1: ON LSC Fc 105 Hz Gain 6.5 dB Q 0.70\n\
             Filter 2: ON PK Fc 2050 Hz Gain -1.5 dB Q 1.41\nFilter 3: OFF PK Fc 9 Hz Gain 1 dB Q 1\n\
             Filter 4: ON HS Fc 10000 Hz Gain -4 dB\n",
        )
        .unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!(
            (f[0].kind, f[0].freq, f[0].db, f[0].q),
            (Kind::LowShelf, 105.0, 6.5, 0.7)
        );
        assert_eq!(
            (f[1].kind, f[2].kind, f[2].q),
            (Kind::Peak, Kind::HighShelf, 0.707_106_77)
        );
        for bad in [
            "",
            "hello",
            "GraphicEQ: 20 -1; 40 -2",
            "Filter 1: ON PK Fc 105 Hz Gain 90 dB Q 1",
            "Filter 1: ON NO Fc 50 Hz",
            "Filter 1: ON PK Gain 1 dB",
            "Filter 1: ON PK Fc nan Hz Gain 1 dB Q 1",
        ] {
            assert!(read_correction(bad).is_err(), "{bad}");
        }
        assert!(read_correction(&"Filter: ON PK Fc 100 Hz Gain 1 dB Q 1\n".repeat(21)).is_err());
    }

    #[test]
    fn nonsense_filters_are_left_out() {
        let bad = [
            peak(f32::NAN, 6.0),
            peak(1000.0, f32::INFINITY),
            Filter {
                q: 0.0,
                ..peak(1000.0, 6.0)
            },
            peak(90_000.0, 6.0),
        ];
        assert!(measure(&bad, 1000.0).abs() < 1e-6);
        // Above what a headset in a call can play.
        let (shared, mut eq) = (Shared::default(), Eq::new(16_000.0));
        shared.set(&[peak(16_000.0, -12.0)]);
        let mut v = [[0.5f32; 2]; 64];
        eq.run(&shared, &mut v);
        assert!(v.iter().all(|f| *f == [0.5; 2]));
    }

    #[test]
    fn switched_off_it_changes_nothing_and_it_gets_there_again() {
        let (shared, mut eq) = (Shared::default(), Eq::new(RATE));
        let mut v = [[0.3f32, -0.7]; 512];
        assert!(!eq.run(&shared, &mut v));
        shared.set(&[peak(100.0, 12.0), peak(3000.0, -12.0)]);
        assert!(eq.run(&shared, &mut v));
        shared.set(&[]);
        for _ in 0..80 {
            eq.run(&shared, &mut v);
        }
        v = [[0.3, -0.7]; 512];
        assert!(!eq.run(&shared, &mut v));
        assert!(v.iter().all(|f| *f == [0.3, -0.7]));
    }

    #[test]
    fn a_broken_sample_does_not_stay() {
        let (shared, mut eq) = (Shared::default(), Eq::new(RATE));
        shared.set(&[peak(1000.0, -6.0)]);
        let mut v = [[f32::NAN, f32::INFINITY]; 64];
        eq.run(&shared, &mut v);
        let mut v = [[0.5f32; 2]; 4800];
        eq.run(&shared, &mut v);
        assert!((v[4799][0] - 0.5).abs() < 0.01);
    }
}
