#![deny(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

/// Project checks and language analysis allocate many small values; mimalloc
/// serves them far faster than the system allocator on Windows.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Reclaim unused mimalloc pages on the calling thread and across Rayon's
/// global worker pool, where parallel usage scans and project checks run.
#[allow(unsafe_code)]
fn reclaim_mimalloc() {
    // `mi_collect` is unconditionally compiled into `libmimalloc-sys`.
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: `mi_collect(true)` is thread-safe and reclaims idle pages for
    // the calling thread's mimalloc heap.
    unsafe {
        mi_collect(true);
    }
    rayon::broadcast(|_| {
        // SAFETY: Runs on each Rayon worker thread to reclaim that thread's
        // idle mimalloc pages back to the OS.
        unsafe {
            mi_collect(true);
        }
    });
}

fn main() {
    donder_desktop::set_allocator_reclaim(reclaim_mimalloc);
    if let Err(error) = donder_desktop::run() {
        eprintln!("failed to run Donder desktop: {error}");
        std::process::exit(1);
    }
}
