//! Takes background noise away from voices, with the voice isolation that comes with macOS (`AUSoundIsolation`). It runs on
//! this Mac, adds about 0.06 s of delay, and keeps every voice. Music almost disappears, so it is only for calls.
//!
//! All calls into Audio Unit code are here. [`Cleaner::new`] and dropping it allocate, so they stay off the audio thread.

use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};

use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM,
};

type Unit = *mut c_void;
type Status = i32;

#[repr(C)]
struct Description {
    kind: u32,
    subtype: u32,
    maker: u32,
    flags: u32,
    mask: u32,
}

#[repr(C)]
struct Callback {
    run: unsafe extern "C" fn(
        NonNull<Feed>,
        *mut u32,
        *const AudioTimeStamp,
        u32,
        u32,
        *mut AudioBufferList,
    ) -> Status,
    with: *mut Feed,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentFindNext(after: *mut c_void, what: *const Description) -> *mut c_void;
    fn AudioComponentInstanceNew(component: *mut c_void, unit: *mut Unit) -> Status;
    fn AudioComponentInstanceDispose(unit: Unit) -> Status;
    fn AudioUnitInitialize(unit: Unit) -> Status;
    fn AudioUnitSetProperty(
        unit: Unit,
        property: u32,
        scope: u32,
        element: u32,
        data: *const c_void,
        size: u32,
    ) -> Status;
    fn AudioUnitRender(
        unit: Unit,
        flags: *mut u32,
        time: *const AudioTimeStamp,
        bus: u32,
        frames: u32,
        data: *mut AudioBufferList,
    ) -> Status;
}

const GLOBAL: u32 = 0;
const INPUT: u32 = 1;
const OUTPUT: u32 = 2;
const STREAM_FORMAT: u32 = 8;
const MAX_FRAMES_PER_SLICE: u32 = 14;
const SET_RENDER_CALLBACK: u32 = 23;

/// The most frames handed over at once.
const SLICE: usize = 4096;

/// What the unit still has to read.
struct Feed {
    sound: Vec<f32>,
    at: usize,
    len: usize,
}

/// # Safety
/// Called by the unit during `AudioUnitRender`, with the `Feed` given to it and buffers of `frames` floats.
unsafe extern "C" fn feed(
    mut from: NonNull<Feed>,
    _: *mut u32,
    _: *const AudioTimeStamp,
    _: u32,
    frames: u32,
    into: *mut AudioBufferList,
) -> Status {
    // SAFETY: see above. The list has one buffer, because the unit's input is mono.
    let (from, out) = unsafe {
        let b = &(*into).mBuffers[0];
        if b.mData.is_null() {
            return -1;
        }
        let n = (frames as usize).min(b.mDataByteSize as usize / 4);
        (
            from.as_mut(),
            std::slice::from_raw_parts_mut(b.mData.cast::<f32>(), n),
        )
    };
    let left = &from.sound[from.at..from.len];
    let n = left.len().min(out.len());
    out[..n].copy_from_slice(&left[..n]);
    out[n..].fill(0.0);
    from.at += n;
    0
}

pub struct Cleaner {
    unit: Unit,
    /// Only touched through this pointer, because the unit keeps a copy of it. Made by `Box`, freed in `drop`.
    feed: *mut Feed,
    out: Vec<f32>,
    /// Frames so far.
    time: f64,
}

// SAFETY: the unit has no ties to a thread, and `Cleaner` is used by one thread at a time.
unsafe impl Send for Cleaner {}

impl Cleaner {
    /// `None` if this Mac can't do it at this sample rate.
    pub fn new(rate: f64) -> Option<Self> {
        let what = Description {
            kind: u32::from_be_bytes(*b"aufx"),
            subtype: u32::from_be_bytes(*b"vois"),
            maker: u32::from_be_bytes(*b"appl"),
            flags: 0,
            mask: 0,
        };
        let mut unit = null_mut();
        // SAFETY: valid pointers to values that outlive the calls.
        unsafe {
            let found = AudioComponentFindNext(null_mut(), &what);
            if found.is_null() || AudioComponentInstanceNew(found, &mut unit) != 0 {
                return None;
            }
        }
        // From here on, dropping it cleans up.
        let c = Self {
            unit,
            feed: Box::into_raw(Box::new(Feed {
                sound: vec![0.0; SLICE],
                at: 0,
                len: 0,
            })),
            out: vec![0.0; SLICE],
            time: 0.0,
        };
        let mono = AudioStreamBasicDescription {
            mSampleRate: rate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let callback = Callback {
            run: feed,
            with: c.feed,
        };
        let ready = c.set(STREAM_FORMAT, INPUT, &mono)
            && c.set(STREAM_FORMAT, OUTPUT, &mono)
            && c.set(MAX_FRAMES_PER_SLICE, GLOBAL, &(SLICE as u32))
            && c.set(SET_RENDER_CALLBACK, INPUT, &callback)
            // SAFETY: a unit we made.
            && unsafe { AudioUnitInitialize(c.unit) } == 0;
        ready.then_some(c)
    }

    fn set<T>(&self, property: u32, scope: u32, value: &T) -> bool {
        let data = std::ptr::from_ref(value).cast();
        // SAFETY: `T` is the C type that belongs to the property. The unit copies it.
        unsafe {
            AudioUnitSetProperty(self.unit, property, scope, 0, data, size_of::<T>() as u32) == 0
        }
    }

    /// Replaces the sound with its voices, the same on both sides. If macOS reports an error, the sound stays as it is.
    pub fn run(&mut self, sound: &mut [[f32; 2]]) {
        for part in sound.chunks_mut(SLICE) {
            // SAFETY: the unit reads it only during `AudioUnitRender` below.
            let feed = unsafe { &mut *self.feed };
            for ([l, r], s) in part.iter().zip(&mut feed.sound) {
                let both = 0.5 * (l + r);
                // One broken number would stay in the unit's memory.
                *s = if both.is_finite() { both } else { 0.0 };
            }
            (feed.at, feed.len) = (0, part.len());
            let mut list = AudioBufferList {
                mNumberBuffers: 1,
                mBuffers: [AudioBuffer {
                    mNumberChannels: 1,
                    mDataByteSize: part.len() as u32 * 4,
                    mData: self.out.as_mut_ptr().cast(),
                }],
            };
            // SAFETY: plain numbers, for which all zeros is a valid value.
            let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
            time.mFlags = AudioTimeStampFlags::SampleTimeValid;
            time.mSampleTime = self.time;
            self.time += part.len() as f64;
            let mut flags = 0;
            // SAFETY: the list describes `out`, which holds at least `part.len()` floats.
            let status = unsafe {
                AudioUnitRender(
                    self.unit,
                    &mut flags,
                    &time,
                    0,
                    part.len() as u32,
                    &mut list,
                )
            };
            let data: *const f32 = list.mBuffers[0].mData.cast();
            let n = part.len().min(list.mBuffers[0].mDataByteSize as usize / 4);
            if status != 0 || data.is_null() {
                continue;
            }
            // SAFETY: the unit filled `n` floats here, in `out` or in a buffer of its own that lasts until the next render.
            let clean = unsafe { std::slice::from_raw_parts(data, n) };
            for (s, c) in part.iter_mut().zip(clean) {
                *s = if c.is_finite() { [*c; 2] } else { [0.0; 2] };
            }
        }
    }
}

impl Drop for Cleaner {
    fn drop(&mut self) {
        // SAFETY: made in `new` and not used after this. The unit goes first, because it points to `feed`.
        unsafe {
            AudioComponentInstanceDispose(self.unit);
            drop(Box::from_raw(self.feed));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|s| s * s).sum::<f32>() / s.len() as f32).sqrt()
    }

    /// Quiet hiss, the same on every run.
    fn hiss(n: usize, level: f32) -> Vec<f32> {
        let mut x = 1u32;
        let noise = (0..n).map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * level * 12f32.sqrt()
        });
        noise.collect()
    }

    /// In blocks of changing size, as devices ask for them.
    fn clean(c: &mut Cleaner, sound: &[f32]) -> Vec<f32> {
        let mut all: Vec<[f32; 2]> = sound.iter().map(|s| [*s; 2]).collect();
        let (mut rest, mut sizes) = (&mut all[..], [512, 480, 31, 1024, 6000].iter().cycle());
        while !rest.is_empty() {
            let (now, later) = rest.split_at_mut(rest.len().min(*sizes.next().unwrap()));
            c.run(now);
            rest = later;
        }
        all.iter().map(|s| s[0]).collect()
    }

    /// Speech made by this Mac, written to a file and never played.
    fn speech() -> Vec<f32> {
        let file = std::env::temp_dir().join(format!("volumutt-speech-{}.wav", std::process::id()));
        let text = "Good morning everyone, and thanks for joining. Today we go through the plan for the next release.";
        let done = std::process::Command::new("/usr/bin/say")
            .args(["--file-format=WAVE", "--data-format=LEF32@48000", "-o"])
            .arg(&file)
            .arg(text)
            .status();
        assert!(done.unwrap().success());
        let bytes = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        let (floats, _) = bytes[at..].as_chunks::<4>();
        floats.iter().map(|b| f32::from_le_bytes(*b)).collect()
    }

    #[test]
    fn voices_stay_and_noise_goes() {
        let voice = speech();
        let gain = 0.1 / rms(&voice);
        let voice: Vec<f32> = voice.iter().map(|s| s * gain).collect();
        let noise = hiss(voice.len(), 0.05);
        let mixed: Vec<f32> = voice.iter().zip(&noise).map(|(v, n)| v + n).collect();
        let out = clean(&mut Cleaner::new(RATE as f64).unwrap(), &mixed);
        // How much of `b` is the voice, at the delay where it fits best, from 0 to 1.
        let like = |b: &[f32]| {
            std::iter::once(0)
                .chain((RATE / 20..RATE / 16).step_by(4))
                .map(|d| {
                    let (v, b) = (&voice[..voice.len() - d], &b[d..]);
                    let both: f32 = v.iter().zip(b).map(|(x, y)| x * y).sum();
                    both / v.len() as f32 / rms(v) / rms(b)
                })
                .fold(0f32, f32::max)
        };
        let (before, after) = (like(&mixed), like(&out));
        assert!(before < 0.92 && after > 0.95, "{before} {after}");
        assert!((0.07..0.11).contains(&rms(&out)), "{}", rms(&out));
    }

    #[test]
    fn noise_alone_goes_at_every_rate_we_may_meet() {
        for rate in [16_000, 24_000, 44_100, 48_000, 96_000] {
            let Some(mut c) = Cleaner::new(f64::from(rate)) else {
                panic!("not at {rate}");
            };
            let out = clean(&mut c, &hiss(rate as usize * 3, 0.05));
            let end = rms(&out[rate as usize * 2..]);
            assert!(end < 0.01, "{rate}: {end}");
        }
    }

    #[test]
    fn broken_numbers_do_not_stay_and_nothing_is_allocated() {
        let mut c = Cleaner::new(RATE as f64).unwrap();
        let mut bad = vec![[f32::NAN, f32::INFINITY]; 512];
        c.run(&mut bad);
        let mut sound: Vec<[f32; 2]> = hiss(RATE, 0.05).iter().map(|s| [*s; 2]).collect();
        let before = crate::rt::allocs();
        crate::rt::guard(|| sound.chunks_mut(512).for_each(|b| c.run(b)));
        assert_eq!(crate::rt::allocs(), before);
        assert!(bad.iter().chain(&sound).flatten().all(|s| s.is_finite()));
    }
}
