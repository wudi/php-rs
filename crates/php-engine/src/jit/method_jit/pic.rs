//! Request-local inline caches. A compiled site fixes the literal and lexical
//! scope. Its rows contain class metadata only, never an object or a pointer
//! into a receiver's storage. The request runs on one stack at a time.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, ClassId, Cond, Label, MJ_SCR0,
    MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_TIMEOUT, MJ_VM, OFF_CALL_TARGET,
    OFF_CALLEE_THIS, OFF_CV_PROPS, OFF_FE_ITERS, OFF_SCRATCH_ZVAL, Operand, OutsideMask,
    PinnedTables, RET0, RET1, SP, Vm, ZObject, Zval, ZvalAbi, acc, dispatch, emit_load_operand_tag,
    emit_operand_ptr, emit_overwrite_slot_and_drop, emit_read_owned_value, emit_retain_plain,
    oflags, plain_tag_mask, type_decl_fast_tag_mask,
};
use crate::jit::abi;
use crate::zval::ZStr;
use std::cell::Cell;
use std::mem::offset_of;

const WAYS: usize = 4;
const EMPTY: ClassId = ClassId::MAX;

/// SCR0 holds the zero-extended class ID. Leave SCR5 pointing at the
/// matching row. Both row types start with a ClassId and have stable stride.
fn probe<T>(a: &mut Assembler, rows: *const [Cell<T>; WAYS], miss: Label) {
    let hit = a.label();
    a.mov_imm64(MJ_SCR5, rows as u64);
    for i in 0..WAYS {
        if i != 0 {
            a.add_imm(MJ_SCR5, MJ_SCR5, size_of::<T>() as u16);
        }
        a.ldr_w(MJ_SCR3, MJ_SCR5, 0);
        a.cmp_w(MJ_SCR0, MJ_SCR3);
        if i + 1 == WAYS {
            a.b_cond(Cond::Ne, miss);
        } else {
            a.b_cond(Cond::Eq, hit);
        }
    }
    a.bind(hit);
}

// Count only generated hit edges, independently for each row and artifact.
#[cfg(test)]
fn count_hit(a: &mut Assembler, offset: usize) {
    a.ldr(MJ_SCR3, MJ_SCR5, offset as u32);
    a.add_imm(MJ_SCR3, MJ_SCR3, 1);
    a.str(MJ_SCR3, MJ_SCR5, offset as u32);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PropEntry {
    ce_id: ClassId,
    slot_offset: u32,
    slot_flags: u32,
    type_mask: u32,
    object_class: ClassId,
    #[cfg(test)]
    hits: usize,
}

impl PropEntry {
    const EMPTY: Self = Self {
        ce_id: EMPTY,
        slot_offset: 0,
        slot_flags: 0,
        type_mask: 0,
        object_class: EMPTY,
        #[cfg(test)]
        hits: 0,
    };
}

#[repr(C)]
struct PropPic {
    rows: [Cell<PropEntry>; WAYS],
    observed: Cell<u32>,
    scope: Option<ClassId>,
    name: ZStr,
}

impl PropPic {
    fn new(scope: Option<ClassId>, name: &ZStr) -> Self {
        Self {
            rows: [const { Cell::new(PropEntry::EMPTY) }; WAYS],
            observed: Cell::new(0),
            scope,
            name: name.clone(),
        }
    }

    fn fill(&self, vm: &mut Vm<'_>, receiver: &Zval, rhs: Option<&Zval>) -> bool {
        let Zval::Obj(obj) = receiver else {
            return false;
        };
        let ce = &obj.ce;
        if ce.id == EMPTY
            || ce.has_internal_property_handlers
            || ce.builtin.is_some()
            || obj.flags() & BLOCKED_OBJ_FLAGS != 0
        {
            return false;
        }
        let Some(row) = self.rows.iter().find(|row| row.get().ce_id == EMPTY) else {
            return false;
        };
        let scope = self.scope.map(crate::class::class_by_id);
        let crate::vm::objects::PropLookup::Slot(slot, info) =
            vm.prop_lookup_inner(ce, &self.name, scope.as_ref(), true)
        else {
            return false;
        };
        if info.has_hooks()
            || info.is_virtual()
            || info.is_static()
            || info.flags & acc::DEPRECATED != 0
            || !ce
                .slots
                .get(slot)
                .is_some_and(|p| crate::class::PropInfoRef::ptr_eq(p, &info))
            || (rhs.is_some() && (info.is_readonly() || !Vm::has_set_access(&info, scope.as_ref())))
        {
            return false;
        }
        let abi = ZvalAbi::get();
        // The mask covers exact tags only. A named object type can also
        // cache the concrete class proven by this particular assignment.
        let type_mask = info.ty.as_ref().map_or_else(
            || plain_tag_mask(abi),
            |ty| type_decl_fast_tag_mask(abi, ty),
        );
        let object_class = match (info.ty.as_ref(), rhs) {
            (Some(ty), Some(Zval::Obj(value)))
                if crate::vm::calls::accepts_plain_object(ty, value.ce(), None) =>
            {
                value.ce().id
            }
            _ => EMPTY,
        };
        row.set(PropEntry {
            ce_id: ce.id,
            object_class,
            slot_offset: info.slot,
            slot_flags: if slot < 8 { 0xf << (slot * 4) } else { 0 },
            type_mask,
            #[cfg(test)]
            hits: 0,
        });
        true
    }
}

#[cold]
extern "C" fn fill_prop_read_pic(vm: &mut Vm<'_>, receiver: &Zval, pic: &PropPic) -> usize {
    usize::from(pic.fill(vm, receiver, None))
}

#[cold]
extern "C" fn fill_prop_write_pic(
    vm: &mut Vm<'_>,
    receiver: &Zval,
    pic: &PropPic,
    rhs: &Zval,
) -> usize {
    usize::from(pic.fill(vm, receiver, Some(rhs)))
}

/// Guard per-object state on every visit, including the first one after
/// linking. The miss helper only publishes metadata. No PHP operand moves
/// until the selected row and the current backing store have passed.
fn property_slot(
    a: &mut Assembler,
    receiver: Operand,
    site: *const PropPic,
    rhs: Option<Operand>,
    fallback: Label,
) {
    let abi = ZvalAbi::get();
    let (Operand::Cv(index) | Operand::Tmp(index)) = receiver else {
        unreachable!()
    };
    let retry = a.label();
    let fill = a.label();
    let ready = a.label();
    a.bind(retry);
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, index, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj.into());
    a.b_cond(Cond::Ne, fallback);
    a.ldr_slot_payload(MJ_SCR4, MJ_SLOTS, index, MJ_SCR3);
    if matches!(receiver, Operand::Tmp(_)) {
        a.ldr(MJ_SCR1, MJ_SCR4, 0);
        a.cmp_imm(MJ_SCR1, 1);
        a.b_cond(Cond::Ls, fallback);
    }
    a.add_imm(MJ_SCR4, MJ_SCR4, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR0, MJ_SCR4, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
    // Both repr(C) tables start with their row array.
    probe::<PropEntry>(a, site.cast(), fill);
    a.ldr_w(MJ_SCR1, MJ_SCR4, abi.zobj_flags_off);
    a.mov_imm64(
        MJ_SCR2,
        (BLOCKED_OBJ_FLAGS | oflags::HAS_OVERFLOW_SLOT_FLAGS) as u64,
    );
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, fallback);
    a.ldr_w(MJ_SCR1, MJ_SCR4, abi.zobj_slot_flags_off);
    a.ldr_w(MJ_SCR2, MJ_SCR5, offset_of!(PropEntry, slot_flags) as u32);
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, fallback);
    a.ldr_w(MJ_SCR1, MJ_SCR4, abi.zobj_props_borrow_off);
    a.cbnz_w(MJ_SCR1, fallback);
    a.ldr_w(MJ_SCR1, MJ_SCR4, abi.zobj_props_len_off);
    a.ldr_w(MJ_SCR2, MJ_SCR5, offset_of!(PropEntry, slot_offset) as u32);
    a.cmp_w(MJ_SCR2, MJ_SCR1);
    a.b_cond(Cond::Hs, fallback);
    a.add_imm(MJ_SCR4, MJ_SCR4, abi.zobj_props_tail_off as u16);
    a.add_lsl(MJ_SCR4, MJ_SCR4, MJ_SCR2, 4);
    a.b(ready);

    a.bind(fill);
    a.cmp_u32(MJ_SCR3, EMPTY, MJ_SCR1);
    a.b_cond(Cond::Ne, fallback);
    a.mov(ARG0, MJ_VM);
    emit_operand_ptr(a, receiver, ARG1);
    a.mov_imm64(ARG2, site as u64);
    let helper = if let Some(rhs) = rhs {
        emit_operand_ptr(a, rhs, ARG3);
        fill_prop_write_pic as *const ()
    } else {
        fill_prop_read_pic as *const ()
    };
    a.call_abs(CALL_TMP, helper as usize);
    a.cbnz_w(RET0, retry);
    a.b(fallback);
    a.bind(ready);
}

pub(super) fn emit_prop_read_pic(
    a: &mut Assembler,
    tables: &mut PinnedTables,
    receiver: Operand,
    scope: Option<ClassId>,
    name: &ZStr,
    sample_cold: bool,
    loaded: Label,
) {
    let abi = ZvalAbi::get();
    let site = tables.pin(PropPic::new(scope, name));
    let fallback = a.label();
    property_slot(a, receiver, site, None, fallback);
    if sample_cold {
        // Only repeated observations of a single class should trigger
        // the VM's cold-loop specialization. A first fill alone is not
        // evidence of monomorphism and must not schedule a recompile.
        let native = a.label();
        a.mov_imm64(MJ_SCR1, site as u64);
        a.ldr_w(MJ_SCR2, MJ_SCR1, size_of::<PropEntry>() as u32);
        a.cmp_u32(MJ_SCR2, EMPTY, MJ_SCR3);
        a.b_cond(Cond::Ne, native);
        a.ldr_w(MJ_SCR2, MJ_SCR1, offset_of!(PropPic, observed) as u32);
        a.cbnz_w(MJ_SCR2, fallback);
        a.mov_imm64(MJ_SCR2, 1);
        a.str_w(MJ_SCR2, MJ_SCR1, offset_of!(PropPic, observed) as u32);
        a.bind(native);
    }
    a.ldp_slot(RET0, RET1, MJ_SCR4, 0, MJ_SCR3);
    a.uxtb(MJ_SCR3, RET0);
    a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(fallback));
    #[cfg(test)]
    count_hit(a, offset_of!(PropEntry, hits));
    emit_retain_plain(a, abi, plain_tag_mask(abi));
    a.str(RET0, SP, OFF_SCRATCH_ZVAL);
    a.str(RET1, SP, OFF_SCRATCH_ZVAL + 8);
    a.b(loaded);
    a.bind(fallback);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_prop_write_pic(
    a: &mut Assembler,
    tables: &mut PinnedTables,
    receiver: Operand,
    scope: Option<ClassId>,
    name: &ZStr,
    rhs: Operand,
    control: &super::ScalarOps<'_>,
    done: Label,
    dtor_exit: Label,
) {
    if receiver == rhs {
        return;
    }
    let abi = ZvalAbi::get();
    let site = tables.pin(PropPic::new(scope, name));
    let fallback = a.label();
    property_slot(a, receiver, site, Some(rhs), fallback);
    let literals = &control.oa.literals;
    emit_load_operand_tag(a, literals, rhs, MJ_SCR0, MJ_SCR3);
    a.ldr_w(MJ_SCR1, MJ_SCR5, offset_of!(PropEntry, type_mask) as u32);
    if let Operand::Cv(slot) | Operand::Tmp(slot) = rhs {
        let accepted = a.label();
        a.test_bit_nonzero(MJ_SCR1, MJ_SCR0, accepted);
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj.into());
        a.b_cond(Cond::Ne, fallback);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot, MJ_SCR3);
        a.ldr(MJ_SCR1, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
        a.ldr_w(MJ_SCR1, MJ_SCR1, abi.ce_rc_id_off);
        a.ldr_w(MJ_SCR2, MJ_SCR5, offset_of!(PropEntry, object_class) as u32);
        a.cmp_w(MJ_SCR1, MJ_SCR2);
        a.b_cond(Cond::Ne, fallback);
        a.bind(accepted);
    } else {
        a.test_bit_zero(MJ_SCR1, MJ_SCR0, fallback);
    }
    // A temporary receiver must be released after the store. Keep any
    // potentially reentrant old-value destruction on the interpreter path.
    let replaceable = if matches!(receiver, Operand::Tmp(_)) {
        abi.scalar_tag_mask
    } else {
        plain_tag_mask(abi) | abi.scalar_tag_mask
    };
    a.ldrb_slot(MJ_SCR0, MJ_SCR4, 0, MJ_SCR3);
    a.branch_tag(MJ_SCR0, replaceable, MJ_SCR1, OutsideMask(fallback));
    #[cfg(test)]
    count_hit(a, offset_of!(PropEntry, hits));
    a.str(MJ_SCR4, SP, OFF_CV_PROPS);
    emit_read_owned_value(a, abi, literals, rhs, RET0, RET1, control.clone_slot);
    a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
    emit_overwrite_slot_and_drop(a, abi, MJ_SCR5, 0, control.drop_slot, dtor_exit);
    a.b(done);
    a.bind(fallback);
}

/// The publication cell, unlike a snapshot of the entry address, reflects
/// pauses, scope conflicts and replacements immediately. The class table
/// owns that cell throughout the request. The two u32s form the existing
/// native call layout (low word slots, high word positional parameters).
#[repr(C)]
#[derive(Clone, Copy)]
struct CallEntry {
    ce_id: ClassId,
    entry_slot: usize,
    layout: usize,
    framed: super::framed::Plan,
    #[cfg(test)]
    hits: usize,
}

impl CallEntry {
    const EMPTY: Self = Self {
        ce_id: EMPTY,
        layout: 0,
        entry_slot: 0,
        framed: super::framed::Plan::EMPTY,
        #[cfg(test)]
        hits: 0,
    };
}

#[repr(C)]
struct CallPic {
    rows: [Cell<CallEntry>; WAYS],
    // The existing resolver owns the visibility proof, live entry and
    // framed fallback for each overflow link. Kept local to this site.
    resolver: abi::MethodSite,
}

impl CallPic {
    fn new(call: &super::VirtualUserCall, framed: bool) -> Self {
        let Some(super::MethodMiss::Lookup {
            name,
            scope,
            cold_cache,
        }) = &call.megamorphic_method
        else {
            unreachable!()
        };
        let rows = [const { Cell::new(CallEntry::EMPTY) }; WAYS];
        // Include the first guard even when emitted separately. A fifth
        // receiver always takes the secondary lookup, without evicting a row.
        for (row, arm) in rows.iter().zip(&call.arms) {
            row.set(CallEntry {
                ce_id: arm.ce_id.unwrap(),
                layout: ((arm.callee_num_params as usize) << 32) | arm.callee_num_slots as usize,
                entry_slot: arm.entry_slot_ptr,
                framed: super::framed::Plan::for_arm(arm, call.args.len()),
                #[cfg(test)]
                hits: 0,
            });
        }
        Self {
            rows,
            resolver: abi::MethodSite {
                name: name.clone(),
                scope: *scope,
                cold_cache: *cold_cache,
                nargs: call.args.len(),
                framed: framed.then(Box::default),
                entries: Default::default(),
            },
        }
    }
}

/// A framed INIT can run before the VM has resolved its declaration. Link
/// only the VM's answer, then follow the two live publication cells. Keep
/// the declaration in the pinned site so the plan also survives retirement.
#[repr(C)]
pub(super) struct CachedCall {
    link: Cell<CachedLink>,
    owner: std::cell::OnceCell<super::FuncRef>,
    ip: usize,
    argc: usize,
    nested: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CachedLink {
    frameless_slot: usize,
    framed_slot: usize,
    // Class ID for a method guard, ClassEntry address for NEW.
    class: usize,
    slots: u32,
    plan: super::framed::Plan,
    #[cfg(test)]
    hits: usize,
}

impl CachedCall {
    pub(super) fn new(ip: usize, argc: usize, nested: bool) -> Self {
        Self {
            link: Cell::new(CachedLink {
                frameless_slot: 0,
                framed_slot: 0,
                class: 0,
                slots: 0,
                plan: super::framed::Plan::EMPTY,
                #[cfg(test)]
                hits: 0,
            }),
            owner: Default::default(),
            ip,
            argc,
            nested,
        }
    }

    fn fill(&self, vm: &Vm<'_>, obj: Option<&ZObject>) -> Option<()> {
        use super::{Opcode, Rc, cflags};
        let frame = vm.frames.last()?;
        let oa = frame.oa()?;
        let op = oa.ops.get(self.ip)?;
        let mut class = 0;
        let func = match op.code {
            Opcode::InitMethodCall => {
                let ce = &obj?.ce;
                let slot = op.ext & !super::METHOD_NAME_LOWERCASE;
                let index = oa.method_cache.get_scoped(slot, ce.id, frame.scope())?;
                let (_, method) = ce.methods.get_index(index)?;
                if ce.has_internal_handlers
                    || !dispatch::direct_instance(method)
                    || method.flags & acc::CHANGED != 0
                {
                    return None;
                }
                class = ce.id as usize;
                method.clone()
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => oa.cached_function(self.ip)?,
            Opcode::New => {
                let ce = oa.cached_class(self.ip)?;
                let ctor = ce.magic.ctor.as_ref()?;
                if !ce.plain_instantiation
                    || !ce.defaults_ready.get()
                    || !ce.statics_ready.get()
                    || ce.flags & cflags::DEPRECATED != 0
                    // An inner guard may discard the speculative allocation
                    // before replaying NEW. No destructor may observe it.
                    || (self.nested && ce.magic.dtor.is_some())
                    || (ctor.visibility() != acc::PUBLIC && ctor.scope != frame.scope())
                {
                    return None;
                }
                class = Rc::as_ptr(&ce) as usize;
                ctor.clone()
            }
            _ => return None,
        };
        let body = func.op_array()?;
        if self.argc < func.required as usize
            || self.argc > func.num_params()
            || func.num_params() > body.num_slots as usize
            || !func.accepts_positional_values(self.argc)
            || func.hook.is_some()
            || !super::is_framed_direct_eligible(&func, body)
            || !body.jit().check_or_bind_scope(func.scope)
        {
            return None;
        }
        self.owner.set(func).ok()?;
        let func = self.owner.get()?;
        let body = func.op_array()?;
        let jit = body.jit();
        // SAFETY: the site is pinned and its OnceCell owns both handles.
        let plan = unsafe {
            super::framed::Plan::from_link(
                [
                    std::ptr::from_ref(func) as usize,
                    std::ptr::from_ref(body) as usize,
                ],
                self.argc,
            )
        };
        self.link.set(CachedLink {
            frameless_slot: jit.frameless_entry_ptr() as usize,
            framed_slot: jit.method_entry.as_ptr() as usize,
            class,
            slots: body.num_slots,
            plan,
            #[cfg(test)]
            hits: 0,
        });
        Some(())
    }
}

/// Resolve before the first send. On a hit SCR1 holds the live entry,
/// SCR2 the fixed slot count. A nested call restores the plan only after
/// its child returns, since they share an outgoing packet.
pub(super) fn emit_cached_call(
    a: &mut Assembler,
    site: *const CachedCall,
    receiver: super::UserCallReceiver,
    slow: Label,
    direct: Option<Label>,
) {
    use super::UserCallReceiver as Receiver;
    let abi = ZvalAbi::get();
    let instance = matches!(
        receiver,
        Receiver::Cv(_) | Receiver::Tmp(_) | Receiver::This
    );
    if instance {
        if let Receiver::Cv(slot) | Receiver::Tmp(slot) = receiver {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj.into());
            a.b_cond(Cond::Ne, slow);
            a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
            a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
        } else {
            a.cbz(super::MJ_THIS, slow);
            a.mov(MJ_SCR0, super::MJ_THIS);
        }
        a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
        a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_flags_off);
        a.mov_imm64(MJ_SCR2, BLOCKED_OBJ_FLAGS as u64);
        a.tst_w(MJ_SCR1, MJ_SCR2);
        a.b_cond(Cond::Ne, slow);
    }
    let linked = a.label();
    a.mov_imm64(MJ_SCR5, site as u64);
    a.ldr(
        MJ_SCR1,
        MJ_SCR5,
        offset_of!(CachedLink, frameless_slot) as u32,
    );
    a.cbnz(MJ_SCR1, linked);
    a.mov(ARG0, MJ_VM);
    if instance {
        a.ldr(ARG1, SP, OFF_CALLEE_THIS);
    } else {
        a.mov_imm64(ARG1, 0);
    }
    a.mov_imm64(ARG2, site as u64);
    a.mov_imm64(ARG3, 0);
    a.call_abs(CALL_TMP, fill_call_pic as *const () as usize);
    a.cbz(RET0, slow);
    a.mov_imm64(MJ_SCR5, site as u64);
    a.ldr(
        MJ_SCR1,
        MJ_SCR5,
        offset_of!(CachedLink, frameless_slot) as u32,
    );
    a.bind(linked);
    if instance {
        a.ldr(MJ_SCR0, SP, OFF_CALLEE_THIS);
        a.ldr(MJ_SCR0, MJ_SCR0, abi.zobj_ce_off);
        a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
        a.ldr(MJ_SCR2, MJ_SCR5, offset_of!(CachedLink, class) as u32);
        a.cmp(MJ_SCR0, MJ_SCR2);
        a.b_cond(Cond::Ne, slow);
    }
    a.ldr(MJ_SCR1, MJ_SCR1, 0);
    let ready = a.label();
    a.cbnz(MJ_SCR1, ready);
    a.ldr(MJ_SCR2, MJ_SCR5, offset_of!(CachedLink, framed_slot) as u32);
    a.ldr(MJ_SCR2, MJ_SCR2, 0);
    a.cbz(MJ_SCR2, slow);
    if let Some(framed) = direct {
        a.add_imm(MJ_SCR2, MJ_SCR5, offset_of!(CachedLink, plan) as u16);
        a.str(MJ_SCR2, SP, super::OFF_FRAME_PLAN);
        a.b(framed);
    }
    a.bind(ready);
    if direct.is_some() {
        a.ldr_w(MJ_SCR2, MJ_SCR5, offset_of!(CachedLink, slots) as u32);
    }
}

pub(super) fn restore_plan(a: &mut Assembler, site: *const CachedCall) {
    let plan = site as usize + offset_of!(CachedLink, plan);
    a.mov_imm64(ARG1, plan as u64);
    a.str(ARG1, SP, super::OFF_FRAME_PLAN);
    a.ldr(ARG1, ARG1, 0);
}

pub(super) fn load_slots(a: &mut Assembler, site: *const CachedCall) {
    a.mov_imm64(MJ_SCR2, site as u64);
    a.ldr_w(MJ_SCR2, MJ_SCR2, offset_of!(CachedLink, slots) as u32);
}

#[cfg(test)]
pub(super) fn count_return(a: &mut Assembler, site: *const CachedCall) {
    a.mov_imm64(MJ_SCR5, site as u64);
    count_hit(a, offset_of!(CachedLink, hits));
}

pub(super) fn load_class(a: &mut Assembler, site: *const CachedCall) {
    a.mov_imm64(ARG1, site as u64);
    a.ldr(ARG1, ARG1, offset_of!(CachedLink, class) as u32);
}

/// Resolve and compile through the shared ABI before publishing a row.
/// A private ancestor substitution can be called once, but has no stable
/// receiver-table link. Never copy a colliding or unresolved link.
#[cold]
unsafe extern "C" fn fill_call_pic(
    vm: &mut Vm<'_>,
    obj: *const ZObject,
    site: *const (),
    out: *mut [usize; 2],
) -> usize {
    // Cached framed sites publish directly into their pinned link. The
    // polymorphic resolver instead returns a target in two scratch words.
    if out.is_null() {
        // SAFETY: emit_cached_call supplies a pinned site and either a
        // guarded live receiver or null for a function or constructor.
        let pic = unsafe { &*site.cast::<CachedCall>() };
        return usize::from(pic.fill(vm, unsafe { obj.as_ref() }).is_some());
    }
    // SAFETY: emit_call_pic supplies a live object and its pinned PIC.
    let (obj, pic) = unsafe { (&*obj, &*site.cast::<CallPic>()) };
    let site = &pic.resolver;
    let ce = &obj.ce;
    if obj.flags.get() & BLOCKED_OBJ_FLAGS != 0
        || ce.has_internal_handlers
        || ce.id == EMPTY
        || !dispatch::accepts_pic_call(ce, &site.name, site.scope, site.nargs)
    {
        return 0;
    }
    // SAFETY: the caller retains the receiver, site and two-word output
    // across resolution. No sends or child stack reservation have occurred.
    let result = unsafe { abi::jit_prepare_method_call(vm, obj, site, out) };
    let link = site.entries[ce.id as usize % site.entries.len()].get();
    if result != 0
        && link.class == ce.id as usize
        && link.entry_slot != 0
        && let Some(row) = pic.rows.iter().find(|row| row.get().ce_id == EMPTY)
    {
        row.set(CallEntry {
            ce_id: ce.id,
            layout: link.layout,
            entry_slot: link.entry_slot,
            // SAFETY: only a matching receiver-table link can publish
            // framed addresses. Private substitutions never fill a row.
            framed: unsafe {
                super::framed::Plan::from_link(
                    site.framed
                        .as_ref()
                        .map_or([0; 2], |links| links[ce.id as usize % links.len()].get()),
                    site.nargs,
                )
            },
            #[cfg(test)]
            hits: 0,
        });
    }
    result
}

/// Select the native entry in SCR1 and its layout in SCR2. Both flow into
/// the same reservation, sends, link, indirect call and unwind as a fixed
/// target. The receiver has been spilled and all operands are still live.
pub(super) fn emit_call_pic(
    a: &mut Assembler,
    tables: &mut PinnedTables,
    call: &super::VirtualUserCall,
    framed: Option<Label>,
    slow: Label,
    lookup: usize,
) {
    let site = tables.pin(CallPic::new(call, framed.is_some()));
    let resolver = site as usize + offset_of!(CallPic, resolver);
    let fill = a.label();
    let secondary = a.label();
    let ready = a.label();
    let paused = a.label();
    let abi = ZvalAbi::get();
    a.ldr(MJ_SCR1, SP, OFF_CALLEE_THIS);
    a.ldr_w(MJ_SCR1, MJ_SCR1, abi.zobj_flags_off);
    a.mov_imm64(MJ_SCR2, BLOCKED_OBJ_FLAGS as u64);
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.cmp_imm(MJ_TIMEOUT, crate::timer::POLL_INTERVAL as u16);
    a.b_cond(Cond::Ls, secondary);
    probe::<CallEntry>(a, site.cast(), fill);
    a.ldr(MJ_SCR1, MJ_SCR5, offset_of!(CallEntry, entry_slot) as u32);
    a.ldr(MJ_SCR1, MJ_SCR1, 0);
    a.cbz(MJ_SCR1, paused);
    a.ldr(MJ_SCR2, MJ_SCR5, offset_of!(CallEntry, layout) as u32);
    #[cfg(test)]
    count_hit(a, offset_of!(CallEntry, hits));
    a.b(ready);

    a.bind(paused);
    if let Some(framed) = framed {
        // A hit needs only stable table addresses. The installer reads the
        // live method entry after checking scope and the refresh counter.
        a.add_imm(MJ_SCR1, MJ_SCR5, offset_of!(CallEntry, framed) as u16);
        a.ldr(MJ_SCR2, MJ_SCR1, 0);
        a.cbz(MJ_SCR2, secondary);
        #[cfg(test)]
        count_hit(a, offset_of!(CallEntry, hits));
        a.str(MJ_SCR1, SP, super::OFF_FRAME_PLAN);
        a.b(framed);
    } else {
        a.b(secondary);
    }
    a.bind(fill);
    if framed.is_some() {
        let zero = a.store_operand(MJ_SCR1, 0);
        a.str(zero, SP, super::OFF_FRAME_PLAN);
    }
    // The last comparison left its key in SCR3. Rows fill in order.
    a.cmp_u32(MJ_SCR3, EMPTY, MJ_SCR1);
    a.b_cond(Cond::Ne, secondary);
    a.mov(ARG0, MJ_VM);
    a.ldr(ARG1, SP, OFF_CALLEE_THIS);
    a.mov_imm64(ARG2, site as u64);
    a.add_imm(ARG3, SP, OFF_CALL_TARGET as u16);
    a.call_abs(CALL_TMP, fill_call_pic as *const () as usize);
    a.cbz(RET0, slow);
    if let Some(framed) = framed {
        let native = a.label();
        a.cmp_imm(RET0, 2);
        a.b_cond(Cond::Ne, native);
        a.ldp(MJ_SCR1, MJ_SCR2, SP, OFF_CALL_TARGET as i32);
        a.stp(MJ_SCR1, MJ_SCR2, SP, OFF_FE_ITERS as i32);
        a.b(framed);
        a.bind(native);
    }
    a.ldp(MJ_SCR1, MJ_SCR2, SP, OFF_CALL_TARGET as i32);
    a.b(ready);

    a.bind(secondary);
    if framed.is_some() {
        let zero = a.store_operand(MJ_SCR1, 0);
        a.str(zero, SP, super::OFF_FRAME_PLAN);
    }
    a.mov_imm64(ARG0, resolver as u64);
    a.call_abs(CALL_TMP, lookup);
    a.bind(ready);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::{FramelessState, MethodState};

    fn publish_frame(vm: &Vm<'_>, func: &crate::func::FuncRef) {
        let oa = func.op_array().unwrap();
        let jit = oa.jit();
        assert!(jit.check_or_bind_scope(func.scope));
        jit.replace_frameless_state(FramelessState::Unsupported);
        let method = super::super::compile_method(vm, func, oa, func.scope, None, true).unwrap();
        jit.replace_method_state(MethodState::Compiled(method));
    }

    #[test]
    fn cold_spans_link_during_one_framed_activation() {
        for framed in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut vm = Vm::new();
            assert_eq!(
                vm.run_direct(
                    r#"
                class NumberBox {
                    public $n;
                    function __construct($n) { $this->n = $n + 1; }
                    function add($x, $y) { return $x + $y; }
                }
                function increment($x) { return $x + 1; }
                function once() {
                    $sum = 0;
                    for ($i = 0; $i < 12; ++$i) {
                        $box = new NumberBox($i);
                        $a = $box->add($i, 3);
                        $b = increment($a);
                        $c = $box->add(increment($b), 2);
                        $d = increment($box->add($c, 1));
                        $other = new NumberBox(increment($i));
                        $sum += $d + $box->n + $other->n;
                    }
                    return $sum;
                }
            "#
                ),
                0
            );
            let caller = vm.find_function(b"once").unwrap();
            let increment = vm.find_function(b"increment").unwrap();
            let ce = &vm.classes[b"numberbox".as_slice()];
            for f in [
                &increment,
                &ce.methods[b"add".as_slice()],
                ce.magic.ctor.as_ref().unwrap(),
            ] {
                if framed {
                    publish_frame(&vm, f);
                } else {
                    let body = f.op_array().unwrap();
                    assert_ne!(
                        body.jit().compile_frameless_now(
                            &vm,
                            f,
                            body,
                            f.scope.map(crate::class::class_by_id),
                            None
                        ),
                        0
                    );
                }
            }
            publish_frame(&vm, &caller);
            let oa = caller.op_array().unwrap();
            let jit = oa.jit();
            let entry = jit.method_entry.get();
            let value = vm.invoke_call(crate::vm::Call::new(caller.clone()), vec![]);
            assert!(matches!(value, Some(Zval::Long(342))), "{value:?}");
            assert_eq!(jit.method_entry.get(), entry);
            assert_eq!(jit.method_recompiles.get(), 0);
            let counts = || {
                let state = jit.method_state.borrow();
                let MethodState::Compiled(code) = &*state else {
                    panic!("missing caller")
                };
                code._pinned_tables
                    .0
                    .iter()
                    .filter_map(|t| t.downcast_ref::<CachedCall>())
                    .map(|site| (site.ip, oa.ops[site.ip].code, site.link.get().hits))
                    .collect::<Vec<_>>()
            };
            let hits = counts();
            assert_eq!(hits.len(), 9, "{hits:?}");
            assert!(
                hits.iter().all(|&(_, _, n)| n == 11),
                "framed={framed} {hits:?}"
            );

            // Retired code stays mapped. A cached code address would still
            // produce the right value, but the native counters would advance.
            let ce = &vm.classes[b"numberbox".as_slice()];
            for f in [
                &increment,
                &ce.methods[b"add".as_slice()],
                ce.magic.ctor.as_ref().unwrap(),
            ] {
                let target = f.op_array().unwrap().jit();
                target.replace_method_state(MethodState::Unsupported);
                target.replace_frameless_state(FramelessState::Unsupported);
            }
            let value = vm.invoke_call(crate::vm::Call::new(caller.clone()), vec![]);
            assert!(matches!(value, Some(Zval::Long(342))), "{value:?}");
            assert_eq!(jit.method_entry.get(), entry);
            assert_eq!(counts(), hits);
        }
    }

    #[test]
    fn linked_calls_miss_before_sends_and_unwind_once() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert!(vm.repl_start());
        vm.repl_eval(
            br#"
            class Target {
                function read($v) { return $v + 10; }
                function __destruct() { echo 'drop,'; }
            }
            class Reference { function read(&$v) { return ++$v; } }
            class Hidden { private function read($v) {} }
            function input($n) {
                echo 'in', $n, ',';
                if ($n == 4) throw new Exception('fail');
                return $n;
            }
            function runOnce($hide) {
                $t = new Target;
                $r = new Reference;
                $n = 2;
                for ($i = 0; $i < 5; ++$i) {
                    $o = $i === 2 ? $r : $t;
                    if ($i === 3) $alias =& $n;
                    echo $o->read($n), '/', $n, ',';
                }
                unset($o);
                for ($i = 0; $i < 5; ++$i) {
                    $o = $hide && $i === 4 ? new Hidden : $t;
                    try { echo $o->read(input($i)), ','; }
                    catch (Error $e) { echo 'hidden,'; }
                    catch (Exception $e) { echo $e->getMessage(), ','; }
                }
                unset($t, $o);
                echo 'done';
            }
        "#,
        );
        let caller = vm.find_function(b"runonce").unwrap();
        let input = vm.find_function(b"input").unwrap();
        publish_frame(&vm, &input);
        publish_frame(
            &vm,
            &vm.classes[b"target".as_slice()].methods[b"read".as_slice()],
        );
        publish_frame(&vm, &caller);
        for (hide, end) in [(false, "in4,fail"), (true, "hidden")] {
            vm.capture_output();
            vm.invoke_call(crate::vm::Call::new(caller.clone()), vec![Zval::Bool(hide)]);
            assert_eq!(
                vm.take_output(),
                format!("12/2,12/2,3/3,13/3,13/3,in0,10,in1,11,in2,12,in3,13,{end},drop,done")
                    .as_bytes()
            );
        }
        let state = caller.op_array().unwrap().jit().method_state.borrow();
        let MethodState::Compiled(code) = &*state else {
            panic!()
        };
        let mut hits: Vec<_> = code
            ._pinned_tables
            .0
            .iter()
            .filter_map(|t| t.downcast_ref::<CachedCall>())
            .filter(|site| site.owner.get().is_some())
            .map(|site| site.link.get().hits)
            .collect();
        hits.sort_unstable();
        assert_eq!(hits, [3, 7, 7]);
    }

    fn check_rows(rows: [(ClassId, usize); WAYS]) {
        for (i, (id, hits)) in rows.iter().enumerate() {
            assert_ne!(*id, EMPTY, "{rows:?}");
            assert!(rows[..i].iter().all(|(other, _)| other != id), "{rows:?}");
            assert!(*hits >= 30, "{rows:?}");
        }
    }

    #[test]
    fn four_cold_property_layouts_link_without_recompilation() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class A { public int $n = 0; }
            class B { public $pad = 6, $n; }
            class C { public $a, $b; public int $n = 1; }
            class D { public $a, $b, $c, $d, $e, $f, $g, $h, $n; }
            function roundTrip(&$calls, $o, $v) {
                ++$calls;
                if (!$o) return 0;
                $o->n = $v;
                return $o->n;
            }
            function fastRoundTrip($o, $v) {
                if (!$o) return 0;
                $o->n = $v;
                return $o->n;
            }
            $calls = 0;
            for ($i = 0; $i < 100; ++$i) {
                roundTrip($calls, null, 0);
                fastRoundTrip(null, 0);
            }
            $objects = [new A, new B, new C, new D];
            $sum = 0;
            for ($i = 0; $i < 240; ++$i) {
                $o = $objects[$i % 4];
                $sum += roundTrip($calls, $o, $i) + fastRoundTrip($o, $i);
            }
            echo $sum, ':', $calls, ':', $objects[1]->pad, ':';
            foreach ($objects as $o) echo $o->n, ',';
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"57360:340:6:236,237,238,239,");
        let jit = vm.functions[b"roundtrip".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        assert_eq!(jit.method_recompiles.get(), 0);
        let state = jit.method_state.borrow();
        let MethodState::Compiled(f) = &*state else {
            panic!("missing framed entry")
        };
        let fast = vm.functions[b"fastroundtrip".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        assert_eq!(fast.frameless_recompiles.get(), 0);
        let fast_state = fast.frameless_state.borrow();
        let FramelessState::Compiled(g) = &*fast_state else {
            panic!("missing frameless entry")
        };
        for tables in [&f._pinned_tables, &g._pinned_tables] {
            let pics: Vec<_> = tables
                .0
                .iter()
                .filter_map(|t| t.downcast_ref::<PropPic>())
                .collect();
            assert_eq!(pics.len(), 2);
            for pic in pics {
                check_rows(pic.rows.each_ref().map(|r| (r.get().ce_id, r.get().hits)));
            }
        }
    }

    #[test]
    fn property_misses_keep_references_diagnostics_and_hooks() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class A { public $n; }
            class B { public int $n; }
            class R { public readonly int $n; function __construct() { $this->n = 7; } }
            class H { public int $n { get => $this->n + 1; set { $this->n = $value * 2; } } }
            class P { private $n = 4; }
            class M {
                private $n = 1;
                function __get($k) { return $this->n + 1; }
                function __set($k, $v) { $this->n = $v + 2; }
            }
            function put($o, $v) { $o->n = $v; }
            function readN($o) { return $o->n; }
            $a = new A; $b = new B;
            for ($i = 0; $i < 120; ++$i) { put($a, $i); readN($a); }
            put($b, 11); echo readN($b), ':';
            $alias =& $b->n; put($b, 42); echo $alias, ':', readN($b), ':';
            unset($b->n);
            try { readN($b); } catch (Error $e) { echo 'undef:'; }
            put($b, '18'); echo readN($b), ':';
            try { put($b, []); } catch (TypeError $e) { echo 'type:'; }
            $r = new R;
            try { put($r, 9); } catch (Error $e) { echo 'readonly:', readN($r), ':'; }
            $p = new P;
            try { put($p, 3); } catch (Error $e) { echo 'write:'; }
            try { readN($p); } catch (Error $e) { echo 'read:'; }
            foreach ([new H, new M, new stdClass] as $o) {
                put($o, 5); echo readN($o), ':';
            }
            echo $alias;
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"11:42:42:undef:18:type:readonly:7:write:read:11:8:5:42"
        );
    }

    #[test]
    fn hot_fixed_and_four_way_calls_skip_both_frame_bridges() {
        use crate::jit::abi::{FRAME_BRIDGES, NATIVE_ZERO_CABI_FRAMES, ZvalAbi};
        use crate::zval::Zval;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert!(ZvalAbi::get().frame.is_some());
        assert_eq!(
            vm.run_direct(
                r#"
            function fixed($n) { if ($n < 0) return debug_backtrace(); return $n+1; }
            function relay($n) { if ($n < 0) return debug_backtrace(); return fixed($n); }
            class A { function calc($n) { if ($n < 0) return debug_backtrace(); return $n+1; } }
            class B { function calc($n) { if ($n < 0) return debug_backtrace(); return $n+2; } }
            class C { function calc($n) { if ($n < 0) return debug_backtrace(); return $n+3; } }
            class D { function calc($n) { if ($n < 0) return debug_backtrace(); return $n+4; } }
            function dispatch($o,$n) { if ($n < 0) return debug_backtrace(); return $o->calc($n); }
            function batch($poly) {
                static $objects;
                $objects ??= [new A,new B,new C,new D];
                $sum=0;
                for ($i=0;$i<256;++$i) {
                    $sum += $poly ? dispatch($objects[$i%4],10) : relay(10);
                }
                return $sum;
            }
            fixed(-1); relay(-1);
            $list = [new A,new B,new C,new D];
            foreach ($list as $o) {
                $o->calc(-1);
                for ($i=0; $i<100; ++$i) $o->calc(10);
            }
            dispatch($list[0],-1);
            for ($i=0; $i<120; ++$i) dispatch($list[$i%4],10);
            for ($i=0;$i<4;++$i) { batch(false); batch(true); }
        "#
            ),
            0
        );
        let func = vm.find_function(b"batch").unwrap();
        for (poly, expected) in [(false, 2816), (true, 3200)] {
            // Warm the invocation boundary after run_direct shuts the timer down.
            vm.invoke_call(crate::vm::Call::new(func.clone()), vec![Zval::Bool(poly)]);
            let rows = |vm: &Vm<'_>| {
                let jit = vm.functions[b"dispatch".as_slice()]
                    .op_array()
                    .unwrap()
                    .jit();
                let state = jit.method_state.borrow();
                let MethodState::Compiled(f) = &*state else {
                    panic!("missing dispatch entry")
                };
                let pic = f
                    ._pinned_tables
                    .0
                    .iter()
                    .find_map(|t| t.downcast_ref::<CallPic>())
                    .unwrap();
                check_rows(pic.rows.each_ref().map(|r| (r.get().ce_id, r.get().hits)));
                pic.rows.each_ref().map(|r| {
                    let row = r.get();
                    assert!(!row.framed.target.contains(&0));
                    // The live frameless cell must be paused for every row.
                    // SAFETY: the class owns the cell while the VM is alive.
                    assert_eq!(unsafe { *(row.entry_slot as *const usize) }, 0);
                    row.hits
                })
            };
            let before = rows(&vm);
            NATIVE_ZERO_CABI_FRAMES.set(0);
            FRAME_BRIDGES.set([0; 2]);
            let value = vm.invoke_call(crate::vm::Call::new(func.clone()), vec![Zval::Bool(poly)]);
            assert!(
                matches!(value,Some(Zval::Long(n)) if n==expected),
                "{value:?}"
            );
            let hits = NATIVE_ZERO_CABI_FRAMES.get();
            let bridges = FRAME_BRIDGES.get();
            let after = rows(&vm);
            assert_eq!(after, before.map(|n| n + if poly { 64 } else { 0 }));
            assert_eq!(
                hits,
                if poly { 256 } else { 512 },
                "poly={poly} hits={hits} bridges={bridges:?}"
            );
            assert_eq!(bridges, [0; 2], "poly={poly} hits={hits}");
        }
    }

    #[test]
    fn four_framed_entries_from_both_caller_modes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        crate::jit::abi::NATIVE_FRAMES.set([0; 2]);
        assert_eq!(
            vm.run_direct(
                r#"
            class A { function calc($n) { static $v = 1; return $n + $v; } }
            class B { function calc($n) { static $v = 2; return $n + $v; } }
            class C { function calc($n) { static $v = 3; return $n + $v; } }
            class D { function calc($n) { static $v = 4; return $n + $v; } }
            function fast($o, $n) { if (!$o) return 0; return $o->calc($n); }
            function framed(&$calls, $o, $n) { ++$calls; if (!$o) return 0; return $o->calc($n); }
            $calls = 0;
            $list = [new A, new B, new C, new D];
            foreach ($list as $o) for ($i=0; $i<100; ++$i) $o->calc(1);
            for ($i=0; $i<80; ++$i) {
                fast(null, 0);
                framed($calls, $list[$i % 2], 0);
            }
            $sum = 0;
            for ($i=0; $i<300; ++$i) {
                $o = $list[$i % 4];
                $sum += fast($o, 10) + framed($calls, $o, 10);
            }
            echo $sum, ':', $calls;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"7500:380");
        let counts = crate::jit::abi::NATIVE_FRAMES.get();
        assert!(counts.iter().all(|&n| n > 240), "{counts:?}");
        let check = |tables: &PinnedTables| {
            let pic = tables
                .0
                .iter()
                .find_map(|t| t.downcast_ref::<CallPic>())
                .unwrap();
            check_rows(pic.rows.each_ref().map(|r| (r.get().ce_id, r.get().hits)));
            assert!(
                pic.rows
                    .iter()
                    .all(|row| !row.get().framed.target.contains(&0))
            );
        };
        let fast = vm.functions[b"fast".as_slice()].op_array().unwrap().jit();
        let framed = vm.functions[b"framed".as_slice()].op_array().unwrap().jit();
        assert_eq!(fast.frameless_recompiles.get(), 0);
        assert_eq!(framed.method_recompiles.get(), 0);
        let fast_state = fast.frameless_state.borrow();
        let FramelessState::Compiled(f) = &*fast_state else {
            panic!("missing frameless entry")
        };
        check(&f._pinned_tables);
        let framed_state = framed.method_state.borrow();
        let MethodState::Compiled(f) = &*framed_state else {
            panic!("missing framed entry")
        };
        check(&f._pinned_tables);
    }

    #[test]
    fn four_native_targets_and_overflow_in_both_callers() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class A { function calc(int $n) { return $n + 1; } }
            class B extends A {}
            class C extends A { function calc(int $n, $k = 3) { return $n + $k; } }
            class D { function calc($n) { return $n + 4; } }
            class E { function calc($n) { return $n + 20; } }
            function fast($o, $n) { if (!$o) return 0; return $o->calc($n); }
            function framed(&$calls, $o, $n) { ++$calls; if (!$o) return 0; return $o->calc($n); }
            $calls = 0;
            $list = [new A, new B, new C, new D, new E];
            for ($i=0; $i<80; ++$i) {
                fast(null, 0);
                framed($calls, $list[$i % 2], 0);
            }
            $sum = 0;
            for ($i=0; $i<300; ++$i) {
                $o = $list[$i % 5];
                $sum += fast($o, 10) + framed($calls, $o, 10);
            }
            echo $sum, ':', $calls;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"9480:380");
        let check = |tables: &PinnedTables| {
            let pic = tables
                .0
                .iter()
                .find_map(|t| t.downcast_ref::<CallPic>())
                .unwrap();
            check_rows(pic.rows.each_ref().map(|r| (r.get().ce_id, r.get().hits)));
            assert!(
                pic.rows
                    .iter()
                    .all(|r| r.get().ce_id != vm.classes[b"e".as_slice()].id)
            );
        };
        let fast = vm.functions[b"fast".as_slice()].op_array().unwrap().jit();
        let framed = vm.functions[b"framed".as_slice()].op_array().unwrap().jit();
        assert_eq!(fast.frameless_recompiles.get(), 0);
        assert_eq!(framed.method_recompiles.get(), 0);
        let fast_state = fast.frameless_state.borrow();
        let FramelessState::Compiled(f) = &*fast_state else {
            panic!("missing frameless entry")
        };
        check(&f._pinned_tables);
        let framed_state = framed.method_state.borrow();
        let MethodState::Compiled(f) = &*framed_state else {
            panic!("missing framed entry")
        };
        check(&f._pinned_tables);
    }

    #[test]
    fn mixed_getters_use_live_entries_and_preserve_temporary_receivers() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class A { public $n = 1; function value() { return $this->n; } }
            class B { public $pad, $n = 2; function value() { return $this->n; } }
            class C { public $n = 2; function value() { return $this->n + 1; } }
            class D { public $n = 2; function value() { return 2 * $this->n; } }
            class Last {
                function value() { echo 'call:'; throw new Exception('failed'); }
                function __destruct() { echo 'drop:'; }
            }
            function visit($a, $i) { return $a[$i]->value(); }
            $list = [new A, new C, new B, new D];
            $sum = 0;
            for ($i = 0; $i < 240; ++$i) $sum += visit($list, $i % 4);
            echo $sum, ':';
            try { visit([new Last], 0); } catch (Exception $e) { echo $e->getMessage(); }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"600:call:faileddrop:");
        let jit = vm.functions[b"visit".as_slice()].op_array().unwrap().jit();
        let state = jit.frameless_state.borrow();
        let FramelessState::Compiled(f) = &*state else {
            panic!("missing frameless entry")
        };
        let pic = f
            ._pinned_tables
            .0
            .iter()
            .find_map(|t| t.downcast_ref::<CallPic>())
            .unwrap();
        check_rows(pic.rows.each_ref().map(|r| (r.get().ce_id, r.get().hits)));
    }

    #[test]
    fn typed_object_stores_and_temporary_writes_guard_ownership() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Payload { public $v = 5; }
            class Child extends Payload {}
            class Box { public Payload $n; }
            class Other { public $n; }
            class Watch {
                public $n;
                function __destruct() { echo 'drop:', $this->n; }
            }
            function store($o, $v) { $o->n = $v; }
            function borrowBox($item) { return $item; }
            function viaCall($item, $v) { borrowBox($item)->n = $v; }
            $a = new Other; $b = new Box;
            for ($i=0; $i<100; ++$i) store($a, $i);
            for ($i=0; $i<100; ++$i) {
                store($b, new Child);
                viaCall($a, $i);
            }
            try { store($b, new Other); } catch (TypeError $e) { echo 'type:'; }
            echo $b->n->v, ':', $a->n, ':';
            viaCall(new Watch, 8);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"type:5:99:drop:8");
        for name in ["store", "viacall"] {
            let jit = vm.functions[name.as_bytes()].op_array().unwrap().jit();
            let state = jit.frameless_state.borrow();
            let FramelessState::Compiled(f) = &*state else {
                panic!("{name}")
            };
            assert!(
                f._pinned_tables
                    .0
                    .iter()
                    .filter_map(|t| t.downcast_ref::<PropPic>())
                    .any(|pic| pic.rows.iter().any(|r| r.get().hits > 60)),
                "{name}"
            );
        }
    }

    #[test]
    fn lexical_access_remains_local_to_the_compiled_site() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Owner {
                private int $n = 0;
                private function adjust($v) { return $v + 2; }
                function update($o, $v) {
                    $o->n = $v;
                    return $o->adjust($o->n);
                }
            }
            class Child extends Owner {
                public int $n = 9;
                public function adjust($v, $other) { return $other; }
            }
            class Peer {
                public int $n = 0;
                public function adjust($v) { return $v + 3; }
            }
            $owner = new Owner; $child = new Child; $peer = new Peer;
            for ($i = 0; $i < 120; ++$i) $owner->update($peer, $i);
            for ($i = 0; $i < 120; ++$i) $x = $owner->update($i % 2 ? $child : $owner, $i);
            echo $x, ':', $child->n, ':', $child->adjust(1, 7), ':', $peer->n;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"121:9:7:119");
    }

    #[test]
    fn method_misses_replay_before_sends_and_unwind_once() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class A { function f($v) { return $v + 1; } }
            class B { function f($v) { if ($v < 0) throw new Exception('stop'); return $v + 2; } }
            class P { private function f($v) { return 0; } }
            class More { function f($v, $other) { return 0; } }
            class RefArg { function f(&$v) { return ++$v; } }
            class Typed { function f(int $v) { return $v; } }
            class ByRef { public $n = 5; function &f($v) { return $this->n; } }
            class StaticCall { static function f($v) { return $v + 4; } }
            class Magic { function __call($name, $args) { return $args[0] * 2; } }
            function applyF($o, $v) { $x = $o->f($v); return $x * 10 + $v; }
            $a = new A; $b = new B;
            for ($i = 0; $i < 160; ++$i) applyF($i % 2 ? $a : $b, $i);
            try { applyF($b, -1); } catch (Exception $e) { echo $e->getMessage(), ':'; }
            try { applyF(new P, 3); } catch (Error $e) { echo 'private:'; }
            try { applyF(new More, 3); } catch (ArgumentCountError $e) { echo 'arity:'; }
            try { applyF(new Typed, []); } catch (TypeError $e) { echo 'type:'; }
            echo applyF(new ByRef, 3), ':', applyF(new StaticCall, 3), ':';
            echo applyF(new RefArg, 3), ':', applyF(new Magic, 3), ':', applyF($b, 3);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"stop:private:arity:type:53:73:44:63:53");
    }
}
