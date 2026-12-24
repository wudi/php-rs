//! Counters for a separate profiling build. Keep updates allocation-free,
//! including updates from reference-counting and thread teardown.
use crate::opcode::Opcode;
use std::cell::Cell;

/// Independent entry counts. A fused handler may change the instruction
/// pointer between stages, for example from VERIFY_RETURN_TYPE to RETURN.
pub(crate) enum DispatchStage {
    Inner,
    Outer,
    General,
}

#[derive(Clone, Copy)]
struct DispatchRow {
    opcode: Opcode,
    counts: [u64; 3],
}

struct DispatchProfile {
    // Opcode has repr(u8). Store the observed variant so reporting never
    // needs to construct an enum from an arbitrary index.
    rows: [Cell<Option<DispatchRow>>; 256],
}

thread_local! {
    static DISPATCH: DispatchProfile = const { DispatchProfile {
        rows: [const { Cell::new(None) }; 256],
    } };
}

pub(crate) fn dispatch(opcode: Opcode, stage: DispatchStage) {
    let _ = DISPATCH.try_with(|profile| {
        let slot = &profile.rows[opcode as usize];
        let mut row = slot.get().unwrap_or(DispatchRow {
            opcode,
            counts: [0; 3],
        });
        let count = &mut row.counts[stage as usize];
        *count = count.wrapping_add(1);
        slot.set(Some(row));
    });
}

impl Drop for DispatchProfile {
    fn drop(&mut self) {
        if std::env::var_os("PHPRS_VM_DISPATCH").is_some_and(|v| v == "1") {
            for row in self.rows.iter().filter_map(Cell::get) {
                let [inner, outer, general] = row.counts;
                eprintln!(
                    "[php-rs dispatch] {:?} inner={inner} outer={outer} general={general}",
                    row.opcode
                );
            }
        }
    }
}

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
    pub binary_numeric_returns: Cell<u64>,
    pub widened_returns: Cell<u64>,
    pub integer_string_returns: Cell<u64>,
    pub frames: Cell<u64>,
    pub method_pending: Cell<u64>,
    pub method_adjacent: Cell<u64>,
    pub method_frameless: Cell<u64>,
    pub method_frames: Cell<u64>,
    pub method_zero_args: Cell<u64>,
    pub method_implicit: Cell<u64>,
    pub method_temporary: Cell<u64>,
    pub method_same_scope: Cell<u64>,
    pub method_implicit_zero_same: Cell<u64>,
    pub method_typed_entry: Cell<u64>,
    pub retired_frames: Cell<u64>,
    pub retired_stack: Cell<u64>,
    pub retired_cold: Cell<u64>,
    pub retired_slots: Cell<u64>,
    pub retired_temps: Cell<u64>,
    pub retired_undef_temps: Cell<u64>,
    pub retired_undef: Cell<u64>,
    pub retired_owners: Cell<u64>,
    pub retired_owner_frames: Cell<u64>,
    pub retired_tail_undef: Cell<u64>,
    pub tmp_writes: Cell<u64>,
    pub rc_clones: Cell<u64>,
    pub rc_drops: Cell<u64>,
    pub string_clones: Cell<u64>,
    pub string_drops: Cell<u64>,
    pub generator_resumes: Cell<u64>,
    /// Resumes that reached the nested execute loop (unlike resumes, this is not attempted).
    pub generator_full_resumes: Cell<u64>,
    pub generator_observer_frames: Cell<u64>,
    pub generator_direct_resumes: Cell<u64>,
    pub parked_hits: Cell<u64>,
    pub parked_misses: Cell<u64>,
    pub generator_parent_edges: Cell<u64>,
    pub generator_parents_lifted: Cell<u64>,
    pub generator_parents_lifted_inline: Cell<u64>,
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
    pub nonempty_property_resumes: Cell<u64>,
    pub parked_prefix_entries: Cell<u64>,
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

/// Only count successful direct pushes from the ordinary outer match.
/// Read the actual entry IP before the callee executes its first opcode.
pub(crate) fn method_frame(receiver: crate::opcode::Operand, frame: &crate::vm::Frame) {
    use crate::opcode::Operand;
    let implicit = receiver.is_unused();
    let zero = frame.num_args == 0;
    let same = frame
        .called_scope
        .as_ref()
        .is_some_and(|ce| frame.func.scope == Some(ce.id));
    count(|c| &c.method_frames);
    if zero {
        count(|c| &c.method_zero_args);
    }
    if implicit {
        count(|c| &c.method_implicit);
    }
    if matches!(receiver, Operand::Tmp(_)) {
        count(|c| &c.method_temporary);
    }
    if same {
        count(|c| &c.method_same_scope);
    }
    if implicit && zero && same {
        count(|c| &c.method_implicit_zero_same);
    }
    if frame.ip < frame.num_args {
        count(|c| &c.method_typed_entry);
    }
}

/// Count the slots visible at frame retirement, before storage
/// is cleared. Never clone a PHP value while inspecting a slot.
pub(crate) fn retire(frame: &crate::vm::Frame, used: usize) {
    use crate::zval::Zval;
    let _ = COUNTS.try_with(|stats| {
        let add = |field: &Cell<u64>, n: usize| field.set(field.get().wrapping_add(n as u64));
        let stack = frame.slots.is_on_stack();
        let slots = if stack {
            &frame.slots[..used.min(frame.slots.len())]
        } else {
            &frame.slots[..]
        };
        // Exclude extra arguments and frame storage beyond the op array.
        let temps = frame.oa.as_ref().map_or(0..0, |oa| {
            oa.vars.len()..slots.len().min(oa.num_slots as usize)
        });
        let mut undef_temps = 0;
        let mut undef = 0;
        let mut owners = 0;
        let mut end = 0;
        for (i, slot) in slots.iter().enumerate() {
            match slot {
                Zval::Undef => {
                    undef += 1;
                    undef_temps += usize::from(temps.contains(&i));
                    continue;
                }
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {}
                _ => owners += 1,
            }
            end = i + 1;
        }
        add(&stats.retired_frames, 1);
        add(&stats.retired_stack, usize::from(stack));
        add(&stats.retired_cold, usize::from(frame.cold.is_some()));
        add(&stats.retired_slots, slots.len());
        add(&stats.retired_temps, temps.len());
        add(&stats.retired_undef_temps, undef_temps);
        add(&stats.retired_undef, undef);
        add(&stats.retired_owners, owners);
        add(&stats.retired_owner_frames, usize::from(owners != 0));
        add(&stats.retired_tail_undef, slots.len() - end);
    });
}

impl Drop for Counters {
    fn drop(&mut self) {
        if std::env::var_os("PHPRS_VM_PROFILE").is_some_and(|v| v == "1") {
            eprintln!(
                concat!(
                    "[php-rs vm] array_predicates={} array_key_predicates={} borrowed_key_tests={} ",
                    "general_key_tests={} borrowed_key_references={} nested_append_hits={} ",
                    "nested_append_guard_misses={} nested_append_storage_misses={} ",
                    "local_return_moves={} idle_case_polls={} literal_closure_hits={} ",
                    "argument_returns={} binary_numeric_returns={} widened_returns={} integer_string_returns={} frames={} ",
                    "method_pending={} method_adjacent={} method_frameless={} method_frames={} ",
                    "method_zero_args={} method_implicit={} method_temporary={} ",
                    "method_same_scope={} method_implicit_zero_same={} method_typed_entry={} ",
                    "retired_frames={} retired_stack={} retired_cold={} retired_slots={} ",
                    "retired_temps={} retired_undef_temps={} retired_undef={} retired_owners={} ",
                    "retired_owner_frames={} retired_tail_undef={} tmp_writes={} rc_clones={} ",
                    "rc_drops={} string_clones={} string_drops={} generator_resumes={} ",
                    "generator_full_resumes={} generator_direct_resumes={} generator_observer_frames={} ",
                    "parked_hits={} parked_misses={} ",
                    "generator_parent_edges={} generator_parents_lifted={} ",
                    "generator_parents_lifted_inline={} parked_publications={} ",
                    "parked_disabled={} parked_intervening={} parked_missing_chain={} ",
                    "parked_invalid_root={} parked_invalid_leaf={} parked_unavailable={} ",
                    "parked_absent={} generator_yields={} trace_requests={} ",
                    "guarded_declared_append_attempts={} guarded_declared_append_hits={} ",
                    "guarded_declared_append_misses={} immutable_case_lookup_attempts={} ",
                    "immutable_case_lookup_hits={} immutable_case_lookup_misses={} ",
                    "fused_extra_arg_calls={} property_compare_hits={} parked_integer_adds={} ",
                    "parked_other_numeric={} lazy_resumes={} case_comparisons={} ",
                    "array_prefix_hits={} array_prefix_defaults={} empty_property_returns={} ",
                    "nonempty_property_resumes={} parked_prefix_entries={} parked_prefix_yields={}",
                ),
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
                self.binary_numeric_returns.get(),
                self.widened_returns.get(),
                self.integer_string_returns.get(),
                self.frames.get(),
                self.method_pending.get(),
                self.method_adjacent.get(),
                self.method_frameless.get(),
                self.method_frames.get(),
                self.method_zero_args.get(),
                self.method_implicit.get(),
                self.method_temporary.get(),
                self.method_same_scope.get(),
                self.method_implicit_zero_same.get(),
                self.method_typed_entry.get(),
                self.retired_frames.get(),
                self.retired_stack.get(),
                self.retired_cold.get(),
                self.retired_slots.get(),
                self.retired_temps.get(),
                self.retired_undef_temps.get(),
                self.retired_undef.get(),
                self.retired_owners.get(),
                self.retired_owner_frames.get(),
                self.retired_tail_undef.get(),
                self.tmp_writes.get(),
                self.rc_clones.get(),
                self.rc_drops.get(),
                self.string_clones.get(),
                self.string_drops.get(),
                self.generator_resumes.get(),
                self.generator_full_resumes.get(),
                self.generator_direct_resumes.get(),
                self.generator_observer_frames.get(),
                self.parked_hits.get(),
                self.parked_misses.get(),
                self.generator_parent_edges.get(),
                self.generator_parents_lifted.get(),
                self.generator_parents_lifted_inline.get(),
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
                self.nonempty_property_resumes.get(),
                self.parked_prefix_entries.get(),
                self.parked_prefix_yields.get(),
            );
        }
    }
}
