//! Independent legacy allocation observations for the owner-accounting migration.
//!
//! Both lanes execute the same allocation-free arithmetic on independent state
//! values. No allocator hook can switch the production bank. Normal builds
//! compile this module and every observer call out entirely.

#![forbid(unsafe_code)]

use super::*;

thread_local! {
    static OBSERVED: Cell<Model> = const { Cell::new(Model::new()) };
}

pub(super) fn run<T>(operation: impl FnOnce(&mut Model) -> T) -> T {
    struct Commit(Model);
    impl Drop for Commit {
        fn drop(&mut self) {
            OBSERVED.with(|bank| bank.set(self.0));
        }
    }
    let mut model = Commit(OBSERVED.with(Cell::get));
    operation(&mut model.0)
}

/// Values used to compare usage, peaks and delayed/hard OOM decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountingState {
    pub usage: usize,
    pub real: usize,
    pub peak: usize,
    pub real_peak: usize,
    pub limit: usize,
    pub overflow: usize,
    pub hard_tried: usize,
}

fn state(model: &Model) -> AccountingState {
    AccountingState {
        usage: model.usage(),
        real: model.real_usage(),
        peak: model.peak_usage(),
        real_peak: model.peak_real_usage(),
        limit: model.values[LIMIT_I],
        overflow: model.values[OVERFLOW_I],
        hard_tried: model.values[HARD_TRIED_I],
    }
}

/// The ownership model first, the old Rust-allocation observation second.
pub fn accounting_comparison() -> (AccountingState, AccountingState) {
    (read_model(state), run(|model| state(model)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::{ZRef, Zval};

    fn equal() {
        let (owned, observed) = accounting_comparison();
        assert_eq!(owned, observed);
    }

    #[test]
    fn reference_churn_and_mixed_buffer_growth_match_legacy_observations() {
        reset_request();
        calibrate();
        equal();
        for size in [0, 8192, CHUNK + PAGE] {
            let reference = ZRef::new(Zval::Long(1));
            let mut buffer = vec![1u8; size];
            equal();
            buffer.resize(size * 2 + 4096, 2);
            equal();
            drop(reference);
            drop(buffer);
            equal();
        }
        let live = snapshot_usage();
        let compiler = vec![1u8; 100_000];
        calibrate_preserving(live);
        equal();
        drop(compiler);
        reset_peak();
        equal();
    }

    #[test]
    fn weak_header_retention_is_an_explicit_lifetime_difference() {
        reset_request();
        calibrate();
        let reference = ZRef::new(Zval::Null);
        let weak = crate::kernel::rc::KernelRc::downgrade(&reference.0);
        equal();
        drop(reference);
        let (owned, observed) = accounting_comparison();
        assert_eq!(observed.usage - owned.usage, charged(80, false));
        drop(weak);
        equal();
    }

    #[test]
    fn retired_request_owner_does_not_subtract_from_the_current_heap() {
        reset_request();
        calibrate();
        let old = ZRef::new(Zval::Null);
        reset_request();
        calibrate();
        let current = ZRef::new(Zval::Null);
        equal();
        drop(old);
        let (owned, observed) = accounting_comparison();
        assert_eq!(owned.usage - observed.usage, charged(80, false));
        drop(current);
        equal();
    }

    #[test]
    fn limits_preflights_and_overflow_consumption_match() {
        reset_request();
        calibrate();
        assert!(set_limit(CHUNK));
        assert!(!set_limit(CHUNK - 1));
        assert!(demand_string(CHUNK * 4));
        equal();
        assert!(take_overflow().is_some());
        equal();
        assert!(demand_raw(CHUNK * 4));
        equal();
        take_overflow();
        assert!(demand_infallible(usize::MAX));
        equal();
        reset_request();
        equal();
    }

    #[test]
    fn executing_reference_aliases_callbacks_and_cycles_matches_observations() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class Cell { public int $value = 1; }
                function bump(&$value) { ++$value; }
                $cell = new Cell;
                $alias =& $cell->value;
                $values = [&$alias];
                for ($i = 0; $i < 100; ++$i) {
                    bump($values[0]);
                    $cycle = [];
                    $cycle['self'] =& $cycle;
                    unset($cycle);
                }
                gc_collect_cycles();
                $map = new WeakMap;
                $loose = '!';
                $map[$cell] = null;
                $map[$cell] =& $loose;
                set_error_handler(function () use ($map, $cell) {
                    unset($map[$cell]);
                    $map[$cell] = 7;
                });
                ++$map[$cell];
                restore_error_handler();
                unset($map, $loose, $values, $alias, $cell);
                gc_collect_cycles();
                "#
            ),
            0
        );
        equal();
    }

    #[test]
    fn shared_string_headers_cow_growth_and_transfers_match_observations() {
        use crate::zval::ZStr;
        reset_request();
        calibrate();
        let mut bytes = Vec::with_capacity(16384);
        bytes.resize(8192, b'a');
        let original = ZStr::new_valid_utf8(bytes);
        let handle = original.rc();
        let mut copy = original.clone();
        equal();
        copy.set_byte_padded(32768, b'b', b'b');
        equal();
        let transferred = original.clone().into_buffer();
        equal();
        drop(original);
        drop(handle);
        equal();
        drop(transferred);
        drop(copy.into_buffer());
        equal();
    }

    #[test]
    fn retired_shared_string_header_is_an_explicit_epoch_difference() {
        use crate::zval::ZStr;
        reset_request();
        calibrate();
        let old = ZStr::new(Vec::new());
        let handle = old.rc();
        reset_request();
        calibrate();
        let current = ZStr::new(Vec::new());
        equal();
        drop(old);
        equal();
        drop(handle);
        let (owned, observed) = accounting_comparison();
        assert_eq!(owned.usage - observed.usage, charged(40, false));
        drop(current);
        equal();
    }

    #[test]
    fn byte_owners_preserve_growth_tail_huge_and_raw_allocation_events() {
        use crate::byte_buffer::ByteBuffer;
        reset_request();
        calibrate();
        for raw in [false, true] {
            if raw {
                raw_next();
            }
            let mut bytes = ByteBuffer::from_slice(&[b'a'; 8192]);
            equal();
            for size in [8193, 32769, CHUNK + PAGE, CHUNK * 2 + PAGE] {
                bytes.resize(size, b'b');
                equal();
            }
            drop(bytes);
            equal();
        }
        let mut empty = ByteBuffer::new();
        empty.resize(0, 0);
        equal();
        empty.push(b'x');
        equal();
        drop(empty);
        equal();
    }

    #[test]
    fn excluded_and_existing_byte_buffers_keep_their_original_provenance() {
        use crate::byte_buffer::ByteBuffer;
        reset_request();
        calibrate();
        let mut compiler = {
            let _compiler = pause();
            ByteBuffer::from_slice(b"compiler")
        };
        equal();
        compiler.resize(8192, b'x');
        equal();
        drop(compiler);
        equal();
        raw_next();
        let mut legacy = ByteBuffer::from(vec![b'y'; 32]);
        equal();
        legacy.resize(32769, b'z');
        equal();
        drop(legacy);
        equal();
    }

    #[test]
    fn failed_byte_reservation_does_not_claim_panic_allocations() {
        use crate::byte_buffer::ByteBuffer;
        reset_request();
        calibrate();
        for size in [0, 4] {
            let mut bytes = ByteBuffer::from_slice(&[b'x'; 4][..size]);
            equal();
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                bytes.reserve_exact(usize::MAX);
            }));
            assert!(panic.is_err());
            equal();
            drop(panic);
            drop(bytes);
            equal();
        }
    }

    #[test]
    fn owned_repeat_and_exact_concat_preserve_sizes_kinds_peaks_and_overflow() {
        use crate::byte_buffer::ByteBuffer;
        reset_request();
        calibrate();
        for raw in [false, true] {
            for size in [0, 1, 7, 8192, CHUNK + PAGE] {
                if raw {
                    raw_next();
                }
                let repeated = ByteBuffer::repeat(b"x", size);
                equal();
                let mut concat = ByteBuffer::with_capacity(repeated.len() + 3);
                concat.extend_from_slice(&repeated);
                concat.extend_from_slice(b"\0\xffz");
                equal();
                drop(concat);
                drop(repeated);
                equal();
            }
        }
        for source in [b"x".as_slice(), b"xy".as_slice()] {
            let panic = std::panic::catch_unwind(|| ByteBuffer::repeat(source, usize::MAX));
            assert!(panic.is_err());
            equal();
            drop(panic);
            equal();
        }
    }

    #[test]
    fn operator_byte_producers_match_observations_and_keep_request_provenance() {
        use crate::vm::ops::{StringBitwise, long_to_buffer, long_to_bytes, str_increment};
        use crate::zval::ZStr;
        reset_request();
        calibrate();
        for raw in [false, true] {
            for (left, right) in [
                (b"".as_slice(), b"".as_slice()),
                (b"abc\0\xff".as_slice(), b"XY".as_slice()),
                (b"".as_slice(), b"tail".as_slice()),
            ] {
                for op in [StringBitwise::Or, StringBitwise::And, StringBitwise::Xor] {
                    if raw {
                        raw_next();
                    }
                    let bytes = op.apply(left, right);
                    equal();
                    let string = ZStr::from_buffer(bytes);
                    equal();
                    drop(string);
                    equal();
                }
            }
            for value in [i64::MIN, -100, -1, 0, 1, 100, i64::MAX] {
                if raw {
                    raw_next();
                }
                let bytes = long_to_buffer(value);
                equal();
                let legacy = {
                    let _comparison = pause();
                    long_to_bytes(value)
                };
                assert_eq!(bytes.capacity(), legacy.capacity());
                assert_eq!(&*bytes, legacy);
                drop(legacy);
                drop(ZStr::from_buffer(bytes));
                equal();
            }
            for value in [b"".as_slice(), b"a9".as_slice(), b"ZZ99".as_slice()] {
                if raw {
                    raw_next();
                }
                let string = ZStr::from_buffer(str_increment(value));
                equal();
                drop(string);
                equal();
            }
        }
        let mut excluded = {
            let _compiler = pause();
            StringBitwise::Or.apply(b"compiler", b"literal")
        };
        excluded.resize(8192, b'x');
        equal();
        drop(excluded);
        equal();

        let old = ZStr::from_buffer(str_increment(b"ZZ99"));
        reset_request();
        calibrate();
        let current = ZStr::from_buffer(long_to_buffer(i64::MIN));
        equal();
        let live = usage_now();
        drop(old);
        assert_eq!(usage_now(), live);
        let (owned, observed) = accounting_comparison();
        // Both the five-byte result and its header belong to the old request.
        assert_eq!(
            owned.usage - observed.usage,
            charged(5, false) + charged(40, false)
        );
        drop(current);
    }

    #[test]
    fn compact_string_tables_preserve_raw_pause_owners_and_panic_events() {
        use crate::zval::{StringHandle, StringTable};
        reset_request();
        calibrate();
        for len in [0, 17, 1024] {
            raw_next();
            let mut table = StringTable::new(len);
            equal();
            let escaped = if len != 0 {
                Some(table.get_or_insert_with(0, || StringHandle::from_slice(b"escaped")))
            } else {
                Some(StringHandle::new(Vec::new()))
            };
            equal();
            drop(table);
            equal();
            drop(escaped);
            equal();
        }
        let mut excluded = {
            let _compiler = pause();
            StringTable::new(1024)
        };
        equal();
        drop(excluded.get_or_insert_with(0, || StringHandle::from_slice(b"runtime payload")));
        equal();
        drop(excluded);
        equal();
        let panic = std::panic::catch_unwind(|| StringTable::new(usize::MAX));
        assert!(panic.is_err());
        equal();
        drop(panic);
        equal();
    }

    #[test]
    fn array_headers_cow_box_copies_and_extraction_match_physical_observations() {
        use crate::array::{ArrayHandle, BoxArray, ZArray};
        // Zend reserves eight zvals and two hash slots for these packed copies.
        const PACKED_REQUEST: usize = 8 * 16 + 8;
        reset_request();
        calibrate();
        for raw in [false, true] {
            if raw {
                raw_next();
            }
            let mut array = ArrayHandle::new(ZArray::new());
            equal();
            ArrayHandle::make_mut(&mut array).push(Zval::Long(1));
            equal();
            let alias = array.clone();
            if raw {
                raw_next();
            }
            let before = usage_now();
            let separated = ArrayHandle::make_mut(&mut array);
            // Check known requests independently of the observer's layout
            // projection. The one-shot marker selects the array header.
            assert_eq!(
                usage_now() - before,
                charged(176, raw) + charged(PACKED_REQUEST, true)
            );
            separated.push(Zval::Long(2));
            equal();
            drop(alias);
            equal();
            let bare = ArrayHandle::try_unwrap(array).ok().unwrap();
            equal();
            if raw {
                raw_next();
            }
            let boxed = BoxArray::new(bare);
            equal();
            if raw {
                raw_next();
            }
            let before = usage_now();
            let copy = boxed.clone();
            assert_eq!(
                usage_now() - before,
                charged(160, raw) + charged(PACKED_REQUEST, true)
            );
            equal();
            drop(copy);
            drop(BoxArray::into_inner(boxed));
            equal();
        }
        let excluded = {
            let _compiler = pause();
            BoxArray::new(ZArray::new())
        };
        equal();
        drop(excluded);
        equal();

        assert!(set_limit(CHUNK));
        let mut array = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1); 35000]));
        take_overflow();
        reset_peak();
        let alias = array.clone();
        ArrayHandle::make_mut(&mut array);
        equal();
        assert!(demand_string(CHUNK * 4));
        assert!(take_overflow().is_some());
        equal();
        drop(alias);
        drop(array);
        equal();
    }

    #[test]
    fn array_weak_headers_and_request_retirement_have_explicit_lifetime_differences() {
        use crate::array::{ArrayHandle, ZArray};
        reset_request();
        calibrate();
        let mut array = ArrayHandle::new(ZArray::new());
        let weak = ArrayHandle::downgrade(&array);
        equal();
        ArrayHandle::make_mut(&mut array);
        let (owned, observed) = accounting_comparison();
        assert_eq!(observed.usage - owned.usage, charged(176, false));
        drop(weak);
        equal();
        let weak = ArrayHandle::downgrade(&array);
        drop(array);
        let (owned, observed) = accounting_comparison();
        assert_eq!(observed.usage - owned.usage, charged(176, false));
        drop(weak);
        equal();

        let mut old = ArrayHandle::new(ZArray::new());
        let weak = ArrayHandle::downgrade(&old);
        reset_request();
        calibrate();
        // Leave enough current usage to observe the full legacy debit rather
        // than clamping the observer at its calibrated baseline.
        let anchor = ZRef::new(Zval::Null);
        raw_next();
        ArrayHandle::make_mut(&mut old);
        equal();
        drop(weak);
        let (owned, observed) = accounting_comparison();
        assert_eq!(owned.usage - observed.usage, charged(176, false));
        let live = usage_now();
        assert_eq!(ArrayHandle::strong_count(&old), 1);
        drop(old);
        assert_eq!(live - usage_now(), charged(176, true));
        drop(anchor);
    }

    #[test]
    fn bucket_growth_compaction_cow_and_entry_transfer_match_physical_events() {
        use crate::array::{Key, ZArray};
        reset_request();
        calibrate();
        for raw in [false, true] {
            for count in [0, 1, 4, 17, 1024, 65537] {
                if raw {
                    raw_next();
                }
                let mut array = ZArray::with_capacity(count);
                equal();
                for n in 0..count + 3 {
                    array.push(Zval::Long(n as i64));
                }
                equal();
                for n in (0..count).step_by(2) {
                    drop(array.remove(&Key::Int(n as i64)));
                }
                array.compact();
                equal();
                array.set(Key::from("mixed"), Zval::Long(7));
                equal();
                let mut copy = array.clone();
                equal();
                let entries = copy.take_entries();
                assert!(copy.is_empty());
                equal();
                let iter = entries.into_iter();
                equal();
                drop(iter);
                drop(copy);
                drop(array);
                equal();
            }
        }
    }

    #[test]
    fn iterative_bucket_teardown_preserves_the_legacy_stack_stride_and_event_order() {
        use crate::array::ZArray;
        reset_request();
        calibrate();
        let mut value = Zval::new_arr();
        for _ in 0..50000 {
            value = Zval::arr(ZArray::from_list(vec![value]));
        }
        equal();
        drop(value);
        equal();
    }
    #[test]
    fn cursor_map_production_copy_rebuild_and_extraction_keep_exact_physical_charges() {
        use crate::array::ZArray;
        reset_request();
        calibrate();
        for raw in [false, true] {
            for count in [0, 1, 3, 70, 8193] {
                let source = ZArray::from_list((0..count).map(|n| Zval::Long(n as i64)).collect());
                if raw {
                    raw_next();
                }
                let positions = source.splice_cursor_map(0, 0, 2, false);
                let expected = positions.to_vec();
                equal();
                let mut out = ZArray::new();
                out.note_splice(&source, positions);
                equal();
                let mut copy = out.clone();
                equal();
                let entries = copy.take_entries();
                assert_eq!(copy.splice_position(count), expected.get(count).copied());
                equal();
                let rebuilt = out.rebuilt_with_foreach_offset(ZArray::new(), 1);
                assert_eq!(rebuilt.splice_position(0), expected.first().copied());
                assert_eq!(rebuilt.splice_position(count), expected.get(count).copied());
                equal();
                drop(rebuilt);
                drop(entries);
                drop(copy);
                drop(out);
                drop(source);
                drop(expected);
                equal();
            }
        }
    }
    #[test]
    fn boolean_scratch_owners_match_physical_events_at_bin_page_and_huge_boundaries() {
        use crate::owned_vec::OwnedVec;
        reset_request();
        calibrate();
        for raw in [false, true] {
            for size in [
                1,
                3047,
                3048,
                3072,
                3073,
                8193,
                MAX_LARGE - 25,
                MAX_LARGE + 1,
                0,
            ] {
                if raw {
                    raw_next();
                }
                let scratch = OwnedVec::from_exact_iter((0..size).map(|n| n % 3 == 0));
                equal();
                drop(scratch);
                equal();
            }
        }
    }

    #[test]
    fn scratch_from_retired_source_captures_current_request_and_compiler_pause() {
        use crate::array::ZArray;
        let source = ZArray::from_list((0..129).map(Zval::Long).collect());
        reset_request();
        calibrate();
        let baseline = usage_now();
        let paused = {
            let _pause = pause();
            source.splice_cursor_map(1, 3, 2, true)
        };
        assert_eq!(usage_now(), baseline);
        equal();
        drop(paused);
        equal();
        raw_next();
        let current = source.splice_cursor_map(1, 3, 2, false);
        assert!(usage_now() > baseline);
        equal();
        drop(current);
        assert_eq!(usage_now(), baseline);
        equal();
        // The old source's physical observer predates this request; only the
        // owner lane must suppress that stale debit when it is finally freed.
        drop(source);
        assert_eq!(usage_now(), baseline);
    }
    #[test]
    fn filtered_snapshot_allocating_projection_trace_matches_std_before_each_grow() {
        use crate::array::ZArray;
        use crate::zval::ZStr;
        fn record(trace: &mut Vec<AccountingState>) {
            let (owned, observed) = accounting_comparison();
            assert_eq!(owned, observed);
            let _metadata = pause();
            trace.push(owned);
        }
        fn trace(count: i64, raw: bool, owned: bool) -> (Vec<AccountingState>, usize) {
            let source = {
                let _compiler = pause();
                let mut source = ZArray::from_list((0..count).map(Zval::Long).collect());
                for n in (1..count - 1).step_by(3) {
                    drop(source.remove(&crate::array::Key::Int(n)));
                }
                source
            };
            reset_request();
            calibrate();
            let mut trace = Vec::new();
            if raw {
                raw_next();
            }
            let mut project = |_: &crate::array::Key, value: &Zval| {
                let n = if let Zval::Long(n) = value {
                    *n as usize
                } else {
                    0
                };
                let payload = ZStr::from_slice(&[b'x'; 4096][..[0, 1, 17, 4096][n % 4]]);
                record(&mut trace);
                payload
            };
            let capacity;
            if owned {
                let values = source.map_entries_owned(&mut project);
                capacity = values.capacity();
                record(&mut trace);
                drop(values);
            } else {
                let values = source.map_entries(&mut project);
                capacity = values.capacity();
                record(&mut trace);
                drop(values);
            }
            record(&mut trace);
            (trace, capacity)
        }
        for raw in [false, true] {
            for count in [1, 5, 17, 129, 1025, 0] {
                let legacy = trace(count, raw, false);
                let owned = trace(count, raw, true);
                assert_eq!(owned, legacy, "count={count} raw={raw}");
            }
        }
    }

    #[test]
    fn filtered_snapshot_from_retired_source_owns_only_current_unpaused_buffers() {
        use crate::array::ZArray;
        let source = ZArray::from_list((0..129).map(Zval::Long).collect());
        reset_request();
        calibrate();
        let baseline = usage_now();
        let excluded = {
            let _compiler = pause();
            source.map_entries_owned(|_, value| value.clone())
        };
        assert_eq!(usage_now(), baseline);
        equal();
        drop(excluded);
        raw_next();
        let current = source.map_entries_owned(|_, value| value.clone());
        assert!(usage_now() > baseline);
        equal();
        drop(current);
        assert_eq!(usage_now(), baseline);
        equal();
        drop(source);
        assert_eq!(usage_now(), baseline);
    }
}
