//! Shared method compiler for AArch64 and x86_64.
//!
//! A frame-resident entry can resume at any bytecode instruction. A frameless
//! entry runs on reserved VM slots and publishes its address to compiled
//! callers. A builtin constructor can expose a temporary caller during
//! reentry. Side exits rebuild the active chain at the first unconsumed
//! instruction, including any suspended argument evaluation.

mod arguments;
mod arithmetic;
mod array_dim;
mod array_literal;
mod array_predicate;
mod assertions;
mod assign;
mod branches;
mod builtin_call;
mod builtin_leaf;
mod builtin_plan;
mod builtins;
mod call_result;
mod callback;
mod calls;
pub(super) mod closures;
mod comparison;
mod constructors;
mod containers;
mod declared_write;
mod dim_write;
mod dispatch;
mod exits;
pub(super) mod fcall;
mod foreach;
mod frame;
pub(super) mod framed;
mod frameless;
mod guarded_read;
mod identity;
mod ir_loop;
mod iteration;
mod leaf;
mod nested_calls;
mod params;
mod pic;
mod projection;
mod prologue;
mod prop_read;
mod prop_write;
mod properties;
mod property_dim;
mod request;
mod returns;
mod scalar;
mod slots;
mod stubs;
mod type_guards;
mod type_ops;
mod user_plan;

use arguments::{
    VirtualArg, VirtualInterOp, emit_fetch_this_to_slot, emit_varg_ptr, emit_virtual_inter_ops,
    packed_argument, positional_cast,
};
use array_dim::{PackedList, integer_offset_candidate};
use assertions::{assertion_sends, assertion_target};
use assign::{cached_lexical_default, resolve_folded_class_const, resolve_folded_global_const};
use builtin_call::emit_virtual_builtin_call;
use builtin_leaf::BuiltinLeaf;
use builtin_plan::{ByteTable, analyze_virtual_builtin_calls, nested_builtin};
use builtins::{emit_builtin_inputs, emit_fast_builtin, emit_final_arithmetic, emit_split_first};
use calls::emit_virtual_user_call;
use closures::{capture_run, closure_send};
use constructors::{initializer_plan, jit_new_property_list, property_list_initializer};
use exits::{
    ReturnOperand, SlowSite, bind_fused_interior, emit_inline_return_operand, make_dtor_exit,
    make_slow,
};
use fcall::jit_do_fcall_framed;
use frame::*;
use framed::{
    emit_framed_handler, emit_framed_result, emit_op_slow, framed_handler, positional_run,
};
use identity::emit_strict_identity;
use iteration::emit_split_loop;
use leaf::{
    InlinedLeafCall, analyze_inlined_leaf_calls, emit_inlined_leaf_call, emit_leaf_capacity,
    emit_leaf_guard,
};
use nested_calls::{
    DeferredDispatch, deferred_argument, promote_nested_builtin_calls, promote_nested_user_calls,
};
use properties::{
    concat_property_slot, declared_this_prop_slot, emit_clone_defined_prop_to_slot,
    emit_guard_obj_slot_writable, emit_guard_prop_write_type, emit_resolve_cv_obj_props,
    property_write_type_guard, resolve_static_prop_write, resolve_this_prop_slot,
    resolve_this_prop_write,
};
use scalar::{
    emit_identity_cast, emit_integer_argument, emit_load_long_or_slow, emit_truth_branch,
};
use slots::{
    emit_check_and_drop_slot_safe, emit_clone_slot, emit_consume_two_tmps,
    emit_drop_slot_already_guarded, emit_guard_plain_value, emit_guard_safe_overwrite_or_str,
    emit_guard_scalar_slot, emit_load_const_cloned, emit_load_operand_tag, emit_operand_ptr,
    emit_overwrite_slot_and_drop, emit_quiet_release, emit_read_owned_value, emit_retain_pair,
    emit_retain_plain, emit_store_bool_const, emit_store_undef, is_inline_literal_copyable,
    is_readable_op, plain_tag_mask, raw_zval_words,
};
pub(super) use stubs::MethodStubs;
use stubs::method_stubs;
use type_guards::TagBranch::{InMask, OutsideMask};
use type_guards::{
    emit_guard_loaded_type, emit_guard_return_tag, emit_guard_static_return,
    emit_guard_typed_operand, emit_subtype_check, resolve_single_type_class_id,
    type_decl_fast_tag_mask, type_mask_to_tag_mask, typecheck_fast_tag_mask,
};
use user_plan::{analyze_virtual_user_calls, lexical_constructor};

use super::setter::Setter;

use std::collections::HashMap;
use std::rc::Rc;

use super::abi::{
    FramelessMeta, InitPropsPlan, METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN, MethodExit,
    ObjDimPic, ZvalAbi, is_direct_jit_safe_builtin, jit_append_string, jit_append_string_tmp,
    jit_array_tail, jit_assign_dim, jit_assign_obj_dim_pic, jit_assign_obj_poly, jit_binary_arith,
    jit_case_dispatch, jit_cast_plain, jit_closure_op, jit_new_object, jit_root_receiver,
    jit_static_property,
};
use super::arch::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, Label, MJ_FI, MJ_LITS,
    MJ_OUT_RET, MJ_SAVE_BYTES, MJ_SAVED_SP, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5,
    MJ_SLOTS, MJ_STACK_HDR, MJ_THIS, MJ_THIS_PROPS, MJ_TIMEOUT, MJ_VM, RET0, RET1, Reg, SP,
    align_frame_size,
};
use super::memory::emit_code;
use crate::class::{ClassEntry, ClassId, cflags};
use crate::func::{FastBuiltin, FuncBody, FuncRef, acc};
use crate::kernel::stack::VM_STACK_ACTIVE_CLOSURE_OFFSET;
use crate::object::{ZObj, ZObject, oflags};
use crate::opcode::{
    FUSE_NEXT_BRANCH, INTEGER_PROPERTY_UPDATE, METHOD_NAME_LOWERCASE, Op, OpArray, OpArrayRef,
    Opcode, Operand, fetch_class, path_base,
};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::Zval;

/// A framed return writes the value first. A successful native return can
/// omit a trailing range of untouched or already emptied slots from cleanup.
#[derive(Default)]
#[repr(C)]
pub(crate) struct FramedReturn {
    pub(crate) value: Zval,
    pub(crate) untouched: u32,
    // Input in the return packet's padding. Only stack-backed slots carry
    // the alignment guarantee needed to recover the segment header.
    pub(crate) stack_backed: bool,
}

/// Native entry point for a frame-resident general compiled PHP method/function.
/// `fi_and_start_ip` packs `fi` in bits `0..32` and `start_ip` in bits `32..64`.
pub(crate) type MethodEntryFn = unsafe extern "C" fn(
    vm: *mut Vm<'_>,
    fi_and_start_ip: usize,
    slots: *mut Zval,
    this_obj: *const ZObject,
    timeout: u64,
    out_ret: *mut FramedReturn,
) -> MethodExit;

/// Native entry point for a frameless compiled PHP method/function/closure.
/// Runs directly on `VmStack` `slots[0..num_slots]` (args in `0..nargs`, rest `Undef`).
pub(crate) type FramelessEntryFn = unsafe extern "C" fn(
    vm: *mut Vm<'_>,
    slots: *mut Zval,
    this_obj: *const ZObject,
    timeout: u64,
    call_info: usize,
    out_ret: *mut Zval,
) -> MethodExit;

/// Metadata accessed from compiled code for O(1) native IP re-entry.
#[repr(C)]
struct MethodMeta {
    code_base: usize,
    ip_offsets: *const u32,
    ops_len: usize,
}

/// Cache misses that prevented specialization when this version was built.
/// Keep bytecode positions only, never request-local targets or receivers.
pub(super) struct ColdSites {
    ips: Box<[u32]>,
    scope: Option<ClassId>,
}

impl ColdSites {
    #[inline(always)]
    pub(super) fn is_empty(&self) -> bool {
        self.ips.is_empty()
    }

    pub(super) fn ready(&self, oa: &OpArray) -> bool {
        self.ips.iter().any(|&ip| {
            let op = &oa.ops[ip as usize];
            match op.code {
                Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                    oa.cached_function(ip as usize).is_some()
                }
                Opcode::New => oa.cached_class(ip as usize).is_some_and(|ce| {
                    (ce.plain_instantiation || constructors::builtin_ctor(&ce).is_some())
                        && ce.defaults_ready.get()
                        && ce.statics_ready.get()
                }),
                Opcode::RecvInit => self.scope.is_some_and(|id| {
                    op.jmp != 0 && oa.class_constant_cache.get(op.jmp, id).is_some()
                }),
                Opcode::InitMethodCall => {
                    let site = op.ext & !METHOD_NAME_LOWERCASE;
                    site != 0 && oa.method_cache.get_named(site).is_some()
                }
                Opcode::InitStaticMethodCall => oa.static_method_cache.get_named(op.jmp).is_some(),
                Opcode::FetchObjR | Opcode::FetchObjIs => oa
                    .property_cache
                    .recent_for_scope(op.ext, self.scope)
                    .is_some(),
                Opcode::AssignObj
                | Opcode::AssignObjOp
                | Opcode::PreIncObj
                | Opcode::PostIncObj
                | Opcode::PreDecObj
                | Opcode::PostDecObj
                | Opcode::PathObj => oa
                    .property_cache
                    .recent_write_for_scope(op.jmp & !INTEGER_PROPERTY_UPDATE, self.scope)
                    .is_some(),
                _ => false,
            }
        })
    }

    /// Poll at the old recompilation threshold. Back off when the missing
    /// branch stays cold, but keep noticing sites first reached much later.
    pub(super) fn should_refresh(&self, oa: &OpArray, hits: &std::cell::Cell<u16>) -> bool {
        if self.ips.is_empty() {
            return false;
        }
        let n = hits.get().wrapping_add(1);
        hits.set(if n == 576 { 288 } else { n });
        matches!(n, 36 | 72 | 144 | 288 | 576) && self.ready(oa)
    }
}

/// The assembler embeds data addresses, so each table must stay at a stable
/// address through publication, execution and retirement of the method.
#[derive(Default)]
struct PinnedTables(Vec<Box<dyn std::any::Any>>);

impl PinnedTables {
    fn pin<T: 'static>(&mut self, table: T) -> *const T {
        let table = Box::new(table);
        let ptr = std::ptr::from_ref(&*table);
        self.0.push(table);
        ptr
    }
}

/// Request-local compiled frame-resident method artifact owned by `OpArrayJit`.
pub(crate) struct CompiledMethod {
    pub(crate) entry: MethodEntryFn,
    pub(crate) can_inline_return: bool,
    pub(super) can_upgrade_return: bool,
    pub(super) cold_sites: ColdSites,
    _meta: Box<MethodMeta>,
    _ip_offsets: Box<[u32]>,
    _pinned_consts: Box<[Zval]>,
    _pinned_tables: PinnedTables,
}

/// Request-local compiled frameless method artifact owned by `OpArrayJit`.
pub(crate) struct CompiledFrameless {
    pub(crate) entry: FramelessEntryFn,
    pub(super) expected_this_ce: Option<ClassId>,
    pub(crate) num_slots: u32,
    /// Leading parameters accepted by the value-only entry. A surplus
    /// scalar is possible only when this covers the complete signature.
    pub(crate) value_params: u32,
    pub(super) cold_sites: ColdSites,
    pub(super) meta: Box<FramelessMeta>,
    _pinned_consts: Box<[Zval]>,
    _pinned_tables: PinnedTables,
}

const BLOCKED_OBJ_FLAGS: u32 =
    oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;

#[derive(Clone, Copy)]
enum EmitMode {
    Framed,
    Frameless {
        meta_ptr: usize,
        num_slots: u32,
        num_fe_iters: usize,
    },
}

impl EmitMode {
    #[inline(always)]
    fn is_frameless(self) -> bool {
        matches!(self, Self::Frameless { .. })
    }

    fn has_frame_packet(self) -> bool {
        matches!(
            self,
            Self::Framed
                | Self::Frameless {
                    num_fe_iters: 0,
                    ..
                }
        )
    }

    /// Frames with live native cursors reserve the outgoing packet for iterators.
    fn accepts_target(self, func: &FuncRef, oa: &OpArray) -> bool {
        (self.has_frame_packet() && is_framed_direct_eligible(func, oa))
            || is_frameless_eligible(func, oa)
    }
}

/// Immutable control-flow and slot helpers shared by scalar opcode emitters.
struct ScalarOps<'a> {
    oa: &'a OpArray,
    mode: EmitMode,
    labels: &'a [Label],
    targets: &'a [bool],
    dispatch: Label,
    exit_interp: Label,
    exit_frame_done: Label,
    clone_slot: Label,
    drop_slot: Label,
}

struct Reads<'a, 'vm> {
    control: &'a ScalarOps<'a>,
    vm: &'a Vm<'vm>,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    list_end: usize,
}

impl ScalarOps<'_> {
    fn slow(&self, a: &mut Assembler, ip: usize) {
        emit_op_slow(
            a,
            self.mode,
            ip,
            ip + 1,
            self.labels,
            self.dispatch,
            self.exit_interp,
            self.exit_frame_done,
        );
    }
}

/// Pre-analyzed virtualized builtin call span (`Init*Fcall* ... DoFcall`).
enum BuiltinDispatch {
    Fast(FastBuiltin),
    Dimension(FastBuiltin, Operand, Operand),
    Direct(FuncRef),
}

struct VirtualBuiltinCall {
    init_ip: usize,
    do_ip: usize,
    dispatch: BuiltinDispatch,
    args: Vec<VirtualArg>,
    preg_matches_cv: Option<u32>,
    byte_table: Option<ByteTable>,
    produced_tmps: Vec<u32>,
    inter_ops: Vec<VirtualInterOp>,
    nested_user_call: Option<Box<VirtualUserCall>>,
}

#[derive(Clone, Copy)]
struct UserCallArm {
    ce_id: Option<ClassId>,
    entry_slot_ptr: usize,
    callee_num_slots: u32,
    callee_num_params: u32,
    func_ptr: usize,
    oa_ptr: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UserCallReceiver {
    None,
    This,
    /// A non-static self:: or parent:: call keeps the runtime receiver.
    Forwarded {
        scope: ClassId,
        constructor: bool,
    },
    /// Named static dispatch to an ancestor's declaration.
    InheritedStatic(ClassId),
    Cv(u32),
    /// `InitMethodCall` on an object held in `Tmp(tmp)` (e.g., `$this->prop->method(...)`).
    Tmp(u32),
    /// `InitDynamicCall` on a closure held in `Cv(cv)`.
    DynamicClosureCv(u32),
    /// `InitDynamicCall` on a closure held in `Tmp(tmp)` (e.g. `(self::$fn)(...)`, `($this->cbs[$k])(...)`).
    DynamicClosureTmp(u32),
    /// Exact positional initialization, with no constructor frame or call.
    InitProps {
        plan: InitPropsPlan,
        dst_tmp: u32,
    },
    CachedNew {
        dst_tmp: u32,
    },
    /// `New` + frameless `__construct(...)` writing the new object into `Tmp(dst_tmp)`.
    NewObject {
        ce_ptr: usize,
        dst_tmp: u32,
    },
}

impl UserCallReceiver {
    /// An implicit receiver survives every send in the caller's saved
    /// register. A static or free call can reconstruct its null receiver.
    /// Only a dynamic receiver needs the outgoing packet across calls.
    fn load(self, a: &mut Assembler, dst: Reg) {
        match self {
            Self::This | Self::Forwarded { .. } => a.mov(dst, MJ_THIS),
            Self::None | Self::InheritedStatic(_) => a.mov_imm64(dst, 0),
            _ => a.ldr(dst, SP, OFF_CALLEE_THIS),
        }
    }
}

enum MethodMiss {
    Lookup {
        name: crate::zval::ZStr,
        scope: Option<ClassId>,
        cold_cache: Option<(*const crate::opcode::ClassMemberCache, u32)>,
    },
    /// A framed call whose declaration is known only after INIT runs.
    Cached(*const pic::CachedCall),
}

/// Pre-analyzed direct frameless JIT-to-JIT user call span (`InitMethodCall` /
/// `InitStaticMethodCall` / `Init[Ns]FcallByName` / `InitDynamicCall` ... `DoFcall`).
struct VirtualUserCall {
    init_ip: usize,
    do_ip: usize,
    receiver: UserCallReceiver,
    /// Lexical and called classes for a monomorphic self:: or static:: site.
    relative_scope: Option<(ClassId, ClassId)>,
    /// Up to 4 PIC arms for polymorphic method calls; 1 arm for monomorphic / static / free calls.
    arms: Vec<UserCallArm>,
    array_predicate: Option<array_predicate::ArrayPredicate>,
    property_query: Option<array_predicate::PropertyQuery>,
    builtin_leaf: Option<BuiltinLeaf>,
    /// Runtime lookup for calls without a matching compiled arm.
    megamorphic_method: Option<MethodMiss>,
    args: Vec<VirtualArg>,
    produced_tmps: Vec<u32>,
    inter_ops: Vec<VirtualInterOp>,
    nested_user_call: Option<Box<VirtualUserCall>>,
}

impl VirtualUserCall {
    fn needs_called_scope(&self) -> bool {
        self.relative_scope.is_some()
            || self
                .nested_user_call
                .as_deref()
                .is_some_and(Self::needs_called_scope)
    }

    fn can_promote_into_argument(&self) -> bool {
        // Keep the pending outer call intact when a scope or receiver
        // guard can fail after earlier arguments have been evaluated.
        !matches!(
            self.receiver,
            UserCallReceiver::Forwarded { .. } | UserCallReceiver::InheritedStatic(_)
        )
    }
}

/// Both direct entries require positional value sends. An omitted optional
/// reference receives its own local default. Callers check the supplied prefix.
fn accepts_direct_values(func: &FuncRef, oa: &OpArray) -> bool {
    !oa.is_generator
        && oa.auto_globals.is_empty()
        && func.flags & (acc::RETURN_REFERENCE | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD)
            == 0
        && func.accepts_positional_values(func.required as usize)
}

pub(super) fn is_framed_direct_eligible(func: &FuncRef, oa: &OpArray) -> bool {
    !func.is_variadic() && accepts_direct_values(func, oa)
}

/// Check whether `oa` is eligible for Frameless Direct JIT compilation.
pub(crate) fn is_frameless_eligible(func: &FuncRef, oa: &OpArray) -> bool {
    frameless_iterators(func, oa).is_some()
}

/// Plan only the snapshots the native activation can own. Operations
/// requiring a full frame can still live on a cold branch. Materialize
/// before the first such operation, while its inputs are still intact.
fn frameless_iterators(func: &FuncRef, oa: &OpArray) -> Option<Vec<u32>> {
    let abi = ZvalAbi::get();
    if !abi.zobj_fast_layout
        || !abi.fast_rc_at_zero
        || !accepts_direct_values(func, oa)
        || oa.ops.is_empty()
        || (oa.ops.len() == 1 && oa.ops[0].code != Opcode::Return)
        || oa.ops.len() > 2048
        || oa.num_slots > 128
        || oa.try_catch.iter().any(|tc| tc.finally_op != 0)
        || (func.is_variadic() && func.params.last().is_none_or(|p| p.by_ref))
    {
        return None;
    }
    let mut tmps = Vec::new();
    let mut early_return = false;
    let mut skip_until = 0;
    for (ip, op) in oa.ops.iter().enumerate() {
        // Avoid compiling a prefix that must immediately materialize.
        // This is a profitability check. Every unsupported operation has
        // its own unconditional VM exit, regardless of control flow.
        let conditional = early_return || ip < skip_until;
        match op.code {
            Opcode::JmpZ | Opcode::JmpNz | Opcode::Coalesce | Opcode::JmpSet => {
                skip_until = skip_until.max(op.jmp as usize);
            }
            Opcode::Return => early_return = true,
            Opcode::BindStatic if !func.is_closure() && !conditional => return None,
            Opcode::FuncGetArgs | Opcode::FeResetRw if !conditional => return None,
            Opcode::FeResetR => {
                let Operand::Tmp(t) = op.result else {
                    return None;
                };
                if !tmps.contains(&t) {
                    if tmps.len() < MAX_INLINE_FE_ITERS {
                        tmps.push(t);
                    } else if !conditional {
                        return None;
                    }
                }
            }
            _ => {}
        }
        if matches!(op.code, Opcode::InitFcallByName | Opcode::InitNsFcallByName)
            && let Operand::Const(ci) = op.op2
            && let Some(Zval::Str(name)) = oa.literals.get(ci as usize)
        {
            let b = name.as_bytes();
            if b.eq_ignore_ascii_case(b"func_num_args")
                || b.eq_ignore_ascii_case(b"func_get_arg")
                || b.eq_ignore_ascii_case(b"func_get_args")
                || b.eq_ignore_ascii_case(b"debug_backtrace")
                || b.eq_ignore_ascii_case(b"debug_print_backtrace")
                || b.eq_ignore_ascii_case(b"get_defined_vars")
                || b.eq_ignore_ascii_case(b"compact")
                || b.eq_ignore_ascii_case(b"extract")
            {
                return None;
            }
        }
    }
    Some(tmps)
}

/// Compile an eligible `OpArray` to a frame-resident general native method.
pub(crate) fn compile_method(
    vm: &Vm<'_>,
    func: &FuncRef,
    oa: &OpArrayRef,
    scope_id: Option<ClassId>,
    this_obj: Option<&ZObj>,
    allow_inline_return: bool,
) -> Option<CompiledMethod> {
    let abi = ZvalAbi::get();
    if !abi.zobj_fast_layout || !abi.fast_rc_at_zero {
        return None;
    }
    if oa.ops.len() < 2
        || oa.ops.len() > 16384
        || oa.num_slots > 512
        || (allow_inline_return && !oa.auto_globals.is_empty())
    {
        return None;
    }

    let expected_this_ce = this_obj.map(|o| o.ce().id);
    let has_finally = oa.try_catch.iter().any(|tc| tc.finally_op != 0);
    let eligible_return =
        !oa.is_generator && !has_finally && func.flags & acc::RETURN_REFERENCE == 0;

    let can_inline_return = allow_inline_return && eligible_return;
    let mut meta = Box::new(MethodMeta {
        code_base: 0,
        ip_offsets: std::ptr::null(),
        ops_len: oa.ops.len(),
    });
    let meta_ptr = (&*meta as *const MethodMeta) as usize;

    #[cfg(feature = "jit-profile")]
    let mut map = super::profile::Map::default();
    let (code, offsets, pinned_consts, pinned_tables, cold_sites) = emit_method_code(
        #[cfg(feature = "jit-profile")]
        &mut map,
        vm,
        func,
        oa,
        scope_id,
        expected_this_ce,
        can_inline_return,
        EmitMode::Framed,
        meta_ptr,
        &[],
        None,
    )?;

    let (entry_ptr, _size) = emit_code(code)?;
    #[cfg(feature = "jit-profile")]
    map.publish(entry_ptr, _size, "framed", func, oa);
    oa.jit().published(vm, oa);
    let ip_offsets = offsets.into_boxed_slice();
    meta.code_base = entry_ptr as usize;
    meta.ip_offsets = ip_offsets.as_ptr();

    Some(CompiledMethod {
        entry: unsafe { std::mem::transmute::<*const u8, MethodEntryFn>(entry_ptr) },
        can_inline_return,
        can_upgrade_return: !allow_inline_return && eligible_return && oa.auto_globals.is_empty(),
        cold_sites,
        _meta: meta,
        _ip_offsets: ip_offsets,
        _pinned_consts: pinned_consts.into_boxed_slice(),
        _pinned_tables: pinned_tables,
    })
}

/// Compile a direct entry using the caller’s reserved VM slots.
pub(crate) fn compile_frameless_method(
    vm: &Vm<'_>,
    func: &FuncRef,
    oa_ref: &OpArrayRef,
    scope: Option<Rc<ClassEntry>>,
    expected_this_ce: Option<ClassId>,
) -> Option<CompiledFrameless> {
    let fe_iter_tmps = frameless_iterators(func, oa_ref)?;
    let scope_id = scope.as_ref().map(|s| s.id);
    let num_fe_iters = fe_iter_tmps.len();
    let mut meta = Box::new(FramelessMeta {
        func: func.clone(),
        oa: oa_ref.clone(),
        scope,
        num_slots: oa_ref.num_slots,
        fe_iter_tmps: fe_iter_tmps.clone().into_boxed_slice(),
        pending_outer: Vec::new(),
        exit_score: std::cell::Cell::new(0),
        exit_run: Default::default(),
        retry_delay: std::cell::Cell::new(0),
    });
    let meta_ptr = (&*meta as *const FramelessMeta) as usize;

    #[cfg(feature = "jit-profile")]
    let mut map = super::profile::Map::default();
    let (code, _offsets, pinned_consts, pinned_tables, cold_sites) = emit_method_code(
        #[cfg(feature = "jit-profile")]
        &mut map,
        vm,
        func,
        oa_ref,
        scope_id,
        expected_this_ce,
        true,
        EmitMode::Frameless {
            meta_ptr,
            num_slots: oa_ref.num_slots,
            num_fe_iters,
        },
        0,
        &fe_iter_tmps,
        Some(&mut meta.pending_outer),
    )?;

    let (entry_ptr, _size) = emit_code(code)?;
    #[cfg(feature = "jit-profile")]
    map.publish(entry_ptr, _size, "frameless", func, oa_ref);
    oa_ref.jit().published(vm, oa_ref);
    Some(CompiledFrameless {
        expected_this_ce,
        entry: unsafe { std::mem::transmute::<*const u8, FramelessEntryFn>(entry_ptr) },
        num_slots: oa_ref.num_slots,
        value_params: func
            .params
            .iter()
            .take_while(|p| !p.by_ref && !p.variadic)
            .count() as u32,
        cold_sites,
        meta,
        _pinned_consts: pinned_consts.into_boxed_slice(),
        _pinned_tables: pinned_tables,
    })
}

// ============================================================================
// Shared Native Code Generator (Framed + Frameless)
// ============================================================================

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn emit_method_code(
    #[cfg(feature = "jit-profile")] map: &mut super::profile::Map,
    vm: &Vm<'_>,
    func: &FuncRef,
    oa_ref: &OpArrayRef,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    can_inline_return: bool,
    mode: EmitMode,
    framed_meta_ptr: usize,
    fe_iter_tmps: &[u32],
    mut pending_outer: Option<&mut Vec<super::abi::PendingOuter>>,
) -> Option<(
    super::memory::Code,
    Vec<u32>,
    Vec<Zval>,
    PinnedTables,
    ColdSites,
)> {
    let abi = ZvalAbi::get();
    let mut cold_sites = Vec::new();
    let oa: &OpArray = oa_ref;
    let jump_targets = collect_jump_targets(oa);
    let ir_loops = ir_loop::entries(oa_ref, mode, &jump_targets);
    let mut pinned_tables = PinnedTables::default();
    // Analyze leaves first so both kinds of outer calls can reuse their PICs.
    let inlined_leaf_calls = analyze_inlined_leaf_calls(
        vm,
        oa,
        scope_id,
        expected_this_ce,
        &jump_targets,
        &mut cold_sites,
    );
    let mut virtual_builtins = analyze_virtual_builtin_calls(
        vm,
        oa,
        scope_id,
        expected_this_ce,
        &inlined_leaf_calls,
        &jump_targets,
        &mut pinned_tables,
        &mut cold_sites,
    );
    // Both Framed and Frameless callers can invoke frameless callees directly.
    // Frameless callers link a stack-allocated `FramelessLink` onto
    // `VmStackHeader::frameless_top` so any nested materialization reconstructs
    // the full PHP call stack outermost-to-innermost.
    let mut virtual_user_calls = analyze_virtual_user_calls(
        vm,
        oa,
        scope_id,
        expected_this_ce,
        mode,
        &virtual_builtins,
        &inlined_leaf_calls,
        &jump_targets,
        &mut pinned_tables,
        &mut cold_sites,
    );
    promote_nested_builtin_calls(
        vm,
        oa,
        &inlined_leaf_calls,
        &jump_targets,
        &mut virtual_builtins,
        &mut virtual_user_calls,
        pending_outer.as_deref_mut(),
    );
    // A frameless continuation represents exactly one pending outer call.
    let passes = if mode.is_frameless() { 1 } else { 2 };
    for _ in 0..passes {
        if !promote_nested_user_calls(
            vm,
            oa,
            scope_id,
            expected_this_ce,
            &virtual_builtins,
            &inlined_leaf_calls,
            &jump_targets,
            &mut pinned_tables,
            &mut virtual_user_calls,
            pending_outer.as_deref_mut(),
        ) {
            break;
        }
    }

    // Framed callers can enter the VM without materializing. Let their
    // first call probe the specialized function and loop tiers as usual.
    if mode.is_frameless() {
        calls::link_cold_methods(
            oa,
            scope_id,
            &jump_targets,
            &cold_sites,
            &mut virtual_user_calls,
        );
    } else {
        user_plan::link_framed_calls(
            vm,
            oa,
            scope_id,
            &jump_targets,
            &virtual_builtins,
            &inlined_leaf_calls,
            &mut virtual_user_calls,
            &mut pinned_tables,
        );
    }
    // A linked method site learns new receivers in place. A failed leaf
    // analysis or an initially empty method cache no longer needs a rebuild.
    cold_sites.retain(|ip| {
        !virtual_user_calls
            .get(&(*ip as usize))
            .is_some_and(|call| matches!(call.megamorphic_method, Some(MethodMiss::Lookup { .. })))
    });
    let mut pinned_consts: Vec<Zval> = Vec::new();
    let mut a = Assembler::new();

    let op_labels: Vec<Label> = (0..oa.ops.len()).map(|_| a.label()).collect();
    let mut slow_sites: Vec<SlowSite> = Vec::new();

    let stubs = method_stubs(vm, mode.is_frameless())?;
    a.truth_stubs = Some(stubs.truth);
    let lbl_stub_clone = a.call_label(stubs.retain);
    let lbl_stub_drop = a.call_label(stubs.release);
    let lbl_dispatch_ip = a.label();
    let lbl_exit_interp = a.label();
    let lbl_exit_frame_done = a.label();
    let mut returns = returns::ReturnExits::new(&mut a, mode, oa, func.params.len() as u32);
    let lbl_resume_parent = a.label();
    let has_native_calls = !virtual_user_calls.is_empty()
        || virtual_builtins
            .values()
            .any(|v| v.nested_user_call.is_some())
        || (mode.is_frameless()
            && oa.ops.iter().any(|op| {
                op.code == Opcode::InitStaticMethodCall
                    && matches!(op.op1, Operand::Const(_))
                    && op.jmp != 0
                    && op.ext & crate::opcode::PARENT_HOOK == 0
            }));

    // Child calls own separate frames. The boxed cold state stays in place
    // across frame-stack growth and fiber switches. RESET/FREE, handler
    // entry and redispatch discard the view before it can be reused.
    let cache_cursor = !mode.is_frameless()
        && abi.slot_inline_matches_zval
        && !oa.is_generator
        && oa.try_catch.iter().all(|tc| tc.finally_op == 0)
        && oa.ops.iter().any(|op| op.code == Opcode::FeFetchR);
    prologue::Entry {
        has_ir_loops: !ir_loops.is_empty(),
        cache_cursor,
        func,
        oa,
        scope_id,
        expected_this_ce,
        mode,
        has_native_calls,
        needs_header: has_native_calls
            || (mode.is_frameless() && oa.ops.iter().any(|op| op.code == Opcode::New))
            || inlined_leaf_calls.values().any(|leaf| leaf.max_slots != 0),
        needs_called_scope: virtual_user_calls
            .values()
            .any(VirtualUserCall::needs_called_scope)
            || virtual_builtins.values().any(|v| {
                v.nested_user_call
                    .as_deref()
                    .is_some_and(VirtualUserCall::needs_called_scope)
            }),
    }
    .emit(&mut a, &op_labels, lbl_dispatch_ip);

    // ---- Main Bytecode Lowering Loop ---------------------------------------
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut ip = 0usize;
    let scalar_ops = ScalarOps {
        oa,
        mode,
        labels: &op_labels,
        targets: &jump_targets,
        dispatch: lbl_dispatch_ip,
        exit_interp: lbl_exit_interp,
        exit_frame_done: lbl_exit_frame_done,
        clone_slot: lbl_stub_clone,
        drop_slot: lbl_stub_drop,
    };
    let writes = prop_write::Writes {
        control: &scalar_ops,
        vm,
        func,
        scope_id,
        expected_this_ce,
    };
    let mut reads = Reads {
        control: &scalar_ops,
        vm,
        scope_id,
        expected_this_ce,
        list_end: 0,
    };
    let bindings = params::Bindings {
        control: &scalar_ops,
        vm,
        func,
        scope_id,
    };
    let return_context = type_ops::ReturnContext {
        vm,
        func,
        scope_id,
        can_inline_return,
    };
    let mut calls = fcall::Calls {
        control: &scalar_ops,
        vm,
        scope_id,
        expected_this_ce,
        fe_iter_tmps,
        leaves: &inlined_leaf_calls,
        users: &virtual_user_calls,
        builtins: virtual_builtins,
        pending_outer,
        resume_parent: lbl_resume_parent,
        deferred_assert: None,
        deferred_test: None,
        checked_leaf: None,
    };

    while ip < ops.len() {
        a.bind(op_labels[ip]);
        #[cfg(feature = "jit-profile")]
        a.region("body", Some(ip));

        if let Some(&entry) = ir_loops.get(&ip) {
            scalar_ops.emit_ir_loop(&mut a, ip, entry, cache_cursor);
        }
        if cache_cursor
            && matches!(
                ops[ip].code,
                Opcode::Catch | Opcode::FeResetRw | Opcode::FeFetchRw
            )
        {
            foreach::invalidate_cursor(&mut a);
        }
        if matches!(
            ops[ip].code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) {
            frameless::emit_probe(&mut a, &calls, ip, &mut pinned_tables);
        }
        if cache_cursor && ops[ip].code == Opcode::InitArray {
            array_literal::emit_literal_loop(&mut a, &scalar_ops, ip, &mut pinned_tables);
        }
        if let Some(next) = calls.emit(
            &mut a,
            ip,
            &mut slow_sites,
            &mut pinned_tables,
            &mut pinned_consts,
        ) {
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next);
            ip = next;
            continue;
        }

        let op = &ops[ip];
        match op.code {
            Opcode::AssignStaticProp
            | Opcode::AssignObj
            | Opcode::AssignObjOp
            | Opcode::PreIncObj
            | Opcode::PostIncObj
            | Opcode::PreDecObj
            | Opcode::PostDecObj
            | Opcode::PathBegin
                if let Some(next) = writes.property(
                    &mut a,
                    ip,
                    &mut slow_sites,
                    &mut pinned_tables,
                    &mut cold_sites,
                ) =>
            {
                ip = next;
            }
            Opcode::PathBegin
            | Opcode::AssignDim
            | Opcode::AssignDimOp
            | Opcode::UnsetDim
            | Opcode::IncDecDim
                if let Some(next) =
                    writes.dimension(&mut a, ip, &mut slow_sites, &mut pinned_tables) =>
            {
                ip = next;
            }

            Opcode::Nop | Opcode::OpData => {
                ip += 1;
            }

            Opcode::Free
            | Opcode::UnsetCv
            | Opcode::DeclareLambdaFunction
            | Opcode::BindLexical
            | Opcode::Recv
            | Opcode::RecvInit
            | Opcode::RecvVariadic
            | Opcode::FuncNumArgs
            | Opcode::BindStatic
            | Opcode::BindGlobal
                if let Some(next) = bindings.binding(
                    &mut a,
                    &mut slow_sites,
                    ip,
                    &mut pinned_tables,
                    &mut pinned_consts,
                    &mut cold_sites,
                ) =>
            {
                ip = next;
            }
            Opcode::Assign
            | Opcode::Cast
            | Opcode::FetchClassName
            | Opcode::QmAssign
            | Opcode::FetchThis
                if scalar_ops.assignment(&mut a, &mut slow_sites, ip, stubs.ref_store) =>
            {
                ip += 1;
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx | Opcode::DoFcall
                if let Some(next) = scalar_ops.send_or_call(&mut a, &mut slow_sites, ip) =>
            {
                ip = next;
            }
            Opcode::AssertCheck => {
                let target = op.jmp as usize;
                if target < ops.len() {
                    // The request's boxed VmState stays put across fiber switches.
                    // Reload zend.assertions on every check, including after ini_set.
                    a.mov_imm64(MJ_SCR0, std::ptr::from_ref(&vm.assertions) as u64);
                    a.ldr(MJ_SCR0, MJ_SCR0, 0);
                    a.cmp_imm(MJ_SCR0, 1);
                    a.b_cond(Cond::Ne, op_labels[target]);
                } else {
                    scalar_ops.slow(&mut a, ip);
                }
                ip += 1;
            }

            Opcode::Jmp => {
                scalar_ops.jump(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::JmpZ | Opcode::JmpNz => {
                scalar_ops.conditional(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::JmpZEx | Opcode::JmpNzEx => {
                scalar_ops.short_circuit(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::Bool | Opcode::BoolNot => {
                scalar_ops.boolean(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::IssetIsEmptyCv | Opcode::IssetIsEmptyThis => {
                ip = scalar_ops.isset(&mut a, &mut slow_sites, ip);
            }
            Opcode::JmpNull => {
                scalar_ops.nullsafe(&mut a, &mut slow_sites, ip);
                ip += 1;
            }
            Opcode::TypeCheck => {
                ip = scalar_ops.type_check(&mut a, &mut slow_sites, ip);
            }

            Opcode::FetchConstant | Opcode::FetchClassConstant
                if op.code == Opcode::FetchConstant
                    || op.jmp != 0
                    || (op.ext & 0xff) == fetch_class::SELF =>
            {
                reads.constant(
                    &mut a,
                    ip,
                    &mut slow_sites,
                    &mut pinned_consts,
                    &mut pinned_tables,
                );
                ip += 1;
            }
            Opcode::FetchObjR
            | Opcode::FetchObjIs
            | Opcode::FetchStaticPropR
            | Opcode::FetchStaticPropIs
            | Opcode::Clone
            | Opcode::IssetIsEmptyPropObj
                if let Some(next) = reads.property(
                    &mut a,
                    ip,
                    &mut slow_sites,
                    &mut pinned_tables,
                    &mut cold_sites,
                ) =>
            {
                ip = next;
            }
            Opcode::Count
            | Opcode::InitArray
            | Opcode::AddArrayElement
            | Opcode::RopeInit
            | Opcode::RopeAdd
            | Opcode::FetchDimR
            | Opcode::FetchDimIs
            | Opcode::FetchListR
            | Opcode::IssetIsEmptyDimObj
            | Opcode::ArrayKeyExists
            | Opcode::Strlen
            | Opcode::Concat
                if let Some(next) = reads.container(&mut a, ip, &mut slow_sites) =>
            {
                ip = next;
            }

            Opcode::FeResetR | Opcode::FeFetchR | Opcode::FeFree => {
                calls.checked_leaf = iteration::Iteration {
                    cache_cursor,
                    vm,
                    oa,
                    scope_id,
                    op_labels: &op_labels,
                    jump_targets: &jump_targets,
                    inlined_leaf_calls: &inlined_leaf_calls,
                    inline: mode.is_frameless().then_some(fe_iter_tmps),
                    drop_slot: lbl_stub_drop,
                }
                .emit(&mut a, ip, &mut slow_sites, &mut pinned_tables);
                ip += 1;
            }

            Opcode::New
                if matches!(op.op1, Operand::Const(_))
                    && let Operand::Tmp(dst) = op.result
                    && let Some(ce) = oa.cached_class(ip)
                    && ce.plain_instantiation
                    && ce.defaults_ready.get()
                    && ce.statics_ready.get()
                    && ce.magic.ctor.is_none()
                    && ops.get(ip + 1).is_some_and(|n| n.code == Opcode::DoFcall)
                    && (op.jmp as usize) < ops.len() =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, op.jmp as usize);
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                calls::emit_new(&mut a, Rc::as_ptr(&ce) as usize, dst);
                a.cbz(RET0, slow);
                a.b(op_labels[op.jmp as usize]);
                ip += 1;
            }

            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                ip = scalar_ops.identity(&mut a, &mut slow_sites, ip);
            }

            Opcode::IsSmaller | Opcode::IsSmallerOrEqual | Opcode::IsEqual | Opcode::IsNotEqual => {
                ip = scalar_ops.compare(&mut a, &mut slow_sites, ip);
            }

            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor => {
                scalar_ops.binary(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                scalar_ops.step(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::AssignOp
                if let Operand::Cv(cv) = op.op1
                    && matches!(op.result, Operand::Unused | Operand::Tmp(_))
                    && is_readable_op(op.op2)
                    && scalar_ops.update(&mut a, &mut slow_sites, ip, cv) =>
            {
                ip += 1;
            }

            Opcode::InstanceOf => {
                ip = scalar_ops.instance_of(
                    &mut a,
                    &mut slow_sites,
                    ip,
                    vm,
                    scope_id,
                    &mut pinned_tables,
                );
            }

            Opcode::CaseStrict | Opcode::Case => {
                ip = scalar_ops.case(&mut a, &mut slow_sites, ip);
            }

            Opcode::Coalesce | Opcode::JmpSet
                if (op.jmp as usize) > ip && (op.jmp as usize) < ops.len() =>
            {
                scalar_ops.forward(&mut a, &mut slow_sites, ip);
                ip += 1;
            }

            Opcode::VerifyReturnType => {
                ip = scalar_ops.verify_return(
                    &mut a,
                    &mut slow_sites,
                    ip,
                    &return_context,
                    &mut pinned_tables,
                    &mut returns,
                );
            }

            Opcode::Return if can_inline_return => {
                let (lbl_exit_return, tail) = returns.target(&mut a, op.op1, ops, ip);
                let ctor_null_ret = op.op1.is_unused()
                    || matches!(op.op1, Operand::Const(i) if matches!(literals[i as usize], Zval::Null));
                if func.flags & acc::CTOR != 0 && ctor_null_ret {
                    load_out_ret(&mut a, MJ_SCR3);
                    a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
                    a.b(lbl_exit_return);
                } else if func.flags & acc::CTOR != 0 {
                    scalar_ops.slow(&mut a, ip);
                } else {
                    match op.op1 {
                        Operand::Unused => {
                            load_out_ret(&mut a, MJ_SCR3);
                            a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
                            a.b(lbl_exit_return);
                        }
                        op1 if is_readable_op(op1) => {
                            let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                            emit_inline_return_operand(
                                &mut a,
                                abi,
                                literals,
                                ReturnOperand::Plain(op1, tail),
                                slow,
                                lbl_stub_clone,
                                lbl_exit_return,
                            );
                        }
                        _ => {
                            scalar_ops.slow(&mut a, ip);
                        }
                    }
                }
                ip += 1;
            }

            // Route known operations to their VM handler without a second
            // opcode dispatch. Guard misses use the same selection below.
            _ if !mode.is_frameless()
                && let Some((handler, next)) = framed_handler(ops, ip) =>
            {
                #[cfg(feature = "jit-profile")]
                a.region("framed_handler", Some(ip));
                emit_framed_handler(
                    &mut a,
                    handler,
                    ip,
                    next,
                    &op_labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
                ip += 1;
            }

            _ => {
                let expected = if matches!(
                    op.code,
                    Opcode::AssignObj | Opcode::AssignObjOp | Opcode::AssignDim
                ) && ip + 1 < ops.len()
                {
                    ip + 2
                } else {
                    ip + 1
                };
                emit_op_slow(
                    &mut a,
                    mode,
                    ip,
                    expected,
                    &op_labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
                ip += 1;
            }
        }
    }

    exits::Epilogue {
        mode,
        cache_cursor,
        has_native_calls,
        framed_meta_ptr,
        lbl_dispatch_ip,
        lbl_exit_interp,
        lbl_exit_frame_done,
        lbl_resume_parent,
    }
    .emit(&mut a, ops, &op_labels, &slow_sites, returns, stubs)?;

    #[cfg(feature = "jit-profile")]
    {
        *map = std::mem::take(&mut a.profile);
    }
    let (code, offsets) = a.finish_with_labels(&op_labels)?;
    // The builtin, leaf and direct-call passes can observe the same site.
    cold_sites.sort_unstable();
    cold_sites.dedup();
    let cold_sites = ColdSites {
        ips: cold_sites.into_boxed_slice(),
        scope: scope_id,
    };
    Some((code, offsets, pinned_consts, pinned_tables, cold_sites))
}

// ============================================================================
// Jump Target & Virtualized Builtin + User Call Analysis
// ============================================================================

fn jump_target(op: &Op) -> Option<usize> {
    match op.code {
        Opcode::Jmp
        | Opcode::JmpZ
        | Opcode::JmpNz
        | Opcode::JmpZEx
        | Opcode::JmpNzEx
        | Opcode::JmpSet
        | Opcode::JmpNull
        | Opcode::Coalesce
        | Opcode::FeResetR
        | Opcode::FeResetRw
        | Opcode::FeFetchR
        | Opcode::FeFetchRw
        | Opcode::New
        | Opcode::FastCall => Some(op.jmp as usize),
        _ => None,
    }
}

fn collect_jump_targets(oa: &OpArray) -> Vec<bool> {
    let ops = &oa.ops;
    let mut jump_targets = vec![false; ops.len()];
    for op in ops {
        if let Some(target) = jump_target(op).and_then(|ip| jump_targets.get_mut(ip)) {
            *target = true;
        }
    }
    for tc in &oa.try_catch {
        for &t in &[tc.catch_op, tc.finally_op, tc.finally_end] {
            if (t as usize) < ops.len() {
                jump_targets[t as usize] = true;
            }
        }
    }
    jump_targets
}

/// Optional receiver guard, selected declaration and user bytecode.
type ResolvedUserCall = (Option<ClassId>, FuncRef, OpArrayRef);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_retain_updates_only_counted_payloads() {
        let _request = crate::RequestGuard::begin();
        let _vm = Vm::new();
        let abi = ZvalAbi::get();
        for tags in [
            plain_tag_mask(abi),
            0xffff,
            1 << abi.tag_obj,
            (1 << abi.tag_null) | (1 << abi.tag_arr),
            1 << abi.tag_long,
        ] {
            let mut a = Assembler::new();
            a.mov(RET0, ARG0);
            a.mov(RET1, ARG1);
            emit_retain_plain(&mut a, abi, tags);
            a.ret();
            let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
            // SAFETY: the leaf only reads and increments the supplied count.
            let retain: extern "C" fn(u64, &mut usize) -> u64 =
                unsafe { std::mem::transmute(entry) };
            for tag in 0..32 {
                if tags & (1 << tag) == 0 {
                    continue;
                }
                let mut count = 7;
                let word = 0x1234_5678_9abc_de00 | u64::from(tag);
                assert_eq!(retain(word, &mut count), word);
                let owned = if tag < abi.str_tag_limit {
                    tag & 4 == 0
                } else {
                    tag == abi.tag_arr || tag == abi.tag_obj
                };
                assert_eq!(count, 7 + usize::from(owned));
            }
        }
    }

    #[test]
    fn native_tag_guards_exclude_one_tag_and_the_upper_tail() {
        let _request = crate::RequestGuard::begin();
        let _vm = Vm::new();
        for mask in [
            plain_tag_mask(ZvalAbi::get()),
            0x7ffd,
            0xffff_fffe,
            0xbfff_ffff,
        ] {
            for inside in [false, true] {
                let mut a = Assembler::new();
                let taken = a.label();
                let branch = if inside {
                    InMask(taken)
                } else {
                    OutsideMask(taken)
                };
                a.branch_tag(ARG0, mask, MJ_SCR0, branch);
                a.mov_imm64(RET0, 0);
                a.ret();
                a.bind(taken);
                a.mov_imm64(RET0, 1);
                a.ret();
                let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
                // SAFETY: this leaf accepts one integer in ARG0 and returns a boolean word.
                let run: extern "C" fn(u32) -> u32 = unsafe { std::mem::transmute(entry) };
                for tag in 0..=255 {
                    let member = tag < 32 && mask & (1 << tag) != 0;
                    assert_eq!(run(tag), u32::from(member == inside));
                }
            }
        }
    }

    #[cfg(feature = "ext-mbstring")]
    #[test]
    fn encoding_checks_preserve_codec_switches_and_argument_errors() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function flags($value) {
                return (int)mb_check_encoding($value, 'UTF-8') * 2 + (int)mb_check_encoding($value, 'ASCII');
            }
            for ($i = 0; $i < 200; ++$i) $n = flags('x');
            echo $n, ':', flags("é"), ':', flags("\xff"), ':', flags(["x","é"]), ':';
            try { flags(new stdClass); } catch (TypeError $e) { echo 'type'; }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"3:2:0:2:type");
    }

    #[test]
    fn inherited_constructor_keeps_called_scope_and_exception_ownership() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Base {
                public $name;
                protected function __construct(int $x) {
                    $this->name = static::class . $x;
                    if ($x < 0) throw new Exception($this->name);
                }
            }
            class Middle extends Base {}
            class Child extends Middle {
                public function __construct($x) { parent::__construct($x); }
            }
            class Sub extends Child {}
            for ($i = 0; $i < 100; ++$i) $o = new Child($i);
            echo $o->name, ':', (new Sub(2))->name, ':';
            try { new Sub(-1); } catch (Exception $e) { echo $e->getMessage(), ':'; }
            class Hidden { private function __construct() {} }
            class Exposed extends Hidden {
                public function __construct() { parent::__construct(); }
            }
            for ($i = 0; $i < 64; ++$i) {
                try { new Exposed(); } catch (Error $e) { if ($i === 63) echo "private"; }
            }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"Child99:Sub2:Sub-1:private");
    }
}
