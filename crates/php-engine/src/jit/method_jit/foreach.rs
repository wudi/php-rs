//! By-value array snapshot iteration and the optional key assignment.
//! The cursor is committed only after both the bucket and key are valid.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3,
    MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_VM, OFF_ARGV, Op, Opcode, Operand, OutsideMask, RET0, RET1, SP,
    Vm, Zval, ZvalAbi, emit_guard_scalar_slot, emit_overwrite_slot_and_drop, emit_quiet_release,
    emit_retain_pair, emit_retain_plain, emit_store_undef, load_fi_or_depth, plain_tag_mask,
};
use crate::jit::abi::{jit_fe_fetch_r_inline, jit_fe_finish_inline};

pub(super) struct Pair {
    pub(super) tmp: u32,
    pub(super) cv: u32,
    pub(super) assign: Label,
    pub(super) next: Label,
}

impl Pair {
    /// The cursor has advanced and RET0/RET1 own the key. If retiring the
    /// value needs a call, keep the normal fetch path with its live key TMP.
    /// Once the value is installed, a key miss can only resume at ASSIGN.
    fn emit(self, a: &mut Assembler, abi: &ZvalAbi, dst: u32) {
        let ordinary = a.label();
        let assign = a.label();
        emit_quiet_release::<true>(a, abi, MJ_SLOTS, dst, ordinary);
        a.ldp_slot(MJ_SCR1, MJ_SCR3, MJ_SCR5, 0, MJ_SCR4);
        emit_retain_pair(a, abi, plain_tag_mask(abi), MJ_SCR1, MJ_SCR3);
        a.stp_slot(MJ_SCR1, MJ_SCR3, MJ_SLOTS, dst, MJ_SCR4);

        emit_quiet_release::<true>(a, abi, MJ_SLOTS, self.cv, assign);
        a.stp_slot(RET0, RET1, MJ_SLOTS, self.cv, MJ_SCR3);
        a.b(self.next);
        a.bind(assign);
        a.stp_slot(RET0, RET1, MJ_SLOTS, self.tmp, MJ_SCR3);
        a.b(self.assign);
        a.bind(ordinary);
    }
}

// Keep the cursor's native tuple intact. The emitter reads its fields by
// offset and installs the value before committing the key assignment.
type Entry = (Zval, Zval);

#[repr(usize)]
enum Step {
    Checked = 0,
    Fetched = 1,
    End = 2,
    Retry = 3,
}

/// A framed array or SPL cursor owns its storage. Only borrow it for one
/// callback-free step, so mutations between iterations remain visible.
/// Both success statuses transfer the entry, and Retry never advances.
extern "C" fn next_pair(
    vm: &mut Vm<'_>,
    fi: usize,
    iter: u32,
    out: &mut std::mem::MaybeUninit<Entry>,
) -> Step {
    use crate::vm::iter::FeIter;

    let Some((id, cursor)) = vm
        .frames
        .get_mut(fi)
        .and_then(|frame| frame.cold.as_deref_mut())
        .and_then(|c| c.iters.last_mut())
    else {
        return Step::Retry;
    };
    if *id != iter {
        return Step::Retry;
    }
    match cursor {
        FeIter::SplArr {
            obj,
            first,
            by_ref: false,
            ..
        } => match crate::builtins::spl_array::try_fetch_array(obj, first, true) {
            Some(Some(entry)) => {
                let (_, value) = out.write(entry);
                // Only SPL returns reference wrappers. Keep the ordinary
                // object pair in its output storage across the leaf check.
                if value.is_ref() {
                    unwrap_spl_reference(value);
                }
            }
            Some(None) => return Step::End,
            None => return Step::Retry,
        },
        FeIter::Arr { arr, pos } => {
            let Some((next, key, value)) = arr.next_valid_entry(*pos, true) else {
                return Step::End;
            };
            *pos = next;
            out.write((key, value));
        }
        _ => return Step::Retry,
    }
    #[cfg(test)]
    OBJECT_PAIRS.set(OBJECT_PAIRS.get() + 1);
    if crate::jit::abi::leaf_context_available(vm) {
        Step::Checked
    } else {
        Step::Fetched
    }
}

// Keep the reference borrow and release off the ordinary object path.
#[cold]
fn unwrap_spl_reference(value: &mut Zval) {
    *value = std::mem::take(value).unref();
}

#[cfg(test)]
thread_local! {
    static OBJECT_PAIRS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Pair {
    /// In loops calling a method on the fetched value, the previous receiver
    /// is usually still owned by the collection. Release that buffered owner
    /// in registers. The cursor helper cannot run PHP or remove an owner.
    pub(super) fn emit_receiver_fetch(
        self,
        a: &mut Assembler,
        iter: u32,
        dst: u32,
        checked: Label,
        end: Label,
        slow: Label,
    ) {
        let abi = ZvalAbi::get();
        let ordinary = a.label();
        a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
        a.uxtb(MJ_SCR0, MJ_SCR0);
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj.into());
        a.b_cond(Cond::Ne, ordinary);
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, self.tmp, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
        a.b_cond(Cond::Ne, slow);
        a.ldr_w(MJ_SCR0, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
        a.cbz_w(MJ_SCR0, slow);
        a.ldr(MJ_SCR0, MJ_SCR1, 0);
        a.cmp_imm(MJ_SCR0, 1);
        a.b_cond(Cond::Ls, slow);

        // No outgoing argument packet is live at a framed FE_FETCH_R.
        const _: () = {
            assert!(size_of::<Entry>() <= 40);
            assert!(align_of::<Entry>() <= 8 && OFF_ARGV.is_multiple_of(8));
        };
        const KEY: i32 = OFF_ARGV as i32 + std::mem::offset_of!(Entry, 0) as i32;
        const VALUE: i32 = OFF_ARGV as i32 + std::mem::offset_of!(Entry, 1) as i32;
        let no_entry = a.label();
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);
        a.mov_imm64(ARG2, iter as u64);
        a.add_imm(ARG3, SP, OFF_ARGV as u16);
        a.call_abs(CALL_TMP, next_pair as *const () as usize);
        a.cmp_imm(RET0, Step::End as u16);
        a.b_cond(Cond::Hs, no_entry);

        // Keep the step in RET0 through both writes. Reload the count
        // because the fetched value may be the same object.
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
        a.ldr(MJ_SCR3, MJ_SCR1, 0);
        a.sub_imm(MJ_SCR3, MJ_SCR3, 1);
        a.str(MJ_SCR3, MJ_SCR1, 0);
        a.ldp(MJ_SCR1, MJ_SCR2, SP, VALUE);
        a.stp_slot(MJ_SCR1, MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
        a.ldp(RET1, MJ_SCR5, SP, KEY);
        let assign = a.label();
        emit_quiet_release::<true>(a, abi, MJ_SLOTS, self.cv, assign);
        a.stp_slot(RET1, MJ_SCR5, MJ_SLOTS, self.cv, MJ_SCR3);
        a.cbz(RET0, checked);
        a.b(self.next);
        a.bind(assign);
        a.stp_slot(RET1, MJ_SCR5, MJ_SLOTS, self.tmp, MJ_SCR3);
        a.b(self.assign);
        a.bind(no_entry);
        // The comparison above also distinguishes exhaustion from retry.
        a.b_cond(Cond::Eq, end);
        a.b(slow);
        a.bind(ordinary);
    }
}

/// Scan one representation of a retained array snapshot. On success SCR5
/// points to the value and SCR1 holds the next position. A hole advances only
/// the local cursor. A promoted slot must be read by the borrowing helper.
fn emit_fe_scan(
    a: &mut Assembler,
    abi: &ZvalAbi,
    stride_shift: u8,
    allow_read: bool,
    allow_ref: bool,
    exhausted: Label,
    fallback: Label,
) {
    let scan = a.label();
    a.bind(scan);
    a.cmp(MJ_SCR1, MJ_SCR4);
    a.b_cond(Cond::Hs, exhausted);
    a.add_lsl(MJ_SCR5, MJ_SCR3, MJ_SCR1, stride_shift);
    a.ldrb(MJ_SCR2, MJ_SCR5, 0);
    a.add_imm(MJ_SCR1, MJ_SCR1, 1);
    a.cmp_w_imm(MJ_SCR2, abi.slot_tag_hole as u16);
    a.b_cond(Cond::Eq, scan);
    if allow_read && abi.slot_read_fast {
        let not_read = a.label();
        a.cmp_w_imm(MJ_SCR2, abi.slot_tag_read as u16);
        a.b_cond(Cond::Ne, not_read);
        a.ldr(MJ_SCR5, MJ_SCR5, 8);
        if abi.slot_read_rc_delta != 0 {
            a.add_imm(MJ_SCR5, MJ_SCR5, abi.slot_read_rc_delta as u16);
        }
        a.ldrb(MJ_SCR2, MJ_SCR5, 0);
        a.bind(not_read);
    }
    a.cmp_w_imm(MJ_SCR2, 32);
    a.b_cond(Cond::Hs, fallback);
    let mask = if allow_ref {
        plain_tag_mask(abi) | (1u32 << abi.tag_ref)
    } else {
        plain_tag_mask(abi)
    };
    a.branch_tag(MJ_SCR2, mask, MJ_SCR4, OutsideMask(fallback));
}

/// Validate the key before committing the iterator. Inline retention keeps
/// the next position in SCR1 and the bucket value address in SCR5 live.
fn emit_fe_bucket_key(a: &mut Assembler, abi: &ZvalAbi, fallback: Label) {
    if abi.bucket_key_minus_val > 0 {
        a.add_imm(MJ_SCR3, MJ_SCR5, abi.bucket_key_minus_val as u16);
    } else {
        a.sub_imm(MJ_SCR3, MJ_SCR5, (-abi.bucket_key_minus_val) as u16);
    }
    let integer = a.label();
    let ready = a.label();
    a.ldrb(MJ_SCR4, MJ_SCR3, 0);
    a.cmp_w_imm(MJ_SCR4, abi.key_tag_int as u16);
    a.b_cond(Cond::Eq, integer);
    a.cmp_w_imm(MJ_SCR4, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, fallback);
    // The inline string key has the same representation as Zval::Str.
    a.ldp_slot(RET0, RET1, MJ_SCR3, 0, MJ_SCR4);
    emit_retain_plain(a, abi, 0xffff);
    a.b(ready);
    a.bind(integer);
    a.mov_imm64(RET0, abi.raw_long_tag_word);
    a.ldr(RET1, MJ_SCR3, 8);
    a.bind(ready);
}

/// Both layouts share destination checks, cursor commit, value acquisition
/// and release. The helper sees the original position on every guard miss.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_fe_fetch_inline(
    a: &mut Assembler,
    abi: &ZvalAbi,
    fe_off: u32,
    dst: u32,
    dst_is_tmp: bool,
    key: Operand,
    pair: Option<Pair>,
    end: Label,
    slow: Label,
    dtor_exit: Label,
    drop_slot: Label,
) {
    let done = a.label();
    if abi.slot_inline_matches_zval {
        let fallback = a.label();
        let exhausted = a.label();
        let hash = a.label();
        let commit = a.label();
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, dst, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
        a.b_cond(Cond::Eq, fallback);
        if let Some(pair) = &pair {
            // A direct key store elides both the write and the clear.
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, pair.tmp, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
            a.b_cond(Cond::Ne, fallback);
        } else if let Operand::Tmp(k) = key {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, k, fallback);
        }
        a.ldr(MJ_SCR3, SP, fe_off + 16);
        a.cbz(MJ_SCR3, fallback);
        a.ldr(MJ_SCR1, SP, fe_off + 8);
        a.ldr(MJ_SCR4, SP, fe_off + 24);
        // Bit 63 distinguishes 32-byte buckets from 16-byte packed slots.
        a.lsr_imm(MJ_SCR5, MJ_SCR4, 63);
        a.cbnz(MJ_SCR5, hash);
        let allow_read = key.is_unused();
        let allow_ref = !dst_is_tmp && abi.zref_fast_layout && key.is_unused();
        emit_fe_scan(a, abi, 4, allow_read, allow_ref, exhausted, fallback);
        if matches!(key, Operand::Tmp(_)) {
            a.mov_imm64(RET0, abi.raw_long_tag_word);
            a.sub_imm(RET1, MJ_SCR1, 1);
        }
        a.b(commit);

        a.bind(hash);
        if key.is_unused() || abi.slot_key_matches_zval {
            a.and_mask(MJ_SCR4, MJ_SCR4, 0x7FFF_FFFF_FFFF_FFFF, MJ_SCR0);
            emit_fe_scan(a, abi, 5, allow_read, allow_ref, exhausted, fallback);
            if matches!(key, Operand::Tmp(_)) {
                emit_fe_bucket_key(a, abi, fallback);
            }
        } else {
            a.b(fallback);
        }

        a.bind(commit);
        if allow_ref {
            let not_ref = a.label();
            a.ldrb(MJ_SCR2, MJ_SCR5, 0);
            a.cmp_w_imm(MJ_SCR2, abi.tag_ref as u16);
            a.b_cond(Cond::Ne, not_ref);
            a.ldr(MJ_SCR2, MJ_SCR5, 8);
            a.add_imm(MJ_SCR2, MJ_SCR2, abi.zref_rc_delta as u16);
            a.ldr(MJ_SCR0, MJ_SCR2, abi.zref_borrow_off);
            a.cbnz(MJ_SCR0, fallback);
            a.add_imm(MJ_SCR5, MJ_SCR2, abi.zref_val_off as u16);
            a.ldrb(MJ_SCR2, MJ_SCR5, 0);
            a.cmp_w_imm(MJ_SCR2, 32);
            a.b_cond(Cond::Hs, fallback);
            a.branch_tag(MJ_SCR2, plain_tag_mask(abi), MJ_SCR4, OutsideMask(fallback));
            a.bind(not_ref);
        }
        a.str(MJ_SCR1, SP, fe_off + 8);
        if let Some(pair) = pair {
            pair.emit(a, abi, dst);
        }
        if let Operand::Tmp(k) = key {
            a.stp_slot(RET0, RET1, MJ_SLOTS, k, MJ_SCR3);
        }
        a.ldp_slot(RET0, RET1, MJ_SCR5, 0, MJ_SCR3);
        emit_retain_plain(a, abi, plain_tag_mask(abi));
        emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, dst, drop_slot, dtor_exit);
        a.b(done);

        a.bind(exhausted);
        a.str(MJ_SCR1, SP, fe_off + 8);
        a.b(end);
        a.bind(fallback);
    }
    a.add_imm(ARG0, SP, fe_off as u16);
    a.slot_addr(ARG1, MJ_SLOTS, dst);
    if let Operand::Tmp(k) = key {
        a.slot_addr(ARG2, MJ_SLOTS, k);
    } else {
        a.mov_imm64(ARG2, 0);
    }
    a.mov_imm64(ARG3, u64::from(dst_is_tmp));
    a.call_abs(CALL_TMP, jit_fe_fetch_r_inline as *const () as usize);
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, slow);
    a.cmp_imm(RET0, 1);
    a.b_cond(Cond::Eq, end);
    a.bind(done);
}

/// A by-value array iterator owns one handle. Retire a shared handle
/// directly and reset all cursor fields for reuse. A final array owner or
/// a split-string snapshot can require real cleanup in the bridge.
pub(super) fn emit_finish_iterator(a: &mut Assembler, abi: &ZvalAbi, offset: u32, iter: u32) {
    let fallback = a.label();
    let clear = a.label();
    let done = a.label();
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, iter, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, OutsideMask(fallback));
    a.ldr(MJ_SCR0, SP, offset);
    a.cbz(MJ_SCR0, clear);
    a.ldr(MJ_SCR1, MJ_SCR0, 0);
    a.cmp_imm(MJ_SCR1, 1);
    a.b_cond(Cond::Ls, fallback);
    a.sub_imm(MJ_SCR1, MJ_SCR1, 1);
    a.str(MJ_SCR1, MJ_SCR0, 0);
    a.bind(clear);
    let zero = a.store_operand(MJ_SCR0, 0);
    a.stp(zero, zero, SP, offset as i32);
    a.stp(zero, zero, SP, offset as i32 + 16);
    emit_store_undef(a, abi, MJ_SLOTS, iter);
    a.b(done);
    a.bind(fallback);
    a.add_imm(ARG0, SP, offset as u16);
    a.slot_addr(ARG1, MJ_SLOTS, iter);
    a.call_abs(CALL_TMP, jit_fe_finish_inline as *const () as usize);
    a.bind(done);
}

pub(super) fn fe_key_assignment(ops: &[Op], ip: usize) -> Option<(u32, u32)> {
    if let Operand::Tmp(key) = ops[ip].result
        && let Some(assign) = ops.get(ip + 1)
        && ip + 2 < ops.len()
        && assign.code == Opcode::Assign
        && assign.result.is_unused()
        && assign.op2 == Operand::Tmp(key)
        && let Operand::Cv(dst) = assign.op1
        && assign.op1 != ops[ip].op2
    {
        Some((key, dst))
    } else {
        None
    }
}

/// Successful array fetches produce an owned integer or string key. Consume
/// it after the value write, retaining the ordinary Assign entry for aliases,
/// destructor exits, complex destinations and interpreter re-entry.
pub(super) fn emit_fe_key_assignment(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ops: &[Op],
    ip: usize,
    labels: &[Label],
    checked: Option<Label>,
) {
    if let Some((key, dst)) = fe_key_assignment(ops, ip) {
        emit_quiet_release::<true>(a, abi, MJ_SLOTS, dst, labels[ip + 1]);
        a.ldp_slot(RET0, RET1, MJ_SLOTS, key, MJ_SCR3);
        emit_store_undef(a, abi, MJ_SLOTS, key);
        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
        a.b(checked.unwrap_or(labels[ip + 2]));
    } else if let Some(entry) = checked {
        a.b(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::ArrayHandle;
    use crate::jit::arch::{MJ_SAVE_BYTES, align_frame_size};
    use crate::jit::memory::emit_code;
    use crate::zval::{ZRef, Zval};

    #[test]
    fn a_cursor_miss_preserves_position_and_a_leaf_miss_commits_once() {
        use crate::array::ZArray;
        use crate::vm::{Frame, iter::FeIter};
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.find_function(b"strlen").unwrap(), None);
        let arr = ArrayHandle::new(ZArray::from_list(vec![Zval::Ref(ZRef::new(Zval::Long(
            42,
        )))]));
        frame
            .cold_mut()
            .iters
            .push((7, FeIter::Arr { arr, pos: 0 }));
        vm.frames.push(frame);
        vm.error_handler_call = true;
        let mut out = std::mem::MaybeUninit::uninit();
        assert!(matches!(next_pair(&mut vm, 0, 8, &mut out), Step::Retry));
        assert!(matches!(next_pair(&mut vm, 0, 7, &mut out), Step::Fetched));
        // SAFETY: Fetched transfers one initialized key and value to the caller.
        let pair = unsafe { out.assume_init_read() };
        assert!(matches!(pair, (Zval::Long(0), Zval::Long(42))));
        assert!(matches!(next_pair(&mut vm, 0, 7, &mut out), Step::End));
    }

    #[test]
    fn framed_object_pairs_commit_once_before_key_aliases_and_leaf_misses() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = OBJECT_PAIRS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Row {
                function __construct(public string $text) {}
                function text(): string { return $this->text; }
            }
            class OtherRow extends Row {
                function text(): string { return strtoupper($this->text); }
            }
            function collectPairs($items, &$alias, $bind) {
                static $calls = 0;
                ++$calls;
                if ($bind) $key =& $alias;
                $out = '';
                foreach ($items as $key => $item) {
                    $value = $item->text();
                    $out .= $key . $value;
                }
                return $out;
            }
            $a = new Row('a');
            $b = new Row('b');
            $items = ['k' => $a, 3 => &$a, 9 => $b];
            $it = new ArrayIterator($items);
            for ($i=0; $i<160; ++$i) $v = collectPairs($it, $alias, false);
            echo $v, collectPairs($items, $alias, true), $alias;
            unset($it[3]);
            $it[9] = new OtherRow('c');
            echo collectPairs($it, $alias, true), $alias;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"ka3a9bka3a9b9ka9C9");
        assert!(OBJECT_PAIRS.get() - before > 200);
    }

    #[test]
    fn register_pair_retires_each_owner_once_and_resumes_after_the_value() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let abi = ZvalAbi::get();
        let mut a = Assembler::new();
        let frame = align_frame_size(MJ_SAVE_BYTES);
        let assign = a.label();
        let next = a.label();
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        a.mov(MJ_SCR5, ARG1);
        a.mov_imm64(RET0, abi.raw_long_tag_word);
        a.mov_imm64(RET1, 42);
        Pair {
            tmp: 2,
            cv: 1,
            assign,
            next,
        }
        .emit(&mut a, abi, 0);
        a.mov_imm64(RET0, 0);
        a.emit_func_epilogue(frame);
        a.bind(assign);
        a.mov_imm64(RET0, 1);
        a.emit_func_epilogue(frame);
        a.bind(next);
        a.mov_imm64(RET0, 2);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the wrapper takes three disjoint slots and a live plain
        // bucket, and returns the selected continuation as one C ABI word.
        let run: extern "C" fn(&mut [Zval; 3], &Zval) -> usize =
            unsafe { std::mem::transmute(entry) };

        let array = Zval::new_arr();
        let Zval::Arr(handle) = &array else {
            unreachable!()
        };
        let mut slots = [array.clone(), array.clone(), Zval::Undef];
        assert_eq!(run(&mut slots, &array), 2);
        assert_eq!(ArrayHandle::strong_count(handle), 2);
        assert!(matches!(slots[1], Zval::Long(42)));
        assert!(slots[2].is_undef());

        slots[1] = Zval::Ref(ZRef::new(Zval::Null));
        assert_eq!(run(&mut slots, &Zval::Long(9)), 1);
        assert_eq!(ArrayHandle::strong_count(handle), 1);
        assert!(matches!(
            slots,
            [Zval::Long(9), Zval::Ref(_), Zval::Long(42)]
        ));

        slots = [Zval::new_arr(), Zval::Null, Zval::Undef];
        assert_eq!(run(&mut slots, &array), 0);
        assert!(matches!(slots, [Zval::Arr(_), Zval::Null, Zval::Undef]));
        assert_eq!(ArrayHandle::strong_count(handle), 1);
    }
}
