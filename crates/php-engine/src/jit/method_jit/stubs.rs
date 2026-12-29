//! Request-local method entries. Each mode has its own release semantics.
//! Lookup borrows the caller's outgoing packet. Cleanup reuses the method
//! frame and returns directly to the original native caller.

use super::{
    FE_ITER_STRIDE, FRAME_RAW_END, OFF_CALL_TARGET, OFF_CALLEE_ENTRY, OFF_CALLEE_THIS,
    OFF_FE_ITERS, OFF_SAVED_SP, emit_store_undef,
};
use super::{InMask, OutsideMask, returns::FramelessCleanup, type_guards::TagBranch};
use crate::class::ClassEntryData;
use crate::jit::abi::{
    FramelessMeta, METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN, ZvalAbi, jit_array_count,
    jit_drop_value, jit_fe_fetch_r_inline, jit_prepare_method_call, jit_reset_frameless_slots,
    jit_update_ref, jit_zval_clone_raw,
};
use crate::jit::arch::CALLER_SP_OFFSET;
use crate::jit::arch::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, Cond, Label, MJ_SAVED_SP, MJ_SCR0, MJ_SCR1,
    MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_TIMEOUT, MJ_VM, RET0, RET1,
    Reg, SP, align_frame_size,
};
use crate::jit::memory::emit_code;
use crate::vm::Vm;
use crate::zval::Zval;

/// The release bridge drains destructors only in framed code. Keep separate
/// sets for the two modes, including truth tests that consume a temporary.
pub(in crate::jit) struct MethodStubs {
    pub(super) retain: usize,
    pub(super) release: usize,
    pub(super) truth: [usize; 2],
    pub(super) method_lookup: usize,
    pub(super) framed_call: usize,
    pub(super) ref_store: usize,
    frameless_return: Option<ReturnStubs>,
}

// Keep one unrolled group per request, shared by all small methods.
const SHORT_SLOTS: u16 = 8;

struct ReturnStubs {
    long: usize,
    scalar_long: usize,
    short: [usize; SHORT_SLOTS as usize + 1],
}

pub(super) fn method_stubs<'a>(vm: &'a Vm<'_>, frameless: bool) -> Option<&'a MethodStubs> {
    let cache = &vm.jit_code.method_stubs[usize::from(frameless)];
    if let Some(stubs) = cache.get() {
        return Some(stubs);
    }
    let abi = ZvalAbi::get();
    let mut a = Assembler::new();
    let retain = a.label();
    let release = a.label();
    emit_refcount_stubs(&mut a, abi, frameless, retain, release);
    let borrowed = a.label();
    let consumed = a.label();
    for (entry, drop_tmp) in [(borrowed, None), (consumed, Some(release))] {
        a.bind(entry);
        #[cfg(feature = "jit-profile")]
        a.region("guard", None);
        // The caller passes the slot address in ARG0 and its tag in MJ_SCR0.
        // Use slot zero of that view, preserving the real base and return address
        // across calls to the string, array and release bridges.
        a.enter_stub(MJ_SLOTS);
        a.mov(MJ_SLOTS, ARG0);
        let yes = a.label();
        let no = a.label();
        let miss = a.label();
        emit_non_bool_truth_branch(&mut a, abi, 0, drop_tmp, yes, no, miss);
        for (label, result) in [(yes, 1), (no, 0), (miss, 2)] {
            a.bind(label);
            a.mov_imm64(RET0, result);
            a.leave_stub(MJ_SLOTS);
        }
    }
    let lookup = a.label();
    a.bind(lookup);
    #[cfg(feature = "jit-profile")]
    a.region("dispatch", None);
    // A leaf cache hit returns the published entry and layout in SCR1/2.
    // The cold resolver needs one nested call. The outgoing entry slot
    // is still unused until this lookup has returned.
    let ready = a.label();
    let miss = a.label();
    let paused = a.label();
    emit_method_lookup(&mut a, ready, miss, paused);
    a.bind(ready);
    a.ret();
    a.bind(paused);
    a.mov_imm64(MJ_SCR2, 2);
    a.mov_imm64(MJ_SCR1, 0);
    a.ret();
    a.bind(miss);
    a.mov_imm64(MJ_SCR2, 0);
    a.mov_imm64(MJ_SCR1, 0);
    a.ret();
    let mut entries = vec![retain, release, borrowed, consumed, lookup];
    let framed_call = a.label();
    a.bind(framed_call);
    super::framed::emit_native_stub(&mut a, vm, frameless);

    if frameless {
        // Tail entry with the original method frame and saved registers intact.
        // The VM owns complex suffixes, including destructor exceptions.
        let cleanup = a.label();
        entries.push(cleanup);
        a.bind(cleanup);
        let failed = a.label();
        let success = a.label();
        let finish = a.label();
        emit_frameless_slot_cleanup(&mut a, abi, release, failed);
        let score = a.label();
        a.b(score);
        let scalar_long = a.label();
        entries.push(scalar_long);
        a.bind(scalar_long);
        emit_scalar_slot_cleanup(&mut a, abi);
        a.b(score);
        entries.extend(emit_short_cleanup(&mut a, abi, release, failed, score));
        a.bind(score);
        let meta = MJ_SAVED_SP.unwrap_or_else(|| {
            a.ldr(MJ_SCR3, SP, OFF_SAVED_SP);
            MJ_SCR3
        });
        emit_return_score(&mut a, meta, success);
        a.bind(success);
        a.mov_imm64(RET0, METHOD_EXIT_RETURN as u64);
        a.b(finish);
        a.bind(failed);
        a.mov_imm64(RET0, METHOD_EXIT_FRAME_DONE as u64);
        a.bind(finish);
        a.mov(RET1, MJ_TIMEOUT);
        a.emit_func_epilogue(align_frame_size(FRAME_RAW_END));
    }
    let framed_index = entries.len();
    entries.push(framed_call);
    // Without verified reference source offsets, call the bridge directly.
    let store_index = abi
        .reference_sources()
        .filter(|_| abi.zref_fast_layout)
        .map(|sources| {
            let store = a.label();
            a.bind(store);
            #[cfg(feature = "jit-profile")]
            a.region("store", None);
            emit_scalar_ref_store(&mut a, abi, vm, sources);
            entries.push(store);
            entries.len() - 1
        });
    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let (code, offsets) = a.finish_with_labels(&entries)?;
    let (base, _size) = emit_code(code)?;
    #[cfg(feature = "jit-profile")]
    map.publish_stubs(
        base,
        _size,
        if frameless {
            "frameless-stubs"
        } else {
            "framed-stubs"
        },
    );
    let addr = |i: usize| base.addr() + offsets[i] as usize;
    Some(cache.get_or_init(|| MethodStubs {
        retain: addr(0),
        release: addr(1),
        truth: [addr(2), addr(3)],
        method_lookup: addr(4),
        framed_call: addr(framed_index),
        ref_store: store_index.map_or(jit_update_ref::<false> as *const () as usize, addr),
        frameless_return: frameless.then(|| ReturnStubs {
            long: addr(5),
            scalar_long: addr(6),
            short: std::array::from_fn(|i| addr(7 + i)),
        }),
    }))
}

impl MethodStubs {
    pub(super) fn emit_return(
        &self,
        a: &mut Assembler,
        meta: u64,
        plan: FramelessCleanup,
    ) -> Option<()> {
        let returns = self.frameless_return.as_ref()?;
        // The last child has returned. Its saved stack position can hold
        // metadata across any releases in the common epilogue.
        a.mov_imm64(MJ_SAVED_SP.unwrap_or(MJ_SCR3), meta);
        if MJ_SAVED_SP.is_none() {
            a.str(MJ_SCR3, SP, OFF_SAVED_SP);
        }
        // A frameless activation has at most 128 slots. Its live prefix
        // excludes moved return values and untouched later paths. Stack
        // reuse still requires Undef stores, even with no owners at all.
        let slots = plan.owner_prefix();
        if slots == 0 {
            if plan.used <= u32::from(SHORT_SLOTS) {
                for index in 0..plan.used {
                    emit_store_undef(a, ZvalAbi::get(), MJ_SLOTS, index);
                }
                // Entry zero is the score label. It has no cleanup body.
                a.tail_call_abs(returns.short[0]);
            } else {
                a.mov_imm64(MJ_THIS_PROPS, plan.used as u64);
                a.tail_call_abs(returns.scalar_long);
            }
        } else if let Some(&entry) = returns.short.get(slots as usize)
            && plan.used - slots <= u32::from(SHORT_SLOTS)
        {
            for index in slots..plan.used {
                emit_store_undef(a, ZvalAbi::get(), MJ_SLOTS, index);
            }
            // Bias the base so the last N steps address slots 0 through N-1.
            a.sub_imm(MJ_THIS, MJ_SLOTS, (SHORT_SLOTS - slots as u16) * 16);
            a.tail_call_abs(entry);
        } else {
            let count = if slots > u32::from(SHORT_SLOTS) && plan.used - slots <= 4 {
                for index in slots..plan.used {
                    emit_store_undef(a, ZvalAbi::get(), MJ_SLOTS, index);
                }
                slots
            } else {
                plan.used
            };
            debug_assert!(count > u32::from(SHORT_SLOTS));
            a.mov_imm64(MJ_THIS_PROPS, count as u64);
            a.tail_call_abs(returns.long);
        }
        Some(())
    }
}

pub(super) fn release_iterators(a: &mut Assembler, num_fe_iters: usize) {
    for k in 0..num_fe_iters {
        let fe_off = OFF_FE_ITERS + (k as u32) * FE_ITER_STRIDE;
        let lbl_fe_skip = a.label();
        a.ldr(MJ_SCR0, SP, fe_off);
        a.cbz(MJ_SCR0, lbl_fe_skip);
        a.add_imm(ARG0, SP, fe_off as u16);
        a.mov_imm64(ARG1, 0);
        a.mov_imm64(ARG2, 0);
        a.mov_imm64(ARG3, 0);
        a.call_abs(
            CALL_TMP,
            jit_fe_fetch_r_inline::<true> as *const () as usize,
        );
        a.bind(lbl_fe_skip);
    }
}

fn emit_refcount_stubs(
    a: &mut Assembler,
    abi: &ZvalAbi,
    frameless: bool,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
) {
    // Counted strings fall straight through to the update. Test only the
    // tag byte, since other bits in the first word can be scalar padding.
    for (entry, release) in [(lbl_stub_clone, false), (lbl_stub_drop, true)] {
        a.bind(entry);
        #[cfg(feature = "jit-profile")]
        a.region(if release { "release" } else { "retain" }, None);
        let (word, owner) = if release { (ARG0, ARG1) } else { (RET0, RET1) };
        let other = a.label();
        let update = a.label();
        let done = a.label();
        let bridge = a.label();
        debug_assert_eq!(abi.str_tag_limit, 16);
        a.and_mask(MJ_SCR3, word, 0xf0, MJ_SCR4);
        a.cbnz_w(MJ_SCR3, other);
        a.tbnz(word, 2, done);
        a.bind(update);
        a.ldr(MJ_SCR4, owner, 0);
        if release {
            // Never publish a zero count. Final release still belongs to
            // the VM, with the original words and reference count intact.
            a.subs_imm(MJ_SCR4, MJ_SCR4, 1);
            a.b_cond(Cond::Eq, bridge);
        } else {
            a.add_imm(MJ_SCR4, MJ_SCR4, 1);
        }
        a.str(MJ_SCR4, owner, 0);
        a.bind(done);
        if release {
            a.mov_imm64(RET0, 0);
        }
        a.ret();

        a.bind(other);
        a.uxtb(MJ_SCR3, word);
        a.cmp_w_imm(MJ_SCR3, abi.tag_arr as u16);
        a.b_cond(Cond::Eq, update);
        a.cmp_w_imm(MJ_SCR3, abi.tag_obj as u16);
        if release {
            a.b_cond(Cond::Ne, bridge);
            a.ldr_w(MJ_SCR4, owner, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
            a.cbnz_w(MJ_SCR4, update);
        } else {
            a.b_cond(Cond::Eq, update);
        }
        a.bind(bridge);
        let helper = if release {
            a.mov(ARG2, MJ_VM);
            if frameless {
                jit_drop_value::<true> as *const ()
            } else {
                jit_drop_value::<false> as *const ()
            }
        } else {
            if ARG0 != RET0 {
                a.mov(ARG0, RET0);
                a.mov(ARG1, RET1);
            }
            jit_zval_clone_raw as *const ()
        };
        a.tail_call_abs(helper as usize);
    }
}

/// Only a return that stayed native reduces the side-exit score.
fn emit_return_score(a: &mut Assembler, meta: Reg, done: Label) {
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    let offset = std::mem::offset_of!(FramelessMeta, exit_score) as u32;
    a.ldr_w(MJ_SCR0, meta, offset);
    a.cbz_w(MJ_SCR0, done);
    a.sub_imm(MJ_SCR0, MJ_SCR0, 1);
    a.str_w(MJ_SCR0, meta, offset);
}

/// Each entry falls through the remaining slots in ascending order. On
/// the first complex owner, recover its address and exact suffix length
/// for the VM. An earlier alias may already have reduced its count to one.
fn emit_short_cleanup(
    a: &mut Assembler,
    abi: &ZvalAbi,
    release: Label,
    failed: Label,
    score: Label,
) -> [Label; SHORT_SLOTS as usize + 1] {
    #[cfg(feature = "jit-profile")]
    a.region("cleanup", None);
    let mut steps = [score; SHORT_SLOTS as usize + 1];
    let slow: [_; SHORT_SLOTS as usize + 1] = std::array::from_fn(|_| a.label());
    let reset = a.label();
    for (remaining, step) in steps.iter_mut().enumerate().skip(1) {
        *step = a.label();
        a.bind(slow[remaining]);
        a.add_imm(ARG1, MJ_THIS, (SHORT_SLOTS - remaining as u16) * 16);
        a.mov_imm64(ARG2, remaining as u64);
        a.b(reset);
    }
    a.bind(reset);
    a.mov(ARG0, MJ_VM);
    a.call_abs(CALL_TMP, jit_reset_frameless_slots as *const () as usize);
    a.cbnz(RET0, failed);
    a.b(score);

    // Keep the scalar stores contiguous. An owning tag branches to its
    // release code with the tag still live, then rejoins the same store.
    let mut owners = [score; SHORT_SLOTS as usize + 1];
    let mut stores = [score; SHORT_SLOTS as usize + 1];
    for remaining in 1..steps.len() {
        let offset = (u32::from(SHORT_SLOTS) - remaining as u32) * 16;
        owners[remaining] = a.label();
        stores[remaining] = a.label();
        a.bind(owners[remaining]);
        emit_cleanup_owner(
            a,
            abi,
            offset,
            release,
            steps[remaining - 1],
            slow[remaining],
            stores[remaining],
        );
        a.b(stores[remaining]);
    }
    for remaining in (1..steps.len()).rev() {
        a.bind(steps[remaining]);
        let offset = (u32::from(SHORT_SLOTS) - remaining as u32) * 16;
        emit_cleanup_guard(
            a,
            abi,
            offset,
            steps[remaining - 1],
            OutsideMask(owners[remaining]),
        );
        a.bind(stores[remaining]);
        emit_cleanup_store(a, abi, offset);
    }
    steps
}

/// Use the array's own conservative storage and promotion checks. The
/// layout of its private flags is independent of the JIT value ABI.
unsafe extern "C" fn drop_if_scalar_array(slot: *mut Zval) -> usize {
    // SAFETY: the cleanup stub passes its current, exclusively owned live slot.
    let slot = unsafe { &mut *slot };
    if !matches!(slot, Zval::Arr(array) if array.has_only_scalars()) {
        return 0;
    }
    *slot = Zval::Undef;
    #[cfg(test)]
    SCALAR_DROPS.set(SCALAR_DROPS.get() + 1);
    1
}

#[cfg(test)]
thread_local! {
    static SCALAR_DROPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn emit_cleanup_guard(
    a: &mut Assembler,
    abi: &ZvalAbi,
    offset: u32,
    next: Label,
    branch: TagBranch,
) {
    #[cfg(feature = "jit-profile")]
    let tag = a.byte_offset();
    a.ldrb(MJ_SCR0, MJ_THIS, offset);
    let start = abi.scalar_tag_mask.trailing_zeros();
    let width = abi.scalar_tag_mask.count_ones();
    if start == u32::from(abi.tag_undef)
        && start + width == 32 - abi.scalar_tag_mask.leading_zeros()
    {
        // One subtraction tests Undef and biases the unsigned range check.
        // Underflow takes the owner edge with the original string tag.
        a.subs_imm(MJ_SCR1, MJ_SCR0, start as u16);
        a.b_cond(Cond::Eq, next);
        a.cmp_w_imm(MJ_SCR1, width as u16);
        match branch {
            InMask(store) => a.b_cond(Cond::Lo, store),
            OutsideMask(owner) => a.b_cond(Cond::Hs, owner),
        }
    } else {
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Eq, next);
        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, branch);
    }
    #[cfg(feature = "jit-profile")]
    a.span(tag, "guard");
}

fn emit_cleanup_slot(
    a: &mut Assembler,
    abi: &ZvalAbi,
    offset: u32,
    lbl_stub_drop: Label,
    lbl_next: Label,
    lbl_c_cleanup: Label,
) {
    let store = a.label();
    emit_cleanup_guard(a, abi, offset, lbl_next, InMask(store));
    emit_cleanup_owner(
        a,
        abi,
        offset,
        lbl_stub_drop,
        lbl_next,
        lbl_c_cleanup,
        store,
    );
    a.bind(store);
    emit_cleanup_store(a, abi, offset);
}

fn emit_cleanup_store(a: &mut Assembler, abi: &ZvalAbi, offset: u32) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    a.store_constant_pair(MJ_THIS, offset, abi.raw_undef);
    #[cfg(feature = "jit-profile")]
    a.span(start, "store");
}

fn emit_cleanup_owner(
    a: &mut Assembler,
    abi: &ZvalAbi,
    offset: u32,
    lbl_stub_drop: Label,
    lbl_next: Label,
    lbl_c_cleanup: Label,
    lbl_write_undef: Label,
) {
    // Shared strings and arrays need the same decrement. An object
    // can join them only if the collector already knows about it.
    let counted = a.label();
    let not_string = a.label();
    let final_owner = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, not_string);
    a.tbnz(MJ_SCR0, 2, lbl_write_undef);
    a.bind(counted);
    #[cfg(feature = "jit-profile")]
    let release = a.byte_offset();
    a.ldr(MJ_SCR1, MJ_THIS, offset + 8);
    a.ldr(MJ_SCR2, MJ_SCR1, 0);
    a.subs_imm(MJ_SCR2, MJ_SCR2, 1);
    a.b_cond(Cond::Eq, final_owner);
    a.str(MJ_SCR2, MJ_SCR1, 0);
    #[cfg(feature = "jit-profile")]
    a.span(release, "release");
    a.b(lbl_write_undef);

    a.bind(not_string);
    a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
    a.b_cond(Cond::Eq, counted);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
    a.b_cond(Cond::Ne, lbl_c_cleanup);
    a.ldr(MJ_SCR1, MJ_THIS, offset + 8);
    a.ldr_w(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
    a.cbnz_w(MJ_SCR2, counted);
    a.b(lbl_c_cleanup);

    a.bind(final_owner);
    // Only final strings need the raw drop stub. The array bridge either
    // clears this slot or leaves the entire suffix for VM cleanup.
    let drop = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
    a.b_cond(Cond::Lo, drop);
    a.cmp_w_imm(MJ_SCR0, abi.tag_arr.into());
    a.b_cond(Cond::Ne, lbl_c_cleanup);
    a.add_imm(ARG0, MJ_THIS, offset as u16);
    a.call_abs(CALL_TMP, drop_if_scalar_array as *const () as usize);
    a.cbnz(RET0, lbl_next);
    a.b(lbl_c_cleanup);
    a.bind(drop);
    a.ldp_slot(ARG0, ARG1, MJ_THIS, offset / 16, MJ_SCR3);
    a.bl(lbl_stub_drop);
}

/// Reset frameless slots in order. Leave any suffix requiring GC or
/// destructors intact for the VM, including the first unhandled owner.
fn emit_frameless_slot_cleanup(
    a: &mut Assembler,
    abi: &ZvalAbi,
    lbl_stub_drop: Label,
    lbl_dtor_exc: Label,
) {
    #[cfg(feature = "jit-profile")]
    a.region("cleanup", None);
    a.mov(MJ_THIS, MJ_SLOTS);

    let lbl_loop = a.label();
    let lbl_next = a.label();
    let lbl_done = a.label();
    let lbl_c_cleanup = a.label();

    // Early returns can leave most of the frame untouched. Trim complete
    // groups of Undef from the end, reading only the initialized tag bytes.
    // Keep the entire first mixed group in the forward pass so owners and
    // the destructor fallback still see slots in their original order.
    // Only frames longer than the unrolled group enter this stub.
    const GROUP: u32 = SHORT_SLOTS as u32;
    let trim = a.label();
    a.add_lsl(MJ_SCR1, MJ_SLOTS, MJ_THIS_PROPS, 4);
    a.bind(trim);
    a.sub_imm(MJ_SCR1, MJ_SCR1, (GROUP * 16) as u16);
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    for i in (0..GROUP).rev() {
        a.ldrb(MJ_SCR0, MJ_SCR1, i * 16);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Ne, lbl_loop);
    }
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
    a.sub_imm(MJ_THIS_PROPS, MJ_THIS_PROPS, GROUP as u16);
    a.cmp_imm(MJ_THIS_PROPS, GROUP as u16);
    a.b_cond(Cond::Hs, trim);
    a.cbz(MJ_THIS_PROPS, lbl_done);

    a.bind(lbl_loop);
    emit_cleanup_slot(a, abi, 0, lbl_stub_drop, lbl_next, lbl_c_cleanup);
    a.bind(lbl_next);
    a.add_imm(MJ_THIS, MJ_THIS, 16);
    a.subs_imm(MJ_THIS_PROPS, MJ_THIS_PROPS, 1);
    a.b_cond(Cond::Ne, lbl_loop);
    a.b(lbl_done);

    // The first possible GC root or destructor starts the VM-owned suffix.
    a.bind(lbl_c_cleanup);
    a.mov(ARG0, MJ_VM);
    a.mov(ARG1, MJ_THIS);
    a.mov(ARG2, MJ_THIS_PROPS);
    a.call_abs(CALL_TMP, jit_reset_frameless_slots as *const () as usize);
    a.cbnz(RET0, lbl_dtor_exc);

    a.bind(lbl_done);
}

/// Reset a proven-scalar frameless activation (> SHORT_SLOTS) in pure native
/// code without decoding tags or touching reference counts.
fn emit_scalar_slot_cleanup(a: &mut Assembler, abi: &ZvalAbi) {
    #[cfg(feature = "jit-profile")]
    a.region("cleanup", None);
    a.mov(MJ_THIS, MJ_SLOTS);

    let lbl_loop = a.label();
    let lbl_done = a.label();
    const GROUP: u32 = SHORT_SLOTS as u32;
    let trim = a.label();
    a.add_lsl(MJ_SCR1, MJ_SLOTS, MJ_THIS_PROPS, 4);
    a.bind(trim);
    a.sub_imm(MJ_SCR1, MJ_SCR1, (GROUP * 16) as u16);
    for i in (0..GROUP).rev() {
        a.ldrb(MJ_SCR0, MJ_SCR1, i * 16);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Ne, lbl_loop);
    }
    a.sub_imm(MJ_THIS_PROPS, MJ_THIS_PROPS, GROUP as u16);
    a.cmp_imm(MJ_THIS_PROPS, GROUP as u16);
    a.b_cond(Cond::Hs, trim);
    a.cbz(MJ_THIS_PROPS, lbl_done);

    a.bind(lbl_loop);
    emit_cleanup_store(a, abi, 0);
    a.add_imm(MJ_THIS, MJ_THIS, 16);
    a.subs_imm(MJ_THIS_PROPS, MJ_THIS_PROPS, 1);
    a.b_cond(Cond::Ne, lbl_loop);
    a.bind(lbl_done);
}

/// Probe a secondary method cache. ARG0 points at the pinned site and
/// SCR0 holds the live receiver class. No arguments have moved yet.
/// On a native hit SCR1/2 carry the entry and layout. A paused framed
/// target instead supplies the two pointers in the outgoing call packet.
fn emit_method_lookup(a: &mut Assembler, ready: Label, miss: Label, framed: Label) {
    use crate::jit::abi::{METHOD_LINKS, MethodLink, MethodSite};
    use std::mem::offset_of;
    const {
        assert!(METHOD_LINKS.is_power_of_two());
        assert!(size_of::<MethodLink>() == 32);
        assert!(size_of::<Option<Box<crate::jit::abi::FramedLinks>>>() == 8);
    }
    let resolve = a.label();
    a.cmp_imm(MJ_TIMEOUT, crate::timer::POLL_INTERVAL as u16);
    a.b_cond(Cond::Ls, resolve);
    a.and_mask(MJ_SCR1, MJ_SCR0, (METHOD_LINKS - 1) as u64, MJ_SCR3);
    a.add_lsl(MJ_SCR3, ARG0, MJ_SCR1, 5);
    const ROW: u32 = offset_of!(MethodSite, entries) as u32;
    a.ldr(MJ_SCR2, MJ_SCR3, ROW + offset_of!(MethodLink, class) as u32);
    a.cmp(MJ_SCR0, MJ_SCR2);
    a.b_cond(Cond::Ne, resolve);
    // Reload the publication cell even for a cached framed target. A
    // republished method must take effect on the next invocation.
    a.ldr(
        MJ_SCR2,
        MJ_SCR3,
        ROW + offset_of!(MethodLink, entry_slot) as u32,
    );
    a.cbz(MJ_SCR2, resolve);
    let paused = a.label();
    a.ldr(MJ_SCR2, MJ_SCR2, 0);
    a.cbz(MJ_SCR2, paused);
    a.mov(MJ_SCR1, MJ_SCR2);
    a.ldr(
        MJ_SCR2,
        MJ_SCR3,
        ROW + offset_of!(MethodLink, layout) as u32,
    );
    a.b(ready);
    a.bind(paused);
    // Only framed sites have this Box. Its allocation is stable for
    // the whole lifetime of the pinned site. SCR1 still holds the row.
    a.ldr(MJ_SCR2, ARG0, offset_of!(MethodSite, framed) as u32);
    a.cbz(MJ_SCR2, resolve);
    a.add_lsl(MJ_SCR3, MJ_SCR2, MJ_SCR1, 4);
    a.ldr(MJ_SCR0, MJ_SCR3, 0);
    a.cbz(MJ_SCR0, resolve);
    a.ldr(MJ_SCR1, MJ_SCR3, 8);
    a.stp(
        MJ_SCR0,
        MJ_SCR1,
        SP,
        (CALLER_SP_OFFSET + OFF_FE_ITERS) as i32,
    );
    a.b(framed);
    a.bind(resolve);
    a.mov(ARG2, ARG0);
    a.mov(ARG0, MJ_VM);
    a.ldr(ARG1, SP, CALLER_SP_OFFSET + OFF_CALLEE_THIS);
    a.add_imm(ARG3, SP, (CALLER_SP_OFFSET + OFF_CALL_TARGET) as u16);
    a.call_from_stub(
        jit_prepare_method_call as *const () as usize,
        OFF_CALLEE_ENTRY,
    );
    a.cbz(RET0, miss);
    let native = a.label();
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Ne, native);
    a.ldr(MJ_SCR0, SP, CALLER_SP_OFFSET + OFF_CALL_TARGET);
    a.ldr(MJ_SCR1, SP, CALLER_SP_OFFSET + OFF_CALL_TARGET + 8);
    a.stp(
        MJ_SCR0,
        MJ_SCR1,
        SP,
        (CALLER_SP_OFFSET + OFF_FE_ITERS) as i32,
    );
    a.b(framed);
    a.bind(native);
    a.ldr(MJ_SCR1, SP, CALLER_SP_OFFSET + OFF_CALL_TARGET);
    a.ldr(MJ_SCR2, SP, CALLER_SP_OFFSET + OFF_CALL_TARGET + 8);
}

fn emit_non_bool_truth_branch(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot_idx: u32,
    drop_tmp: Option<Label>,
    lbl_true: Label,
    lbl_false: Label,
    slow: Label,
) {
    // Both stub prologues reserve a scratch word at SP+16.
    const SCRATCH: u32 = 16;
    let lbl_not_null = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
    a.b_cond(Cond::Ne, lbl_not_null);
    if drop_tmp.is_some() {
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.b(lbl_false);

    a.bind(lbl_not_null);
    let lbl_not_long = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
    a.b_cond(Cond::Ne, lbl_not_long);
    a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot_idx, MJ_SCR3);
    if drop_tmp.is_some() {
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.cbnz(MJ_SCR1, lbl_true);
    a.b(lbl_false);

    a.bind(lbl_not_long);
    let lbl_not_str = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, lbl_not_str);
    a.ldp_slot(MJ_SCR1, MJ_SCR2, MJ_SLOTS, slot_idx, MJ_SCR3);
    a.ldr_w(MJ_SCR0, MJ_SCR2, 16);
    let lbl_str_nonzero = a.label();
    a.cbnz_w(MJ_SCR0, lbl_str_nonzero);
    if let Some(lbl_stub_drop) = drop_tmp {
        a.mov(ARG0, MJ_SCR1);
        a.mov(ARG1, MJ_SCR2);
        a.bl(lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.b(lbl_false);

    a.bind(lbl_str_nonzero);
    let lbl_str_len1 = a.label();
    a.cmp_w_imm(MJ_SCR0, 1);
    a.b_cond(Cond::Eq, lbl_str_len1);
    if let Some(lbl_stub_drop) = drop_tmp {
        a.mov(ARG0, MJ_SCR1);
        a.mov(ARG1, MJ_SCR2);
        a.bl(lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.b(lbl_true);

    a.bind(lbl_str_len1);
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    a.ldrb(
        MJ_SCR0,
        MJ_SCR2,
        std::mem::offset_of!(PhpStringHeader, bin) as u32,
    );
    a.cmp_w_imm(MJ_SCR0, BUFFER_BIN as u16);
    a.b_cond(Cond::Eq, slow);
    a.ldrb(RET0, MJ_SCR2, HEADER_SIZE as u32);
    a.sub_imm(RET0, RET0, b'0' as u16);
    if let Some(lbl_stub_drop) = drop_tmp {
        a.str(RET0, SP, SCRATCH);
        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot_idx, MJ_SCR3);
        a.bl(lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
        a.ldr(RET0, SP, SCRATCH);
    }
    a.cbnz(RET0, lbl_true);
    a.b(lbl_false);

    a.bind(lbl_not_str);
    let lbl_not_arr = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
    a.b_cond(Cond::Ne, lbl_not_arr);
    a.ldr_slot_payload(ARG0, MJ_SLOTS, slot_idx, MJ_SCR3);
    if drop_tmp.is_some() {
        // Only the last owner can release elements and run destructors.
        a.ldr(MJ_SCR1, ARG0, 0);
        a.cmp_imm(MJ_SCR1, 1);
        a.b_cond(Cond::Eq, slow);
    }
    a.slot_addr(ARG0, MJ_SLOTS, slot_idx);
    a.call_abs(CALL_TMP, jit_array_count as *const () as usize);
    if let Some(lbl_stub_drop) = drop_tmp {
        a.str(RET0, SP, SCRATCH);
        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot_idx, MJ_SCR3);
        a.bl(lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
        a.ldr(RET0, SP, SCRATCH);
    }
    a.cbnz(RET0, lbl_true);
    a.b(lbl_false);

    a.bind(lbl_not_arr);
    let lbl_not_double = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.tag_double as u16);
    a.b_cond(Cond::Ne, lbl_not_double);
    a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot_idx, MJ_SCR3);
    // Shift away the sign bit to handle both signed zeros. Keep nonfinite
    // values on the VM path so NaN emits its conversion warning.
    a.add(MJ_SCR1, MJ_SCR1, MJ_SCR1);
    a.mov_imm64(MJ_SCR2, f64::INFINITY.to_bits() << 1);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Hs, slow);
    if drop_tmp.is_some() {
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.cbnz(MJ_SCR1, lbl_true);
    a.b(lbl_false);

    a.bind(lbl_not_double);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
    a.b_cond(Cond::Ne, slow);
    a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot_idx, MJ_SCR3);
    if drop_tmp.is_some() {
        // Only the last owner can run __destruct on drop; bail if rc == 1.
        a.ldr(MJ_SCR2, MJ_SCR1, 0);
        a.cmp_imm(MJ_SCR2, 1);
        a.b_cond(Cond::Eq, slow);
    }
    // A user subclass can inherit a boolean cast. Match pure_truthy by
    // testing the handler flag relative to the probed class ID.
    let data = abi.ce_rc_id_off - std::mem::offset_of!(ClassEntryData, id) as u32;
    let handlers = data + std::mem::offset_of!(ClassEntryData, has_internal_handlers) as u32;
    a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
    a.ldrb(MJ_SCR2, MJ_SCR2, handlers);
    a.cbnz_w(MJ_SCR2, slow);
    if let Some(lbl_stub_drop) = drop_tmp {
        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot_idx, MJ_SCR3);
        a.bl(lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.b(lbl_true);
}

/// Same arguments and status as jit_update_ref::<false>. A scalar replacement
/// cannot allocate or queue a destructor. Keep the original arguments live
/// until every guard passes so the bridge can handle all other writes.
fn emit_scalar_ref_store(a: &mut Assembler, abi: &ZvalAbi, vm: &Vm<'_>, (borrow, len): (u32, u32)) {
    let fallback = a.label();
    a.ldr(MJ_SCR0, ARG1, 8);
    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zref_rc_delta as u16);
    for offset in [abi.zref_borrow_off, borrow, len] {
        a.ldr(MJ_SCR1, MJ_SCR0, offset);
        a.cbnz(MJ_SCR1, fallback);
    }
    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zref_val_off as u16);
    a.ldrb(MJ_SCR1, MJ_SCR0, 0);
    a.branch_tag(MJ_SCR1, abi.scalar_tag_mask, MJ_SCR2, OutsideMask(fallback));
    a.ldp(MJ_SCR1, MJ_SCR2, ARG2, 0);
    a.uxtb(MJ_SCR3, MJ_SCR1);
    a.branch_tag(
        MJ_SCR3,
        abi.scalar_tag_mask & !(1 << abi.tag_undef),
        MJ_SCR4,
        OutsideMask(fallback),
    );
    // The request keeps this thread's safepoint word alive. Pending
    // work still needs the bridge's post-assignment handling.
    a.mov_imm64(MJ_SCR3, vm.safepoint.as_ptr() as u64);
    a.ldrb(MJ_SCR3, MJ_SCR3, 0);
    a.cbnz_w(MJ_SCR3, fallback);
    a.stp(MJ_SCR1, MJ_SCR2, MJ_SCR0, 0);
    let done = a.label();
    a.cbz(ARG3, done);
    a.store_constant_pair(ARG2, 0, abi.raw_undef);
    a.bind(done);
    a.mov_imm64(RET0, 1);
    a.ret();
    a.bind(fallback);
    a.tail_call_abs(jit_update_ref::<false> as *const () as usize);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::{ArrayHandle, ZArray};
    use crate::zval::{ZRef, Zval};

    #[test]
    fn native_cleanup_stops_at_the_first_complex_owner() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let abi = ZvalAbi::get();
        let mut a = Assembler::new();
        let frame = align_frame_size(FRAME_RAW_END);
        let release = a.call_label(method_stubs(&vm, true).unwrap().release);
        let fallback = a.label();
        a.emit_func_prologue(frame);
        a.mov(MJ_VM, ARG0);
        a.mov(MJ_THIS, ARG1);
        for index in 0..4 {
            let next = a.label();
            emit_cleanup_slot(&mut a, abi, index * 16, release, next, fallback);
            a.bind(next);
        }
        a.mov_imm64(RET0, 1);
        a.emit_func_epilogue(frame);
        a.bind(fallback);
        a.mov_imm64(RET0, 0);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the wrapper accesses four initialized slots in ascending
        // order and returns before calling the VM's suffix reset.
        let run: extern "C" fn(&Vm<'_>, &mut [Zval; 4]) -> usize =
            unsafe { std::mem::transmute(entry) };
        let array = |v| Zval::Arr(ArrayHandle::new(ZArray::from_list(vec![v])));
        let leaf = array(Zval::Str("leaf".into()));
        let mut slots = [Zval::Long(9), leaf.clone(), leaf, array(Zval::Null)];
        assert_eq!(run(&vm, &mut slots), 1);
        assert!(slots.iter().all(Zval::is_undef));

        for owner in [array(Zval::new_arr()), Zval::Ref(ZRef::new(Zval::Long(1)))] {
            let mut slots = [array(Zval::Long(1)), owner, Zval::Long(3), Zval::new_arr()];
            assert_eq!(run(&vm, &mut slots), 0);
            assert!(slots[0].is_undef() && !slots[1].is_undef());
            assert!(matches!(slots[2..], [Zval::Long(3), Zval::Arr(_)]));
        }
    }

    #[test]
    fn sparse_cleanup_handles_both_mask_words_and_drains_throwing_destructors() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(vm.run_direct(r#"
            class Probe {
                function __construct(public $id) {}
                function __destruct() { echo $this->id; if ($this->id === 'a') throw new Exception('!'); }
            }
            function retire($a, $b) {
                $count = 1;
                $alias = $a;
                $n = 2;
                $other = $b;
                return $count + $n;
            }
            for ($i=0; $i<160; ++$i) retire('a', 'b');
            try { retire(new Probe('a'), new Probe('b')); }
            catch (Exception $e) { echo $e->getMessage(); }
        "#), 0);
        assert_eq!(vm.take_output(), b"ab!");
        let oa = vm.functions[b"retire".as_slice()].op_array().unwrap();
        assert_ne!(oa.jit().frameless_entry.get(), 0);
        assert_eq!(oa.rc_slot_mask & 0b111111, 0b101011);
        // Exercise native scalar-only cleanup (> SHORT_SLOTS slots, rc_slot_mask == 0).
        let mut vm2 = Vm::new();
        vm2.capture_output();
        assert_eq!(
            vm2.run_direct(
                r#"
            class ScalarWide {
                function run() {
                    $a = 1.5; $b = 2; $c = 3; $d = 4; $e = 5;
                    $f = 6; $g = 7; $h = 8; $i = 9; $j = 10;
                    return $a + $b + $c + $d + $e + $f + $g + $h + $i + $j;
                }
            }
            $w = new ScalarWide();
            $sum = 0.0;
            for ($k = 0; $k < 180; ++$k) $sum += $w->run();
            echo (int)$sum;
        "#
            ),
            0
        );
        assert_eq!(vm2.take_output(), b"9990");
        let ce = vm2.find_class(b"ScalarWide").unwrap();
        let wide = ce.methods[b"run".as_slice()].op_array().unwrap();
        assert_ne!(wide.jit().frameless_entry.get(), 0);
        assert_eq!(wide.rc_slot_mask, 0);
        assert!(wide.num_slots > u32::from(SHORT_SLOTS));
    }

    #[test]
    fn mixed_slots_release_in_php_order() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let before = SCALAR_DROPS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            class Marker {
                function __construct(public $name) {}
                function __destruct() { echo $this->name; }
            }
            function dispose($leaf, $a, $rows, $c) {
                $tail = [$leaf[0], 'last'];
                return $leaf[0];
            }
            for ($i = 0; $i < 160; ++$i) {
                $v = dispose([$i], new Marker('a'), [new Marker('b')], new Marker('c'));
            }
            echo $v;
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            format!("{}159", "abc".repeat(160)).as_bytes()
        );
        assert!(SCALAR_DROPS.get() - before > 100);
        assert_ne!(
            vm.functions[b"dispose".as_slice()]
                .op_array()
                .unwrap()
                .jit()
                .frameless_entry
                .get(),
            0
        );
    }
}
