//! Counters for a separate profiling build. Keep updates allocation-free,
//! including updates from reference-counting and thread teardown.
use std::cell::Cell;

#[derive(Default)]
pub(crate) struct Counters {
    pub frames: Cell<u64>,
    pub tmp_writes: Cell<u64>,
    pub rc_clones: Cell<u64>,
    pub rc_drops: Cell<u64>,
    pub string_clones: Cell<u64>,
    pub string_drops: Cell<u64>,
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

impl Drop for Counters {
    fn drop(&mut self) {
        if std::env::var_os("PHPRS_VM_PROFILE").is_some_and(|v| v == "1") {
            eprintln!(
                "[php-rs vm] frames={} tmp_writes={} rc_clones={} rc_drops={} string_clones={} string_drops={}",
                self.frames.get(),
                self.tmp_writes.get(),
                self.rc_clones.get(),
                self.rc_drops.get(),
                self.string_clones.get(),
                self.string_drops.get(),
            );
        }
    }
}
