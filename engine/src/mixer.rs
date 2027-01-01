//! The app's logic: which apps to show, what the user chose for each, and which routes that needs.
//!
//! An app the user has not changed gets no route, so its sound never passes through us.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::airplay::{self, AirPlay};
use crate::apps::{self, Owner};
use crate::engine::{self, App, Engine, Hearing, Report, RouteShared, RouteSpec};
use crate::eq::{self, Bands, Filter};
use crate::hal::Listener;
use crate::tape::Recording;
use crate::{dsp, hal};

/// Keep a route this long after the user returns an app to normal, so a slider passing 100% doesn't interrupt it.
const LET_GO: Duration = Duration::from_secs(5);
/// A call counts as over after this long without the microphone, so a short drop doesn't bring the music back up.
const CALL_OVER: Duration = Duration::from_secs(3);
/// A call never takes an app below this: 20% on the slider, squared like every slider position.
const QUIETEST_IN_CALL: f32 = 0.04;
/// FaceTime and iPhone calls run in this system service, which belongs to no app.
const FACETIME: &str = "com.apple.avconferenced";
const APPS_CHANGED: u32 = objc2_core_audio::kAudioHardwarePropertyProcessObjectList;
const SAVE_AFTER: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    pub uid: String,
    pub name: String,
}

/// Whether an earlier run heard another app. Doesn't touch the file.
pub fn heard_before(path: &Path) -> Result<bool, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t)
            .map(|s: Settings| s.heard)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// Some monitors appear twice under one name. Number the later ones, so people can tell them apart.
fn number_doubles(outputs: &mut [Output]) {
    for i in (1..outputs.len()).rev() {
        let same = outputs[..i]
            .iter()
            .filter(|o| o.name == outputs[i].name)
            .count();
        if same > 0 {
            outputs[i].name += &format!(" ({})", same + 1);
        }
    }
}

/// What the user chose for one app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub name: String,
    /// Slider position from 0 to 1, or to 2 with `boost`.
    pub volume: f32,
    /// The user lets this app go above 100%.
    pub boost: bool,
    pub muted: bool,
    /// -1 is only left, 1 only right.
    pub balance: f32,
    pub eq: Bands,
    /// Turns down loud passages.
    pub even: bool,
    /// Takes background noise away from voices.
    pub clean: bool,
    /// `None` follows the Mac's default output.
    pub output: Option<Output>,
    /// Plays here as well, at the same volume.
    pub also: Vec<Output>,
    /// Bundle ids this app was seen playing from.
    pub bundles: BTreeSet<String>,
    /// Always listed, before the others.
    pub pinned: bool,
    /// Never touched and never listened to, whatever else is set.
    pub ignored: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Self {
            name: String::new(),
            volume: 1.0,
            boost: false,
            muted: false,
            balance: 0.0,
            eq: Bands::default(),
            even: false,
            clean: false,
            output: None,
            also: Vec::new(),
            bundles: BTreeSet::new(),
            pinned: false,
            ignored: false,
        }
    }
}

/// Close to the middle is the middle, so a hand-moved slider can get back to it.
fn balance(b: f32) -> f32 {
    if b.is_nan() || b.abs() < 0.04 {
        0.0
    } else {
        b.clamp(-1.0, 1.0)
    }
}

/// Only ids of the app itself. Safari plays from a system service that other apps use too, and silencing that would silence
/// them all.
fn is_own_bundle(app: &str, bundle: &str) -> bool {
    bundle
        .strip_prefix(app)
        .is_some_and(|r| r.is_empty() || r.starts_with('.'))
}

impl Choice {
    /// The same app with another sound: what a scene changes, and what it leaves alone.
    fn with_sound_of(&self, other: &Self) -> Self {
        Self {
            name: if self.name.is_empty() {
                other.name.clone()
            } else {
                self.name.clone()
            },
            bundles: &self.bundles | &other.bundles,
            pinned: self.pinned,
            ignored: self.ignored,
            ..other.clone()
        }
    }

    /// Nothing changed, so macOS can play the app by itself.
    fn is_plain(&self) -> bool {
        self.volume == 1.0
            && !self.muted
            && self.balance == 0.0
            && !self.eq.is_active()
            && !self.even
            && !self.clean
            && self.output.is_none()
            && self.also.is_empty()
    }

    /// Nothing worth saving.
    fn is_untouched(&self) -> bool {
        self.is_plain() && !self.boost && !self.pinned && !self.ignored
    }

    fn uses_airplay(&self) -> bool {
        let mut all = self.output.iter().chain(&self.also);
        !self.ignored && all.any(|o| o.uid == airplay::UID)
    }

    /// Ears hear loudness roughly in ratios. Squaring makes the middle of the slider sound like about half.
    fn gain(&self) -> f32 {
        if self.muted {
            0.0
        } else if self.volume > 1.0 {
            self.volume
        } else {
            self.volume * self.volume
        }
    }

    fn set_volume(&mut self, v: f32) {
        let max = if self.boost { dsp::MAX_BOOST } else { 1.0 };
        self.volume = dsp::clamp_to(v, max);
    }
}

/// Lower the other apps during a call.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Duck {
    pub on: bool,
    /// How far down, as a slider position from 0 to 1. Multiplies each app's own volume, down to a floor.
    pub level: f32,
}

impl Default for Duck {
    fn default() -> Self {
        Self {
            on: false,
            level: 0.5,
        }
    }
}

/// Changes that are not about one app's volume, mute or output. The interface sends them as JSON.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    Duck(Duck),
    /// Which outputs to try, best first, while an app's own output is missing. Empty means the default.
    Order {
        uids: Vec<String>,
    },
    Balance {
        app: String,
        to: f32,
    },
    /// Lets an app go above 100%, or not.
    Boost {
        app: String,
        on: bool,
    },
    /// Plays an app on one more output, or no longer.
    Also {
        app: String,
        uid: String,
        on: bool,
    },
    /// Evens out the loudness of an app, or not.
    Even {
        app: String,
        on: bool,
    },
    /// Takes background noise away from voices, or not.
    Clean {
        app: String,
        on: bool,
    },
    AppEq {
        app: String,
        eq: Bands,
    },
    OutputEq {
        uid: String,
        eq: Bands,
    },
    Pin {
        app: String,
        on: bool,
    },
    Ignore {
        app: String,
        on: bool,
    },
    /// One app back to normal. A pin stays.
    ResetApp {
        app: String,
    },
    /// Every app back to normal. Pins and ignored apps stay.
    ResetSound,
    /// An empty name brings back the one from macOS.
    RenameOutput {
        uid: String,
        name: String,
    },
    /// The highest volume for an output. Leave `to` out for no limit.
    LimitOutput {
        uid: String,
        to: Option<f32>,
    },
    /// Silences all microphones, or puts them back. Leave `on` out to switch.
    MuteMic {
        on: Option<bool>,
    },
    /// The volume of an output without one of its own. Leave `to` out to stop.
    OutputVolume {
        uid: String,
        to: Option<f32>,
    },
    /// `text` is what the file says.
    ImportCorrection {
        uid: String,
        name: String,
        text: String,
    },
    UseCorrection {
        uid: String,
        on: bool,
    },
    RemoveCorrection {
        uid: String,
    },
    HideOutput {
        uid: String,
        on: bool,
    },
    /// Records an app to a new WAV file, as the app plays it: before our volume, mute and equaliser.
    Record {
        app: String,
        path: PathBuf,
    },
    StopRecording {
        app: String,
    },
    SaveScene {
        name: String,
    },
    UseScene {
        name: String,
    },
    DeleteScene {
        name: String,
    },
    /// Opens the AirPlay speaker menu. The app moves there once a speaker is chosen, so choosing none changes nothing.
    AirPlay {
        app: String,
    },
}

/// Notices calls: an app that records and plays at the same time.
#[derive(Default)]
struct Calls {
    apps: BTreeSet<String>,
    last: Option<Instant>,
}

impl Calls {
    /// `None` stands for a call without an app, such as FaceTime.
    fn update(&mut self, talking: &[Option<String>], now: Instant) {
        if !talking.is_empty() {
            self.apps = talking.iter().flatten().cloned().collect();
            self.last = Some(now);
        } else if self.last.is_some_and(|t| now - t >= CALL_OVER) {
            *self = Self::default();
        }
    }

    fn active(&self) -> bool {
        self.last.is_some()
    }

    /// The gain of an app whose own gain is `own`. Never more than that, so an app that is quiet already stays as it is.
    fn gain(&self, duck: Duck, app: &str, own: f32) -> f32 {
        if duck.on && self.active() && !self.apps.contains(app) {
            own.min((own * duck.level * duck.level).max(QUIETEST_IN_CALL))
        } else {
            own
        }
    }
}

/// What the user chose for one output.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct DeviceChoice {
    /// The user's own name for it. Empty keeps the one from macOS.
    name: String,
    /// Left out of the menus. Apps already set to it keep playing there.
    hidden: bool,
    /// The device's own volume is turned down whenever it goes above this.
    max: Option<f32>,
    /// For every app that plays here.
    eq: Bands,
    correction: Option<Correction>,
    /// A volume for an output that has none of its own, like most monitors. We turn down each app that plays there.
    soft: Option<f32>,
}

/// Evens out the sound of one headphone model. Read from a file the user picks.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Correction {
    name: String,
    on: bool,
    filters: Vec<Filter>,
}

/// Silences every microphone, because apps don't all use the Mac's default one.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Mic {
    muted: bool,
    /// The microphones we silenced, by uid. Saved, so a crash can't leave one muted with no way back.
    before: BTreeMap<String, hal::Before>,
}

/// The coarsest volume steps we expect from a headset: 16 for the whole range, and a little more to be sure.
const STEP: f32 = 0.07;

/// The new volume for a device that is above its limit. Never turns anything up.
fn over_limit(volume: f32, max: f32) -> Option<f32> {
    (volume > max + 0.001).then_some(max)
}

/// The sound of every app, saved under a name.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Scene {
    name: String,
    apps: BTreeMap<String, Choice>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Sound from another app reached us before, so macOS has given permission.
    heard: bool,
    duck: Duck,
    order: Vec<Output>,
    scenes: Vec<Scene>,
    devices: BTreeMap<String, DeviceChoice>,
    mic: Mic,
    apps: BTreeMap<String, Choice>,
}

impl Settings {
    /// Saves how everything sounds now. An old scene with this name is replaced.
    fn save_scene(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let mut apps = self.apps.clone();
        apps.retain(|_, c| !c.is_plain());
        let new = Scene {
            name: name.to_string(),
            apps,
        };
        match self.scenes.iter_mut().find(|s| s.name == new.name) {
            Some(s) => *s = new,
            None => self.scenes.push(new),
        }
    }

    /// Apps that are not in the scene go back to normal.
    fn use_scene(&mut self, name: &str) {
        let Some(scene) = self.scenes.iter().find(|s| s.name == name) else {
            return;
        };
        let plain = Choice::default();
        for (id, c) in &mut self.apps {
            *c = c.with_sound_of(scene.apps.get(id).unwrap_or(&plain));
        }
        for (id, c) in &scene.apps {
            self.apps.entry(id.clone()).or_insert_with(|| c.clone());
        }
    }

    /// Whether everything sounds as in this scene now.
    fn is_scene(&self, scene: &Scene) -> bool {
        let plain = Choice::default();
        let same = |id: &String| {
            let (a, b) = (self.apps.get(id), scene.apps.get(id));
            let a = a.unwrap_or(&plain);
            *a == a.with_sound_of(b.unwrap_or(&plain))
        };
        self.apps.keys().chain(scene.apps.keys()).all(same)
    }

    /// A missing file means defaults. An unreadable one is set aside, never overwritten.
    fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut s: Self = serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("settings are damaged ({e}), starting fresh");
            let _ = std::fs::rename(path, path.with_extension("damaged.json"));
            Self::default()
        });
        let scenes = s.scenes.iter_mut().flat_map(|x| x.apps.values_mut());
        for c in s.apps.values_mut().chain(scenes) {
            c.set_volume(c.volume);
            c.balance = balance(c.balance);
            c.eq = c.eq.clamped();
        }
        for d in s.devices.values_mut() {
            d.max = d.max.map(dsp::clamp);
            d.eq = d.eq.clamped();
            d.soft = d.soft.map(dsp::clamp);
        }
        s.duck.level = dsp::clamp(s.duck.level);
        s
    }

    /// Writes a new file and swaps it in, so a crash never leaves half a file.
    fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut s = self.clone();
        s.apps.retain(|_, c| !c.is_untouched());
        s.devices.retain(|_, d| *d != DeviceChoice::default());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_string_pretty(&s)?)?;
        std::fs::rename(new, path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Need {
    Nothing,
    /// Only for the level meter.
    Listen,
    Control,
}

fn need(plain: bool, let_go: bool, meter: bool) -> Need {
    if !plain || !let_go {
        Need::Control
    } else if meter {
        Need::Listen
    } else {
        Need::Nothing
    }
}

struct Row {
    owner: Arc<Owner>,
    playing: bool,
    recording: bool,
    bundles: BTreeSet<String>,
}

/// An app, and for a second route the extra output it goes to.
type Key = (String, Option<String>);

struct Slot {
    id: usize,
    shared: Arc<RouteShared>,
    need: Need,
    /// What the engine was told last, with a volume of 0. The real one goes through `shared`.
    spec: Option<RouteSpec>,
    plain_since: Option<Instant>,
    /// The filters last handed over.
    filters: Vec<Filter>,
}

#[derive(Debug, PartialEq)]
struct Shape {
    gain: f32,
    balance: f32,
    boost: bool,
    even: bool,
    filters: Vec<Filter>,
}

#[derive(Default)]
struct State {
    settings: Settings,
    changed: Option<Instant>,
    rows: BTreeMap<String, Row>,
    slots: HashMap<Key, Slot>,
    next_id: usize,
    outputs: Vec<Output>,
    default_uid: String,
    visible: bool,
    calls: Calls,
    /// The apps a call has turned down, to log when that starts and ends.
    lowered: BTreeSet<String>,
    mic_open: Vec<String>,
    /// The own volume of each output that has one, by uid.
    volumes: HashMap<String, f32>,
    recordings: HashMap<String, Recording>,
    /// Tells us at once when a limited output changes its volume.
    limits: HashMap<String, (hal::Id, Option<Listener>)>,
    /// Goes to the AirPlay speaker once the user has chosen one.
    to_airplay: Option<String>,
}

struct Inner {
    engine: Engine,
    air: Arc<AirPlay>,
    hearing: Arc<Hearing>,
    state: Mutex<State>,
    path: PathBuf,
    stop: AtomicBool,
}

/// Everything behind the interface. Dropping it saves the settings and gives all sound back to macOS.
pub struct Mixer {
    inner: Arc<Inner>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Debug, PartialEq, Serialize)]
struct OutputView<'a> {
    uid: &'a str,
    name: &'a str,
    /// What macOS calls it.
    system_name: &'a str,
    hidden: bool,
    /// Its own volume. Outputs without one can't be limited.
    volume: Option<f32>,
    max: Option<f32>,
    eq: Bands,
    /// Name of the headphone correction, and whether it is on.
    correction: Option<(&'a str, bool)>,
    soft: Option<f32>,
}

#[derive(Serialize)]
struct AppView<'a> {
    id: &'a str,
    name: &'a str,
    /// Empty while the app is not running.
    path: &'a str,
    running: bool,
    playing: bool,
    volume: f32,
    boost: bool,
    muted: bool,
    balance: f32,
    eq: Bands,
    even: bool,
    clean: bool,
    pinned: bool,
    ignored: bool,
    output: Option<OutputView<'a>>,
    /// The chosen output is not connected, so another is used until it returns.
    output_missing: bool,
    /// Extra outputs, connected or not.
    also: Vec<OutputView<'a>>,
    /// The output in use, or the one that would be.
    plays_on: &'a str,
    /// Loudest sample since the last look, after our volume.
    level: f32,
    recording: Option<RecordingView<'a>>,
}

#[derive(Serialize)]
struct RecordingView<'a> {
    path: std::borrow::Cow<'a, str>,
    seconds: f64,
    /// Seconds of sound that the disk was too slow for.
    lost: f64,
    problem: Option<String>,
}

#[derive(Serialize)]
struct SceneView<'a> {
    name: &'a str,
    /// Everything sounds like this scene now.
    active: bool,
}

#[derive(Serialize)]
struct View<'a> {
    apps: Vec<AppView<'a>>,
    outputs: Vec<OutputView<'a>>,
    default_output: &'a str,
    needs_permission: bool,
    in_call: bool,
    mic_muted: bool,
    /// Microphones that can still hear while the rest are muted.
    mic_open: &'a [String],
    duck: Duck,
    order: Vec<OutputView<'a>>,
    scenes: Vec<SceneView<'a>>,
    /// This copy of Volumutt can use AirPlay.
    airplay: bool,
}

impl Mixer {
    pub fn start(path: PathBuf, report: Report) -> Self {
        if let Err(e) = hal::allow_sleep() {
            eprintln!("{e}");
        }
        let settings = Settings::load(&path);
        let hearing = Arc::new(Hearing::default());
        let air = Arc::new(AirPlay::in_app());
        hearing.trusted.store(settings.heard, Relaxed);
        let inner = Arc::new(Inner {
            engine: Engine::start_with(hearing.clone(), air.clone(), report),
            air,
            hearing,
            state: Mutex::new(State {
                settings,
                ..State::default()
            }),
            path,
            stop: AtomicBool::new(false),
        });
        // Routes for saved apps exist from the start, so an app is at its volume when it opens.
        {
            let mut s = inner.state.lock().unwrap();
            let ids: Vec<String> = s.settings.apps.keys().cloned().collect();
            ids.iter().for_each(|id| s.sync(id, &inner));
        }
        let i = inner.clone();
        let thread = std::thread::spawn(move || {
            // Look at once when an app opens its audio, so it gets its volume as early as we can.
            let me = std::thread::current();
            let _apps = Listener::system(APPS_CHANGED, move || me.unpark());
            while !i.stop.load(Relaxed) {
                let visible = i.refresh();
                std::thread::park_timeout(Duration::from_millis(if visible { 250 } else { 1000 }));
            }
        });
        Self {
            inner,
            thread: Some(thread),
        }
    }

    /// Whether the interface is on screen. Level meters for unchanged apps only run while it is.
    pub fn set_visible(&self, visible: bool) {
        self.inner.state.lock().unwrap().visible = visible;
        self.wake();
    }

    pub fn set_volume(&self, app: &str, volume: f32) {
        self.change(app, |c| c.set_volume(volume));
    }

    pub fn set_muted(&self, app: &str, muted: bool) {
        self.change(app, |c| c.muted = muted);
    }

    pub fn set_output(&self, app: &str, uid: Option<&str>) {
        let known = {
            let s = self.inner.state.lock().unwrap();
            uid.and_then(|u| s.output(u))
        };
        if uid.is_none() || known.is_some() {
            self.change(app, |c| c.output = known);
        }
    }

    /// Back to full volume on the default output, and forgets the app.
    pub fn reset(&self, app: &str) {
        let mut s = self.inner.state.lock().unwrap();
        s.settings.apps.remove(app);
        s.changed = Some(Instant::now());
        s.sync(app, &self.inner);
    }

    /// The error is a sentence for the user. Nothing has changed then.
    pub fn command(&self, c: Command) -> Result<(), String> {
        let mut s = self.inner.state.lock().unwrap();
        // Finishing a file can take a moment. Do it after letting go of the lock.
        let mut finished = None;
        match c {
            Command::Duck(d) => {
                s.settings.duck = Duck {
                    level: dsp::clamp(d.level),
                    ..d
                }
            }
            Command::Balance { app, to } => s.choice(&app).balance = balance(to),
            Command::Boost { app, on } => {
                let c = s.choice(&app);
                c.boost = on;
                c.set_volume(c.volume);
            }
            Command::Also { app, uid, on } => {
                let o = s.output(&uid);
                let c = s.choice(&app);
                c.also.retain(|x| x.uid != uid);
                c.also.extend(o.filter(|_| on));
            }
            Command::Even { app, on } => s.choice(&app).even = on,
            Command::Clean { app, on } => s.choice(&app).clean = on,
            Command::AppEq { app, eq } => s.choice(&app).eq = eq.clamped(),
            Command::OutputEq { uid, eq } => s.device(&uid).eq = eq.clamped(),
            Command::Pin { app, on } => s.choice(&app).pinned = on,
            Command::Ignore { app, on } => {
                if on {
                    finished = s.recordings.remove(&app);
                }
                s.choice(&app).ignored = on;
            }
            Command::ResetApp { app } => {
                let c = s.choice(&app);
                *c = c.with_sound_of(&Choice::default());
            }
            Command::ResetSound => {
                let plain = Choice::default();
                for c in s.settings.apps.values_mut() {
                    *c = c.with_sound_of(&plain);
                }
            }
            Command::RenameOutput { uid, name } => s.device(&uid).name = name.trim().to_string(),
            Command::LimitOutput { uid, to } => s.device(&uid).max = to.map(dsp::clamp),
            Command::MuteMic { on } => {
                s.settings.mic.muted = on.unwrap_or(!s.settings.mic.muted);
                s.mics();
            }
            Command::OutputVolume { uid, to } => s.device(&uid).soft = to.map(dsp::clamp),
            Command::ImportCorrection { uid, name, text } => {
                let filters = eq::read_correction(&text)?;
                s.device(&uid).correction = Some(Correction {
                    name,
                    on: true,
                    filters,
                });
            }
            Command::UseCorrection { uid, on } => {
                if let Some(c) = &mut s.device(&uid).correction {
                    c.on = on;
                }
            }
            Command::RemoveCorrection { uid } => s.device(&uid).correction = None,
            Command::HideOutput { uid, on } => s.device(&uid).hidden = on,
            Command::Record { app, path } => {
                if s.recordings.contains_key(&app) || s.choice(&app).ignored {
                    return Err("This app can't be recorded now.".into());
                }
                let r = s.record(&app, path)?;
                s.recordings.insert(app, r);
            }
            Command::StopRecording { app } => finished = s.recordings.remove(&app),
            Command::SaveScene { name } => s.settings.save_scene(&name),
            Command::UseScene { name } => s.settings.use_scene(&name),
            Command::AirPlay { app } => {
                let sorry = "AirPlay could not be opened.";
                self.inner.air.choose().map_err(|_| sorry.to_string())?;
                s.to_airplay = Some(app);
            }
            Command::DeleteScene { name } => s.settings.scenes.retain(|x| x.name != name),
            Command::Order { uids } => {
                // Names come from the outputs that are here now, or from the last time we saw them.
                let known: Vec<Output> =
                    s.outputs.iter().chain(&s.settings.order).cloned().collect();
                s.settings.order = uids
                    .iter()
                    .filter_map(|u| known.iter().find(|o| o.uid == *u).cloned())
                    .collect();
            }
        }
        s.changed = Some(Instant::now());
        s.sync_all(&self.inner);
        drop(s);
        drop(finished);
        self.wake();
        Ok(())
    }

    /// The whole interface as JSON.
    pub fn view(&self) -> String {
        let s = self.inner.state.lock().unwrap();
        let plain = Choice::default();
        let missing = |c: &Choice| {
            let there = |o: &Output| s.outputs.iter().any(|x| x.uid == o.uid);
            c.output.as_ref().is_some_and(|o| !there(o))
        };
        let plays_on = |c: &Choice| s.plays_on(c);
        let recording = |id: &str| {
            let r = s.recordings.get(id)?;
            let (frames, lost, problem) = r.state();
            let rate = f64::from(r.rate().max(1));
            Some(RecordingView {
                path: r.path.to_string_lossy(),
                seconds: frames as f64 / rate,
                lost: lost as f64 / rate,
                problem,
            })
        };
        let mut apps: Vec<AppView> = s
            .rows
            .iter()
            .map(|(id, r)| {
                let c = s.settings.apps.get(id).unwrap_or(&plain);
                let level = s
                    .slots
                    .get(&(id.clone(), None))
                    .map_or(0.0, |x| x.shared.take_peak());
                AppView {
                    id,
                    name: &r.owner.name,
                    path: &r.owner.path,
                    running: true,
                    playing: r.playing,
                    volume: c.volume,
                    boost: c.boost,
                    muted: c.muted,
                    balance: c.balance,
                    eq: c.eq,
                    even: c.even,
                    clean: c.clean,
                    pinned: c.pinned,
                    ignored: c.ignored,
                    output: c.output.as_ref().map(|o| s.show(o)),
                    output_missing: missing(c),
                    also: c.also.iter().map(|o| s.show(o)).collect(),
                    plays_on: plays_on(c),
                    recording: recording(id),
                    level: level * s.calls.gain(s.settings.duck, id, c.gain()),
                }
            })
            .collect();
        // Apps with saved choices that aren't running now.
        apps.extend(
            s.settings
                .apps
                .iter()
                .filter(|(id, c)| {
                    (!c.is_untouched() || s.recordings.contains_key(*id))
                        && !s.rows.contains_key(*id)
                })
                .map(|(id, c)| AppView {
                    id,
                    name: if c.name.is_empty() { id } else { &c.name },
                    path: "",
                    running: false,
                    playing: false,
                    volume: c.volume,
                    boost: c.boost,
                    muted: c.muted,
                    balance: c.balance,
                    eq: c.eq,
                    even: c.even,
                    clean: c.clean,
                    pinned: c.pinned,
                    ignored: c.ignored,
                    output: c.output.as_ref().map(|o| s.show(o)),
                    output_missing: missing(c),
                    also: c.also.iter().map(|o| s.show(o)).collect(),
                    plays_on: plays_on(c),
                    level: 0.0,
                    recording: recording(id),
                }),
        );
        apps.sort_by_key(|a| (!a.pinned, a.name.to_lowercase()));
        serde_json::to_string(&View {
            apps,
            outputs: s.outputs.iter().map(|o| s.show(o)).collect(),
            default_output: &s.default_uid,
            needs_permission: self.inner.hearing.doubt.load(Relaxed),
            in_call: s.calls.active(),
            mic_muted: s.settings.mic.muted,
            mic_open: &s.mic_open,
            duck: s.settings.duck,
            order: s.settings.order.iter().map(|o| s.show(o)).collect(),
            scenes: s
                .settings
                .scenes
                .iter()
                .map(|x| SceneView {
                    name: &x.name,
                    active: s.settings.is_scene(x),
                })
                .collect(),
            airplay: self.inner.air.is_offered(),
        })
        .unwrap_or_default()
    }

    fn change(&self, app: &str, f: impl FnOnce(&mut Choice)) {
        let mut s = self.inner.state.lock().unwrap();
        f(s.choice(app));
        s.changed = Some(Instant::now());
        s.sync(app, &self.inner);
    }

    fn wake(&self) {
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.inner.stop.store(true, Relaxed);
        self.wake();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        {
            // Without us there would be no button to unmute them.
            let mut s = self.inner.state.lock().unwrap();
            if s.settings.mic.muted {
                s.settings.mic.muted = false;
                s.mics();
            }
        }
        self.inner.save();
    }
}

impl Inner {
    /// Turns down outputs that are above the user's limit, and returns the volume of each output that has its own.
    fn limit(&self, devices: &[hal::Device]) -> HashMap<String, f32> {
        let limits: HashMap<String, f32> = {
            let s = self.state.lock().unwrap();
            let d = s.settings.devices.iter();
            d.filter_map(|(uid, d)| Some((uid.clone(), d.max?)))
                .collect()
        };
        let mut volumes = HashMap::new();
        let mut watch = Vec::new();
        for d in devices {
            let Some(mut v) = hal::volume(d.id) else {
                continue;
            };
            if let Some(max) = limits.get(&d.uid) {
                watch.push((d.uid.clone(), d.id));
                if let Some(lower) = over_limit(v, *max) {
                    if let Err(e) = hal::set_volume(d.id, lower) {
                        eprintln!("could not limit {}: {e}", d.name);
                    }
                    v = hal::volume(d.id).unwrap_or(lower);
                    // Headsets with coarse steps may round up. Go one step lower, or we would try for ever.
                    if over_limit(v, *max).is_some() {
                        let _ = hal::set_volume(d.id, max - STEP);
                        v = hal::volume(d.id).unwrap_or(lower);
                    }
                }
            }
            volumes.insert(d.uid.clone(), v);
        }
        let mut s = self.state.lock().unwrap();
        let old = std::mem::take(&mut s.limits);
        s.limits = watch
            .into_iter()
            .filter(|w| !old.get(&w.0).is_some_and(|o| o.0 == w.1))
            .map(|(uid, id)| {
                // This runs on the mixer's own thread, which sleeps between looks.
                let me = std::thread::current();
                (uid, (id, Listener::volume(id, move || me.unpark()).ok()))
            })
            .collect();
        for (uid, l) in old {
            if limits.contains_key(&uid) && devices.iter().any(|d| d.id == l.0) {
                s.limits.entry(uid).or_insert(l);
            }
        }
        volumes
    }

    /// Looks at what is running and updates routes. Returns whether the interface is on screen.
    fn refresh(&self) -> bool {
        // Ask macOS before taking the lock, because the interface waits for it.
        let processes = hal::processes();
        apps::forget_all_but(&processes);
        let devices = hal::output_devices();
        let volumes = self.limit(&devices);
        let mut outputs: Vec<Output> = devices
            .into_iter()
            .map(|d| Output {
                uid: d.uid,
                name: d.name,
            })
            .collect();
        number_doubles(&mut outputs);
        let default = hal::default_output().map(|d| d.uid).unwrap_or_default();
        let me = std::process::id() as i32;
        let mut now: BTreeMap<String, Row> = BTreeMap::new();
        let helper = self.air.pid();
        for p in processes
            .iter()
            .filter(|p| p.pid != me && Some(p.pid) != helper)
        {
            if let Some(owner) = apps::owner(p.pid) {
                let row = now.entry(owner.id.clone()).or_insert(Row {
                    owner,
                    playing: false,
                    recording: false,
                    bundles: BTreeSet::new(),
                });
                if p.playing && is_own_bundle(&row.owner.id, &p.bundle) {
                    row.bundles.insert(p.bundle.clone());
                }
                row.playing |= p.playing;
                row.recording |= p.recording;
            }
        }

        let facetime = processes
            .iter()
            .any(|p| p.bundle == FACETIME && p.recording && p.playing);
        let talking: Vec<Option<String>> = now
            .iter()
            .filter(|(_, r)| r.recording && r.playing)
            .map(|(id, _)| Some(id.clone()))
            .chain(facetime.then_some(None))
            .collect();

        let air = self.air.status();
        let speaker = air.speaker.filter(|_| air.ok);
        outputs.extend(speaker.as_ref().map(|name| Output {
            uid: airplay::UID.into(),
            name: format!("{name} (AirPlay)"),
        }));

        let mut s = self.state.lock().unwrap();
        s.calls.update(&talking, Instant::now());
        // Many apps open an audio connection and never play. Show an app once it has played or been changed.
        now.retain(|id, r| {
            r.playing || s.rows.contains_key(id) || s.settings.apps.contains_key(id)
        });
        let mut learned = false;
        for (id, r) in &now {
            if let Some(c) = s.settings.apps.get_mut(id) {
                let before = c.bundles.len();
                c.bundles.extend(r.bundles.iter().cloned());
                learned |= c.bundles.len() > before;
            }
        }
        if learned {
            s.changed = Some(Instant::now());
        }
        s.rows = now;
        s.outputs = outputs;
        s.volumes = volumes;
        s.default_uid = default;
        if s.settings.mic.muted || !s.settings.mic.before.is_empty() {
            s.mics();
        }
        if speaker.is_some() {
            if let Some(app) = s.to_airplay.take() {
                let to = s.output(airplay::UID);
                s.choice(&app).output = to;
                s.changed = Some(Instant::now());
            }
        } else if !air.window {
            s.to_airplay = None;
        }
        let needed = s.settings.apps.values().any(Choice::uses_airplay);
        s.sync_all(self);
        let trusted = self.hearing.trusted.load(Relaxed);
        if s.settings.heard != trusted {
            s.settings.heard = trusted;
            s.changed = Some(Instant::now());
        }
        let save = s.changed.is_some_and(|t| t.elapsed() > SAVE_AFTER);
        let visible = s.visible;
        drop(s);
        self.air.tend(needed);
        if save {
            self.save();
        }
        visible
    }

    fn save(&self) {
        let mut s = self.state.lock().unwrap();
        if s.changed.take().is_none() {
            return;
        }
        let settings = s.settings.clone();
        drop(s);
        if let Err(e) = settings.save(&self.path) {
            eprintln!("could not save the settings: {e}");
        }
    }
}

/// Writes a line to the system log, where Console finds it under the app's name.
fn log(line: &str) {
    if let Ok(line) = std::ffi::CString::new(line) {
        // SAFETY: both are C strings that live through the call, and the format takes exactly one.
        unsafe { libc::syslog(libc::LOG_NOTICE, c"%s".as_ptr(), line.as_ptr()) };
    }
}

impl State {
    fn record(&mut self, app: &str, path: PathBuf) -> Result<Recording, String> {
        let slot = self.slot((app.to_string(), None));
        let tape = slot.shared.tape.get_or_init(Arc::default).clone();
        Recording::start(tape, path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "There is already a file with that name. Volumutt never replaces one.".to_string()
            }
            _ => format!("The recording can't be saved there: {e}"),
        })
    }

    /// The route of an app, made if it isn't there yet. The engine hears of it in [`apply`](Self::apply).
    fn slot(&mut self, key: Key) -> &mut Slot {
        let next_id = &mut self.next_id;
        self.slots.entry(key).or_insert_with(|| {
            *next_id += 1;
            Slot {
                id: *next_id,
                shared: Arc::default(),
                need: Need::Nothing,
                spec: None,
                plain_since: None,
                filters: Vec::new(),
            }
        })
    }

    /// A connected output, as it is saved for an app. Another AirPlay speaker tomorrow is still the same choice.
    fn output(&self, uid: &str) -> Option<Output> {
        let mut o = self.outputs.iter().find(|o| o.uid == uid).cloned()?;
        if uid == airplay::UID {
            o.name = airplay::NAME.into();
        }
        Some(o)
    }

    /// The uid of the output this app uses, or would use.
    fn plays_on(&self, c: &Choice) -> &str {
        let order = self.fallback();
        let there = |u: &str| self.outputs.iter().any(|x| x.uid == u);
        let uid = engine::choose(c.output.as_ref().map(|o| o.uid.as_str()), &order, there);
        uid.and_then(|u| self.outputs.iter().find(|x| x.uid == u))
            .map_or(self.default_uid.as_str(), |x| &x.uid)
    }

    /// Silences all microphones or puts them back, including ones that were plugged in since.
    fn mics(&mut self) {
        let all = hal::microphones();
        let mic = &mut self.settings.mic;
        let old = mic.clone();
        if mic.muted {
            for m in &all {
                if let Some(b) = m.silence() {
                    mic.before.insert(m.uid.clone(), b);
                }
            }
            self.mic_open = all
                .iter()
                .filter(|m| !m.is_silent())
                .map(|m| m.name.clone())
                .collect();
        } else {
            // One that is unplugged now gets its turn when it returns.
            mic.before.retain(|uid, b| {
                let here = all.iter().find(|m| m.uid == *uid);
                here.is_none_or(|m| m.restore(*b).is_err())
            });
            self.mic_open.clear();
        }
        if old != self.settings.mic {
            self.changed = Some(Instant::now());
        }
    }

    fn device(&mut self, uid: &str) -> &mut DeviceChoice {
        self.settings.devices.entry(uid.to_string()).or_default()
    }

    /// An output as the interface shows it. A connected one goes by its current name, not the one saved earlier.
    fn show<'a>(&'a self, o: &'a Output) -> OutputView<'a> {
        let d = self.settings.devices.get(&o.uid);
        let system = self
            .outputs
            .iter()
            .find(|x| x.uid == o.uid)
            .map_or(&*o.name, |x| &x.name);
        OutputView {
            uid: &o.uid,
            name: d
                .map(|d| &*d.name)
                .filter(|n| !n.is_empty())
                .unwrap_or(system),
            system_name: system,
            hidden: d.is_some_and(|d| d.hidden),
            volume: self.volumes.get(&o.uid).copied(),
            max: d.and_then(|d| d.max),
            eq: d.map(|d| d.eq).unwrap_or_default(),
            correction: d
                .and_then(|d| d.correction.as_ref())
                .map(|c| (&*c.name, c.on)),
            soft: d.and_then(|d| d.soft),
        }
    }

    /// What the user chose for this app, to change it.
    fn choice(&mut self, app: &str) -> &mut Choice {
        let c = self.settings.apps.entry(app.to_string()).or_default();
        if let Some(r) = self.rows.get(app) {
            c.name.clone_from(&r.owner.name);
        }
        c
    }

    fn fallback(&self) -> Vec<String> {
        self.settings.order.iter().map(|o| o.uid.clone()).collect()
    }

    fn sync_all(&mut self, inner: &Inner) {
        let ids = self.rows.keys().chain(self.slots.keys().map(|k| &k.0));
        let mut ids: Vec<String> = ids.chain(self.settings.apps.keys()).cloned().collect();
        ids.sort();
        ids.dedup();
        ids.iter().for_each(|id| self.sync(id, inner));
        self.log_lowered();
    }

    /// The running apps that are quieter now because of a call.
    fn lowered_now(&self) -> BTreeSet<String> {
        let own = |id: &str| self.settings.apps.get(id).map_or(1.0, Choice::gain);
        let ignored = |id: &str| self.settings.apps.get(id).is_some_and(|c| c.ignored);
        self.rows
            .keys()
            .filter(|id| !ignored(id))
            .filter(|id| self.calls.gain(self.settings.duck, id, own(id)) < own(id))
            .cloned()
            .collect()
    }

    /// Runs on the mixer's own thread or the interface's, never on the audio thread.
    fn log_lowered(&mut self) {
        let now = self.lowered_now();
        for id in now.difference(&self.lowered) {
            let by: Vec<&str> = self.calls.apps.iter().map(String::as_str).collect();
            log(&format!("lowered {id} for a call in [{}]", by.join(", ")));
        }
        for id in self.lowered.difference(&now) {
            log(&format!("{id} is no longer lowered for a call"));
        }
        self.lowered = now;
    }

    /// Gives one app the route it needs now, or takes it away.
    fn sync(&mut self, id: &str, inner: &Inner) {
        let choice = self.settings.apps.get(id).cloned().unwrap_or_default();
        let main = (id.to_string(), None);
        let main_uid = self.plays_on(&choice).to_string();
        let shape = self.shape(id, &choice, &main_uid);
        let plain = choice.is_plain() && shape.gain == 1.0 && shape.filters.is_empty();
        let playing = self.rows.get(id).is_some_and(|r| r.playing);
        let let_go = match self.slots.get_mut(&main) {
            Some(s) if plain && s.need == Need::Control => {
                s.plain_since.get_or_insert_with(Instant::now).elapsed() > LET_GO
            }
            Some(s) => {
                s.plain_since = None;
                true
            }
            None => true,
        };
        // Listening before the permission is known would ask for it at a surprising moment.
        let meter = self.visible && playing && inner.hearing.trusted.load(Relaxed);
        let recording = self.recordings.contains_key(id);
        let need = if choice.ignored {
            Need::Nothing
        } else {
            need(plain, let_go, meter || recording)
        };
        // Extra outputs that are not connected are left out. Their sound has a home already.
        let extra: Vec<&Output> = choice
            .also
            .iter()
            .filter(|o| need == Need::Control && self.outputs.iter().any(|x| x.uid == o.uid))
            .collect();
        let gone: Vec<Key> = self
            .slots
            .keys()
            .filter(|(app, out)| match out {
                _ if app != id => false,
                None => need == Need::Nothing,
                Some(uid) => !extra.iter().any(|o| o.uid == *uid),
            })
            .cloned()
            .collect();
        for k in gone {
            if let Some(s) = self.slots.remove(&k) {
                inner.engine.remove(s.id);
            }
        }
        if need == Need::Nothing {
            return;
        }
        let output = choice.output.as_ref().map(|o| o.uid.clone());
        let fallback = self.fallback();
        let mut routes = vec![(
            main,
            shape,
            RouteSpec {
                app: App::Owner(id.to_string()),
                output: output.clone(),
                fallback: fallback.clone(),
                beside: None,
                hush: choice.bundles.iter().cloned().collect(),
                volume: 0.0,
                control: need == Need::Control,
                clean: choice.clean,
                check: None,
            },
        )];
        for o in extra {
            let shape = self.shape(id, &choice, &o.uid);
            let mut spec = routes[0].2.clone();
            spec.output = Some(o.uid.clone());
            spec.fallback.clear();
            spec.beside = Some((output.clone(), fallback.clone()));
            spec.hush.clear();
            routes.push(((id.to_string(), Some(o.uid.clone())), shape, spec));
        }
        for (key, shape, spec) in routes {
            self.apply(key, need, shape, spec, inner);
        }
    }

    /// Everything that happens to an app's sound on its way to this output.
    fn shape(&self, id: &str, c: &Choice, uid: &str) -> Shape {
        let d = self.settings.devices.get(uid);
        // An output with a volume limit doesn't get boosted sound: that would go around the limit.
        let boost = c.boost && d.is_none_or(|d| d.max.is_none());
        let most = if boost { dsp::MAX_BOOST } else { 1.0 };
        let bands = [Some(&c.eq), d.map(|d| &d.eq)];
        let soft = d
            .and_then(|d| d.soft)
            .filter(|_| !self.volumes.contains_key(uid))
            .map_or(1.0, |v| v * v);
        let correction = d.and_then(|d| d.correction.as_ref()).filter(|c| c.on);
        Shape {
            gain: self.calls.gain(self.settings.duck, id, c.gain().min(most)) * soft,
            balance: c.balance,
            boost,
            even: c.even,
            filters: bands
                .into_iter()
                .flatten()
                .filter(|b| b.is_active())
                .flat_map(Bands::filters)
                .chain(
                    correction
                        .into_iter()
                        .flat_map(|c| c.filters.iter().copied()),
                )
                .collect(),
        }
    }

    /// Hands one route to the engine, or only its numbers when nothing else changed.
    fn apply(&mut self, key: Key, need: Need, shape: Shape, mut spec: RouteSpec, inner: &Inner) {
        let slot = self.slot(key);
        slot.need = need;
        slot.shared.set_balance(shape.balance);
        slot.shared.set_boost(shape.boost);
        slot.shared.set_even(shape.even);
        if slot.filters != shape.filters {
            slot.shared.eq.set(&shape.filters);
            slot.filters = shape.filters;
        }
        if slot.spec.as_ref() == Some(&spec) {
            slot.shared.set_volume(shape.gain);
        } else {
            slot.spec = Some(spec.clone());
            spec.volume = shape.gain;
            inner.engine.set(slot.id, spec, &slot.shared);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("volumutt-test-{}-{name}.json", std::process::id()))
    }

    #[test]
    fn noise_reduction_is_off_at_first_and_needs_control_of_the_app() {
        let old: Choice = serde_json::from_str(r#"{"name":"Zoom"}"#).unwrap();
        assert!(!old.clean && old.is_plain());
        let on = Choice { clean: true, ..old };
        assert!(!on.is_plain() && !on.is_untouched());
        let c: Command = serde_json::from_str(r#"{"do":"clean","app":"a","on":true}"#).unwrap();
        assert!(matches!(c, Command::Clean { on: true, .. }));
    }

    #[test]
    fn settings_survive_a_restart_and_leave_out_unchanged_apps() {
        let p = temp("restart");
        let mut s = Settings {
            heard: true,
            ..Settings::default()
        };
        let quiet = Choice {
            volume: 0.25,
            output: Some(Output {
                uid: "u".into(),
                name: "Headset".into(),
            }),
            ..Choice::default()
        };
        s.apps.insert("a".into(), quiet.clone());
        s.apps.insert("b".into(), Choice::default());
        s.save(&p).unwrap();
        let back = Settings::load(&p);
        assert!(back.heard && back.apps.len() == 1);
        assert_eq!(back.apps["a"], quiet);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn damaged_settings_are_kept_aside_and_volumes_stay_in_range() {
        let p = temp("damaged");
        std::fs::write(&p, "{ half a fi").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        let aside = p.with_extension("damaged.json");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ half a fi");
        std::fs::write(&p, r#"{"apps":{"a":{"volume":7}}}"#).unwrap();
        assert_eq!(Settings::load(&p).apps["a"].volume, 1.0);
        assert_eq!(
            [0.03, -0.5, 4.0, f32::NAN].map(balance),
            [0.0, -0.5, 1.0, 0.0]
        );
        std::fs::remove_file(p).unwrap();
        std::fs::remove_file(aside).unwrap();
    }

    #[test]
    fn a_call_lowers_the_others_and_then_lets_go() {
        let on = Duck {
            on: true,
            level: 0.5,
        };
        let (mut c, t) = (Calls::default(), Instant::now());
        assert_eq!(c.gain(on, "music", 1.0), 1.0);
        c.update(&[Some("zoom".into())], t);
        assert_eq!(
            (c.gain(on, "music", 1.0), c.gain(on, "zoom", 1.0)),
            (0.25, 1.0)
        );
        assert_eq!(c.gain(Duck::default(), "music", 1.0), 1.0);
        // A short drop of the microphone keeps the call.
        c.update(&[], t + CALL_OVER / 2);
        assert_eq!(c.gain(on, "music", 1.0), 0.25);
        c.update(&[], t + CALL_OVER);
        assert_eq!(c.gain(on, "music", 1.0), 1.0);
        // FaceTime has no app to leave alone.
        c.update(&[None], t);
        assert_eq!(c.gain(on, "music", 1.0), 0.25);
    }

    #[test]
    fn a_call_never_takes_an_app_below_the_floor_or_makes_it_louder() {
        let mut c = Calls::default();
        c.update(&[Some("zoom".into())], Instant::now());
        for level in 0..=20 {
            let duck = Duck {
                on: true,
                level: level as f32 / 20.0,
            };
            for v in 0..=40 {
                let mut a = Choice {
                    boost: true,
                    ..Choice::default()
                };
                a.set_volume(v as f32 / 20.0);
                let own = a.gain();
                let g = c.gain(duck, "music", own);
                assert!(g <= own, "{own} went up to {g}");
                assert!(g >= own.min(QUIETEST_IN_CALL), "{own} went down to {g}");
                assert_eq!(c.gain(duck, "zoom", own), own);
            }
        }
        let on = Duck {
            on: true,
            level: 0.3,
        };
        assert_eq!(c.gain(on, "music", 0.32 * 0.32), QUIETEST_IN_CALL);
        assert_eq!(c.gain(on, "music", 0.01), 0.01);
        assert_eq!(c.gain(on, "music", 0.0), 0.0);
    }

    #[test]
    fn only_running_apps_that_get_quieter_count_as_lowered() {
        let mut s = State::default();
        s.settings.duck.on = true;
        for id in ["music", "zoom", "quiet", "muted", "ignored"] {
            let owner = apps::Owner {
                id: id.to_string(),
                name: id.to_string(),
                path: String::new(),
            };
            s.rows.insert(
                id.to_string(),
                Row {
                    owner: owner.into(),
                    playing: true,
                    recording: false,
                    bundles: BTreeSet::new(),
                },
            );
        }
        s.choice("quiet").set_volume(0.1);
        s.choice("muted").muted = true;
        s.choice("ignored").ignored = true;
        s.choice("closed").set_volume(0.9);
        assert!(s.lowered_now().is_empty());
        s.calls.update(&[Some("zoom".into())], Instant::now());
        assert_eq!(s.lowered_now(), BTreeSet::from(["music".to_string()]));
        let quiet = s.settings.apps["quiet"].clone();
        assert_eq!(s.shape("quiet", &quiet, "x").gain, quiet.gain());
        assert_eq!(s.shape("music", &Choice::default(), "x").gain, 0.25);
        s.calls.update(&[], Instant::now() + CALL_OVER * 2);
        assert!(s.lowered_now().is_empty());
    }

    #[test]
    fn commands_are_read_and_older_settings_still_load() {
        let c: Command = serde_json::from_str(r#"{"do":"duck","on":true,"level":0.4}"#).unwrap();
        assert!(matches!(c, Command::Duck(d) if d.on && d.level == 0.4));
        let s: Settings = serde_json::from_str(r#"{"heard":true,"apps":{}}"#).unwrap();
        assert!(s.heard && s.duck == Duck::default());
        assert_eq!((s.duck.on, s.duck.level), (false, 0.5));
        // A level that was saved stays.
        let s: Settings =
            serde_json::from_str(r#"{"duck":{"on":true,"level":0.3},"apps":{}}"#).unwrap();
        assert_eq!(s.duck.level, 0.3);
    }

    #[test]
    fn only_an_apps_own_processes_are_silenced_by_name() {
        assert!(is_own_bundle(
            "com.google.Chrome",
            "com.google.Chrome.helper"
        ));
        assert!(is_own_bundle("com.apple.Music", "com.apple.Music"));
        assert!(!is_own_bundle("com.apple.Safari", "com.apple.WebKit.GPU"));
        assert!(!is_own_bundle("com.google.Chrome", "com.google.ChromeBeta"));
    }

    #[test]
    fn scenes_bring_back_the_whole_setup() {
        let quiet = |v| Choice {
            volume: v,
            ..Choice::default()
        };
        let mut s = Settings::default();
        s.apps.insert("music".into(), quiet(0.2));
        s.save_scene(" Work ");
        s.apps.insert("music".into(), quiet(0.9));
        s.apps.insert("game".into(), quiet(0.5));
        s.apps
            .get_mut("game")
            .unwrap()
            .bundles
            .insert("game".into());
        s.save_scene("Play");
        s.save_scene("  ");
        assert_eq!(s.scenes.len(), 2);
        assert!(s.is_scene(&s.scenes[1]) && !s.is_scene(&s.scenes[0]));
        s.use_scene("Work");
        assert_eq!(s.apps["music"].volume, 0.2);
        assert!(s.apps["game"].is_plain() && s.apps["game"].bundles.len() == 1);
        assert!(s.is_scene(&s.scenes[0]));
        // Works in a fresh start where the apps have not been seen yet.
        s.apps.clear();
        s.use_scene("Play");
        assert_eq!((s.apps["music"].volume, s.apps["game"].volume), (0.9, 0.5));
        s.use_scene("no such scene");
        assert!(s.is_scene(&s.scenes[1]));
    }

    #[test]
    fn pins_and_ignored_apps_are_saved_and_outlive_scenes() {
        let p = temp("pins");
        let mut s = Settings::default();
        s.apps.entry("a".into()).or_default().pinned = true;
        s.apps.entry("b".into()).or_default().ignored = true;
        s.save(&p).unwrap();
        let mut back = Settings::load(&p);
        std::fs::remove_file(p).unwrap();
        assert_eq!(back.apps.len(), 2);
        back.save_scene("Now");
        assert!(back.scenes[0].apps.is_empty());
        back.apps.get_mut("a").unwrap().volume = 0.1;
        back.use_scene("Now");
        assert!(back.apps["a"].pinned && back.apps["a"].is_plain() && back.apps["b"].ignored);
    }

    #[test]
    fn outputs_go_by_the_users_name_even_when_away() {
        let out = |uid: &str, name: &str| Output {
            uid: uid.into(),
            name: name.into(),
        };
        let mut s = State {
            outputs: vec![out("a", "LG HDR 4K"), out("b", "New name")],
            ..State::default()
        };
        s.device("a").name = "Desk".into();
        s.device("gone").name = "Kitchen".into();
        assert_eq!(s.show(&out("a", "LG HDR 4K")).name, "Desk");
        assert_eq!(s.show(&out("a", "LG HDR 4K")).system_name, "LG HDR 4K");
        assert_eq!(s.show(&out("b", "Old name")).name, "New name");
        assert_eq!(s.show(&out("gone", "BT-300")).name, "Kitchen");
        s.device("a").name.clear();
        assert_eq!(s.show(&out("a", "x")).name, "LG HDR 4K");
    }

    #[test]
    fn a_limit_only_turns_down() {
        assert_eq!(over_limit(0.8, 0.5), Some(0.5));
        assert_eq!(over_limit(0.5, 0.5), None);
        assert_eq!(over_limit(0.1, 0.5), None);
    }

    #[test]
    fn only_boosted_apps_go_above_full_volume() {
        let mut c = Choice::default();
        c.set_volume(1.5);
        assert_eq!((c.volume, c.gain()), (1.0, 1.0));
        c.boost = true;
        c.set_volume(1.5);
        assert_eq!((c.volume, c.gain()), (1.5, 1.5));
        c.set_volume(7.0);
        assert_eq!(c.gain(), dsp::MAX_BOOST);
        let mut s = State::default();
        assert!(s.shape("app", &c, "a").boost);
        s.device("a").max = Some(0.5);
        let limited = s.shape("app", &c, "a");
        assert!(!limited.boost && limited.gain == 1.0);
        // An app that may be boosted but isn't needs no route, and the permission is still saved.
        let ready = Choice {
            boost: true,
            ..Choice::default()
        };
        assert!(ready.is_plain() && !ready.is_untouched());
    }

    #[test]
    fn an_outputs_equaliser_reaches_the_apps_that_play_there() {
        let mut bands = Bands {
            on: true,
            ..Bands::default()
        };
        bands.db[0] = 90.0;
        let bands = bands.clamped();
        assert_eq!(bands.db[0], 12.0);
        let mut s = State::default();
        s.device("a").eq = bands;
        let plain = Choice::default();
        let count = |s: &State, c: &Choice, uid| s.shape("app", c, uid).filters.len();
        assert_eq!((count(&s, &plain, "a"), count(&s, &plain, "b")), (10, 0));
        // An app's own bands come on top, and flat ones count as nothing.
        let both = Choice {
            eq: bands,
            ..Choice::default()
        };
        assert_eq!(count(&s, &both, "a"), 20);
        assert!(!both.is_plain());
        s.device("a").eq.on = false;
        assert_eq!(count(&s, &plain, "a"), 0);
        // So does a volume for a monitor that has none. Once the monitor has its own, that one counts.
        s.device("c").soft = Some(0.5);
        assert_eq!(s.shape("app", &plain, "c").gain, 0.25);
        assert_eq!(s.shape("app", &plain, "a").gain, 1.0);
        s.volumes.insert("c".into(), 0.8);
        assert_eq!(s.shape("app", &plain, "c").gain, 1.0);
        // A headphone correction works the same way.
        s.device("b").correction = Some(Correction {
            name: "HD 600".into(),
            on: true,
            filters: eq::read_correction("Filter: ON PK Fc 100 Hz Gain -3 dB Q 1").unwrap(),
        });
        assert_eq!((count(&s, &plain, "a"), count(&s, &plain, "b")), (0, 1));
        let text = serde_json::to_string(&s.settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s.settings);
    }

    #[test]
    fn equal_names_get_numbers() {
        let mut v = ["A", "B", "A", "A"].map(|n| Output {
            uid: String::new(),
            name: n.into(),
        });
        number_doubles(&mut v);
        assert_eq!(v.map(|o| o.name), ["A", "B", "A (2)", "A (3)"]);
    }

    #[test]
    fn unchanged_apps_are_left_alone() {
        assert_eq!(need(true, true, false), Need::Nothing);
        assert_eq!(need(true, true, true), Need::Listen);
        assert_eq!(need(true, false, false), Need::Control);
        assert_eq!(need(false, true, false), Need::Control);
        let c = Choice {
            volume: 0.5,
            ..Choice::default()
        };
        assert!(!c.is_plain() && c.gain() == 0.25);
        assert_eq!(Choice { muted: true, ..c }.gain(), 0.0);
    }
}
