use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};

// Only the extra untimed passes update the counters. Track requested live
// bytes, including reallocations and frees, relative to the start of the pass.
struct Meter;
static ACTIVE: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn account(delta: isize) {
    if ACTIVE.load(Relaxed) {
        let current = LIVE.fetch_add(delta, Relaxed) + delta;
        PEAK.fetch_max(current, Relaxed);
    }
}

// SAFETY: every allocation, reallocation and deallocation is forwarded to
// the same System allocator, with unchanged pointer and layout arguments.
// Accounting uses only atomics and cannot re-enter the allocator.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            account(layout.size() as isize);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            account(layout.size() as isize);
        }
        p
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, layout, new_size) };
        if !q.is_null() {
            account(new_size as isize - layout.size() as isize);
        }
        q
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        account(-(layout.size() as isize));
        unsafe {
            System.dealloc(p, layout);
        }
    }
}
#[global_allocator]
static ALLOCATOR: Meter = Meter;

pub(super) fn measure<T>(name: &str, phase: &str, f: impl FnOnce() -> T) -> T {
    LIVE.store(0, Relaxed);
    PEAK.store(0, Relaxed);
    ACTIVE.store(true, Relaxed);
    let result = f();
    ACTIVE.store(false, Relaxed);
    eprintln!(
        "{name}/{phase} peak live heap increase {} bytes",
        PEAK.load(Relaxed)
    );
    result
}

#[cfg(windows)]
pub(super) fn pin() {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessAffinityMask(
            process: *mut c_void,
            process_mask: *mut usize,
            system_mask: *mut usize,
        ) -> i32;
        fn SetProcessAffinityMask(process: *mut c_void, mask: usize) -> i32;
    }
    // SAFETY: use only the current benchmark process pseudo-handle and
    // writable pointer-sized masks. Choose one already permitted CPU.
    let mut allowed = 0usize;
    let mut system = 0usize;
    unsafe {
        let process = GetCurrentProcess();
        assert_ne!(
            GetProcessAffinityMask(process, &mut allowed, &mut system),
            0
        );
        assert_ne!(allowed, 0);
        let mask = allowed.isolate_lowest_one();
        assert_ne!(SetProcessAffinityMask(process, mask), 0);
        eprintln!(
            "Benchmark process pinned to logical CPU {}",
            mask.trailing_zeros()
        );
    }
}
