//! Flash operations temporarily disable the cache shared by both CPUs.
//! Only the network core initiates a pause. No shared lock may be held
//! by the rendering core while it waits in instruction RAM.
use core::sync::atomic::{AtomicU32, Ordering};

const RUNNING: u32 = 0;
const REQUESTED: u32 = 1;
const PARKED: u32 = 2;
static STATE: AtomicU32 = AtomicU32::new(RUNNING);

/// Core 0 only. Keep the storage operation synchronous so nothing on this
/// executor can reenter storage or suspend while output is parked.
pub fn with_paused<R>(storage: impl FnOnce() -> R) -> R {
    assert_eq!(
        STATE.compare_exchange(RUNNING, REQUESTED, Ordering::AcqRel, Ordering::Acquire),
        Ok(RUNNING)
    );
    while STATE.load(Ordering::Acquire) != PARKED {
        core::hint::spin_loop();
    }
    let result = storage();
    STATE.store(RUNNING, Ordering::Release);
    result
}

/// Core 1 only. The acknowledgement is published after masking interrupts.
/// Wait only while PARKED, so back-to-back requests cannot lose a wakeup.
#[esp_hal::ram]
pub fn checkpoint() {
    if STATE.load(Ordering::Acquire) != REQUESTED {
        return;
    }
    esp_hal::xtensa_lx::interrupt::free(|| {
        STATE.store(PARKED, Ordering::Release);
        while STATE.load(Ordering::Acquire) == PARKED {
            core::hint::spin_loop();
        }
    });
}
