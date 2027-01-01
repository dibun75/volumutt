//! Sends apps to an AirPlay speaker through a small helper program, `app/airplay/main.m`.
//!
//! macOS has no public way to do this for one app, so the helper uses a few calls that Apple doesn't document. It is a
//! program of its own: if those calls ever crash, Volumutt goes on and the apps play on a normal output again.
//!
//! Each route puts its finished sound in a ring. A thread here takes it out and writes it to the helper. The helper reports
//! the speaker twice a second. Silence from the helper counts as no speaker.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::hal::Device;
use crate::tape::Tape;

/// Stands for the speaker wherever an output has a uid.
pub const UID: &str = "airplay";
pub const NAME: &str = "AirPlay";
/// Seconds of sound that wait at the speaker. 0.25 was enough for short beeps, but a busy network needs more.
const AHEAD: f64 = 1.0;
/// The helper reports twice a second.
const STALE: Duration = Duration::from_secs(3);
const PACE: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Status {
    pub speaker: Option<String>,
    /// The speaker takes sound.
    pub ok: bool,
    /// The window with the speaker menu is open.
    pub window: bool,
    pub problem: Option<String>,
    /// For each lane, how many seconds of sound are waiting.
    pub waiting: Vec<(u32, f64)>,
    /// Times that the sound ran out.
    pub gaps: u64,
}

struct Shared {
    lanes: Mutex<Vec<(u32, Arc<Tape>)>>,
    status: Mutex<(Status, Instant)>,
    next: AtomicU32,
    show: AtomicBool,
    /// When the window was asked for. It takes a moment to open.
    asked: Mutex<Option<Instant>>,
    /// The speaker doesn't answer, though macOS still waits for it.
    lost: AtomicBool,
}

struct Running {
    child: Child,
    on: Arc<AtomicBool>,
}

pub struct AirPlay {
    helper: Option<PathBuf>,
    args: Vec<String>,
    shared: Arc<Shared>,
    running: Mutex<Option<Running>>,
}

/// Where one route puts its sound. Dropping it ends the delivery. What was sent plays on.
pub struct Lane {
    id: u32,
    pub tape: Arc<Tape>,
    shared: Arc<Shared>,
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.tape.switch(false);
        let mut lanes = self.shared.lanes.lock().unwrap();
        lanes.retain(|l| l.0 != self.id);
    }
}

impl AirPlay {
    /// Starts nothing yet. Without a helper, AirPlay is not offered.
    pub fn new(helper: Option<PathBuf>, args: &[&str]) -> Self {
        Self {
            helper: helper.filter(|p| p.is_file()),
            args: args.iter().map(|a| a.to_string()).collect(),
            shared: Arc::new(Shared {
                lanes: Mutex::default(),
                status: Mutex::new((Status::default(), Instant::now())),
                next: AtomicU32::new(1),
                show: AtomicBool::new(false),
                asked: Mutex::default(),
                lost: AtomicBool::new(false),
            }),
            running: Mutex::default(),
        }
    }

    /// The helper that comes inside the app.
    pub fn in_app() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let contents = exe.parent().and_then(Path::parent);
        let inner = "Helpers/Volumutt AirPlay.app/Contents/MacOS/volumutt-airplay";
        Self::new(contents.map(|c| c.join(inner)), &[])
    }

    pub fn is_offered(&self) -> bool {
        self.helper.is_some()
    }

    /// The helper plays sound too, and must never be taken for an app.
    pub fn pid(&self) -> Option<i32> {
        let r = self.running.lock().unwrap();
        r.as_ref().map(|r| r.child.id() as i32)
    }

    /// Opens the window with the speaker menu, and the helper if it isn't running.
    pub fn choose(&self) -> io::Result<()> {
        *self.shared.asked.lock().unwrap() = Some(Instant::now());
        self.open()?;
        self.shared.show.store(true, Release);
        Ok(())
    }

    pub fn open(&self) -> io::Result<()> {
        let mut running = self.running.lock().unwrap();
        if let Some(r) = running.as_mut()
            && r.child.try_wait()?.is_none()
        {
            return Ok(());
        }
        let Some(helper) = &self.helper else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let mut child = Command::new(helper)
            .arg("--ahead")
            .arg(AHEAD.to_string())
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let on = Arc::new(AtomicBool::new(true));
        *self.shared.status.lock().unwrap() = (Status::default(), Instant::now());
        let (input, output) = (child.stdin.take(), child.stdout.take());
        if let (Some(input), Some(output)) = (input, output) {
            // SAFETY: a plain flag on a descriptor we own. Without it, a helper that quits would take Volumutt with it.
            unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETNOSIGPIPE, 1) };
            let (shared, alive) = (self.shared.clone(), on.clone());
            std::thread::spawn(move || {
                // An error means the helper is gone. Its reports stop too, and that ends the routes.
                let _ = send(&shared, &alive, input);
            });
            let (shared, alive) = (self.shared.clone(), on.clone());
            std::thread::spawn(move || watch(&shared, &alive));
            let (shared, alive) = (self.shared.clone(), on.clone());
            std::thread::spawn(move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    if let Ok(s) = serde_json::from_str(&line)
                        && alive.load(Acquire)
                    {
                        *shared.status.lock().unwrap() = (s, Instant::now());
                    }
                }
                // It ended by itself. If we ended it, another one may be reporting already.
                if alive.swap(false, AcqRel) {
                    shared.status.lock().unwrap().0 = Status::default();
                }
            });
        }
        *running = Some(Running { child, on });
        Ok(())
    }

    pub fn status(&self) -> Status {
        let (mut s, at) = self.shared.status.lock().unwrap().clone();
        if at.elapsed() >= STALE {
            s = Status::default();
        }
        let asked = *self.shared.asked.lock().unwrap();
        s.ok &= !self.shared.lost.load(Acquire);
        s.window |= asked.is_some_and(|t| t.elapsed() < STALE);
        s
    }

    /// The name of the speaker, while it takes sound.
    pub fn speaker(&self) -> Option<String> {
        let s = self.status();
        s.speaker.filter(|_| s.ok)
    }

    /// Call now and then. Ends the helper when nobody needs it or when it hangs.
    pub fn tend(&self, needed: bool) {
        let fresh = self.shared.status.lock().unwrap().1.elapsed() < STALE;
        if !fresh || !(needed || self.status().window) {
            self.close();
        }
    }

    fn close(&self) {
        let Some(mut r) = self.running.lock().unwrap().take() else {
            return;
        };
        // The sending thread lets go of the pipe, and the helper quits when its input ends.
        r.on.store(false, Release);
        for _ in 0..25 {
            if !matches!(r.child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = r.child.kill();
        let _ = r.child.wait();
        self.shared.status.lock().unwrap().0 = Status::default();
        self.shared.lost.store(false, Release);
    }

    /// The speaker as an output among `devices`, and the output that gives the beat for it.
    pub fn device(&self, devices: &[Device]) -> Option<Device> {
        self.speaker()?;
        let beat = beat(devices)?;
        Some(Device {
            uid: UID.into(),
            // Always the same, so another speaker doesn't look like another output.
            name: NAME.into(),
            transport: UID.into(),
            ..beat.clone()
        })
    }

    pub fn lane(&self) -> Lane {
        let id = self.shared.next.fetch_add(1, Relaxed);
        let tape = Arc::new(Tape::default());
        tape.switch(true);
        let mut lanes = self.shared.lanes.lock().unwrap();
        lanes.push((id, tape.clone()));
        Lane {
            id,
            tape,
            shared: self.shared.clone(),
        }
    }
}

impl Drop for AirPlay {
    fn drop(&mut self) {
        self.close();
    }
}

/// A tap needs a real output to run with. It gets silence. Never Bluetooth: held open, it can't recover from a stall. Never
/// the Mac's own AirPlay output either, because it goes away with its speaker.
pub fn beat(devices: &[Device]) -> Option<&Device> {
    let calm = |d: &&Device| !matches!(d.transport.as_str(), "blue" | "blea" | "airp" | UID);
    let mut all = devices.iter().filter(calm);
    let first = all.clone().next();
    all.find(|d| d.transport == "bltn").or(first)
}

/// The speaker answers macOS every 2 seconds.
const LOOK: Duration = Duration::from_secs(1);
const NO_ANSWER: Duration = Duration::from_secs(6);

/// Looks whether the speaker still answers. When it drops off the network, macOS waits two minutes before it says so. Until
/// then the app would be silent. This only reads this Mac's own list of connections, and sends nothing.
fn watch(shared: &Shared, on: &AtomicBool) {
    let mut answers = Answers::default();
    while on.load(Acquire) {
        std::thread::sleep(LOOK);
        let lost = shared.lost.load(Acquire);
        let gone = shared.status.lock().unwrap().0.speaker.is_none();
        if gone || !lost && shared.lanes.lock().unwrap().is_empty() {
            answers = Answers::default();
            if on.load(Acquire) {
                shared.lost.store(false, Release);
            }
            continue;
        }
        let list = Command::new("/usr/sbin/netstat")
            .args(["-anvW", "-p", "tcp"])
            .output();
        // Without the list, macOS still tells us after two minutes.
        let list = list.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        let now = answers.look(&list.unwrap_or_default(), Instant::now());
        if now != lost && on.load(Acquire) {
            shared.lost.store(now, Release);
        }
    }
}

/// What came back from one speaker.
struct Answer {
    bytes: u64,
    last: Instant,
    /// Looks in a row that found something new.
    fresh: u32,
}

#[derive(Default)]
struct Answers {
    from: HashMap<String, Answer>,
    lost: bool,
}

impl Answers {
    /// `list` comes from netstat. Returns whether the speaker is lost.
    fn look(&mut self, list: &str, now: Instant) -> bool {
        let mut bytes: HashMap<&str, u64> = HashMap::new();
        let mut waiting = HashSet::new();
        for line in list.lines().filter(|l| l.contains(" AirPlayXPCHelper:")) {
            // Protocol, receive queue, send queue, our address, theirs, state, bytes received.
            let f: Vec<&str> = line.split_whitespace().collect();
            let [_, _, queue, _, there, "ESTABLISHED", got, ..] = f[..] else {
                continue;
            };
            let (Some((who, _)), Ok(got)) = (there.rsplit_once('.'), got.parse::<u64>()) else {
                continue;
            };
            *bytes.entry(who).or_default() += got;
            if queue != "0" {
                waiting.insert(who);
            }
        }
        self.from.retain(|who, _| bytes.contains_key(who.as_str()));
        for (who, b) in &bytes {
            let a = self.from.entry(who.to_string()).or_insert(Answer {
                bytes: *b,
                last: now,
                fresh: 0,
            });
            if a.bytes != *b {
                (a.bytes, a.last) = (*b, now);
                a.fresh += 1;
            } else if now - a.last >= NO_ANSWER {
                a.fresh = 0;
            }
        }
        let silent = |a: &Answer| now - a.last >= NO_ANSWER;
        self.lost = if self.lost {
            // Back after a few answers. No connection at all is no answer: macOS may close it while nothing plays.
            !self.from.values().any(|a| a.fresh >= 3)
        } else {
            // With several speakers on this Mac we can't tell which is ours. Then one that answers is enough.
            !self.from.is_empty()
                && self.from.values().all(silent)
                && self.from.keys().any(|who| waiting.contains(who.as_str()))
        };
        self.lost
    }
}

const SOUND: u32 = 1;
const SHOW: u32 = 2;

/// What, lane, sample rate, frames.
fn header(words: [u32; 4]) -> [u8; 16] {
    let mut h = [0; 16];
    for (to, w) in h.as_chunks_mut().0.iter_mut().zip(words) {
        *to = w.to_le_bytes();
    }
    h
}

fn send(shared: &Shared, on: &AtomicBool, mut to: ChildStdin) -> io::Result<()> {
    let mut fits: HashMap<u32, Stretch> = HashMap::new();
    let (mut bytes, mut out) = (Vec::new(), Vec::new());
    while on.load(Acquire) {
        if shared.show.swap(false, AcqRel) {
            to.write_all(&header([SHOW, 0, 0, 0]))?;
        }
        let lanes = shared.lanes.lock().unwrap().clone();
        let waiting = shared.status.lock().unwrap().0.waiting.clone();
        fits.retain(|id, _| lanes.iter().any(|l| l.0 == *id));
        for (id, tape) in &lanes {
            let rate = tape.take(&mut bytes);
            if bytes.is_empty() {
                continue;
            }
            let s = fits.entry(*id).or_default();
            if let Some((_, w)) = waiting.iter().find(|w| w.0 == *id) {
                s.step = step(*w);
            }
            out.clear();
            s.run(&bytes, &mut out);
            to.write_all(&header([SOUND, *id, rate, (out.len() / 8) as u32]))?;
            to.write_all(&out)?;
        }
        to.flush()?;
        std::thread::sleep(PACE);
    }
    Ok(())
}

/// The clocks of the Mac and the speaker differ a little, so the sound waiting there would slowly grow or run out. Play up
/// to 0.05% faster or slower to stay near [`AHEAD`]. That is less than a hundredth of a semitone.
fn step(waiting: f64) -> f64 {
    1.0 + ((waiting - AHEAD) * 0.001).clamp(-0.0005, 0.0005)
}

const TAPS: usize = 32;
const PHASES: usize = 512;

/// A windowed sinc for each position between two samples.
static KERNEL: LazyLock<Vec<[f32; TAPS]>> = LazyLock::new(|| {
    use std::f64::consts::PI;
    (0..=PHASES)
        .map(|p| {
            let half = TAPS as f64 / 2.0;
            let row: [f64; TAPS] = std::array::from_fn(|k| {
                let x = k as f64 - (half - 1.0) - p as f64 / PHASES as f64;
                let sinc = if x == 0.0 {
                    1.0
                } else {
                    (PI * x).sin() / (PI * x)
                };
                let w = PI * x / half;
                sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
            });
            let sum: f64 = row.iter().sum();
            row.map(|v| (v / sum) as f32)
        })
        .collect()
});

/// Changes the speed of stereo sound by a tiny amount.
struct Stretch {
    kept: Vec<[f32; 2]>,
    at: f64,
    /// Input frames for each output frame.
    step: f64,
}

impl Default for Stretch {
    fn default() -> Self {
        Self {
            kept: Vec::new(),
            at: 0.0,
            step: 1.0,
        }
    }
}

impl Stretch {
    /// Both sides are stereo frames of 32-bit floats.
    fn run(&mut self, input: &[u8], out: &mut Vec<u8>) {
        let (sides, _) = input.as_chunks();
        let (frames, _) = sides.as_chunks::<2>();
        self.kept
            .extend(frames.iter().map(|f| f.map(f32::from_le_bytes)));
        while self.at as usize + TAPS <= self.kept.len() {
            let i = self.at as usize;
            let p = (self.at - i as f64) * PHASES as f64;
            let (lo, part) = (p as usize, p.fract() as f32);
            let (a, b) = (&KERNEL[lo], &KERNEL[lo + 1]);
            let mut sum = [0f32; 2];
            for (k, s) in self.kept[i..i + TAPS].iter().enumerate() {
                let w = a[k] + (b[k] - a[k]) * part;
                sum[0] += s[0] * w;
                sum[1] += s[1] * w;
            }
            for s in sum {
                out.extend(s.clamp(-1.0, 1.0).to_le_bytes());
            }
            self.at += self.step;
        }
        let used = (self.at as usize).min(self.kept.len());
        self.kept.drain(..used);
        self.at -= used as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tone(from: usize, n: usize) -> Vec<u8> {
        (from..from + n)
            .flat_map(|i| {
                let s = (i as f64 * 0.13).sin() as f32 * 0.5;
                [s.to_le_bytes(), (-s).to_le_bytes()].concat()
            })
            .collect()
    }

    fn left(b: &[u8]) -> Vec<f64> {
        let (sides, _) = b.as_chunks();
        let all = sides.iter().map(|b| f64::from(f32::from_le_bytes(*b)));
        all.step_by(2).collect()
    }

    #[test]
    fn without_drift_the_sound_is_unchanged() {
        let (mut s, mut out) = (Stretch::default(), Vec::new());
        // In uneven pieces, as the ring gives them.
        s.run(&tone(0, 700), &mut out);
        s.run(&tone(700, 13), &mut out);
        s.run(&tone(713, 3000), &mut out);
        let skip = (TAPS / 2 - 1) * 8;
        assert_eq!(out[..], tone(0, 3713)[skip..skip + out.len()]);
        assert!(out.len() / 8 > 3600);
    }

    #[test]
    fn a_small_stretch_keeps_the_tone_clean() {
        for step in [0.9995, 1.0005] {
            let mut s = Stretch {
                step,
                ..Stretch::default()
            };
            let mut out = Vec::new();
            (0..100).for_each(|i| s.run(&tone(i * 480, 480), &mut out));
            let out = left(&out);
            let expected = (48_000.0 - TAPS as f64) / step;
            assert!((out.len() as f64 - expected).abs() < 3.0);
            let first = (TAPS / 2 - 1) as f64;
            let worst = out.iter().enumerate().fold(0f64, |m, (i, v)| {
                let want = ((first + i as f64 * step) * 0.13).sin() * 0.5;
                m.max((v - want).abs())
            });
            assert!(worst < 1e-4, "off by {worst}");
        }
    }

    #[test]
    fn the_speed_follows_what_is_waiting_within_limits() {
        assert_eq!(step(AHEAD), 1.0);
        assert!(step(AHEAD + 0.1) > 1.0 && step(AHEAD - 0.1) < 1.0);
        assert_eq!(step(60.0), 1.0005);
        assert_eq!(step(0.0), 0.9995);
    }

    fn output(uid: &str, transport: &str) -> Device {
        Device {
            id: 1,
            uid: uid.into(),
            name: uid.into(),
            rate: 48_000.0,
            out_channels: 2,
            transport: transport.into(),
        }
    }

    #[test]
    fn bluetooth_never_gives_the_beat() {
        let all = [
            output("airpods", "blue"),
            output("monitor", "hdmi"),
            output("speakers", "bltn"),
        ];
        assert_eq!(beat(&all).unwrap().uid, "speakers");
        assert_eq!(beat(&all[..2]).unwrap().uid, "monitor");
        assert_eq!(beat(&all[..1]), None);
    }

    fn wait(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(8), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A stand-in for the helper that writes down what it gets.
    fn stand_in(name: &str, script: &str) -> (PathBuf, AirPlay) {
        let dir = std::env::temp_dir().join(format!("volumutt-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, got) = (dir.join("helper.sh"), dir.join("got"));
        std::fs::write(&exe, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&exe, PermissionsExt::from_mode(0o755)).unwrap();
        let a = AirPlay::new(Some(exe), &[got.to_str().unwrap()]);
        (got, a)
    }

    const REPORT: &str = r#"echo '{"speaker":"Kitchen","ok":true}'"#;

    #[test]
    fn sound_arrives_whole_and_the_helper_ends_when_nobody_needs_it() {
        let script = format!("(while sleep 0.2; do {REPORT}; done) & cat > \"$3\"; kill $!");
        let (got, a) = stand_in("whole", &script);
        assert_eq!(a.speaker(), None);
        a.open().unwrap();
        wait("no speaker", || a.speaker().as_deref() == Some("Kitchen"));
        let lane = a.lane();
        let sound: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.01).sin() * 0.1).collect();
        for part in sound.chunks(960) {
            lane.tape.put(part, 2, 48_000);
            std::thread::sleep(Duration::from_millis(5));
        }
        let whole = 4800 - TAPS + 1;
        let read = || std::fs::read(&got).unwrap_or_default();
        let parse = |b: &[u8]| {
            let (mut at, mut frames) = (0, Vec::new());
            while at + 16 <= b.len() {
                let w = |i: usize| u32::from_le_bytes(b[at + i..at + i + 4].try_into().unwrap());
                assert_eq!((w(0), w(4), w(8)), (SOUND, lane.id, 48_000));
                let end = (at + 16 + w(12) as usize * 8).min(b.len());
                frames.extend_from_slice(&b[at + 16..end]);
                at = end;
            }
            frames
        };
        wait("sound is missing", || parse(&read()).len() == whole * 8);
        let want: Vec<u8> = sound.iter().flat_map(|s| s.to_le_bytes()).collect();
        let skip = (TAPS / 2 - 1) * 8;
        assert_eq!(parse(&read())[..], want[skip..skip + whole * 8]);
        a.tend(true);
        assert!(a.speaker().is_some());
        a.tend(false);
        assert!(a.speaker().is_none() && a.running.lock().unwrap().is_none());
    }

    #[test]
    fn a_helper_that_dies_or_hangs_means_no_speaker() {
        let (_, a) = stand_in("dies", &format!("{REPORT}; sleep 0.5"));
        a.open().unwrap();
        wait("no speaker", || a.speaker().is_some());
        // Writing to it after its end must not end us.
        let lane = a.lane();
        wait("still a speaker", || {
            lane.tape.put(&[0.1; 960], 2, 48_000);
            a.speaker().is_none()
        });
        let (_, a) = stand_in("hangs", &format!("{REPORT}; exec sleep 60"));
        a.open().unwrap();
        wait("no speaker", || a.speaker().is_some());
        let lane = a.lane();
        wait("still a speaker", || {
            lane.tape.put(&[0.1; 9600], 2, 48_000);
            a.speaker().is_none()
        });
        let t = Instant::now();
        a.tend(true);
        assert!(a.running.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(2));
    }

    fn connection(who: &str, queue: u32, got: u32) -> String {
        format!(
            "tcp4  0  {queue}  192.168.1.5.57164  {who}.7000  ESTABLISHED  {got}  332  131456  66608 AirPlayXPCHelper:812 00102\n"
        )
    }

    /// Looks once a second and returns the seconds at which the answer changed.
    fn changes(seconds: u32, list: impl Fn(u32) -> String) -> Vec<(u32, bool)> {
        let (mut a, start) = (Answers::default(), Instant::now());
        let mut all = vec![(0, false)];
        for s in 0..seconds {
            let now = a.look(&list(s), start + Duration::from_secs(s.into()));
            if now != all[all.len() - 1].1 {
                all.push((s, now));
            }
        }
        all.split_off(1)
    }

    #[test]
    fn a_speaker_that_stops_answering_is_noticed_and_taken_back() {
        // Answers every 2 seconds, except between 20 and 60.
        let got = |s: u32| if s < 60 { s.min(20) / 2 } else { s / 2 };
        let list = |s: u32| {
            let stuck = (20..60).contains(&s);
            connection("192.168.1.146", u32::from(stuck) * 9000, got(s))
                + "tcp4 0 0 *.7000 *.* LISTEN 0 0 131072 131072 AirPlay Receiver:1402 00100\n"
        };
        assert_eq!(changes(100, list), [(26, true), (64, false)]);
        // No connection is left. The helper still names the speaker, so the app must not go back there.
        let list = |s: u32| if s < 50 { list(s) } else { String::new() };
        assert_eq!(changes(70, list), [(26, true)]);
    }

    #[test]
    fn short_breaks_silence_and_other_speakers_are_no_loss() {
        // Nothing new for 5 seconds at a time.
        let slow = |s: u32| connection("192.168.1.146", 9000, s / 5);
        assert_eq!(changes(60, slow), []);
        // No answers, but nothing is waiting to be sent either.
        assert_eq!(changes(60, |_| connection("192.168.1.146", 0, 7)), []);
        let two = |s: u32| connection("192.168.1.146", 9000, 7) + &connection("fe80::1%en1", 0, s);
        assert_eq!(changes(60, two), []);
        assert_eq!(changes(60, |_| "not what we expect".into()), []);
    }

    #[test]
    fn without_a_helper_there_is_no_airplay() {
        let a = AirPlay::new(Some("/nowhere/helper".into()), &[]);
        assert!(!a.is_offered() && a.choose().is_err() && a.speaker().is_none());
        assert_eq!(a.device(&[output("speakers", "bltn")]), None);
    }
}
