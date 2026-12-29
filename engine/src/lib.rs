pub mod dsp;
pub mod engine;
pub mod hal;
pub mod rt;
pub mod tone;

#[cfg(any(test, feature = "rt-audit"))]
#[global_allocator]
static ALLOC: rt::AuditAlloc = rt::AuditAlloc;
