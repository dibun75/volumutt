//! Records an app to a WAV file. The audio thread drops samples into a ring, and a thread of our own writes them to disk.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::thread::JoinHandle;
use std::time::Duration;

/// Stereo frames: more than two seconds at 96 kHz. The writer empties it ten times a second.
const RING: usize = 1 << 18;
/// WAV files end at 4 GB. Start another before that: 2.7 hours at 48 kHz.
const MOST_BYTES: u64 = 3_700_000_000;
const FRAME: u64 = 8;
const HEADER: u64 = 44;

/// The part shared with the audio thread. One writer puts frames in, one reader takes them out.
pub struct Tape {
    on: AtomicBool,
    ring: Box<[AtomicU64]>,
    put: AtomicUsize,
    taken: AtomicUsize,
    /// Of the frames in the ring now.
    rate: AtomicU32,
    lost: AtomicU64,
}

impl Default for Tape {
    fn default() -> Self {
        Self {
            on: AtomicBool::new(false),
            ring: (0..RING).map(|_| AtomicU64::new(0)).collect(),
            put: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
            rate: AtomicU32::new(0),
            lost: AtomicU64::new(0),
        }
    }
}

impl Tape {
    /// Called on the audio thread. Never waits: what doesn't fit is lost and counted.
    pub fn put(&self, input: &[f32], ch: usize, rate: u32) {
        if !self.on.load(Acquire) {
            return;
        }
        let ch = ch.max(1);
        let put = self.put.load(Relaxed);
        let used = put.wrapping_sub(self.taken.load(Acquire));
        let mut room = RING - used;
        if self.rate.load(Relaxed) != rate {
            // The old frames have to be on disk first, because they need another file.
            if used == 0 {
                self.rate.store(rate, Relaxed);
            } else {
                room = 0;
            }
        }
        let frames = input.len() / ch;
        let fits = frames.min(room);
        for (i, f) in input.chunks_exact(ch).take(fits).enumerate() {
            let (l, r) = (f[0], if ch > 1 { f[1] } else { f[0] });
            let both = u64::from(l.to_bits()) | u64::from(r.to_bits()) << 32;
            self.ring[put.wrapping_add(i) % RING].store(both, Relaxed);
        }
        self.put.store(put.wrapping_add(fits), Release);
        self.lost.fetch_add((frames - fits) as u64, Relaxed);
    }

    /// Whether [`put`](Self::put) takes sound.
    pub fn switch(&self, on: bool) {
        self.on.store(on, Release);
    }

    /// Moves everything that is waiting to `into`, and returns its sample rate.
    pub fn take(&self, into: &mut Vec<u8>) -> u32 {
        into.clear();
        let put = self.put.load(Acquire);
        let mut at = self.taken.load(Relaxed);
        let rate = self.rate.load(Relaxed);
        while at != put {
            into.extend(self.ring[at % RING].load(Relaxed).to_le_bytes());
            at = at.wrapping_add(1);
        }
        self.taken.store(at, Release);
        rate
    }
}

/// A stereo WAV file with 32-bit float samples. Its header is right after every [`sync`](Self::sync), so a crash costs at
/// most the last second.
struct Wav {
    file: BufWriter<File>,
    rate: u32,
    bytes: u64,
}

impl Wav {
    /// Never replaces a file.
    fn new(path: &Path, rate: u32) -> io::Result<Self> {
        let file = BufWriter::new(File::create_new(path)?);
        let mut w = Self {
            file,
            rate,
            bytes: 0,
        };
        w.header()?;
        Ok(w)
    }

    fn header(&mut self) -> io::Result<()> {
        let data = self.bytes as u32;
        let f = &mut self.file;
        f.write_all(b"RIFF")?;
        f.write_all(&(data + HEADER as u32 - 8).to_le_bytes())?;
        f.write_all(b"WAVEfmt ")?;
        f.write_all(&16u32.to_le_bytes())?;
        f.write_all(&3u16.to_le_bytes())?; // float
        f.write_all(&2u16.to_le_bytes())?;
        f.write_all(&self.rate.to_le_bytes())?;
        f.write_all(&(self.rate * FRAME as u32).to_le_bytes())?;
        f.write_all(&(FRAME as u16).to_le_bytes())?;
        f.write_all(&32u16.to_le_bytes())?;
        f.write_all(b"data")?;
        f.write_all(&data.to_le_bytes())
    }

    fn add(&mut self, b: &[u8]) -> io::Result<()> {
        self.file.write_all(b)?;
        self.bytes += b.len() as u64;
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.header()?;
        self.file.seek(SeekFrom::Start(HEADER + self.bytes))?;
        self.file.flush()
    }
}

/// `Music.wav`, then `Music 2.wav`, and so on.
fn part(path: &Path, n: u32) -> PathBuf {
    if n == 1 {
        return path.to_path_buf();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{stem} {n}.wav"))
}

/// A recording in progress. Dropping it finishes the file.
pub struct Recording {
    tape: Arc<Tape>,
    stop: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    failed: Arc<std::sync::Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
    pub path: PathBuf,
}

impl Recording {
    /// Creates the file at once, so a folder we may not write to is noticed here.
    pub fn start(tape: Arc<Tape>, path: PathBuf) -> io::Result<Self> {
        // Only to see that it works. The real one is made when the first sound tells us the sample rate.
        drop(File::create_new(&path)?);
        std::fs::remove_file(&path)?;
        let mut old = Vec::new();
        tape.take(&mut old);
        tape.lost.store(0, Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(AtomicU64::new(0));
        let failed = Arc::default();
        let mut r = Self {
            tape: tape.clone(),
            stop: stop.clone(),
            frames: frames.clone(),
            failed: Arc::clone(&failed),
            thread: None,
            path: path.clone(),
        };
        tape.on.store(true, Release);
        r.thread = Some(std::thread::spawn(move || {
            if let Err(e) = write(&tape, &path, &stop, &frames) {
                tape.on.store(false, Release);
                *failed.lock().unwrap() = Some(format!("The recording stopped: {e}"));
            }
        }));
        Ok(r)
    }

    /// Frames on disk, frames lost, and what went wrong.
    pub fn state(&self) -> (u64, u64, Option<String>) {
        (
            self.frames.load(Relaxed),
            self.tape.lost.load(Relaxed),
            self.failed.lock().unwrap().clone(),
        )
    }

    pub fn rate(&self) -> u32 {
        self.tape.rate.load(Relaxed)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.tape.on.store(false, Release);
        self.stop.store(true, Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn write(tape: &Tape, path: &Path, stop: &AtomicBool, frames: &AtomicU64) -> io::Result<()> {
    let mut wav: Option<Wav> = None;
    let mut parts = 0;
    let mut bytes = Vec::with_capacity(RING * FRAME as usize);
    let mut rounds = 0;
    loop {
        // Look at `stop` first, so the last frames before it are still taken.
        let last = stop.load(Acquire);
        let rate = tape.take(&mut bytes);
        if !bytes.is_empty() {
            let fits = |w: &Wav| w.rate == rate && w.bytes + (bytes.len() as u64) < MOST_BYTES;
            if !wav.as_ref().is_some_and(fits) {
                if let Some(mut w) = wav.take() {
                    w.sync()?;
                }
                parts += 1;
                // Another sample rate, or the file is full.
                wav = Some(Wav::new(&part(path, parts), rate)?);
            }
            if let Some(w) = &mut wav {
                w.add(&bytes)?;
            }
            frames.fetch_add(bytes.len() as u64 / FRAME, Relaxed);
        }
        rounds += 1;
        if (last || rounds % 10 == 0)
            && let Some(w) = &mut wav
        {
            w.sync()?;
        }
        if last {
            return Ok(());
        }
        std::thread::park_timeout(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("volumutt-tape-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    #[test]
    fn records_every_frame_and_starts_a_new_file_for_a_new_rate() {
        let d = folder("rates");
        let tape = Arc::new(Tape::default());
        // Nothing is kept while nobody records.
        tape.put(&[0.9; 64], 2, 48_000);
        let r = Recording::start(tape.clone(), d.join("Music.wav")).unwrap();
        let mut n = 0f32;
        let mut feed = |rate, blocks: usize| {
            for _ in 0..blocks {
                let block: Vec<f32> = (0..512)
                    .flat_map(|_| {
                        n += 1.0;
                        [n, -n]
                    })
                    .collect();
                tape.put(&block, 2, rate);
            }
        };
        feed(48_000, 100);
        while r.state().0 < 51_200 {
            std::thread::sleep(Duration::from_millis(5));
        }
        feed(24_000, 10);
        assert_eq!((r.state().1, r.state().2.clone()), (0, None));
        drop(r);
        // After the end nothing more is written.
        tape.put(&[0.9; 64], 2, 24_000);
        let a = std::fs::read(d.join("Music.wav")).unwrap();
        let b = std::fs::read(d.join("Music 2.wav")).unwrap();
        std::fs::remove_dir_all(d).unwrap();
        assert_eq!((a.len(), b.len()), (44 + 51_200 * 8, 44 + 5120 * 8));
        assert_eq!((u32_at(&a, 24), u32_at(&b, 24)), (48_000, 24_000));
        assert_eq!(
            (u32_at(&a, 40), u32_at(&a, 4)),
            (51_200 * 8, 51_200 * 8 + 36)
        );
        for (i, f) in a[44..].chunks(8).chain(b[44..].chunks(8)).enumerate() {
            let want = (i + 1) as f32;
            assert_eq!(f[..4], want.to_le_bytes());
            assert_eq!(f[4..], (-want).to_le_bytes());
        }
    }

    #[test]
    fn a_full_ring_loses_frames_but_never_waits_or_allocates() {
        let tape = Tape::default();
        tape.on.store(true, Relaxed);
        let block = [0.5; 1024];
        let before = crate::rt::allocs();
        crate::rt::guard(|| (0..600).for_each(|_| tape.put(&block, 2, 48_000)));
        assert_eq!(crate::rt::allocs(), before);
        assert_eq!(tape.lost.load(Relaxed), 600 * 512 - RING as u64);
        let mut v = Vec::new();
        assert_eq!(tape.take(&mut v), 48_000);
        assert_eq!(v.len(), RING * 8);
    }

    #[test]
    fn never_replaces_a_file() {
        let d = folder("keep");
        let p = d.join("Old.wav");
        std::fs::write(&p, "precious").unwrap();
        assert!(Recording::start(Arc::default(), p.clone()).is_err());
        assert_eq!(std::fs::read_to_string(p).unwrap(), "precious");
        std::fs::remove_dir_all(d).unwrap();
    }
}
