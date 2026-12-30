//! Finds the app that a playing process belongs to. Browsers play sound from helper processes, and people think in apps.

use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::sync::{Arc, LazyLock, Mutex};

use objc2::rc::autoreleasepool;
use objc2_foundation::{NSBundle, NSString};

use crate::hal::Process;

#[derive(Debug, PartialEq)]
pub struct Owner {
    /// The bundle id, or the path for an app without one.
    pub id: String,
    pub name: String,
    pub path: String,
}

type Cache = HashMap<i32, Option<Arc<Owner>>>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// The app this process belongs to. `None` for system services and command-line tools without an app behind them.
pub fn owner(pid: i32) -> Option<Arc<Owner>> {
    let mut c = CACHE.lock().unwrap();
    c.entry(pid).or_insert_with(|| look_up(pid)).clone()
}

/// Forgets processes that are gone, because macOS reuses their numbers.
pub fn forget_all_but(live: &[Process]) {
    let mut c = CACHE.lock().unwrap();
    c.retain(|pid, _| live.iter().any(|p| p.pid == *pid));
}

fn look_up(pid: i32) -> Option<Arc<Owner>> {
    let path = app_path(&executable(pid)?).or_else(|| app_path(&executable(responsible(pid)?)?))?;
    let id = autoreleasepool(|_| {
        let b = NSBundle::bundleWithPath(&NSString::from_str(&path))?;
        b.bundleIdentifier().map(|s| s.to_string())
    });
    let file = path.rsplit('/').next().unwrap_or(&path);
    Some(Arc::new(Owner {
        id: id.unwrap_or_else(|| path.clone()),
        name: file.trim_end_matches(".app").to_string(),
        path,
    }))
}

/// The outermost `.app` in a path: a helper inside Google Chrome counts as Google Chrome.
fn app_path(executable: &str) -> Option<String> {
    let end = executable.find(".app/")? + 4;
    Some(executable[..end].to_string())
}

fn executable(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as large as we say.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
    String::from_utf8(buf[..n].to_vec()).ok()
}

/// The process macOS holds responsible for this one. Safari's sound comes from a system service that only this links to
/// Safari. The function is not in Apple's public headers, so it is looked up by name and may be missing.
fn responsible(pid: i32) -> Option<i32> {
    const NAME: &CStr = c"responsibility_get_pid_responsible_for_pid";
    // SAFETY: the symbol, where it exists, is a C function that takes and returns a pid.
    let r = unsafe {
        let f = libc::dlsym(libc::RTLD_DEFAULT, NAME.as_ptr());
        if f.is_null() {
            return None;
        }
        std::mem::transmute::<*mut c_void, unsafe extern "C" fn(i32) -> i32>(f)(pid)
    };
    (r > 0 && r != pid).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_belong_to_the_outer_app() {
        let p = "/Applications/A B.app/Contents/Frameworks/X.framework/Helpers/A B Helper.app/Contents/MacOS/h";
        assert_eq!(app_path(p).as_deref(), Some("/Applications/A B.app"));
        assert_eq!(app_path("/usr/sbin/coreaudiod"), None);
    }

    /// People see one browser, whichever helper makes the sound.
    #[test]
    fn a_browser_is_one_app() {
        let in_app =
            |app: &str, inner: &str| app_path(&format!("/Applications/{app}/Contents/{inner}"));
        for (app, inner) in [
            (
                "Google Chrome.app",
                "Frameworks/Google Chrome Framework.framework/Versions/140.0/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper",
            ),
            (
                "Firefox.app",
                "MacOS/media-plugin-helper.app/Contents/MacOS/Firefox Media Plugin Helper",
            ),
            (
                "Firefox.app",
                "MacOS/plugin-container.app/Contents/MacOS/plugin-container",
            ),
            (
                "Opera.app",
                "Frameworks/Opera Framework.framework/Versions/A/Helpers/Opera Helper (Renderer).app/Contents/MacOS/Opera Helper (Renderer)",
            ),
        ] {
            assert_eq!(in_app(app, inner), Some(format!("/Applications/{app}")));
        }
        // Safari's helper has no app in its path. `look_up` then asks macOS which app is responsible for it.
        let webkit = "/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.GPU.xpc/Contents/MacOS/com.apple.WebKit.GPU";
        assert_eq!(app_path(webkit), None);
    }
}
