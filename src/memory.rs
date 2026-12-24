//! Keeps the process small. glibc holds on to freed memory by default: every thread gets its own arena, and once
//! a few decoded images were freed, later ones land in the heap, where one live block pins everything below it.
//! Other platforms' allocators give memory back on their own, so both functions do nothing there.

/// Set the allocator up. Call first in `main`, before other threads allocate.
pub fn init() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: plain integer options; mallopt may be called at any time.
    unsafe {
        // One for the UI thread and one shared by the rest; playback used no more CPU for it.
        libc::mallopt(libc::M_ARENA_MAX, 2);
        // Fixed, which also stops glibc from raising it to the size of the last freed image: images and
        // textures get their own mapping, returned as soon as they are freed.
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
        // High, so the heap's top is not given back and faulted in again on every frame (that took half of the UI
        // thread's time while scrolling); `trim` returns it.
        libc::mallopt(libc::M_TRIM_THRESHOLD, 64 << 20);
    }
}

/// Return freed heap pages to the system. Takes a few milliseconds: call off the UI thread, once a burst of work has settled.
pub fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim is thread-safe.
    unsafe {
        libc::malloc_trim(0);
    }
}
