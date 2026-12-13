//! Counters for a separate profiling build. Keep updates allocation-free,
//! including updates from reference-counting and thread teardown.
use std::cell::Cell;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
use std::time::Instant;

#[derive(Default)]
pub(crate) struct Counters {
    pub frames: Cell<u64>,
    pub tmp_writes: Cell<u64>,
    pub rc_clones: Cell<u64>,
    pub rc_drops: Cell<u64>,
    pub string_clones: Cell<u64>,
    pub string_drops: Cell<u64>,
    pub direct_calls: Cell<u64>,
    pub direct_hits: Cell<u64>,
    pub dispatch: Cell<u64>,
    pub dimensions: Cell<u64>,
    pub tmp_arrays: Cell<u64>,
    pub integer_keys: Cell<u64>,
    pub dim_fallback: Cell<u64>,
    pub code_hits: Cell<u64>,
    pub compile_ns: Cell<u64>,
}

thread_local! {
    static COUNTS: Counters = Counters::default();
}

pub(crate) fn count(field: fn(&Counters) -> &Cell<u64>) {
    let _ = COUNTS.try_with(|stats| {
        let n = field(stats);
        n.set(n.get().wrapping_add(1));
    });
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub(crate) fn compilation<T>(compile: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = compile();
    let ns = start.elapsed().as_nanos() as u64;
    COUNTS.with(|c| c.compile_ns.set(c.compile_ns.get() + ns));
    result
}

impl Drop for Counters {
    fn drop(&mut self) {
        if std::env::var_os("PHPRS_VM_PROFILE").is_some_and(|v| v == "1") {
            eprintln!(
                "[php-rs vm] frames={} tmp_writes={} rc_clones={} rc_drops={} string_clones={} string_drops={} direct_calls={} direct_hits={} dispatch={} dimensions={} tmp_arrays={} integer_keys={} dim_fallback={} code_hits={} compile_ns={}",
                self.frames.get(),
                self.tmp_writes.get(),
                self.rc_clones.get(),
                self.rc_drops.get(),
                self.string_clones.get(),
                self.string_drops.get(),
                self.direct_calls.get(),
                self.direct_hits.get(),
                self.dispatch.get(),
                self.dimensions.get(),
                self.tmp_arrays.get(),
                self.integer_keys.get(),
                self.dim_fallback.get(),
                self.code_hits.get(),
                self.compile_ns.get()
            );
        }
    }
}
