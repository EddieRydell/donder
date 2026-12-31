//! Reclaim idle allocator pages after large one-off memory bursts (project
//! opens, parallel usage scans, deferred sequence loads, and audio decodes).

use std::sync::OnceLock;

static RECLAIM_HOOK: OnceLock<fn()> = OnceLock::new();

pub(crate) fn set_reclaim_hook(hook: fn()) {
    let _ = RECLAIM_HOOK.set(hook);
}

/// Return idle allocator pages on the current thread and across Rayon's worker
/// pool to the OS. No-op when no hook is registered (e.g. under unit tests).
pub(crate) fn reclaim_allocator_memory() {
    if let Some(hook) = RECLAIM_HOOK.get() {
        hook();
    }
}
