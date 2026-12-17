//! Counters for a separate profiling build. Keep updates allocation-free,
//! including updates from reference-counting and thread teardown.
use std::cell::Cell;

#[derive(Default)]
pub(crate) struct Counters {
    pub array_predicates: Cell<u64>,
    pub array_key_predicates: Cell<u64>,
    pub borrowed_key_tests: Cell<u64>,
    pub general_key_tests: Cell<u64>,
    pub borrowed_key_references: Cell<u64>,
    pub nested_append_hits: Cell<u64>,
    pub nested_append_guard_misses: Cell<u64>,
    pub nested_append_storage_misses: Cell<u64>,
    pub local_return_moves: Cell<u64>,
    pub idle_case_polls: Cell<u64>,
    pub literal_closure_hits: Cell<u64>,
    pub argument_returns: Cell<u64>,
    pub widened_returns: Cell<u64>,
    pub integer_string_returns: Cell<u64>,
    pub frames: Cell<u64>,
    pub tmp_writes: Cell<u64>,
    pub rc_clones: Cell<u64>,
    pub rc_drops: Cell<u64>,
    pub string_clones: Cell<u64>,
    pub string_drops: Cell<u64>,
    pub generator_resumes: Cell<u64>,
    /// Resumes that reached the nested execute loop (unlike resumes, this is not attempted).
    pub generator_full_resumes: Cell<u64>,
    pub parked_hits: Cell<u64>,
    pub parked_misses: Cell<u64>,
    pub generator_parent_edges: Cell<u64>,
    pub generator_parents_lifted: Cell<u64>,
    pub parked_publications: Cell<u64>,
    pub parked_disabled: Cell<u64>,
    pub parked_intervening: Cell<u64>,
    pub parked_missing_chain: Cell<u64>,
    pub parked_invalid_root: Cell<u64>,
    pub parked_invalid_leaf: Cell<u64>,
    pub parked_unavailable: Cell<u64>,
    pub parked_absent: Cell<u64>,
    pub generator_yields: Cell<u64>,
    pub trace_requests: Cell<u64>,
    pub guarded_declared_append_attempts: Cell<u64>,
    pub guarded_declared_append_hits: Cell<u64>,
    pub guarded_declared_append_misses: Cell<u64>,
    pub immutable_case_lookup_attempts: Cell<u64>,
    pub immutable_case_lookup_hits: Cell<u64>,
    pub immutable_case_lookup_misses: Cell<u64>,
    pub fused_extra_arg_calls: Cell<u64>,
    pub property_compare_hits: Cell<u64>,
    pub parked_integer_adds: Cell<u64>,
    pub parked_other_numeric: Cell<u64>,
    pub lazy_resumes: Cell<u64>,
    pub case_comparisons: Cell<u64>,
    pub array_prefix_hits: Cell<u64>,
    pub array_prefix_defaults: Cell<u64>,
    pub empty_property_returns: Cell<u64>,
    pub parked_prefix_yields: Cell<u64>,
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

pub(crate) fn count_select(
    condition: bool,
    yes: fn(&Counters) -> &Cell<u64>,
    no: fn(&Counters) -> &Cell<u64>,
) {
    count(if condition { yes } else { no });
}

impl Drop for Counters {
    fn drop(&mut self) {
        if std::env::var_os("PHPRS_VM_PROFILE").is_some_and(|v| v == "1") {
            eprintln!(
                "[php-rs vm] array_predicates={} array_key_predicates={} borrowed_key_tests={} general_key_tests={} borrowed_key_references={} nested_append_hits={} nested_append_guard_misses={} nested_append_storage_misses={} local_return_moves={} idle_case_polls={} literal_closure_hits={} argument_returns={} widened_returns={} integer_string_returns={} frames={} tmp_writes={} rc_clones={} rc_drops={} string_clones={} string_drops={} generator_resumes={} generator_full_resumes={} parked_hits={} parked_misses={} generator_parent_edges={} generator_parents_lifted={} parked_publications={} parked_disabled={} parked_intervening={} parked_missing_chain={} parked_invalid_root={} parked_invalid_leaf={} parked_unavailable={} parked_absent={} generator_yields={} trace_requests={} guarded_declared_append_attempts={} guarded_declared_append_hits={} guarded_declared_append_misses={} immutable_case_lookup_attempts={} immutable_case_lookup_hits={} immutable_case_lookup_misses={} fused_extra_arg_calls={} property_compare_hits={} parked_integer_adds={} parked_other_numeric={} lazy_resumes={} case_comparisons={} array_prefix_hits={} array_prefix_defaults={} empty_property_returns={} parked_prefix_yields={}",
                self.array_predicates.get(),
                self.array_key_predicates.get(),
                self.borrowed_key_tests.get(),
                self.general_key_tests.get(),
                self.borrowed_key_references.get(),
                self.nested_append_hits.get(),
                self.nested_append_guard_misses.get(),
                self.nested_append_storage_misses.get(),
                self.local_return_moves.get(),
                self.idle_case_polls.get(),
                self.literal_closure_hits.get(),
                self.argument_returns.get(),
                self.widened_returns.get(),
                self.integer_string_returns.get(),
                self.frames.get(),
                self.tmp_writes.get(),
                self.rc_clones.get(),
                self.rc_drops.get(),
                self.string_clones.get(),
                self.string_drops.get(),
                self.generator_resumes.get(),
                self.generator_full_resumes.get(),
                self.parked_hits.get(),
                self.parked_misses.get(),
                self.generator_parent_edges.get(),
                self.generator_parents_lifted.get(),
                self.parked_publications.get(),
                self.parked_disabled.get(),
                self.parked_intervening.get(),
                self.parked_missing_chain.get(),
                self.parked_invalid_root.get(),
                self.parked_invalid_leaf.get(),
                self.parked_unavailable.get(),
                self.parked_absent.get(),
                self.generator_yields.get(),
                self.trace_requests.get(),
                self.guarded_declared_append_attempts.get(),
                self.guarded_declared_append_hits.get(),
                self.guarded_declared_append_misses.get(),
                self.immutable_case_lookup_attempts.get(),
                self.immutable_case_lookup_hits.get(),
                self.immutable_case_lookup_misses.get(),
                self.fused_extra_arg_calls.get(),
                self.property_compare_hits.get(),
                self.parked_integer_adds.get(),
                self.parked_other_numeric.get(),
                self.lazy_resumes.get(),
                self.case_comparisons.get(),
                self.array_prefix_hits.get(),
                self.array_prefix_defaults.get(),
                self.empty_property_returns.get(),
                self.parked_prefix_yields.get(),
            );
        }
    }
}
