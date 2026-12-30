//! The C interface used by the SwiftUI app. The matching header is `include/volumutt.h`.
//!
//! Every function takes the pointer from `vm_start`, which stays valid until `vm_stop`. Strings are UTF-8 and end in zero.

use std::ffi::{CStr, CString, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::mixer::{Command, Mixer};

/// # Safety
/// `p` must be null or a valid C string.
unsafe fn text<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    // SAFETY: promised by the caller.
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

/// # Safety
/// `settings` must be a valid C string: the path of the settings file.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_start(settings: *const c_char) -> *mut Mixer {
    // SAFETY: promised by the caller.
    let path = OsStr::from_bytes(unsafe { CStr::from_ptr(settings) }.to_bytes()).into();
    let report = Box::new(|i, m: &str| eprintln!("route {i}: {m}"));
    Box::into_raw(Box::new(Mixer::start(path, report)))
}

/// Saves the settings and gives all sound back to macOS.
///
/// # Safety
/// `m` must come from `vm_start` and must not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_stop(m: *mut Mixer) {
    // SAFETY: promised by the caller.
    drop(unsafe { Box::from_raw(m) });
}

/// The state of the whole interface as JSON. Free it with `vm_free`.
///
/// # Safety
/// `m` must come from `vm_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_view(m: *const Mixer) -> *mut c_char {
    // SAFETY: promised by the caller.
    let json = unsafe { &*m }.view();
    CString::new(json).unwrap_or_default().into_raw()
}

/// Examines this Mac for `volumutt doctor`. Returns JSON to free with `vm_free`. Needs no mixer.
///
/// # Safety
/// `settings` must be a valid C string: the path of the settings file.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_doctor(settings: *const c_char) -> *mut c_char {
    // SAFETY: promised by the caller.
    let path = Path::new(OsStr::from_bytes(
        unsafe { CStr::from_ptr(settings) }.to_bytes(),
    ));
    let json = serde_json::to_string(&crate::doctor::examine(path)).unwrap_or_default();
    CString::new(json).unwrap_or_default().into_raw()
}

/// # Safety
/// `s` must come from one of the functions here that return text and must not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_free(s: *mut c_char) {
    // SAFETY: promised by the caller.
    drop(unsafe { CString::from_raw(s) });
}

/// # Safety
/// `m` must come from `vm_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_set_visible(m: *const Mixer, visible: bool) {
    // SAFETY: promised by the caller.
    unsafe { &*m }.set_visible(visible);
}

/// # Safety
/// `m` must come from `vm_start` and `app` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_set_volume(m: *const Mixer, app: *const c_char, volume: f32) {
    // SAFETY: promised by the caller.
    if let (m, Some(app)) = unsafe { (&*m, text(app)) } {
        m.set_volume(app, volume);
    }
}

/// # Safety
/// `m` must come from `vm_start` and `app` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_set_muted(m: *const Mixer, app: *const c_char, muted: bool) {
    // SAFETY: promised by the caller.
    if let (m, Some(app)) = unsafe { (&*m, text(app)) } {
        m.set_muted(app, muted);
    }
}

/// `uid` is one of the outputs from `vm_view`, or null to follow the Mac's default.
///
/// # Safety
/// `m` must come from `vm_start`, `app` must be a valid C string, and `uid` a valid C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_set_output(m: *const Mixer, app: *const c_char, uid: *const c_char) {
    // SAFETY: promised by the caller.
    if let (m, Some(app), uid) = unsafe { (&*m, text(app), text(uid)) } {
        m.set_output(app, uid);
    }
}

/// Any other change, as the JSON of a `mixer::Command`. Returns null, or what went wrong as text to free with `vm_free`.
///
/// # Safety
/// `m` must come from `vm_start` and `json` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_command(m: *const Mixer, json: *const c_char) -> *mut c_char {
    // SAFETY: promised by the caller.
    let (m, json) = unsafe { (&*m, text(json)) };
    let c = serde_json::from_str::<Command>(json.unwrap_or_default());
    match c.map_err(|e| e.to_string()).and_then(|c| m.command(c)) {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => CString::new(e).unwrap_or_default().into_raw(),
    }
}

/// Forgets what the user chose for this app.
///
/// # Safety
/// `m` must come from `vm_start` and `app` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vm_reset(m: *const Mixer, app: *const c_char) {
    // SAFETY: promised by the caller.
    if let (m, Some(app)) = unsafe { (&*m, text(app)) } {
        m.reset(app);
    }
}
