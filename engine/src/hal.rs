//! Everything that talks to Core Audio. All `unsafe` calls to macOS live here, behind types that clean up on drop.

use std::ffi::{CStr, c_void};
use std::fmt;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::*};

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::sel;
use objc2_core_audio::*;
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use crate::dsp::OutBuf;

pub type Id = AudioObjectID;

#[derive(Debug, Clone)]
pub struct Error {
    pub what: &'static str,
    pub code: i32,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.code.to_be_bytes();
        if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
            write!(f, "{} failed: '{}'", self.what, String::from_utf8_lossy(&b))
        } else {
            write!(f, "{} failed: {}", self.what, self.code)
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

fn ok(code: i32, what: &'static str) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error { what, code })
    }
}

// --- Properties ---------------------------------------------------------------------------------------------------

const SYSTEM: Id = kAudioObjectSystemObject as Id;

fn addr(sel: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: sel,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Reads a list of plain values. `T` must be a type Core Audio fills completely (integers, floats, C structs of them).
fn get_vec<T: Copy>(id: Id, sel: u32, scope: u32) -> Result<Vec<T>> {
    let a = addr(sel, scope);
    let mut size = 0u32;
    // SAFETY: all pointers are valid for the call. The buffer has room for `size` bytes and only the part that Core
    // Audio reports as written is exposed.
    unsafe {
        ok(
            AudioObjectGetPropertyDataSize(
                id,
                NonNull::from(&a),
                0,
                ptr::null(),
                NonNull::from(&mut size),
            ),
            "reading a property size",
        )?;
        let mut v: Vec<T> = Vec::with_capacity(size as usize / size_of::<T>());
        size = (v.capacity().min(size as usize / size_of::<T>()) * size_of::<T>()) as u32;
        if size == 0 {
            return Ok(v);
        }
        let p = NonNull::new_unchecked(v.as_mut_ptr().cast::<c_void>());
        ok(
            AudioObjectGetPropertyData(
                id,
                NonNull::from(&a),
                0,
                ptr::null(),
                NonNull::from(&mut size),
                p,
            ),
            "reading a property",
        )?;
        v.set_len(size as usize / size_of::<T>());
        Ok(v)
    }
}

fn get<T: Copy>(id: Id, sel: u32, scope: u32) -> Result<T> {
    get_vec(id, sel, scope)?.first().copied().ok_or(Error {
        what: "reading an empty property",
        code: 0,
    })
}

fn get_string(id: Id, sel: u32) -> Result<String> {
    let p: *mut NSString = get(id, sel, kAudioObjectPropertyScopeGlobal)?;
    // SAFETY: these properties return a CFString (the same type as NSString) that the caller must release.
    let s = unsafe { Retained::from_raw(p) };
    // Converting makes a temporary object. Our threads have no pool of their own, so without this one it would leak.
    Ok(autoreleasepool(|_| {
        s.map(|s| s.to_string()).unwrap_or_default()
    }))
}

/// Sets a plain 4-byte value.
fn set<T: Copy>(id: Id, sel: u32, scope: u32, value: T) -> Result<()> {
    const { assert!(size_of::<T>() == 4) };
    let a = addr(sel, scope);
    // SAFETY: `value` is alive during the call and the size matches.
    let r = unsafe {
        AudioObjectSetPropertyData(
            id,
            NonNull::from(&a),
            0,
            ptr::null(),
            4,
            NonNull::from(&value).cast(),
        )
    };
    ok(r, "setting a property")
}

// --- Devices and processes ----------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: Id,
    pub uid: String,
    pub name: String,
    pub rate: f64,
    pub out_channels: usize,
    pub transport: String,
}

fn output_channels(id: Id) -> usize {
    let streams: Vec<Id> = get_vec(
        id,
        kAudioDevicePropertyStreams,
        kAudioObjectPropertyScopeOutput,
    )
    .unwrap_or_default();
    streams
        .iter()
        .filter_map(|s| {
            get::<AudioStreamBasicDescription>(
                *s,
                kAudioStreamPropertyVirtualFormat,
                kAudioObjectPropertyScopeGlobal,
            )
            .ok()
        })
        .map(|f| f.mChannelsPerFrame as usize)
        .sum()
}

pub fn device(id: Id) -> Result<Device> {
    let g = kAudioObjectPropertyScopeGlobal;
    let t: u32 = get(id, kAudioDevicePropertyTransportType, g).unwrap_or(0);
    Ok(Device {
        id,
        uid: get_string(id, kAudioDevicePropertyDeviceUID)?,
        name: get_string(id, kAudioObjectPropertyName).unwrap_or_default(),
        rate: get(id, kAudioDevicePropertyNominalSampleRate, g)?,
        out_channels: output_channels(id),
        transport: String::from_utf8_lossy(&t.to_be_bytes()).trim().to_string(),
    })
}

/// Devices that can play sound, leaving out private aggregates such as our own.
pub fn output_devices() -> Vec<Device> {
    let ids: Vec<Id> = get_vec(
        SYSTEM,
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or_default();
    ids.into_iter()
        .filter_map(|d| device(d).ok())
        .filter(|d| d.out_channels > 0 && !d.uid.starts_with(AGGREGATE_PREFIX))
        .collect()
}

pub fn default_output() -> Result<Device> {
    device(get(
        SYSTEM,
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
    )?)
}

/// `kAudioHardwareServiceDeviceProperty_VirtualMainVolume`: the volume that the Mac's volume keys change.
const MAIN_VOLUME: u32 = u32::from_be_bytes(*b"vmvc");

/// The device's own volume from 0 to 1. `None` when it has none that can be set, like most monitors.
pub fn volume(id: Id) -> Option<f32> {
    settable(id, MAIN_VOLUME, kAudioObjectPropertyScopeOutput)
}

/// The value of a property that can be changed, or `None`.
fn settable<T: Copy>(id: Id, sel: u32, scope: u32) -> Option<T> {
    let a = addr(sel, scope);
    let mut can = 0u8;
    // SAFETY: both pointers are valid for the call, and `can` has the size of a macOS Boolean.
    let r =
        unsafe { AudioObjectIsPropertySettable(id, NonNull::from(&a), NonNull::from(&mut can)) };
    if r != 0 || can == 0 {
        return None;
    }
    get(id, sel, scope).ok()
}

pub fn set_volume(id: Id, volume: f32) -> Result<()> {
    set(
        id,
        MAIN_VOLUME,
        kAudioObjectPropertyScopeOutput,
        crate::dsp::clamp(volume),
    )
}

/// A device that records.
#[derive(Debug, Clone, PartialEq)]
pub struct Microphone {
    pub id: Id,
    pub uid: String,
    pub name: String,
}

pub fn microphones() -> Vec<Microphone> {
    let g = kAudioObjectPropertyScopeGlobal;
    let ids: Vec<Id> = get_vec(SYSTEM, kAudioHardwarePropertyDevices, g).unwrap_or_default();
    ids.into_iter()
        .filter(|id| {
            let s = get_vec::<Id>(
                *id,
                kAudioDevicePropertyStreams,
                kAudioObjectPropertyScopeInput,
            );
            s.is_ok_and(|s| !s.is_empty())
        })
        .filter_map(|id| {
            Some(Microphone {
                id,
                uid: get_string(id, kAudioDevicePropertyDeviceUID).ok()?,
                name: get_string(id, kAudioObjectPropertyName).unwrap_or_default(),
            })
        })
        .filter(|m| !m.uid.starts_with(AGGREGATE_PREFIX))
        .collect()
}

/// How a microphone was before we silenced it, to put it back later.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Before {
    /// It has a mute switch, which was off.
    Unmuted,
    /// It has no mute switch, so its volume went to zero. This was the volume.
    Volume(f32),
}

impl Microphone {
    /// Silences it for every app. `None` when it is silent already, or has neither a mute switch nor a volume.
    pub fn silence(&self) -> Option<Before> {
        let scope = kAudioObjectPropertyScopeInput;
        if let Some(m) = settable::<u32>(self.id, kAudioDevicePropertyMute, scope) {
            if m == 0 && set(self.id, kAudioDevicePropertyMute, scope, 1u32).is_ok() {
                return Some(Before::Unmuted);
            }
            return None;
        }
        let v = settable::<f32>(self.id, MAIN_VOLUME, scope).filter(|v| *v > 0.0)?;
        set(self.id, MAIN_VOLUME, scope, 0f32).ok()?;
        Some(Before::Volume(v))
    }

    pub fn restore(&self, before: Before) -> Result<()> {
        let scope = kAudioObjectPropertyScopeInput;
        match before {
            Before::Unmuted => set(self.id, kAudioDevicePropertyMute, scope, 0u32),
            Before::Volume(v) => set(self.id, MAIN_VOLUME, scope, v),
        }
    }

    pub fn is_silent(&self) -> bool {
        let scope = kAudioObjectPropertyScopeInput;
        get::<u32>(self.id, kAudioDevicePropertyMute, scope).is_ok_and(|m| m != 0)
            || get::<f32>(self.id, MAIN_VOLUME, scope).is_ok_and(|v| v <= 0.0)
    }
}

#[derive(Debug, Clone)]
pub struct Process {
    pub id: Id,
    pub pid: i32,
    pub bundle: String,
    pub playing: bool,
    /// Uses a microphone or another input.
    pub recording: bool,
}

pub fn processes() -> Vec<Process> {
    let g = kAudioObjectPropertyScopeGlobal;
    let ids: Vec<Id> =
        get_vec(SYSTEM, kAudioHardwarePropertyProcessObjectList, g).unwrap_or_default();
    ids.into_iter()
        .filter_map(|id| {
            Some(Process {
                id,
                pid: get(id, kAudioProcessPropertyPID, g).ok()?,
                bundle: get_string(id, kAudioProcessPropertyBundleID).unwrap_or_default(),
                playing: get::<u32>(id, kAudioProcessPropertyIsRunningOutput, g).unwrap_or(0) != 0,
                recording: get::<u32>(id, kAudioProcessPropertyIsRunningInput, g).unwrap_or(0) != 0,
            })
        })
        .collect()
}

/// Tells macOS that sound running in this process must not keep the Mac awake. The app that is playing still does.
pub fn allow_sleep() -> Result<()> {
    set(
        SYSTEM,
        kAudioHardwarePropertySleepingIsAllowed,
        kAudioObjectPropertyScopeGlobal,
        1u32,
    )
}

// --- Change notifications -----------------------------------------------------------------------------------------

/// Calls `f` on a Core Audio thread each time a property changes. Stops on drop.
pub struct Listener {
    id: Id,
    addr: AudioObjectPropertyAddress,
    // Kept alive for good: Core Audio may still be inside the callback when the listener is removed.
    ctx: &'static ListenerFn,
}
type ListenerFn = Box<dyn Fn() + Send + Sync>;

unsafe extern "C-unwind" fn on_change(
    _: Id,
    _: u32,
    _: NonNull<AudioObjectPropertyAddress>,
    ctx: *mut c_void,
) -> i32 {
    // SAFETY: `ctx` is the leaked closure passed at registration.
    let f = unsafe { &*ctx.cast::<ListenerFn>() };
    f();
    0
}

impl Listener {
    pub fn new(id: Id, sel: u32, f: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::scoped(id, sel, kAudioObjectPropertyScopeGlobal, f)
    }

    /// Calls `f` when the device's own volume changes.
    pub fn volume(id: Id, f: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::scoped(id, MAIN_VOLUME, kAudioObjectPropertyScopeOutput, f)
    }

    fn scoped(id: Id, sel: u32, scope: u32, f: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let a = addr(sel, scope);
        let ctx: &'static ListenerFn = Box::leak(Box::new(Box::new(f) as ListenerFn));
        // SAFETY: `ctx` is never freed.
        let r = unsafe {
            AudioObjectAddPropertyListener(
                id,
                NonNull::from(&a),
                Some(on_change),
                ptr::from_ref(ctx).cast_mut().cast(),
            )
        };
        ok(r, "listening for changes")?;
        Ok(Self { id, addr: a, ctx })
    }

    pub fn system(sel: u32, f: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::new(SYSTEM, sel, f)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: same arguments as the registration. An error only means the object is already gone.
        unsafe {
            AudioObjectRemovePropertyListener(
                self.id,
                NonNull::from(&self.addr),
                Some(on_change),
                ptr::from_ref(self.ctx).cast_mut().cast(),
            );
        }
    }
}

// --- Tap ----------------------------------------------------------------------------------------------------------

/// Captures the sound of some processes. Private to us, and removed on drop.
pub struct Tap {
    id: Id,
    pub uid: String,
}

impl Tap {
    /// A stereo mix of everything these processes play. With `mute`, their sound no longer reaches a speaker directly.
    pub fn stereo(processes: &[Id], mute: bool) -> Result<Self> {
        let list = ids_array(processes);
        // SAFETY: plain initialiser with an array of process object ids.
        let d = unsafe {
            CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &list)
        };
        Self::create(&d, mute)
    }

    /// Mutes apps by bundle id, including apps that open later, so nothing plays before a route takes over. Captures
    /// nothing by itself. `None` before macOS 26, which can't do this.
    pub fn hush(bundles: &[String]) -> Option<Result<Self>> {
        // SAFETY: plain initialiser with an empty array. The setters are only called where macOS has them.
        let d = unsafe {
            CATapDescription::initStereoMixdownOfProcesses(
                CATapDescription::alloc(),
                &ids_array(&[]),
            )
        };
        if !d.respondsToSelector(sel!(setBundleIDs:)) {
            return None;
        }
        let list: Vec<_> = bundles.iter().map(|b| NSString::from_str(b)).collect();
        unsafe {
            d.setBundleIDs(&NSArray::from_retained_slice(&list));
            d.setProcessRestoreEnabled(true);
        }
        Some(Self::create(&d, true))
    }

    /// Only what these processes play on one device.
    pub fn on_device(processes: &[Id], device_uid: &str) -> Result<Self> {
        let list = ids_array(processes);
        // SAFETY: as above, for the first output stream of the device.
        let d = unsafe {
            CATapDescription::initWithProcesses_andDeviceUID_withStream(
                CATapDescription::alloc(),
                &list,
                &NSString::from_str(device_uid),
                0,
            )
        };
        Self::create(&d, false)
    }

    fn create(d: &CATapDescription, mute: bool) -> Result<Self> {
        let mut id = 0;
        // SAFETY: `d` is a valid description and `id` a valid place for the result.
        unsafe {
            d.setName(&NSString::from_str("Volumutt"));
            // Must stay private. macOS keeps a non-private tap, and its muting, after its owner is killed.
            d.setPrivate(true);
            d.setMuteBehavior(if mute {
                CATapMuteBehavior::Muted
            } else {
                CATapMuteBehavior::Unmuted
            });
            ok(
                AudioHardwareCreateProcessTap(Some(d), &mut id),
                "creating a tap",
            )?;
        }
        let mut t = Self {
            id,
            uid: String::new(),
        };
        t.uid = get_string(id, kAudioTapPropertyUID)?;
        Ok(t)
    }

    pub fn format(&self) -> Result<AudioStreamBasicDescription> {
        get(
            self.id,
            kAudioTapPropertyFormat,
            kAudioObjectPropertyScopeGlobal,
        )
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: we own the tap.
        unsafe { AudioHardwareDestroyProcessTap(self.id) };
    }
}

fn ids_array(ids: &[Id]) -> Retained<NSArray<NSNumber>> {
    let v: Vec<_> = ids.iter().map(|i| NSNumber::new_u32(*i)).collect();
    NSArray::from_retained_slice(&v)
}

// --- Aggregate device ---------------------------------------------------------------------------------------------

const AGGREGATE_PREFIX: &str = "volumutt-private-";
static NEXT_AGGREGATE: AtomicU64 = AtomicU64::new(0);

/// A private device that joins one output device (the clock) with one tap. Removed on drop.
pub struct Aggregate {
    pub id: Id,
    _tap: Tap,
}

fn dict(items: Vec<(&CStr, Retained<AnyObject>)>) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<_> = items
        .iter()
        .map(|(k, _)| NSString::from_str(&k.to_string_lossy()))
        .collect();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let vals: Vec<_> = items.into_iter().map(|(_, v)| v).collect();
    NSDictionary::from_retained_objects(&keys, &vals)
}

impl Aggregate {
    pub fn new(output: &Device, tap: Tap) -> Result<Self> {
        let s = |v: &str| Retained::into_super(Retained::into_super(NSString::from_str(v)));
        let n = |v: u32| {
            Retained::into_super(Retained::into_super(Retained::into_super(
                NSNumber::new_u32(v),
            )))
        };
        let list = |d: Retained<NSDictionary<NSString, AnyObject>>| -> Retained<AnyObject> {
            // SAFETY: an array is an object; the element type is only forgotten.
            unsafe { Retained::cast_unchecked(NSArray::from_retained_slice(&[d])) }
        };
        let uid = format!(
            "{AGGREGATE_PREFIX}{}-{}",
            std::process::id(),
            NEXT_AGGREGATE.fetch_add(1, Relaxed)
        );
        let sub_device = dict(vec![
            (kAudioSubDeviceUIDKey, s(&output.uid)),
            (kAudioSubDeviceDriftCompensationKey, n(0)),
        ]);
        let sub_tap = dict(vec![
            (kAudioSubTapUIDKey, s(&tap.uid)),
            (kAudioSubTapDriftCompensationKey, n(1)),
        ]);
        let d = dict(vec![
            (kAudioAggregateDeviceNameKey, s("Volumutt private")),
            (kAudioAggregateDeviceUIDKey, s(&uid)),
            (kAudioAggregateDeviceMainSubDeviceKey, s(&output.uid)),
            (kAudioAggregateDeviceIsPrivateKey, n(1)),
            (kAudioAggregateDeviceIsStackedKey, n(0)),
            (kAudioAggregateDeviceTapAutoStartKey, n(0)),
            (kAudioAggregateDeviceSubDeviceListKey, list(sub_device)),
            (kAudioAggregateDeviceTapListKey, list(sub_tap)),
        ]);
        let mut id = 0;
        // SAFETY: NSDictionary and CFDictionary are the same type to macOS ("toll-free bridged").
        unsafe {
            let cf = &*Retained::as_ptr(&d).cast::<CFDictionary>();
            ok(
                AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut id)),
                "creating the private device",
            )?;
        }
        Ok(Self { id, _tap: tap })
    }

    pub fn rate(&self) -> Result<f64> {
        get(
            self.id,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        // SAFETY: we own the device. The tap is dropped after it.
        unsafe { AudioHardwareDestroyAggregateDevice(self.id) };
    }
}

// --- Audio callback -----------------------------------------------------------------------------------------------

/// Counters written by the audio thread.
#[derive(Default)]
pub struct IoStats {
    pub callbacks: AtomicU64,
    /// Times the device's sample counter jumped, meaning a cycle was skipped.
    pub jumps: AtomicU64,
    /// Overload reports from Core Audio.
    pub overloads: AtomicU64,
    /// Longest callback, in nanoseconds.
    pub longest_ns: AtomicU64,
    /// (host seconds, sample time) of the first and latest cycle.
    pub first: crate::rt::Snapshot,
    pub latest: crate::rt::Snapshot,
    /// (input age, output lead) in seconds.
    pub latency: crate::rt::Snapshot,
}

impl IoStats {
    /// How far the device's clock is from nominal, in parts per million.
    pub fn clock_ppm(&self, rate: f64) -> Option<f64> {
        let ((h0, s0), (h1, s1)) = (self.first.load()?, self.latest.load()?);
        (h1 - h0 > 1.0).then(|| ((s1 - s0) / (h1 - h0) / rate - 1.0) * 1e6)
    }
}

/// One cycle, as seen by a callback.
pub struct Io<'a> {
    input: &'a AudioBufferList,
    output: *mut AudioBufferList,
    /// Host time in seconds of the first input and output sample.
    pub in_time: f64,
    pub out_time: f64,
}

impl<'a> Io<'a> {
    /// The last input buffer (in our private devices, the tap) and its channel count.
    pub fn tap_input(&self) -> (&'a [f32], usize) {
        let n = self.input.mNumberBuffers as usize;
        if n == 0 {
            return (&[], 1);
        }
        // SAFETY: Core Audio passes `mNumberBuffers` buffers after the header. Callback data is always 32-bit float.
        unsafe {
            let b = &*self.input.mBuffers.as_ptr().add(n - 1);
            if b.mData.is_null() {
                return (&[], 1);
            }
            (
                std::slice::from_raw_parts(b.mData.cast(), b.mDataByteSize as usize / 4),
                b.mNumberChannels as usize,
            )
        }
    }

    pub fn out_channels(&mut self) -> usize {
        self.outputs().map(|b| b.channels).sum()
    }

    pub fn outputs(&mut self) -> impl Iterator<Item = OutBuf<'_>> {
        let list = self.output;
        // SAFETY: as for the input. The buffers don't overlap, and `&mut self` keeps them borrowed only once.
        let n = if list.is_null() {
            0
        } else {
            unsafe { (*list).mNumberBuffers as usize }
        };
        (0..n).filter_map(move |i| unsafe {
            let b = &mut *(*list).mBuffers.as_mut_ptr().add(i);
            (!b.mData.is_null()).then(|| OutBuf {
                channels: b.mNumberChannels as usize,
                data: std::slice::from_raw_parts_mut(b.mData.cast(), b.mDataByteSize as usize / 4),
            })
        })
    }
}

struct Ctx<F> {
    f: F,
    stats: Arc<IoStats>,
    ticks: f64,
    next_sample: f64,
}

/// A running or stopped audio callback on a device. Stopped and removed on drop.
pub struct IoProc {
    dev: Id,
    proc_id: AudioDeviceIOProcID,
    ctx: *mut c_void,
    free: unsafe fn(*mut c_void),
    pub stats: Arc<IoStats>,
    _overload: Option<Listener>,
}
// SAFETY: `ctx` is only touched by the audio thread until the callback is removed, and its contents are `Send`.
unsafe impl Send for IoProc {}

fn seconds_per_tick() -> f64 {
    // SAFETY: no arguments, always succeeds.
    1.0 / unsafe { AudioGetHostClockFrequency() }
}

/// Host clock in seconds. Stops while the Mac sleeps.
pub fn host_now() -> f64 {
    // SAFETY: no arguments, always succeeds.
    unsafe { AudioGetCurrentHostTime() as f64 * seconds_per_tick() }
}

unsafe extern "C-unwind" fn trampoline<F: FnMut(&mut Io)>(
    _: Id,
    _: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    in_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    out_time: NonNull<AudioTimeStamp>,
    ctx: *mut c_void,
) -> i32 {
    // SAFETY: `ctx` is the box made in `IoProc::new`, used by one callback at a time.
    let ctx = unsafe { &mut *ctx.cast::<Ctx<F>>() };
    crate::rt::guard(|| {
        // SAFETY: Core Audio keeps these valid during the callback.
        let (it, ot) = unsafe { (in_time.as_ref(), out_time.as_ref()) };
        let begin = unsafe { AudioGetCurrentHostTime() };
        let mut io = Io {
            input: unsafe { &*input.as_ptr() },
            output: output.as_ptr(),
            in_time: it.mHostTime as f64 * ctx.ticks,
            out_time: ot.mHostTime as f64 * ctx.ticks,
        };
        let (buf, ch) = io.tap_input();
        let mut frames = buf.len() / ch.max(1);
        if let Some(o) = io.outputs().next() {
            frames = o.data.len() / o.channels.max(1);
        }
        (ctx.f)(&mut io);
        let s = &ctx.stats;
        let t = if ot.mFlags.contains(AudioTimeStampFlags::SampleTimeValid) {
            ot
        } else {
            it
        };
        let host = t.mHostTime as f64 * ctx.ticks;
        if s.callbacks.fetch_add(1, Relaxed) == 0 {
            s.first.store(host, t.mSampleTime);
        } else if (t.mSampleTime - ctx.next_sample).abs() > 0.5 {
            s.jumps.fetch_add(1, Relaxed);
        }
        ctx.next_sample = t.mSampleTime + frames as f64;
        s.latest.store(host, t.mSampleTime);
        let now = begin as f64 * ctx.ticks;
        s.latency.store(now - io.in_time, io.out_time - now);
        let took = (unsafe { AudioGetCurrentHostTime() } - begin) as f64 * ctx.ticks * 1e9;
        s.longest_ns.fetch_max(took as u64, Relaxed);
    });
    0
}

unsafe fn free_ctx<F>(p: *mut c_void) {
    // SAFETY: `p` came from `Box::into_raw` with this type and the callback is gone.
    drop(unsafe { Box::from_raw(p.cast::<Ctx<F>>()) });
}

impl IoProc {
    /// Registers `f`, which must not allocate, lock or block. Call [`start`](Self::start) to run it.
    pub fn new<F: FnMut(&mut Io) + Send + 'static>(dev: Id, f: F) -> Result<Self> {
        let stats = Arc::new(IoStats::default());
        let ctx = Box::into_raw(Box::new(Ctx {
            f,
            stats: stats.clone(),
            ticks: seconds_per_tick(),
            next_sample: 0.0,
        }))
        .cast();
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: `ctx` lives until the callback is destroyed in `drop`.
        let r = unsafe {
            AudioDeviceCreateIOProcID(dev, Some(trampoline::<F>), ctx, NonNull::from(&mut proc_id))
        };
        if let Err(e) = ok(r, "adding the audio callback") {
            // SAFETY: never registered.
            unsafe { free_ctx::<F>(ctx) };
            return Err(e);
        }
        let s = stats.clone();
        let overload = Listener::new(dev, kAudioDeviceProcessorOverload, move || {
            s.overloads.fetch_add(1, Relaxed);
        })
        .ok();
        Ok(Self {
            dev,
            proc_id,
            ctx,
            free: free_ctx::<F>,
            stats,
            _overload: overload,
        })
    }

    pub fn start(&self) -> Result<()> {
        // SAFETY: a registered callback.
        ok(
            unsafe { AudioDeviceStart(self.dev, self.proc_id) },
            "starting audio",
        )
    }

    pub fn stop(&self) {
        // SAFETY: a registered callback. An error means it is already stopped or the device is gone.
        unsafe { AudioDeviceStop(self.dev, self.proc_id) };
    }
}

impl Drop for IoProc {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: Core Audio does not call the callback after it is destroyed, so its context can be freed.
        unsafe {
            AudioDeviceDestroyIOProcID(self.dev, self.proc_id);
            (self.free)(self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn footprint() -> u64 {
        // SAFETY: fills a plain struct of the size it expects.
        unsafe {
            let mut m: libc::rusage_info_v4 = std::mem::zeroed();
            libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut m).cast());
            m.ri_phys_footprint
        }
    }

    /// The supervisor asks these questions four times a second for as long as the app runs.
    #[test]
    fn polling_core_audio_does_not_leak() {
        let poll = |n: usize| {
            for _ in 0..n {
                processes();
                output_devices();
                let _ = default_output();
            }
        };
        poll(200);
        // Devices coming and going make Core Audio's own memory jump once in a while. A leak grows in every round.
        let rounds = [(); 3].map(|()| {
            let before = footprint();
            poll(400);
            footprint().saturating_sub(before)
        });
        println!("grew by {rounds:?} bytes");
        assert!(
            rounds.iter().any(|r| *r < 20_000),
            "grew by {rounds:?} bytes"
        );
    }
}
