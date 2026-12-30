//! Tools for the real-time audio thread: an allocation counter and a small lock-free snapshot.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*, fence};

thread_local!(static ON_AUDIO_THREAD: Cell<bool> = const { Cell::new(false) });
static RT_ALLOCS: AtomicU64 = AtomicU64::new(0);

/// Global allocator that counts calls made while [`guard`] is active on the calling thread.
pub struct AuditAlloc;

fn note() {
    if ON_AUDIO_THREAD.try_with(Cell::get).unwrap_or(false) {
        RT_ALLOCS.fetch_add(1, Relaxed);
    }
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for AuditAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        note();
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note();
        unsafe { System.realloc(p, l, n) }
    }
}

/// Runs `f` with allocation counting on for this thread.
pub fn guard<R>(f: impl FnOnce() -> R) -> R {
    if cfg!(any(test, feature = "rt-audit")) {
        ON_AUDIO_THREAD.with(|c| c.set(true));
        let r = f();
        ON_AUDIO_THREAD.with(|c| c.set(false));
        r
    } else {
        f()
    }
}

/// Allocations and frees seen on audio threads so far. Always 0 without the `rt-audit` feature.
pub fn allocs() -> u64 {
    RT_ALLOCS.load(Relaxed)
}

/// A pair of numbers written by one thread and read by others without locks (a sequence lock).
#[derive(Default)]
pub struct Snapshot {
    seq: AtomicU64,
    a: AtomicU64,
    b: AtomicU64,
}

impl Snapshot {
    pub fn store(&self, a: f64, b: f64) {
        let s = self.seq.load(Relaxed);
        self.seq.store(s + 1, Relaxed);
        fence(Release);
        self.a.store(a.to_bits(), Relaxed);
        self.b.store(b.to_bits(), Relaxed);
        self.seq.store(s + 2, Release);
    }

    /// `None` until the first store.
    pub fn load(&self) -> Option<(f64, f64)> {
        loop {
            let s = self.seq.load(Acquire);
            if s == 0 {
                return None;
            }
            if s.is_multiple_of(2) {
                let v = (self.a.load(Relaxed), self.b.load(Relaxed));
                fence(Acquire);
                if self.seq.load(Relaxed) == s {
                    return Some((f64::from_bits(v.0), f64::from_bits(v.1)));
                }
            }
            std::hint::spin_loop();
        }
    }
}

/// A small table of numbers written by one thread. The audio thread picks up a new version when one is complete, and never
/// waits for it.
pub struct Table<const N: usize> {
    /// Odd while the table is being written.
    seq: AtomicU32,
    words: [AtomicU32; N],
}

impl<const N: usize> Default for Table<N> {
    fn default() -> Self {
        Self {
            seq: AtomicU32::new(0),
            words: [const { AtomicU32::new(0) }; N],
        }
    }
}

impl<const N: usize> Table<N> {
    /// Call from one thread at a time.
    pub fn store(&self, v: &[f32; N]) {
        let s = self.seq.load(Relaxed);
        self.seq.store(s.wrapping_add(1), Relaxed);
        fence(Release);
        for (w, v) in self.words.iter().zip(v) {
            w.store(v.to_bits(), Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Release);
    }

    /// Copies the table to `into` if there is a complete version other than `seen`. If one is just being written, the next
    /// call gets it.
    pub fn load_new(&self, seen: &mut u32, into: &mut [f32; N]) -> bool {
        let s = self.seq.load(Acquire);
        if s == *seen || s % 2 == 1 {
            return false;
        }
        let mut new = [0.0; N];
        for (n, w) in new.iter_mut().zip(&self.words) {
            *n = f32::from_bits(w.load(Relaxed));
        }
        fence(Acquire);
        if self.seq.load(Relaxed) != s {
            return false;
        }
        *into = new;
        *seen = s;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_only_ever_read_whole() {
        let t = std::sync::Arc::new(Table::<64>::default());
        let w = t.clone();
        let writer = std::thread::spawn(move || (1..20_000).for_each(|i| w.store(&[i as f32; 64])));
        let (mut seen, mut v, mut last) = (0, [0.0; 64], 0.0);
        while last < 19_999.0 {
            if t.load_new(&mut seen, &mut v) {
                assert!(v.iter().all(|x| *x == v[0]) && v[0] > last);
                last = v[0];
            }
        }
        writer.join().unwrap();
        assert!(!t.load_new(&mut seen, &mut v));
    }
}
