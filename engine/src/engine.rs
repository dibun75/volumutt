//! Keeps each routed app connected to its output while apps, devices and sleep come and go. Runs outside the audio path.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use objc2_core_audio::*;

use crate::airplay::{self, AirPlay, Lane};
use crate::apps;
use crate::clean::Cleaner;
use crate::dsp::{self, Chain, OutBuf, Sound};
use crate::eq;
use crate::hal::{self, Aggregate, Device, Id, IoProc, IoStats, Listener, Process, Tap};
use crate::rt::Snapshot;
use crate::tape::Tape;
use crate::tone::Checker;

const TICK: Duration = Duration::from_millis(250);
/// Keep running this long after an app stops, so short pauses don't cost a restart.
const LINGER: Duration = Duration::from_secs(2);

/// How long to keep `output` open after the app stops. Bluetooth starts its music stream only when the device goes from
/// unused to used. If we held it open through a pause, a stalled stream could not recover when the app plays again.
fn linger(output: &Device) -> Duration {
    match output.transport.as_str() {
        "blue" | "blea" => Duration::ZERO,
        _ => LINGER,
    }
}
/// No callbacks for this long means the route is stuck.
const STUCK: Duration = Duration::from_secs(1);

const RESTART: &str = "audio stopped, restarting";

#[derive(Debug, Clone, PartialEq)]
pub enum App {
    Pid(i32),
    /// The app with this bundle id and its helpers, such as `com.google.Chrome.helper`.
    Bundle(String),
    /// Every process that belongs to the app with this [`apps::Owner`] id.
    Owner(String),
}

impl App {
    pub fn matches(&self, p: &Process) -> bool {
        match self {
            App::Pid(pid) => p.pid == *pid,
            App::Bundle(b) => p
                .bundle
                .strip_prefix(b.as_str())
                .is_some_and(|r| r.is_empty() || r.starts_with('.')),
            // Never ourselves: our own output would come round again.
            App::Owner(id) => {
                p.pid != std::process::id() as i32
                    && apps::owner(p.pid).is_some_and(|o| o.id == *id)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RouteSpec {
    pub app: App,
    /// Output device UID. `None` follows the Mac's default. A missing device also falls back to the default.
    pub output: Option<String>,
    /// Where to go while `output` is missing, best first. The default comes last.
    pub fallback: Vec<String>,
    /// Set for an extra route: the output and fallback of the app's main route. An extra route never moves to another
    /// output, and rests while the main one plays on its output. Otherwise the app would play there twice, and louder.
    pub beside: Option<(Option<String>, Vec<String>)>,
    pub volume: f32,
    /// Bundle ids to keep silent until this route plays them, so a newly opened app can't start at full volume.
    pub hush: Vec<String>,
    /// `false` only measures the app's level and leaves its sound alone.
    pub control: bool,
    /// Takes background noise away from voices.
    pub clean: bool,
    /// For tests: the (frequency, amplitude) this app is known to play, checked just before output.
    pub check: Option<(f64, f64)>,
}

/// Numbers a route shares with the audio thread and with observers. Survives rebuilds.
#[derive(Default)]
pub struct RouteShared {
    volume: AtomicU32,
    balance: AtomicU32,
    boost: AtomicBool,
    even: AtomicBool,
    pub eq: eq::Shared,
    /// Made when the user first records this app. The audio thread only looks whether it is there.
    pub tape: OnceLock<Arc<Tape>>,
    /// Loudest input sample since the last [`take_peak`](Self::take_peak).
    peak: AtomicU32,
    /// Frames of input that held any sound since the last start.
    pub heard: AtomicU64,
    pub clicks: AtomicU64,
    pub dropouts: AtomicU64,
    /// (host seconds, source sample) of the checked tone.
    pub position: Snapshot,
    pub rebuilds: AtomicU64,
    pub io: Mutex<Option<(Arc<IoStats>, Device)>>,
}

impl RouteShared {
    pub fn set_volume(&self, v: f32) {
        self.volume
            .store(dsp::clamp_to(v, dsp::MAX_BOOST).to_bits(), Relaxed);
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Relaxed))
    }
    pub fn set_balance(&self, b: f32) {
        self.balance.store(b.to_bits(), Relaxed);
    }
    /// Without this, a volume above 1 counts as 1.
    pub fn set_boost(&self, on: bool) {
        self.boost.store(on, Relaxed);
    }
    pub fn set_even(&self, on: bool) {
        self.even.store(on, Relaxed);
    }
    pub fn sound(&self) -> Sound {
        Sound {
            volume: self.volume(),
            balance: f32::from_bits(self.balance.load(Relaxed)),
            boost: self.boost.load(Relaxed),
            even: self.even.load(Relaxed),
        }
    }
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Relaxed))
    }
}

/// Whether macOS lets us hear other apps. Without the permission a tap gives silence, and muting an app through it would
/// silence that app. So until sound has been heard once, routes only listen and the app keeps playing by itself.
#[derive(Default)]
pub struct Hearing {
    /// Good enough to take over an app. May come from an earlier run.
    pub trusted: AtomicBool,
    /// Proven since we started.
    pub proven: AtomicBool,
    /// An app has been playing for a while and we heard nothing.
    pub doubt: AtomicBool,
}

#[derive(Debug, Clone, PartialEq)]
struct Wanted {
    processes: Vec<Id>,
    device: Device,
    /// Gets silence and gives the beat, when `device` is an AirPlay speaker.
    beat: Option<Device>,
}

struct Live {
    built_for: Wanted,
    /// The app is muted and we play it instead.
    control: bool,
    /// Background noise was to be taken away when this was built.
    clean: bool,
    io: IoProc,
    // Dropped after `io`, which uses it.
    agg: Aggregate,
    /// Dropped after `io`, which fills it.
    _lane: Option<Lane>,
    rate: f64,
    running: bool,
    last_count: u64,
    last_progress: Instant,
    _listeners: Vec<Listener>,
}

struct Route {
    id: usize,
    spec: RouteSpec,
    shared: Arc<RouteShared>,
    live: Option<Live>,
    /// The tap that keeps `spec.hush` silent, and what it was made for.
    hush: Option<(Vec<String>, Tap)>,
    /// macOS can't do it, or refused.
    no_hush: bool,
    last_playing: Option<Instant>,
    silent_since: Option<Instant>,
    asked_permission: bool,
    failures: u32,
    retry_at: Instant,
}

/// What every route shares.
#[derive(Clone, Copy)]
struct Around<'a> {
    tx: &'a Sender<Event>,
    hearing: &'a Hearing,
    air: &'a AirPlay,
}

enum Event {
    Changed,
    Set(usize, RouteSpec, Arc<RouteShared>),
    Remove(usize),
    Stop,
}

/// What the engine reports. The caller decides how to show it.
pub type Report = Box<dyn Fn(usize, &str) + Send>;

pub struct Engine {
    tx: Sender<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub routes: Vec<Arc<RouteShared>>,
}

impl Engine {
    /// For callers that have checked the permission themselves.
    pub fn start(specs: Vec<RouteSpec>, report: Report) -> Self {
        let hearing = Hearing::default();
        hearing.trusted.store(true, Relaxed);
        hearing.proven.store(true, Relaxed);
        let air = Arc::new(AirPlay::new(None, &[]));
        let mut e = Self::start_with(Arc::new(hearing), air, report);
        for (i, spec) in specs.into_iter().enumerate() {
            let shared = Arc::new(RouteShared::default());
            e.set(i, spec, &shared);
            e.routes.push(shared);
        }
        e
    }

    /// Starts without routes. Add them with [`set`](Self::set).
    pub fn start_with(hearing: Arc<Hearing>, air: Arc<AirPlay>, report: Report) -> Self {
        let (tx, rx) = channel();
        let wake = tx.clone();
        let thread = std::thread::spawn(move || supervise(&rx, &wake, &hearing, &air, &report));
        Self {
            tx,
            thread: Some(thread),
            routes: Vec::new(),
        }
    }

    /// Adds route `id`, or changes it. For the volume alone, [`RouteShared::set_volume`] is enough.
    pub fn set(&self, id: usize, spec: RouteSpec, shared: &Arc<RouteShared>) {
        shared.set_volume(spec.volume);
        let _ = self.tx.send(Event::Set(id, spec, shared.clone()));
    }

    /// Hands the app's sound back to macOS.
    pub fn remove(&self, id: usize) {
        let _ = self.tx.send(Event::Remove(id));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn waker(tx: &Sender<Event>) -> impl Fn() + Send + Sync + 'static {
    let tx = tx.clone();
    move || {
        let _ = tx.send(Event::Changed);
    }
}

/// Returns `false` when the engine has to stop.
fn handle(e: Event, routes: &mut Vec<Route>) -> bool {
    match e {
        Event::Stop => return false,
        Event::Changed => {}
        Event::Remove(id) => routes.retain(|r| r.id != id),
        Event::Set(id, spec, shared) => match routes.iter_mut().find(|r| r.id == id) {
            Some(r) => r.spec = spec,
            None => routes.push(Route {
                id,
                spec,
                shared,
                live: None,
                hush: None,
                no_hush: false,
                last_playing: None,
                silent_since: None,
                asked_permission: false,
                failures: 0,
                retry_at: Instant::now(),
            }),
        },
    }
    true
}

fn supervise(
    rx: &Receiver<Event>,
    tx: &Sender<Event>,
    hearing: &Hearing,
    air: &AirPlay,
    report: &Report,
) {
    let _system: Vec<_> = [
        kAudioHardwarePropertyDevices,
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioHardwarePropertyProcessObjectList,
        kAudioHardwarePropertyServiceRestarted,
    ]
    .into_iter()
    .filter_map(|p| Listener::system(p, waker(tx)).ok())
    .collect();
    let mut routes: Vec<Route> = Vec::new();
    let mut offset = sleep_offset();
    loop {
        // Just woke up: try again at once instead of sitting out a wait from before the sleep.
        let now = sleep_offset();
        if now - offset > 0.5 {
            for r in routes.iter_mut() {
                r.failures = 0;
                r.retry_at = Instant::now();
            }
        }
        offset = now;
        if !routes.is_empty() {
            let processes = hal::processes();
            apps::forget_all_but(&processes);
            let mut devices = hal::output_devices();
            // Gone from the list as soon as the speaker is, so its apps move on as they do when a headset leaves.
            devices.extend(air.device(&devices));
            let default = hal::default_output().ok();
            for r in routes.iter_mut() {
                let id = r.id;
                r.update(
                    &processes,
                    &devices,
                    default.as_ref(),
                    Around { tx, hearing, air },
                    &|m: &str| report(id, m),
                );
            }
        }
        match rx.recv_timeout(TICK) {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
            // Changes come in bursts. Take them all at once.
            Ok(e) => {
                if !std::iter::once(e)
                    .chain(rx.try_iter())
                    .all(|e| handle(e, &mut routes))
                {
                    return;
                }
            }
        }
    }
}

/// Wall clock minus host clock, in seconds. It grows by the time spent asleep, because the host clock stops then.
pub fn sleep_offset() -> f64 {
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    wall - hal::host_now()
}

/// How long to wait before trying again after `failures` attempts in a row that led to no sound: 0.5 s up to 8 s.
fn backoff(failures: u32) -> Duration {
    Duration::from_millis(250 << failures.min(5))
}

/// Where an app plays: the chosen output if it is there, then the first fallback that is. `None` means the default. An
/// app without a chosen output always follows the default, so macOS stays in charge of switching to AirPods.
pub fn choose<'a>(
    wanted: Option<&'a str>,
    fallback: &'a [String],
    there: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    let wanted = wanted?;
    std::iter::once(wanted)
        .chain(fallback.iter().map(String::as_str))
        .find(|u| there(u))
}

fn pick_output<'a>(
    wanted: Option<&str>,
    fallback: &[String],
    all: &'a [Device],
    default: Option<&'a Device>,
) -> Option<&'a Device> {
    choose(wanted, fallback, |u| all.iter().any(|d| d.uid == u))
        .and_then(|u| all.iter().find(|d| d.uid == u))
        .or(default)
}

impl RouteSpec {
    fn pick<'a>(&self, all: &'a [Device], default: Option<&'a Device>) -> Option<&'a Device> {
        let own = self.output.as_deref();
        let Some((main, fallback)) = &self.beside else {
            return pick_output(own, &self.fallback, all, default);
        };
        let taken = pick_output(main.as_deref(), fallback, all, default)?;
        all.iter()
            .find(|d| Some(d.uid.as_str()) == own && d.uid != taken.uid)
    }
}

/// After this many failures in a row, let the app play by itself again. Too loud is better than silent for good.
const GIVE_UP_HUSH: u32 = 3;

fn may_hush(control: bool, failures: u32, no_hush: bool, bundles: &[String]) -> bool {
    control && failures < GIVE_UP_HUSH && !no_hush && !bundles.is_empty()
}

impl Route {
    fn keep_hushed(&mut self, control: bool, say: &dyn Fn(&str)) {
        if !may_hush(control, self.failures, self.no_hush, &self.spec.hush) {
            self.hush = None;
            return;
        }
        if self
            .hush
            .as_ref()
            .is_some_and(|(b, _)| *b == self.spec.hush)
        {
            return;
        }
        match Tap::hush(&self.spec.hush) {
            // The old one goes after the new one is there.
            Some(Ok(t)) => self.hush = Some((self.spec.hush.clone(), t)),
            Some(Err(e)) => {
                say(&format!("can't keep the app silent while it opens: {e}"));
                self.no_hush = true;
            }
            None => self.no_hush = true,
        }
    }

    fn update(
        &mut self,
        processes: &[Process],
        devices: &[Device],
        default: Option<&Device>,
        Around { tx, hearing, air }: Around,
        say: &dyn Fn(&str),
    ) {
        let now = Instant::now();
        let control = self.spec.control && hearing.trusted.load(Relaxed);
        self.keep_hushed(control, say);
        let mut mine: Vec<&Process> = processes
            .iter()
            .filter(|p| self.spec.app.matches(p))
            .collect();
        mine.sort_by_key(|p| p.id);
        let output = self.spec.pick(devices, default);
        let wanted = match output {
            Some(d) if !mine.is_empty() => Wanted {
                processes: mine.iter().map(|p| p.id).collect(),
                device: d.clone(),
                beat: (d.uid == airplay::UID)
                    .then(|| airplay::beat(devices).cloned())
                    .flatten(),
            },
            _ => {
                if self.live.is_some() {
                    say("app or device gone, waiting");
                    self.drop_live();
                }
                return;
            }
        };
        let playing = mine.iter().any(|p| p.playing);
        if playing {
            self.last_playing = Some(now);
        }
        let hold = linger(&wanted.device);
        let should_run = playing || self.last_playing.is_some_and(|t| now - t < hold);

        let mut why = match &self.live {
            None => Some("connecting"),
            Some(l) if l.control != control => Some(if control {
                "taking over"
            } else {
                "only listening"
            }),
            Some(l) if control && l.clean != self.spec.clean => Some("noise reduction changed"),
            Some(l) if l.built_for.device != wanted.device => Some("output changed"),
            Some(l) if l.built_for.processes != wanted.processes => Some("app processes changed"),
            Some(l) if l.agg.rate().is_ok_and(|r| r != l.rate) => Some("sample rate changed"),
            Some(_) => None,
        };
        if let Some(l) = &mut self.live {
            let count = l.io.stats.callbacks.load(Relaxed);
            if count != l.last_count || !l.running {
                l.last_count = count;
                l.last_progress = now;
            } else if now - l.last_progress > STUCK {
                why = Some(RESTART);
            }
        }
        if let Some(why) = why {
            if now < self.retry_at {
                return;
            }
            // While the Mac falls asleep, audio stops and restarting can't help. Slow down until sound flows again. The
            // clock used here stops during sleep, so the wait never grows with the time spent asleep.
            if why == RESTART {
                self.failures += 1;
                self.retry_at = now + backoff(self.failures);
            }
            say(&format!(
                "{why}: {} at {} Hz",
                wanted.device.name, wanted.device.rate
            ));
            // Build the new route first. Its tap already mutes the app, so nothing slips out at full volume.
            match self.build(wanted, control, tx, air, say) {
                Ok(l) => {
                    self.drop_live();
                    *self.shared.io.lock().unwrap() =
                        Some((l.io.stats.clone(), l.built_for.device.clone()));
                    self.shared.rebuilds.fetch_add(1, Relaxed);
                    self.live = Some(l);
                }
                Err(e) => return self.fail(&e, say),
            }
        }
        let Some(l) = &mut self.live else { return };
        if should_run != l.running {
            if should_run {
                self.shared.heard.store(0, Relaxed);
                self.silent_since = Some(now);
                if let Err(e) = l.io.start() {
                    self.drop_live();
                    return self.fail(&e, say);
                }
                l.last_progress = now;
            } else {
                l.io.stop();
                self.silent_since = None;
            }
            l.running = should_run;
            say(if should_run { "playing" } else { "idle" });
        }
        // About half a second of sound, so a few stray callbacks don't count as recovery.
        if l.running && l.io.stats.callbacks.load(Relaxed) > 50 {
            self.failures = 0;
        }
        // Without permission a tap gives silence, not an error. Say so instead of staying quiet.
        if self.shared.heard.load(Relaxed) > 0 {
            self.silent_since = None;
            hearing.proven.store(true, Relaxed);
            hearing.trusted.store(true, Relaxed);
            hearing.doubt.store(false, Relaxed);
        } else if self
            .silent_since
            .is_some_and(|t| now - t > Duration::from_secs(5))
        {
            if !hearing.proven.load(Relaxed) {
                // Perhaps the permission was withdrawn since the last run. Stop muting until sound proves otherwise.
                hearing.trusted.store(false, Relaxed);
                hearing.doubt.store(true, Relaxed);
            }
            if !self.asked_permission {
                self.asked_permission = true;
                say(
                    "only silence so far. If the app should be audible, run `volumutt-engine check` to test the permission",
                );
            }
        }
    }

    fn drop_live(&mut self) {
        *self.shared.io.lock().unwrap() = None;
        self.live = None;
    }

    fn fail(&mut self, e: &hal::Error, say: &dyn Fn(&str)) {
        self.failures += 1;
        let wait = backoff(self.failures);
        self.retry_at = Instant::now() + wait;
        say(&format!("{e}, trying again in {} ms", wait.as_millis()));
    }

    fn build(
        &self,
        wanted: Wanted,
        control: bool,
        tx: &Sender<Event>,
        air: &AirPlay,
        say: &dyn Fn(&str),
    ) -> hal::Result<Live> {
        let tap = Tap::stereo(&wanted.processes, control)?;
        let agg = Aggregate::new(wanted.beat.as_ref().unwrap_or(&wanted.device), tap)?;
        let rate = agg.rate()?;
        let mut chain = Chain::new(rate);
        if control && self.spec.clean {
            chain.cleaner = Cleaner::new(rate);
            if chain.cleaner.is_none() {
                say("this Mac can't take the background noise away here");
            }
        }
        let shared = self.shared.clone();
        let mut checker = self
            .spec
            .check
            .map(|(f, a)| Checker::new(f, rate, a * f64::from(self.spec.volume), rate as u64));
        let lane = wanted.beat.is_some().then(|| air.lane());
        // For the speaker, the sound is finished here and not in the output's own buffer.
        let mut away = lane
            .as_ref()
            .map(|l| (l.tape.clone(), vec![0f32; dsp::MAX_FRAMES * 2]));
        let io = IoProc::new(agg.id, move |io| {
            let (total, in_time) = (io.out_channels(), io.in_time);
            let (input, ch) = io.tap_input();
            if let Some(t) = shared.tape.get() {
                t.put(input, ch, rate as u32);
            }
            let peak = input.iter().fold(0f32, |m, s| m.max(s.abs()));
            if peak > 0.0 {
                shared.heard.fetch_add((input.len() / ch) as u64, Relaxed);
                // The bits of positive numbers sort like the numbers themselves.
                shared.peak.fetch_max(peak.to_bits(), Relaxed);
            }
            if !control {
                io.outputs().for_each(|o| o.data.fill(0.0));
                return;
            }
            if let Some((tape, buf)) = &mut away {
                let n = (input.len() / ch * 2).min(buf.len());
                let out = OutBuf {
                    channels: 2,
                    data: &mut buf[..n],
                };
                chain.render(
                    shared.sound(),
                    &shared.eq,
                    input,
                    ch,
                    std::iter::once(out),
                    2,
                );
                tape.put(&buf[..n], 2, rate as u32);
                io.outputs().for_each(|o| o.data.fill(0.0));
                return;
            }
            chain.render(shared.sound(), &shared.eq, input, ch, io.outputs(), total);
            if let Some(c) = &mut checker
                && let Some(o) = io.outputs().next()
            {
                let before = c.found;
                c.feed(o.data.chunks_exact(o.channels).map(|f| f[0]));
                shared
                    .clicks
                    .fetch_add(c.found.clicks - before.clicks, Relaxed);
                shared
                    .dropouts
                    .fetch_add(c.found.dropout_samples - before.dropout_samples, Relaxed);
                let half = o.data.len() as f64 / o.channels as f64 / 2.0 / rate;
                shared
                    .position
                    .store(in_time + half, c.found.source_position);
            }
        })?;
        let listeners = wanted
            .processes
            .iter()
            .filter_map(|p| Listener::new(*p, kAudioProcessPropertyIsRunningOutput, waker(tx)).ok())
            .chain(
                Listener::new(
                    wanted.device.id,
                    kAudioDevicePropertyDeviceIsAlive,
                    waker(tx),
                )
                .ok(),
            )
            .chain(
                Listener::new(
                    wanted.device.id,
                    kAudioDevicePropertyNominalSampleRate,
                    waker(tx),
                )
                .ok(),
            )
            .collect();
        Ok(Live {
            built_for: wanted,
            control,
            clean: self.spec.clean,
            io,
            agg,
            _lane: lane,
            rate,
            running: false,
            last_count: 0,
            last_progress: Instant::now(),
            _listeners: listeners,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(uid: &str) -> Device {
        Device {
            id: 1,
            uid: uid.into(),
            name: uid.into(),
            rate: 48_000.0,
            out_channels: 2,
            transport: String::new(),
        }
    }

    #[test]
    fn missing_device_falls_back_to_default_and_returns() {
        let (a, b) = (dev("speakers"), dev("airpods"));
        let both = [a.clone(), b.clone()];
        let pick = |w, all, d| pick_output(w, &[], all, d);
        assert_eq!(pick(Some("airpods"), &both[..], Some(&a)), Some(&b));
        assert_eq!(pick(Some("airpods"), &both[..1], Some(&a)), Some(&a));
        assert_eq!(pick(None, &both, Some(&a)), Some(&a));
        assert_eq!(pick(Some("airpods"), &[], None), None);
    }

    #[test]
    fn fallbacks_go_in_order_and_never_move_apps_on_the_default() {
        let (a, b, c) = (dev("speakers"), dev("monitor"), dev("headset"));
        let all = [a.clone(), b.clone(), c.clone()];
        let order = ["usb", "monitor", "speakers"].map(String::from);
        let pick = |w, all| pick_output(w, &order, all, Some(&a));
        assert_eq!(pick(Some("headset"), &all[..]), Some(&c));
        assert_eq!(pick(Some("headset"), &all[..2]), Some(&b));
        assert_eq!(pick(Some("headset"), &all[..1]), Some(&a));
        assert_eq!(pick(None, &all), Some(&a));
    }

    #[test]
    fn an_extra_output_never_doubles_the_main_one() {
        let (a, b) = (dev("speakers"), dev("monitor"));
        let all = [a.clone(), b.clone()];
        let extra = |main: Option<&str>, order: &[&str]| RouteSpec {
            app: App::Pid(1),
            output: Some("monitor".into()),
            fallback: Vec::new(),
            beside: Some((
                main.map(String::from),
                order.iter().map(|s| s.to_string()).collect(),
            )),
            hush: Vec::new(),
            volume: 1.0,
            control: true,
            clean: false,
            check: None,
        };
        assert_eq!(extra(None, &[]).pick(&all, Some(&a)), Some(&b));
        // The extra one is unplugged: no move to the default.
        assert_eq!(extra(None, &[]).pick(&all[..1], Some(&a)), None);
        // The main route has moved here, as the new default or because its own output went away.
        assert_eq!(extra(None, &[]).pick(&all, Some(&b)), None);
        assert_eq!(extra(Some("gone"), &["monitor"]).pick(&all, Some(&a)), None);
        assert_eq!(extra(Some("gone"), &[]).pick(&all, Some(&a)), Some(&b));
    }

    #[test]
    fn bluetooth_is_released_as_soon_as_the_app_stops() {
        let mut d = dev("airpods");
        assert_eq!(linger(&d), LINGER);
        d.transport = "blue".into();
        assert_eq!(linger(&d), Duration::ZERO);
    }

    #[test]
    fn apps_are_only_kept_silent_while_we_can_play_them() {
        let b = ["com.apple.Music".to_string()];
        assert!(may_hush(true, 0, false, &b));
        // Without the permission, or after repeated failures, the app plays by itself.
        assert!(!may_hush(false, 0, false, &b));
        assert!(!may_hush(true, GIVE_UP_HUSH, false, &b));
        assert!(!may_hush(true, 0, true, &b) && !may_hush(true, 0, false, &[]));
    }

    #[test]
    fn backoff_grows_and_stops_at_eight_seconds() {
        let ms: Vec<_> = (1..=7).map(|n| backoff(n).as_millis()).collect();
        assert_eq!(ms, [500, 1000, 2000, 4000, 8000, 8000, 8000]);
    }

    #[test]
    fn bundle_matches_helpers_only() {
        let p = |b: &str| Process {
            id: 1,
            pid: 7,
            bundle: b.into(),
            playing: true,
            recording: false,
        };
        let app = App::Bundle("com.google.Chrome".into());
        assert!(
            app.matches(&p("com.google.Chrome")) && app.matches(&p("com.google.Chrome.helper"))
        );
        assert!(!app.matches(&p("com.google.ChromeBeta")) && !app.matches(&p("")));
    }
}
