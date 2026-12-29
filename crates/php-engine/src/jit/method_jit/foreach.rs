//! By-value array snapshot iteration and the optional key assignment.
//! The cursor is committed only after both the bucket and key are valid.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1,
    MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_VM, Op, Opcode, Operand, OutsideMask, RET0,
    RET1, SP, Vm, Zval, ZvalAbi, emit_guard_scalar_slot, emit_overwrite_slot_and_drop,
    emit_quiet_release, emit_retain_pair, emit_retain_plain, emit_store_undef, plain_tag_mask,
};
use crate::jit::abi::{FirstFetch, jit_fe_fetch_r_inline, jit_fe_reset_r_framed};
use crate::vm::iter::FeIter;
use std::mem::{MaybeUninit, offset_of};

/// Framed code has no materialization packet. Borrow those words for a
/// view of the top VM iterator. Its position lives in the iterator vector
/// or an exclusively owned SPL payload. Both retain the COW snapshot.
pub(super) const VIEW: u32 = super::OFF_PARENT_MAT_PKT;
#[repr(C)]
pub(super) struct FramedCursor {
    position: *mut usize,
    data: *const u8,
    length: usize,
    iter: u32,
}
const _: () = assert!(VIEW + size_of::<FramedCursor>() as u32 <= super::ir_loop::MISSED_HEADER);

impl FramedCursor {
    /// A nested reset can move the iterator vector. Reacquire both pointers
    /// after a pop, even if the enclosing iterator's ID is unchanged.
    #[inline]
    fn seed_top(view: &mut MaybeUninit<Self>, vm: &mut Vm<'_>, fi: usize) {
        let Some((id, cursor)) = vm.frames[fi]
            .cold
            .as_deref_mut()
            .and_then(|cold| cold.iters.last_mut())
        else {
            return;
        };
        match cursor {
            FeIter::Arr { arr, pos } => Self::seed(view, *id, arr, pos),
            FeIter::SplArr {
                obj,
                first,
                by_ref: false,
                ..
            } => {
                Self::seed_spl(view, *id, obj, first, None);
            }
            _ => {}
        }
    }

    #[inline(always)]
    fn seed(
        view: &mut MaybeUninit<Self>,
        iter: u32,
        arr: &crate::array::ArrayHandle,
        pos: &mut usize,
    ) {
        if let Some(slice) = arr.jit_fe_read_slice_ptr() {
            Self::publish(view, iter, pos, slice);
        }
    }

    #[inline(always)]
    fn publish(
        view: &mut MaybeUninit<Self>,
        iter: u32,
        position: *mut usize,
        (data, len, hash): (*const u8, usize, bool),
    ) {
        view.write(Self {
            position,
            data,
            length: len | (usize::from(hash) << 63),
            iter,
        });
        #[cfg(test)]
        SEEDS.set(SEEDS.get() + 1);
    }

    /// An exhausted view never advances, even on a loop backedge. Keep
    /// its zero position in the view itself, independent of frame growth.
    #[inline(always)]
    fn exhausted(view: &mut MaybeUninit<Self>, iter: u32) {
        let cursor = view.write(Self {
            position: std::ptr::null_mut(),
            data: std::ptr::null(),
            length: 0,
            iter,
        });
        cursor.position = &mut cursor.length;
        #[cfg(test)]
        SEEDS.set(SEEDS.get() + 1);
    }

    /// The fused reset or a VM fetch may already have consumed the current
    /// bucket. Normalize once to the next unread position. With no holes,
    /// leaving first set makes a VM retry read exactly that bucket or EOF.
    /// The boxed local cell and its array stay alive until FREE. Other PHP
    /// array owners must separate, and the slice guard excludes native aliases.
    fn seed_spl(
        view: &mut MaybeUninit<Self>,
        iter: u32,
        obj: &crate::object::ZObj,
        first: &mut bool,
        fetch_key: Option<bool>,
    ) -> Option<Option<(Zval, Zval)>> {
        crate::builtins::spl_array::with_exclusive_array(obj, |arr, cell| {
            let slice = arr.jit_fe_read_slice_ptr()?;
            if arr.len() != slice.1 {
                return None;
            }
            let mut pos = cell.get().saturating_add(usize::from(!*first)).min(slice.1);
            let entry = fetch_key.and_then(|keyed| {
                let (next, key, value) = arr.next_valid_entry(pos, keyed)?;
                pos = next;
                Some((key, value))
            });
            cell.set(pos);
            *first = true;
            Self::publish(view, iter, cell.as_ptr(), slice);
            Some(entry)
        })
    }
}

/// A successful reset owns the snapshot even if the first fetch is
/// separate or its destination needs a full value write. Object resets
/// run in the VM, so their first bridge publishes the view instead.
pub(super) struct ResetFetch {
    pub(super) first: Option<FirstFetch>,
    pub(super) iter: u32,
    pub(super) singleton: Option<Singleton>,
    #[cfg(test)]
    pub(super) pair: bool,
}

/// An exhausted singleton has no VM cursor. Check for a colliding ID
/// only when the frame has allocated cold state for an enclosing loop.
#[inline(always)]
fn iterator_absent(frame: &crate::vm::Frame, iter: u32) -> bool {
    frame
        .cold
        .as_deref()
        .is_none_or(|cold| !cold.iters.iter().any(|(id, _)| *id == iter))
}

/// Unwinding enumerates VM iterators for collectable values. Only a
/// scalar row can be retired like a string without running PHP.
#[inline(always)]
pub(super) fn singleton_value(value: &Zval) -> bool {
    crate::vm::execute::slot_is_safe_overwrite(value)
        || matches!(value, Zval::Arr(row) if row.has_only_scalars())
}

/// FirstFetch has already validated that these destinations and the
/// iterator are distinct. The key assignment still runs after FETCH.
pub(super) struct Singleton {
    dst: u32,
    key: Option<u32>,
}

impl Singleton {
    pub(super) fn new(fetch: &Op) -> Option<Self> {
        FirstFetch::new(fetch)?;
        let (Operand::Cv(dst) | Operand::Tmp(dst)) = fetch.op2 else {
            return None;
        };
        let key = match fetch.result {
            Operand::Tmp(k) => Some(k),
            _ => None,
        };
        Some(Self { dst, key })
    }

    #[inline(always)]
    pub(super) fn ready(&self, frame: &crate::vm::Frame, iter: u32) -> bool {
        use crate::vm::execute::slot_is_safe_overwrite;
        frame.slots[iter as usize].is_undef()
            && singleton_value(&frame.slots[self.dst as usize])
            && self
                .key
                .is_none_or(|k| slot_is_safe_overwrite(&frame.slots[k as usize]))
            && iterator_absent(frame, iter)
    }

    /// No iterator means EOF to the VM on redispatch. Keep the snapshot
    /// in the loop TMP for COW and refcounts until either tier runs FREE.
    #[inline(always)]
    pub(super) fn install(
        &self,
        frame: &mut crate::vm::Frame,
        iter: u32,
        snapshot: Zval,
        fetched: Zval,
        view: &mut MaybeUninit<FramedCursor>,
    ) {
        let slots = &mut frame.slots;
        // ready proved the iterator TMP was Undef and no PHP ran since.
        debug_assert!(slots[iter as usize].is_undef());
        std::mem::forget(std::mem::replace(&mut slots[iter as usize], snapshot));
        let dst = &mut slots[self.dst as usize];
        if matches!(dst, Zval::Arr(_)) {
            *dst = fetched;
        } else {
            crate::jit::abi::overwrite_scalar_slot(dst, fetched);
        }
        if let Some(k) = self.key {
            crate::jit::abi::overwrite_scalar_slot(&mut slots[k as usize], Zval::Long(0));
            #[cfg(test)]
            crate::jit::TEST_PAIR_FETCHES.set(crate::jit::TEST_PAIR_FETCHES.get() + 1);
        }
        FramedCursor::exhausted(view, iter);
        #[cfg(test)]
        {
            SINGLETONS.set(SINGLETONS.get() + 1);
            crate::jit::TEST_FIRST_FETCHES.set(crate::jit::TEST_FIRST_FETCHES.get() + 1);
        }
    }
}

unsafe extern "C" fn reset_and_seed<const MATCHING_FREE: bool>(
    vm: *mut Vm<'_>,
    fi: usize,
    src: *mut Zval,
    temporary: usize,
    plan: &ResetFetch,
    view: &mut MaybeUninit<FramedCursor>,
) -> usize {
    // Inspect the source before RESET can move the owner or FETCH can
    // overwrite the source CV. No PHP can run here. Only successful array
    // resets retain this exact snapshot through FREE.
    // SAFETY: the generated caller supplies a live, initialized source slot.
    let Zval::Arr(array) = (unsafe { &*src }) else {
        return 2;
    };
    let slice = array.jit_fe_read_slice_ptr();
    // SAFETY: the caller passes the active frame, as for framed RESET.
    let state = unsafe { &*vm };
    if let Some((data, 1, false)) = slice
        && let Some(singleton) = &plan.singleton
        // SAFETY: this is the only packed slot in a live snapshot. Its
        // storage stays pinned through the move to the iterator TMP.
        && let Some(value) = unsafe { &*data.cast::<crate::array_storage::ArraySlot<Zval>>() }.live_value()
        && singleton_value(value)
        && !state.jit_has_pending_events()
        && !state.timer.armed()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && singleton.ready(&state.frames[fi], plan.iter)
    {
        let fetched = crate::kernel::vec::clone_slot(value);
        // SAFETY: the source and bucket borrows ended above. A temporary
        // transfers its handle, while the CV keeps its own copy.
        let snapshot = if temporary != 0 {
            std::mem::take(unsafe { &mut *src })
        } else {
            Zval::Arr(array.clone())
        };
        // SAFETY: all source accesses have finished before slot writes.
        let state = unsafe { &mut *vm };
        singleton.install(&mut state.frames[fi], plan.iter, snapshot, fetched, view);
        return 3;
    }
    // SAFETY: the source borrow ended above. The frame and source slot
    // match the ordinary reset's calling convention.
    let status = unsafe {
        jit_fe_reset_r_framed::<MATCHING_FREE>(
            vm,
            fi,
            src,
            temporary,
            plan.iter,
            plan.first.as_ref(),
        )
    };
    if status == 4 {
        // An empty loop skipped FREE. Restore any enclosing snapshot.
        // SAFETY: RESET returned with the same frame still active.
        FramedCursor::seed_top(view, unsafe { &mut *vm }, fi);
    } else if matches!(status, 0 | 3) {
        #[cfg(test)]
        if status == 3 && plan.pair {
            crate::jit::TEST_PAIR_FETCHES.set(crate::jit::TEST_PAIR_FETCHES.get() + 1);
        }
        let Some(slice) = slice else { return status };
        if status == 3 && slice.1 == 1 {
            FramedCursor::exhausted(view, plan.iter);
        } else {
            // SAFETY: successful RESET just pushed this array iterator.
            let vm = unsafe { &mut *vm };
            if let Some((id, FeIter::Arr { pos, .. })) = vm.frames[fi]
                .cold
                .as_deref_mut()
                .and_then(|cold| cold.iters.last_mut())
            {
                FramedCursor::publish(view, *id, pos, slice);
            }
        }
    }
    status
}

/// A by-value array cursor normally stores an integer in the loop TMP.
/// An exhausted singleton owns the array or the elided literal's owner.
pub(super) extern "C" fn free_cached(vm: &mut Vm<'_>, fi: usize, iter: u32) -> usize {
    let frame = &mut vm.frames[fi];
    if matches!(frame.slots[iter as usize], Zval::Arr(_) | Zval::Str(_))
        && iterator_absent(frame, iter)
    {
        frame.slots[iter as usize] = Zval::Undef;
        return 1;
    }
    // SAFETY: this is the active frame and its validated iterator slot.
    unsafe { crate::jit::abi::jit_fe_free_framed(vm, fi, iter) }
}

/// FREE is already a bridge. Restore the parent after the pop and
/// any destructor work, without allocating a second native cursor.
unsafe extern "C" fn free_and_seed(
    vm: *mut Vm<'_>,
    fi: usize,
    iter: u32,
    view: &mut MaybeUninit<FramedCursor>,
) -> usize {
    // SAFETY: the caller passes a live frame as for ordinary framed FREE.
    let status = free_cached(unsafe { &mut *vm }, fi, iter);
    if status != 0 {
        // SAFETY: FREE has returned and the activation still owns this frame.
        FramedCursor::seed_top(view, unsafe { &mut *vm }, fi);
    }
    status
}

pub(super) fn emit_nested_free(a: &mut Assembler) {
    a.add_imm(ARG3, SP, VIEW as u16);
    a.call_abs(CALL_TMP, free_and_seed as *const () as usize);
}

pub(super) fn emit_cached_reset(a: &mut Assembler, plan: *const ResetFetch, matching_free: bool) {
    a.mov_imm64(ARG4, plan as u64);
    a.add_imm(ARG5, SP, VIEW as u16);
    let helper = if matching_free {
        reset_and_seed::<true> as *const ()
    } else {
        reset_and_seed::<false> as *const ()
    };
    a.call_abs(CALL_TMP, helper as usize);
}

pub(super) fn emit_singleton_eof(a: &mut Assembler, abi: &ZvalAbi, iter: u32, end: Label) {
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, iter, MJ_SCR3);
    a.branch_tag(
        MJ_SCR0,
        ((1 << abi.str_tag_limit) - 1) | (1 << abi.tag_arr),
        MJ_SCR3,
        super::InMask(end),
    );
}

/// A push can move the iterator vector and a pop can release the snapshot.
/// Invalidate before either opcode, even when the VM will execute it.
pub(super) fn invalidate_cursor(a: &mut Assembler) {
    // Redispatch still carries the resume IP in RET0.
    let zero = a.store_operand(MJ_SCR3, 0);
    a.str(zero, SP, VIEW);
}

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
    fn emit(&self, a: &mut Assembler, abi: &ZvalAbi, dst: u32) {
        let ordinary = a.label();
        // A shared, buffered receiver can be retired without a call. Keep
        // the key in registers on subsequent iterations over object arrays.
        super::slots::emit_receiver_release(a, abi, dst, ordinary);
        self.install(a, abi, dst);
        a.bind(ordinary);
    }

    fn install(&self, a: &mut Assembler, abi: &ZvalAbi, dst: u32) {
        let assign = a.label();
        a.ldp_slot(MJ_SCR1, MJ_SCR3, MJ_SCR5, 0, MJ_SCR4);
        emit_retain_pair(a, abi, plain_tag_mask(abi), MJ_SCR1, MJ_SCR3);
        a.stp_slot(MJ_SCR1, MJ_SCR3, MJ_SLOTS, dst, MJ_SCR4);

        emit_quiet_release::<true>(a, abi, MJ_SLOTS, self.cv, assign);
        a.stp_slot(RET0, RET1, MJ_SLOTS, self.cv, MJ_SCR3);
        a.b(self.next);
        a.bind(assign);
        a.stp_slot(RET0, RET1, MJ_SLOTS, self.tmp, MJ_SCR3);
        a.b(self.assign);
    }
}

#[repr(usize)]
enum Step {
    Fetched = 0,
    End = 1,
    Retry = 2,
    Assign = 3,
}

/// The emitter supplies three distinct frame slots. A retry must leave the
/// key temporary and both destinations untouched.
extern "C" fn next_pair(
    vm: &mut Vm<'_>,
    iter: u32,
    dst: &mut Zval,
    cv: &mut Zval,
    tmp: &mut Zval,
    view: Option<&mut MaybeUninit<FramedCursor>>,
) -> Step {
    #[cfg(test)]
    PAIR_BRIDGES.set(PAIR_BRIDGES.get() + 1);
    if !tmp.is_undef() {
        return Step::Retry;
    }
    let step = next_entry(vm, iter, dst, Some((cv, tmp)), view);
    #[cfg(test)]
    if matches!(step, Step::Fetched) {
        crate::jit::TEST_PAIR_FETCHES.set(crate::jit::TEST_PAIR_FETCHES.get() + 1);
    }
    step
}

extern "C" fn next_value(
    vm: &mut Vm<'_>,
    iter: u32,
    dst: &mut Zval,
    view: Option<&mut MaybeUninit<FramedCursor>>,
) -> Step {
    #[cfg(test)]
    VALUE_BRIDGES.set(VALUE_BRIDGES.get() + 1);
    next_entry(vm, iter, dst, None, view)
}

/// Only the cold iterator state is accessed through the VM. Neither bridge
/// can call PHP with live slot pointers. Observable SPL cursors must
/// follow seeks and store replacements made by the loop body.
#[inline(always)]
fn next_entry(
    vm: &mut Vm<'_>,
    iter: u32,
    dst: &mut Zval,
    keys: Option<(&mut Zval, &mut Zval)>,
    view: Option<&mut MaybeUninit<FramedCursor>>,
) -> Step {
    use crate::vm::execute::can_release_slot;

    if !can_release_slot(dst) {
        return Step::Retry;
    }
    let Some(frame) = vm.frames.last_mut() else {
        return Step::Retry;
    };
    let Some((id, cursor)) = frame.cold.as_deref_mut().and_then(|c| c.iters.last_mut()) else {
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
        } => {
            if let Some(view) = view
                && let Some(entry) =
                    FramedCursor::seed_spl(view, iter, obj, first, Some(keys.is_some()))
            {
                return match entry {
                    Some((key, value)) => install_entry::<false>(dst, keys, key, value),
                    None => Step::End,
                };
            }
            crate::builtins::spl_array::fetch_array_with(
                obj,
                first,
                keys.is_some(),
                #[inline(always)]
                |entry| match entry {
                    Some((key, value)) => install_entry::<true>(dst, keys, key, value),
                    None => Step::End,
                },
            )
            .unwrap_or(Step::Retry)
        }
        FeIter::Arr { arr, pos } => {
            let Some((next, key, value)) = arr.next_valid_entry(*pos, keys.is_some()) else {
                return Step::End;
            };
            *pos = next;
            if let Some(view) = view {
                FramedCursor::seed(view, iter, arr, pos);
            }
            install_entry::<false>(dst, keys, key, value)
        }
        _ => Step::Retry,
    }
}

#[inline(always)]
fn install_entry<const SPL: bool>(
    dst: &mut Zval,
    keys: Option<(&mut Zval, &mut Zval)>,
    key: Zval,
    value: Zval,
) -> Step {
    use crate::jit::abi::{overwrite_scalar_slot, release_guarded_slot};
    use crate::vm::execute::slot_is_safe_overwrite;

    // All owners were acquired before retiring either slot. Ordinary
    // arrays already dereference the bucket in next_valid_entry.
    match (dst, value) {
        (Zval::Obj(old), Zval::Obj(new)) => std::mem::replace(old, new).drop_borrow(),
        // A shared row can be replaced directly, without dispatching
        // through the generic release and reference checks again.
        (Zval::Arr(old), Zval::Arr(new)) => *old = new,
        (old, new) => {
            let new = if SPL && new.is_ref() {
                unwrap_reference(new)
            } else {
                new
            };
            release_guarded_slot(std::mem::replace(old, new));
        }
    }
    let Some((cv, tmp)) = keys else {
        return Step::Fetched;
    };
    match (cv, key) {
        (Zval::Long(old), Zval::Long(new)) => *old = new,
        (Zval::Str(old), Zval::Str(new)) => *old = new,
        (old, new) if slot_is_safe_overwrite(old) => overwrite_scalar_slot(old, new),
        (_, key) => {
            // The cursor and value are committed. Resume at ASSIGN once.
            *tmp = key;
            return Step::Assign;
        }
    }
    Step::Fetched
}

#[cold]
fn unwrap_reference(value: Zval) -> Zval {
    value.unref()
}

#[cfg(test)]
thread_local! {
    static SINGLETONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SEEDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VALUE_BRIDGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PAIR_BRIDGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Only a cached fetch can commit before a destructor-capable release.
pub(super) struct CachedFetch {
    pub(super) drop_slot: Label,
    pub(super) dtor_exit: Label,
}

/// A direct fetch enters the ordinary body label with all guards intact.
/// A key alias resumes at ASSIGN with the already fetched key in its TMP.
pub(super) fn emit_framed_fetch(
    a: &mut Assembler,
    iter: u32,
    dst: u32,
    pair: Option<Pair>,
    end: Label,
    slow: Label,
    cache: Option<CachedFetch>,
) {
    let done = a.label();
    if let Some(CachedFetch {
        drop_slot,
        dtor_exit,
    }) = cache
    {
        let seed = a.label();
        let fallback = a.label();
        let retry = a.label();
        let abi = ZvalAbi::get();
        a.ldr(MJ_SCR1, SP, VIEW);
        a.cbz(MJ_SCR1, seed);
        a.ldr_w(MJ_SCR0, SP, VIEW + offset_of!(FramedCursor, iter) as u32);
        a.cmp_u32(MJ_SCR0, iter, MJ_SCR3);
        a.b_cond(Cond::Ne, fallback);
        if let Some(pair) = &pair {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, pair.tmp, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
            a.b_cond(Cond::Ne, retry);
        }
        // A reference needs assignment through its cell. Keep the cursor
        // uncommitted for the VM and preserve SCR1 across this check.
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, dst, MJ_SCR3);
        a.branch_tag(
            MJ_SCR0,
            plain_tag_mask(abi) | (1 << abi.tag_undef),
            MJ_SCR4,
            OutsideMask(retry),
        );
        a.ldr(MJ_SCR1, MJ_SCR1, 0);
        a.ldr(MJ_SCR3, SP, VIEW + offset_of!(FramedCursor, data) as u32);
        a.ldr(MJ_SCR4, SP, VIEW + offset_of!(FramedCursor, length) as u32);
        emit_snapshot_scan(a, abi, pair.is_some(), abi.zref_fast_layout, end, fallback);

        a.ldr(MJ_SCR4, SP, VIEW);
        a.str(MJ_SCR1, MJ_SCR4, 0);
        if let Some(pair) = &pair {
            pair.emit(a, abi, dst);
            // The value write can call the release stub. Keep the owned key
            // live across it and let ASSIGN observe the new value exactly once.
            a.stp_slot(RET0, RET1, MJ_SLOTS, pair.tmp, MJ_SCR3);
        } else {
            let release = a.label();
            super::slots::emit_receiver_release(a, abi, dst, release);
            a.ldp_slot(RET0, RET1, MJ_SCR5, 0, MJ_SCR3);
            emit_retain_plain(a, abi, plain_tag_mask(abi));
            a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            a.b(done);
            a.bind(release);
        }
        a.ldp_slot(RET0, RET1, MJ_SCR5, 0, MJ_SCR3);
        emit_retain_plain(a, abi, plain_tag_mask(abi));
        emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, dst, drop_slot, dtor_exit);
        a.b(done);

        a.bind(retry);
        invalidate_cursor(a);
        a.b(slow);
        a.bind(fallback);
        // A retry may hand the cursor back to the interpreter. Only a
        // fresh, successful array fetch can publish the view again.
        invalidate_cursor(a);
        a.bind(seed);
        // Nested resets and redispatch may have discarded the exhausted
        // view. Its snapshot remains in the iterator TMP until FREE.
        emit_singleton_eof(a, abi, iter, end);
    }
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, iter as u64);
    a.slot_addr(ARG2, MJ_SLOTS, dst);
    let view = if pair.is_some() { ARG5 } else { ARG3 };
    if cache.is_some() {
        a.add_imm(view, SP, VIEW as u16);
    } else {
        a.mov_imm64(view, 0);
    }
    if let Some(pair) = pair {
        debug_assert!(dst != pair.cv && dst != pair.tmp && pair.cv != pair.tmp);
        a.slot_addr(ARG3, MJ_SLOTS, pair.cv);
        a.slot_addr(ARG4, MJ_SLOTS, pair.tmp);
        a.call_abs(CALL_TMP, next_pair as *const () as usize);
        a.cbz(RET0, pair.next);
        a.cmp_imm(RET0, Step::Retry as u16);
        a.b_cond(Cond::Lo, end);
        a.b_cond(Cond::Eq, slow);
        a.b(pair.assign);
    } else {
        a.call_abs(CALL_TMP, next_value as *const () as usize);
        a.cmp_imm(RET0, Step::End as u16);
        a.b_cond(Cond::Eq, end);
        a.b_cond(Cond::Hi, slow);
    }
    a.bind(done);
}

/// Scan one representation of a retained array snapshot. On success SCR5
/// points to the value and SCR1 holds the next position. A hole advances only
/// the local cursor. For keyed hash reads SCR3 retains the original bucket
/// address even when a promoted slot or reference redirects SCR5.
fn emit_fe_scan(
    a: &mut Assembler,
    abi: &ZvalAbi,
    stride_shift: u8,
    keyed_hash: bool,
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
    if keyed_hash {
        a.mov(MJ_SCR3, MJ_SCR5);
    }
    if abi.slot_read_fast {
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
    // Check the wrapper before the plain-value guard. No key has been
    // acquired yet, so an active borrow can retry with the original cursor.
    if allow_ref {
        let not_ref = a.label();
        a.cmp_w_imm(MJ_SCR2, abi.tag_ref as u16);
        a.b_cond(Cond::Ne, not_ref);
        a.ldr(MJ_SCR2, MJ_SCR5, 8);
        a.add_imm(MJ_SCR2, MJ_SCR2, abi.zref_rc_delta as u16);
        a.ldr(MJ_SCR0, MJ_SCR2, abi.zref_borrow_off);
        a.cbnz(MJ_SCR0, fallback);
        a.add_imm(MJ_SCR5, MJ_SCR2, abi.zref_val_off as u16);
        a.ldrb(MJ_SCR2, MJ_SCR5, 0);
        a.bind(not_ref);
    }
    a.cmp_w_imm(MJ_SCR2, 32);
    a.b_cond(Cond::Hs, fallback);
    a.branch_tag(MJ_SCR2, plain_tag_mask(abi), MJ_SCR4, OutsideMask(fallback));
}

/// A callback can promote a counted string key to ArraySlot::Read. Its
/// discriminant is specific to Key. Probe it separately and only reuse the
/// value-slot Rc offset when it resolves to the actual borrowed key.
fn promoted_key_tag(abi: &ZvalAbi) -> Option<u8> {
    use crate::{array::Key, array_storage::ArraySlot};
    static TAG: std::sync::OnceLock<Option<u8>> = std::sync::OnceLock::new();
    *TAG.get_or_init(|| {
        if !abi.slot_key_matches_zval || !abi.slot_read_fast {
            return None;
        }
        let mut slot = ArraySlot::new(Key::Int(0));
        drop(slot.read());
        let base = std::ptr::from_ref(&slot).cast::<u8>();
        let key = std::ptr::from_ref(&*slot).cast::<u8>();
        // SAFETY: the ABI checked a 16-byte slot with a leading tag. As
        // in the value-slot probe, validate the owner word against Deref
        // before ever following it in generated code.
        let (tag, owner, int_tag) =
            unsafe { (base.read(), base.add(8).cast::<usize>().read(), key.read()) };
        (tag >= abi.str_tag_limit
            && tag != abi.key_tag_int
            && int_tag == abi.key_tag_int
            && key.addr().checked_sub(owner) == Some(abi.slot_read_rc_delta as usize))
        .then_some(tag)
    })
}

/// Validate the key before committing the iterator. Inline retention keeps
/// the next position in SCR1 and the bucket value address in SCR5 live.
fn emit_fe_bucket_key(a: &mut Assembler, abi: &ZvalAbi, fallback: Label) {
    if abi.bucket_key_minus_val > 0 {
        a.add_imm(MJ_SCR3, MJ_SCR3, abi.bucket_key_minus_val as u16);
    } else {
        a.sub_imm(MJ_SCR3, MJ_SCR3, (-abi.bucket_key_minus_val) as u16);
    }
    let integer = a.label();
    let ready = a.label();
    a.ldrb(MJ_SCR4, MJ_SCR3, 0);
    a.cmp_w_imm(MJ_SCR4, abi.key_tag_int as u16);
    a.b_cond(Cond::Eq, integer);
    a.cmp_w_imm(MJ_SCR4, abi.str_tag_limit as u16);
    if let Some(tag) = promoted_key_tag(abi) {
        let string = a.label();
        a.b_cond(Cond::Lo, string);
        a.cmp_w_imm(MJ_SCR4, tag.into());
        a.b_cond(Cond::Ne, fallback);
        a.ldr(MJ_SCR3, MJ_SCR3, 8);
        if abi.slot_read_rc_delta != 0 {
            a.add_imm(MJ_SCR3, MJ_SCR3, abi.slot_read_rc_delta as u16);
        }
        a.ldrb(MJ_SCR4, MJ_SCR3, 0);
        a.cmp_w_imm(MJ_SCR4, abi.key_tag_int.into());
        a.b_cond(Cond::Eq, integer);
        a.cmp_w_imm(MJ_SCR4, abi.str_tag_limit.into());
        a.b_cond(Cond::Hs, fallback);
        a.bind(string);
    } else {
        a.b_cond(Cond::Hs, fallback);
    }
    // The borrowed Key::Str has the same representation as Zval::Str.
    a.ldp_slot(RET0, RET1, MJ_SCR3, 0, MJ_SCR4);
    emit_retain_plain(a, abi, 0xffff);
    a.b(ready);
    a.bind(integer);
    a.mov_imm64(RET0, abi.raw_long_tag_word);
    a.ldr(RET1, MJ_SCR3, 8);
    a.bind(ready);
}

/// SCR3 and SCR4 are the slice pointer and tagged length. On success a
/// keyed scan owns the key in RET0/RET1 on both method paths.
fn emit_snapshot_scan(
    a: &mut Assembler,
    abi: &ZvalAbi,
    keyed: bool,
    allow_ref: bool,
    exhausted: Label,
    fallback: Label,
) {
    let hash = a.label();
    let commit = a.label();
    // Bit 63 distinguishes 32-byte buckets from 16-byte packed slots.
    a.lsr_imm(MJ_SCR5, MJ_SCR4, 63);
    a.cbnz(MJ_SCR5, hash);
    emit_fe_scan(a, abi, 4, false, allow_ref, exhausted, fallback);
    if keyed {
        a.mov_imm64(RET0, abi.raw_long_tag_word);
        a.sub_imm(RET1, MJ_SCR1, 1);
    }
    a.b(commit);

    a.bind(hash);
    if !keyed || abi.slot_key_matches_zval {
        a.and_mask(MJ_SCR4, MJ_SCR4, 0x7FFF_FFFF_FFFF_FFFF, MJ_SCR0);
        emit_fe_scan(a, abi, 5, keyed, allow_ref, exhausted, fallback);
        if keyed {
            emit_fe_bucket_key(a, abi, fallback);
        }
    } else {
        a.b(fallback);
    }

    a.bind(commit);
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
        emit_snapshot_scan(
            a,
            abi,
            !key.is_unused(),
            !dst_is_tmp && abi.zref_fast_layout,
            exhausted,
            fallback,
        );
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
    a.call_abs(
        CALL_TMP,
        jit_fe_fetch_r_inline::<false> as *const () as usize,
    );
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
    a.mov_imm64(ARG2, 0);
    a.mov_imm64(ARG3, 0);
    a.call_abs(
        CALL_TMP,
        jit_fe_fetch_r_inline::<true> as *const () as usize,
    );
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
    fn packed_singleton_reset_retains_only_the_loop_slot_until_free() {
        use crate::array::ZArray;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = crate::vm::Frame::new(vm.find_function(b"strlen").unwrap(), None);
        frame.slots.resize_undef(4);
        vm.frames.push(frame);
        for temporary in [false, true] {
            for keyed in [false, true] {
                let key = keyed.then_some(2);
                let fetch = Op::new(
                    Opcode::FeFetchR,
                    Operand::Tmp(0),
                    Operand::Cv(1),
                    key.map_or(Operand::Unused, Operand::Tmp),
                    1,
                );
                let plan = ResetFetch {
                    first: FirstFetch::new(&fetch),
                    iter: 0,
                    singleton: Some(Singleton { dst: 1, key }),
                    pair: keyed,
                };
                let owner = ArrayHandle::new(ZArray::from_list(vec![Zval::str("item")]));
                vm.frames[0].slots[3] = Zval::Arr(owner.clone());
                vm.frames[0].slots[2] = Zval::Null;
                let src = std::ptr::from_mut(&mut vm.frames[0].slots[3]);
                let mut view = MaybeUninit::uninit();
                // SAFETY: live frame, distinct source and validated FETCH slots.
                let status = unsafe {
                    reset_and_seed::<true>(
                        &mut vm,
                        0,
                        src,
                        usize::from(temporary),
                        &plan,
                        &mut view,
                    )
                };
                assert_eq!(status, 3);
                assert!(vm.frames[0].cold.is_none());
                assert_eq!(vm.frames[0].slots[3].is_undef(), temporary);
                assert_eq!(
                    ArrayHandle::strong_count(&owner),
                    if temporary { 2 } else { 3 }
                );
                assert!(matches!(&vm.frames[0].slots[1], Zval::Str(v) if v.as_bytes() == b"item"));
                assert_eq!(matches!(vm.frames[0].slots[2], Zval::Long(0)), keyed);
                // SAFETY: the committed singleton publishes its exhausted view.
                let cursor = unsafe { view.assume_init_ref() };
                assert_eq!(cursor.length, 0);
                assert!(std::ptr::eq(cursor.position, &cursor.length));
                assert_eq!(free_cached(&mut vm, 0, 0), 1);
                assert!(vm.frames[0].slots[0].is_undef());
                assert_eq!(
                    ArrayHandle::strong_count(&owner),
                    if temporary { 1 } else { 2 }
                );
            }
        }
    }

    #[test]
    fn singleton_list_fetch_commits_the_temporary_and_stops_at_eof() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = SINGLETONS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function rows($rows) {
                static $n = 0; ++$n;
                $out = '';
                foreach ($rows as $k => [$v]) $out .= $k . $v;
                foreach ($rows as [$v]) $out .= $v;
                return $out;
            }
            for ($i=0; $i<160; ++$i) $out = rows([[7]]);
            echo $out, '|', rows([[8], [9]]), '|', rows([]);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"077|081989|");
        assert!(SINGLETONS.get() - before > 160);
    }

    #[test]
    fn singleton_loops_preserve_aliases_cow_and_exception_cleanup() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = SINGLETONS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function visitOne($rows, $s, &$ref, $bind) {
                static $n = 0; ++$n;
                if ($bind) $v =& $ref;
                $out = '';
                foreach ($rows as $k => $v) {
                    $rows[] = 9;
                    $out .= $k . $v;
                }
                foreach ([$s] as $w) $out .= $w;
                foreach ([$s . '!'] as $i => $w) $out .= $i . $w;
                return $out;
            }
            function caught($s) {
                static $n = 0; ++$n;
                try { foreach ([$s] as $v) { throw new Exception($v); } }
                catch (Exception $e) { return $e->getMessage(); }
            }
            for ($i=0; $i<120; ++$i) {
                $a = visitOne(['a'], 'b', $ref, false);
                $b = caught('ok');
            }
            echo $a, $b, '|', visitOne([4=>'x'], 'z', $ref, true), $ref;
            $v = 5;
            echo '|', visitOne([&$v], 's', $ref, false);
            echo '|', visitOne([], 'e', $ref, false);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"0ab0b!ok|4xz0z!x|05s0s!|e0e!");
        assert!(SINGLETONS.get() - before > 100);
    }

    #[test]
    fn private_spl_hash_fetches_fifty_object_pairs_with_one_bridge() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let pairs = PAIR_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Rows implements IteratorAggregate {
                public array $items = [];
                function getIterator(): Traversable { return new ArrayIterator($this->items); }
            }
            function collect($rows) {
                static $calls = 0;
                ++$calls;
                $sum = 0;
                foreach ($rows as $key => $row) $sum += strlen($key) * $row->n;
                return $sum;
            }
            $rows = new Rows;
            for ($i = 1; $i <= 50; ++$i) $rows->items['k'.$i] = (object)['n' => $i];
            for ($i = 0; $i < 100; ++$i) collect([]);
            echo collect($rows);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"3780");
        assert_eq!(PAIR_BRIDGES.get() - pairs, 1);
    }

    #[test]
    fn private_spl_pairs_reseed_after_nested_free() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let pairs = PAIR_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Rows implements IteratorAggregate {
                function __construct(public array $items) {}
                function getIterator(): Traversable { return new ArrayIterator($this->items); }
            }
            function pairs($rows, $nested) {
                static $calls = 0;
                ++$calls;
                $sum = 0;
                foreach ($rows as $key => $value) {
                    $sum += ($key + 1) * $value;
                    if ($nested && $key === 5) {
                        foreach ([3, 4] as $v) $sum += $v;
                    }
                }
                return $sum;
            }
            for ($i = 0; $i < 100; ++$i) pairs([1, 2], false);
            echo pairs(new Rows(range(1, 50)), true);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"42932");
        assert_eq!(PAIR_BRIDGES.get() - pairs, 1);
    }

    #[test]
    fn spl_snapshots_preserve_fallbacks_live_cursors_and_destructors() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Rows implements IteratorAggregate {
                function __construct(public array $items, public $weak = false) {}
                function getIterator(): Traversable {
                    $it = new ArrayIterator($this->items);
                    if ($this->weak) $this->weak = WeakReference::create($it);
                    return $it;
                }
            }
            function visit($rows, $mode) {
                static $calls = 0;
                ++$calls;
                $out = '';
                try {
                    foreach ($rows as $k => $v) {
                        $out .= $k . $v;
                        if ($k !== 1) continue;
                        if ($mode === 1) $alias =& $v;
                        if ($mode === 2) throw new Exception('stop');
                        if ($mode === 3) $rows->seek(2);
                        if ($mode === 4) $rows->weak->get()->offsetSet(2, 'X');
                        if ($mode === 5) $rows->items[2] = 'Y';
                        if ($mode === 6) break;
                        if ($mode === 7 && $v === 'b') $rows->exchangeArray(['m','n','o','p']);
                    }
                } catch (Exception $e) { $out .= $e->getMessage(); }
                return $out . ($alias ?? '') . '|';
            }
            $a = ['a', 'b', 'c', 'd'];
            for ($i = 0; $i < 100; ++$i) visit($a, 0);
            echo visit(new Rows($a), 1), visit(new Rows($a), 2), visit(new Rows([]), 0);
            $sparse = $a;
            unset($sparse[1]);
            echo visit(new Rows($sparse), 0);
            $it = new ArrayIterator($a);
            echo visit($it, 3), visit(new Rows($a, true), 4), visit(new Rows($a), 5);
            echo visit(new ArrayObject($a), 7);
            class Watch extends ArrayIterator {
                function __destruct() { echo 'drop', $this->key(), '|'; }
            }
            class Watched implements IteratorAggregate {
                function getIterator(): Traversable { return new Watch(['a','b','c']); }
            }
            echo visit(new Watched, 6);
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"0a1b2c3dd|0a1bstop||0a2c3d|0a1b3d|0a1b2X3d|0a1b2c3d|0a1b2o3p|drop1|0a1b|"
        );
    }

    #[test]
    fn private_spl_iteration_preserves_visible_gc_roots() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Rows implements IteratorAggregate {
                function getIterator(): Traversable { return new ArrayIterator([1, 2, 3, 4]); }
            }
            function roots($rows) {
                static $n = 0;
                ++$n;
                $before = gc_status()['roots'];
                foreach ($rows as $k => $v) echo gc_status()['roots'] - $before;
                if ($rows) echo ':', gc_status()['roots'] - $before;
            }
            for ($i = 0; $i < 80; ++$i) roots([]);
            $rows = new Rows;
            gc_collect_cycles();
            // Register the aggregate separately to measure only its iterator.
            $owner = $rows;
            unset($owner);
            roots($rows);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"1111:0");
    }

    #[test]
    fn a_cursor_miss_preserves_position_and_a_key_alias_commits_once() {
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
        let mut dst = Zval::Ref(ZRef::new(Zval::Null));
        let mut cv = Zval::Undef;
        let mut tmp = Zval::Undef;
        assert!(matches!(
            next_pair(&mut vm, 8, &mut dst, &mut cv, &mut tmp, None),
            Step::Retry
        ));
        assert!(matches!(
            next_pair(&mut vm, 7, &mut dst, &mut cv, &mut tmp, None),
            Step::Retry
        ));
        std::mem::swap(&mut dst, &mut cv);
        assert!(matches!(
            next_pair(&mut vm, 7, &mut dst, &mut cv, &mut tmp, None),
            Step::Assign
        ));
        assert!(matches!(
            (&dst, &cv, &tmp),
            (Zval::Long(42), Zval::Ref(_), Zval::Long(0))
        ));
        tmp = Zval::Undef;
        assert!(matches!(
            next_pair(&mut vm, 7, &mut dst, &mut cv, &mut tmp, None),
            Step::End
        ));
    }

    #[test]
    fn framed_values_follow_live_seeks_and_dereference_buckets() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = VALUE_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function valuesOf($rows, $seek = false) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($rows as $value) {
                    $out .= $value;
                    if ($seek && $value === 'a') $rows->seek(1);
                }
                return $out;
            }
            $v = 'a';
            $rows = ['one' => &$v, 'gone' => 'x', 5 => 'b', 7 => 'c'];
            unset($rows['gone']);
            $it = new ArrayIterator($rows);
            for ($i=0; $i<160; ++$i) $s = valuesOf($it);
            echo $s, valuesOf($rows), valuesOf($it, true);
            $v = 'z';
            $view = (new ArrayObject($rows))->getIterator();
            echo valuesOf($view), (int)$view->valid();
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"abcabcaczbc0");
        assert!(VALUE_BRIDGES.get() - before > 200);
    }

    #[test]
    fn framed_object_pairs_commit_once_before_key_aliases_and_leaf_misses() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = PAIR_BRIDGES.get();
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
        assert!(PAIR_BRIDGES.get() - before > 200);
    }

    #[test]
    fn framed_pairs_keep_the_snapshot_across_calls_and_reseed_after_unwind() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let seeds = SEEDS.get();
        let pairs = PAIR_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function visitPair($v, $k) {
                if ($v === '!') throw new Exception($k);
                return $k . strtoupper($v);
            }
            function walkPairs($rows, $inner = null) {
                static $visits = 0;
                ++$visits;
                $out = '';
                foreach ($rows as $k => $v) {
                    $out .= visitPair($v, $k);
                    if ($inner === null || $k !== 1) continue;
                    try {
                        foreach ($inner as $i => $s) {
                            $out .= visitPair($s, $i);
                            if ($i === 1) break;
                        }
                    } catch (Exception $e) {
                        $out .= 'caught' . $e->getMessage();
                    }
                }
                return $out;
            }
            $rows = ['a', 'b', 'c', 'd', 'e'];
            for ($i = 0; $i < 160; ++$i) $out = walkPairs($rows);
            echo $out, '|', walkPairs($rows, ['x', 'y', 'z']), '|',
                 walkPairs($rows, ['x', '!', 'z']), '|',
                 walkPairs($rows, new ArrayIterator(['x', 'y', 'z']));
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"0A1B2C3D4E|0A1B0X1Y2C3D4E|0A1B0Xcaught12C3D4E|0A1B0X1Y2C3D4E"
        );
        assert!(SEEDS.get() - seeds > 100);
        // SPL and the first outer fetch after an unwind can need a
        // bridge. Ordinary calls and successful nested FREE keep the view.
        assert!(PAIR_BRIDGES.get() - pairs < 12);
    }

    #[test]
    fn nested_array_pops_restore_live_positions_without_pair_bridges() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let seeds = SEEDS.get();
        let pairs = PAIR_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function nested($outer, $inner, $one, $empty) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($outer as $k => $v) {
                    foreach ($inner as $i => $w) {
                        foreach ($one as $j => $x) {
                            foreach ($one as $l => $y) {
                                foreach (['literal', 'next'] as $m => $z) {
                                    $out .= $k . $v . $i . $w . $j . $l . $m;
                                    break;
                                }
                            }
                        }
                        if ($i === 1) break;
                    }
                    if ($k === 'b') {
                        foreach ($empty as $e => $ignored) $out .= 'unexpected';
                    }
                }
                return $out;
            }
            // Compile before the frame has ever needed five iterators.
            for ($i = 0; $i < 80; ++$i) nested([], [], [], []);
            $rows = ['a' => 'A', 'b' => 'B'];
            // Force iterator vector growth, then mix ordinary and exhausted views.
            echo strlen(nested($rows, ['x','y','z'], ['!', '?'], [])), '|';
            for ($i = 0; $i < 120; ++$i)
                $out = nested($rows, ['x','y','z'], ['!'], []);
            echo $out;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"112|aA0x000aA1y000bB0x000bB1y000");
        // Nested FREE can expose either a live cursor or an exhausted
        // singleton. Neither should require a fetch bridge.
        assert!(SEEDS.get() - seeds > 1000);
        assert_eq!(PAIR_BRIDGES.get(), pairs);
    }

    #[test]
    fn literal_snapshots_stay_frameless_and_spl_rows_follow_the_live_cursor() {
        use crate::jit::FramelessState;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let pairs = PAIR_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function literals() {
                $n = 0;
                foreach ([] as $v) ++$n;
                foreach ([3, 5, 7] as $i => $v) $n += $i * $v;
                return $n;
            }
            function liveRows($rows, $seek) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($rows as $i => $row) {
                    $out .= $i . $row[0];
                    if ($seek && $i === 0) $rows->seek(1);
                }
                return $out;
            }
            $rows = new ArrayIterator([['a'],['b'],['c']]);
            for ($i = 0; $i < 120; ++$i) {
                $n = literals();
                $s = liveRows($rows, false);
            }
            echo $n, '|', $s, '|', liveRows($rows, true);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"19|0a1b2c|0a2c");
        assert!(PAIR_BRIDGES.get() - pairs > 100);
        let jit = vm.functions[b"literals".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        let state = jit.frameless_state.borrow();
        let FramelessState::Compiled(f) = &*state else {
            panic!()
        };
        assert_eq!(f.meta.exit_score.get(), 0);
    }

    #[test]
    fn framed_nested_loops_reacquire_the_outer_snapshot() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function nestedPairs($rows, $inner) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($rows as $k => $v) {
                    $out .= $k . $v;
                    if ($v !== 'c') continue;
                    foreach ($inner as $i => $s) {
                        $out .= $i . $s;
                        if ($i === 1 && $inner instanceof ArrayIterator) $inner->seek(2);
                    }
                }
                return $out;
            }
            $rows = ['a', 'b', 'c', 'd', 'e'];
            $inner = ['x', 'y', 'z', 'w'];
            for ($i = 0; $i < 160; ++$i) $v = nestedPairs($rows, $inner);
            echo $v, '|', nestedPairs($rows, new ArrayIterator($inner));
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"0a1b2c0x1y2z3w3d4e|0a1b2c0x1y3w3d4e");
    }

    #[test]
    fn framed_snapshots_skip_repeated_bridges_and_follow_cow() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let seeds = SEEDS.get();
        let pairs = PAIR_BRIDGES.get();
        let values = VALUE_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function pairsOf($rows) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($rows as $k => $v) {
                    $out .= $k . $v;
                    if ($k === 1) { unset($rows[3]); $rows[] = 'new'; }
                }
                return $out;
            }
            function valuesOnly($rows) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($rows as $v) $out .= $v;
                return $out;
            }
            function aliases($rows) {
                static $calls = 0;
                ++$calls;
                $out = '';
                foreach ($rows as $v => $v) $out .= $v;
                return $out;
            }
            $packed = ['a','b','c','d','e','f','g'];
            unset($packed[2]);
            $mixed = $packed;
            $mixed['extra'] = 'z';
            unset($mixed[4]);
            for ($i=0; $i<160; ++$i) {
                $p = pairsOf($packed);
                $h = pairsOf($mixed);
                $v = valuesOnly($mixed);
                $a = aliases($mixed);
            }
            echo $p, '|', $h, '|', $v, '|', $a;
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"0a1b3d4e5f6g|0a1b3d5f6gextraz|abdfgz|01356extra"
        );
        // RESET publishes each view. Neither the second element nor
        // exhaustion should require a separate fetch bridge.
        assert!(SEEDS.get() - seeds > 300);
        assert_eq!(PAIR_BRIDGES.get(), pairs);
        assert_eq!(VALUE_BRIDGES.get(), values);
    }

    #[test]
    fn framed_hash_releases_private_rows_and_strings_without_fetch_bridges() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let seeds = SEEDS.get();
        let pairs = PAIR_BRIDGES.get();
        let values = VALUE_BRIDGES.get();
        assert_eq!(
            vm.run_direct(
                r#"
                function rows($data, $mutate) {
                    static $calls = 0;
                    ++$calls;
                    if ($mutate) {
                        $copy = $data;
                        foreach ($copy as &$cell) { $cell[0]++; }
                        unset($cell);
                        echo $copy['key1'][0], '|';
                    }
                    $out = '';
                    $row = ['private'];
                    foreach ($data as $key => $row) {
                        $out .= $key . $row[0];
                        $row[] = $key;
                        $key .= '-changed';
                    }
                    foreach ($data as $key => $row) {
                        $row = $key . '-private';
                        $out .= $row;
                    }
                    foreach ($data as $row) {
                        $out .= $row[0];
                        $row[] = 99;
                    }
                    return $out;
                }
                for ($i=0; $i<12; ++$i) rows([], false);
                $data = [];
                for ($i=1; $i<=3; ++$i) $data['key'.$i] = [$i];
                // Keep the original keys across a callback, promoting their slots.
                array_map(static fn($row) => $row[0], $data);
                for ($i=0; $i<100; ++$i) $s = rows($data, false);
                echo $s, '|', rows($data, true), '|', count($data['key1']);
                "#,
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"key11key22key33key1-privatekey2-privatekey3-private123|2|key11key22key33key1-privatekey2-privatekey3-private123|1"
        );
        assert!(SEEDS.get() - seeds > 200);
        assert_eq!(PAIR_BRIDGES.get(), pairs);
        assert_eq!(VALUE_BRIDGES.get(), values);
    }

    #[test]
    fn framed_value_destructor_precedes_aliased_key_assignment_and_can_throw() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class WatchKey {
                    public $key;
                    function __construct(&$key, public $fail) { $this->key =& $key; }
                    function __destruct() {
                        echo 'drop-', $this->key, '|';
                        if ($this->fail) throw new Exception('stop');
                    }
                }
                function visitRows($data, &$key, $watch, $fail) {
                    static $calls = 0;
                    ++$calls;
                    try {
                        foreach ($data as $key => $value) {
                            if (!$watch) continue;
                            echo $key, $value, '|';
                            if ($key === 'first') $value = [new WatchKey($key, $fail)];
                        }
                    } catch (Exception $e) {
                        echo $e->getMessage(), '-', $key, '|';
                    }
                }
                $data = ['first' => 1, 'second' => 2];
                for ($i=0; $i<100; ++$i) visitRows($data, $key, false, false);
                visitRows($data, $key, true, false);
                visitRows($data, $key, true, true);
                echo $key;
                "#,
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"first1|drop-first|second2|first1|drop-first|stop-first|first"
        );
    }

    #[test]
    fn inline_fetch_retains_referenced_objects_and_keeps_the_bucket_key() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::object::ZObj;
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let abi = ZvalAbi::get();
        assert!(abi.zref_fast_layout && abi.slot_read_fast && abi.slot_key_matches_zval);
        let obj =
            ZObj::new_unregistered_for_probe(vm.find_class_noload(b"closure").unwrap(), vec![]);
        let reference = ZRef::new(Zval::Obj(obj.clone()));
        let packed = [
            ArraySlot::hole(),
            ArraySlot::new(Zval::Ref(reference.clone())),
        ];
        let mut bucket = Bucket {
            key: ArraySlot::new(Key::Str(ZStr::from("key"))),
            val: ArraySlot::new(Zval::Ref(reference.clone())),
        };
        let _read = bucket.val.read();
        let _key_read = bucket.key.read();
        for keyed in [false, true] {
            let mut a = Assembler::new();
            let off = MJ_SAVE_BYTES;
            let frame = align_frame_size(off + 32);
            let miss = a.label();
            let hit = a.label();
            let assign = a.label();
            let drop_slot = a.label();
            a.emit_func_prologue(frame);
            a.mov(MJ_SLOTS, ARG0);
            // Zero owner and position make the Rust fallback return Retry.
            // Only native fetches can reach the successful continuation.
            a.mov_imm64(MJ_SCR3, 0);
            a.stp(MJ_SCR3, MJ_SCR3, SP, off as i32);
            a.stp(ARG1, ARG2, SP, off as i32 + 16);
            emit_fe_fetch_inline(
                &mut a,
                abi,
                off,
                0,
                false,
                if keyed {
                    Operand::Tmp(2)
                } else {
                    Operand::Unused
                },
                keyed.then_some(Pair {
                    tmp: 2,
                    cv: 1,
                    assign,
                    next: hit,
                }),
                miss,
                miss,
                miss,
                drop_slot,
            );
            a.bind(hit);
            a.ldr(RET0, SP, off + 8);
            a.emit_func_epilogue(frame);
            a.bind(drop_slot);
            a.bind(assign);
            a.bind(miss);
            a.mov_imm64(RET0, 0);
            a.emit_func_epilogue(frame);
            let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
            // SAFETY: the wrapper receives three scalar slots and a live
            // packed or hash slice with the same layout as JitFeIter.
            let run: extern "C" fn(&mut [Zval; 3], *const u8, usize) -> usize =
                unsafe { std::mem::transmute(entry) };
            for (base, len, next) in [
                (packed.as_ptr().cast(), 2, 2),
                (
                    std::ptr::from_ref(&bucket.val).cast(),
                    (1usize << 63) | 1,
                    1,
                ),
            ] {
                let mut slots = [Zval::Undef, Zval::Undef, Zval::Undef];
                let borrow = reference.borrow();
                assert_eq!(run(&mut slots, base, len), 0);
                assert!(slots.iter().all(Zval::is_undef));
                drop(borrow);
                assert_eq!(run(&mut slots, base, len), next);
                assert!(matches!(&slots[0], Zval::Obj(o) if ZObj::ptr_eq(o, &obj)));
                assert_eq!(obj.refcount(), 3);
                if !keyed {
                    assert!(slots[1].is_undef());
                } else if next == 2 {
                    assert!(matches!(slots[1], Zval::Long(1)));
                } else {
                    assert!(matches!(&slots[1], Zval::Str(k) if k.as_bytes() == b"key"));
                }
                assert!(slots[2].is_undef());
                drop(slots);
                assert_eq!(obj.refcount(), 2);
            }
        }
    }

    #[test]
    fn register_pair_retires_each_owner_once_and_resumes_after_the_value() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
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

        let obj = crate::object::ZObj::new(
            vm.find_class_noload(b"stdclass").unwrap(),
            vec![],
            crate::object::Extra::None,
        );
        slots = [Zval::Obj(obj.clone()), Zval::Null, Zval::Undef];
        assert_eq!(run(&mut slots, &Zval::Long(8)), 0);
        assert_eq!(obj.refcount(), 2);
        drop(obj.clone());
        assert!(obj.is_buffered_and_shared());
        assert_eq!(run(&mut slots, &Zval::Long(8)), 2);
        assert_eq!(obj.refcount(), 1);
        assert!(matches!(
            slots,
            [Zval::Long(8), Zval::Long(42), Zval::Undef]
        ));
        slots[0] = Zval::Obj(obj);
        assert_eq!(run(&mut slots, &Zval::Long(9)), 0);
        assert!(matches!(&slots[0], Zval::Obj(o) if o.refcount() == 1));

        slots = [Zval::new_arr(), Zval::Null, Zval::Undef];
        assert_eq!(run(&mut slots, &array), 0);
        assert!(matches!(slots, [Zval::Arr(_), Zval::Null, Zval::Undef]));
        assert_eq!(ArrayHandle::strong_count(handle), 1);
    }
}
