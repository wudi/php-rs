//! General-Purpose Native Method & Frameless Direct JIT Compiler (AArch64 & x86_64).
//!
//! Compiles ANY hot PHP function, method, or closure with mixed `Zval` types
//! directly to native machine code in two complementary modes:
//!
//! 1. **Frame-Resident General Method (`CompiledMethod`)**:
//!    - Supports ANY entry `start_ip` (`0..ops.len()`), including `prepared_entry`
//!      (skipping `Recv`/`RecvInit`) and resuming after child calls.
//!    - Executes ALL hot opcodes natively with direct `ZObject` property access,
//!      constant-folded `FetchClassConstant`, virtualized `FastBuiltin` calls
//!      (including `PathBegin($this)+PathObj+SendVarEx(Path)` with ZERO `Path`
//!      and ZERO `ZStr::clone`!), AND direct 7-instruction `VmStack` calls to
//!      `CompiledFrameless` callees!
//! 2. **Frameless Direct Method (`CompiledFrameless`)**:
//!    - Runs directly on `VmStack` slots with **ZERO `Frame` struct**, **ZERO
//!      `Rc::clone`**, **ZERO `Call` struct**, and **ZERO `reset_slot_owners`**!
//!    - Published into `OpArrayJit::frameless_entry: Cell<usize>` so all already-
//!      compiled callers automatically link to it via a single load + `blr`!
//!    - On any cold slow-path opcode, warning, or exception, lazily materializes
//!      a real PHP `Frame` at the exact `ip` (`jit_frameless_materialize`) with
//!      100% PHP 8.5 semantic parity!

mod array_predicate;
mod guarded_read;
mod property_dim;

use super::setter::Setter;

use std::collections::HashMap;
use std::rc::Rc;

use super::abi::{
    ClosurePic, FramelessMeta, InitPropsPlan, METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN,
    MethodExit, ObjDimPic, PendingReceiver, ZvalAbi, is_direct_jit_safe_builtin,
    jit_add_array_elem, jit_append_string, jit_append_string_tmp, jit_arr_is_nonempty,
    jit_array_count, jit_array_key_exists, jit_array_pop_this_prop, jit_assign_dim,
    jit_assign_obj_dim_pic, jit_assign_obj_poly, jit_assign_ref_slot, jit_assign_static_prop,
    jit_binary_arith, jit_bind_lexical, jit_bind_static_closure, jit_bind_static_frameless,
    jit_byte_table, jit_call_builtin_direct, jit_call_user_framed_direct, jit_called_scope,
    jit_case_dispatch, jit_cast_plain, jit_clone_plain_obj, jit_clone_this_obj, jit_coalesce_dim,
    jit_concat_zvals, jit_declare_lambda_framed, jit_do_fcall_framed, jit_end_this_prop,
    jit_ensure_vm_stack_hdr, jit_eval_fast_builtin, jit_eval_preg_match_matches, jit_exec_op_slow,
    jit_explode_singleton, jit_fe_fetch_r, jit_fe_fetch_r_inline, jit_fe_finish_inline,
    jit_fe_free_framed, jit_fe_free_inline, jit_fe_reset_r_framed, jit_fe_reset_r_inline,
    jit_fetch_class_name, jit_fetch_constant, jit_fetch_dim_r, jit_fetch_obj_r_poly,
    jit_fetch_static_prop_r, jit_frameless_materialize, jit_free_vm_stack_slots_slow,
    jit_func_num_args, jit_identical_longs, jit_init_array, jit_instanceof_ce,
    jit_instanceof_dynamic, jit_is_callable_obj, jit_isset_dim, jit_new_initialized_obj,
    jit_new_plain_obj, jit_note_obj_possible_root, jit_note_overflow_at,
    jit_prepare_closure_call_pic, jit_prepare_method_call, jit_reference_matches,
    jit_reset_frameless_slots, jit_resume_materialized_parent, jit_rope_op, jit_scalar_cmp,
    jit_send_positional_framed, jit_static_return_matches, jit_step_ref_long, jit_str_eq_raw,
    jit_str_len1_truthy, jit_str_starts_with, jit_strcspn_memchr, jit_strpos, jit_strspn_mask256,
    jit_strtolower, jit_strtr_3arg, jit_substr, jit_substr_compare, jit_type_check_slow,
    jit_unset_dim, jit_unset_obj_dim_pic, jit_zval_clone_raw, jit_zval_drop_raw_framed,
    jit_zval_drop_raw_frameless,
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
use crate::kernel::stack::{
    VM_STACK_ACTIVE_CLOSURE_OFFSET, VM_STACK_FRAMELESS_DEPTH_OFFSET, VM_STACK_FRAMELESS_TOP_OFFSET,
    VM_STACK_HAS_HOLES_OFFSET, VM_STACK_SLOTS_OFFSET,
};
use crate::object::{ZObj, ZObject, oflags};
use crate::opcode::{
    FUSE_NEXT_BRANCH, INTEGER_PROPERTY_UPDATE, METHOD_NAME_LOWERCASE, Op, OpArray, OpArrayRef,
    Opcode, Operand, PropertyWrite, fetch_class, path_base,
};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::Zval;

/// A framed return writes the value first. Only a successful early return
/// with a proven untouched suffix sets the number of slots to omit from cleanup.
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
                    ce.plain_instantiation && ce.defaults_ready.get() && ce.statics_ready.get()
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
    _pinned_names: Box<[Box<crate::zval::ZStr>]>,
}

/// Request-local compiled frameless method artifact owned by `OpArrayJit`.
pub(crate) struct CompiledFrameless {
    pub(crate) entry: FramelessEntryFn,
    pub(crate) num_slots: u32,
    /// Leading parameters accepted by the value-only entry. A surplus
    /// scalar is possible only when this covers the complete signature.
    pub(crate) value_params: u32,
    pub(super) cold_sites: ColdSites,
    pub(super) meta: Box<FramelessMeta>,
    _pinned_consts: Box<[Zval]>,
    _pinned_tables: PinnedTables,
    _pinned_names: Box<[Box<crate::zval::ZStr>]>,
}

// Stack layout above saved callee-saved registers.
const OFF_FI_OR_DEPTH: u32 = MJ_SAVE_BYTES; // Framed: fi; Frameless: packed call info
const OFF_OUT_RET: u32 = MJ_SAVE_BYTES + 8;
const OFF_LITS: u32 = MJ_SAVE_BYTES + 16;
const OFF_SCRATCH_ZVAL: u32 = MJ_SAVE_BYTES + 24; // 16 bytes
const OFF_ARGV: u32 = MJ_SAVE_BYTES + 40; // 5 * 8 = 40 bytes
// Before reserving child slots, a builtin or property initializer can
// use these eight words for argument pointers. The resolved target has
// already been copied out, and no property lookup spans a call.
const OFF_ARG_PTRS: u32 = MJ_SAVE_BYTES + 80;
const OFF_CALL_TARGET: u32 = OFF_ARG_PTRS; // Method or closure lookup result
const OFF_CV_OBJ: u32 = MJ_SAVE_BYTES + 112;
const OFF_CV_PROPS: u32 = MJ_SAVE_BYTES + 120;
const OFF_SAVED_SP: u32 = MJ_SAVE_BYTES + 128;
const OFF_CALLEE_SLOTS: u32 = MJ_SAVE_BYTES + 136;
const OFF_CALLEE_THIS: u32 = MJ_SAVE_BYTES + 144;
const OFF_CALLEE_ENTRY: u32 = MJ_SAVE_BYTES + 152;
// Builtins borrow at most five pointers. The child's stack reservation
// starts only after argument evaluation, so its two words are free here.
const OFF_INT_ARG: u32 = OFF_SAVED_SP;
const _: () = assert!(OFF_ARG_PTRS + 5 * 8 <= OFF_INT_ARG && OFF_INT_ARG + 16 <= OFF_CALLEE_THIS);
const OFF_STACK_HDR: u32 = MJ_SAVE_BYTES + 160;
const OFF_PREV_CLOSURE: u32 = MJ_SAVE_BYTES + 168;
const _: () = assert!(OFF_ARG_PTRS + 8 * 8 <= OFF_CALLEE_THIS);
const MAX_INLINE_FE_ITERS: usize = 4;
const FE_ITER_STRIDE: u32 = 32;
const OFF_FE_ITERS: u32 = MJ_SAVE_BYTES + 176; // 4 * 32 = 128 bytes
const OFF_CALLED_SCOPE: u32 = MJ_SAVE_BYTES + 304;
const OFF_PARENT_MAT_PKT: u32 = MJ_SAVE_BYTES + 312; // 40 bytes (MaterializePacket for shadow link)
const OFF_FL_LINK: u32 = MJ_SAVE_BYTES + 352; // 48 bytes (FramelessLink: 6 words)
const FRAME_RAW_END: u32 = MJ_SAVE_BYTES + 400;
const _: () = {
    assert!(OFF_CALL_TARGET + size_of::<super::abi::ClosureCallTarget>() as u32 <= OFF_CV_OBJ);
    assert!(OFF_PARENT_MAT_PKT + size_of::<super::abi::MaterializePacket>() as u32 <= OFF_FL_LINK);
    assert!(OFF_FL_LINK + size_of::<super::abi::FramelessLink>() as u32 <= FRAME_RAW_END);
};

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
}

struct SlowSite {
    label: Label,
    ip: usize,
    action: SlowAction,
}

enum SlowAction {
    Execute { expected_next: usize },
    Resume,
    Exit,
}

impl SlowSite {
    fn resume(label: Label, ip: usize) -> Self {
        Self {
            label,
            ip,
            action: SlowAction::Resume,
        }
    }
}

/// Fused instructions fall through to the next body. Framed execution can
/// resume at an interior opcode, so give it an out-of-line interpreter entry.
/// Frameless code has no dispatch table and only needs the labels bound.
fn bind_fused_interior(
    a: &mut Assembler,
    mode: EmitMode,
    sites: &mut Vec<SlowSite>,
    labels: &[Label],
    interior: std::ops::Range<usize>,
) {
    for ip in interior {
        if mode.is_frameless() {
            a.bind(labels[ip]);
        } else {
            sites.push(SlowSite::resume(labels[ip], ip));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualArg {
    Op(Operand),
    /// A later SEND reuses a temporary still borrowed by this builtin.
    Arithmetic {
        code: Opcode,
        lhs: Operand,
        rhs: Operand,
    },
    /// The original CV or a literal can supply a positional value without
    /// storing the expression result in its otherwise unused temporary.
    Defaulted {
        cv: u32,
        tmp: u32,
        literal: u32,
    },
    /// Borrowed pointer directly into `$this->props[prop_slot]` (from `PathBegin($this)+PathObj+SendVarEx(Path)`).
    ThisProp(usize),
    /// One array element borrowed only for a by-value fast builtin.
    ThisDim {
        slot: usize,
        key: Operand,
    },
}

impl VirtualArg {
    fn uses_this(self) -> bool {
        matches!(self, Self::ThisProp(_) | Self::ThisDim { .. })
    }
}

enum VirtualInterOp {
    SplitFirst(crate::vm::calls_fast::split::SplitFirst),
    StringLength {
        src: u32,
        dst: u32,
    },
    ArrayArgument {
        values: Vec<Operand>,
        dst: u32,
    },
    ScalarCast {
        cv: u32,
        kind: u32,
        preserve_null: bool,
        dst_tmp: u32,
    },
    FetchThis {
        dst_tmp: u32,
    },
    FetchThisProp {
        dst_tmp: u32,
        prop_slot: usize,
    },
    FoldedConst {
        dst_tmp: u32,
        val: Zval,
    },
    IntBinOp {
        code: Opcode,
        op1: Operand,
        op2: Operand,
        dst_tmp: u32,
    },
    BoolNot {
        op1: Operand,
        dst_tmp: u32,
    },
    /// `JmpZ(cond, L1) + QmAssign(dst, true_val) + Jmp(L2) + L1: QmAssign(dst, false_val)`
    TernarySelect {
        cond: Operand,
        true_val: Operand,
        false_val: Operand,
        dst_tmp: u32,
    },
    /// `FetchObjR($this, prop) -> t1; Clone(t1) -> dst_tmp` (e.g., `clone $this->cursor`)
    CloneThisProp {
        prop_slot: usize,
        dst_tmp: u32,
    },
    /// Dynamic string concatenation `op1 . op2 -> dst_tmp` (e.g., `$cache->get('sku.' . $id, ...)`).
    Concat {
        op1: Operand,
        op2: Operand,
        dst_tmp: u32,
    },
    /// 1-level nested `new Class(args...)` for classes with simple property-initializing constructors.
    InitProps {
        plan: InitPropsPlan,
        args: Vec<Operand>,
        dst_tmp: u32,
    },
    /// 1-level nested `FastBuiltin` call producing `dst_tmp` (e.g., `str_replace(..., substr(...))`).
    NestedBuiltin {
        builtin: FastBuiltin,
        args: Vec<VirtualArg>,
        dst_tmp: u32,
    },
    /// A guarded leaf can also supply a positional argument.
    Leaf(InlinedLeafCall, u32),
    /// Array element read `$arr[$k]` (`FetchDimR` / `FetchDimIs`) producing `dst_tmp`.
    FetchDimR {
        container: Operand,
        key: Operand,
        is_is: bool,
        dst_tmp: u32,
    },
    /// Empty or 1-element array literal `[]` / `[$v]` / `[$k => $v]` producing `dst_tmp`.
    InitArray {
        key: Option<Operand>,
        val: Option<Operand>,
        dst_tmp: u32,
    },
    /// Fused `$this->prop[$key] ?? $fallback` without intermediate `Tmp`s or array cloning.
    CoalesceThisPropDim {
        prop_slot: usize,
        key: Operand,
        fallback: Operand,
        dst_tmp: u32,
    },
    CoalesceThisProp {
        cv: u32,
        slot: usize,
        dst_tmp: u32,
    },
    /// General `Coalesce(val, L_merge) + QmAssign(fallback)` producing `dst_tmp`.
    Coalesce {
        val: Operand,
        fallback: Operand,
        dst_tmp: u32,
    },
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
    byte_table: Option<*const [u8; 256]>,
    produced_tmps: Vec<u32>,
    inter_ops: Vec<VirtualInterOp>,
    nested_user_call: Option<Box<VirtualUserCall>>,
}

#[derive(Clone, Copy)]
struct UserCallArm {
    /// Every compiled arm at a site uses the same calling convention.
    short_call: Option<*const super::abi::ShortCall>,
    ce_id: Option<ClassId>,
    entry_slot_ptr: usize,
    callee_num_slots: u32,
    callee_num_params: u32,
    func_ptr: usize,
    oa_ptr: usize,
}

/// A pure 0-arg leaf method/function body that can be inlined directly into
/// both Framed and Frameless JIT callers with zero frame or stack overhead.
#[derive(Clone)]
enum InlinedLeafBody {
    /// `return $this->prop;` (plain declared instance property, no hooks).
    ThisPropRead {
        prop_slot: usize,
        /// A null value takes the method's general path.
        non_null: bool,
        /// Plain value tags accepted without conversion, or None for mixed.
        required_tag_mask: Option<u32>,
        /// A resolved class or interface is an alternative to the plain tags.
        return_class: Option<ClassId>,
    },
    /// `return <const>;` (inline-copyable literal, no side effects).
    ConstReturn([u64; 2]),
}

#[derive(Clone)]
struct InlinedLeafArm {
    ce_id: Option<ClassId>,
    body: InlinedLeafBody,
}

#[derive(Clone)]
struct InlinedLeafCall {
    max_slots: u32,
    do_ip: usize,
    receiver: UserCallReceiver,
    arms: Vec<InlinedLeafArm>,
}

impl InlinedLeafCall {
    /// A cache miss can run the rest of the method. Keep the ordinary
    /// nested call plan so its caller need not replay earlier arguments.
    fn has_fallback_body(&self) -> bool {
        self.arms.iter().any(|arm| {
            matches!(
                arm.body,
                InlinedLeafBody::ThisPropRead { non_null: true, .. }
            )
        })
    }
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
    /// `New` + frameless `__construct(...)` writing the new object into `Tmp(dst_tmp)`.
    NewObject {
        ce_ptr: usize,
        dst_tmp: u32,
    },
}

struct MethodMiss {
    name: crate::zval::ZStr,
    scope: Option<ClassId>,
    cold_cache: Option<(*const crate::opcode::ClassMemberCache, u32)>,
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
    builtin_leaf: Option<BuiltinLeaf>,
    /// Runtime lookup for receiver classes missing from the compiled arms.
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

/// Collect distinct `FeResetR` iterator tmp slots in `oa` (at most `MAX_INLINE_FE_ITERS`).
/// Returns `None` if `oa` uses `FeResetRw` or exceeds `MAX_INLINE_FE_ITERS` distinct iterators.
fn collect_fe_iter_tmps(oa: &OpArray) -> Option<Vec<u32>> {
    let mut tmps = Vec::new();
    for op in &oa.ops {
        if matches!(op.code, Opcode::FeResetRw | Opcode::FeFetchRw) {
            return None;
        }
        if op.code == Opcode::FeResetR {
            let Operand::Tmp(t) = op.result else {
                return None;
            };
            if !tmps.contains(&t) {
                if tmps.len() >= MAX_INLINE_FE_ITERS {
                    return None;
                }
                tmps.push(t);
            }
        }
    }
    Some(tmps)
}

/// Check whether `oa` is eligible for Frameless Direct JIT compilation.
pub(crate) fn is_frameless_eligible(func: &FuncRef, oa: &OpArray) -> bool {
    let abi = ZvalAbi::get();
    if !abi.zobj_fast_layout || !abi.fast_rc_at_zero {
        return false;
    }
    if oa.is_generator
        || oa.ops.len() < 2
        || oa.ops.len() > 2048
        || oa.num_slots > 128
        || !oa.auto_globals.is_empty()
        || oa.try_catch.iter().any(|tc| tc.finally_op != 0)
        || (!oa.statics.is_empty() && !func.is_closure())
        || (func.is_variadic() && func.params.last().is_none_or(|p| p.by_ref))
        || func.flags & (acc::RETURN_REFERENCE | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD)
            != 0
        // A missing optional reference receives a local default. Callers
        // check the supplied prefix before entering the value-only ABI.
        || !func.accepts_positional_values(func.required as usize)
    {
        return false;
    }
    if collect_fe_iter_tmps(oa).is_none() {
        return false;
    }
    // The dedicated FuncNumArgs opcode can use the packed call information.
    // Other forms of frame inspection still require a real frame.
    for op in &oa.ops {
        if op.code == Opcode::FuncGetArgs {
            return false;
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
                return false;
            }
        }
    }
    true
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
    let (code, offsets, pinned_consts, pinned_tables, pinned_names, cold_sites) = emit_method_code(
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
        _pinned_names: pinned_names.into_boxed_slice(),
    })
}

/// Compile an eligible `OpArray` to a frameless direct native method that runs
/// directly on `VmStack` with ZERO `Frame` struct allocation!
pub(crate) fn compile_frameless_method(
    vm: &Vm<'_>,
    func: &FuncRef,
    oa_ref: &OpArrayRef,
    scope: Option<Rc<ClassEntry>>,
    this_obj: Option<&ZObj>,
) -> Option<CompiledFrameless> {
    if !is_frameless_eligible(func, oa_ref) {
        return None;
    }
    let fe_iter_tmps = collect_fe_iter_tmps(oa_ref)?;
    let scope_id = scope.as_ref().map(|s| s.id);
    let expected_this_ce = this_obj.map(|o| o.ce().id);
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
    let (code, _offsets, pinned_consts, pinned_tables, pinned_names, cold_sites) =
        emit_method_code(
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
        _pinned_names: pinned_names.into_boxed_slice(),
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
    oa: &OpArray,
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
    Vec<Box<crate::zval::ZStr>>,
    ColdSites,
)> {
    let abi = ZvalAbi::get();
    let mut cold_sites = Vec::new();
    let jump_targets = collect_jump_targets(oa);
    let mut pinned_tables = PinnedTables::default();
    // Analyze leaves first so both kinds of outer calls can reuse their PICs.
    let inlined_leaf_calls = analyze_inlined_leaf_calls(vm, oa, &jump_targets, &mut cold_sites);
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

    let mut pinned_consts: Vec<Zval> = Vec::new();
    let mut pinned_names: Vec<Box<crate::zval::ZStr>> = Vec::new();
    let mut a = Assembler::new();
    let frame_size = align_frame_size(FRAME_RAW_END);

    let op_labels: Vec<Label> = (0..oa.ops.len()).map(|_| a.label()).collect();
    let mut slow_sites: Vec<SlowSite> = Vec::new();

    #[cfg(target_arch = "aarch64")]
    let (lbl_stub_clone, lbl_stub_drop) = {
        let stubs = method_stubs(vm, mode.is_frameless())?;
        a.truth_stubs = Some(stubs.truth);
        (a.call_label(stubs.retain), a.call_label(stubs.release))
    };
    #[cfg(target_arch = "x86_64")]
    let (lbl_stub_clone, lbl_stub_drop) = (a.label(), a.label());
    #[cfg(target_arch = "aarch64")]
    let mut scalar_ref_store = None;
    let lbl_dispatch_ip = a.label();
    let lbl_exit_interp = a.label();
    let lbl_exit_frame_done = a.label();
    let lbl_exit_return = a.label();
    let lbl_resume_parent = a.label();
    let lbl_exit_return_no_cleanup = a.label();
    let lbl_exit_frame_done_no_cleanup = a.label();

    let has_native_calls = !virtual_user_calls.is_empty()
        || virtual_builtins
            .values()
            .any(|v| v.nested_user_call.is_some());

    let needs_header =
        has_native_calls || inlined_leaf_calls.values().any(|leaf| leaf.max_slots != 0);
    // The stack allocator aligns each segment to its 256 KiB size.
    const SEGMENT_MASK: u64 = !(256 * 1024 - 1);

    // ---- Prologue ----------------------------------------------------------
    a.emit_func_prologue(frame_size);
    match mode {
        EmitMode::Framed => {
            // (vm, fi_and_start_ip, slots, this_obj, timeout, out_ret)
            a.mov(MJ_VM, ARG0);
            // Capture arguments before decoding the packed index. On x86-64
            // the scratch registers used below alias the slots and receiver.
            a.mov(MJ_SLOTS, ARG2);
            a.mov(MJ_THIS, ARG3);
            a.mov(MJ_TIMEOUT, ARG4);
            store_out_ret(&mut a, ARG5);
            // The saved stack position is dead until the first child call.
            // Keep the resume IP there across any prologue helpers.
            let fi = MJ_FI.unwrap_or(MJ_SCR1);
            a.and_mask(fi, ARG1, u32::MAX as u64, MJ_SCR0);
            if MJ_FI.is_none() {
                a.str(fi, SP, OFF_FI_OR_DEPTH);
            }
            let start = MJ_SAVED_SP.unwrap_or(MJ_SCR2);
            a.lsr_imm(start, ARG1, 32);
            if MJ_SAVED_SP.is_none() {
                a.str(start, SP, OFF_SAVED_SP);
            }
            store_lits(&mut a, oa.literals.as_ptr() as u64);
            if needs_header {
                let heap = a.label();
                let ready = a.label();
                a.ldrb(
                    MJ_SCR0,
                    ARG5,
                    std::mem::offset_of!(FramedReturn, stack_backed) as u32,
                );
                a.cbz_w(MJ_SCR0, heap);
                a.and_mask(RET0, MJ_SLOTS, SEGMENT_MASK, RET0);
                a.b(ready);
                a.bind(heap);
                if has_native_calls {
                    a.call_abs(CALL_TMP, jit_ensure_vm_stack_hdr as *const () as usize);
                } else {
                    // Do not initialize a segment just for a speculative getter.
                    a.mov_imm64(RET0, 0);
                }
                a.bind(ready);
                store_stack_header(&mut a, RET0);
            }
            if virtual_user_calls
                .values()
                .any(VirtualUserCall::needs_called_scope)
                || virtual_builtins.values().any(|v| {
                    v.nested_user_call
                        .as_deref()
                        .is_some_and(VirtualUserCall::needs_called_scope)
                })
                || oa.ops.iter().any(|op| {
                    op.code == Opcode::InstanceOf
                        && op.op2.is_unused()
                        && (op.ext & 0xff) == fetch_class::STATIC
                })
            {
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(&mut a, ARG1);
                a.call_abs(CALL_TMP, jit_called_scope as *const () as usize);
                a.str(RET0, SP, OFF_CALLED_SCOPE);
            }
        }
        EmitMode::Frameless {
            meta_ptr,
            num_fe_iters,
            ..
        } => {
            // (vm, slots, this_obj, timeout, call_info, out_ret)
            a.mov(MJ_VM, ARG0);
            a.mov(MJ_SLOTS, ARG1);
            a.mov(MJ_THIS, ARG2);
            a.mov(MJ_TIMEOUT, ARG3);
            store_fi_or_depth(&mut a, ARG4);
            store_out_ret(&mut a, ARG5);
            store_lits(&mut a, oa.literals.as_ptr() as u64);
            if needs_header {
                // A zero-slot child at capacity starts one past the segment.
                // The preceding byte is always inside it, even at sp == 0.
                let inside = if oa.num_slots == 0 {
                    a.sub_imm(MJ_SCR1, MJ_SLOTS, 1);
                    MJ_SCR1
                } else {
                    MJ_SLOTS
                };
                a.and_mask(MJ_SCR0, inside, SEGMENT_MASK, MJ_SCR0);
                store_stack_header(&mut a, MJ_SCR0);
            }
            if has_native_calls {
                // These fields describe this activation, including the closure
                // that entered it. Only prev and call_ip vary between children.
                let zero = a.store_operand(MJ_SCR2, 0);
                let closure = if func.is_closure() {
                    a.ldr(MJ_SCR1, MJ_SCR0, VM_STACK_ACTIVE_CLOSURE_OFFSET);
                    MJ_SCR1
                } else {
                    zero
                };
                // Materialization always exits through the no-cleanup epilogue.
                a.stp(closure, zero, SP, (OFF_FL_LINK + 32) as i32);
                a.mov_imm64(MJ_SCR1, meta_ptr as u64);
                a.add_imm(MJ_SCR2, SP, OFF_PARENT_MAT_PKT as u16);
                a.stp(MJ_SCR1, MJ_SCR2, SP, (OFF_FL_LINK + 8) as i32);
                emit_materialize_packet(&mut a, num_fe_iters);
            }
            // Zero active on-stack `JitFeIter` slots (`arr_ptr = 0, pos = 0, packed_ptr = 0, packed_len = 0`).
            if num_fe_iters > 0 {
                let zero = a.store_operand(MJ_SCR0, 0);
                for k in 0..num_fe_iters {
                    let off = (OFF_FE_ITERS + (k as u32) * FE_ITER_STRIDE) as i32;
                    a.stp(zero, zero, SP, off);
                    a.stp(zero, zero, SP, off + 16);
                }
            }
        }
    }

    // Inlined getters guard and load their own receiver's storage. Only
    // direct property operations and paths need the caller's table.
    if (scope_id.is_some() || expected_this_ce.is_some())
        && oa.ops.iter().any(|op| {
            op.op1.is_unused()
                && matches!(
                    op.code,
                    Opcode::FetchObjR
                        | Opcode::FetchObjIs
                        | Opcode::AssignObj
                        | Opcode::AssignObjOp
                        | Opcode::PreIncObj
                        | Opcode::PostIncObj
                        | Opcode::PreDecObj
                        | Opcode::PostDecObj
                        | Opcode::IssetIsEmptyPropObj
                        | Opcode::PathBegin
                )
        })
    {
        let lbl_no_this_props = a.label();
        let lbl_this_props_done = a.label();
        a.mov_imm64(MJ_THIS_PROPS, 0);
        a.cbz(MJ_THIS, lbl_no_this_props);
        a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
        if let Some(sid) = scope_id {
            let scope_has_internal =
                crate::class::query_class_by_id(sid, |ce| ce.has_internal_property_handlers)
                    .unwrap_or(true);
            if !scope_has_internal {
                // A setter-only backing slot permits direct reads but not
                // writes. An override that adds a getter invalidates those
                // reads just as it would for a plain parent property.
                let safe_subclass_ce = expected_this_ce.filter(|&eid| {
                    eid != sid
                        && crate::class::query_class_by_id(sid, |parent_ce| {
                            crate::class::query_class_by_id(eid, |child_ce| {
                                !child_ce.has_internal_property_handlers
                                    && parent_ce.slots.iter().all(|p| {
                                        p.hooks[0].is_some()
                                            || p.is_virtual()
                                            || child_ce.slots.get(p.slot as usize).is_some_and(
                                                |cp| {
                                                    cp.name == p.name
                                                        && cp.hooks[0].is_none()
                                                        && (p.hooks[1].is_some()
                                                            || cp.hooks[1].is_none())
                                                        && !cp.is_virtual()
                                                },
                                            )
                                    })
                            })
                            .unwrap_or(false)
                        })
                        .unwrap_or(false)
                });
                let lbl_ce_ok = a.label();
                a.ldr_w(MJ_SCR2, MJ_SCR0, abi.ce_rc_id_off);
                a.cmp_class(MJ_SCR2, sid, MJ_SCR1);
                a.b_cond(Cond::Eq, lbl_ce_ok);
                if let Some(sub_id) = safe_subclass_ce {
                    a.cmp_class(MJ_SCR2, sub_id, MJ_SCR1);
                    a.b_cond(Cond::Eq, lbl_ce_ok);
                }
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_flags_off);
                a.mov_imm64(MJ_SCR1, cflags::NONPLAIN_PROPS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_no_this_props);
                a.bind(lbl_ce_ok);
            } else {
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_flags_off);
                a.mov_imm64(MJ_SCR1, cflags::NONPLAIN_PROPS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_no_this_props);
            }
        } else if let Some(ce_id) = expected_this_ce {
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            a.cmp_class(MJ_SCR0, ce_id, MJ_SCR1);
            a.b_cond(Cond::Ne, lbl_no_this_props);
        }
        a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
        a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
        a.tst_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, lbl_no_this_props);
        a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_props_borrow_off);
        a.cbnz(MJ_SCR0, lbl_no_this_props);
        a.ldrb(MJ_SCR0, MJ_THIS, abi.zobj_props_tag_off);
        let lbl_heap_props = a.label();
        a.cmp_w_imm(MJ_SCR0, 5);
        a.b_cond(Cond::Eq, lbl_heap_props);
        a.cbz_w(MJ_SCR0, lbl_no_this_props);
        a.add_imm(MJ_THIS_PROPS, MJ_THIS, abi.zobj_props_inline_off as u16);
        a.b(lbl_this_props_done);
        a.bind(lbl_heap_props);
        a.ldr(MJ_THIS_PROPS, MJ_THIS, abi.zobj_props_ptr_off);
        a.bind(lbl_this_props_done);
        a.bind(lbl_no_this_props);
    } else {
        a.mov_imm64(MJ_THIS_PROPS, 0);
    }

    // A fully supplied positional prefix frequently resumes after RECV.
    // Match the actual IP before bypassing the indirect dispatch table.
    // Holes, missing defaults and other resume points keep their own IP.
    if !mode.is_frameless() {
        if let Some(start) = MJ_SAVED_SP {
            a.mov(RET0, start);
        } else {
            a.ldr(RET0, SP, OFF_SAVED_SP);
        }
        let prepared = func.positional_entry(u32::MAX) as usize;
        if (1..4096).contains(&prepared) && prepared < op_labels.len() {
            a.cmp_imm(RET0, prepared as u16);
            a.b_cond(Cond::Eq, op_labels[prepared]);
        }
        a.cbnz(RET0, lbl_dispatch_ip);
    }

    // ---- Main Bytecode Lowering Loop ---------------------------------------
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut ip = 0usize;
    let mut list_end = 0;
    let mut deferred_assert = None;
    let mut deferred_test = None;
    let mut checked_leaf = None;
    // A frameless caller provides only a Zval, with no trailing metadata.
    let return_tail = |ip: usize| (!mode.is_frameless() && ops[ip].jmp != 0).then_some(ops[ip].jmp);

    while ip < ops.len() {
        a.bind(op_labels[ip]);
        #[cfg(feature = "jit-profile")]
        a.region("body", Some(ip));

        // A temporary containing an aggregate could release the last
        // owner during the test. Resume with the outer target in place
        // so any destructor observes the committed child exactly once.
        if let Some((at, slot)) = deferred_test
            && ip == at
        {
            let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
            a.branch_tag(
                MJ_SCR0,
                abi.slot_scalar_tag_mask | 0xffff,
                MJ_SCR1,
                OutsideMask(slow),
            );
        }

        // Leave the ordinary lowering and every resume label intact on a miss.
        if matches!(
            ops[ip].code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) && let Some(plan) = crate::vm::calls_fast::split::SplitFirst::resolve(vm, oa, ip)
            && let Some(&hit) = op_labels.get(plan.next)
        {
            let miss = a.label();
            emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, plan.array, miss);
            emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, plan.result, miss);
            emit_split_first(&mut a, &plan, miss);
            if plan.array != plan.result {
                emit_store_undef(&mut a, abi, MJ_SLOTS, plan.array);
            }
            a.b(hit);
            a.bind(miss);
        }

        if ops[ip].code == Opcode::New
            && let Some((plan, dst, next)) =
                property_list_initializer(oa, scope_id, ip, &jump_targets)
        {
            // No argument can call PHP. Guard the whole expression before
            // NEW, retaining the original instructions for every side exit.
            let miss = a.label();
            a.cbz(MJ_THIS, miss);
            emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, miss);
            for op in &ops[ip + 1..next - 2] {
                if let Operand::Tmp(t) = op.result
                    && op.code != Opcode::AddArrayElement
                {
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                    a.b_cond(Cond::Ne, miss);
                }
            }
            a.mov(ARG0, MJ_VM);
            a.mov(ARG1, MJ_THIS);
            a.mov_imm64(ARG2, pinned_tables.pin(plan) as u64);
            a.slot_addr(ARG3, MJ_SLOTS, dst);
            a.call_abs(CALL_TMP, jit_new_property_list as *const () as usize);
            a.cbz(RET0, miss);
            let exit = make_dtor_exit(&mut a, &mut slow_sites, next);
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, exit);
            a.b(op_labels[next]);
            a.bind(miss);
        }

        // Keep the ordinary call and assignment lowerings as guard exits.
        // A setter only commits after checking both parameter and storage.
        if let Some(store) = Setter::analyze(oa, ip, scope_id, &jump_targets, mode.is_frameless())
            && let Some(&done) = op_labels.get(store.next)
        {
            let miss = a.label();
            if let Some(dst) = store.result {
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, miss);
            }
            if let Some(cv) = store.receiver {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                a.b_cond(Cond::Ne, miss);
                a.ldr_slot_payload(ARG1, MJ_SLOTS, cv, MJ_SCR3);
                a.add_imm(ARG1, ARG1, abi.zobj_rc_delta as u16);
            } else {
                a.cbz(MJ_THIS, miss);
                a.mov(ARG1, MJ_THIS);
            }
            a.mov(ARG0, MJ_VM);
            emit_operand_ptr(&mut a, store.value, ARG2);
            a.mov_imm64(ARG3, pinned_tables.pin(store.plan) as u64);
            a.call_abs(CALL_TMP, super::setter::jit_store as *const () as usize);
            a.cbz(RET0, miss);
            // The property now owns a copy, so releasing the argument cannot
            // run a destructor. The receiver remains live in its original CV.
            if let Operand::Tmp(tmp) = store.value {
                emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, tmp, lbl_stub_drop);
                emit_store_undef(&mut a, abi, MJ_SLOTS, tmp);
            }
            if let Some(dst) = store.result {
                if !store.fluent {
                    a.slot_addr(MJ_SCR3, MJ_SLOTS, dst);
                    a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
                } else if let Some(cv) = store.receiver {
                    emit_clone_slot(&mut a, abi, MJ_SLOTS, cv, lbl_stub_clone);
                    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    emit_fetch_this_to_slot(&mut a, abi, dst);
                }
            }
            a.b(done);
            a.bind(miss);
        }

        // 1. Virtualized builtin call span (`Init*Fcall* ... DoFcall`)!
        if let Some(vcall) = virtual_builtins.get(&ip) {
            if mode.is_frameless()
                && matches!(vcall.dispatch, BuiltinDispatch::Fast(FastBuiltin::Explode))
            {
                emit_split_loop(&mut a, oa, vcall, fe_iter_tmps, &op_labels);
            }
            emit_virtual_builtin_call(
                &mut a,
                abi,
                vm,
                ops,
                literals,
                vcall,
                &op_labels,
                mode,
                &mut slow_sites,
                &mut pinned_consts,
                &mut pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
                lbl_exit_interp,
                lbl_exit_frame_done,
                lbl_resume_parent,
            );
            let next_ip = vcall.do_ip + 1;
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
            ip = next_ip;
            continue;
        }

        if let Some(pending) = pending_outer.as_deref_mut()
            && matches!(
                ops[ip].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            && !virtual_user_calls.contains_key(&ip)
            && let Some((site, dispatch)) =
                deferred_argument(vm, oa, ip, &virtual_user_calls, &jump_targets)
            && !pending.iter().any(|other| {
                other.resume.start() <= site.resume.end()
                    && site.resume.start() <= other.resume.end()
            })
        {
            let send = *site.resume.end();
            if let Some(inner) = virtual_user_calls.get(&(ip + 1))
                && inner.do_ip + 1 < send
                && let Operand::Tmp(slot) = ops[inner.do_ip].result
            {
                deferred_test = Some((inner.do_ip + 1, slot));
            }
            match dispatch {
                DeferredDispatch::Assertion => deferred_assert = Some(send),
                DeferredDispatch::Fast(builtin) => {
                    virtual_builtins.insert(
                        send,
                        VirtualBuiltinCall {
                            init_ip: send,
                            do_ip: send + 1,
                            dispatch: BuiltinDispatch::Fast(builtin),
                            args: vec![VirtualArg::Op(ops[send].op1)],
                            preg_matches_cv: None,
                            byte_table: None,
                            produced_tmps: vec![],
                            inter_ops: vec![],
                            nested_user_call: None,
                        },
                    );
                }
            }
            pending.push(site);
            ip += 1;
            continue;
        }

        // 1a. Fast `\end($this->prop)` & `\array_pop($this->prop)`!
        if ip + 4 < ops.len()
            && matches!(
                ops[ip].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            && ops[ip + 1].code == Opcode::PathBegin
            && ops[ip + 1].ext == path_base::THIS
            && ops[ip + 1].op1.is_unused()
            && ops[ip + 2].code == Opcode::PathObj
            && ops[ip + 3].code == Opcode::SendVarEx
            && ops[ip + 3].op1 == Operand::Path
            && ops[ip + 3].op2.is_unused()
            && ops[ip + 4].code == Opcode::DoFcall
            && matches!(ops[ip + 4].result, Operand::Tmp(_) | Operand::Unused)
            && !jump_targets[ip + 1]
            && !jump_targets[ip + 2]
            && !jump_targets[ip + 3]
            && !jump_targets[ip + 4]
            && let Some(func) = oa.cached_function(ip).or_else(|| {
                if ops[ip].code == Opcode::InitFcallByName
                    && let Operand::Const(ci) = ops[ip].op2
                    && let Some(Zval::Str(name)) = literals.get(ci as usize)
                {
                    let b = name.as_bytes();
                    let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                    vm.functions
                        .get(trimmed.to_ascii_lowercase().as_slice())
                        .cloned()
                } else {
                    None
                }
            })
            && let Some(is_array_pop) = if func.name.as_bytes().eq_ignore_ascii_case(b"end") {
                Some(false)
            } else if func.name.as_bytes().eq_ignore_ascii_case(b"array_pop") {
                Some(true)
            } else {
                None
            }
            && vm.bundled_function_semantics(&func)
            && let Some((prop_slot, rhs_tag_mask, _)) = resolve_this_prop_write(
                vm,
                oa,
                abi,
                scope_id,
                expected_this_ce,
                ops[ip + 2].jmp,
                ops[ip + 2].op2,
                literals,
                false,
            )
            && (rhs_tag_mask & (1u32 << abi.tag_arr)) != 0
        {
            let do_op = &ops[ip + 4];
            let result_unused =
                do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
            let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 5);
            let helper = if is_array_pop {
                jit_array_pop_this_prop as *const () as usize
            } else {
                jit_end_this_prop as *const () as usize
            };
            a.cbz(MJ_THIS_PROPS, slow);
            emit_guard_obj_slot_writable(&mut a, abi, MJ_THIS, prop_slot, slow);
            if !result_unused && let Operand::Tmp(dst) = do_op.result {
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                a.slot_addr(ARG0, MJ_THIS_PROPS, prop_slot as u32);
                a.slot_addr(ARG1, MJ_SLOTS, dst);
                a.call_abs(CALL_TMP, helper);
                a.cbz(RET0, slow);
                let exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 5);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, exit);
            } else {
                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                a.slot_addr(ARG0, MJ_THIS_PROPS, prop_slot as u32);
                a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, helper);
                a.cbz(RET0, slow);
                a.str(RET0, SP, OFF_ARGV);
                a.load_scratch(ARG0, ARG1);
                let lbl_done = a.label();
                let exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 5);
                a.uxtb(MJ_SCR0, ARG0);
                a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
                a.bl(lbl_stub_drop);
                // A discarded pop can release the last owner. Handle a
                // queued destructor before executing the next instruction.
                a.cbnz(RET0, exit);
                a.bind(lbl_done);
                a.ldr(MJ_SCR0, SP, OFF_ARGV);
                a.cmp_imm(MJ_SCR0, 2);
                a.b_cond(Cond::Eq, exit);
            }
            let next_ip = ip + 5;
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
            ip = next_ip;
            continue;
        }

        // 1b. Fast `\assert($cond [, Const(desc)])` when `$cond === true` (returns `true` with
        // zero side effects regardless of `zend.assertions`!). `compile_assert` always appends
        // a synthetic `SendVal(Const(description))` for 1-arg calls.
        let send = if deferred_assert == Some(ip) {
            ip
        } else {
            ip + 1
        };
        if send + 2 < ops.len()
            && assertion_sends(ops, send, &jump_targets)
            && (send == ip
                || (matches!(
                    ops[ip].code,
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                ) && assertion_target(vm, oa, ip).is_some()))
        {
            let do_op = &ops[send + 2];
            let result_unused =
                do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
            let slow = make_slow(&mut a, &mut slow_sites, ip, send + 3);
            let cond_slot = match ops[send].op1 {
                Operand::Cv(s) | Operand::Tmp(s) => s,
                _ => unreachable!(),
            };
            if !result_unused
                && let Operand::Tmp(dst) = do_op.result
                && ops[send].op1 != do_op.result
            {
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
            }
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cond_slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_bool as u16);
            a.b_cond(Cond::Ne, slow);
            a.slot_addr(MJ_SCR1, MJ_SLOTS, cond_slot);
            a.ldrb(MJ_SCR2, MJ_SCR1, abi.bool_byte_offset);
            a.cbz_w(MJ_SCR2, slow);
            if matches!(ops[send].op1, Operand::Tmp(_)) {
                emit_store_undef(&mut a, abi, MJ_SLOTS, cond_slot);
            }
            if !result_unused && let Operand::Tmp(dst) = do_op.result {
                emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
            }
            let next_ip = send + 3;
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
            ip = next_ip;
            continue;
        }

        // 1b-2. Fast `\assert($x instanceof Foo)` (`InitFcall("assert") + InstanceOf + SendVal + SendVal(Const) + DoFcall`)!
        if ip + 4 < ops.len()
            && matches!(
                ops[ip].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            && ops[ip + 1].code == Opcode::InstanceOf
            && matches!(ops[ip + 1].op1, Operand::Cv(_))
            && let Operand::Tmp(iof_tmp) = ops[ip + 1].result
            && matches!(
                ops[ip + 2].code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            )
            && ops[ip + 2].op1 == Operand::Tmp(iof_tmp)
            && ops[ip + 2].op2.is_unused()
            && ops[ip + 3].code == Opcode::SendVal
            && matches!(ops[ip + 3].op1, Operand::Const(_))
            && ops[ip + 3].op2.is_unused()
            && ops[ip + 4].code == Opcode::DoFcall
            && matches!(ops[ip + 4].result, Operand::Tmp(_) | Operand::Unused)
            && !jump_targets[ip + 1]
            && !jump_targets[ip + 2]
            && !jump_targets[ip + 3]
            && !jump_targets[ip + 4]
            && assertion_target(vm, oa, ip).is_some()
            && let Some(target_ce) = oa.cached_class(ip + 1).map(|ce| ce.id).or_else(|| {
                if let Operand::Const(ci) = ops[ip + 1].op2
                    && let Some(Zval::Str(cname)) = literals.get(ci as usize)
                {
                    let b = cname.as_bytes();
                    let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                    vm.classes
                        .get(trimmed.to_ascii_lowercase().as_slice())
                        .map(|c| c.id)
                } else {
                    None
                }
            })
        {
            let do_op = &ops[ip + 4];
            let result_unused =
                do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
            let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 5);
            let Operand::Cv(src) = ops[ip + 1].op1 else {
                unreachable!()
            };
            if !result_unused && let Operand::Tmp(dst) = do_op.result {
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
            }
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, slow);
            a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
            a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
            a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
            a.mov_imm64(MJ_SCR3, target_ce as u64);
            let lbl_ok = a.label();
            a.cmp_w(MJ_SCR2, MJ_SCR3);
            a.b_cond(Cond::Eq, lbl_ok);
            emit_subtype_check(&mut a, abi, MJ_SCR1, MJ_SCR2, target_ce, &mut pinned_tables);
            a.cbz(RET0, slow);
            a.bind(lbl_ok);
            if !result_unused && let Operand::Tmp(dst) = do_op.result {
                emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
            }
            let next_ip = ip + 5;
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
            ip = next_ip;
            continue;
        }

        // 1c. Inlined pure 0-arg leaf getters & constant returns (Framed + Frameless)!
        if let Some(leaf) = inlined_leaf_calls.get(&ip) {
            let call = &ops[leaf.do_ip];
            let dst = match call.result {
                Operand::Tmp(dst) if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 => {
                    Some(dst)
                }
                _ => None,
            };
            // Keep the direct call available when the receiver changes
            // class or a guarded getter takes its initialization path.
            let next_ip = leaf.do_ip + 1;
            let fallback = virtual_user_calls.contains_key(&ip).then(|| a.label());
            let slow = fallback.unwrap_or_else(|| make_slow(&mut a, &mut slow_sites, ip, next_ip));
            // Only the matching FETCH edge may bypass the context call.
            // Leave any other edge unbound so assembly fails closed.
            let checked = checked_leaf
                .take()
                .and_then(|(at, label)| (at == ip).then_some(label));
            emit_leaf_guard(&mut a, vm, leaf.max_slots, slow, checked);
            if let Some(dst) = dst {
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
            }
            emit_inlined_leaf_call::<false>(
                &mut a,
                abi,
                leaf,
                dst,
                slow,
                lbl_stub_clone,
                &mut pinned_tables,
            );
            if let Some(miss) = fallback {
                a.b(op_labels[next_ip]);
                a.bind(miss);
            } else {
                bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
                ip = next_ip;
                continue;
            }
        }

        // 2. Direct Frameless JIT-to-JIT User Call (`InitMethodCall` / `InitStaticMethodCall` / `Init[Ns]FcallByName` ... `DoFcall`)!
        if let Some(ucall) = virtual_user_calls.get(&ip) {
            emit_virtual_user_call(
                &mut a,
                abi,
                vm,
                ops,
                literals,
                ucall,
                &op_labels,
                mode,
                &mut slow_sites,
                &mut pinned_consts,
                &mut pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
                lbl_exit_interp,
                lbl_exit_frame_done,
                lbl_resume_parent,
                None,
            );
            let next_ip = ucall.do_ip + 1;
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
            ip = next_ip;
            continue;
        }

        let op = &ops[ip];

        if !mode.is_frameless()
            && let Some(site) = closure_send(vm, oa, ip, &jump_targets)
        {
            let next = site
                .invoke
                .as_ref()
                .map_or(site.declaration + 2 + site.captures.len(), |(ip, _)| ip + 1);
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(&mut a, ARG1);
            a.mov_imm64(ARG2, pinned_tables.pin(site) as u64);
            a.call_abs(CALL_TMP, super::abi::jit_send_closure as *const () as usize);
            emit_framed_result(
                &mut a,
                next,
                &op_labels,
                lbl_dispatch_ip,
                lbl_exit_interp,
                lbl_exit_frame_done,
            );
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next);
            ip = next;
            continue;
        }

        if !mode.is_frameless()
            && let Some((start, next)) = positional_run(ops, ip, &jump_targets)
        {
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(&mut a, ARG1);
            a.mov_imm64(ARG2, ip as u64);
            a.mov_imm64(ARG3, next as u64);
            let call = &ops[next - 1];
            a.mov_imm64(
                ARG4,
                if call.code == Opcode::DoFcall {
                    std::ptr::from_ref(call) as u64
                } else {
                    0
                },
            );
            let helper = if start == ip {
                super::abi::jit_positional_run::<false> as *const ()
            } else {
                super::abi::jit_positional_run::<true> as *const ()
            };
            a.call_abs(CALL_TMP, helper as usize);
            emit_framed_result(
                &mut a,
                next,
                &op_labels,
                lbl_dispatch_ip,
                lbl_exit_interp,
                lbl_exit_frame_done,
            );
            bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next);
            ip = next;
            continue;
        }

        match op.code {
            Opcode::Nop | Opcode::OpData => {
                ip += 1;
            }

            Opcode::Free => {
                if let Operand::Tmp(t) = op.op1 {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    emit_check_and_drop_slot_safe(&mut a, abi, MJ_SLOTS, t, slow, lbl_stub_drop);
                    emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::UnsetCv => {
                if let Operand::Cv(cv) = op.op1 {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                    let lbl_done = a.label();
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                    a.b_cond(Cond::Eq, lbl_done);
                    a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
                    a.ldp_slot(ARG0, ARG1, MJ_SLOTS, cv, MJ_SCR3);
                    emit_store_undef(&mut a, abi, MJ_SLOTS, cv);
                    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
                    a.bl(lbl_stub_drop);
                    a.cbnz(RET0, dtor_exit);
                    a.bind(lbl_done);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::DeclareLambdaFunction => {
                if !mode.is_frameless()
                    && let Operand::Tmp(dst) = op.result
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(&mut a, ARG1);
                    a.mov_imm64(ARG2, op.ext as u64);
                    a.slot_addr(ARG3, MJ_SLOTS, dst);
                    a.call_abs(CALL_TMP, jit_declare_lambda_framed as *const () as usize);
                    a.cbz(RET0, slow);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::BindLexical => {
                if let (Operand::Tmp(cl_tmp), Operand::Cv(cv)) = (op.op1, op.op2) {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    a.slot_addr(ARG0, MJ_SLOTS, cl_tmp);
                    a.slot_addr(ARG1, MJ_SLOTS, cv);
                    a.mov_imm64(ARG2, op.ext as u64);
                    a.call_abs(CALL_TMP, jit_bind_lexical as *const () as usize);
                    a.cbz(RET0, slow);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            // Keep consecutive sends and DO_FCALL together in the call-tail
            // bridge. The first send still needs to reserve argument storage.
            Opcode::SendVal
                if !mode.is_frameless()
                    && op.op2.is_unused()
                    && op.ext & crate::compile::expr::SEND_ARGS > 1
                    && matches!(op.op1, Operand::Tmp(_))
                    && ops.get(ip + 1).is_some_and(|next| {
                        !matches!(
                            next.code,
                            Opcode::SendVal
                                | Opcode::SendVar
                                | Opcode::SendVarEx
                                | Opcode::PathBegin
                                | Opcode::DoFcall
                        )
                    }) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(&mut a, ARG1);
                a.mov_imm64(ARG2, ip as u64);
                a.call_abs(
                    CALL_TMP,
                    super::abi::jit_reserved_send as *const () as usize,
                );
                a.cbz(RET0, slow);
                ip += 1;
            }

            Opcode::RecvVariadic
                if let EmitMode::Frameless { meta_ptr, .. } = mode
                    && op.result == Operand::Cv(func.num_params() as u32) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                a.mov_imm64(ARG0, meta_ptr as u64);
                a.mov(ARG1, MJ_SLOTS);
                load_fi_or_depth(&mut a, ARG2);
                a.call_abs(
                    CALL_TMP,
                    super::abi::jit_receive_variadic as *const () as usize,
                );
                a.cbz(RET0, slow);
                let exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, exit);
                ip += 1;
            }

            Opcode::Recv | Opcode::RecvInit => {
                if let Operand::Cv(cv) = op.result
                    && let Some(param) = func.params.get(cv as usize)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    let done = a.label();
                    if op.code == Opcode::RecvInit
                        && op.jmp != 0
                        && scope_id
                            .is_some_and(|id| oa.class_constant_cache.get(op.jmp, id).is_none())
                    {
                        cold_sites.push(ip as u32);
                    }
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                    // Only a missing argument needs its default. A supplied
                    // argument can skip even a deferred default expression.
                    if op.code == Opcode::RecvInit
                        && let Operand::Const(ci) = op.op2
                        && let Some(lit) = literals.get(ci as usize)
                        && (is_inline_literal_copyable(lit) || matches!(lit, Zval::Arr(_)))
                    {
                        let present = a.label();
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Ne, present);
                        if is_inline_literal_copyable(lit) {
                            emit_load_const_cloned(&mut a, abi, lit, RET0, RET1, lbl_stub_clone);
                        } else {
                            load_lits(&mut a, MJ_SCR3);
                            a.ldp_slot(RET0, RET1, MJ_SCR3, ci, MJ_SCR4);
                            a.bl(lbl_stub_clone);
                        }
                        a.stp_slot(RET0, RET1, MJ_SLOTS, cv, MJ_SCR3);
                        a.b(done);
                        a.bind(present);
                    } else if op.code == Opcode::RecvInit
                        && op.jmp != 0
                        && let Some(value) =
                            cached_lexical_default(oa, scope_id, op, param.ty.as_ref())
                    {
                        let present = a.label();
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Ne, present);
                        emit_load_const_cloned(&mut a, abi, &value, RET0, RET1, lbl_stub_clone);
                        a.stp_slot(RET0, RET1, MJ_SLOTS, cv, MJ_SCR3);
                        if matches!(value, Zval::Str(_)) {
                            pinned_consts.push(value);
                        }
                        a.b(done);
                        a.bind(present);
                    } else if param.ty.is_none() {
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, slow);
                    }
                    if let Some(ty) = param.ty.as_ref() {
                        // Both typed guards reject Undef, so a missing required
                        // argument or deferred default resumes at this receive.
                        if param.by_ref {
                            a.slot_addr(ARG0, MJ_SLOTS, cv);
                            a.mov_imm64(ARG1, ty.mask as u64);
                            a.call_abs(CALL_TMP, jit_reference_matches as *const () as usize);
                            a.cbz(RET0, slow);
                        } else {
                            let cached_ce = oa
                                .param_ce_cache
                                .get(cv as usize)
                                .map_or(0, std::cell::Cell::get);
                            let decl_ce = resolve_single_type_class_id(vm, scope_id, ty);
                            emit_guard_loaded_type(
                                &mut a,
                                abi,
                                cv,
                                ty,
                                (cached_ce, decl_ce),
                                slow,
                                &mut pinned_tables,
                            );
                        }
                    }
                    a.bind(done);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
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
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Jmp => {
                let target = op.jmp as usize;
                if target < ops.len() {
                    if target <= ip {
                        let slow_target = make_slow(&mut a, &mut slow_sites, target, target + 1);
                        a.subs_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
                        if mode.is_frameless() {
                            a.b_cond(Cond::Eq, slow_target);
                            a.b(op_labels[target]);
                        } else {
                            let lbl_timeout = a.label();
                            a.b_cond(Cond::Eq, lbl_timeout);
                            a.b(op_labels[target]);
                            a.bind(lbl_timeout);
                            a.mov_imm64(RET0, target as u64);
                            a.b(lbl_exit_interp);
                        }
                    } else {
                        a.b(op_labels[target]);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::JmpZ | Opcode::JmpNz => {
                let target = op.jmp as usize;
                if target < ops.len() && is_readable_op(op.op1) {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    let lbl_taken = a.label();
                    let lbl_not_taken = a.label();
                    let jump_if_true = op.code == Opcode::JmpNz;
                    emit_truth_branch(
                        &mut a,
                        abi,
                        literals,
                        op.op1,
                        if jump_if_true {
                            lbl_taken
                        } else {
                            lbl_not_taken
                        },
                        if jump_if_true {
                            lbl_not_taken
                        } else {
                            lbl_taken
                        },
                        slow,
                        lbl_stub_drop,
                    );
                    a.bind(lbl_taken);
                    if target <= ip {
                        a.subs_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
                        if mode.is_frameless() {
                            let slow_target =
                                make_slow(&mut a, &mut slow_sites, target, target + 1);
                            a.b_cond(Cond::Eq, slow_target);
                            a.b(op_labels[target]);
                        } else {
                            let lbl_timeout = a.label();
                            a.b_cond(Cond::Eq, lbl_timeout);
                            a.b(op_labels[target]);
                            a.bind(lbl_timeout);
                            a.mov_imm64(RET0, target as u64);
                            a.b(lbl_exit_interp);
                        }
                    } else {
                        a.b(op_labels[target]);
                    }
                    a.bind(lbl_not_taken);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::JmpZEx | Opcode::JmpNzEx => {
                let target = op.jmp as usize;
                if target < ops.len()
                    && target > ip
                    && let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let lbl_true = a.label();
                    let lbl_false = a.label();
                    emit_truth_branch(
                        &mut a,
                        abi,
                        literals,
                        op.op1,
                        lbl_true,
                        lbl_false,
                        slow,
                        lbl_stub_drop,
                    );
                    let jump_if_true = op.code == Opcode::JmpNzEx;
                    let lbl_fall = a.label();
                    a.bind(lbl_true);
                    emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
                    if jump_if_true {
                        a.b(op_labels[target]);
                    } else {
                        a.b(lbl_fall);
                    }
                    a.bind(lbl_false);
                    emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, false);
                    if !jump_if_true {
                        a.b(op_labels[target]);
                    }
                    a.bind(lbl_fall);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Bool | Opcode::BoolNot => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let lbl_true = a.label();
                    let lbl_false = a.label();
                    let lbl_done = a.label();
                    emit_truth_branch(
                        &mut a,
                        abi,
                        literals,
                        op.op1,
                        lbl_true,
                        lbl_false,
                        slow,
                        lbl_stub_drop,
                    );
                    let invert = op.code == Opcode::BoolNot;
                    a.bind(lbl_true);
                    emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, !invert);
                    a.b(lbl_done);
                    a.bind(lbl_false);
                    emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, invert);
                    a.bind(lbl_done);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Assign => {
                if matches!(op.result, Operand::Unused | Operand::Tmp(_))
                    && let Operand::Cv(dst) = op.op1
                    && is_readable_op(op.op2)
                    && (op.result.is_unused() || op.op2 != op.op1)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                    if let Operand::Tmp(res) = op.result
                        && op.op2 != Operand::Tmp(res)
                    {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, res, slow);
                    }
                    // Keep the checked pair live until both guards succeed.
                    // A reference destination still needs the original source.
                    if let Operand::Cv(src) | Operand::Tmp(src) = op.op2 {
                        a.ldp_slot(RET0, RET1, MJ_SLOTS, src, MJ_SCR3);
                        a.uxtb(MJ_SCR3, RET0);
                        a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(slow));
                    } else {
                        emit_guard_plain_value(&mut a, abi, literals, op.op2, slow);
                    }
                    if op.op2 != op.op1 {
                        let lbl_not_safe = if op.result.is_unused() {
                            a.label()
                        } else {
                            slow
                        };
                        let lbl_assign_done = a.label();
                        a.ldrb_slot(MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
                        a.cmp_w_imm(MJ_SCR2, abi.tag_ref as u16);
                        a.b_cond(Cond::Eq, lbl_not_safe);
                        match op.op2 {
                            Operand::Cv(_) => emit_retain_plain(&mut a, abi, plain_tag_mask(abi)),
                            Operand::Tmp(src) => emit_store_undef(&mut a, abi, MJ_SLOTS, src),
                            _ => emit_read_owned_value(
                                &mut a,
                                abi,
                                literals,
                                op.op2,
                                RET0,
                                RET1,
                                lbl_stub_clone,
                            ),
                        }
                        if let Operand::Tmp(res) = op.result {
                            a.stp_slot(RET0, RET1, MJ_SLOTS, res, MJ_SCR3);
                            // Literal guards permit values beyond the plain
                            // mask. Keep their general clone path.
                            if matches!(op.op2, Operand::Const(_)) {
                                let skip = a.label();
                                a.uxtb(MJ_SCR3, RET0);
                                a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR1, InMask(skip));
                                a.bl(lbl_stub_clone);
                                a.bind(skip);
                            } else {
                                emit_retain_plain(&mut a, abi, plain_tag_mask(abi));
                            }
                        }
                        emit_overwrite_slot_and_drop(
                            &mut a,
                            abi,
                            MJ_SLOTS,
                            dst,
                            lbl_stub_drop,
                            dtor_exit,
                        );
                        if op.result.is_unused() {
                            a.b(lbl_assign_done);

                            // Only the destination reference guard branches here.
                            a.bind(lbl_not_safe);
                            a.mov(ARG0, MJ_VM);
                            a.slot_addr(ARG1, MJ_SLOTS, dst);
                            emit_operand_ptr(&mut a, op.op2, ARG2);
                            a.mov_imm64(ARG3, u64::from(matches!(op.op2, Operand::Tmp(_))));
                            a.mov_imm64(ARG4, u64::from(mode.is_frameless()));
                            #[cfg(target_arch = "aarch64")]
                            {
                                let store = *scalar_ref_store.get_or_insert_with(|| a.label());
                                a.bl(store);
                            }
                            #[cfg(target_arch = "x86_64")]
                            a.call_abs(CALL_TMP, jit_assign_ref_slot as *const () as usize);
                            a.cbz(RET0, slow);
                            a.cmp_imm(RET0, 2);
                            a.b_cond(Cond::Eq, dtor_exit);
                            a.bind(lbl_assign_done);
                        }
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Cast => {
                if let Operand::Tmp(dst) | Operand::Cv(dst) = op.result
                    && is_readable_op(op.op1)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    let src_is_tmp = matches!(op.op1, Operand::Tmp(_));
                    let same_tmp = matches!(op.op1, Operand::Tmp(t) if t == dst);
                    if !same_tmp {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    let done = a.label();
                    emit_identity_cast(&mut a, op.op1, op.ext, dst, None, done, lbl_stub_clone);
                    emit_operand_ptr(&mut a, op.op1, ARG0);
                    a.mov_imm64(ARG1, op.ext as u64);
                    a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_cast_plain::<false> as *const () as usize);
                    a.cbz(RET0, slow);
                    if src_is_tmp && let Operand::Tmp(t) = op.op1 {
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        if !same_tmp {
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                    }
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    a.bind(done);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FetchClassName
                if let (Operand::Cv(src), Operand::Tmp(dst)) = (op.op1, op.result)
                    && src != dst =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                a.slot_addr(ARG0, MJ_SLOTS, src);
                a.slot_addr(ARG1, MJ_SLOTS, dst);
                a.call_abs(CALL_TMP, jit_fetch_class_name as *const () as usize);
                a.cbz(RET0, slow);
                ip += 1;
            }

            // A discarded ??= result still consumes the temporary. Restrict
            // this to defined scalars and strings so dropping cannot run PHP.
            Opcode::QmAssign
                if op.result.is_unused()
                    && let Operand::Tmp(t) = op.op1 =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                let plain = (abi.scalar_tag_mask | 0xffff) & !(1 << abi.tag_undef);
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
                a.branch_tag(MJ_SCR0, plain, MJ_SCR1, OutsideMask(slow));
                emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                ip += 1;
            }

            Opcode::QmAssign => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                    emit_guard_plain_value(&mut a, abi, literals, op.op1, slow);
                    if op.op1 != op.result {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, dst, slow);
                        emit_read_owned_value(
                            &mut a,
                            abi,
                            literals,
                            op.op1,
                            RET0,
                            RET1,
                            lbl_stub_clone,
                        );
                        emit_overwrite_slot_and_drop(
                            &mut a,
                            abi,
                            MJ_SLOTS,
                            dst,
                            lbl_stub_drop,
                            dtor_exit,
                        );
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FetchThis => {
                if let Operand::Tmp(dst) = op.result {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    a.cbz(MJ_THIS, slow);
                    emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    emit_fetch_this_to_slot(&mut a, abi, dst);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::TypeCheck => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && let Some(tag_mask) = typecheck_fast_tag_mask(abi, op.ext)
                {
                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                        matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                            && b.op1 == op.result
                            && (b.jmp as usize) < ops.len()
                            && (b.jmp as usize) > ip + 1
                    });
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !fuse_branch && op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    emit_load_operand_tag(&mut a, literals, op.op1, MJ_SCR0, MJ_SCR3);
                    if matches!(op.op1, Operand::Tmp(_)) {
                        // The same tag must be defined and safe to consume.
                        a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
                    } else {
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, slow);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                        a.b_cond(Cond::Eq, slow);
                    }

                    // A borrowed type check has no owner to release on either
                    // edge. Branch straight to the bytecode target.
                    if fuse_branch
                        && !matches!(op.op1, Operand::Tmp(_))
                        && op.ext & mask::RESOURCE == 0
                    {
                        let branch = &ops[ip + 1];
                        let target = op_labels[branch.jmp as usize];
                        let edge = if branch.code == Opcode::JmpNz {
                            InMask(target)
                        } else {
                            OutsideMask(target)
                        };
                        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, edge);
                        slow_sites.push(SlowSite::resume(op_labels[ip + 1], ip + 1));
                        ip += 2;
                        continue;
                    }

                    let lbl_true = a.label();
                    let lbl_false = a.label();
                    let lbl_done = a.label();
                    if op.ext & mask::RESOURCE != 0 {
                        let non_res_mask = abi.scalar_tag_mask
                            | 0xFFFFu32
                            | (1u32 << abi.tag_arr)
                            | (1u32 << abi.tag_obj);
                        let lbl_check_res = a.label();
                        a.branch_tag(MJ_SCR0, non_res_mask, MJ_SCR1, OutsideMask(lbl_check_res));
                        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_true));
                        a.b(lbl_false);
                        a.bind(lbl_check_res);
                        emit_operand_ptr(&mut a, op.op1, ARG0);
                        a.mov_imm64(ARG1, op.ext as u64);
                        a.call_abs(CALL_TMP, jit_type_check_slow as *const () as usize);
                        a.cmp_imm(RET0, 1);
                        a.b_cond(Cond::Eq, lbl_true);
                        a.cbz(RET0, lbl_false);
                        a.b(slow);
                    } else {
                        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_true));
                        a.b(lbl_false);
                    }

                    if fuse_branch {
                        let branch = &ops[ip + 1];
                        let target = branch.jmp as usize;
                        let jump_on_true = branch.code == Opcode::JmpNz;
                        a.bind(lbl_true);
                        if let Operand::Tmp(src) = op.op1 {
                            emit_drop_slot_already_guarded(
                                &mut a,
                                abi,
                                MJ_SLOTS,
                                src,
                                lbl_stub_drop,
                            );
                            emit_store_undef(&mut a, abi, MJ_SLOTS, src);
                        }
                        if jump_on_true {
                            a.b(op_labels[target]);
                        } else {
                            a.b(lbl_done);
                        }
                        a.bind(lbl_false);
                        if let Operand::Tmp(src) = op.op1 {
                            emit_drop_slot_already_guarded(
                                &mut a,
                                abi,
                                MJ_SLOTS,
                                src,
                                lbl_stub_drop,
                            );
                            emit_store_undef(&mut a, abi, MJ_SLOTS, src);
                        }
                        if !jump_on_true {
                            a.b(op_labels[target]);
                        }
                        a.bind(lbl_done);
                        slow_sites.push(SlowSite::resume(op_labels[ip + 1], ip + 1));
                        ip += 2;
                        continue;
                    } else {
                        a.bind(lbl_true);
                        if let Operand::Tmp(src) = op.op1 {
                            emit_drop_slot_already_guarded(
                                &mut a,
                                abi,
                                MJ_SLOTS,
                                src,
                                lbl_stub_drop,
                            );
                            emit_store_undef(&mut a, abi, MJ_SLOTS, src);
                        }
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
                        a.b(lbl_done);
                        a.bind(lbl_false);
                        if let Operand::Tmp(src) = op.op1 {
                            emit_drop_slot_already_guarded(
                                &mut a,
                                abi,
                                MJ_SLOTS,
                                src,
                                lbl_stub_drop,
                            );
                            emit_store_undef(&mut a, abi, MJ_SLOTS, src);
                        }
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, false);
                        a.bind(lbl_done);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FuncNumArgs if let Operand::Tmp(dst) = op.result => {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                if mode.is_frameless() {
                    // pack_frameless_call stores the supplied count in bits 32..48,
                    // including an extra argument but excluding default values.
                    load_fi_or_depth(&mut a, RET0);
                    a.lsr_imm(RET0, RET0, 32);
                    a.and_mask(RET0, RET0, u16::MAX as u64, MJ_SCR1);
                } else {
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(&mut a, ARG1);
                    a.call_abs(CALL_TMP, jit_func_num_args as *const () as usize);
                }
                a.mov_imm64(RET1, abi.raw_long_tag_word);
                a.stp_slot(RET1, RET0, MJ_SLOTS, dst, MJ_SCR3);
                ip += 1;
            }

            Opcode::DoFcall if !mode.is_frameless() => {
                // The method's immutable op array outlives its generated code.
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(&mut a, ARG1);
                a.mov_imm64(ARG2, ip as u64);
                a.mov_imm64(ARG3, std::ptr::from_ref(op) as u64);
                a.call_abs(CALL_TMP, jit_do_fcall_framed as *const () as usize);
                let lbl_cont = a.label();
                a.cbz(RET0, lbl_cont);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, lbl_exit_frame_done);
                a.mov_imm64(RET0, (ip + 1) as u64);
                a.b(lbl_exit_interp);
                a.bind(lbl_cont);
                ip += 1;
            }

            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                if !mode.is_frameless()
                    && op.op2.is_unused()
                    && is_readable_op(op.op1)
                    && (op.ext & crate::compile::expr::SEND_ARGS) != 0 =>
            {
                let argno = (op.ext & crate::compile::expr::SEND_ARGS) as usize;
                let is_tmp = matches!(op.op1, Operand::Tmp(_));
                let is_send_var_ex_cv = op.code == Opcode::SendVarEx
                    && op.ext == argno as u32
                    && matches!(op.op1, Operand::Cv(_));
                let packed =
                    argno | (usize::from(is_tmp) << 24) | (usize::from(is_send_var_ex_cv) << 25);
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(&mut a, ARG1);
                emit_operand_ptr(&mut a, op.op1, ARG2);
                a.mov_imm64(ARG3, packed as u64);
                if let Some(call) = ops.get(ip + 1)
                    && call.code == Opcode::DoFcall
                    && !jump_targets[ip + 1]
                {
                    a.mov_imm64(ARG4, ip as u64);
                    a.mov_imm64(ARG5, std::ptr::from_ref(call) as u64);
                    a.call_abs(
                        CALL_TMP,
                        super::abi::jit_send_and_call_framed as *const () as usize,
                    );
                    emit_framed_result(
                        &mut a,
                        ip + 2,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..ip + 2);
                    ip += 2;
                } else {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    a.call_abs(CALL_TMP, jit_send_positional_framed as *const () as usize);
                    a.cbz(RET0, slow);
                    ip += 1;
                }
            }

            Opcode::FetchConstant => {
                if let Operand::Tmp(dst) = op.result {
                    if let Some(val) = resolve_folded_global_const(vm, op, literals) {
                        let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                        emit_load_const_cloned(&mut a, abi, &val, RET0, RET1, lbl_stub_clone);
                        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                        if !matches!(
                            val,
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            pinned_consts.push(val);
                        }
                    } else if let Operand::Const(p_ci) = op.op1
                        && let Some(Zval::Str(prim)) = literals.get(p_ci as usize)
                    {
                        let fb_ptr = if let Operand::Const(f_ci) = op.op2
                            && let Some(Zval::Str(fb)) = literals.get(f_ci as usize)
                        {
                            pinned_names.push(Box::new(fb.clone()));
                            (&**pinned_names.last().unwrap() as *const crate::zval::ZStr) as usize
                        } else {
                            0usize
                        };
                        pinned_names.push(Box::new(prim.clone()));
                        let prim_ptr =
                            (&**pinned_names.last().unwrap() as *const crate::zval::ZStr) as usize;
                        let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                        a.mov(ARG0, MJ_VM);
                        a.mov_imm64(ARG1, prim_ptr as u64);
                        a.mov_imm64(ARG2, fb_ptr as u64);
                        a.slot_addr(ARG3, MJ_SLOTS, dst);
                        a.call_abs(CALL_TMP, jit_fetch_constant as *const () as usize);
                        a.cbz(RET0, slow);
                    } else {
                        emit_op_slow(
                            &mut a,
                            mode,
                            ip,
                            ip + 1,
                            &op_labels,
                            lbl_dispatch_ip,
                            lbl_exit_interp,
                            lbl_exit_frame_done,
                        );
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FetchClassConstant if op.jmp != 0 || (op.ext & 0xff) == fetch_class::SELF => {
                let folded = resolve_folded_class_const(vm, oa, scope_id, op);
                if let Operand::Tmp(dst) = op.result
                    && let Some(val) = folded
                    && (is_inline_literal_copyable(&val) || matches!(val, Zval::Arr(_)))
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    emit_load_const_cloned(&mut a, abi, &val, RET0, RET1, lbl_stub_clone);
                    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                    if !matches!(
                        val,
                        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                    ) {
                        pinned_consts.push(val);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FetchObjR | Opcode::FetchObjIs
                if op.ext != 0
                    || (op.code == Opcode::FetchObjR
                        && matches!(op.op1, Operand::Tmp(_))
                        && matches!(op.op2, Operand::Const(_))) =>
            {
                if op.code == Opcode::FetchObjR {
                    emit_property_comparison(&mut a, abi, oa, scope_id, ip, &op_labels);
                }
                if let Operand::Tmp(dst) = op.result
                    && op.op1.is_unused()
                    && let Some(prop_slot) = resolve_this_prop_slot(
                        oa,
                        scope_id,
                        expected_this_ce,
                        op.ext,
                        op.op2,
                        literals,
                    )
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    a.cbz(MJ_THIS_PROPS, slow);
                    emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, slow);
                    emit_property_offset(
                        &mut a,
                        abi,
                        oa,
                        ip,
                        MJ_THIS_PROPS,
                        prop_slot as u32,
                        &op_labels,
                    );
                    property_dim::emit(&mut a, abi, oa, scope_id, ip, prop_slot, &op_labels);
                    a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, prop_slot as u32, MJ_SCR3);
                    emit_clone_defined_prop_to_slot(
                        &mut a,
                        abi,
                        dst,
                        slow,
                        lbl_stub_clone,
                        Some(prop_slot),
                    );
                } else if let Operand::Tmp(dst) = op.result
                    && let Operand::Cv(obj_idx) | Operand::Tmp(obj_idx) = op.op1
                    && let Operand::Const(ci) = op.op2
                    && let Some(Zval::Str(name)) = literals.get(ci as usize)
                    && (op.code == Opcode::FetchObjR
                        || oa
                            .property_cache
                            .recent_for_scope(op.ext, scope_id)
                            .is_some())
                {
                    let temporary = matches!(op.op1, Operand::Tmp(_));
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !temporary || obj_idx != dst {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let cached = oa.property_cache.recent_for_scope(op.ext, scope_id);
                    let poly = op.code == Opcode::FetchObjR;
                    let miss = if poly { a.label() } else { slow };
                    let done = a.label();
                    if let Some((cached_ce, prop_slot)) = cached {
                        // Only fixed receivers have a VM property cache site.
                        debug_assert!(!temporary);
                        emit_resolve_cv_obj_props(&mut a, abi, obj_idx, cached_ce, miss);
                        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                        emit_property_offset(
                            &mut a,
                            abi,
                            oa,
                            ip,
                            MJ_SCR5,
                            prop_slot as u32,
                            &op_labels,
                        );
                        a.ldp_slot(RET0, RET1, MJ_SCR5, prop_slot as u32, MJ_SCR3);
                        emit_clone_defined_prop_to_slot(
                            &mut a,
                            abi,
                            dst,
                            slow,
                            lbl_stub_clone,
                            None,
                        );
                        if poly {
                            a.b(done);
                        }
                    } else if !temporary {
                        cold_sites.push(ip as u32);
                    }
                    if poly {
                        a.bind(miss);
                        let site = pinned_tables.pin(super::abi::PropertyReadSite {
                            name: name.clone(),
                            scope: scope_id,
                            cache_site: op.ext,
                            entries: std::array::from_fn(|_| std::cell::Cell::new([usize::MAX, 0])),
                        });
                        let loaded = a.label();
                        // Cold frameless sites still sample reads to trigger
                        // recompilation with a fixed receiver guard.
                        if temporary || cached.is_some() || !mode.is_frameless() {
                            emit_cached_property_read(
                                &mut a, abi, obj_idx, temporary, site, loaded,
                            );
                        }
                        a.mov(ARG0, MJ_VM);
                        a.slot_addr(ARG1, MJ_SLOTS, obj_idx);
                        a.mov_imm64(ARG2, site as u64);
                        a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                        let helper = if let EmitMode::Frameless { meta_ptr, .. } = mode
                            && !temporary
                            && cached.is_none()
                        {
                            a.mov_imm64(ARG4, meta_ptr as u64);
                            super::abi::jit_fetch_obj_r_cold as *const ()
                        } else {
                            a.mov_imm64(ARG4, std::ptr::from_ref(&oa.property_cache) as u64);
                            jit_fetch_obj_r_poly as *const ()
                        };
                        a.call_abs(CALL_TMP, helper as usize);
                        a.cbz(RET0, slow);
                        a.bind(loaded);
                        if temporary {
                            emit_drop_slot_already_guarded(
                                &mut a,
                                abi,
                                MJ_SLOTS,
                                obj_idx,
                                lbl_stub_drop,
                            );
                            if obj_idx != dst {
                                emit_store_undef(&mut a, abi, MJ_SLOTS, obj_idx);
                            }
                        }
                        a.load_scratch(MJ_SCR0, MJ_SCR1);
                        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    }
                    a.bind(done);
                } else {
                    if oa
                        .property_cache
                        .recent_for_scope(op.ext, scope_id)
                        .is_none()
                    {
                        cold_sites.push(ip as u32);
                    }
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs => {
                if let Operand::Tmp(dst) = op.result
                    && let Some(cell_ptr) = resolve_static_prop_cell(vm, scope_id, op, literals)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                    a.mov_imm64(ARG0, cell_ptr as u64);
                    a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_fetch_static_prop_r as *const () as usize);
                    a.cbz(RET0, slow);
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::AssignStaticProp
                if op.result.is_unused()
                    && ip + 1 < ops.len()
                    && ops[ip + 1].code == Opcode::OpData
                    && !jump_targets[ip + 1]
                    && is_readable_op(ops[ip + 1].op1) =>
            {
                if let Some((cell_ptr, rhs_tag_mask, target_ce)) =
                    resolve_static_prop_write(vm, scope_id, abi, op, literals)
                {
                    let rhs_op = ops[ip + 1].op1;
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                    emit_guard_prop_write_type(
                        &mut a,
                        abi,
                        literals,
                        rhs_op,
                        (rhs_tag_mask, target_ce),
                        slow,
                        &mut pinned_tables,
                    );
                    a.mov_imm64(ARG0, cell_ptr as u64);
                    emit_operand_ptr(&mut a, rhs_op, ARG1);
                    a.mov_imm64(ARG2, u64::from(matches!(rhs_op, Operand::Tmp(_))));
                    a.call_abs(CALL_TMP, jit_assign_static_prop as *const () as usize);
                    a.cbz(RET0, slow);
                    let next_ip = ip + 2;
                    if next_ip < ops.len() {
                        a.b(op_labels[next_ip]);
                    }
                    a.bind(op_labels[ip + 1]);
                    if !mode.is_frameless() {
                        emit_op_slow(
                            &mut a,
                            mode,
                            ip + 1,
                            next_ip,
                            &op_labels,
                            lbl_dispatch_ip,
                            lbl_exit_interp,
                            lbl_exit_frame_done,
                        );
                    }
                    ip = next_ip;
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    ip += 1;
                }
            }

            // A nested write can start at either a local or the method receiver.
            Opcode::PathBegin
                if matches!(
                    (op.ext, op.op1),
                    (path_base::VAR, Operand::Cv(_)) | (path_base::THIS, Operand::Unused)
                ) && ip + 3 < ops.len()
                    && !jump_targets[ip + 1]
                    && !jump_targets[ip + 2]
                    && !jump_targets[ip + 3]
                    && ops[ip + 1].code == Opcode::PathObj
                    && matches!(ops[ip + 1].op2, Operand::Const(_))
                    && ops[ip + 2].code == Opcode::AssignObj
                    && ops[ip + 2].op1 == Operand::Path
                    && matches!(ops[ip + 2].op2, Operand::Const(_))
                    && ops[ip + 2].result.is_unused()
                    && ops[ip + 3].code == Opcode::OpData
                    && is_readable_op(ops[ip + 3].op1) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 4);
                let val_op = ops[ip + 3].op1;
                if let Operand::Cv(obj_cv) = op.op1 {
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, slow);
                    a.ldr_slot_payload(ARG1, MJ_SLOTS, obj_cv, MJ_SCR3);
                    a.add_imm(ARG1, ARG1, abi.zobj_rc_delta as u16);
                } else {
                    a.cbz(MJ_THIS, slow);
                    a.mov(ARG1, MJ_THIS);
                }
                a.mov(ARG0, MJ_VM);
                emit_operand_ptr(&mut a, ops[ip + 1].op2, ARG2);
                emit_operand_ptr(&mut a, ops[ip + 2].op2, ARG3);
                emit_operand_ptr(&mut a, val_op, ARG4);
                a.mov_imm64(ARG5, scope_id.map_or(0, |id| id as u64 + 1));
                a.call_abs(
                    CALL_TMP,
                    super::abi::jit_assign_nested_obj_prop as *const () as usize,
                );
                a.cbz(RET0, slow);
                if let Operand::Tmp(t) = val_op {
                    emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                    emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                }
                bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..ip + 4);
                ip += 4;
            }

            // Direct `$obj->prop[$k] = $v`, `$obj->prop[] = $v`, `unset($obj->prop[$k])`!
            Opcode::PathBegin
                if op.ext == path_base::VAR
                    && let Operand::Cv(obj_cv) = op.op1
                    && ip + 2 < ops.len()
                    && ops[ip + 1].code == Opcode::PathObj
                    && matches!(ops[ip + 2].code, Opcode::AssignDim | Opcode::UnsetDim)
                    && ops[ip + 2].op1 == Operand::Path
                    && ops[ip + 2].result.is_unused() =>
            {
                let prop_op = &ops[ip + 1];
                let dim_op = &ops[ip + 2];
                let is_assign = dim_op.code == Opcode::AssignDim;
                let span = if is_assign { 4 } else { 3 };
                if ip + span <= ops.len()
                    && (!is_assign || (dim_op.ext == 0 && is_readable_op(ops[ip + 3].op1)))
                    && (dim_op.op2.is_unused() || is_readable_op(dim_op.op2))
                    && (is_assign || !dim_op.op2.is_unused())
                    && let Operand::Const(name_ci) = prop_op.op2
                    && let Some(Zval::Str(prop_name)) = literals.get(name_ci as usize)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + span);
                    if let Operand::Tmp(t) = dim_op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    let pic_ptr = pinned_tables.pin(ObjDimPic::default()) as usize;
                    let boxed = Box::new(prop_name.clone());
                    let name_ptr = (&*boxed as *const crate::zval::ZStr) as usize;
                    pinned_names.push(boxed);
                    let scope_plus_1 = scope_id.map_or(0, |id| id as usize + 1);
                    if is_assign {
                        let rhs_op = ops[ip + 3].op1;
                        // 7th arg (`pic_ptr`) goes in `OFF_ARGV`? Wait: `jit_assign_obj_dim_pic`
                        // has 7 args — pack `move_rhs` into bit 63 of `pic_ptr` so it's 6 register args!
                        a.slot_addr(ARG0, MJ_SLOTS, obj_cv);
                        a.mov_imm64(ARG1, name_ptr as u64);
                        a.mov_imm64(ARG2, scope_plus_1 as u64);
                        if dim_op.op2.is_unused() {
                            a.mov_imm64(ARG3, 0);
                        } else {
                            emit_operand_ptr(&mut a, dim_op.op2, ARG3);
                        }
                        emit_operand_ptr(&mut a, rhs_op, ARG4);
                        let tagged_pic =
                            pic_ptr | (usize::from(matches!(rhs_op, Operand::Tmp(_))) << 63);
                        a.mov_imm64(ARG5, tagged_pic as u64);
                        a.call_abs(CALL_TMP, jit_assign_obj_dim_pic as *const () as usize);
                    } else {
                        a.slot_addr(ARG0, MJ_SLOTS, obj_cv);
                        a.mov_imm64(ARG1, name_ptr as u64);
                        a.mov_imm64(ARG2, scope_plus_1 as u64);
                        emit_operand_ptr(&mut a, dim_op.op2, ARG3);
                        a.mov_imm64(ARG4, pic_ptr as u64);
                        a.call_abs(CALL_TMP, jit_unset_obj_dim_pic as *const () as usize);
                    }
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = dim_op.op2 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next =
                            make_slow(&mut a, &mut slow_sites, ip + span, ip + span + 1);
                        a.b(slow_next);
                    } else {
                        a.mov(ARG0, MJ_VM);
                        load_fi_or_depth(&mut a, ARG1);
                        a.mov_imm64(ARG2, (ip + 2) as u64);
                        a.call_abs(CALL_TMP, jit_note_overflow_at as *const () as usize);
                        a.mov_imm64(RET0, (ip + span) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                    let next_ip = ip + span;
                    bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
                    ip = next_ip;
                    continue;
                }
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                a.b(slow);
                ip += 1;
            }

            // Direct `clone $this` and `clone $obj` for plain objects!
            Opcode::Clone
                if let Operand::Tmp(dst) = op.result
                    && (op.op1.is_unused()
                        || matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                if op.op1 != op.result {
                    emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                }
                if op.op1.is_unused() {
                    a.cbz(MJ_THIS, slow);
                    a.mov(ARG0, MJ_THIS);
                    a.slot_addr(ARG1, MJ_SLOTS, dst);
                    a.call_abs(CALL_TMP, jit_clone_this_obj as *const () as usize);
                    a.cbz(RET0, slow);
                } else if let Operand::Cv(src) = op.op1 {
                    a.slot_addr(ARG0, MJ_SLOTS, src);
                    a.slot_addr(ARG1, MJ_SLOTS, dst);
                    a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                    a.cbz(RET0, slow);
                } else if let Operand::Tmp(src) = op.op1 {
                    if src == dst {
                        a.slot_addr(ARG0, MJ_SLOTS, src);
                        a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                        a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                        a.cbz(RET0, slow);
                        let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                        a.load_scratch(RET0, RET1);
                        emit_overwrite_slot_and_drop(
                            &mut a,
                            abi,
                            MJ_SLOTS,
                            dst,
                            lbl_stub_drop,
                            dtor_exit,
                        );
                    } else {
                        a.slot_addr(ARG0, MJ_SLOTS, src);
                        a.slot_addr(ARG1, MJ_SLOTS, dst);
                        a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                        a.cbz(RET0, slow);
                        let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, src, MJ_SCR3);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, src);
                        a.bl(lbl_stub_drop);
                        a.cbnz(RET0, dtor_exit);
                    }
                }
                ip += 1;
            }

            Opcode::AssignObj
                if ip + 1 < ops.len()
                    && op.ext == 0
                    && (op.jmp != 0
                        || (op.op1.is_unused() && matches!(op.result, Operand::Tmp(_)))) =>
            {
                let site = op.jmp & !INTEGER_PROPERTY_UPDATE;
                let rhs_op = ops[ip + 1].op1;
                // A set hook's write to its own backed property bypasses the
                // hook. Require the exact declaring class at runtime so an
                // override cannot change the backing slot or its type.
                let backing_write = matches!((&func.hook, op.op2),
                    (Some((name, true)), Operand::Const(ci))
                        if matches!(literals.get(ci as usize), Some(Zval::Str(prop)) if name == prop)
                            && scope_id.is_some() && scope_id == func.scope);
                if op.op1.is_unused()
                    && is_readable_op(rhs_op)
                    && let Some((prop_slot, rhs_tag_mask, target_class)) = resolve_this_prop_write(
                        vm,
                        oa,
                        abi,
                        scope_id,
                        expected_this_ce,
                        site,
                        op.op2,
                        literals,
                        backing_write,
                    )
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                    let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 2);
                    a.cbz(MJ_THIS_PROPS, slow);
                    if backing_write {
                        a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
                        a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                        a.cmp_class(MJ_SCR0, scope_id.unwrap(), MJ_SCR1);
                        a.b_cond(Cond::Ne, slow);
                    }
                    if let Operand::Tmp(dst) = op.result {
                        // Neither destination may release an owner between the
                        // two stores of an assignment expression.
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                        emit_guard_scalar_slot(&mut a, abi, MJ_THIS_PROPS, prop_slot as u32, slow);
                    }
                    emit_guard_obj_slot_writable(&mut a, abi, MJ_THIS, prop_slot, slow);
                    emit_guard_prop_write_type(
                        &mut a,
                        abi,
                        literals,
                        rhs_op,
                        (rhs_tag_mask, target_class),
                        slow,
                        &mut pinned_tables,
                    );
                    a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    emit_read_owned_value(
                        &mut a,
                        abi,
                        literals,
                        rhs_op,
                        RET0,
                        RET1,
                        lbl_stub_clone,
                    );
                    if let Operand::Tmp(dst) = op.result {
                        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                        // The result and the property each own one copy.
                        let ready = a.label();
                        a.uxtb(MJ_SCR3, RET0);
                        a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(ready));
                        a.bl(lbl_stub_clone);
                        a.bind(ready);
                    }
                    emit_overwrite_slot_and_drop(
                        &mut a,
                        abi,
                        MJ_THIS_PROPS,
                        prop_slot as u32,
                        lbl_stub_drop,
                        dtor_exit,
                    );
                    ip += 2;
                    a.bind(op_labels[ip - 1]);
                    continue;
                } else if let Operand::Cv(obj_cv) = op.op1
                    && let Some((cached_ce, prop_slot, accepted)) =
                        oa.property_cache.recent_write_for_scope(site, scope_id)
                    && is_readable_op(rhs_op)
                    && let Some((rhs_tag_mask, target_class)) =
                        property_write_type_guard(abi, accepted, None)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                    let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 2);
                    let poly_fallback = if op.result.is_unused()
                        && let Operand::Const(name_ci) = op.op2
                        && let Some(Zval::Str(_)) = literals.get(name_ci as usize)
                    {
                        Some(a.label())
                    } else {
                        None
                    };
                    let lbl_miss = poly_fallback.unwrap_or(slow);
                    emit_resolve_cv_obj_props(&mut a, abi, obj_cv, cached_ce, lbl_miss);
                    a.ldr(MJ_SCR5, SP, OFF_CV_OBJ);
                    emit_guard_obj_slot_writable(&mut a, abi, MJ_SCR5, prop_slot, slow);
                    emit_guard_prop_write_type(
                        &mut a,
                        abi,
                        literals,
                        rhs_op,
                        (rhs_tag_mask, target_class),
                        slow,
                        &mut pinned_tables,
                    );
                    a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                    a.ldrb_slot(MJ_SCR0, MJ_SCR5, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    emit_read_owned_value(
                        &mut a,
                        abi,
                        literals,
                        rhs_op,
                        RET0,
                        RET1,
                        lbl_stub_clone,
                    );
                    a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                    emit_overwrite_slot_and_drop(
                        &mut a,
                        abi,
                        MJ_SCR5,
                        prop_slot as u32,
                        lbl_stub_drop,
                        dtor_exit,
                    );
                    if let Some(lbl_poly) = poly_fallback {
                        let lbl_done = a.label();
                        a.b(lbl_done);
                        a.bind(lbl_poly);
                        let Operand::Const(name_ci) = op.op2 else {
                            unreachable!()
                        };
                        let Zval::Str(prop_name) = &literals[name_ci as usize] else {
                            unreachable!()
                        };
                        let name_ptr = prop_name as *const crate::zval::ZStr as usize;
                        let flags = u64::from(matches!(rhs_op, Operand::Tmp(_)))
                            | (u64::from(mode.is_frameless()) << 1);
                        let scope_plus_1 = scope_id.map_or(0u64, |id| id as u64 + 1);
                        a.mov(ARG0, MJ_VM);
                        emit_operand_ptr(&mut a, op.op1, ARG1);
                        a.mov_imm64(ARG2, name_ptr as u64);
                        a.mov_imm64(ARG3, scope_plus_1);
                        emit_operand_ptr(&mut a, rhs_op, ARG4);
                        a.mov_imm64(ARG5, flags);
                        a.call_abs(CALL_TMP, jit_assign_obj_poly as *const () as usize);
                        a.cbz(RET0, slow);
                        a.cmp_imm(RET0, 2);
                        a.b_cond(Cond::Eq, dtor_exit);
                        a.bind(lbl_done);
                    }
                    ip += 2;
                    a.bind(op_labels[ip - 1]);
                    continue;
                } else if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && op.result.is_unused()
                    && is_readable_op(rhs_op)
                    && let Operand::Const(name_ci) = op.op2
                    && let Some(Zval::Str(prop_name)) = literals.get(name_ci as usize)
                {
                    // Polymorphic `$obj->prop = $rhs` (handles 15+ subclasses like CommonMark `Node::insertAfter`,
                    // plus chained `$a->b->c = $v` where `op.op1` is `Tmp`!).
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                    let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 2);
                    // `oa.literals` is an immutable `Box<[Zval]>`, so `prop_name as *const ZStr` is permanently pinned!
                    let name_ptr = prop_name as *const crate::zval::ZStr as usize;
                    let flags = u64::from(matches!(rhs_op, Operand::Tmp(_)))
                        | (u64::from(mode.is_frameless()) << 1);
                    let scope_plus_1 = scope_id.map_or(0u64, |id| id as u64 + 1);
                    a.mov(ARG0, MJ_VM);
                    emit_operand_ptr(&mut a, op.op1, ARG1);
                    a.mov_imm64(ARG2, name_ptr as u64);
                    a.mov_imm64(ARG3, scope_plus_1);
                    emit_operand_ptr(&mut a, rhs_op, ARG4);
                    a.mov_imm64(ARG5, flags);
                    a.call_abs(CALL_TMP, jit_assign_obj_poly as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(obj_t) = op.op1 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, obj_t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, obj_t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    a.cmp_imm(RET0, 2);
                    a.b_cond(Cond::Eq, dtor_exit);
                    ip += 2;
                    a.bind(op_labels[ip - 1]);
                    continue;
                } else {
                    if oa
                        .property_cache
                        .recent_write_for_scope(site, scope_id)
                        .is_none()
                    {
                        cold_sites.push(ip as u32);
                    }
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                    a.b(slow);
                    ip += 2;
                    a.bind(op_labels[ip - 1]);
                    continue;
                }
            }

            Opcode::AssignObjOp
                if op.ext == Opcode::Concat as u32
                    && op.op1.is_unused()
                    && op.result.is_unused()
                    && let Some(data) = ops.get(ip + 1)
                    && data.code == Opcode::OpData
                    && matches!(data.op1, Operand::Const(_) | Operand::Cv(_))
                    && let Some(scope) = scope_id
                    && let Some(slot) = concat_property_slot(scope, op.op2, literals) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                a.cbz(MJ_THIS_PROPS, slow);
                // A subclass can redeclare a property with hooks or
                // different asymmetric visibility.
                a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                a.cmp_class(MJ_SCR0, scope, MJ_SCR1);
                a.b_cond(Cond::Ne, slow);
                emit_guard_obj_slot_writable(&mut a, abi, MJ_THIS, slot, slow);
                a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
                emit_operand_ptr(&mut a, data.op1, ARG1);
                a.call_abs(
                    CALL_TMP,
                    super::abi::jit_concat_property as *const () as usize,
                );
                a.cbz(RET0, slow);
                a.bind(op_labels[ip + 1]);
                ip += 2;
            }

            Opcode::AssignObjOp
            | Opcode::PreIncObj
            | Opcode::PostIncObj
            | Opcode::PreDecObj
            | Opcode::PostDecObj
                if op.jmp != 0 && (op.code != Opcode::AssignObjOp || ip + 1 < ops.len()) =>
            {
                // Compound assignments consume OP_DATA. Increment and decrement
                // use the same write cache and guards but have no RHS slot.
                let site = op.jmp & !INTEGER_PROPERTY_UPDATE;
                let rhs = (op.code == Opcode::AssignObjOp).then(|| ops[ip + 1].op1);
                let next = ip + 1 + usize::from(rhs.is_some());
                let supported = rhs.is_none_or(|operand| {
                    is_readable_op(operand)
                        && [
                            Opcode::Add,
                            Opcode::Sub,
                            Opcode::Mul,
                            Opcode::BwAnd,
                            Opcode::BwOr,
                            Opcode::BwXor,
                        ]
                        .iter()
                        .any(|code| *code as u32 == op.ext)
                });
                let target = match op.op1 {
                    _ if !supported => None,
                    Operand::Unused => resolve_this_prop_write(
                        vm,
                        oa,
                        abi,
                        scope_id,
                        expected_this_ce,
                        site,
                        op.op2,
                        literals,
                        false,
                    )
                    .filter(|(_, tags, _)| tags & (1 << abi.tag_long) != 0)
                    .map(|(slot, _, _)| (slot, None)),
                    Operand::Cv(cv) => {
                        let cached = oa.property_cache.recent_write_for_scope(site, scope_id);
                        if cached.is_none() {
                            cold_sites.push(ip as u32);
                        }
                        cached
                            .filter(|(_, _, accepted)| accepted.mask & mask::LONG != 0)
                            .map(|(ce, slot, _)| (slot, Some((cv, ce))))
                    }
                    _ => None,
                };
                if let Some((prop_slot, receiver)) = target {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, next);
                    if let Operand::Tmp(dst) = op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let props = if let Some((cv, ce)) = receiver {
                        emit_resolve_cv_obj_props(&mut a, abi, cv, ce, slow);
                        a.ldr(MJ_SCR5, SP, OFF_CV_OBJ);
                        emit_guard_obj_slot_writable(&mut a, abi, MJ_SCR5, prop_slot, slow);
                        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                        MJ_SCR5
                    } else {
                        a.cbz(MJ_THIS_PROPS, slow);
                        emit_guard_obj_slot_writable(&mut a, abi, MJ_THIS, prop_slot, slow);
                        MJ_THIS_PROPS
                    };
                    a.ldrb_slot(MJ_SCR0, props, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
                    a.b_cond(Cond::Ne, slow);
                    a.ldr_slot_payload(MJ_SCR0, props, prop_slot as u32, MJ_SCR3);
                    if let Some(rhs_op) = rhs {
                        emit_load_long_or_slow(
                            &mut a, abi, literals, rhs_op, MJ_SCR1, MJ_SCR3, slow,
                        );
                        if op.ext == Opcode::Add as u32 {
                            a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            a.b_cond(Cond::Vs, slow);
                        } else if op.ext == Opcode::Sub as u32 {
                            a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            a.b_cond(Cond::Vs, slow);
                        } else if op.ext == Opcode::Mul as u32 {
                            a.mul_checked(
                                MJ_SCR2, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SCR5, slow,
                            );
                        } else if op.ext == Opcode::BwAnd as u32 {
                            a.and(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                        } else if op.ext == Opcode::BwOr as u32 {
                            a.orr(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                        } else {
                            a.eor(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                        }
                        if let Operand::Tmp(t) = rhs_op {
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        // Multiplication and clearing a TMP may use the receiver scratch register.
                        if receiver.is_some() {
                            a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                        }
                    } else {
                        if matches!(op.code, Opcode::PreIncObj | Opcode::PostIncObj) {
                            a.adds_imm(MJ_SCR2, MJ_SCR0, 1);
                        } else {
                            a.subs_imm(MJ_SCR2, MJ_SCR0, 1);
                        }
                        a.b_cond(Cond::Vs, slow);
                    }
                    // Keep the old payload in SCR0 for post-increment/decrement.
                    a.mov_imm64(MJ_SCR1, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR1, MJ_SCR2, props, prop_slot as u32, MJ_SCR3);
                    if let Operand::Tmp(dst) = op.result {
                        let value = if matches!(op.code, Opcode::PostIncObj | Opcode::PostDecObj) {
                            MJ_SCR0
                        } else {
                            MJ_SCR2
                        };
                        a.stp_slot(MJ_SCR1, value, MJ_SLOTS, dst, MJ_SCR3);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        next,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                if rhs.is_some() {
                    a.bind(op_labels[ip + 1]);
                }
                ip = next;
            }

            // Direct `$this->prop[$k] = $v`, `$this->prop[] = $v`, `unset($this->prop[$k])`!
            Opcode::PathBegin
                if op.ext == path_base::THIS
                    && op.op1.is_unused()
                    && ip + 2 < ops.len()
                    && ops[ip + 1].code == Opcode::PathObj
                    && matches!(ops[ip + 2].code, Opcode::AssignDim | Opcode::UnsetDim)
                    && ops[ip + 2].op1 == Operand::Path
                    && (ops[ip + 2].result.is_unused()
                        || (ops[ip + 2].code == Opcode::AssignDim
                            && matches!(ops[ip + 2].result, Operand::Tmp(_))
                            && matches!(ops[ip + 2].op2, Operand::Cv(_) | Operand::Const(_)))) =>
            {
                let prop_op = &ops[ip + 1];
                let dim_op = &ops[ip + 2];
                let is_assign = dim_op.code == Opcode::AssignDim;
                let span = if is_assign { 4 } else { 3 };
                if ip + span <= ops.len()
                    && (!is_assign || (dim_op.ext == 0 && is_readable_op(ops[ip + 3].op1)))
                    && (dim_op.op2.is_unused() || is_readable_op(dim_op.op2))
                    && (is_assign || !dim_op.op2.is_unused())
                    && let Some((prop_slot, rhs_tag_mask, _)) = resolve_this_prop_write(
                        vm,
                        oa,
                        abi,
                        scope_id,
                        expected_this_ce,
                        prop_op.jmp,
                        prop_op.op2,
                        literals,
                        false,
                    )
                    && (rhs_tag_mask & (1u32 << abi.tag_arr)) != 0
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + span);
                    a.cbz(MJ_THIS_PROPS, slow);
                    emit_guard_obj_slot_writable(&mut a, abi, MJ_THIS, prop_slot, slow);
                    if let Operand::Tmp(t) = dim_op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    if let Operand::Tmp(dst) = dim_op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                        emit_load_operand_tag(&mut a, literals, ops[ip + 3].op1, MJ_SCR0, MJ_SCR3);
                        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, OutsideMask(slow));
                    }
                    a.slot_addr(ARG0, MJ_THIS_PROPS, prop_slot as u32);
                    if dim_op.op2.is_unused() {
                        a.mov_imm64(ARG1, 0);
                    } else {
                        emit_operand_ptr(&mut a, dim_op.op2, ARG1);
                    }
                    if is_assign {
                        let rhs_op = ops[ip + 3].op1;
                        emit_operand_ptr(&mut a, rhs_op, ARG2);
                        a.mov_imm64(
                            ARG3,
                            u64::from(
                                dim_op.result.is_unused() && matches!(rhs_op, Operand::Tmp(_)),
                            ),
                        );
                        a.call_abs(CALL_TMP, jit_assign_dim as *const () as usize);
                    } else {
                        a.call_abs(CALL_TMP, jit_unset_dim as *const () as usize);
                    }
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = dim_op.op2 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    if let Operand::Tmp(dst) = dim_op.result {
                        // The helper copied a scalar. Consume the RHS only
                        // after it committed the write, retaining its status.
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_read_owned_value(
                            &mut a,
                            abi,
                            literals,
                            ops[ip + 3].op1,
                            RET0,
                            RET1,
                            lbl_stub_clone,
                        );
                        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next =
                            make_slow(&mut a, &mut slow_sites, ip + span, ip + span + 1);
                        a.b(slow_next);
                    } else {
                        a.mov(ARG0, MJ_VM);
                        load_fi_or_depth(&mut a, ARG1);
                        a.mov_imm64(ARG2, (ip + 2) as u64);
                        a.call_abs(CALL_TMP, jit_note_overflow_at as *const () as usize);
                        a.mov_imm64(RET0, (ip + span) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                    let next_ip = ip + span;
                    bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next_ip);
                    ip = next_ip;
                    continue;
                } else {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    a.b(slow);
                    ip += 1;
                    continue;
                }
            }

            Opcode::IssetIsEmptyPropObj if op.op1.is_unused() => {
                if let Operand::Tmp(dst) = op.result
                    && let Some(prop_slot) = resolve_this_prop_slot(
                        oa,
                        scope_id,
                        expected_this_ce,
                        op.jmp,
                        op.op2,
                        literals,
                    )
                {
                    let is_empty = op.ext != 0;
                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                        matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                            && b.op1 == op.result
                            && (b.jmp as usize) < ops.len()
                            && (b.jmp as usize) > ip + 1
                    });
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    a.cbz(MJ_THIS_PROPS, slow);
                    if !fuse_branch {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, slow);
                    a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    let lbl_res_true = a.label();
                    let lbl_res_false = a.label();
                    if !is_empty {
                        // `isset($this->prop)`: true iff `tag != Undef && tag != Null`.
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, lbl_res_false);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, lbl_res_false);
                        a.b(lbl_res_true);
                    } else {
                        // `empty($this->prop)`: true for Undef/Null, else slow for complex truthiness.
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, lbl_res_true);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, lbl_res_true);
                        a.b(slow);
                    }
                    if fuse_branch {
                        let branch = &ops[ip + 1];
                        let target = branch.jmp as usize;
                        let lbl_done = a.label();
                        a.bind(lbl_res_true);
                        if branch.code == Opcode::JmpNz {
                            a.b(op_labels[target]);
                        } else {
                            a.b(lbl_done);
                        }
                        a.bind(lbl_res_false);
                        if branch.code == Opcode::JmpZ {
                            a.b(op_labels[target]);
                        }
                        a.bind(lbl_done);
                        bind_fused_interior(
                            &mut a,
                            mode,
                            &mut slow_sites,
                            &op_labels,
                            ip + 1..ip + 2,
                        );
                        ip += 2;
                        continue;
                    } else {
                        let lbl_done = a.label();
                        a.bind(lbl_res_true);
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
                        a.b(lbl_done);
                        a.bind(lbl_res_false);
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, false);
                        a.bind(lbl_done);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::UnsetDim => {
                if let Operand::Cv(arr_cv) = op.op1
                    && is_readable_op(op.op2)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    a.slot_addr(ARG0, MJ_SLOTS, arr_cv);
                    emit_operand_ptr(&mut a, op.op2, ARG1);
                    a.call_abs(CALL_TMP, jit_unset_dim as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = op.op2 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(&mut a, &mut slow_sites, ip + 1, ip + 2);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 1) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Count => {
                if let Operand::Tmp(dst) = op.result
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    let src_idx = match op.op1 {
                        Operand::Cv(i) | Operand::Tmp(i) => i,
                        _ => unreachable!(),
                    };
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src_idx, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
                    a.b_cond(Cond::Ne, slow);
                    a.slot_addr(ARG0, MJ_SLOTS, src_idx);
                    a.call_abs(CALL_TMP, jit_array_count as *const () as usize);
                    a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                    if let Operand::Tmp(t) = op.op1 {
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                    }
                    a.ldr(MJ_SCR1, SP, OFF_SCRATCH_ZVAL);
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::InitArray
                if let Some((dst, end, keyed)) = array_prefix(oa, ip, &jump_targets) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                if !mode.is_frameless()
                    && let Some(send) = ops.get(end)
                    && send.code == Opcode::SendVal
                    && send.op1 == op.result
                    && !jump_targets[end]
                    && let Some((_, next)) = positional_run(ops, end, &jump_targets)
                    && ops[next - 1].code == Opcode::DoFcall
                {
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(&mut a, ARG1);
                    a.mov_imm64(ARG2, ip as u64);
                    a.mov_imm64(ARG3, end as u64);
                    a.mov_imm64(ARG4, next as u64);
                    a.mov_imm64(ARG5, std::ptr::from_ref(&ops[next - 1]) as u64);
                    let helper = if keyed {
                        super::abi::jit_send_array::<true> as *const ()
                    } else {
                        super::abi::jit_send_array::<false> as *const ()
                    };
                    a.call_abs(CALL_TMP, helper as usize);
                    emit_framed_result(
                        &mut a,
                        next,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..next);
                    ip = next;
                    continue;
                }
                a.mov(ARG0, MJ_SLOTS);
                a.mov_imm64(ARG1, std::ptr::from_ref(oa) as u64);
                a.mov_imm64(ARG2, ip as u64);
                a.mov_imm64(ARG3, end as u64);
                let build = if keyed {
                    super::abi::jit_array_prefix::<true> as *const ()
                } else {
                    super::abi::jit_array_prefix::<false> as *const ()
                };
                a.call_abs(CALL_TMP, build as usize);
                a.cbz(RET0, slow);
                let exit = make_dtor_exit(&mut a, &mut slow_sites, end);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, exit);
                bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..end);
                ip = end;
            }

            Opcode::InitArray if op.ext == 0 => {
                if let Operand::Tmp(dst) = op.result
                    && (op.op1.is_unused() || is_readable_op(op.op1))
                    && (op.op2.is_unused() || is_readable_op(op.op2))
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                    if op.op2.is_unused() {
                        a.mov_imm64(ARG0, 0);
                    } else {
                        emit_operand_ptr(&mut a, op.op2, ARG0);
                    }
                    if op.op1.is_unused() {
                        a.mov_imm64(ARG1, 0);
                        a.mov_imm64(ARG2, 0);
                    } else {
                        emit_operand_ptr(&mut a, op.op1, ARG1);
                        a.mov_imm64(ARG2, u64::from(matches!(op.op1, Operand::Tmp(_))));
                    }
                    a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_init_array as *const () as usize);
                    a.cbz(RET0, slow);
                    a.str(RET0, SP, OFF_ARGV);
                    if let Operand::Tmp(t) = op.op2 {
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                    }
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    a.ldr(RET0, SP, OFF_ARGV);
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(&mut a, &mut slow_sites, ip + 1, ip + 2);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 1) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::AddArrayElement if op.ext == 0 => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && (op.op2.is_unused() || is_readable_op(op.op2))
                    && op.op1 != op.result
                    && op.op2 != op.result
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    a.slot_addr(ARG0, MJ_SLOTS, dst);
                    if op.op2.is_unused() {
                        a.mov_imm64(ARG1, 0);
                    } else {
                        emit_operand_ptr(&mut a, op.op2, ARG1);
                    }
                    emit_operand_ptr(&mut a, op.op1, ARG2);
                    a.mov_imm64(ARG3, u64::from(matches!(op.op1, Operand::Tmp(_))));
                    a.call_abs(CALL_TMP, jit_add_array_elem as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = op.op2 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(&mut a, &mut slow_sites, ip + 1, ip + 2);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 1) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::RopeInit | Opcode::RopeAdd => {
                let is_init = op.code == Opcode::RopeInit;
                let part = if is_init { op.op1 } else { op.op2 };
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(part)
                    && (is_init || op.op1 == op.result)
                    && part != op.result
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if let Operand::Tmp(t) = part {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    a.slot_addr(ARG0, MJ_SLOTS, dst);
                    emit_operand_ptr(&mut a, part, ARG1);
                    a.mov_imm64(ARG2, u64::from(is_init));
                    a.call_abs(CALL_TMP, jit_rope_op as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = part {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(&mut a, &mut slow_sites, ip + 1, ip + 2);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 1) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FetchDimR
            | Opcode::FetchDimIs
            | Opcode::FetchListR
            | Opcode::IssetIsEmptyDimObj
            | Opcode::ArrayKeyExists => {
                // All dimension helpers take the container first and write only
                // on success. Preserve that order when consuming temporaries.
                let (container, key) = if op.code == Opcode::ArrayKeyExists {
                    (op.op2, op.op1)
                } else {
                    (op.op1, op.op2)
                };
                let is_list = op.code == Opcode::FetchListR;
                if is_list
                    && ip >= list_end
                    && abi.slot_inline_matches_zval
                    && let Some(plan) = PackedList::analyze(vm, oa, scope_id, abi, ip)
                {
                    list_end = plan.end;
                    plan.emit(&mut a, abi, op_labels[list_end]);
                }
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(container)
                    && is_readable_op(key)
                    && (!is_list || (op.ext & 1 == 0 && container != op.result))
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if let Operand::Cv(src) = container {
                        emit_coalesced_offset(&mut a, abi, ops, ip, &op_labels, MJ_SLOTS, src);
                    }
                    if container != op.result && key != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if !is_list && let Operand::Tmp(t) = container {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    if let Operand::Tmp(t) = key {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    if matches!(op.code, Opcode::FetchDimR | Opcode::FetchDimIs)
                        && let Operand::Cv(src) = container
                        && let Some(&done) = op_labels.get(ip + 1)
                        && integer_offset_candidate(literals, key)
                    {
                        let fallback = a.label();
                        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                        a.b_cond(Cond::Hs, fallback);
                        a.ldr_slot_payload(MJ_SCR2, MJ_SLOTS, src, MJ_SCR3);
                        emit_string_offset(&mut a, abi, literals, key, dst, fallback);
                        a.b(done);
                        a.bind(fallback);
                    }
                    if (op.code == Opcode::ArrayKeyExists
                        || (op.code == Opcode::IssetIsEmptyDimObj && op.ext & 1 == 0))
                        && let Some(read) = guarded_read::GuardedRead::analyze(
                            ops, literals, &op_labels, ip, container, key,
                        )
                    {
                        let fallback = a.label();
                        read.emit(&mut a, abi, fallback);
                        a.bind(fallback);
                    }
                    // Temporary inputs may alias the result or need cleanup
                    // before publishing it. CVs and literals are disjoint.
                    let direct =
                        !matches!(container, Operand::Tmp(_)) && !matches!(key, Operand::Tmp(_));
                    emit_operand_ptr(&mut a, container, ARG0);
                    emit_operand_ptr(&mut a, key, ARG1);
                    if direct {
                        a.slot_addr(ARG2, MJ_SLOTS, dst);
                    } else {
                        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                    }
                    let helper = match op.code {
                        Opcode::ArrayKeyExists => jit_array_key_exists as *const (),
                        Opcode::IssetIsEmptyDimObj if op.ext & 1 != 0 => {
                            jit_isset_dim::<true> as *const ()
                        }
                        Opcode::IssetIsEmptyDimObj => jit_isset_dim::<false> as *const (),
                        _ => {
                            let flags = u64::from(op.code == Opcode::FetchDimIs)
                                | (u64::from(is_list) << 1);
                            a.mov_imm64(ARG3, flags);
                            jit_fetch_dim_r as *const ()
                        }
                    };
                    a.call_abs(CALL_TMP, helper as usize);
                    a.cbz(RET0, slow);
                    if is_list {
                        if let Operand::Tmp(t) = key {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                    } else {
                        emit_consume_two_tmps(&mut a, abi, container, key, lbl_stub_drop);
                    }
                    if !direct {
                        a.load_scratch(MJ_SCR0, MJ_SCR1);
                        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::AssignDim if op.ext == 0 && op.result.is_unused() && ip + 1 < ops.len() => {
                let rhs_op = ops[ip + 1].op1;
                if let Operand::Cv(arr_cv) = op.op1
                    && (op.op2.is_unused() || is_readable_op(op.op2))
                    && is_readable_op(rhs_op)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 2);
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    a.slot_addr(ARG0, MJ_SLOTS, arr_cv);
                    if op.op2.is_unused() {
                        a.mov_imm64(ARG1, 0);
                    } else {
                        emit_operand_ptr(&mut a, op.op2, ARG1);
                    }
                    emit_operand_ptr(&mut a, rhs_op, ARG2);
                    let move_rhs = matches!(rhs_op, Operand::Tmp(_));
                    a.mov_imm64(ARG3, u64::from(move_rhs));
                    a.call_abs(CALL_TMP, jit_assign_dim as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = op.op2 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(&mut a, &mut slow_sites, ip + 2, ip + 3);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 2) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                    ip += 2;
                    a.bind(op_labels[ip - 1]);
                    continue;
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 2,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    ip += 2;
                    a.bind(op_labels[ip - 1]);
                    continue;
                }
            }

            Opcode::FeResetR => {
                if let Operand::Tmp(iter) = op.result
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && (op.jmp as usize) < ops.len()
                {
                    if mode.is_frameless() {
                        if let Some(fe_idx) = fe_iter_tmps.iter().position(|&t| t == iter) {
                            let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                            emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, iter, slow);
                            let fe_off = OFF_FE_ITERS + (fe_idx as u32) * FE_ITER_STRIDE;
                            // If this iterator slot is somehow already occupied, bail to slow.
                            a.ldr(MJ_SCR0, SP, fe_off);
                            a.cbnz(MJ_SCR0, slow);
                            emit_operand_ptr(&mut a, op.op1, ARG0);
                            a.mov_imm64(ARG1, u64::from(matches!(op.op1, Operand::Tmp(_))));
                            a.add_imm(ARG2, SP, fe_off as u16);
                            a.call_abs(CALL_TMP, jit_fe_reset_r_inline as *const () as usize);
                            a.cmp_imm(RET0, 2);
                            a.b_cond(Cond::Eq, slow);
                            a.cmp_imm(RET0, 1);
                            a.b_cond(Cond::Eq, op_labels[op.jmp as usize]);
                            a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                            a.mov_imm64(MJ_SCR1, 0);
                            a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, iter, MJ_SCR3);
                        } else {
                            emit_op_slow(
                                &mut a,
                                mode,
                                ip,
                                ip + 1,
                                &op_labels,
                                lbl_dispatch_ip,
                                lbl_exit_interp,
                                lbl_exit_frame_done,
                            );
                        }
                    } else {
                        let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, iter, slow);
                        a.mov(ARG0, MJ_VM);
                        load_fi_or_depth(&mut a, ARG1);
                        emit_operand_ptr(&mut a, op.op1, ARG2);
                        a.mov_imm64(ARG3, u64::from(matches!(op.op1, Operand::Tmp(_))));
                        a.mov_imm64(ARG4, iter as u64);
                        let first = ops
                            .get(ip + 1)
                            .filter(|fetch| {
                                fetch.code == Opcode::FeFetchR
                                    && fetch.op1 == op.result
                                    && ip + 2 < ops.len()
                            })
                            .and_then(super::abi::FirstFetch::new)
                            .map(|site| pinned_tables.pin(site));
                        a.mov_imm64(ARG5, first.map_or(0, |site| site as u64));
                        let end = op.jmp as usize;
                        if ops[end].code == Opcode::FeFree
                            && ops[end].op1 == op.result
                            && end + 1 < ops.len()
                        {
                            a.call_abs(
                                CALL_TMP,
                                jit_fe_reset_r_framed::<true> as *const () as usize,
                            );
                            a.cmp_imm(RET0, 4);
                            a.b_cond(Cond::Eq, op_labels[end + 1]);
                        } else {
                            a.call_abs(
                                CALL_TMP,
                                jit_fe_reset_r_framed::<false> as *const () as usize,
                            );
                        }
                        if first.is_some() {
                            let regular = a.label();
                            a.cmp_imm(RET0, 3);
                            a.b_cond(Cond::Ne, regular);
                            emit_fe_key_assignment(&mut a, abi, ops, ip + 1, &op_labels, None);
                            a.b(op_labels[ip + 2]);
                            a.bind(regular);
                        }
                        a.cmp_imm(RET0, 2);
                        a.b_cond(Cond::Eq, slow);
                        a.cmp_imm(RET0, 1);
                        a.b_cond(Cond::Eq, op_labels[op.jmp as usize]);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FeFetchR => {
                if let (Operand::Tmp(iter), Operand::Cv(dst) | Operand::Tmp(dst)) = (op.op1, op.op2)
                    && (op.result.is_unused() || matches!(op.result, Operand::Tmp(_)))
                    && (op.jmp as usize) < ops.len()
                {
                    if mode.is_frameless() {
                        if let Some(fe_idx) = fe_iter_tmps.iter().position(|&t| t == iter) {
                            let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                            let dtor_exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                            let fe_off = OFF_FE_ITERS + (fe_idx as u32) * FE_ITER_STRIDE;
                            emit_fe_fetch_inline(
                                &mut a,
                                abi,
                                fe_off,
                                dst,
                                matches!(op.op2, Operand::Tmp(_)),
                                op.result,
                                op_labels[op.jmp as usize],
                                slow,
                                dtor_exit,
                                lbl_stub_drop,
                            );
                            emit_fe_key_assignment(&mut a, abi, ops, ip, &op_labels, None);
                        } else {
                            emit_op_slow(
                                &mut a,
                                mode,
                                ip,
                                ip + 1,
                                &op_labels,
                                lbl_dispatch_ip,
                                lbl_exit_interp,
                                lbl_exit_frame_done,
                            );
                        }
                    } else {
                        let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                        let assignment = fe_key_assignment(ops, ip);
                        let pair = assignment.filter(|&(key, cv)| {
                            matches!(op.op2, Operand::Cv(_))
                                && key != iter
                                && key != dst
                                && key != cv
                                && cv != iter
                        });
                        a.mov(ARG0, MJ_VM);
                        load_fi_or_depth(&mut a, ARG1);
                        if let Operand::Tmp(row) = op.op2
                            && ip + 1 < ops.len()
                            && let Some(fetch) = super::abi::FirstFetch::new(op)
                            && let Some(list) = PackedList::analyze(vm, oa, scope_id, abi, ip + 1)
                            && list.source == row
                            && list.owner.is_none()
                            && list.writes.len() <= super::abi::FetchList::LIMIT
                            && !jump_targets[ip + 1..list.end].contains(&true)
                        {
                            let columns = list
                                .writes
                                .iter()
                                .map(|w| (w.index, w.tmp, w.dst))
                                .collect();
                            let plan = pinned_tables.pin(super::abi::FetchList { fetch, columns });
                            a.mov_imm64(ARG2, plan as u64);
                            a.call_abs(
                                CALL_TMP,
                                super::abi::jit_fe_fetch_list as *const () as usize,
                            );
                            a.cmp_imm(RET0, 3);
                            a.b_cond(Cond::Eq, op_labels[list.end]);
                        } else {
                            a.mov_imm64(ARG2, iter as u64);
                            a.mov_imm64(ARG3, dst as u64);
                            let next = ip + 1 + usize::from(assignment.is_some());
                            let check_leaf = ops
                                .get(next)
                                .is_some_and(|op| op.code == Opcode::InitMethodCall)
                                && inlined_leaf_calls
                                    .get(&next)
                                    .is_some_and(|leaf| leaf.max_slots <= 128);
                            let helper = if let Some((key, cv)) = pair {
                                a.mov_imm64(ARG4, key as u64);
                                a.mov_imm64(ARG5, cv as u64);
                                if check_leaf {
                                    super::abi::jit_fe_fetch_pair::<true> as *const ()
                                } else {
                                    super::abi::jit_fe_fetch_pair::<false> as *const ()
                                }
                            } else {
                                let key = match op.result {
                                    Operand::Tmp(k) => k,
                                    _ => u32::MAX,
                                };
                                a.mov_imm64(ARG4, key as u64);
                                a.mov_imm64(ARG5, u64::from(matches!(op.op2, Operand::Tmp(_))));
                                if check_leaf {
                                    jit_fe_fetch_r::<true> as *const ()
                                } else {
                                    jit_fe_fetch_r::<false> as *const ()
                                }
                            };
                            a.call_abs(CALL_TMP, helper as usize);
                            if check_leaf {
                                checked_leaf = Some((next, a.label()));
                            }
                            if pair.is_some() {
                                // The hot edge has committed both writes. A
                                // leaf miss resumes after them with its guard.
                                let bound =
                                    checked_leaf.map_or(op_labels[next], |(_, label)| label);
                                a.cbz(RET0, bound);
                            }
                            if check_leaf {
                                a.cmp_imm(RET0, 3);
                                a.b_cond(Cond::Eq, op_labels[ip + 1 + usize::from(pair.is_some())]);
                            }
                        }
                        a.cmp_imm(RET0, 1);
                        a.b_cond(Cond::Eq, op_labels[op.jmp as usize]);
                        if pair.is_some() {
                            a.b(slow);
                        } else {
                            a.cmp_imm(RET0, 2);
                            a.b_cond(Cond::Eq, slow);
                            let checked = checked_leaf.map(|(_, label)| label);
                            emit_fe_key_assignment(&mut a, abi, ops, ip, &op_labels, checked);
                        }
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::FeFree => {
                if let Operand::Tmp(iter) = op.op1 {
                    if mode.is_frameless() {
                        if let Some(fe_idx) = fe_iter_tmps.iter().position(|&t| t == iter) {
                            let fe_off = OFF_FE_ITERS + (fe_idx as u32) * FE_ITER_STRIDE;
                            emit_finish_iterator(&mut a, abi, fe_off, iter);
                        } else {
                            emit_op_slow(
                                &mut a,
                                mode,
                                ip,
                                ip + 1,
                                &op_labels,
                                lbl_dispatch_ip,
                                lbl_exit_interp,
                                lbl_exit_frame_done,
                            );
                        }
                    } else {
                        let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                        a.mov(ARG0, MJ_VM);
                        load_fi_or_depth(&mut a, ARG1);
                        a.mov_imm64(ARG2, iter as u64);
                        a.call_abs(CALL_TMP, jit_fe_free_framed as *const () as usize);
                        a.cbz(RET0, slow);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::BindStatic
                if op.ext
                    & (crate::compile::stmt::STATIC_INIT_OR_JMP
                        | crate::compile::stmt::STATIC_ASSIGN_INIT)
                    == 0
                    && let Operand::Cv(cv) = op.op1 =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, cv, slow);
                let idx = (op.ext & crate::compile::stmt::STATIC_IDX_MASK) as u64;
                let bind_ref = u64::from(op.ext & crate::compile::stmt::STATIC_BIND_REF != 0);
                if let Some((count, references)) =
                    capture_run(oa, ip, cv, idx as usize, &jump_targets)
                {
                    for offset in 1..count {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, cv + offset as u32, slow);
                    }
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(&mut a, ARG1);
                    a.slot_addr(ARG2, MJ_SLOTS, cv);
                    a.mov_imm64(ARG3, idx);
                    a.mov_imm64(ARG4, count as u64);
                    a.mov_imm64(ARG5, references);
                    let helper = if mode.is_frameless() {
                        super::abi::jit_bind_captures::<true> as *const ()
                    } else {
                        super::abi::jit_bind_captures::<false> as *const ()
                    };
                    a.call_abs(CALL_TMP, helper as usize);
                    a.cbz(RET0, slow);
                    bind_fused_interior(
                        &mut a,
                        mode,
                        &mut slow_sites,
                        &op_labels,
                        ip + 1..ip + count,
                    );
                    ip += count;
                    continue;
                }
                if mode.is_frameless() {
                    a.mov(ARG0, MJ_VM);
                    a.mov_imm64(ARG1, idx);
                    a.slot_addr(ARG2, MJ_SLOTS, cv);
                    a.mov_imm64(ARG3, bind_ref);
                    a.call_abs(CALL_TMP, jit_bind_static_frameless as *const () as usize);
                } else {
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(&mut a, ARG1);
                    a.mov_imm64(ARG2, idx);
                    a.slot_addr(ARG3, MJ_SLOTS, cv);
                    a.mov_imm64(ARG4, bind_ref);
                    a.call_abs(CALL_TMP, jit_bind_static_closure as *const () as usize);
                }
                a.cbz(RET0, slow);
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
                a.mov_imm64(ARG0, Rc::as_ptr(&ce) as u64);
                a.slot_addr(ARG1, MJ_SLOTS, dst);
                a.call_abs(CALL_TMP, jit_new_plain_obj as *const () as usize);
                a.cbz(RET0, slow);
                a.b(op_labels[op.jmp as usize]);
                ip += 1;
            }

            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && is_readable_op(op.op2)
                {
                    let fuse_branch = op.ext == FUSE_NEXT_BRANCH
                        && ops.get(ip + 1).is_some_and(|b| {
                            matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                                && b.op1 == op.result
                                && (b.jmp as usize) < ops.len()
                                && (b.jmp as usize) > ip + 1
                        });
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !fuse_branch && op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(s1) = op.op1 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, s1, slow);
                    }
                    if let Operand::Tmp(s2) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, s2, slow);
                    }

                    let lbl_eq = a.label();
                    let lbl_ne = a.label();
                    // Against [] identity depends only on the live element count.
                    // A CV may hold a reference. Consuming a temporary must
                    // leave another array owner to retain its elements.
                    if let (value, Operand::Const(k)) | (Operand::Const(k), value) =
                        (op.op1, op.op2)
                        && matches!(&literals[k as usize], Zval::Arr(arr) if arr.is_empty())
                        && matches!(value, Operand::Cv(_) | Operand::Tmp(_))
                    {
                        emit_operand_ptr(&mut a, value, ARG0);
                        a.mov_imm64(ARG1, u64::from(matches!(value, Operand::Tmp(_))));
                        a.call_abs(
                            CALL_TMP,
                            super::abi::jit_empty_array_identity as *const () as usize,
                        );
                        a.cmp_imm(RET0, 2);
                        a.b_cond(Cond::Eq, slow);
                        a.cbnz(RET0, lbl_eq);
                        a.b(lbl_ne);
                    } else {
                        emit_strict_identity(
                            &mut a, abi, literals, op.op1, op.op2, lbl_eq, lbl_ne, slow,
                        );
                    }

                    let invert = op.code == Opcode::IsNotIdentical;
                    if fuse_branch {
                        let branch = &ops[ip + 1];
                        let target = branch.jmp as usize;
                        let jump_on_eq = (branch.code == Opcode::JmpNz) ^ invert;
                        let lbl_done = a.label();
                        a.bind(lbl_eq);
                        emit_consume_two_tmps(&mut a, abi, op.op1, op.op2, lbl_stub_drop);
                        if jump_on_eq {
                            a.b(op_labels[target]);
                        } else {
                            a.b(lbl_done);
                        }
                        a.bind(lbl_ne);
                        emit_consume_two_tmps(&mut a, abi, op.op1, op.op2, lbl_stub_drop);
                        if !jump_on_eq {
                            a.b(op_labels[target]);
                        }
                        a.bind(lbl_done);
                        slow_sites.push(SlowSite::resume(op_labels[ip + 1], ip + 1));
                        ip += 2;
                        continue;
                    } else {
                        let lbl_done = a.label();
                        a.bind(lbl_eq);
                        emit_consume_two_tmps(&mut a, abi, op.op1, op.op2, lbl_stub_drop);
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, !invert);
                        a.b(lbl_done);
                        a.bind(lbl_ne);
                        emit_consume_two_tmps(&mut a, abi, op.op1, op.op2, lbl_stub_drop);
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, invert);
                        a.bind(lbl_done);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::IsSmaller | Opcode::IsSmallerOrEqual | Opcode::IsEqual | Opcode::IsNotEqual => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && is_readable_op(op.op2)
                {
                    let fuse_branch = op.ext == FUSE_NEXT_BRANCH
                        && ops.get(ip + 1).is_some_and(|b| {
                            matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                                && b.op1 == op.result
                                && (b.jmp as usize) < ops.len()
                                && (b.jmp as usize) > ip + 1
                        });
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !fuse_branch && op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let yes = a.label();
                    let no = a.label();
                    emit_loose_comparison(&mut a, abi, literals, op, yes, no, slow);
                    // A numeric literal rules out string pairs. On either
                    // success edge the other operand needs no drop.
                    let numeric_tmp = match (op.op1, op.op2) {
                        (Operand::Tmp(t), Operand::Const(i))
                        | (Operand::Const(i), Operand::Tmp(t))
                            if matches!(literals[i as usize], Zval::Long(_) | Zval::Double(_)) =>
                        {
                            Some(t)
                        }
                        _ => None,
                    };
                    let done = a.label();
                    for (label, value) in [(no, false), (yes, true)] {
                        a.bind(label);
                        if let Some(t) = numeric_tmp {
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        } else {
                            emit_consume_two_tmps(&mut a, abi, op.op1, op.op2, lbl_stub_drop);
                        }
                        if fuse_branch {
                            let branch = &ops[ip + 1];
                            if value == (branch.code == Opcode::JmpNz) {
                                a.b(op_labels[branch.jmp as usize]);
                                continue;
                            }
                        } else {
                            emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, value);
                        }
                        if !value {
                            a.b(done);
                        }
                    }
                    a.bind(done);
                    if fuse_branch {
                        bind_fused_interior(
                            &mut a,
                            mode,
                            &mut slow_sites,
                            &op_labels,
                            ip + 1..ip + 2,
                        );
                        ip += 2;
                        continue;
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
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
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && is_readable_op(op.op2)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let float_kind = match op.code {
                        Opcode::Add => Some(0u64),
                        Opcode::Sub => Some(1u64),
                        Opcode::Mul => Some(2u64),
                        _ => None,
                    };
                    let lbl_num_fallback = if float_kind.is_some() {
                        a.label()
                    } else {
                        slow
                    };
                    let lbl_arith_done = a.label();
                    emit_load_long_or_slow(
                        &mut a,
                        abi,
                        literals,
                        op.op1,
                        MJ_SCR0,
                        MJ_SCR3,
                        lbl_num_fallback,
                    );
                    emit_load_long_or_slow(
                        &mut a,
                        abi,
                        literals,
                        op.op2,
                        MJ_SCR1,
                        MJ_SCR3,
                        lbl_num_fallback,
                    );
                    match op.code {
                        Opcode::Add => {
                            a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            a.b_cond(Cond::Vs, lbl_num_fallback);
                        }
                        Opcode::Sub => {
                            a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            a.b_cond(Cond::Vs, lbl_num_fallback);
                        }
                        Opcode::Mul => {
                            a.mul_checked(
                                MJ_SCR2,
                                MJ_SCR0,
                                MJ_SCR1,
                                MJ_SCR3,
                                MJ_SCR4,
                                MJ_SCR5,
                                lbl_num_fallback,
                            );
                        }
                        Opcode::Mod => {
                            a.smod_checked(MJ_SCR0, MJ_SCR0, MJ_SCR1, MJ_SCR2, lbl_num_fallback);
                            a.mov(MJ_SCR2, MJ_SCR0);
                        }
                        Opcode::Sl | Opcode::Sr => {
                            // Native shifts mask the count. Leave negative and
                            // oversized counts to PHP's shift handler.
                            a.cmp_imm(MJ_SCR1, 64);
                            a.b_cond(Cond::Hs, slow);
                            if op.code == Opcode::Sl {
                                a.lslv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            } else {
                                a.asrv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            }
                        }
                        Opcode::BwAnd => a.and(MJ_SCR2, MJ_SCR0, MJ_SCR1),
                        Opcode::BwOr => a.orr(MJ_SCR2, MJ_SCR0, MJ_SCR1),
                        _ => a.eor(MJ_SCR2, MJ_SCR0, MJ_SCR1),
                    }
                    if let Operand::Tmp(t) = op.op1
                        && t != dst
                    {
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                    }
                    if let Operand::Tmp(t) = op.op2
                        && t != dst
                    {
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                    }
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
                    if let Some(fk) = float_kind {
                        a.b(lbl_arith_done);
                        a.bind(lbl_num_fallback);
                        emit_operand_ptr(&mut a, op.op1, ARG0);
                        emit_operand_ptr(&mut a, op.op2, ARG1);
                        a.mov_imm64(ARG2, fk);
                        // The destination is scalar or reuses a consumed
                        // temporary. The helper can publish directly into it.
                        a.slot_addr(ARG3, MJ_SLOTS, dst);
                        let operands = u64::from(matches!(op.op1, Operand::Cv(_)))
                            | (u64::from(matches!(op.op2, Operand::Cv(_))) << 1)
                            | (u64::from(matches!(op.op1, Operand::Tmp(_))) << 2)
                            | (u64::from(matches!(op.op2, Operand::Tmp(_))) << 3)
                            | (u64::from(
                                op.code == Opcode::Add && fresh_array_lhs(ops, ip, &jump_targets),
                            ) << 4);
                        a.mov_imm64(ARG4, operands);
                        a.mov(ARG5, MJ_VM);
                        a.call_abs(CALL_TMP, jit_binary_arith as *const () as usize);
                        a.cbz(RET0, slow);
                        if op.code == Opcode::Add {
                            let exit = make_dtor_exit(&mut a, &mut slow_sites, ip + 1);
                            a.cmp_imm(RET0, 2);
                            a.b_cond(Cond::Eq, exit);
                        }
                        if let Operand::Tmp(t) = op.op1
                            && t != dst
                        {
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        if let Operand::Tmp(t) = op.op2
                            && t != dst
                        {
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        a.bind(lbl_arith_done);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                if let Operand::Cv(cv) = op.op1 {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if let Operand::Tmp(dst) = op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let check_ref = op.result.is_unused().then(|| a.label());
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
                    a.b_cond(Cond::Ne, check_ref.unwrap_or(slow));
                    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                    let is_inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
                    if is_inc {
                        a.adds_imm(MJ_SCR1, MJ_SCR0, 1);
                    } else {
                        a.subs_imm(MJ_SCR1, MJ_SCR0, 1);
                    }
                    a.b_cond(Cond::Vs, slow);
                    a.mov_imm64(MJ_SCR2, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR2, MJ_SCR1, MJ_SLOTS, cv, MJ_SCR3);
                    if let Operand::Tmp(dst) = op.result {
                        let res = if matches!(op.code, Opcode::PostInc | Opcode::PostDec) {
                            MJ_SCR0
                        } else {
                            MJ_SCR1
                        };
                        a.stp_slot(MJ_SCR2, res, MJ_SLOTS, dst, MJ_SCR3);
                    }
                    if let Some(check_ref) = check_ref {
                        let done = a.label();
                        a.b(done);
                        a.bind(check_ref);
                        a.slot_addr(ARG0, MJ_SLOTS, cv);
                        a.mov_imm64(ARG1, if is_inc { 1 } else { u64::MAX });
                        a.call_abs(CALL_TMP, jit_step_ref_long as *const () as usize);
                        a.cbz(RET0, slow);
                        a.bind(done);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::AssignOp
                if op.ext == Opcode::Concat as u32
                    && op.result.is_unused()
                    && let Operand::Cv(cv) = op.op1
                    && match op.op2 {
                        Operand::Cv(i) | Operand::Tmp(i) => i != cv,
                        Operand::Const(i) => matches!(literals[i as usize], Zval::Str(_)),
                        _ => false,
                    } =>
            {
                // CVs and temporaries share the slot array. Keep self-append
                // on the normal path so the helper can borrow distinct slots.
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                // References and conversions should go straight to the VM.
                for operand in [op.op1, op.op2] {
                    if let Operand::Cv(i) | Operand::Tmp(i) = operand {
                        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, i, MJ_SCR3);
                        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                        a.b_cond(Cond::Hs, slow);
                    }
                }
                a.slot_addr(ARG0, MJ_SLOTS, cv);
                emit_operand_ptr(&mut a, op.op2, ARG1);
                let helper = if matches!(op.op2, Operand::Tmp(_)) {
                    jit_append_string_tmp as *const ()
                } else {
                    jit_append_string as *const ()
                };
                a.call_abs(CALL_TMP, helper as usize);
                a.cbz(RET0, slow);
                ip += 1;
            }

            Opcode::AssignOp
                if op.result.is_unused()
                    && (op.ext == Opcode::Add as u32 || op.ext == Opcode::Sub as u32)
                    && let Operand::Cv(cv) = op.op1
                    && is_readable_op(op.op2) =>
            {
                let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
                a.b_cond(Cond::Ne, slow);
                emit_load_long_or_slow(&mut a, abi, literals, op.op2, MJ_SCR1, MJ_SCR3, slow);
                a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                if op.ext == Opcode::Add as u32 {
                    a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                } else {
                    a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                }
                a.b_cond(Cond::Vs, slow);
                if let Operand::Tmp(t) = op.op2 {
                    emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                }
                a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, cv, MJ_SCR3);
                ip += 1;
            }

            Opcode::Strlen => {
                if let Operand::Tmp(dst) = op.result
                    && let Operand::Cv(src) | Operand::Tmp(src) = op.op1
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if src != dst {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                    a.b_cond(Cond::Hs, slow);
                    a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
                    a.ldr_w(MJ_SCR2, MJ_SCR1, 16);
                    if let Operand::Tmp(t) = op.op1 {
                        a.str(MJ_SCR2, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        if t != dst {
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        a.ldr(MJ_SCR2, SP, OFF_SCRATCH_ZVAL);
                    }
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Concat => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && is_readable_op(op.op2)
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                    emit_operand_ptr(&mut a, op.op1, ARG0);
                    emit_operand_ptr(&mut a, op.op2, ARG1);
                    a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_concat_zvals as *const () as usize);
                    a.cbz(RET0, slow);
                    emit_consume_two_tmps(&mut a, abi, op.op1, op.op2, lbl_stub_drop);
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::InstanceOf => {
                let mut unresolved = None;
                let cached_ce_id = oa.cached_class(ip).map(|ce| ce.id).or_else(|| {
                    if op.op2.is_unused() {
                        // The compiled scope is guarded at entry. Late static
                        // binding still depends on the actual called class.
                        return match op.ext {
                            fetch_class::SELF => scope_id,
                            fetch_class::PARENT => {
                                crate::class::query_class_by_id(scope_id?, |ce| {
                                    ce.parent.as_ref().map(|parent| parent.id)
                                })
                                .flatten()
                            }
                            _ => None,
                        };
                    }
                    if let Operand::Const(ci) = op.op2
                        && let Some(Zval::Str(cname)) = literals.get(ci as usize)
                    {
                        let b = cname.as_bytes();
                        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                        let key = trimmed.to_ascii_lowercase();
                        if let Some(ce) = vm.classes.get(key.as_slice())
                            && !vm.linking.contains_key(key.as_slice())
                        {
                            return Some(ce.id);
                        }
                        // Resolving a lazy internal definition can link its
                        // dependencies. Leave that work to the VM.
                        if !crate::builtins::classes::is_builtin_class(vm, &key) {
                            unresolved = Some(key);
                        }
                        None
                    } else {
                        None
                    }
                });
                if let Operand::Tmp(dst) = op.result
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                {
                    let src = match op.op1 {
                        Operand::Cv(i) | Operand::Tmp(i) => i,
                        _ => unreachable!(),
                    };
                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                        matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                            && b.op1 == op.result
                            && (b.jmp as usize) < ops.len()
                            && (b.jmp as usize) > ip + 1
                    });
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !fuse_branch && op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, t, slow);
                    }
                    let lbl_true = a.label();
                    let lbl_false = a.label();
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                    a.b_cond(Cond::Eq, slow);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, lbl_false);
                    if let Some(target_ce) = cached_ce_id {
                        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
                        a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
                        a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                        a.cmp_class(MJ_SCR2, target_ce, MJ_SCR3);
                        a.b_cond(Cond::Eq, lbl_true);
                        emit_subtype_check(
                            &mut a,
                            abi,
                            MJ_SCR1,
                            MJ_SCR2,
                            target_ce,
                            &mut pinned_tables,
                        );
                        a.cbnz(RET0, lbl_true);
                    } else if let Some(key) = unresolved {
                        let name = {
                            let _pause = crate::mem::pause();
                            pinned_tables.pin(crate::zval::ZStr::from_slice(&key))
                        };
                        let check = if matches!(op.op1, Operand::Tmp(_)) {
                            super::abi::jit_instanceof_literal::<true> as *const ()
                        } else {
                            super::abi::jit_instanceof_literal::<false> as *const ()
                        };
                        a.mov(ARG0, MJ_VM);
                        a.slot_addr(ARG1, MJ_SLOTS, src);
                        a.mov_imm64(ARG2, name as u64);
                        a.call_abs(CALL_TMP, check as usize);
                        a.cmp_imm(RET0, 2);
                        a.b_cond(Cond::Eq, slow);
                        a.cbnz(RET0, lbl_true);
                    } else if matches!(op.op2, Operand::Cv(_)) {
                        a.ldr_slot_payload(ARG1, MJ_SLOTS, src, MJ_SCR3);
                        a.mov(ARG0, MJ_VM);
                        emit_operand_ptr(&mut a, op.op2, ARG2);
                        a.call_abs(CALL_TMP, jit_instanceof_dynamic as *const () as usize);
                        a.cmp_imm(RET0, 2);
                        a.b_cond(Cond::Eq, slow);
                        a.cbnz(RET0, lbl_true);
                    } else if op.op2.is_unused() && (op.ext & 0xff) == fetch_class::STATIC {
                        emit_called_class(&mut a, abi, mode, scope_id, slow);
                        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR4);
                        a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
                        a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                        a.cmp_w(MJ_SCR2, MJ_SCR3);
                        a.b_cond(Cond::Eq, lbl_true);
                        a.mov(ARG0, MJ_SCR1);
                        a.mov(ARG1, MJ_SCR3);
                        a.call_abs(CALL_TMP, jit_instanceof_ce as *const () as usize);
                        a.cbnz(RET0, lbl_true);
                    } else {
                        a.b(slow);
                    }
                    if fuse_branch {
                        let branch = &ops[ip + 1];
                        let target = branch.jmp as usize;
                        let lbl_done = a.label();
                        a.bind(lbl_false);
                        if let Operand::Tmp(t) = op.op1 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        if branch.code == Opcode::JmpZ {
                            a.b(op_labels[target]);
                        } else {
                            a.b(lbl_done);
                        }
                        a.bind(lbl_true);
                        if let Operand::Tmp(t) = op.op1 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        if branch.code == Opcode::JmpNz {
                            a.b(op_labels[target]);
                        }
                        a.bind(lbl_done);
                        bind_fused_interior(
                            &mut a,
                            mode,
                            &mut slow_sites,
                            &op_labels,
                            ip + 1..ip + 2,
                        );
                        ip += 2;
                        continue;
                    } else {
                        let lbl_done = a.label();
                        a.bind(lbl_false);
                        if let Operand::Tmp(t) = op.op1 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, false);
                        a.b(lbl_done);
                        a.bind(lbl_true);
                        if let Operand::Tmp(t) = op.op1 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
                        a.bind(lbl_done);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::CaseStrict | Opcode::Case => {
                if mode.is_frameless()
                    && op.code == Opcode::CaseStrict
                    && oa.case_dispatch.has_site(ip)
                    && let Some(end) = emit_string_match(
                        &mut a,
                        abi,
                        oa,
                        ip,
                        &jump_targets,
                        &op_labels,
                        &mut slow_sites,
                    )
                {
                    bind_fused_interior(&mut a, mode, &mut slow_sites, &op_labels, ip + 1..end);
                    ip = end;
                    continue;
                }
                // 1. Multi-arm jump table (`CaseDispatch`) in Framed mode
                if op.code == Opcode::CaseStrict
                    && !mode.is_frameless()
                    && oa.case_dispatch.has_site(ip)
                    && ip + 1 < ops.len()
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    emit_load_operand_tag(&mut a, literals, op.op1, MJ_SCR0, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                    a.b_cond(Cond::Eq, slow);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    a.mov_imm64(ARG0, (oa as *const OpArray) as u64);
                    a.mov_imm64(ARG1, ip as u64);
                    emit_operand_ptr(&mut a, op.op1, ARG2);
                    a.call_abs(CALL_TMP, jit_case_dispatch as *const () as usize);
                    a.mov_imm64(MJ_SCR3, usize::MAX as u64);
                    a.cmp(RET0, MJ_SCR3);
                    a.b_cond(Cond::Eq, slow);
                    a.b(lbl_dispatch_ip);
                    ip += 1;
                } else if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && is_readable_op(op.op2)
                {
                    // 2. Single-arm `CaseStrict` (strict `===`, e.g. `match (true)` in Laravel!)
                    //    or `Case` (loose `==` when both operands share scalar/string type, e.g. WordPress `switch`!).
                    //    Note: `Case` / `CaseStrict` RETAINS `op.op1` (subject) and ONLY consumes `op.op2` if Tmp!
                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                        b.code == Opcode::JmpNz
                            && b.op1 == op.result
                            && (b.jmp as usize) < ops.len()
                            && (b.jmp as usize) > ip + 1
                    });
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !fuse_branch && op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(s2) = op.op2 {
                        emit_guard_safe_overwrite_or_str(&mut a, abi, MJ_SLOTS, s2, slow);
                    }
                    let lbl_eq = a.label();
                    let lbl_ne = a.label();
                    if op.code == Opcode::CaseStrict {
                        emit_strict_identity(
                            &mut a, abi, literals, op.op1, op.op2, lbl_eq, lbl_ne, slow,
                        );
                    } else {
                        emit_loose_comparison(&mut a, abi, literals, op, lbl_eq, lbl_ne, slow);
                    }
                    if fuse_branch {
                        let target = ops[ip + 1].jmp as usize;
                        let lbl_done = a.label();
                        a.bind(lbl_eq);
                        if let Operand::Tmp(t) = op.op2 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        a.b(op_labels[target]);
                        a.bind(lbl_ne);
                        if let Operand::Tmp(t) = op.op2 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        a.bind(lbl_done);
                        bind_fused_interior(
                            &mut a,
                            mode,
                            &mut slow_sites,
                            &op_labels,
                            ip + 1..ip + 2,
                        );
                        ip += 2;
                        continue;
                    } else {
                        let lbl_done = a.label();
                        a.bind(lbl_eq);
                        if let Operand::Tmp(t) = op.op2 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, true);
                        a.b(lbl_done);
                        a.bind(lbl_ne);
                        if let Operand::Tmp(t) = op.op2 {
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                        }
                        emit_store_bool_const(&mut a, abi, MJ_SLOTS, dst, false);
                        a.bind(lbl_done);
                        ip += 1;
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    ip += 1;
                }
            }

            Opcode::Coalesce | Opcode::JmpSet
                if (op.jmp as usize) > ip && (op.jmp as usize) < ops.len() =>
            {
                if let Operand::Tmp(dst) = op.result
                    && let Operand::Cv(src) | Operand::Tmp(src) = op.op1
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    let fallback = a.label();
                    if op.code == Opcode::JmpSet {
                        // Unlike ??, ?: must warn on an undefined local.
                        let taken = a.label();
                        emit_slot_truth_branch(&mut a, abi, src, None, taken, fallback, slow);
                        a.bind(taken);
                    } else {
                        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                        a.b_cond(Cond::Eq, slow);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, fallback);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, fallback);
                    }
                    // Forward the original value, including a reused TMP slot.
                    if op.op1 != op.result {
                        emit_read_owned_value(
                            &mut a,
                            abi,
                            literals,
                            op.op1,
                            RET0,
                            RET1,
                            lbl_stub_clone,
                        );
                        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                    }
                    a.b(op_labels[op.jmp as usize]);
                    a.bind(fallback);
                    if let Operand::Tmp(t) = op.op1 {
                        if op.code == Opcode::JmpSet {
                            // Both "" and "0" are false and can own storage.
                            emit_drop_slot_already_guarded(&mut a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        }
                        emit_store_undef(&mut a, abi, MJ_SLOTS, t);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::VerifyReturnType => {
                let fuse_ret = can_inline_return
                    && ops
                        .get(ip + 1)
                        .is_some_and(|r| r.code == Opcode::Return && r.op1 == op.result);
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && let Some(ret_ty) = func.ret_type.as_ref()
                {
                    let slow = make_slow(&mut a, &mut slow_sites, ip, ip + 1);
                    if !fuse_ret && op.op1 != op.result {
                        emit_guard_scalar_slot(&mut a, abi, MJ_SLOTS, dst, slow);
                    }
                    // Check a referenced CV only on a failed native type
                    // guard. A successful copy leaves the alias in the frame.
                    let ref_return = (fuse_ret
                        && matches!(op.op1, Operand::Cv(_))
                        && ret_ty.mask & mask::ANY != 0
                        && !ret_ty.has_classes())
                    .then(|| a.label());
                    let type_miss = ref_return.unwrap_or(slow);
                    if ret_ty.mask & mask::STATIC != 0
                        && ret_ty.mask & mask::CALLABLE == 0
                        && ret_ty.classes.is_empty()
                        && (!mode.is_frameless() || (!func.is_static() && !func.is_closure()))
                        && let Operand::Tmp(slot) | Operand::Cv(slot) = op.op1
                    {
                        emit_guard_static_return(&mut a, abi, mode, slot, ret_ty, slow);
                    } else {
                        emit_guard_typed_operand(
                            &mut a,
                            abi,
                            literals,
                            op.op1,
                            ret_ty,
                            (
                                oa.ret_ce_cache.get(),
                                resolve_single_type_class_id(vm, scope_id, ret_ty),
                            ),
                            type_miss,
                            &mut pinned_tables,
                        );
                    }
                    if fuse_ret {
                        emit_inline_return_operand(
                            &mut a,
                            abi,
                            literals,
                            ReturnOperand::Verified(op.op1, return_tail(ip + 1)),
                            slow,
                            lbl_stub_clone,
                            lbl_exit_return,
                        );
                        if let Some(miss) = ref_return {
                            a.bind(miss);
                            emit_operand_ptr(&mut a, op.op1, ARG0);
                            a.mov_imm64(ARG1, ret_ty.mask as u64);
                            load_out_ret(&mut a, ARG2);
                            a.call_abs(
                                CALL_TMP,
                                super::abi::jit_return_reference as *const () as usize,
                            );
                            a.cbz(RET0, slow);
                            a.b(lbl_exit_return);
                        }
                        ip += 2;
                        a.bind(op_labels[ip - 1]);
                        emit_op_slow(
                            &mut a,
                            mode,
                            ip - 1,
                            ip,
                            &op_labels,
                            lbl_dispatch_ip,
                            lbl_exit_interp,
                            lbl_exit_frame_done,
                        );
                        continue;
                    } else if op.op1 != op.result {
                        emit_read_owned_value(
                            &mut a,
                            abi,
                            literals,
                            op.op1,
                            RET0,
                            RET1,
                            lbl_stub_clone,
                        );
                        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                    }
                } else {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
                ip += 1;
            }

            Opcode::Return if can_inline_return => {
                let ctor_null_ret = op.op1.is_unused()
                    || matches!(op.op1, Operand::Const(i) if matches!(literals[i as usize], Zval::Null));
                if func.flags & acc::CTOR != 0 && ctor_null_ret {
                    load_out_ret(&mut a, MJ_SCR3);
                    a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
                    a.b(lbl_exit_return);
                } else if func.flags & acc::CTOR != 0 {
                    emit_op_slow(
                        &mut a,
                        mode,
                        ip,
                        ip + 1,
                        &op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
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
                                ReturnOperand::Plain(op1, return_tail(ip)),
                                slow,
                                lbl_stub_clone,
                                lbl_exit_return,
                            );
                        }
                        _ => {
                            emit_op_slow(
                                &mut a,
                                mode,
                                ip,
                                ip + 1,
                                &op_labels,
                                lbl_dispatch_ip,
                                lbl_exit_interp,
                                lbl_exit_frame_done,
                            );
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

    // Fallthrough past end of ops
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    if mode.is_frameless() {
        load_out_ret(&mut a, MJ_SCR3);
        a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
        a.b(lbl_exit_return);
    } else {
        a.mov_imm64(RET0, ops.len() as u64);
        a.b(lbl_exit_interp);
    }

    // ---- Out-of-line Slow-Path Stubs ---------------------------------------
    let mut resume = None;
    for site in &slow_sites {
        a.bind(site.label);
        #[cfg(feature = "jit-profile")]
        a.region("slow", Some(site.ip));
        if mode.is_frameless() {
            a.mov_imm64(ARG2, site.ip as u64);
            a.b(lbl_dispatch_ip);
            continue;
        }
        if matches!(site.action, SlowAction::Exit) {
            a.mov_imm64(RET0, site.ip as u64);
            a.b(lbl_exit_interp);
            continue;
        }
        let (handler, next) = if let Some(handler) = framed_handler(ops, site.ip) {
            handler
        } else if let SlowAction::Execute { expected_next } = site.action {
            (jit_exec_op_slow as *const () as usize, expected_next)
        } else {
            // Only interpreter re-entry reaches a fused interior. Share a
            // generic bridge and dispatch its actual next IP through the table.
            a.mov_imm64(ARG2, site.ip as u64);
            let label = *resume.get_or_insert_with(|| a.label());
            a.b(label);
            continue;
        };
        emit_framed_handler(
            &mut a,
            handler,
            site.ip,
            next,
            &op_labels,
            lbl_dispatch_ip,
            lbl_exit_interp,
            lbl_exit_frame_done,
        );
    }
    if let Some(label) = resume {
        a.bind(label);
        #[cfg(feature = "jit-profile")]
        a.region("slow", None);
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(&mut a, ARG1);
        a.call_abs(CALL_TMP, jit_exec_op_slow as *const () as usize);
        a.cbz(RET1, lbl_dispatch_ip);
        a.cmp_imm(RET1, 2);
        a.b_cond(Cond::Eq, lbl_exit_frame_done);
        a.b(lbl_exit_interp);
    }

    // Every materialized parent has the same shadow-link layout. Keep
    // child release and recovery out of the individual call sequences.
    a.bind(lbl_resume_parent);
    if mode.is_frameless() && has_native_calls {
        #[cfg(feature = "jit-profile")]
        a.region("slow", None);
        // AArch64 keeps the child status in X0 until recovery.
        #[cfg(target_arch = "aarch64")]
        a.mov(ARG1, RET0);
        #[cfg(target_arch = "x86_64")]
        a.ldr(ARG1, SP, OFF_ARGV + 8);
        a.mov(ARG0, MJ_VM);
        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
        a.add_imm(ARG3, SP, OFF_FL_LINK as u16);
        a.ldr(ARG4, SP, OFF_CALLEE_SLOTS);
        a.ldr(ARG5, SP, OFF_ARGV);
        a.call_abs(
            CALL_TMP,
            jit_resume_materialized_parent as *const () as usize,
        );
        a.mov_imm64(MJ_SCR1, METHOD_EXIT_RETURN as u64);
        a.cmp(RET0, MJ_SCR1);
        a.b_cond(Cond::Eq, lbl_exit_return_no_cleanup);
        a.b(lbl_exit_frame_done_no_cleanup);
    }

    // A framed dispatch receives the next IP in RET0. Frameless exits
    // supply the exact resume IP in ARG2 and share one materialization
    // packet builder. Keep ARG2 live until the bridge call on both ABIs.
    a.bind(lbl_dispatch_ip);
    if let EmitMode::Frameless {
        meta_ptr,
        num_fe_iters,
        ..
    } = mode
    {
        #[cfg(feature = "jit-profile")]
        a.region("slow", None);
        if !has_native_calls {
            emit_materialize_packet(&mut a, num_fe_iters);
        }
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, meta_ptr as u64);
        a.add_imm(ARG3, SP, OFF_PARENT_MAT_PKT as u16);
        a.call_abs(CALL_TMP, jit_frameless_materialize as *const () as usize);
        a.mov_imm64(MJ_SCR3, METHOD_EXIT_RETURN as u64);
        a.cmp(RET0, MJ_SCR3);
        a.b_cond(Cond::Eq, lbl_exit_return_no_cleanup);
        a.b(lbl_exit_frame_done_no_cleanup);
    } else {
        #[cfg(feature = "jit-profile")]
        a.region("dispatch", None);
        a.mov_imm64(MJ_SCR3, framed_meta_ptr as u64);
        a.ldr(MJ_SCR1, MJ_SCR3, 16);
        a.cmp(RET0, MJ_SCR1);
        a.b_cond(Cond::Hs, lbl_exit_interp);
        a.ldr(MJ_SCR4, MJ_SCR3, 8);
        a.ldr_w_indexed(MJ_SCR4, MJ_SCR4, RET0);
        a.ldr(MJ_SCR1, MJ_SCR3, 0);
        a.add(MJ_SCR1, MJ_SCR1, MJ_SCR4);
        a.br(MJ_SCR1);
    }

    #[cfg(target_arch = "aarch64")]
    if let Some(store) = scalar_ref_store {
        a.bind(store);
        emit_scalar_ref_store(&mut a, abi, vm);
    }

    #[cfg(target_arch = "x86_64")]
    emit_refcount_stubs(
        &mut a,
        abi,
        mode.is_frameless(),
        lbl_stub_clone,
        lbl_stub_drop,
    );

    // ---- Exit Epilogues ----------------------------------------------------
    a.bind(lbl_exit_return);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    if let EmitMode::Frameless {
        meta_ptr,
        num_slots,
        num_fe_iters,
    } = mode
    {
        for k in 0..num_fe_iters {
            let fe_off = OFF_FE_ITERS + (k as u32) * FE_ITER_STRIDE;
            let lbl_fe_skip = a.label();
            a.ldr(MJ_SCR0, SP, fe_off);
            a.cbz(MJ_SCR0, lbl_fe_skip);
            a.add_imm(ARG0, SP, fe_off as u16);
            a.call_abs(CALL_TMP, jit_fe_free_inline as *const () as usize);
            a.bind(lbl_fe_skip);
        }
        #[cfg(target_arch = "aarch64")]
        {
            // The last child has returned. Reuse its saved stack position
            // for the metadata across any releases in the common epilogue.
            let stubs = method_stubs(vm, true)?;
            let returns = stubs.frameless_return.as_ref()?;
            a.mov_imm64(Reg::X28, meta_ptr as u64);
            if let Some(&entry) = returns.short.get(num_slots as usize) {
                // Enter the last N steps. Bias the base so the first load
                // addresses slot zero and the last always addresses N - 1.
                if num_slots != 0 {
                    a.sub_imm(MJ_THIS, MJ_SLOTS, (SHORT_SLOTS - num_slots as u16) * 16);
                }
                a.tail_call_abs(entry);
            } else {
                a.mov_imm64(MJ_THIS_PROPS, num_slots as u64);
                a.tail_call_abs(returns.long);
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            emit_frameless_slot_cleanup(
                &mut a,
                abi,
                Some(num_slots),
                lbl_stub_drop,
                lbl_exit_frame_done_no_cleanup,
            );
            a.mov_imm64(MJ_SCR3, meta_ptr as u64);
            emit_return_score(&mut a, MJ_SCR3, lbl_exit_return_no_cleanup);
        }
    }
    a.bind(lbl_exit_return_no_cleanup);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    a.mov_imm64(RET0, METHOD_EXIT_RETURN as u64);
    // Interpreter exits already carry the resume IP in RET0.
    a.bind(lbl_exit_interp);
    a.mov(RET1, MJ_TIMEOUT);
    a.emit_func_epilogue(frame_size);

    a.bind(lbl_exit_frame_done);
    #[cfg(feature = "jit-profile")]
    a.region("unwind", None);
    if let EmitMode::Frameless {
        num_slots,
        num_fe_iters,
        ..
    } = mode
    {
        for k in 0..num_fe_iters {
            let fe_off = OFF_FE_ITERS + (k as u32) * FE_ITER_STRIDE;
            let lbl_fe_skip = a.label();
            a.ldr(MJ_SCR0, SP, fe_off);
            a.cbz(MJ_SCR0, lbl_fe_skip);
            a.add_imm(ARG0, SP, fe_off as u16);
            a.call_abs(CALL_TMP, jit_fe_free_inline as *const () as usize);
            a.bind(lbl_fe_skip);
        }
        a.mov(ARG0, MJ_VM);
        a.mov(ARG1, MJ_SLOTS);
        a.mov_imm64(ARG2, num_slots as u64);
        a.call_abs(CALL_TMP, jit_reset_frameless_slots as *const () as usize);
    }
    a.bind(lbl_exit_frame_done_no_cleanup);
    a.mov_imm64(RET0, METHOD_EXIT_FRAME_DONE as u64);
    a.b(lbl_exit_interp);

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
    Some((
        code,
        offsets,
        pinned_consts,
        pinned_tables,
        pinned_names,
        cold_sites,
    ))
}

/// The release bridge drains destructors only in framed code. Keep separate
/// sets for the two modes, including truth tests that consume a temporary.
#[cfg(target_arch = "aarch64")]
pub(super) struct MethodStubs {
    retain: usize,
    release: usize,
    truth: [usize; 2],
    method_lookup: usize,
    frameless_return: Option<ReturnStubs>,
}

// Keep one unrolled group per request, shared by all small methods.
#[cfg(target_arch = "aarch64")]
const SHORT_SLOTS: u16 = 8;

#[cfg(target_arch = "aarch64")]
struct ReturnStubs {
    long: usize,
    short: [usize; SHORT_SLOTS as usize + 1],
}

#[cfg(target_arch = "aarch64")]
fn method_stubs<'a>(vm: &'a Vm<'_>, frameless: bool) -> Option<&'a MethodStubs> {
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
        // The caller passes the slot address in X0 and its tag in MJ_SCR0.
        // Use slot zero of that view, preserving the real base and BL link
        // across calls to the string, array and release bridges.
        a.stp_pre(MJ_SLOTS, Reg::Lr, SP, -32);
        a.mov(MJ_SLOTS, ARG0);
        let yes = a.label();
        let no = a.label();
        let miss = a.label();
        emit_non_bool_truth_branch(&mut a, abi, 0, drop_tmp, yes, no, miss);
        for (label, result) in [(yes, 1), (no, 0), (miss, 2)] {
            a.bind(label);
            a.mov_imm64(RET0, result);
            a.ldp_post(MJ_SLOTS, Reg::Lr, SP, 32);
            a.ret();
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
    let paused = (!frameless).then(|| a.label());
    emit_method_lookup(&mut a, ready, miss, paused);
    a.bind(ready);
    a.ret();
    if let Some(paused) = paused {
        a.bind(paused);
        a.mov_imm64(MJ_SCR2, 2);
        a.mov_imm64(MJ_SCR1, 0);
        a.ret();
    }
    a.bind(miss);
    a.mov_imm64(MJ_SCR2, 0);
    a.mov_imm64(MJ_SCR1, 0);
    a.ret();
    let mut entries = vec![retain, release, borrowed, consumed, lookup];
    if frameless {
        // Tail entry with the original method frame and saved FP/LR intact.
        // The VM owns complex suffixes, including destructor exceptions.
        let cleanup = a.label();
        entries.push(cleanup);
        a.bind(cleanup);
        let failed = a.label();
        let success = a.label();
        let finish = a.label();
        emit_frameless_slot_cleanup(&mut a, abi, None, release, failed);
        let score = a.label();
        a.b(score);
        let short = emit_short_cleanup(&mut a, abi, release, failed, score);
        entries.extend(short);
        a.bind(score);
        emit_return_score(&mut a, Reg::X28, success);
        a.bind(success);
        a.mov_imm64(RET0, METHOD_EXIT_RETURN as u64);
        a.b(finish);
        a.bind(failed);
        a.mov_imm64(RET0, METHOD_EXIT_FRAME_DONE as u64);
        a.bind(finish);
        a.mov(RET1, MJ_TIMEOUT);
        a.emit_func_epilogue(align_frame_size(FRAME_RAW_END));
    }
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
        frameless_return: frameless.then(|| ReturnStubs {
            long: addr(5),
            short: std::array::from_fn(|i| addr(6 + i)),
        }),
    }))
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
        #[cfg(target_arch = "aarch64")]
        {
            debug_assert_eq!(abi.str_tag_limit, 16);
            let encoded = a.and_immediate(MJ_SCR3, word, 0xf0);
            debug_assert!(encoded);
            a.cbnz_w(MJ_SCR3, other);
        }
        #[cfg(target_arch = "x86_64")]
        {
            a.uxtb(MJ_SCR3, word);
            a.cmp_w_imm(MJ_SCR3, abi.str_tag_limit as u16);
            a.b_cond(Cond::Hs, other);
        }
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
        #[cfg(target_arch = "aarch64")]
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
                jit_zval_drop_raw_frameless as *const ()
            } else {
                jit_zval_drop_raw_framed as *const ()
            }
        } else {
            jit_zval_clone_raw as *const ()
        };
        #[cfg(target_arch = "aarch64")]
        a.tail_call_abs(helper as usize);
        #[cfg(target_arch = "x86_64")]
        {
            if !release {
                a.mov(ARG0, RET0);
                a.mov(ARG1, RET1);
            }
            a.sub_imm(SP, SP, 8);
            a.call_abs(CALL_TMP, helper as usize);
            a.add_imm(SP, SP, 8);
            a.ret();
        }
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
#[cfg(target_arch = "aarch64")]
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

    for remaining in (1..steps.len()).rev() {
        a.bind(steps[remaining]);
        let offset = (u32::from(SHORT_SLOTS) - remaining as u32) * 16;
        emit_cleanup_slot(
            a,
            abi,
            offset,
            release,
            steps[remaining - 1],
            slow[remaining],
        );
    }
    steps
}

fn emit_cleanup_slot(
    a: &mut Assembler,
    abi: &ZvalAbi,
    offset: u32,
    lbl_stub_drop: Label,
    lbl_next: Label,
    lbl_c_cleanup: Label,
) {
    let lbl_write_undef = a.label();
    #[cfg(feature = "jit-profile")]
    let tag = a.byte_offset();
    a.ldrb(MJ_SCR0, MJ_THIS, offset);
    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
    a.b_cond(Cond::Eq, lbl_next);
    // Shared strings and arrays need the same decrement. An object
    // can join them only if the collector already knows about it.
    let counted = a.label();
    let not_string = a.label();
    let final_owner = a.label();
    // When the probed scalar range starts at Undef, reuse its flags
    // to distinguish strings from the remaining non-string tags.
    let scalar_start = abi.scalar_tag_mask.trailing_zeros();
    let scalar_end = 32 - abi.scalar_tag_mask.leading_zeros();
    if scalar_start == u32::from(abi.str_tag_limit)
        && scalar_start == u32::from(abi.tag_undef)
        && scalar_end - scalar_start == abi.scalar_tag_mask.count_ones()
    {
        let string = a.label();
        a.b_cond(Cond::Lo, string);
        a.cmp_w_imm(MJ_SCR0, scalar_end as u16);
        a.b_cond(Cond::Lo, lbl_write_undef);
        a.b(not_string);
        a.bind(string);
    } else {
        a.branch_tag(
            MJ_SCR0,
            abi.scalar_tag_mask,
            MJ_SCR1,
            InMask(lbl_write_undef),
        );
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, not_string);
    }
    a.tbnz(MJ_SCR0, 2, lbl_write_undef);
    #[cfg(feature = "jit-profile")]
    a.span(tag, "guard");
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
    // Only strings can be freed independently of the remaining slots.
    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, lbl_c_cleanup);
    a.ldp_slot(ARG0, ARG1, MJ_THIS, offset / 16, MJ_SCR3);
    a.bl(lbl_stub_drop);

    a.bind(lbl_write_undef);
    #[cfg(feature = "jit-profile")]
    let store = a.byte_offset();
    a.store_constant_pair(MJ_THIS, offset, abi.raw_undef);
    #[cfg(feature = "jit-profile")]
    a.span(store, "store");
}

/// Reset frameless slots in order. Leave any suffix requiring GC or
/// destructors intact for the VM, including the first unhandled owner.
fn emit_frameless_slot_cleanup(
    a: &mut Assembler,
    abi: &ZvalAbi,
    num_slots: Option<u32>,
    lbl_stub_drop: Label,
    lbl_dtor_exc: Label,
) {
    if num_slots == Some(0) {
        return;
    }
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
    const GROUP: u32 = 8;
    if let Some(count) = num_slots {
        a.mov_imm64(MJ_THIS_PROPS, count as u64);
    } else {
        // The shared tail receives the live length in MJ_THIS_PROPS.
        a.cbz(MJ_THIS_PROPS, lbl_done);
        a.cmp_imm(MJ_THIS_PROPS, GROUP as u16);
        a.b_cond(Cond::Lo, lbl_loop);
    }
    if num_slots.is_none_or(|n| n >= GROUP) {
        let trim = a.label();
        if let Some(count) = num_slots {
            a.slot_addr(MJ_SCR1, MJ_SLOTS, count);
        } else {
            a.add_lsl(MJ_SCR1, MJ_SLOTS, MJ_THIS_PROPS, 4);
        }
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
        if num_slots.is_none_or(|n| n >= 2 * GROUP) {
            a.cmp_imm(MJ_THIS_PROPS, GROUP as u16);
            a.b_cond(Cond::Hs, trim);
        }
        if num_slots.is_none() {
            a.cbz(MJ_THIS_PROPS, lbl_done);
        } else if num_slots.is_some_and(|n| n.is_multiple_of(GROUP)) {
            a.b(lbl_done);
        }
    }

    a.bind(lbl_loop);
    emit_cleanup_slot(a, abi, 0, lbl_stub_drop, lbl_next, lbl_c_cleanup);
    a.bind(lbl_next);
    a.add_imm(MJ_THIS, MJ_THIS, 16);
    a.subs_imm(MJ_THIS_PROPS, MJ_THIS_PROPS, 1);
    a.b_cond(Cond::Ne, lbl_loop);
    a.b(lbl_done);

    // Remaining `rc == 1` Obj/Arr or `Ref` slots: hand off to `jit_reset_frameless_slots`
    // which drops them cleanly and drains `safepoint::DTORS`!
    a.bind(lbl_c_cleanup);
    a.mov(ARG0, MJ_VM);
    a.mov(ARG1, MJ_THIS);
    a.mov(ARG2, MJ_THIS_PROPS);
    a.call_abs(CALL_TMP, jit_reset_frameless_slots as *const () as usize);
    a.cbnz(RET0, lbl_dtor_exc);

    a.bind(lbl_done);
}

// ============================================================================
// Jump Target & Virtualized Builtin + User Call Analysis
// ============================================================================

fn collect_jump_targets(oa: &OpArray) -> Vec<bool> {
    let ops = &oa.ops;
    let mut jump_targets = vec![false; ops.len()];
    for op in ops {
        match op.code {
            Opcode::Jmp
            | Opcode::JmpZ
            | Opcode::JmpNz
            | Opcode::JmpZEx
            | Opcode::JmpNzEx
            | Opcode::JmpSet
            | Opcode::Coalesce
            | Opcode::FeResetR
            | Opcode::FeResetRw
            | Opcode::FeFetchR
            | Opcode::FeFetchRw
            | Opcode::New
            | Opcode::FastCall
                if (op.jmp as usize) < ops.len() =>
            {
                jump_targets[op.jmp as usize] = true;
            }
            _ => {}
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

/// Captures have consecutive static indices. Require consecutive local
/// destinations too, so a single range can be filled without aliasing.
/// Ordinary static initializers and independent entries end the run.
fn capture_run(
    oa: &OpArray,
    ip: usize,
    cv: u32,
    start: usize,
    targets: &[bool],
) -> Option<(usize, u64)> {
    use crate::compile::stmt::{STATIC_BIND_IMPLICIT, STATIC_BIND_REF, STATIC_IDX_MASK};
    let mut count = 0;
    let mut references = 0;
    for op in oa.ops[ip..].iter().take(u64::BITS as usize) {
        if op.code != Opcode::BindStatic
            || (count != 0 && targets[ip + count])
            || op.op1 != Operand::Cv(cv + count as u32)
            || op.ext & !(STATIC_IDX_MASK | STATIC_BIND_REF | STATIC_BIND_IMPLICIT) != 0
            || (op.ext & STATIC_IDX_MASK) as usize != start + count
            || !oa.statics.get(start + count)?.bound
        {
            break;
        }
        if op.ext & STATIC_BIND_REF != 0 {
            references |= 1 << count;
        }
        count += 1;
    }
    (count >= 2).then_some((count, references))
}

/// A positional send consumes its TMP. Slot allocation can therefore reuse
/// it for the next constant and the final result. Read each constant at its
/// send site, before the ordinary virtual-call analysis requires distinct TMPs.
fn constant_byte_table(
    oa: &OpArray,
    scope: Option<ClassId>,
    builtin: FastBuiltin,
    init: usize,
    targets: &[bool],
) -> Option<(usize, Operand, [u8; 256])> {
    let ops = &oa.ops;
    let input_at = |ip: usize| {
        let send = ops.get(ip)?;
        (matches!(
            send.code,
            Opcode::SendVar | Opcode::SendVarEx | Opcode::SendVal
        ) && matches!(send.op1, Operand::Cv(_) | Operand::Const(_))
            && send.op2.is_unused())
        .then_some(send.op1)
    };
    // str_replace takes its subject after both constant arguments.
    let mut ip = if builtin == FastBuiltin::StrReplace {
        init + 1
    } else {
        init + 2
    };
    let mut temp = None;
    let mut next_literal = || {
        let op = ops.get(ip)?;
        let value = if op.code == Opcode::FetchClassConstant
            && op.jmp != 0
            && op.op1.is_unused()
            && op.ext & 0xff == fetch_class::SELF
            && matches!(op.result, Operand::Tmp(_))
            && temp.is_none_or(|previous| previous == op.result)
        {
            // Only a successful, scope-checked lookup is eligible. Unresolved,
            // deprecated and late-bound constants retain normal evaluation.
            let value = oa
                .class_constant_cache
                .get_const_value(op.jmp, scope?, scope)?;
            temp = Some(op.result);
            ip += 1;
            if ops.get(ip)?.op1 != op.result {
                return None;
            }
            value
        } else if let Operand::Const(index) = op.op1 {
            oa.literals.get(index as usize)?.clone()
        } else {
            return None;
        };
        let send = ops.get(ip)?;
        if send.code != Opcode::SendVal || !send.op2.is_unused() {
            return None;
        }
        ip += 1;
        Some(value)
    };
    let from = next_literal()?;
    let table = match (builtin, from) {
        (FastBuiltin::StrReplace, Zval::Arr(terms)) => {
            // If no search string can start, later substitutions cannot
            // cascade. Conversions can run PHP, so require plain strings.
            let mut table = [0; 256];
            terms
                .try_for_each_entry(|_, term| {
                    let Zval::Str(term) = term else {
                        return Err(());
                    };
                    if let Some(&first) = term.first() {
                        table[first as usize] = 1;
                    }
                    Ok(())
                })
                .ok()?;
            match next_literal()? {
                Zval::Str(_) => {}
                Zval::Arr(values) => values
                    .try_for_each_entry(|_, value| {
                        matches!(value, Zval::Str(_)).then_some(()).ok_or(())
                    })
                    .ok()?,
                _ => return None,
            }
            table
        }
        (FastBuiltin::Strtr, Zval::Str(from)) => {
            let Zval::Str(to) = next_literal()? else {
                return None;
            };
            // A single pair uses the byte-search path, which also copies
            // on a match when source and replacement are identical.
            if from.len().min(to.len()) < 2 {
                return None;
            }
            crate::builtins::string::translation_table(&from, &to)
        }
        (FastBuiltin::Strpbrk, Zval::Str(from)) if !from.is_empty() => {
            let mut table = [0; 256];
            for &byte in from.as_bytes() {
                table[byte as usize] = 1;
            }
            table
        }
        _ => return None,
    };
    let input = if builtin == FastBuiltin::StrReplace {
        let subject = input_at(ip)?;
        ip += 1;
        subject
    } else {
        input_at(init + 1)?
    };
    // Require DO_FCALL immediately after the last argument. In particular,
    // a fourth str_replace argument needs a write to the count variable.
    let call = ops.get(ip)?;
    // The result guard also protects the elided temporary, if any.
    if call.code != Opcode::DoFcall
        || !matches!(call.result, Operand::Tmp(_))
        || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
        || temp.is_some_and(|t| t != call.result)
        || targets[init + 1..=ip].contains(&true)
    {
        return None;
    }
    Some((ip, input, table))
}

/// A packed argument can contain computed values as well as lexical
/// constants. Delay allocation until every input is available, crossing
/// only foldable, non-observable reads. The ordinary SEND owns the array.
#[allow(
    clippy::too_many_arguments,
    reason = "Use the enclosing call's scope, control-flow bounds and speculative temporaries."
)]
fn packed_argument(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope: Option<ClassId>,
    start: usize,
    end: usize,
    targets: &[bool],
    produced: &mut Vec<u32>,
    inter: &mut Vec<VirtualInterOp>,
) -> Option<(usize, Vec<Operand>)> {
    let init = &oa.ops[start];
    let mut values = Vec::new();
    let mut folded = Vec::new();
    let mut i = start;
    loop {
        let op = &oa.ops[i];
        if op.result != init.result
            || op.ext != 0
            || !op.op2.is_unused()
            || !matches!(op.op1, Operand::Const(_) | Operand::Cv(_))
                && !matches!(op.op1, Operand::Tmp(t) if !values.contains(&op.op1)
                    && (produced.contains(&t) || folded.iter().any(|(slot, _)| *slot == t)))
        {
            return None;
        }
        values.push(op.op1);
        i += 1;
        if i >= end || targets[i] {
            return None;
        }
        let next = &oa.ops[i];
        if next.code == Opcode::SendVal
            && next.op1 == init.result
            && next.op2.is_unused()
            && values.len() >= 2
        {
            break;
        }
        if values.len() >= 8 {
            return None;
        }
        if next.code == Opcode::FetchClassConstant {
            let Operand::Tmp(t) = next.result else {
                return None;
            };
            if next.jmp == 0 && !next.op1.is_unused()
                || next.result == init.result
                || produced.contains(&t)
                || folded.iter().any(|(slot, _)| *slot == t)
                || i + 1 >= end
                || targets[i + 1]
                || oa.ops[i + 1].op1 != next.result
            {
                return None;
            }
            let value = resolve_folded_class_const(vm, oa, scope, next)?;
            if !is_inline_literal_copyable(&value) {
                return None;
            }
            folded.push((t, value));
            i += 1;
        }
        if oa.ops[i].code != Opcode::AddArrayElement {
            return None;
        }
    }
    for (dst_tmp, val) in folded {
        produced.push(dst_tmp);
        inter.push(VirtualInterOp::FoldedConst { dst_tmp, val });
    }
    Some((i, values))
}

fn positional_cast(
    ops: &[Op],
    ip: usize,
    targets: &[bool],
    produced: &[u32],
) -> Option<(u32, u32)> {
    use crate::compile::expr::{CAST_DOUBLE, CAST_LONG, CAST_STRING};
    let cast = &ops[ip];
    let send = ops.get(ip + 1)?;
    let (Operand::Cv(cv), Operand::Tmp(dst)) = (cast.op1, cast.result) else {
        return None;
    };
    (matches!(cast.ext, CAST_STRING | CAST_LONG | CAST_DOUBLE)
        && !targets[ip + 1]
        && send.code == Opcode::SendVal
        && send.op1 == cast.result
        && send.op2.is_unused()
        && !produced.contains(&dst))
    .then_some((cv, dst))
}

/// Recognize a by-value property path without constructing a writable
/// location. A missing offset, reference or non-array must replay INIT.
fn builtin_property_send(
    oa: &OpArray,
    scope: Option<ClassId>,
    expected: Option<ClassId>,
    targets: &[bool],
    start: usize,
    end: usize,
) -> Option<(VirtualArg, usize)> {
    let [base, prop, rest @ ..] = &oa.ops[start..end] else {
        return None;
    };
    if base.code != Opcode::PathBegin
        || base.ext != path_base::THIS
        || !base.op1.is_unused()
        || prop.code != Opcode::PathObj
        || prop.op1 != Operand::Path
        || prop.jmp == 0
    {
        return None;
    }
    let slot = resolve_this_prop_slot(oa, scope, expected, prop.jmp, prop.op2, &oa.literals)?;
    let (arg, send_ip) = match rest {
        [dim, ..]
            if dim.code == Opcode::PathDim
                && dim.op1 == Operand::Path
                && matches!(dim.op2, Operand::Cv(_) | Operand::Const(_)) =>
        {
            (VirtualArg::ThisDim { slot, key: dim.op2 }, start + 3)
        }
        _ => (VirtualArg::ThisProp(slot), start + 2),
    };
    let send = oa.ops.get(send_ip)?;
    (send_ip < end
        && !targets[start + 1..=send_ip].contains(&true)
        && send.code == Opcode::SendVarEx
        && send.op1 == Operand::Path
        && send.op2.is_unused())
    .then_some((arg, send_ip + 1))
}

/// A nested builtin must be replayable if the enclosing call misses.
fn nested_builtin(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope: Option<ClassId>,
    expected: Option<ClassId>,
    targets: &[bool],
    init: usize,
    end: usize,
) -> Option<(usize, FastBuiltin, Vec<VirtualArg>)> {
    let func = oa.cached_function(init)?;
    let builtin = func.fast_builtin()?;
    if builtin == FastBuiltin::PregMatch
        || func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !vm.bundled_function_semantics(&func)
    {
        return None;
    }
    let mut args = Vec::new();
    let mut ip = init + 1;
    while ip < end && !targets[ip] {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::DoFcall => {
                return ((1..=5).contains(&args.len())
                    && func.accepts_positional_values(args.len())
                    && args
                        .iter()
                        .filter(|a| matches!(a, VirtualArg::ThisDim { .. }))
                        .count()
                        <= 1)
                    .then_some((ip, builtin, args));
            }
            Opcode::PathBegin => {
                let (arg, next) = builtin_property_send(oa, scope, expected, targets, ip, end)?;
                args.push(arg);
                ip = next;
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                if op.op2.is_unused() && matches!(op.op1, Operand::Cv(_) | Operand::Const(_)) =>
            {
                args.push(VirtualArg::Op(op.op1));
                ip += 1;
            }
            _ => return None,
        }
    }
    None
}

#[allow(
    clippy::too_many_arguments,
    reason = "All call analyses share the same jump targets, cached leaves and request-local tables."
)]
fn analyze_virtual_builtin_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, VirtualBuiltinCall> {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut out = HashMap::new();
    let mut i = 0usize;

    while i < ops.len() {
        let op = &ops[i];
        if !matches!(op.code, Opcode::InitFcallByName | Opcode::InitNsFcallByName) {
            i += 1;
            continue;
        }
        let Some(func) = oa.cached_function(i) else {
            cold_sites.push(i as u32);
            i += 1;
            continue;
        };
        if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
            || !vm.bundled_function_semantics(&func)
        {
            i += 1;
            continue;
        }
        let dispatch = if let Some(builtin) = func.fast_builtin() {
            BuiltinDispatch::Fast(builtin)
        } else if func.builtin_handler().is_some()
            && is_direct_jit_safe_builtin(func.name.as_bytes())
        {
            BuiltinDispatch::Direct(func.clone())
        } else {
            i += 1;
            continue;
        };

        // A local array offset passed by value needs no pending call or
        // writable path. Keep temporary operands and named sends unfused.
        if let BuiltinDispatch::Fast(builtin) = dispatch
            && let [begin, dim, send, call, ..] = &ops[i + 1..]
            && begin.code == Opcode::PathBegin
            && begin.ext == path_base::VAR
            && matches!(begin.op1, Operand::Cv(_))
            && dim.code == Opcode::PathDim
            && dim.op1 == Operand::Path
            && matches!(dim.op2, Operand::Const(_) | Operand::Cv(_))
            && send.code == Opcode::SendVarEx
            && send.op1 == Operand::Path
            && send.op2.is_unused()
            && send.ext == 1
            && call.code == Opcode::DoFcall
            && matches!(call.result, Operand::Tmp(_) | Operand::Unused)
            && !jump_targets[i + 1..=i + 4].contains(&true)
            && func.accepts_positional_values(1)
            && crate::vm::calls_fast::unary_scalar_bound(builtin, 0).is_some()
        {
            out.insert(
                i,
                VirtualBuiltinCall {
                    init_ip: i,
                    do_ip: i + 4,
                    dispatch: BuiltinDispatch::Dimension(builtin, begin.op1, dim.op2),
                    args: Vec::new(),
                    preg_matches_cv: None,
                    byte_table: None,
                    produced_tmps: Vec::new(),
                    inter_ops: Vec::new(),
                    nested_user_call: None,
                },
            );
            i += 5;
            continue;
        }

        if let BuiltinDispatch::Fast(builtin) = dispatch
            && matches!(
                builtin,
                FastBuiltin::Strtr | FastBuiltin::Strpbrk | FastBuiltin::StrReplace
            )
            && func.accepts_positional_values(if builtin == FastBuiltin::Strpbrk {
                2
            } else {
                3
            })
            && let Some((end, input, table)) =
                constant_byte_table(oa, scope_id, builtin, i, jump_targets)
        {
            out.insert(
                i,
                VirtualBuiltinCall {
                    init_ip: i,
                    do_ip: end,
                    dispatch: BuiltinDispatch::Fast(builtin),
                    args: vec![VirtualArg::Op(input)],
                    preg_matches_cv: None,
                    byte_table: Some(pinned_tables.pin(table)),
                    produced_tmps: Vec::new(),
                    inter_ops: Vec::new(),
                    nested_user_call: None,
                },
            );
            i = end + 1;
            continue;
        }

        let mut sends: Vec<(Opcode, VirtualArg)> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;

        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                // The coalesce joins at its own SEND. Select the original
                // CV or the literal directly, including for undefined locals.
                Opcode::Coalesce
                    if let (Operand::Cv(cv), Operand::Tmp(tmp)) = (cur.op1, cur.result)
                        && p + 2 < max_end
                        && cur.jmp as usize == p + 2
                        && !jump_targets[p + 1]
                        && ops[p + 1].code == Opcode::QmAssign
                        && ops[p + 1].result == cur.result
                        && let Operand::Const(literal) = ops[p + 1].op1
                        && ops[p + 2].code == Opcode::SendVal
                        && ops[p + 2].op1 == cur.result
                        && ops[p + 2].op2.is_unused() =>
                {
                    sends.push((Opcode::SendVal, VirtualArg::Defaulted { cv, tmp, literal }));
                    p += 3;
                    continue;
                }
                Opcode::Cast
                    if let Some((cv, dst_tmp)) =
                        positional_cast(ops, p, jump_targets, &produced_tmps) =>
                {
                    produced_tmps.push(dst_tmp);
                    inter_ops.push(VirtualInterOp::ScalarCast {
                        cv,
                        kind: cur.ext,
                        preserve_null: false,
                        dst_tmp,
                    });
                    sends.push((Opcode::SendVal, VirtualArg::Op(cur.result)));
                    p += 2;
                    continue;
                }
                Opcode::PathBegin
                    if let Some((arg, next)) = builtin_property_send(
                        oa,
                        scope_id,
                        expected_this_ce,
                        jump_targets,
                        p,
                        max_end,
                    ) =>
                {
                    sends.push((Opcode::SendVarEx, arg));
                    p = next;
                    continue;
                }
                Opcode::InitMethodCall
                    if let Some(leaf) = inlined_leaf_calls.get(&p)
                        && !leaf.has_fallback_body()
                        && leaf.do_ip < max_end
                        && let Operand::Tmp(dst) = ops[leaf.do_ip].result
                        && ops[leaf.do_ip].ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::Leaf(leaf.clone(), dst));
                    p = leaf.do_ip + 1;
                    continue;
                }
                // The split projection already guards both resolved calls.
                // Its sole output may feed a further by-value fast builtin.
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
                    if matches!(dispatch, BuiltinDispatch::Fast(_))
                        && inter_ops.is_empty()
                        && let Some(plan) =
                            crate::vm::calls_fast::split::SplitFirst::resolve(vm, oa, p)
                        && plan.next < max_end
                        && !jump_targets[p + 1..plan.next].contains(&true)
                        && matches!(
                            ops[plan.next].code,
                            Opcode::SendVal | Opcode::SendVarEx | Opcode::SendVar
                        )
                        && ops[plan.next].op1 == Operand::Tmp(plan.result)
                        && ops[plan.next].op2.is_unused() =>
                {
                    produced_tmps.push(plan.result);
                    if plan.array != plan.result {
                        produced_tmps.push(plan.array);
                    }
                    p = plan.next;
                    inter_ops.push(VirtualInterOp::SplitFirst(plan));
                    continue;
                }
                // 1-level nested `FastBuiltin` call (e.g. `str_replace("\0", "\u{FFFD}", substr($this->html, ...))`)!
                Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                    if let Some((end, builtin, args)) =
                        nested_builtin(vm, oa, scope_id, expected_this_ce, jump_targets, p, max_end)
                        && let Operand::Tmp(dst) = ops[end].result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::NestedBuiltin {
                            builtin,
                            args,
                            dst_tmp: dst,
                        });
                        p = end + 1;
                        continue;
                    }
                    ok = false;
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    if !cur.op2.is_unused() || !is_readable_op(cur.op1) {
                        ok = false;
                        break;
                    }
                    sends.push((cur.code, VirtualArg::Op(cur.op1)));
                }
                Opcode::FetchObjR | Opcode::FetchObjIs if cur.op1.is_unused() => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(prop_slot) = resolve_this_prop_slot(
                            oa,
                            scope_id,
                            expected_this_ce,
                            cur.ext,
                            cur.op2,
                            literals,
                        )
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThisProp {
                            dst_tmp: dst,
                            prop_slot,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchConstant => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_global_const(vm, cur, literals)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchClassConstant
                    if cur.jmp != 0 || (cur.ext & 0xff) == fetch_class::SELF =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_class_const(vm, oa, scope_id, cur)
                        && (is_inline_literal_copyable(&val) || matches!(val, Zval::Arr(_)))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Concat => {
                    // Fold constant string concatenations (e.g. `'/^' . self::FIELD_VALUE_PATTERN . '$/D'`).
                    let resolve_const_str =
                        |op: Operand, inter_ops: &[VirtualInterOp]| -> Option<Vec<u8>> {
                            match op {
                                Operand::Const(ci) => match literals.get(ci as usize)? {
                                    Zval::Str(s) => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                },
                                Operand::Tmp(t) => inter_ops.iter().rev().find_map(|io| match io {
                                    VirtualInterOp::FoldedConst {
                                        dst_tmp,
                                        val: Zval::Str(s),
                                    } if *dst_tmp == t => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                }),
                                _ => None,
                            }
                        };
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(mut left) = resolve_const_str(cur.op1, &inter_ops)
                        && let Some(right) = resolve_const_str(cur.op2, &inter_ops)
                    {
                        left.extend_from_slice(&right);
                        let folded = Zval::Str(crate::zval::ZStr::new(left));
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst {
                            dst_tmp: dst,
                            val: folded,
                        });
                    } else if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::Concat {
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchDimR | Opcode::FetchDimIs => {
                    let op_ok = |o: Operand| {
                        matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchDimR {
                            container: cur.op1,
                            key: cur.op2,
                            is_is: cur.code == Opcode::FetchDimIs,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Strlen
                    if let (Operand::Cv(src), Operand::Tmp(dst)) = (cur.op1, cur.result)
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::StringLength { src, dst });
                }
                Opcode::InitArray
                    if cur.ext == 0
                        && cur.op2.is_unused()
                        && let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some((end, values)) = packed_argument(
                            vm,
                            oa,
                            scope_id,
                            p,
                            max_end,
                            jump_targets,
                            &mut produced_tmps,
                            &mut inter_ops,
                        ) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::ArrayArgument { values, dst });
                    p = end;
                    continue;
                }
                Opcode::InitArray if cur.ext & 1 == 0 => {
                    let op_ok = |o: Operand| {
                        o.is_unused()
                            || matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitArray {
                            key: (!cur.op2.is_unused()).then_some(cur.op2),
                            val: (!cur.op1.is_unused()).then_some(cur.op1),
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                // A real SEND releases its TMP. Keep the first value live
                // and compute the final argument in separate scratch space.
                Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Mod
                    if matches!(cur.result, Operand::Tmp(t) if produced_tmps.contains(&t))
                        && sends
                            .iter()
                            .any(|(_, arg)| *arg == VirtualArg::Op(cur.result))
                        && matches!(cur.op1, Operand::Cv(_) | Operand::Const(_))
                        && matches!(cur.op2, Operand::Cv(_) | Operand::Const(_))
                        && p + 2 < max_end
                        && !jump_targets[p + 1]
                        && ops[p + 1].code == Opcode::SendVal
                        && ops[p + 1].op1 == cur.result
                        && ops[p + 1].op2.is_unused()
                        && ops[p + 2].code == Opcode::DoFcall =>
                {
                    sends.push((
                        Opcode::SendVal,
                        VirtualArg::Arithmetic {
                            code: cur.code,
                            lhs: cur.op1,
                            rhs: cur.op2,
                        },
                    ));
                    p += 2;
                    continue;
                }
                Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::Mod
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical => {
                    if let Operand::Tmp(dst) = cur.result
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::IntBinOp {
                            code: cur.code,
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            p += 1;
        }
        let Some(end) = do_ip else {
            i += 1;
            continue;
        };
        if !ok || sends.is_empty() || sends.len() > 5 {
            i += 1;
            continue;
        }
        // A projected value is borrowed only inside the fast evaluator.
        // Keep all other arguments replayable, including on a failed lookup.
        let dimensions = sends
            .iter()
            .filter(|(_, arg)| matches!(arg, VirtualArg::ThisDim { .. }))
            .count();
        if dimensions != 0
            && (dimensions != 1
                || !matches!(dispatch, BuiltinDispatch::Fast(_))
                || !inter_ops.is_empty()
                || !func.accepts_positional_values(sends.len()))
        {
            i += 1;
            continue;
        }
        // On a miss the enclosing call restarts at INIT. Only plain
        // positional reads may accompany the projected temporary.
        if let Some(VirtualInterOp::SplitFirst(plan)) = inter_ops.first()
            && (inter_ops.len() != 1
                || sends.iter().any(|(_, arg)| {
                    !matches!(arg, VirtualArg::Op(Operand::Cv(_) | Operand::Const(_)))
                        && *arg != VirtualArg::Op(Operand::Tmp(plan.result))
                })
                || !func.accepts_positional_values(sends.len()))
        {
            i += 1;
            continue;
        }
        // Default selection and scalar casts may cross only plain reads.
        // Leave calls, property reads and writable arguments to normal dispatch.
        let derived = sends
            .iter()
            .any(|(_, arg)| matches!(arg, VirtualArg::Defaulted { .. }))
            || inter_ops
                .iter()
                .any(|op| matches!(op, VirtualInterOp::ScalarCast { .. }));
        if derived
            && (inter_ops
                .iter()
                .any(|op| !matches!(op, VirtualInterOp::ScalarCast { .. }))
                || sends.iter().any(|(_, arg)| arg.uses_this()))
        {
            i += 1;
            continue;
        }

        // Reject duplicate Tmp arguments
        let mut valid_order = true;
        for (idx, &(_, arg)) in sends.iter().enumerate() {
            if let VirtualArg::Op(Operand::Tmp(_)) = arg
                && sends[idx + 1..].iter().any(|&(_, other)| other == arg)
            {
                valid_order = false;
                break;
            }
        }
        if !valid_order {
            i += 1;
            continue;
        }

        let preg_matches_cv = if !derived
            && matches!(dispatch, BuiltinDispatch::Fast(FastBuiltin::PregMatch))
            && (3..=5).contains(&sends.len())
            && sends[2].0 == Opcode::SendVarEx
            && let VirtualArg::Op(Operand::Cv(mcv)) = sends[2].1
        {
            Some(mcv)
        } else {
            None
        };

        if preg_matches_cv.is_none() && !func.accepts_positional_values(sends.len()) {
            i += 1;
            continue;
        }
        if !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }

        // A change of encoding updates the mbstring deprecation cache.
        // Use the actual handler for known non-deprecated codecs, with a
        // string guard below so no recursive array walk or coercion can run.
        let dispatch = if matches!(
            dispatch,
            BuiltinDispatch::Fast(FastBuiltin::MbCheckEncoding)
        ) && inter_ops.is_empty()
            && let [
                (_, VirtualArg::Op(Operand::Cv(_))),
                (_, VirtualArg::Op(Operand::Const(k))),
            ] = sends.as_slice()
            && let Some(Zval::Str(codec)) = literals.get(*k as usize)
            && (codec.eq_ignore_ascii_case(b"UTF-8")
                || codec.eq_ignore_ascii_case(b"UTF8")
                || codec.eq_ignore_ascii_case(b"ASCII"))
        {
            BuiltinDispatch::Direct(func.clone())
        } else {
            dispatch
        };
        let args = sends.into_iter().map(|(_, a)| a).collect();
        out.insert(
            i,
            VirtualBuiltinCall {
                init_ip: i,
                do_ip: end,
                dispatch,
                args,
                preg_matches_cv,
                byte_table: None,
                produced_tmps,
                inter_ops,
                nested_user_call: None,
            },
        );
        i = end + 1;
    }
    out
}

/// Pre-analyze direct frameless JIT-to-JIT user calls (`InitMethodCall`,
/// `InitStaticMethodCall`, `Init[Ns]FcallByName`, `InitDynamicCall` -> `0..=4` positional args -> `DoFcall`).
type ResolvedUserCall = (Option<ClassId>, FuncRef, OpArrayRef);

/// Follow only the non-null edge of a getter. Both ?? and ??= jump
/// over their entire fallback expression, including any writes or calls.
/// A missing, null or indirect value must execute the original method.
fn non_null_getter_verification(oa: &OpArray) -> Option<bool> {
    if let [first, test, ..] = &*oa.ops
        && first.code == Opcode::FetchObjIs
        && first.op1.is_unused()
        && matches!(first.op2, Operand::Const(_))
        && matches!(first.result, Operand::Tmp(_))
        && test.code == Opcode::Coalesce
        && test.op1 == first.result
        && matches!(test.result, Operand::Tmp(_))
        && test.jmp > 1
    {
        return getter_return_verification(oa.ops.get(test.jmp as usize..)?, test.result);
    }
    let [first, test, branch, second, tail @ ..] = &*oa.ops else {
        return None;
    };
    let name = |op: &Op| {
        let (Opcode::FetchObjR, Operand::Unused, Operand::Const(i), Operand::Tmp(_)) =
            (op.code, op.op1, op.op2, op.result)
        else {
            return None;
        };
        let Zval::Str(name) = oa.literals.get(i as usize)? else {
            return None;
        };
        Some(name)
    };
    let null = if test.op1 == first.result {
        test.op2
    } else if test.op2 == first.result {
        test.op1
    } else {
        return None;
    };
    if !matches!(null, Operand::Const(i) if matches!(oa.literals.get(i as usize), Some(Zval::Null)))
        || !matches!(test.result, Operand::Tmp(_))
        || branch.op1 != test.result
        || !matches!(
            (test.code, branch.code),
            (Opcode::IsNotIdentical, Opcode::JmpZ) | (Opcode::IsIdentical, Opcode::JmpNz)
        )
        || name(first)? != name(second)?
    {
        return None;
    }
    getter_return_verification(tail, second.result)
}

fn getter_return_verification(tail: &[Op], result: Operand) -> Option<bool> {
    match tail {
        [ret, ..] if ret.code == Opcode::Return && ret.op1 == result => Some(false),
        [verify, ret, ..]
            if verify.code == Opcode::VerifyReturnType
                && verify.op1 == result
                && matches!(verify.result, Operand::Tmp(_))
                && ret.code == Opcode::Return
                && ret.op1 == verify.result =>
        {
            Some(true)
        }
        _ => None,
    }
}

/// A one-parameter function that returns a byte-table operation or a
/// strict test of a builtin result. All operands except the borrowed input
/// must already be constants. The caller owns every embedded address.
enum BuiltinLeaf {
    Table(FastBuiltin, *const [u8; 256]),
    Test(*const BuiltinTest),
}

struct BuiltinTest {
    builtin: FastBuiltin,
    args: Box<[Zval]>,
    input: usize,
    expected: Zval,
    negate: bool,
}

impl BuiltinLeaf {
    fn analyze(
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &OpArray,
        tables: &mut PinnedTables,
    ) -> Option<Self> {
        use crate::zval::Ty;
        let [param] = func.params.as_slice() else {
            return None;
        };
        let [recv, init, ..] = &*oa.ops else {
            return None;
        };
        if recv.code != Opcode::Recv
            || recv.result != Operand::Cv(0)
            || !matches!(
                init.code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            || oa.ops.len() > 24
            || !oa.try_catch.is_empty()
            || !oa.statics.is_empty()
            || func.hook.is_some()
            || func.is_closure()
            || param.by_ref
            || param.variadic
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(Ty::String))
            || !is_frameless_eligible(func, oa)
        {
            return None;
        }
        // Reuse the same resolution, scope, constant folding and positional
        // argument checks as the callee. Never guess a cold namespace target.
        oa.cached_function(1)?.fast_builtin()?;
        let call = analyze_virtual_builtin_calls(
            vm,
            oa,
            func.scope,
            None,
            &HashMap::new(),
            &collect_jump_targets(oa),
            tables,
            &mut Vec::new(),
        )
        .remove(&1)?;
        let BuiltinDispatch::Fast(builtin) = call.dispatch else {
            return None;
        };
        let result = &oa.ops[call.do_ip];
        if !matches!(result.result, Operand::Tmp(_))
            || result.ext & crate::compile::stmt::RESULT_UNUSED != 0
            || call.preg_matches_cv.is_some()
        {
            return None;
        }
        let accepts = |t| func.ret_type.as_ref().is_none_or(|ty| ty.accepts_scalar(t));
        let tail = &oa.ops[call.do_ip + 1..];
        if let Some(table) = call.byte_table {
            getter_return_verification(tail, result.result)?;
            return (call.args == [VirtualArg::Op(Operand::Cv(0))]
                && accepts(Ty::String)
                && (builtin != FastBuiltin::Strpbrk || accepts(Ty::False)))
            .then_some(Self::Table(builtin, table));
        }
        let (test, tail) = tail.split_first()?;
        if !matches!(test.code, Opcode::IsIdentical | Opcode::IsNotIdentical)
            || !matches!(test.result, Operand::Tmp(_))
            || !accepts(Ty::True)
            || !accepts(Ty::False)
            || !call
                .inter_ops
                .iter()
                .all(|op| matches!(op, VirtualInterOp::FoldedConst { .. }))
        {
            return None;
        }
        getter_return_verification(tail, test.result)?;
        let literal = match (test.op1, test.op2) {
            (value, Operand::Const(i)) | (Operand::Const(i), value) if value == result.result => i,
            _ => return None,
        };
        let expected = oa.literals.get(literal as usize)?;
        if !is_inline_literal_copyable(expected) {
            return None;
        }
        let mut input = None;
        let mut args = Vec::new();
        for arg in call.args {
            let value = match arg {
                VirtualArg::Op(Operand::Cv(0)) if input.is_none() => {
                    input = Some(args.len());
                    args.push(Zval::Undef);
                    continue;
                }
                VirtualArg::Op(Operand::Const(i)) => oa.literals.get(i as usize)?,
                VirtualArg::Op(Operand::Tmp(t)) => {
                    call.inter_ops.iter().find_map(|op| match op {
                        VirtualInterOp::FoldedConst { dst_tmp, val } if *dst_tmp == t => Some(val),
                        _ => None,
                    })?
                }
                _ => return None,
            };
            if !is_inline_literal_copyable(value) {
                return None;
            }
            args.push(value.clone());
        }
        Some(Self::Test(tables.pin(BuiltinTest {
            builtin,
            args: args.into_boxed_slice(),
            input: input?,
            expected: expected.clone(),
            negate: test.code == Opcode::IsNotIdentical,
        })))
    }
}

extern "C" fn jit_builtin_test(
    vm: &mut Vm<'_>,
    plan: &BuiltinTest,
    input: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    if !matches!(input, Zval::Str(_)) || !super::abi::leaf_context_available(vm) {
        return 0;
    }
    let mut args = [&Zval::Undef; 5];
    for (dst, value) in args.iter_mut().zip(&plan.args) {
        *dst = value;
    }
    args[plan.input] = input;
    let Some(value) = vm.eval_fast_fused_builtin(plan.builtin, &args[..plan.args.len()]) else {
        return 0;
    };
    if crate::mem::overflow_pending() {
        return 0;
    }
    // The constant is scalar. Identity cannot enter recursive array comparison.
    let equal = crate::vm::ops::is_identical(vm, &value, &plan.expected);
    out.write(Zval::Bool(equal != plan.negate));
    1
}

fn emit_byte_table<const LEAF: bool>(
    a: &mut Assembler,
    builtin: FastBuiltin,
    table: *const [u8; 256],
    input: VirtualArg,
    miss: Label,
) {
    emit_varg_ptr(a, input, ARG0);
    a.mov_imm64(ARG1, table as u64);
    a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
    a.mov(ARG3, MJ_VM);
    let helper = match builtin {
        FastBuiltin::Strtr => jit_byte_table::<true, LEAF> as *const (),
        FastBuiltin::Strpbrk => jit_byte_table::<false, LEAF> as *const (),
        FastBuiltin::StrReplace => super::abi::jit_replace_miss::<LEAF> as *const (),
        _ => unreachable!(),
    };
    a.call_abs(CALL_TMP, helper as usize);
    a.cbz(RET0, miss);
}

/// Classify a 0-arg user method/function into an inlineable pure leaf body.
fn classify_inlined_leaf(
    vm: &Vm<'_>,
    ce: Option<&crate::class::ClassEntry>,
    func: &FuncRef,
    oa: &OpArrayRef,
) -> Option<InlinedLeafBody> {
    if oa.is_generator
        || !oa.auto_globals.is_empty()
        || !oa.try_catch.is_empty()
        || func.hook.is_some()
        || func.is_closure()
        || func.num_params() != 0
        || func.flags
            & (acc::CTOR | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::RETURN_REFERENCE)
            != 0
    {
        return None;
    }
    // The compiler can append a missing-return epilogue. Only the first
    // reachable return matters. Never bypass a coercion or implicit verifier.
    let literal = oa.constant_return().or_else(|| {
        let [verify, ret, ..] = &*oa.ops else {
            return None;
        };
        let Operand::Const(index) = verify.op1 else {
            return None;
        };
        let value = oa.literals.get(index as usize)?;
        (verify.code == Opcode::VerifyReturnType
            && matches!(verify.result, Operand::Tmp(_))
            && ret.code == Opcode::Return
            && ret.op1 == verify.result
            && crate::vm::calls::accepts_plain_value_cached(func.ret_type.as_ref()?, value, None))
        .then_some(value)
    });
    // Embed only non-owning values. Strings need a real clone on every return.
    let abi = ZvalAbi::get();
    if let Some(value) = literal {
        let words = match value {
            Zval::Null => abi.raw_null,
            Zval::Bool(true) => abi.raw_bool_true,
            Zval::Bool(false) => abi.raw_bool_false,
            Zval::Long(n) => [abi.raw_long_tag_word, *n as u64],
            Zval::Double(n) => [abi.raw_double_tag_word, n.to_bits()],
            _ => return None,
        };
        return Some(InlinedLeafBody::ConstReturn(words));
    }
    // Use the same successful return edge as the VM. A verifier produces
    // its own temporary and the compiler can append an unreachable epilogue.
    let ce = ce?;
    let (cache_slot, verify_ret, non_null) = match oa.leaf_plan() {
        crate::opcode::LeafPlan::GetThisProp {
            cache_slot,
            verify_ret,
        } => (cache_slot, verify_ret, false),
        _ => (oa.ops.first()?.ext, non_null_getter_verification(oa)?, true),
    };
    if cache_slot == 0 {
        return None;
    }
    // An eagerly compiled getter can read its own declared slot without
    // ever filling the VM cache. Require an exact declaring class in that
    // case. Inherited and shadowed slots still need a scoped cache hit.
    let prop_slot = oa
        .property_cache
        .get(cache_slot, ce.id, func.scope)
        .or_else(|| {
            let Operand::Const(i) = oa.ops.first()?.op2 else {
                return None;
            };
            let Zval::Str(name) = oa.literals.get(i as usize)? else {
                return None;
            };
            let prop = ce.props.get(name)?;
            (func.scope == Some(ce.id)
                && prop.ce == ce.id
                && !ce.has_internal_property_handlers
                && prop.flags & acc::DEPRECATED == 0
                && !prop.has_hooks()
                && !prop.is_static()
                && !prop.is_virtual())
            .then_some(prop.slot as usize)
        })?;
    let mut return_class = None;
    let required_tag_mask = if verify_ret {
        let ty = func.ret_type.as_ref()?;
        if ty.is_mixed() {
            None
        } else {
            if !ty.classes.is_empty() {
                return_class = Some(resolve_single_type_class_id(vm, func.scope, ty)?);
            }
            let tags = type_decl_fast_tag_mask(abi, ty);
            if tags == 0 && return_class.is_none() {
                return None;
            }
            Some(tags)
        }
    } else {
        None
    };
    Some(InlinedLeafBody::ThisPropRead {
        prop_slot,
        non_null,
        required_tag_mask,
        return_class,
    })
}

/// Pre-analyze 0-arg pure leaf calls (`InitMethodCall` / `InitStaticMethodCall` / `Init[Ns]FcallByName` + `DoFcall`)
/// that can be inlined directly into BOTH Framed and Frameless JIT callers.
fn analyze_inlined_leaf_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    jump_targets: &[bool],
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, InlinedLeafCall> {
    let ops = &oa.ops;
    let mut out = HashMap::new();
    let mut i = 0usize;
    while i + 1 < ops.len() {
        if ops[i + 1].code != Opcode::DoFcall || jump_targets[i + 1] {
            i += 1;
            continue;
        }
        let do_op = &ops[i + 1];
        if !matches!(do_op.result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }
        let op = &ops[i];
        let mut max_slots = 0;
        let (receiver, arms): (UserCallReceiver, Vec<InlinedLeafArm>) = match op.code {
            Opcode::InitMethodCall if op.ext != 0 => {
                let site = op.ext & !METHOD_NAME_LOWERCASE;
                let recv = match op.op1 {
                    Operand::Unused => UserCallReceiver::This,
                    Operand::Cv(cv) => UserCallReceiver::Cv(cv),
                    // A temporary receiver must retire at a real return.
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                let entries = oa.method_cache.entries_at(site);
                if entries.is_empty() {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                }
                let mut resolved = Vec::new();
                for (ce_id, method_idx) in &entries {
                    let maybe = crate::class::query_class_by_id(*ce_id, |ce| {
                        let (_, m) = ce.methods.get_index(*method_idx)?;
                        if m.flags & acc::STATIC != 0 {
                            return None;
                        }
                        if let FuncBody::User(callee_oa) = &m.body {
                            let body = classify_inlined_leaf(vm, Some(ce), m, callee_oa)?;
                            max_slots = max_slots.max(callee_oa.num_slots);
                            Some(InlinedLeafArm {
                                ce_id: Some(*ce_id),
                                body,
                            })
                        } else {
                            None
                        }
                    })
                    .flatten();
                    if let Some(arm) = maybe {
                        resolved.push(arm);
                    }
                }
                if resolved.is_empty() || resolved.len() != entries.len() {
                    // Only inline when every observed class at this site is a pure leaf;
                    // otherwise leave mixed/polymorphic sites to `virtual_user_calls`.
                    i += 1;
                    continue;
                }
                (recv, resolved)
            }
            // Relative targets require the live frame's scope and called scope.
            Opcode::InitStaticMethodCall if op.jmp != 0 && !op.op1.is_unused() => {
                let entries = oa.static_method_cache.entries_at(op.jmp);
                if entries.is_empty() {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                }
                if entries.len() != 1 {
                    i += 1;
                    continue;
                }
                let (ce_id, method_idx) = entries[0];
                let Some(arm) = crate::class::query_class_by_id(ce_id, |ce| {
                    let (_, m) = ce.methods.get_index(method_idx)?;
                    if m.flags & acc::STATIC != 0
                        && m.scope == Some(ce.id)
                        && let FuncBody::User(callee_oa) = &m.body
                        && let Some(body @ InlinedLeafBody::ConstReturn(_)) =
                            classify_inlined_leaf(vm, None, m, callee_oa)
                    {
                        max_slots = callee_oa.num_slots;
                        Some(InlinedLeafArm { ce_id: None, body })
                    } else {
                        None
                    }
                })
                .flatten() else {
                    i += 1;
                    continue;
                };
                (UserCallReceiver::None, vec![arm])
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let Some(func) = oa.cached_function(i) else {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                };
                let FuncBody::User(callee_oa) = &func.body else {
                    i += 1;
                    continue;
                };
                let Some(body @ InlinedLeafBody::ConstReturn(_)) =
                    classify_inlined_leaf(vm, None, &func, callee_oa)
                else {
                    i += 1;
                    continue;
                };
                max_slots = callee_oa.num_slots;
                (
                    UserCallReceiver::None,
                    vec![InlinedLeafArm { ce_id: None, body }],
                )
            }
            _ => {
                i += 1;
                continue;
            }
        };
        out.insert(
            i,
            InlinedLeafCall {
                max_slots,
                do_ip: i + 1,
                receiver,
                arms,
            },
        );
        i += 2;
    }
    out
}

/// Read the live contiguous tail, even inside a loop or after a callback.
fn emit_leaf_capacity(a: &mut Assembler, slots: u32, miss: Label) {
    debug_assert!(slots <= 128);
    if slots != 0 {
        let hdr = stack_header(a, MJ_SCR0);
        a.cbz(hdr, miss);
        a.ldp_slot(MJ_SCR1, MJ_SCR2, hdr, 0, MJ_SCR3);
        a.add_imm(MJ_SCR1, MJ_SCR1, slots as u16);
        a.cmp(MJ_SCR1, MJ_SCR2);
        a.b_cond(Cond::Hi, miss);
    }
}

/// Guard the same live state as leaf_context_available. The VM owns the
/// boxed state, including its frame vector header, across fiber transfers.
#[cfg(target_arch = "aarch64")]
fn emit_leaf_context(
    a: &mut Assembler,
    vm: &Vm<'_>,
    signals: &std::sync::atomic::AtomicUsize,
    ready: Label,
    check: Label,
) {
    use crate::vm::VmState;
    use std::mem::offset_of;
    let Some((len, cap)) = super::abi::frame_offsets(&vm.frames) else {
        return;
    };
    if !vm.timer.armed() {
        vm.timer.needs_check.set(false);
    }
    // The string flags have 16 valid values. Verify at compile time that
    // None uses an unused tag in the file field. Reading any padding
    // here would fail constant evaluation.
    const OOM_TAG: usize = offset_of!(crate::mem::DelayedOom, file);
    const OOM_NONE: u8 = {
        use crate::mem::DelayedOom;
        assert!(size_of::<Option<DelayedOom>>() == size_of::<DelayedOom>());
        let none = &None::<DelayedOom>;
        // SAFETY: const evaluation checks initialization and bounds.
        let tag = unsafe { std::ptr::from_ref(none).cast::<u8>().add(OOM_TAG).read() };
        assert!(tag >= 16);
        tag
    };
    const {
        // The other optional fields are Box pointers with a guaranteed
        // null representation. Verify the object handle and Arc as well.
        const fn null_word<T>() -> bool {
            assert!(size_of::<Option<T>>() == size_of::<usize>());
            // SAFETY: const evaluation rejects uninitialized bytes.
            unsafe {
                std::ptr::from_ref(&std::mem::ManuallyDrop::new(None::<T>))
                    .cast::<usize>()
                    .read()
                    == 0
            }
        }
        assert!(null_word::<ZObj>());
        assert!(null_word::<std::sync::Arc<crate::sandbox::SandboxPolicy>>());
        #[cfg(feature = "ext-parallel")]
        assert!(null_word::<std::sync::Arc<std::sync::atomic::AtomicBool>>());
        assert!(size_of::<VmState>() <= 32768);
    }
    let base = std::ptr::from_ref::<VmState>(vm).addr();
    a.mov_imm64(MJ_SCR0, base as u64);
    let byte = |a: &mut Assembler, off: usize| {
        if off < 4096 {
            a.ldrb(MJ_SCR1, MJ_SCR0, off as u32);
        } else {
            a.mov_imm64(MJ_SCR1, (base + off) as u64);
            a.ldrb(MJ_SCR1, MJ_SCR1, 0);
        }
    };
    for off in [
        offset_of!(VmState, exception),
        offset_of!(VmState, sandbox),
        offset_of!(VmState, ext.pcntl),
        #[cfg(feature = "ext-parallel")]
        offset_of!(VmState, parallel_interrupt),
        #[cfg(feature = "ext-pcov")]
        offset_of!(VmState, ext.pcov),
        #[cfg(feature = "ext-xdebug")]
        offset_of!(VmState, ext.xdebug),
    ] {
        a.ldr(MJ_SCR1, MJ_SCR0, off as u32);
        a.cbnz(MJ_SCR1, check);
    }
    for off in [
        offset_of!(VmState, exc_handler_call),
        offset_of!(VmState, error_handler_call),
        offset_of!(VmState, timer.needs_check),
    ] {
        byte(a, off);
        a.cbnz_w(MJ_SCR1, check);
    }
    byte(a, offset_of!(VmState, delayed_oom) + OOM_TAG);
    a.cmp_w_imm(MJ_SCR1, OOM_NONE.into());
    a.b_cond(Cond::Ne, check);
    let frames = offset_of!(VmState, frames) as u32;
    a.ldr(MJ_SCR1, MJ_SCR0, frames + len);
    a.ldr(MJ_SCR2, MJ_SCR0, frames + cap);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Hs, check);
    a.mov_imm64(MJ_SCR2, crate::vm::JIT_MAX_FRAMES as u64);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Hs, check);
    a.ldr(MJ_SCR1, MJ_SCR0, offset_of!(VmState, stack_limit) as u32);
    // Near the limit keep the VM's own stack-position measurement.
    a.sub_imm(MJ_SCR2, SP, 2048);
    a.cmp(MJ_SCR2, MJ_SCR1);
    a.b_cond(Cond::Ls, check);
    a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
    a.ldrb(MJ_SCR1, MJ_SCR0, 0);
    a.cbnz_w(MJ_SCR1, check);
    a.mov_imm64(MJ_SCR0, signals.as_ptr() as u64);
    a.ldar(MJ_SCR1, MJ_SCR0);
    a.cmp_imm(MJ_SCR1, 1);
    a.b_cond(Cond::Eq, ready);
}

/// Only cache code with a verified frame layout. A full vector on the
/// first probe must not disable native checks for the rest of the request.
#[cfg(target_arch = "aarch64")]
fn leaf_context_stub(vm: &Vm<'_>) -> Option<usize> {
    let cache = &vm.jit_code.leaf_context;
    if let Some(&entry) = cache.get() {
        return Some(entry);
    }
    super::abi::frame_offsets(&vm.frames)?;
    let mut a = Assembler::new();
    #[cfg(feature = "jit-profile")]
    a.region("guard", None);
    let ready = a.label();
    let check = a.label();
    emit_leaf_context(&mut a, vm, &super::abi::SIGNAL_GUARD, ready, check);
    a.bind(check);
    // Tail-call the authoritative check with the caller's link and SP.
    a.mov(ARG0, MJ_VM);
    a.tail_call_abs(super::abi::jit_leaf_context as *const () as usize);
    a.bind(ready);
    a.mov_imm64(RET0, 1);
    a.ret();
    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let (entry, _size) = emit_code(a.finish()?)?;
    #[cfg(feature = "jit-profile")]
    map.publish_stubs(entry, _size, "leaf-context");
    Some(*cache.get_or_init(|| entry.addr()))
}

fn emit_leaf_guard(
    a: &mut Assembler,
    _vm: &Vm<'_>,
    slots: u32,
    miss: Label,
    checked: Option<Label>,
) {
    if slots > 128 {
        debug_assert!(checked.is_none());
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, slots as u64);
        a.call_abs(
            CALL_TMP,
            super::abi::jit_can_inline_leaf as *const () as usize,
        );
        a.cbz(RET0, miss);
    } else {
        let ready = checked.unwrap_or_else(|| a.label());
        #[cfg(target_arch = "aarch64")]
        let stub = leaf_context_stub(_vm);
        #[cfg(target_arch = "x86_64")]
        let stub = None;
        if let Some(entry) = stub {
            a.call_abs(CALL_TMP, entry);
        } else {
            a.mov(ARG0, MJ_VM);
            a.call_abs(CALL_TMP, super::abi::jit_leaf_context as *const () as usize);
        }
        a.cbz(RET0, miss);
        a.bind(ready);
        emit_leaf_capacity(a, slots, miss);
    }
}

/// The destination is already guarded by the caller. A miss in an argument
/// expression unwinds speculative temporaries and replays the outer INIT.
fn emit_inlined_leaf_call<const SPECULATIVE: bool>(
    a: &mut Assembler,
    abi: &ZvalAbi,
    leaf: &InlinedLeafCall,
    dst: Option<u32>,
    slow_init: Label,
    lbl_stub_clone: Label,
    pinned_tables: &mut PinnedTables,
) {
    // Class guards use SCR0 and SCR3. Keep the receiver in SCR1 until
    // the selected arm reads its properties. Only a local receiver that
    // needs GC bookkeeping must survive a clone or subtype bridge.
    match leaf.receiver {
        UserCallReceiver::None => {}
        UserCallReceiver::This => {
            a.cbz(MJ_THIS, slow_init);
            a.mov(MJ_SCR1, MJ_THIS);
        }
        UserCallReceiver::Cv(obj_cv) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, slow_init);
            a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, obj_cv, MJ_SCR3);
            a.add_imm(MJ_SCR1, MJ_SCR1, abi.zobj_rc_delta as u16);
            if SPECULATIVE {
                // An aborted argument must not publish a new GC root.
                a.ldr_w(MJ_SCR0, MJ_SCR1, abi.zobj_gc_idx_off);
                a.cbz_w(MJ_SCR0, slow_init);
            } else {
                a.str(MJ_SCR1, SP, OFF_CV_OBJ);
            }
        }
        _ => unreachable!(),
    }

    let lbl_done = a.label();
    if leaf.receiver != UserCallReceiver::None {
        a.ldr(MJ_SCR0, MJ_SCR1, abi.zobj_ce_off);
        a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
    }

    for (idx, arm) in leaf.arms.iter().enumerate() {
        let lbl_next = if idx + 1 < leaf.arms.len() {
            a.label()
        } else {
            slow_init
        };
        if let Some(ce_id) = arm.ce_id {
            a.cmp_class(MJ_SCR0, ce_id, MJ_SCR3);
            a.b_cond(Cond::Ne, lbl_next);
        }
        match &arm.body {
            InlinedLeafBody::ConstReturn(raw) => {
                if let Some(dst) = dst {
                    a.mov_imm64(RET0, raw[0]);
                    a.mov_imm64(RET1, raw[1]);
                    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                }
            }
            InlinedLeafBody::ThisPropRead {
                prop_slot,
                non_null,
                required_tag_mask,
                return_class,
            } => {
                a.ldr_w(MJ_SCR2, MJ_SCR1, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR3, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR2, MJ_SCR3);
                a.b_cond(Cond::Ne, slow_init);
                a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_props_borrow_off);
                a.cbnz(MJ_SCR2, slow_init);
                a.ldrb(MJ_SCR2, MJ_SCR1, abi.zobj_props_tag_off);
                let lbl_heap = a.label();
                let lbl_got_props = a.label();
                a.cmp_w_imm(MJ_SCR2, 5);
                a.b_cond(Cond::Eq, lbl_heap);
                a.cbz_w(MJ_SCR2, slow_init);
                a.add_imm(MJ_SCR1, MJ_SCR1, abi.zobj_props_inline_off as u16);
                a.b(lbl_got_props);
                a.bind(lbl_heap);
                a.ldr(MJ_SCR1, MJ_SCR1, abi.zobj_props_ptr_off);
                a.bind(lbl_got_props);
                a.ldp_slot(RET0, RET1, MJ_SCR1, *prop_slot as u32, MJ_SCR3);
                // Check defined, non-ref, and optional return type tag mask.
                a.uxtb(MJ_SCR3, RET0);
                if *non_null {
                    // The first read would release a temporary before the
                    // return. Leave arrays and unrooted objects to that path.
                    let accepted =
                        plain_tag_mask(abi) & !((1 << abi.tag_null) | (1 << abi.tag_arr));
                    a.branch_tag(MJ_SCR3, accepted, MJ_SCR4, OutsideMask(slow_init));
                }
                if let Some(class) = return_class {
                    let valid = a.label();
                    if let Some(tags) = required_tag_mask
                        && *tags != 0
                    {
                        a.branch_tag(MJ_SCR3, *tags, MJ_SCR4, InMask(valid));
                    }
                    a.cmp_w_imm(MJ_SCR3, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, slow_init);
                    a.ldr(MJ_SCR4, RET1, abi.zobj_rc_delta + abi.zobj_ce_off);
                    a.ldr_w(MJ_SCR4, MJ_SCR4, abi.ce_rc_id_off);
                    a.cmp_class(MJ_SCR4, *class, MJ_SCR5);
                    a.b_cond(Cond::Eq, valid);
                    // A subtype or interface match needs the inheritance table.
                    a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
                    emit_subtype_check(a, abi, RET1, MJ_SCR4, *class, pinned_tables);
                    a.cbz(RET0, slow_init);
                    a.load_scratch(RET0, RET1);
                    a.uxtb(MJ_SCR3, RET0);
                    a.bind(valid);
                } else {
                    emit_guard_return_tag(a, abi, *required_tag_mask, slow_init);
                }
                if let Some(dst) = dst {
                    if SPECULATIVE || *non_null {
                        // An abort drops the speculative copy. For an object
                        // that release must also be invisible to the collector.
                        let plain = a.label();
                        a.cmp_w_imm(MJ_SCR3, abi.tag_obj as u16);
                        a.b_cond(Cond::Ne, plain);
                        a.ldr_w(MJ_SCR4, RET1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
                        a.cbz_w(MJ_SCR4, slow_init);
                        a.bind(plain);
                    }
                    if let Some(tags) = required_tag_mask {
                        let object = u32::from(return_class.is_some()) << abi.tag_obj;
                        emit_retain_plain(a, abi, tags | object);
                    } else if *non_null {
                        emit_retain_plain(a, abi, plain_tag_mask(abi));
                    } else {
                        // A mixed return can still contain a resource.
                        let cloned = a.label();
                        a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(cloned));
                        a.bl(lbl_stub_clone);
                        a.bind(cloned);
                    }
                    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    // Discarding an owned result can notify the collector.
                    a.branch_tag(
                        MJ_SCR3,
                        abi.scalar_tag_mask,
                        MJ_SCR4,
                        OutsideMask(slow_init),
                    );
                }
            }
        }
        if idx + 1 < leaf.arms.len() {
            a.b(lbl_done);
            a.bind(lbl_next);
        }
    }
    a.bind(lbl_done);
    if !SPECULATIVE && matches!(leaf.receiver, UserCallReceiver::Cv(_)) {
        // A local receiver releases an owner. Implicit $this only ends a read.
        let rooted = a.label();
        a.ldr(ARG0, SP, OFF_CV_OBJ);
        a.ldr_w(MJ_SCR1, ARG0, abi.zobj_gc_idx_off);
        a.cbnz_w(MJ_SCR1, rooted);
        a.ldr_w(MJ_SCR1, ARG0, abi.zobj_flags_off);
        a.mov_imm64(MJ_SCR2, oflags::FREE_CALLED as u64);
        a.tst_w(MJ_SCR1, MJ_SCR2);
        a.b_cond(Cond::Ne, rooted);
        a.call_abs(CALL_TMP, jit_note_obj_possible_root as *const () as usize);
        a.bind(rooted);
    }
}

/// Prove that the entire constructor just copies each required argument
/// into the corresponding declared slot. No conversions, hooks, default-value
/// destruction or observable PHP calls may be skipped.
fn simple_param_kind(ty: Option<&TypeDecl>) -> Option<u8> {
    let Some(t) = ty else {
        return Some(0);
    };
    if !t.classes.is_empty() {
        return None;
    }
    match t.mask {
        mask::LONG => Some(1),
        mask::BOOL => Some(2),
        mask::DOUBLE => Some(3),
        mask::STRING => Some(4),
        _ => None,
    }
}

fn initializer_plan(ce: &Rc<ClassEntry>) -> Option<InitPropsPlan> {
    initializer_plan_with(ce, simple_param_kind)
}

fn initializer_plan_with(
    ce: &Rc<ClassEntry>,
    param_kind: fn(Option<&TypeDecl>) -> Option<u8>,
) -> Option<InitPropsPlan> {
    let ctor = ce.magic.ctor.as_ref()?;
    let FuncBody::User(oa) = &ctor.body else {
        return None;
    };
    let n = ctor.params.len();
    if !(1..=8).contains(&n)
        || !ce.plain_instantiation
        || !ce.defaults_ready.get()
        || !ce.statics_ready.get()
        || ce.flags & (cflags::DEPRECATED | cflags::NONPLAIN_PROPS | cflags::READONLY) != 0
        || ce.magic.dtor.is_some()
        || ce.slots.len() < n
        || ce.slots.len() > 16
        || !ce.defaults.try_borrow().ok()?.iter().all(|v| {
            matches!(
                v,
                Zval::Undef
                    | Zval::Null
                    | Zval::Bool(_)
                    | Zval::Long(_)
                    | Zval::Double(_)
                    | Zval::Str(_)
            )
        })
        || ctor.scope != Some(ce.id)
        || ctor.visibility() != acc::PUBLIC
        || ctor.hook.is_some()
        || ctor.ret_type.is_some()
        || !is_frameless_eligible(ctor, oa)
        || oa.ops.len() != 3 * n + 1
    {
        return None;
    }
    let mut slots = [0u8; 8];
    let mut kinds = [0u8; 8];
    for (i, param) in ctor.params.iter().enumerate() {
        let recv = &oa.ops[i];
        let assign = &oa.ops[n + 2 * i];
        let data = &oa.ops[n + 2 * i + 1];
        let (Operand::Const(pos), Operand::Const(name)) = (recv.op1, assign.op2) else {
            return None;
        };
        let Zval::Str(name) = oa.literals.get(name as usize)? else {
            return None;
        };
        let prop = ce.props.get(name)?;
        let kind = param_kind(param.ty.as_ref())?;
        if param.default.is_some()
            || param.by_ref
            || recv.code != Opcode::Recv
            || recv.result != Operand::Cv(i as u32)
            || !matches!(oa.literals.get(pos as usize)?, Zval::Long(k) if *k == i as i64 + 1)
            || assign.code != Opcode::AssignObj
            || !assign.op1.is_unused()
            || !assign.result.is_unused()
            || assign.ext != 0
            || data.code != Opcode::OpData
            || data.op1 != recv.result
            || prop.slot as usize >= ce.slots.len()
            || (prop.ty.is_some() && prop.ty != param.ty)
            || (prop.ce != ce.id && prop.visibility() != acc::PUBLIC)
            || prop.is_static()
            || prop.is_readonly()
            || prop.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET | acc::DEPRECATED) != 0
            || prop.has_hooks()
            || prop.is_virtual()
        {
            return None;
        }
        slots[i] = prop.slot as u8;
        kinds[i] = kind;
    }
    let ret = oa.ops.last()?;
    let ce_ptr = Rc::as_ptr(ce) as usize;
    match (ret.code, ret.op1) {
        (Opcode::Return, Operand::Unused) => Some(InitPropsPlan {
            ce_ptr,
            arity: n as u8,
            slots,
            kinds,
        }),
        (Opcode::Return, Operand::Const(k))
            if matches!(oa.literals.get(k as usize)?, Zval::Null) =>
        {
            Some(InitPropsPlan {
                ce_ptr,
                arity: n as u8,
                slots,
                kinds,
            })
        }
        _ => None,
    }
}

/// A single array argument built from consecutive declared property reads.
/// No user code can observe the intermediate array or the constructor frame.
struct PropertyListInitializer {
    source: ClassId,
    class: ClassId,
    slot: usize,
    frame_slots: usize,
    reads: Box<[usize]>,
}

fn property_list_initializer(
    oa: &OpArray,
    scope: Option<ClassId>,
    ip: usize,
    targets: &[bool],
) -> Option<(PropertyListInitializer, u32, usize)> {
    let new = &oa.ops[ip];
    let (Operand::Const(_), Operand::Tmp(dst)) = (new.op1, new.result) else {
        return None;
    };
    let next = new.jmp as usize;
    let [pairs @ .., send, call] = oa.ops.get(ip + 1..next)? else {
        return None;
    };
    let (pairs, []) = pairs.as_chunks::<2>() else {
        return None;
    };
    if next >= oa.ops.len()
        || !(1..=8).contains(&pairs.len())
        || targets[ip + 1..next].contains(&true)
        || send.code != Opcode::SendVal
        || send.ext & crate::compile::expr::SEND_ARGS != 1
        || !send.op2.is_unused()
        || call.code != Opcode::DoFcall
        || !call.result.is_unused()
    {
        return None;
    }
    let Operand::Tmp(array) = send.op1 else {
        return None;
    };
    if array == dst {
        return None;
    }
    let ce = oa.cached_class(ip)?;
    let ctor = ce.magic.ctor.as_ref()?;
    if ctor.params.len() != 1 {
        return None;
    }
    let plan = initializer_plan_with(&ce, |ty| {
        ty.is_none_or(|t| t.classes.is_empty() && t.mask == mask::ARRAY)
            .then_some(0)
    })?;
    let source = scope?;
    let reads = crate::class::query_class_by_id(source, |owner| {
        if owner.flags & cflags::NONPLAIN_PROPS != 0 || owner.has_internal_property_handlers {
            return None;
        }
        let mut reads = Vec::with_capacity(pairs.len());
        for (i, [fetch, add]) in pairs.iter().enumerate() {
            let (Operand::Const(name), Operand::Tmp(tmp)) = (fetch.op2, fetch.result) else {
                return None;
            };
            let Zval::Str(name) = oa.literals.get(name as usize)? else {
                return None;
            };
            let info = owner.props.get(name)?;
            let expected = if i == 0 {
                Opcode::InitArray
            } else {
                Opcode::AddArrayElement
            };
            if fetch.code != Opcode::FetchObjR
                || !fetch.op1.is_unused()
                || tmp == array
                || tmp == dst
                || info.ce != source
                || info.is_static()
                || info.is_virtual()
                || info.has_hooks()
                || info.flags & acc::DEPRECATED != 0
                || add.code != expected
                || add.ext != 0
                || add.op1 != fetch.result
                || !add.op2.is_unused()
                || add.result != send.op1
            {
                return None;
            }
            reads.push(info.slot as usize);
        }
        Some(reads.into_boxed_slice())
    })??;
    Some((
        PropertyListInitializer {
            source,
            class: ce.id,
            slot: plan.slots[0] as usize,
            frame_slots: ctor.op_array()?.num_slots as usize,
            reads,
        },
        dst,
        next,
    ))
}

extern "C" fn jit_new_property_list(
    vm: &Vm<'_>,
    this: &ZObject,
    plan: &PropertyListInitializer,
    out: &mut Zval,
) -> usize {
    if this.ce.id != plan.source
        || this.flags.get() & BLOCKED_OBJ_FLAGS != 0
        || super::abi::jit_can_inline_leaf(vm, plan.frame_slots) == 0
        || vm.abandoning
        || !crate::mem::has_reference_headroom()
    {
        return 0;
    }
    let Ok(props) = this.props.try_borrow() else {
        return 0;
    };
    for &slot in &plan.reads {
        if this.slot_flag(slot) != 0
            || !matches!(
                props.get(slot),
                Some(Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_))
            )
        {
            return 0;
        }
    }
    // Allocate in opcode order. A growing object store can consume the
    // initial headroom. Recheck before INIT_ARRAY, whose packed storage
    // and header need at most one small-allocation chunk and one slab.
    let _infallible = crate::mem::infallible();
    let object = ZObj::from_defaults_owned(crate::class::class_by_id(plan.class));
    if crate::mem::overflow_pending() || !crate::mem::has_reference_headroom() {
        return 0;
    }
    // Like INIT_ARRAY followed by up to seven appends, this allocates
    // exactly one minimum-sized packed buffer before the array header.
    let list =
        crate::array::ZArray::from_exact_values(plan.reads.iter().map(|&slot| props[slot].clone()));
    object.props.borrow_mut()[plan.slot] = Zval::arr(list);
    // The array contains no collectable values. Only the extra constructor
    // receiver would enqueue a possible root on return.
    object.note_possible_root();
    *out = Zval::Obj(object);
    1 + usize::from(vm.safepoint.get() != 0)
}

#[allow(clippy::too_many_arguments)]
/// Check whether a user function/method is eligible for `jit_call_user_framed_direct`.
pub(super) fn is_framed_direct_eligible(func: &FuncRef, oa: &OpArray) -> bool {
    !oa.is_generator
        && oa.auto_globals.is_empty()
        && !func.is_variadic()
        && func.flags & (acc::RETURN_REFERENCE | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD)
            == 0
        && func.accepts_positional_values(func.required as usize)
}

/// A literal self:: or parent:: can name an instance method without
/// consulting the receiver's overrides. Constructors use the effective
/// constructor of the lookup class, including inherited declarations.
fn forwarded_instance_method(
    oa: &OpArray,
    ip: usize,
    scope: ClassId,
    mode: EmitMode,
) -> Option<ResolvedUserCall> {
    let op = &oa.ops[ip];
    let Operand::Const(ci) = op.op2 else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(ci as usize)? else {
        return None;
    };
    crate::opcode::adjacent_call_end(&oa.ops, ip)?;
    let lexical = crate::class::class_by_id(scope);
    let target = match op.ext & 0xff {
        fetch_class::SELF => &lexical,
        fetch_class::PARENT => lexical.parent.as_ref()?,
        _ => return None,
    };
    if target.is_trait() || target.is_interface() || op.ext & crate::opcode::PARENT_HOOK != 0 {
        return None;
    }
    let method = if name.eq_ignore_ascii_case(b"__construct") {
        // Like INIT_STATIC_METHOD_CALL this is an ordinary forwarded call,
        // not NEW. The original constructor frame retains failure ownership.
        let ctor = target.magic.ctor.as_ref()?;
        if ctor.flags & (acc::PRIVATE | acc::STATIC | acc::CHANGED) != 0 || ctor.hook.is_some() {
            return None;
        }
        ctor
    } else {
        let method = target.methods.get(&name.to_ascii_lowercase())?;
        if method.flags & (acc::STATIC | acc::CTOR | acc::CHANGED) != 0
            || method.scope != Some(target.id)
            || (method.visibility() == acc::PRIVATE && target.id != scope)
        {
            return None;
        }
        method
    };
    let FuncBody::User(body) = &method.body else {
        return None;
    };
    if !is_frameless_eligible(method, body)
        && (mode.is_frameless() || !is_framed_direct_eligible(method, body))
    {
        return None;
    }
    Some((None, method.clone(), body.clone()))
}

/// A lexical NEW has no class cache. The declaring class is fixed even
/// in an inherited method. Keep late static binding on the VM path.
fn lexical_constructor(op: &Op, scope: Option<ClassId>) -> Option<Rc<ClassEntry>> {
    if !op.op1.is_unused() || op.ext & 0xff != fetch_class::SELF {
        return None;
    }
    let ce = crate::class::class_by_id(scope?);
    (ce.statics_ready.get()
        && ce.flags & cflags::DEPRECATED == 0
        && ce.magic.dtor.is_none()
        && ce.magic.ctor.as_ref()?.scope == Some(ce.id))
    .then_some(ce)
}

#[allow(clippy::too_many_arguments)]
fn analyze_virtual_user_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    mode: EmitMode,
    virtual_builtins: &HashMap<usize, VirtualBuiltinCall>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, VirtualUserCall> {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut out = HashMap::new();
    let mut i = 0usize;

    while i < ops.len() {
        if let Some(vb) = virtual_builtins.get(&i) {
            i = vb.do_ip + 1;
            continue;
        }
        if let Some(leaf) = inlined_leaf_calls.get(&i)
            && (leaf.do_ip + 1 >= ops.len()
                || (!matches!(leaf.receiver, UserCallReceiver::Cv(_)) && !leaf.has_fallback_body()))
        {
            i = leaf.do_ip + 1;
            continue;
        }
        let op = &ops[i];

        // Determine receiver + cached callee arms (up to 4 PIC arms + megamorphic fallback for methods).
        let mut relative_scope = None;
        let mut megamorphic_method = None;
        let (receiver, arms): (UserCallReceiver, Vec<ResolvedUserCall>) = match op.code {
            Opcode::InitMethodCall if op.ext != 0 => {
                let site = op.ext & !METHOD_NAME_LOWERCASE;
                let recv = match op.op1 {
                    Operand::Unused => UserCallReceiver::This,
                    Operand::Cv(cv) => UserCallReceiver::Cv(cv),
                    Operand::Tmp(t) => UserCallReceiver::Tmp(t),
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                let entries = oa.method_cache.entries_at(site);
                let mut resolved = Vec::new();
                if entries.is_empty() {
                    // Seed cold `$this->method(...)` directly from `expected_this_ce` or
                    // `scope_id` so eagerly compiled frameless callees (like `ArrayAdapter::hasItem`
                    // calling `$this->getCurrentTime()`) virtualize on compile 1 without
                    // materializing and triggering a frameless-pause cascade!
                    // Emitted code still guards `this.ce.id == ce_id` at runtime.
                    if matches!(recv, UserCallReceiver::This)
                        && let Some(ce_id) = expected_this_ce.or(scope_id)
                        && let Operand::Const(name_ci) = op.op2
                        && let Some(Zval::Str(mname)) = literals.get(name_ci as usize)
                    {
                        let lc = if op.ext & METHOD_NAME_LOWERCASE != 0 {
                            mname.clone()
                        } else {
                            mname.to_ascii_lowercase()
                        };
                        let maybe = crate::class::query_class_by_id(ce_id, |ce| {
                            let m = ce.methods.get(&lc)?;
                            let vis_ok = m.visibility() == acc::PUBLIC
                                || m.scope == scope_id
                                || (m.visibility() == acc::PROTECTED && scope_id == Some(ce_id));
                            if vis_ok
                                && let FuncBody::User(callee_oa) = &m.body
                                && !m.is_static()
                                && (is_frameless_eligible(m, callee_oa)
                                    || (!mode.is_frameless()
                                        && is_framed_direct_eligible(m, callee_oa)))
                            {
                                Some((Some(ce_id), m.clone(), callee_oa.clone()))
                            } else {
                                None
                            }
                        })
                        .flatten();
                        if let Some(item) = maybe {
                            resolved.push(item);
                        }
                    }
                    // Cold zero-argument calls can resolve a traversal's next
                    // receiver at runtime. Keep sends on the normal path until
                    // the function JIT has seen their argument types.
                    if resolved.is_empty()
                        && (matches!(recv, UserCallReceiver::This)
                            || !ops
                                .get(i + 1)
                                .is_some_and(|next| next.code == Opcode::DoFcall))
                    {
                        cold_sites.push(i as u32);
                        i += 1;
                        continue;
                    }
                }
                for (ce_id, method_idx) in &entries {
                    let maybe = crate::class::query_class_by_id(*ce_id, |ce| {
                        let (_, m) = ce.methods.get_index(*method_idx)?;
                        if let FuncBody::User(callee_oa) = &m.body
                            && !m.is_static()
                            && (is_frameless_eligible(m, callee_oa)
                                || (!mode.is_frameless()
                                    && is_framed_direct_eligible(m, callee_oa)))
                        {
                            Some((Some(*ce_id), m.clone(), callee_oa.clone()))
                        } else {
                            None
                        }
                    })
                    .flatten();
                    if let Some(item) = maybe {
                        resolved.push(item);
                    }
                }
                if let Operand::Const(name_ci) = op.op2
                    && let Some(Zval::Str(mname)) = literals.get(name_ci as usize)
                    // The first observed receiver need not represent the rest of a
                    // traversal. Keep the cached arm first, then resolve misses.
                    && (!matches!(recv, UserCallReceiver::This) || entries.len() >= 2 || resolved.is_empty())
                {
                    let lc = if op.ext & METHOD_NAME_LOWERCASE != 0 {
                        mname.clone()
                    } else {
                        mname.to_ascii_lowercase()
                    };
                    megamorphic_method = Some(MethodMiss {
                        name: lc,
                        scope: scope_id,
                        cold_cache: (entries.is_empty() && site != 0)
                            .then_some((&oa.method_cache, site)),
                    });
                }
                if resolved.is_empty() && megamorphic_method.is_none() {
                    i += 1;
                    continue;
                }
                (recv, resolved)
            }
            Opcode::InitStaticMethodCall
                if op.op1.is_unused()
                    && let Some(scope) = scope_id
                    && let Some(item) = forwarded_instance_method(oa, i, scope, mode) =>
            {
                let constructor = item.1.flags & acc::CTOR != 0;
                (
                    UserCallReceiver::Forwarded { scope, constructor },
                    vec![item],
                )
            }
            Opcode::InitStaticMethodCall if op.jmp != 0 => {
                let entries = oa.static_method_cache.entries_at(op.jmp);
                if entries.is_empty() {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                }
                if entries.len() != 1 {
                    i += 1;
                    continue;
                }
                let (ce_id, method_idx) = entries[0];
                if op.op1.is_unused() {
                    // A cache entry from another lexical scope cannot prove
                    // visibility. The called class is checked at the call site.
                    let Some(scope) = scope_id else {
                        i += 1;
                        continue;
                    };
                    if oa
                        .static_method_cache
                        .get_scoped(op.jmp, ce_id, Some(scope))
                        != Some(method_idx)
                    {
                        i += 1;
                        continue;
                    }
                    relative_scope = Some((scope, ce_id));
                }
                let Some(item) = crate::class::query_class_by_id(ce_id, |ce| {
                    let (_, m) = ce.methods.get_index(method_idx)?;
                    if m.flags & acc::STATIC != 0
                        && let FuncBody::User(callee_oa) = &m.body
                        && (is_frameless_eligible(m, callee_oa)
                            || (!mode.is_frameless() && is_framed_direct_eligible(m, callee_oa)))
                    {
                        Some((None, m.clone(), callee_oa.clone()))
                    } else {
                        None
                    }
                })
                .flatten() else {
                    i += 1;
                    continue;
                };
                let receiver = if item.1.scope == Some(ce_id) {
                    UserCallReceiver::None
                } else {
                    // Keep relative forwarding and unrepresentable class IDs
                    // on the VM path. A named cache hit already proves visibility.
                    if !matches!(op.op1, Operand::Const(_))
                        || crate::opcode::adjacent_call_end(ops, i).is_none()
                        || ce_id as usize > super::abi::CALL_CONTEXT_MASK
                        || !is_frameless_eligible(&item.1, &item.2)
                    {
                        i += 1;
                        continue;
                    }
                    UserCallReceiver::InheritedStatic(ce_id)
                };
                (receiver, vec![item])
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let Some(func) = oa.cached_function(i) else {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                };
                let FuncBody::User(callee_oa) = &func.body else {
                    i += 1;
                    continue;
                };
                if !is_frameless_eligible(&func, callee_oa)
                    && (mode.is_frameless() || !is_framed_direct_eligible(&func, callee_oa))
                {
                    i += 1;
                    continue;
                }
                (
                    UserCallReceiver::None,
                    vec![(None, func.clone(), callee_oa.clone())],
                )
            }
            Opcode::InitDynamicCall if matches!(op.op2, Operand::Cv(_)) => {
                let Operand::Cv(cv) = op.op2 else {
                    unreachable!()
                };
                (UserCallReceiver::DynamicClosureCv(cv), Vec::new())
            }
            Opcode::InitDynamicCall if matches!(op.op2, Operand::Tmp(_)) => {
                let Operand::Tmp(tmp) = op.op2 else {
                    unreachable!()
                };
                (UserCallReceiver::DynamicClosureTmp(tmp), Vec::new())
            }
            Opcode::New if matches!(op.op1, Operand::Const(_)) && oa.cached_class(i).is_none() => {
                // Eager compilation can precede the first autoload. Let the
                // VM resolve the class and refresh the caller after warmup.
                cold_sites.push(i as u32);
                i += 1;
                continue;
            }
            Opcode::New
                if matches!(op.op1, Operand::Const(_))
                    && let Operand::Tmp(dst_tmp) = op.result
                    && let Some(ce) = oa.cached_class(i)
                    && let Some(plan) = initializer_plan(&ce) =>
            {
                (UserCallReceiver::InitProps { plan, dst_tmp }, Vec::new())
            }
            Opcode::New
                if let Operand::Tmp(dst_tmp) = op.result
                    && let Some(ce) = oa.cached_class(i).or_else(|| {
                        crate::opcode::adjacent_call_end(ops, i)?;
                        lexical_constructor(op, scope_id)
                    })
                    && (!mode.is_frameless() || ce.magic.dtor.is_none())
                    && ce.plain_instantiation
                    && ce.defaults_ready.get()
                    && let Some(ctor) = &ce.magic.ctor
                    && (ctor.flags & acc::PUBLIC != 0 || ctor.scope == scope_id)
                    && let FuncBody::User(ctor_oa) = &ctor.body
                    && (is_frameless_eligible(ctor, ctor_oa)
                        || (!mode.is_frameless() && is_framed_direct_eligible(ctor, ctor_oa))) =>
            {
                (
                    UserCallReceiver::NewObject {
                        ce_ptr: Rc::as_ptr(&ce) as usize,
                        dst_tmp,
                    },
                    vec![(Some(ce.id), ctor.clone(), ctor_oa.clone())],
                )
            }
            _ => {
                i += 1;
                continue;
            }
        };

        // Scan forward to matching DoFcall (0..=8 positional args, pure intermediate ops allowed).
        let mut args: Vec<VirtualArg> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;
        let mut allow_jump_target_at = usize::MAX;

        while p < max_end {
            // Recognize simple ternary inside arg list (e.g., `$preserveKeys ? $key : null` in Laravel `groupBy`!):
            // `p: JmpZ(cond, p+3), p+1: QmAssign(t, a), p+2: Jmp(p+4), p+3: QmAssign(t, b)` (jumps only to p+3 and p+4).
            if (!jump_targets[p] || p == allow_jump_target_at)
                && p + 4 < max_end
                && ops[p].code == Opcode::JmpZ
                && ops[p].jmp as usize == p + 3
                && is_readable_op(ops[p].op1)
                && !matches!(ops[p].op1, Operand::Tmp(_))
                && !jump_targets[p + 1]
                && ops[p + 1].code == Opcode::QmAssign
                && let Operand::Tmp(dst) = ops[p + 1].result
                && is_readable_op(ops[p + 1].op1)
                && !matches!(ops[p + 1].op1, Operand::Tmp(_))
                && !jump_targets[p + 2]
                && ops[p + 2].code == Opcode::Jmp
                && ops[p + 2].jmp as usize == p + 4
                && ops[p + 3].code == Opcode::QmAssign
                && ops[p + 3].result == Operand::Tmp(dst)
                && is_readable_op(ops[p + 3].op1)
                && !matches!(ops[p + 3].op1, Operand::Tmp(_))
                && !produced_tmps.contains(&dst)
            {
                produced_tmps.push(dst);
                inter_ops.push(VirtualInterOp::TernarySelect {
                    cond: ops[p].op1,
                    true_val: ops[p + 1].op1,
                    false_val: ops[p + 3].op1,
                    dst_tmp: dst,
                });
                p += 4;
                allow_jump_target_at = p;
                continue;
            }
            if jump_targets[p] && p != allow_jump_target_at {
                ok = false;
                break;
            }
            let cur = &ops[p];
            // Recognize `$this->prop[$key] ?? $fallback` (`FetchObjIs`/`FetchObjR` + `FetchDimIs` + `Coalesce` + `QmAssign`)
            // without allocating intermediate `Tmp`s or cloning the property array!
            if p + 4 < max_end
                && matches!(cur.code, Opcode::FetchObjR | Opcode::FetchObjIs)
                && cur.op1.is_unused()
                && let Operand::Tmp(prop_tmp) = cur.result
                && !jump_targets[p + 1]
                && ops[p + 1].code == Opcode::FetchDimIs
                && ops[p + 1].op1 == Operand::Tmp(prop_tmp)
                && (matches!(ops[p + 1].op2, Operand::Cv(_) | Operand::Const(_))
                    || matches!(ops[p + 1].op2, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && let Operand::Tmp(dim_tmp) = ops[p + 1].result
                && !jump_targets[p + 2]
                && ops[p + 2].code == Opcode::Coalesce
                && ops[p + 2].op1 == Operand::Tmp(dim_tmp)
                && ops[p + 2].jmp as usize == p + 4
                && let Operand::Tmp(dst) = ops[p + 2].result
                && !jump_targets[p + 3]
                && ops[p + 3].code == Opcode::QmAssign
                && ops[p + 3].result == Operand::Tmp(dst)
                && (matches!(ops[p + 3].op1, Operand::Cv(_) | Operand::Const(_))
                    || matches!(ops[p + 3].op1, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && !produced_tmps.contains(&dst)
                && let Some(prop_slot) = resolve_this_prop_slot(
                    oa,
                    scope_id,
                    expected_this_ce,
                    cur.ext,
                    cur.op2,
                    literals,
                )
            {
                produced_tmps.push(dst);
                inter_ops.push(VirtualInterOp::CoalesceThisPropDim {
                    prop_slot,
                    key: ops[p + 1].op2,
                    fallback: ops[p + 3].op1,
                    dst_tmp: dst,
                });
                p += 4;
                allow_jump_target_at = p;
                continue;
            }
            // Keep the property read on the null edge. The intermediate
            // fetch and QM_ASSIGN collapse into a single owned argument.
            if p + 3 < max_end
                && cur.code == Opcode::Coalesce
                && cur.jmp as usize == p + 3
                && let Operand::Cv(cv) = cur.op1
                && let Operand::Tmp(dst) = cur.result
                && !jump_targets[p + 1..=p + 2].contains(&true)
                && let fetch = &ops[p + 1]
                && fetch.code == Opcode::FetchObjR
                && fetch.op1.is_unused()
                && let Operand::Tmp(scratch) = fetch.result
                && ops[p + 2].code == Opcode::QmAssign
                && ops[p + 2].op1 == fetch.result
                && ops[p + 2].result == cur.result
                && !produced_tmps.contains(&dst)
                && !produced_tmps.contains(&scratch)
                && let Some(slot) = declared_this_prop_slot(scope_id, fetch.op2, literals)
            {
                produced_tmps.push(dst);
                if scratch != dst {
                    produced_tmps.push(scratch);
                }
                inter_ops.push(VirtualInterOp::CoalesceThisProp {
                    cv,
                    slot,
                    dst_tmp: dst,
                });
                p += 3;
                allow_jump_target_at = p;
                continue;
            }
            // Recognize general `Coalesce(val, p+2) + QmAssign(fallback)` inside arg list.
            if p + 2 < max_end
                && cur.code == Opcode::Coalesce
                && cur.jmp as usize == p + 2
                && (matches!(cur.op1, Operand::Cv(_) | Operand::Const(_))
                    || matches!(cur.op1, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && let Operand::Tmp(dst) = cur.result
                && !jump_targets[p + 1]
                && ops[p + 1].code == Opcode::QmAssign
                && ops[p + 1].result == Operand::Tmp(dst)
                && (matches!(ops[p + 1].op1, Operand::Cv(_) | Operand::Const(_))
                    || matches!(ops[p + 1].op1, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && !produced_tmps.contains(&dst)
            {
                produced_tmps.push(dst);
                inter_ops.push(VirtualInterOp::Coalesce {
                    val: cur.op1,
                    fallback: ops[p + 1].op1,
                    dst_tmp: dst,
                });
                p += 2;
                allow_jump_target_at = p;
                continue;
            }
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    if !cur.op2.is_unused() || !is_readable_op(cur.op1) {
                        ok = false;
                        break;
                    }
                    args.push(VirtualArg::Op(cur.op1));
                }
                // A positional property send needs a writable path only if the
                // resolved parameter takes a reference. Each direct arm and
                // the runtime method/closure lookup check the supplied prefix.
                Opcode::PathBegin
                    if !matches!(receiver, UserCallReceiver::InitProps { .. })
                        && cur.ext == path_base::THIS
                        && cur.op1.is_unused()
                        && p + 2 < max_end
                        && !jump_targets[p + 1]
                        && !jump_targets[p + 2]
                        && ops[p + 1].code == Opcode::PathObj
                        && ops[p + 2].code == Opcode::SendVarEx
                        && ops[p + 2].op1 == Operand::Path
                        && ops[p + 2].op2.is_unused()
                        && let Some(slot) =
                            declared_this_prop_slot(scope_id, ops[p + 1].op2, literals) =>
                {
                    args.push(VirtualArg::ThisProp(slot));
                    p += 3;
                    continue;
                }
                // $v !== null ? (string) $v : null. Neither branch
                // performs a call. Check every elided temporary before
                // executing the cast so a miss can replay the full span.
                Opcode::IsNotIdentical
                    if p + 6 < max_end
                        && let (Operand::Cv(cv), Operand::Const(ci), Operand::Tmp(test)) =
                            (cur.op1, cur.op2, cur.result)
                        && matches!(literals.get(ci as usize), Some(Zval::Null))
                        && !jump_targets[p + 1..=p + 4].contains(&true)
                        && ops[p + 1].code == Opcode::JmpZ
                        && ops[p + 1].op1 == cur.result
                        && ops[p + 1].jmp as usize == p + 5
                        && ops[p + 2].code == Opcode::Cast
                        && ops[p + 2].op1 == cur.op1
                        && ops[p + 2].ext == crate::compile::expr::CAST_STRING
                        && let Operand::Tmp(converted) = ops[p + 2].result
                        && ops[p + 3].code == Opcode::QmAssign
                        && ops[p + 3].op1 == ops[p + 2].result
                        && let Operand::Tmp(dst_tmp) = ops[p + 3].result
                        && ops[p + 4].code == Opcode::Jmp
                        && ops[p + 4].jmp as usize == p + 6
                        && ops[p + 5].code == Opcode::QmAssign
                        && ops[p + 5].op1 == cur.op2
                        && ops[p + 5].result == ops[p + 3].result
                        && ops[p + 6].code == Opcode::SendVal
                        && ops[p + 6].op1 == ops[p + 3].result
                        && ops[p + 6].op2.is_unused()
                        && [test, converted, dst_tmp].iter().all(|t| {
                            !produced_tmps.contains(t)
                                && !args.contains(&VirtualArg::Op(Operand::Tmp(*t)))
                        }) =>
                {
                    for slot in [test, converted, dst_tmp] {
                        if !produced_tmps.contains(&slot) {
                            produced_tmps.push(slot);
                        }
                    }
                    inter_ops.push(VirtualInterOp::ScalarCast {
                        cv,
                        kind: ops[p + 2].ext,
                        preserve_null: true,
                        dst_tmp,
                    });
                    args.push(VirtualArg::Op(Operand::Tmp(dst_tmp)));
                    p += 7;
                    continue;
                }
                Opcode::Cast
                    if let Some((cv, dst_tmp)) =
                        positional_cast(ops, p, jump_targets, &produced_tmps) =>
                {
                    produced_tmps.push(dst_tmp);
                    inter_ops.push(VirtualInterOp::ScalarCast {
                        cv,
                        kind: cur.ext,
                        preserve_null: false,
                        dst_tmp,
                    });
                }
                Opcode::FetchThis => {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThis { dst_tmp: dst });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchObjR | Opcode::FetchObjIs if cur.op1.is_unused() => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(prop_slot) = resolve_this_prop_slot(
                            oa,
                            scope_id,
                            expected_this_ce,
                            cur.ext,
                            cur.op2,
                            literals,
                        )
                    {
                        // Recognize `FetchObjR($this, prop) -> t1; Clone(t1) -> t2` (e.g., `clone $this->cursor`!)
                        if p + 1 < max_end
                            && !jump_targets[p + 1]
                            && ops[p + 1].code == Opcode::Clone
                            && ops[p + 1].op1 == Operand::Tmp(dst)
                            && let Operand::Tmp(clone_dst) = ops[p + 1].result
                            && !produced_tmps.contains(&clone_dst)
                        {
                            produced_tmps.push(clone_dst);
                            inter_ops.push(VirtualInterOp::CloneThisProp {
                                prop_slot,
                                dst_tmp: clone_dst,
                            });
                            p += 2;
                            continue;
                        }
                        if !produced_tmps.contains(&dst) {
                            produced_tmps.push(dst);
                            inter_ops.push(VirtualInterOp::FetchThisProp {
                                dst_tmp: dst,
                                prop_slot,
                            });
                        } else {
                            ok = false;
                            break;
                        }
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchConstant => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_global_const(vm, cur, literals)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchClassConstant
                    if cur.jmp != 0 || (cur.ext & 0xff) == fetch_class::SELF =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_class_const(vm, oa, scope_id, cur)
                        && (is_inline_literal_copyable(&val) || matches!(val, Zval::Arr(_)))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Concat => {
                    // Fold constant string concatenations (e.g. `'/^' . self::FIELD_VALUE_PATTERN . '$/D'`).
                    let resolve_const_str =
                        |op: Operand, inter_ops: &[VirtualInterOp]| -> Option<Vec<u8>> {
                            match op {
                                Operand::Const(ci) => match literals.get(ci as usize)? {
                                    Zval::Str(s) => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                },
                                Operand::Tmp(t) => inter_ops.iter().rev().find_map(|io| match io {
                                    VirtualInterOp::FoldedConst {
                                        dst_tmp,
                                        val: Zval::Str(s),
                                    } if *dst_tmp == t => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                }),
                                _ => None,
                            }
                        };
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(mut left) = resolve_const_str(cur.op1, &inter_ops)
                        && let Some(right) = resolve_const_str(cur.op2, &inter_ops)
                    {
                        left.extend_from_slice(&right);
                        let folded = Zval::Str(crate::zval::ZStr::new(left));
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst {
                            dst_tmp: dst,
                            val: folded,
                        });
                    } else if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::Concat {
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchDimR | Opcode::FetchDimIs => {
                    let op_ok = |o: Operand| {
                        matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchDimR {
                            container: cur.op1,
                            key: cur.op2,
                            is_is: cur.code == Opcode::FetchDimIs,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Strlen
                    if let (Operand::Cv(src), Operand::Tmp(dst)) = (cur.op1, cur.result)
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::StringLength { src, dst });
                }
                Opcode::InitArray
                    if cur.ext == 0
                        && cur.op2.is_unused()
                        && let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some((end, values)) = packed_argument(
                            vm,
                            oa,
                            scope_id,
                            p,
                            max_end,
                            jump_targets,
                            &mut produced_tmps,
                            &mut inter_ops,
                        ) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::ArrayArgument { values, dst });
                    p = end;
                    continue;
                }
                Opcode::InitArray if cur.ext & 1 == 0 => {
                    let op_ok = |o: Operand| {
                        o.is_unused()
                            || matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitArray {
                            key: (!cur.op2.is_unused()).then_some(cur.op2),
                            val: (!cur.op1.is_unused()).then_some(cur.op1),
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::Mod
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical => {
                    if let Operand::Tmp(dst) = cur.result
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::IntBinOp {
                            code: cur.code,
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::InitMethodCall
                    if let Some(leaf) = inlined_leaf_calls.get(&p)
                        && !leaf.has_fallback_body()
                        && leaf.do_ip < max_end
                        && let Operand::Tmp(dst) = ops[leaf.do_ip].result
                        && ops[leaf.do_ip].ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::Leaf(leaf.clone(), dst));
                    p = leaf.do_ip + 1;
                    continue;
                }
                // A guarded getter can feed a replayable builtin before
                // the outer call. Its SEND and the builtin result may share
                // a slot. No other temporary can be consumed on this path.
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
                    if let Some(call) = virtual_builtins.get(&p)
                        && let BuiltinDispatch::Fast(builtin) = call.dispatch
                        && builtin != FastBuiltin::PregMatch
                        && call.do_ip < max_end
                        && let [VirtualInterOp::Leaf(leaf, slot)] = call.inter_ops.as_slice()
                        && ops[call.do_ip].result == Operand::Tmp(*slot)
                        && ops[call.do_ip].ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && !produced_tmps.contains(slot)
                        && call.args.contains(&VirtualArg::Op(Operand::Tmp(*slot)))
                        && call.args.iter().all(|arg| {
                            matches!(
                                arg,
                                VirtualArg::Op(Operand::Const(_) | Operand::Cv(_))
                                    | VirtualArg::Arithmetic { .. }
                            ) || *arg == VirtualArg::Op(Operand::Tmp(*slot))
                        }) =>
                {
                    produced_tmps.push(*slot);
                    inter_ops.push(VirtualInterOp::Leaf(leaf.clone(), *slot));
                    inter_ops.push(VirtualInterOp::NestedBuiltin {
                        builtin,
                        args: call.args.clone(),
                        dst_tmp: *slot,
                    });
                    p = call.do_ip + 1;
                    continue;
                }
                Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                    if let Some((end, builtin, args)) =
                        nested_builtin(vm, oa, scope_id, expected_this_ce, jump_targets, p, max_end)
                        && let Operand::Tmp(dst) = ops[end].result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::NestedBuiltin {
                            builtin,
                            args,
                            dst_tmp: dst,
                        });
                        p = end + 1;
                        continue;
                    }
                    ok = false;
                    break;
                }
                Opcode::BoolNot => {
                    if let Operand::Tmp(dst) = cur.result
                        && is_readable_op(cur.op1)
                        && !matches!(cur.op1, Operand::Tmp(_))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::BoolNot {
                            op1: cur.op1,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::New
                    if matches!(cur.op1, Operand::Const(_))
                        && let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(ce) = oa.cached_class(p)
                        && let Some(plan) = initializer_plan(&ce) =>
                {
                    let arity = plan.arity as usize;
                    let mut inner_args = Vec::with_capacity(arity);
                    let mut q = p + 1;
                    let inner_limit = (q + 16).min(max_end);
                    let mut inner_do = None;
                    let mut inner_ok = true;
                    while q < inner_limit {
                        let iop = &ops[q];
                        match iop.code {
                            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                                if is_readable_op(iop.op1) =>
                            {
                                inner_args.push(iop.op1);
                            }
                            Opcode::Add
                            | Opcode::Sub
                            | Opcode::Mod
                            | Opcode::IsIdentical
                            | Opcode::IsNotIdentical
                                if let Operand::Tmp(idst) = iop.result
                                    && is_readable_op(iop.op1)
                                    && is_readable_op(iop.op2)
                                    && !produced_tmps.contains(&idst) =>
                            {
                                produced_tmps.push(idst);
                                inter_ops.push(VirtualInterOp::IntBinOp {
                                    code: iop.code,
                                    op1: iop.op1,
                                    op2: iop.op2,
                                    dst_tmp: idst,
                                });
                            }
                            Opcode::DoFcall => {
                                inner_do = Some(q);
                                break;
                            }
                            _ => {
                                inner_ok = false;
                                break;
                            }
                        }
                        q += 1;
                    }
                    if inner_ok
                        && let Some(done_q) = inner_do
                        && inner_args.len() == arity
                        && inner_args.len() <= 8
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitProps {
                            plan,
                            args: inner_args,
                            dst_tmp: dst,
                        });
                        // `Opcode::New` sets `cur.jmp = done_q + 1` to skip `DoFcall` for
                        // constructorless classes, so `jump_targets[done_q + 1]` is set solely
                        // for this `New`. Consume the immediately following `SendVal`/`SendVar`
                        // here just like `TernarySelect` consumes its merge target!
                        if done_q + 1 == cur.jmp as usize
                            && done_q + 1 < max_end
                            && let next = &ops[done_q + 1]
                            && matches!(
                                next.code,
                                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                            )
                            && next.op2.is_unused()
                            && is_readable_op(next.op1)
                        {
                            args.push(VirtualArg::Op(next.op1));
                            p = done_q + 1;
                        } else {
                            p = done_q;
                        }
                    } else {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            p += 1;
        }
        let Some(end) = do_ip else {
            i += 1;
            continue;
        };
        if !ok || args.len() > 8 || !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }
        if let UserCallReceiver::Tmp(rt) = receiver
            && (args.contains(&VirtualArg::Op(Operand::Tmp(rt))) || produced_tmps.contains(&rt))
        {
            i += 1;
            continue;
        }
        // Reject duplicate Tmp args
        let mut dup_tmp = false;
        for (idx, &a) in args.iter().enumerate() {
            if matches!(a, VirtualArg::Op(Operand::Tmp(_))) && args[idx + 1..].contains(&a) {
                dup_tmp = true;
                break;
            }
        }
        if dup_tmp {
            i += 1;
            continue;
        }
        if let UserCallReceiver::DynamicClosureTmp(t) = receiver
            && (args.contains(&VirtualArg::Op(Operand::Tmp(t))) || produced_tmps.contains(&t))
        {
            i += 1;
            continue;
        }
        // Only speculate on computations which produce unowned scalars
        // and can be replayed at NEW after a failed guard. Every TMP send
        // must come from this span, so no pre-existing owner is consumed.
        if let UserCallReceiver::InitProps { plan, dst_tmp } = receiver
            && (args.len() != plan.arity as usize
                || !ops[end].result.is_unused()
                || produced_tmps.contains(&dst_tmp)
                || args.iter().any(
                    |a| matches!(a, VirtualArg::Op(Operand::Tmp(t)) if !produced_tmps.contains(t)),
                )
                || inter_ops.iter().any(|op| {
                    !matches!(
                        op,
                        VirtualInterOp::IntBinOp { .. } | VirtualInterOp::BoolNot { .. }
                    )
                }))
        {
            i += 1;
            continue;
        }
        let is_dynamic_closure = matches!(
            receiver,
            UserCallReceiver::DynamicClosureCv(_) | UserCallReceiver::DynamicClosureTmp(_)
        );
        let mut final_arms = Vec::new();
        let mut array_predicate = None;
        let mut builtin_leaf = None;
        use super::abi::ShortReceiver;
        let short_receiver = match receiver {
            UserCallReceiver::None => Some(ShortReceiver::None),
            UserCallReceiver::This => Some(ShortReceiver::This),
            UserCallReceiver::NewObject { dst_tmp, .. } => {
                Some(ShortReceiver::Constructor(dst_tmp))
            }
            UserCallReceiver::Cv(i) => Some(ShortReceiver::Local(i)),
            UserCallReceiver::Tmp(i) => Some(ShortReceiver::Temporary(i)),
            _ => None,
        };
        // Extra arguments need the general packet's separate storage.
        // Select one ABI for the entire PIC before emitting any arms.
        let fixed = !mode.is_frameless()
            && arms
                .iter()
                .all(|(_, func, _)| args.len() <= func.num_params());
        for (ce_id, callee_func, callee_oa) in arms {
            let num_params = callee_func.num_params();
            if num_params <= callee_oa.num_slots as usize
                && callee_func.accepts_positional_values(args.len().min(num_params))
            {
                // Eagerly compile 1-hop frameless callees so leaf-intercepted helpers
                // (like `Arr::accessible`, `Arr::exists`, `class_name_updates_to_attributes_updates`)
                // immediately publish `frameless_entry` instead of forcing callers to materialize!
                if is_frameless_eligible(&callee_func, &callee_oa) {
                    let callee_scope = callee_func.scope.map(crate::class::class_by_id);
                    callee_oa.jit().compile_frameless_now(
                        vm,
                        &callee_func,
                        &callee_oa,
                        callee_scope,
                        None,
                    );
                }
                if receiver == UserCallReceiver::None
                    && matches!(args.len(), 1 | 2)
                    && inter_ops.is_empty()
                    && crate::opcode::adjacent_call_end(ops, i) == Some(end)
                    && let Operand::Tmp(_) = ops[end].result
                    && ops[end].ext & crate::compile::stmt::RESULT_UNUSED == 0
                {
                    if let [VirtualArg::Op(Operand::Cv(_) | Operand::Const(_))] = args.as_slice() {
                        builtin_leaf =
                            BuiltinLeaf::analyze(vm, &callee_func, &callee_oa, pinned_tables);
                    }
                    array_predicate = array_predicate::ArrayPredicate::analyze(
                        vm,
                        &callee_func,
                        &callee_oa,
                        &args,
                    );
                }
                let mut short_call = None;
                let (func_ptr, oa_ptr) = if fixed && let Some(receiver) = short_receiver {
                    short_call = Some(pinned_tables.pin(super::abi::ShortCall {
                        scope: callee_func.scope.map(crate::class::class_by_id),
                        entry: callee_func.positional_entry(args.len() as u32),
                        resume: (end + 1) as u32,
                        line: ops[end].line,
                        receiver,
                        moves: temporary_send_mask(&args),
                        func: callee_func.clone(),
                        oa: callee_oa.clone(),
                    }));
                    (0, 0)
                } else if !mode.is_frameless() {
                    (
                        pinned_tables.pin(callee_func.clone()) as usize,
                        pinned_tables.pin(callee_oa.clone()) as usize,
                    )
                } else {
                    (0, 0)
                };
                final_arms.push(UserCallArm {
                    short_call,
                    ce_id,
                    entry_slot_ptr: callee_oa.jit().frameless_entry_ptr() as usize,
                    callee_num_slots: callee_oa.num_slots,
                    callee_num_params: num_params as u32,
                    func_ptr,
                    oa_ptr,
                });
            }
        }
        if !is_dynamic_closure
            && !matches!(receiver, UserCallReceiver::InitProps { .. })
            && final_arms.is_empty()
            && megamorphic_method.is_none()
        {
            i += 1;
            continue;
        }
        out.insert(
            i,
            VirtualUserCall {
                init_ip: i,
                do_ip: end,
                receiver,
                relative_scope,
                arms: final_arms,
                array_predicate,
                builtin_leaf,
                megamorphic_method,
                args,
                produced_tmps,
                inter_ops,
                nested_user_call: None,
            },
        );
        i = end + 1;
    }
    out
}

/// AssertCheck identifies the compiler's assertion call. A namespace
/// fallback can still resolve to a user function, so require the bundled
/// target named by the fallback operand before using the success path.
fn assertion_target(vm: &Vm<'_>, oa: &OpArray, ip: usize) -> Option<FuncRef> {
    if oa.ops.get(ip.checked_sub(1)?)?.code != Opcode::AssertCheck {
        return None;
    }
    let op = &oa.ops[ip];
    let Operand::Const(ci) = (if op.code == Opcode::InitNsFcallByName {
        op.op1
    } else {
        op.op2
    }) else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(ci as usize)? else {
        return None;
    };
    let name = name.strip_prefix(b"\\").unwrap_or(name);
    let func = oa.cached_function(ip).or_else(|| {
        if op.code != Opcode::InitFcallByName {
            return None;
        }
        vm.functions
            .get(name.to_ascii_lowercase().as_slice())
            .cloned()
    })?;
    (matches!(func.body, FuncBody::Builtin(_))
        && func.name.eq_ignore_ascii_case(name)
        && vm.bundled_function_semantics(&func))
    .then_some(func)
}

enum DeferredDispatch {
    Assertion,
    Fast(FastBuiltin),
}

/// Keep an outer call pending while the usual native lowering evaluates
/// its first argument. Until SEND, the target is the only state to restore.
/// Do not cross another pending continuation or an incoming branch.
fn deferred_argument(
    vm: &Vm<'_>,
    oa: &OpArray,
    init: usize,
    calls: &HashMap<usize, VirtualUserCall>,
    targets: &[bool],
) -> Option<(super::abi::PendingOuter, DeferredDispatch)> {
    let ops = &oa.ops;
    let input = init + 1;
    let (at, value) = if let Some(inner) = calls.get(&input) {
        let result = &ops[inner.do_ip];
        if inner.nested_user_call.is_some()
            || !matches!(result.result, Operand::Tmp(_))
            || result.ext & crate::compile::stmt::RESULT_UNUSED != 0
        {
            return None;
        }
        (inner.do_ip + 1, Some(result.result))
    } else {
        (input, None)
    };
    let op = ops.get(at)?;
    let source = |operand| value.map_or(matches!(operand, Operand::Cv(_)), |v| v == operand);
    let test = match op.code {
        Opcode::IsIdentical | Opcode::IsNotIdentical => {
            (source(op.op1) && matches!(op.op2, Operand::Const(_)))
                || (source(op.op2) && matches!(op.op1, Operand::Const(_)))
        }
        Opcode::TypeCheck => source(op.op1),
        _ => false,
    };
    let (send, arg) = if test && matches!(op.result, Operand::Tmp(_)) {
        (at + 1, op.result)
    } else {
        (at, value?)
    };
    let first = ops.get(send)?;
    if first.code != Opcode::SendVal
        || !first.op2.is_unused()
        || first.op1 != arg
        || targets.get(input..=send)?.contains(&true)
    {
        return None;
    }
    let func = oa.cached_function(init)?;
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !vm.bundled_function_semantics(&func)
    {
        return None;
    }
    let dispatch =
        if assertion_sends(ops, send, targets) && assertion_target(vm, oa, init).is_some() {
            DeferredDispatch::Assertion
        } else {
            let builtin = func.fast_builtin()?;
            let call = ops.get(send + 1)?;
            if !test
                || call.code != Opcode::DoFcall
                || targets[send + 1]
                || !matches!(call.result, Operand::Tmp(_))
                || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
                || !func.plain_builtin_arity(1)
                || !func.accepts_positional_values(1)
            {
                return None;
            }
            DeferredDispatch::Fast(builtin)
        };
    Some((
        super::abi::PendingOuter {
            resume: input..=send,
            func,
            receiver: PendingReceiver::None,
            literals: Box::default(),
        },
        dispatch,
    ))
}

fn assertion_sends(ops: &[Op], send: usize, targets: &[bool]) -> bool {
    let [arg, description, call, ..] = &ops[send..] else {
        return false;
    };
    matches!(
        arg.code,
        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
    ) && arg.op2.is_unused()
        && matches!(arg.op1, Operand::Cv(_) | Operand::Tmp(_))
        && description.code == Opcode::SendVal
        && matches!(description.op1, Operand::Const(_))
        && description.op2.is_unused()
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_) | Operand::Unused)
        && !targets[send..=send + 2].contains(&true)
}

/// On a side exit the VM must see the original pending target and every
/// argument already sent. Restrict the prefix to literals and the suffix
/// to ordinary reads. A live TMP may have been consumed by the inner call.
fn pending_argument(
    ops: &[Op],
    init: usize,
    inner: &VirtualUserCall,
    end: usize,
    func: &FuncRef,
) -> Option<super::abi::PendingOuter> {
    let resume_ip = inner.do_ip + 1;
    if inner.nested_user_call.is_some()
        || (!matches!(inner.receiver, UserCallReceiver::NewObject { .. })
            && ops[inner.do_ip].ext & crate::compile::stmt::RESULT_UNUSED != 0)
        || ops[resume_ip + 1..end].iter().any(|op| {
            !matches!(
                op.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            ) || !op.op2.is_unused()
                || !matches!(op.op1, Operand::Const(_) | Operand::Cv(_))
        })
    {
        return None;
    }
    let literals = ops[init + 1..inner.init_ip]
        .iter()
        .map(|op| match op.op1 {
            Operand::Const(index) if op.code == Opcode::SendVal && op.op2.is_unused() => {
                Some(index)
            }
            _ => None,
        })
        .collect::<Option<Box<[_]>>>()?;
    Some(super::abi::PendingOuter {
        resume: resume_ip..=resume_ip,
        func: func.clone(),
        receiver: match (ops[init].code, ops[init].result) {
            (Opcode::InitMethodCall, _) => match ops[init].op1 {
                Operand::Unused => PendingReceiver::This,
                Operand::Cv(slot) => PendingReceiver::Local(slot),
                _ => return None,
            },
            (Opcode::New, Operand::Tmp(slot)) => PendingReceiver::Constructor(slot),
            _ => PendingReceiver::None,
        },
        literals,
    })
}

/// Fuse an outer builtin with a single user call in its arguments.
fn promote_nested_builtin_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    virtual_builtins: &mut HashMap<usize, VirtualBuiltinCall>,
    virtual_user_calls: &mut HashMap<usize, VirtualUserCall>,
    mut pending: Option<&mut Vec<super::abi::PendingOuter>>,
) {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut i = 0usize;
    while i < ops.len() {
        if let Some(vb) = virtual_builtins.get(&i) {
            i = vb.do_ip + 1;
            continue;
        }
        if let Some(leaf) = inlined_leaf_calls.get(&i) {
            i = leaf.do_ip + 1;
            continue;
        }
        if let Some(uc) = virtual_user_calls.get(&i) {
            i = uc.do_ip + 1;
            continue;
        }
        let op = &ops[i];
        let func_ref = match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => oa
                .cached_function(i)
                .or_else(|| {
                    if op.code == Opcode::InitFcallByName
                        && let Operand::Const(ci) = op.op2
                        && let Some(Zval::Str(name)) = literals.get(ci as usize)
                    {
                        let b = name.as_bytes();
                        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                        vm.functions
                            .get(trimmed.to_ascii_lowercase().as_slice())
                            .cloned()
                    } else {
                        None
                    }
                })
                .filter(|f| {
                    f.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) == 0
                        && vm.bundled_function_semantics(f)
                        && f.builtin_handler().is_some()
                        && (f.fast_builtin().is_some()
                            || is_direct_jit_safe_builtin(f.name.as_bytes()))
                        && f.params.iter().all(|p| !p.by_ref && !p.variadic)
                }),
            _ => None,
        };
        let Some(func_ref) = func_ref else {
            i += 1;
            continue;
        };

        let mut args: Vec<VirtualArg> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut nested_ip: Option<usize> = None;
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;
        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            if nested_ip.is_none()
                && let Some(inner) = virtual_user_calls.get(&p)
                && inner.can_promote_into_argument()
                && inner.do_ip + 1 < max_end
                && !jump_targets[inner.do_ip + 1]
                && let Operand::Tmp(dst_tmp) = ops[inner.do_ip].result
                && !produced_tmps.contains(&dst_tmp)
                && matches!(
                    ops[inner.do_ip + 1].code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                )
                && ops[inner.do_ip + 1].op1 == Operand::Tmp(dst_tmp)
                && ops[inner.do_ip + 1].op2.is_unused()
            {
                nested_ip = Some(p);
                produced_tmps.push(dst_tmp);
                args.push(VirtualArg::Op(Operand::Tmp(dst_tmp)));
                p = inner.do_ip + 2;
                continue;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    if cur.op2.is_unused()
                        && is_readable_op(cur.op1)
                        && !matches!(cur.op1, Operand::Tmp(t) if produced_tmps.contains(&t)) =>
                {
                    args.push(VirtualArg::Op(cur.op1));
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            p += 1;
        }
        let Some(end) = do_ip else {
            i += 1;
            continue;
        };
        let Some(nip) = nested_ip else {
            i += 1;
            continue;
        };
        if !ok
            || args.is_empty()
            || args.len() > 5
            || !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused)
        {
            i += 1;
            continue;
        }
        let dispatch = if let Some(sites) = pending.as_deref_mut() {
            let Some(builtin) = func_ref.fast_builtin() else {
                i += 1;
                continue;
            };
            let Some(site) = pending_argument(ops, i, &virtual_user_calls[&nip], end, &func_ref)
            else {
                i += 1;
                continue;
            };
            if !matches!(ops[end].result, Operand::Tmp(_))
                || ops[end].ext & crate::compile::stmt::RESULT_UNUSED != 0
                || !func_ref.plain_builtin_arity(args.len())
            {
                i += 1;
                continue;
            }
            sites.push(site);
            BuiltinDispatch::Fast(builtin)
        } else {
            BuiltinDispatch::Direct(func_ref)
        };
        let inner = virtual_user_calls.remove(&nip).unwrap();
        virtual_builtins.insert(
            i,
            VirtualBuiltinCall {
                init_ip: i,
                do_ip: end,
                dispatch,
                args,
                preg_matches_cv: None,
                byte_table: None,
                produced_tmps,
                inter_ops: Vec::new(),
                nested_user_call: Some(Box::new(inner)),
            },
        );
        i = end + 1;
    }
}

/// NEW owns the constructed value, while its DO_FCALL has no result.
/// Its skip edge marks the SEND as a target even with a known constructor.
/// Never absorb an independently reachable SEND into a native continuation.
fn nested_result(
    oa: &OpArray,
    inner: &VirtualUserCall,
    targets: &[bool],
    frameless: bool,
) -> Option<u32> {
    let send = inner.do_ip + 1;
    if let Operand::Tmp(slot) = oa.ops[inner.do_ip].result {
        return (!targets[send]).then_some(slot);
    }
    let UserCallReceiver::NewObject { dst_tmp, .. } = inner.receiver else {
        return None;
    };
    (frameless
        && oa.ops[inner.do_ip].result.is_unused()
        && oa.ops[inner.init_ip].jmp as usize == send
        && !oa
            .ops
            .iter()
            .enumerate()
            .any(|(i, op)| i != inner.init_ip && op.jmp as usize == send)
        && !oa
            .try_catch
            .iter()
            .any(|tc| [tc.catch_op, tc.finally_op, tc.finally_end].contains(&(send as u32))))
    .then_some(dst_tmp)
}

/// Fuse a single user call into a positional argument. Only a framed
/// caller can commit a polymorphic outer target.
#[allow(clippy::too_many_arguments)]
fn promote_nested_user_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    virtual_builtins: &HashMap<usize, VirtualBuiltinCall>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    virtual_user_calls: &mut HashMap<usize, VirtualUserCall>,
    mut pending: Option<&mut Vec<super::abi::PendingOuter>>,
) -> bool {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut promoted_any = false;
    let mut i = 0usize;
    while i < ops.len() {
        if let Some(vb) = virtual_builtins.get(&i) {
            i = vb.do_ip + 1;
            continue;
        }
        if let Some(leaf) = inlined_leaf_calls.get(&i) {
            i = leaf.do_ip + 1;
            continue;
        }
        if let Some(uc) = virtual_user_calls.get(&i) {
            i = uc.do_ip + 1;
            continue;
        }
        let op = &ops[i];
        let mut relative_scope = None;
        let (receiver, resolved): (UserCallReceiver, Vec<ResolvedUserCall>) = match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName if pending.is_some() => {
                let Some(func) = oa.cached_function(i) else {
                    i += 1;
                    continue;
                };
                let FuncBody::User(body) = &func.body else {
                    i += 1;
                    continue;
                };
                (
                    UserCallReceiver::None,
                    vec![(None, func.clone(), body.clone())],
                )
            }
            Opcode::InitMethodCall
                if op.ext != 0
                    && (op.op1.is_unused()
                        || (pending.is_some() && matches!(op.op1, Operand::Cv(_)))) =>
            {
                let site = op.ext & !METHOD_NAME_LOWERCASE;
                let entries = oa.method_cache.entries_at(site);
                if entries.is_empty() || (pending.is_some() && entries.len() != 1) {
                    i += 1;
                    continue;
                }
                let mut res = Vec::new();
                for (ce_id, method_idx) in &entries {
                    if pending.is_some()
                        && oa.method_cache.get_scoped(site, *ce_id, scope_id) != Some(*method_idx)
                    {
                        continue;
                    }
                    let maybe = crate::class::query_class_by_id(*ce_id, |ce| {
                        if pending.is_some() && ce.has_internal_handlers {
                            return None;
                        }
                        let (_, m) = ce.methods.get_index(*method_idx)?;
                        if let FuncBody::User(callee_oa) = &m.body
                            && !m.is_static()
                            && (is_frameless_eligible(m, callee_oa)
                                || is_framed_direct_eligible(m, callee_oa))
                        {
                            Some((Some(*ce_id), m.clone(), callee_oa.clone()))
                        } else {
                            None
                        }
                    })
                    .flatten();
                    if let Some(item) = maybe {
                        res.push(item);
                    }
                }
                if res.is_empty() {
                    i += 1;
                    continue;
                }
                // A frameless CV is private until materialization. A framed
                // caller may expose its local via a symbol table during the
                // nested call and must keep the original pending owner.
                let receiver = match op.op1 {
                    Operand::Cv(slot) => UserCallReceiver::Cv(slot),
                    _ => UserCallReceiver::This,
                };
                (receiver, res)
            }
            Opcode::InitStaticMethodCall if op.jmp != 0 => {
                let entries = oa.static_method_cache.entries_at(op.jmp);
                if entries.len() != 1 {
                    i += 1;
                    continue;
                }
                let (ce_id, method_idx) = entries[0];
                let maybe = crate::class::query_class_by_id(ce_id, |ce| {
                    let (_, m) = ce.methods.get_index(method_idx)?;
                    if let FuncBody::User(callee_oa) = &m.body
                        && m.is_static()
                        && (is_frameless_eligible(m, callee_oa)
                            || is_framed_direct_eligible(m, callee_oa))
                    {
                        Some((None, m.clone(), callee_oa.clone()))
                    } else {
                        None
                    }
                })
                .flatten();
                let Some(item) = maybe else {
                    i += 1;
                    continue;
                };
                // The committed call packet derives the called class from
                // the declaration. Keep inherited targets in the VM, and
                // guard self:: forwarding before the inner call can run.
                if item.1.scope != Some(ce_id) {
                    i += 1;
                    continue;
                }
                if op.op1.is_unused() {
                    if (op.ext & 0xff) != fetch_class::SELF
                        || scope_id != Some(ce_id)
                        || oa.static_method_cache.get_scoped(op.jmp, ce_id, scope_id)
                            != Some(method_idx)
                    {
                        i += 1;
                        continue;
                    }
                    relative_scope = Some((ce_id, ce_id));
                }
                (UserCallReceiver::None, vec![item])
            }
            Opcode::New
                if let Operand::Tmp(dst_tmp) = op.result
                    && let Some(ce) = oa
                        .cached_class(i)
                        .or_else(|| lexical_constructor(op, scope_id))
                    && (pending.is_none() || ce.magic.dtor.is_none())
                    && ce.plain_instantiation
                    && ce.defaults_ready.get()
                    && let Some(ctor) = &ce.magic.ctor
                    && (ctor.flags & acc::PUBLIC != 0 || ctor.scope == scope_id)
                    && let FuncBody::User(ctor_oa) = &ctor.body
                    && (is_frameless_eligible(ctor, ctor_oa)
                        || is_framed_direct_eligible(ctor, ctor_oa)) =>
            {
                (
                    UserCallReceiver::NewObject {
                        ce_ptr: Rc::as_ptr(&ce) as usize,
                        dst_tmp,
                    },
                    vec![(Some(ce.id), ctor.clone(), ctor_oa.clone())],
                )
            }
            _ => {
                i += 1;
                continue;
            }
        };

        let mut args: Vec<Operand> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut nested_ip: Option<usize> = None;
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 48).min(ops.len());
        let mut p = i + 1;
        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            if nested_ip.is_none()
                && let Some(inner) = virtual_user_calls.get(&p)
                && inner.can_promote_into_argument()
                && inner.do_ip + 1 < max_end
                && let Some(dst_tmp) = nested_result(oa, inner, jump_targets, pending.is_some())
                && !produced_tmps.contains(&dst_tmp)
                && matches!(
                    ops[inner.do_ip + 1].code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                )
                && ops[inner.do_ip + 1].op1 == Operand::Tmp(dst_tmp)
                && ops[inner.do_ip + 1].op2.is_unused()
            {
                nested_ip = Some(p);
                produced_tmps.push(dst_tmp);
                args.push(Operand::Tmp(dst_tmp));
                p = inner.do_ip + 2;
                continue;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    if cur.op2.is_unused() && is_readable_op(cur.op1) =>
                {
                    args.push(cur.op1);
                }
                Opcode::FetchThis if nested_ip.is_none() => {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThis { dst_tmp: dst });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchObjR if nested_ip.is_none() && cur.ext != 0 && cur.op1.is_unused() => {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(prop_slot) = resolve_this_prop_slot(
                            oa,
                            scope_id,
                            expected_this_ce,
                            cur.ext,
                            cur.op2,
                            literals,
                        )
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThisProp {
                            dst_tmp: dst,
                            prop_slot,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchClassConstant
                    if nested_ip.is_none()
                        && (cur.jmp != 0 || (cur.ext & 0xff) == fetch_class::SELF) =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_class_const(vm, oa, scope_id, cur)
                        && (is_inline_literal_copyable(&val) || matches!(val, Zval::Arr(_)))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::InitArray
                    if nested_ip.is_none()
                        && cur.op1.is_unused()
                        && cur.op2.is_unused()
                        && cur.ext == 0 =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitArray {
                            key: None,
                            val: None,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            p += 1;
        }
        let Some(end) = do_ip else {
            i += 1;
            continue;
        };
        let Some(nip) = nested_ip else {
            i += 1;
            continue;
        };
        if !ok || args.len() > 8 || !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }
        let mut continuation = None;
        if pending.is_some() {
            let (_, func, body) = &resolved[0];
            let Some(site) = pending_argument(ops, i, &virtual_user_calls[&nip], end, func) else {
                i += 1;
                continue;
            };
            if !inter_ops.is_empty()
                || func.is_closure()
                || func.hook.is_some()
                || !is_frameless_eligible(func, body)
                // The committed native send path reserves only fixed slots.
                || args.len() > func.num_params()
                || func.num_params() > body.num_slots as usize
            {
                i += 1;
                continue;
            }
            body.jit().compile_frameless_now(
                vm,
                func,
                body,
                func.scope.map(crate::class::class_by_id),
                None,
            );
            continuation = Some(site);
        }
        let mut final_arms = Vec::with_capacity(resolved.len().min(4));
        for (ce_id, func, callee_oa) in resolved.into_iter().take(4) {
            if args.len() < func.required as usize || !func.accepts_positional_values(args.len()) {
                continue;
            }
            let entry_slot_ptr = callee_oa.jit().frameless_entry_ptr() as usize;
            let func_ptr = pinned_tables.pin(func.clone()) as usize;
            let oa_ptr = if pending.is_none() {
                pinned_tables.pin(callee_oa.clone()) as usize
            } else {
                0
            };
            final_arms.push(UserCallArm {
                short_call: None,
                ce_id,
                entry_slot_ptr,
                callee_num_slots: callee_oa.num_slots,
                callee_num_params: func.num_params() as u32,
                func_ptr,
                oa_ptr,
            });
        }
        if final_arms.is_empty() {
            i += 1;
            continue;
        }
        // A temporary send transfers its slot exactly once, just as in
        // analyze_virtual_user_calls. Keep repeated operands in the VM.
        if args
            .iter()
            .enumerate()
            .any(|(idx, arg)| matches!(arg, Operand::Tmp(_)) && args[idx + 1..].contains(arg))
        {
            i += 1;
            continue;
        }
        if let (Some(sites), Some(site)) = (pending.as_deref_mut(), continuation) {
            if let PendingReceiver::Constructor(slot) = site.receiver {
                if produced_tmps.contains(&slot) || args.contains(&Operand::Tmp(slot)) {
                    i += 1;
                    continue;
                }
                // The inner call can fail its guards after NEW, before any
                // user code runs. Resume argument evaluation with no sends.
                sites.push(super::abi::PendingOuter {
                    resume: i + 1..=i + 1,
                    func: site.func.clone(),
                    receiver: site.receiver,
                    literals: Box::default(),
                });
            }
            sites.push(site);
        }
        let inner = virtual_user_calls.remove(&nip).unwrap();
        virtual_user_calls.insert(
            i,
            VirtualUserCall {
                init_ip: i,
                do_ip: end,
                receiver,
                relative_scope,
                arms: final_arms,
                array_predicate: None,
                builtin_leaf: None,
                megamorphic_method: None,
                args: args.into_iter().map(VirtualArg::Op).collect(),
                produced_tmps,
                inter_ops,
                nested_user_call: Some(Box::new(inner)),
            },
        );
        promoted_any = true;
        i = end + 1;
    }
    promoted_any
}

// ============================================================================
// Virtualized Builtin & Direct Frameless User Call Emitters
// ============================================================================

fn emit_fetch_this_to_slot(a: &mut Assembler, abi: &ZvalAbi, dst: u32) {
    a.mov_imm64(RET0, abi.tag_obj as u64);
    a.sub_imm(RET1, MJ_THIS, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR3, RET1, 0);
    a.add_imm(MJ_SCR3, MJ_SCR3, 1);
    a.str(MJ_SCR3, RET1, 0);
    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR4);
}

fn emit_varg_ptr(a: &mut Assembler, arg: VirtualArg, dst: Reg) {
    match arg {
        VirtualArg::Op(opnd) => emit_operand_ptr(a, opnd, dst),
        VirtualArg::Arithmetic { .. } => a.add_imm(dst, SP, OFF_INT_ARG as u16),
        VirtualArg::Defaulted { cv, literal, .. } => {
            let abi = ZvalAbi::get();
            let fallback = a.label();
            let done = a.label();
            a.ldrb_slot(dst, MJ_SLOTS, cv, MJ_SCR3);
            a.cmp_w_imm(dst, abi.tag_undef as u16);
            a.b_cond(Cond::Eq, fallback);
            a.cmp_w_imm(dst, abi.tag_null as u16);
            a.b_cond(Cond::Eq, fallback);
            a.slot_addr(dst, MJ_SLOTS, cv);
            a.b(done);
            a.bind(fallback);
            emit_operand_ptr(a, Operand::Const(literal), dst);
            a.bind(done);
        }
        VirtualArg::ThisProp(slot) | VirtualArg::ThisDim { slot, .. } => {
            a.slot_addr(dst, MJ_THIS_PROPS, slot as u32)
        }
    }
}

/// Integer division, single-byte ordinals and unchanged trims need no
/// allocation or conversion. Keep the argument registers intact until
/// every guard succeeds so the borrowed builtin can handle other inputs.
#[cfg(target_arch = "aarch64")]
fn emit_scalar_builtin(
    a: &mut Assembler,
    vm: &Vm<'_>,
    builtin: FastBuiltin,
    args: &[VirtualArg],
    literals: &[Zval],
    clone: Label,
) -> Option<Label> {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    let trim = match (builtin, args) {
        (FastBuiltin::Ord, [_]) | (FastBuiltin::Intdiv, [_, _]) => None,
        (
            FastBuiltin::Trim | FastBuiltin::Ltrim | FastBuiltin::Rtrim,
            [_, VirtualArg::Op(Operand::Const(i))],
        ) => {
            let Zval::Str(chars) = literals.get(*i as usize)? else {
                return None;
            };
            let [byte] = chars.as_bytes() else {
                return None;
            };
            if *byte == b'.' {
                return None;
            }
            Some(*byte)
        }
        _ => return None,
    };
    let abi = ZvalAbi::get();
    let fallback = a.label();
    let done = a.label();
    a.mov_imm64(MJ_SCR0, std::ptr::from_ref(&vm.sandbox) as u64);
    a.ldr(MJ_SCR1, MJ_SCR0, 0);
    a.cbnz(MJ_SCR1, fallback);
    a.mov_imm64(MJ_SCR0, vm.timer.needs_check.as_ptr() as u64);
    a.ldrb(MJ_SCR1, MJ_SCR0, 0);
    a.cbnz_w(MJ_SCR1, fallback);
    if builtin != FastBuiltin::Intdiv {
        a.ldrb(MJ_SCR0, ARG3, 0);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
        a.b_cond(Cond::Hs, fallback);
        a.ldr(MJ_SCR1, ARG3, 8);
        a.ldr_w(
            MJ_SCR2,
            MJ_SCR1,
            std::mem::offset_of!(PhpStringHeader, len) as u32,
        );
        a.ldrb(
            MJ_SCR0,
            MJ_SCR1,
            std::mem::offset_of!(PhpStringHeader, bin) as u32,
        );
        a.cmp_w_imm(MJ_SCR0, BUFFER_BIN.into());
        a.b_cond(Cond::Eq, fallback);
        if let Some(byte) = trim {
            // A one-byte character list cannot form a range. A nonempty
            // string with neither requested edge matching retains its
            // original allocation. Only clone after the last guard.
            a.cbz_w(MJ_SCR2, fallback);
            if builtin != FastBuiltin::Rtrim {
                a.ldrb(MJ_SCR0, MJ_SCR1, HEADER_SIZE as u32);
                a.cmp_w_imm(MJ_SCR0, byte.into());
                a.b_cond(Cond::Eq, fallback);
            }
            if builtin != FastBuiltin::Ltrim {
                a.add(MJ_SCR1, MJ_SCR1, MJ_SCR2);
                a.ldrb(MJ_SCR0, MJ_SCR1, HEADER_SIZE as u32 - 1);
                a.cmp_w_imm(MJ_SCR0, byte.into());
                a.b_cond(Cond::Eq, fallback);
            }
            a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
            a.ldrb(MJ_SCR0, MJ_SCR0, 0);
            a.cbnz_w(MJ_SCR0, fallback);
            a.ldp(RET0, RET1, ARG3, 0);
            a.bl(clone);
            a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
            a.b(done);
            a.bind(fallback);
            return Some(done);
        }
        a.cmp_w_imm(MJ_SCR2, 1);
        a.b_cond(Cond::Ne, fallback);
        a.ldrb(MJ_SCR2, MJ_SCR1, HEADER_SIZE as u32);
    } else {
        for arg in [ARG3, ARG4] {
            a.ldrb(MJ_SCR0, arg, 0);
            a.cmp_w_imm(MJ_SCR0, abi.tag_long.into());
            a.b_cond(Cond::Ne, fallback);
        }
        a.ldr(MJ_SCR0, ARG3, 8);
        a.ldr(MJ_SCR1, ARG4, 8);
        a.cbz(MJ_SCR1, fallback);
        // Delegate -1 as well, since MIN / -1 raises ArithmeticError.
        a.add_imm(MJ_SCR2, MJ_SCR1, 1);
        a.cbz(MJ_SCR2, fallback);
        a.sdiv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
    }
    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
    a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_SCRATCH_ZVAL as i32);
    a.b(done);
    a.bind(fallback);
    Some(done)
}

/// Top-level and nested calls share the same borrowed argument layout.
/// Callers guard property access and keep all inputs live through the call.
fn emit_fast_builtin(
    a: &mut Assembler,
    _vm: &Vm<'_>,
    _literals: &[Zval],
    _clone: Label,
    builtin: FastBuiltin,
    args: &[VirtualArg],
    abort: Label,
) {
    debug_assert!((1..=5).contains(&args.len()));
    let projected = args.iter().enumerate().find_map(|(index, arg)| match arg {
        VirtualArg::ThisDim { key, .. } => Some((index, *key)),
        _ => None,
    });
    if projected.is_none() && args.len() <= 3 {
        let helper = match args.len() {
            1 => super::abi::jit_builtin_one as *const (),
            2 => super::abi::jit_builtin_two as *const (),
            3 => super::abi::jit_builtin_three as *const (),
            _ => unreachable!(),
        };
        for (&arg, reg) in args.iter().zip([ARG3, ARG4, ARG5]) {
            emit_varg_ptr(a, arg, reg);
        }
        #[cfg(target_arch = "aarch64")]
        let done = emit_scalar_builtin(a, _vm, builtin, args, _literals, _clone);
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, (builtin as u8) as u64);
        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, abort);
        #[cfg(target_arch = "aarch64")]
        if let Some(done) = done {
            a.bind(done);
        }
        return;
    }
    for (idx, &arg) in args.iter().enumerate() {
        emit_varg_ptr(a, arg, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_ARG_PTRS + (idx as u32) * 8);
    }
    let (helper, layout) = if let Some((index, key)) = projected {
        emit_operand_ptr(a, key, ARG5);
        (
            super::abi::jit_builtin_with_offset as *const (),
            args.len() | (index << 8),
        )
    } else {
        (jit_eval_fast_builtin as *const (), args.len())
    };
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, (builtin as u8) as u64);
    a.mov_imm64(ARG2, layout as u64);
    a.add_imm(ARG3, SP, OFF_ARG_PTRS as u16);
    // The helper writes the result only on success. Abort never reads it.
    a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
    a.call_abs(CALL_TMP, helper as usize);
    a.cbz(RET0, abort);
}

fn emit_split_first(
    a: &mut Assembler,
    plan: &crate::vm::calls_fast::split::SplitFirst,
    miss: Label,
) {
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, u64::from(plan.delimiter));
    a.slot_addr(ARG2, MJ_SLOTS, plan.input);
    a.mov_imm64(ARG3, plan.consumer as u64);
    a.slot_addr(ARG4, MJ_SLOTS, plan.result);
    a.call_abs(CALL_TMP, super::abi::jit_split_first as *const () as usize);
    a.cbz(RET0, miss);
}

#[allow(clippy::too_many_arguments)]
fn emit_virtual_inter_ops(
    a: &mut Assembler,
    abi: &ZvalAbi,
    vm: &Vm<'_>,
    literals: &[Zval],
    inter_ops: &[VirtualInterOp],
    lbl_abort: Label,
    pinned_consts: &mut Vec<Zval>,
    pinned_tables: &mut PinnedTables,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
) {
    for inter in inter_ops {
        match inter {
            VirtualInterOp::SplitFirst(plan) => emit_split_first(a, plan, lbl_abort),
            VirtualInterOp::StringLength { src, dst } => {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *src, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                a.b_cond(Cond::Hs, lbl_abort);
                a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, *src, MJ_SCR3);
                a.ldr_w(MJ_SCR2, MJ_SCR1, 16);
                a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, *dst, MJ_SCR3);
            }
            VirtualInterOp::ArrayArgument { values, dst } => {
                let mut moves = 0;
                for (i, &value) in values.iter().enumerate() {
                    if matches!(value, Operand::Tmp(_)) {
                        moves |= 1 << i;
                    }
                    emit_operand_ptr(a, value, MJ_SCR0);
                    a.str(MJ_SCR0, SP, OFF_ARG_PTRS + i as u32 * 8);
                }
                a.add_imm(ARG0, SP, OFF_ARG_PTRS as u16);
                a.mov_imm64(ARG1, values.len() as u64);
                a.slot_addr(ARG2, MJ_SLOTS, *dst);
                a.mov_imm64(ARG3, moves);
                a.call_abs(
                    CALL_TMP,
                    super::abi::jit_packed_argument as *const () as usize,
                );
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::ScalarCast {
                cv,
                kind,
                preserve_null,
                dst_tmp,
            } => {
                let done = a.label();
                if *preserve_null {
                    let convert = a.label();
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                    a.b_cond(Cond::Ne, convert);
                    a.ldp_slot(RET0, RET1, MJ_SLOTS, *cv, MJ_SCR3);
                    a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                    a.b(done);
                    a.bind(convert);
                }
                // Both abort and success release produced_tmps. The destination
                // was checked to contain no owner before the first conversion.
                emit_identity_cast(
                    a,
                    Operand::Cv(*cv),
                    *kind,
                    *dst_tmp,
                    Some(vm),
                    done,
                    lbl_stub_clone,
                );
                a.slot_addr(ARG0, MJ_SLOTS, *cv);
                a.mov_imm64(ARG1, *kind as u64);
                a.slot_addr(ARG2, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_cast_plain::<true> as *const () as usize);
                a.cbz(RET0, lbl_abort);
                a.bind(done);
            }
            VirtualInterOp::Leaf(leaf, dst) => {
                emit_leaf_guard(a, vm, leaf.max_slots, lbl_abort, None);
                emit_inlined_leaf_call::<true>(
                    a,
                    abi,
                    leaf,
                    Some(*dst),
                    lbl_abort,
                    lbl_stub_clone,
                    pinned_tables,
                );
            }
            VirtualInterOp::FetchThis { dst_tmp } => {
                a.cbz(MJ_THIS, lbl_abort);
                emit_fetch_this_to_slot(a, abi, *dst_tmp);
            }
            VirtualInterOp::FetchThisProp { dst_tmp, prop_slot } => {
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, *prop_slot as u32, MJ_SCR3);
                emit_clone_defined_prop_to_slot(a, abi, *dst_tmp, lbl_abort, lbl_stub_clone, None);
            }
            VirtualInterOp::FoldedConst { dst_tmp, val } => {
                emit_load_const_cloned(a, abi, val, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                if !matches!(
                    val,
                    Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                ) {
                    pinned_consts.push(val.clone());
                }
            }
            VirtualInterOp::IntBinOp {
                code,
                op1,
                op2,
                dst_tmp,
            } => match *code {
                Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Mod => {
                    emit_integer_argument(a, abi, literals, *code, *op1, *op2, lbl_abort);
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                }
                Opcode::IsIdentical | Opcode::IsNotIdentical => {
                    emit_load_long_or_slow(a, abi, literals, *op1, MJ_SCR0, MJ_SCR3, lbl_abort);
                    emit_load_long_or_slow(a, abi, literals, *op2, MJ_SCR1, MJ_SCR3, lbl_abort);
                    a.cmp(MJ_SCR0, MJ_SCR1);
                    let cond = if *code == Opcode::IsIdentical {
                        Cond::Eq
                    } else {
                        Cond::Ne
                    };
                    let lbl_t = a.label();
                    let lbl_d = a.label();
                    a.b_cond(cond, lbl_t);
                    emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, false);
                    a.b(lbl_d);
                    a.bind(lbl_t);
                    emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, true);
                    a.bind(lbl_d);
                }
                _ => unreachable!(),
            },
            VirtualInterOp::BoolNot { op1, dst_tmp } => {
                let lbl_t = a.label();
                let lbl_f = a.label();
                let lbl_d = a.label();
                // `op1` is never `Operand::Tmp(_)` so `lbl_stub_drop` is never invoked here.
                emit_truth_branch(a, abi, literals, *op1, lbl_t, lbl_f, lbl_abort, lbl_abort);
                a.bind(lbl_t);
                emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, false);
                a.b(lbl_d);
                a.bind(lbl_f);
                emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, true);
                a.bind(lbl_d);
            }
            VirtualInterOp::TernarySelect {
                cond,
                true_val,
                false_val,
                dst_tmp,
            } => {
                let lbl_t = a.label();
                let lbl_f = a.label();
                let lbl_d = a.label();
                emit_truth_branch(a, abi, literals, *cond, lbl_t, lbl_f, lbl_abort, lbl_abort);
                a.bind(lbl_t);
                emit_guard_plain_value(a, abi, literals, *true_val, lbl_abort);
                emit_read_owned_value(a, abi, literals, *true_val, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                a.b(lbl_d);
                a.bind(lbl_f);
                emit_guard_plain_value(a, abi, literals, *false_val, lbl_abort);
                emit_read_owned_value(a, abi, literals, *false_val, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                a.bind(lbl_d);
            }
            VirtualInterOp::CloneThisProp { prop_slot, dst_tmp } => {
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.slot_addr(ARG0, MJ_THIS_PROPS, *prop_slot as u32);
                a.slot_addr(ARG1, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::Concat { op1, op2, dst_tmp } => {
                emit_guard_plain_value(a, abi, literals, *op1, lbl_abort);
                emit_guard_plain_value(a, abi, literals, *op2, lbl_abort);
                emit_operand_ptr(a, *op1, ARG0);
                emit_operand_ptr(a, *op2, ARG1);
                a.slot_addr(ARG2, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_concat_zvals as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::InitProps {
                plan,
                args,
                dst_tmp,
            } => {
                for &arg in args {
                    emit_guard_plain_value(a, abi, literals, arg, lbl_abort);
                }
                for (i, &arg) in args.iter().enumerate() {
                    emit_operand_ptr(a, arg, MJ_SCR0);
                    a.str(MJ_SCR0, SP, OFF_ARG_PTRS + 8 * i as u32);
                }
                let plan_ptr = pinned_tables.pin(*plan) as usize;
                a.mov(ARG0, MJ_VM);
                a.mov_imm64(ARG1, plan_ptr as u64);
                a.add_imm(ARG2, SP, OFF_ARG_PTRS as u16);
                a.slot_addr(ARG3, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_new_initialized_obj as *const () as usize);
                a.cmp_imm(RET0, 1);
                a.b_cond(Cond::Ne, lbl_abort);
            }
            VirtualInterOp::FetchDimR {
                container,
                key,
                is_is,
                dst_tmp,
            } => {
                emit_operand_ptr(a, *container, ARG0);
                emit_operand_ptr(a, *key, ARG1);
                a.slot_addr(ARG2, MJ_SLOTS, *dst_tmp);
                a.mov_imm64(ARG3, u64::from(*is_is));
                a.call_abs(CALL_TMP, jit_fetch_dim_r as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::InitArray { key, val, dst_tmp } => {
                if let Some(k) = *key {
                    emit_operand_ptr(a, k, ARG0);
                } else {
                    a.mov_imm64(ARG0, 0);
                }
                if let Some(v) = *val {
                    emit_operand_ptr(a, v, ARG1);
                } else {
                    a.mov_imm64(ARG1, 0);
                }
                a.mov_imm64(ARG2, 0); // move_val = 0 (keep any produced_tmp intact on abort)
                a.slot_addr(ARG3, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_init_array as *const () as usize);
                a.cmp_imm(RET0, 1);
                a.b_cond(Cond::Ne, lbl_abort);
            }
            VirtualInterOp::CoalesceThisPropDim {
                prop_slot,
                key,
                fallback,
                dst_tmp,
            } => {
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.slot_addr(ARG0, MJ_THIS_PROPS, *prop_slot as u32);
                emit_operand_ptr(a, *key, ARG1);
                emit_operand_ptr(a, *fallback, ARG2);
                a.slot_addr(ARG3, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_coalesce_dim as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::CoalesceThisProp { cv, slot, dst_tmp } => {
                let fetch = a.label();
                let selected = a.label();
                a.ldp_slot(RET0, RET1, MJ_SLOTS, *cv, MJ_SCR3);
                a.uxtb(MJ_SCR3, RET0);
                a.cmp_w_imm(MJ_SCR3, abi.tag_undef as u16);
                a.b_cond(Cond::Eq, fetch);
                a.cmp_w_imm(MJ_SCR3, abi.tag_null as u16);
                a.b_cond(Cond::Ne, selected);
                a.bind(fetch);
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, *slot as u32, MJ_SCR3);
                a.uxtb(MJ_SCR3, RET0);
                a.bind(selected);
                // A later send can still abort. Dropping a speculative array
                // or object could publish a possible GC root before replay.
                let plain = (abi.scalar_tag_mask | 0xffff) & !(1 << abi.tag_undef);
                a.branch_tag(MJ_SCR3, plain, MJ_SCR1, OutsideMask(lbl_abort));
                let store = a.label();
                a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR1, InMask(store));
                a.bl(lbl_stub_clone);
                a.bind(store);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
            }
            VirtualInterOp::Coalesce {
                val,
                fallback,
                dst_tmp,
            } => {
                let lbl_use_fb = a.label();
                let lbl_done = a.label();
                match *val {
                    Operand::Const(ci) => {
                        let c = literals.get(ci as usize).unwrap_or(&Zval::Null);
                        if matches!(c, Zval::Null | Zval::Undef) {
                            a.b(lbl_use_fb);
                        } else {
                            emit_load_const_cloned(a, abi, c, RET0, RET1, lbl_stub_clone);
                            a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                            a.b(lbl_done);
                        }
                    }
                    Operand::Cv(s) | Operand::Tmp(s) => {
                        a.ldp_slot(RET0, RET1, MJ_SLOTS, s, MJ_SCR3);
                        a.uxtb(MJ_SCR0, RET0);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, lbl_use_fb);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, lbl_use_fb);
                        a.branch_tag(
                            MJ_SCR0,
                            plain_tag_mask(abi),
                            MJ_SCR1,
                            OutsideMask(lbl_abort),
                        );
                        let lbl_store = a.label();
                        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_store));
                        a.bl(lbl_stub_clone);
                        a.bind(lbl_store);
                        a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                        a.b(lbl_done);
                    }
                    _ => a.b(lbl_abort),
                }
                a.bind(lbl_use_fb);
                emit_guard_plain_value(a, abi, literals, *fallback, lbl_abort);
                emit_read_owned_value(a, abi, literals, *fallback, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                a.bind(lbl_done);
            }
            VirtualInterOp::NestedBuiltin {
                builtin,
                args,
                dst_tmp,
            } => {
                let uses_prop = args.iter().any(|x| x.uses_this());
                if uses_prop {
                    a.cbz(MJ_THIS_PROPS, lbl_abort);
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, lbl_abort);
                }
                let replace = args.contains(&VirtualArg::Op(Operand::Tmp(*dst_tmp)));
                if replace {
                    // Only a scalar or string may retire before the outer
                    // call commits. No destructor can observe speculation.
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                    a.branch_tag(
                        MJ_SCR0,
                        abi.scalar_tag_mask | 0xffff,
                        MJ_SCR1,
                        OutsideMask(lbl_abort),
                    );
                }
                emit_final_arithmetic(a, abi, literals, args, lbl_abort);
                emit_fast_builtin(a, vm, literals, lbl_stub_clone, *builtin, args, lbl_abort);
                if replace {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, *dst_tmp, lbl_stub_drop);
                }
                a.load_scratch(MJ_SCR0, MJ_SCR1);
                a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
            }
        }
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

/// Retain a value in RET0/RET1 after a guard has restricted its tag to
/// scalars, strings, arrays and objects. Only SCR4 is clobbered. A 32-bit
/// variable shift or bit test uses the low five bits of the tag word.
fn emit_retain_plain(a: &mut Assembler, abi: &ZvalAbi, tags: u32) {
    debug_assert_eq!(tags & !plain_tag_mask(abi), 0);
    // String flag bit 2 denotes permanent storage. Every other owner in
    // this set has a verified strong count at offset zero of its payload.
    let counted = tags & (0x0f0f | (1 << abi.tag_arr) | (1 << abi.tag_obj));
    if counted == 0 {
        return;
    }
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    let done = a.label();
    if tags & !0xffff == 0 {
        a.tbnz(RET0, 2, done);
    } else if counted != tags {
        a.mov_imm64(MJ_SCR4, u64::from(counted));
        #[cfg(target_arch = "aarch64")]
        {
            a.lsrv_w(MJ_SCR4, MJ_SCR4, RET0);
            a.tbz(MJ_SCR4, 0, done);
        }
        #[cfg(target_arch = "x86_64")]
        a.test_bit_zero(MJ_SCR4, RET0, done);
    }
    a.ldr(MJ_SCR4, RET1, 0);
    a.add_imm(MJ_SCR4, MJ_SCR4, 1);
    a.str(MJ_SCR4, RET1, 0);
    a.bind(done);
    #[cfg(feature = "jit-profile")]
    a.span(start, "retain");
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
fn emit_fe_fetch_inline(
    a: &mut Assembler,
    abi: &ZvalAbi,
    fe_off: u32,
    dst: u32,
    dst_is_tmp: bool,
    key: Operand,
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
        if let Operand::Tmp(k) = key {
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
fn emit_finish_iterator(a: &mut Assembler, abi: &ZvalAbi, offset: u32, iter: u32) {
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

fn fe_key_assignment(ops: &[Op], ip: usize) -> Option<(u32, u32)> {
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
fn emit_fe_key_assignment(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ops: &[Op],
    ip: usize,
    labels: &[Label],
    checked: Option<Label>,
) {
    if let Some((key, dst)) = fe_key_assignment(ops, ip) {
        let transfer = a.label();
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, dst, MJ_SCR3);
        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(transfer));
        // An immortal key owns nothing. A shared string can release its
        // share without a call. Keep final releases on the Assign path,
        // which installs the new key before checking pending destructors.
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, labels[ip + 1]);
        a.mov_imm64(MJ_SCR1, 4);
        a.tst_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, transfer);
        a.ldr_slot_payload(MJ_SCR3, MJ_SLOTS, dst, MJ_SCR4);
        a.ldr(MJ_SCR4, MJ_SCR3, 0);
        a.cmp_imm(MJ_SCR4, 1);
        a.b_cond(Cond::Eq, labels[ip + 1]);
        a.sub_imm(MJ_SCR4, MJ_SCR4, 1);
        a.str(MJ_SCR4, MJ_SCR3, 0);
        a.bind(transfer);
        a.ldp_slot(RET0, RET1, MJ_SLOTS, key, MJ_SCR3);
        emit_store_undef(a, abi, MJ_SLOTS, key);
        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
        a.b(checked.unwrap_or(labels[ip + 2]));
    } else if let Some(entry) = checked {
        a.b(entry);
    }
}

/// For a one-piece split, the first iteration consumes the entire array.
/// Keep the original code at every label: the ternary's other arm, loop
/// backedges, and splits with actual delimiters still use those instructions.
fn emit_split_loop(
    a: &mut Assembler,
    oa: &OpArray,
    call: &VirtualBuiltinCall,
    fe_tmps: &[u32],
    labels: &[Label],
) {
    let [
        VirtualArg::Op(Operand::Const(sep)),
        VirtualArg::Op(Operand::Cv(src)),
    ] = call.args.as_slice()
    else {
        return;
    };
    let Some(Zval::Str(sep)) = oa.literals.get(*sep as usize) else {
        return;
    };
    let [delimiter] = sep.as_bytes() else { return };
    let ops = &oa.ops;
    let invoke = &ops[call.do_ip];
    if call.do_ip != call.init_ip + 3
        || !matches!(invoke.result, Operand::Tmp(_))
        || invoke.ext & crate::compile::stmt::RESULT_UNUSED != 0
    {
        return;
    }
    let mut ip = call.do_ip + 1;
    let mut result = invoke.result;
    if let Some(copy) = ops.get(ip)
        && copy.code == Opcode::QmAssign
        && copy.op1 == result
        && matches!(copy.result, Operand::Tmp(_))
    {
        ip += 1;
        result = copy.result;
    }
    // Either FE_RESET_R consumes the split directly, or a local holds it
    // until unset($local[$key]) removes the only bucket. No PHP code can
    // observe the intermediate array in either sequence.
    let remaining = match ops.get(ip) {
        Some(op) if op.code == Opcode::Assign && op.op2 == result && op.result.is_unused() => {
            let Operand::Cv(array) = op.op1 else { return };
            ip += 1;
            Some(array)
        }
        _ => None,
    };
    let Some([reset, fetch, ..]) = ops.get(ip..) else {
        return;
    };
    let (Operand::Tmp(iter), Operand::Cv(value)) = (reset.result, fetch.op2) else {
        return;
    };
    if reset.code != Opcode::FeResetR
        || reset.op1 != remaining.map_or(result, Operand::Cv)
        || fetch.code != Opcode::FeFetchR
        || fetch.op1 != reset.result
        || !matches!(fetch.result, Operand::Tmp(_) | Operand::Unused)
    {
        return;
    }
    ip += 2;
    let key_dst = if let Some(array) = remaining {
        let Some([key, unset, ..]) = ops.get(ip..) else {
            return;
        };
        let Operand::Cv(index) = key.op1 else { return };
        if fetch.result.is_unused()
            || key.code != Opcode::Assign
            || key.op2 != fetch.result
            || !key.result.is_unused()
            || unset.code != Opcode::UnsetDim
            || unset.op1 != reset.op1
            || unset.op2 != key.op1
            || array == index
            || array == value
            || value == index
        {
            return;
        }
        ip += 2;
        key.op1
    } else {
        fetch.result
    };
    let Some(&body) = labels.get(ip) else { return };
    let Some(fe_idx) = fe_tmps.iter().position(|&t| t == iter) else {
        return;
    };
    let fe_off = OFF_FE_ITERS + fe_idx as u32 * FE_ITER_STRIDE;
    let abi = ZvalAbi::get();
    let miss = a.label();
    // No hidden releases or references in the bypassed temporaries.
    for operand in [invoke.result, result, reset.result, fetch.result] {
        if let Operand::Tmp(slot) = operand {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, slot, miss);
        }
    }
    if let Operand::Cv(index) = key_dst {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, index, miss);
    }
    a.ldr(MJ_SCR0, SP, fe_off);
    a.cbnz(MJ_SCR0, miss);
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, u64::from(*delimiter));
    a.slot_addr(ARG2, MJ_SLOTS, *src);
    if let Some(array) = remaining {
        a.slot_addr(ARG3, MJ_SLOTS, array);
    } else {
        a.mov_imm64(ARG3, 0);
    }
    a.slot_addr(ARG4, MJ_SLOTS, value);
    a.slot_addr(ARG5, MJ_SLOTS, iter);
    a.call_abs(CALL_TMP, jit_explode_singleton as *const () as usize);
    a.cbz(RET0, miss);
    a.mov_imm64(MJ_SCR0, 1);
    a.str(MJ_SCR0, SP, fe_off + 8);
    if let Operand::Cv(index) | Operand::Tmp(index) = key_dst {
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.mov_imm64(MJ_SCR1, 0);
        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, index, MJ_SCR3);
    }
    a.b(body);
    a.bind(miss);
}

#[allow(clippy::too_many_arguments)]
fn emit_virtual_builtin_call(
    a: &mut Assembler,
    abi: &ZvalAbi,
    vm: &Vm<'_>,
    ops: &[Op],
    literals: &[Zval],
    vcall: &VirtualBuiltinCall,
    labels: &[Label],
    mode: EmitMode,
    slow_sites: &mut Vec<SlowSite>,
    pinned_consts: &mut Vec<Zval>,
    pinned_tables: &mut PinnedTables,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
    lbl_resume_parent: Label,
) {
    let slow_init = make_slow(a, slow_sites, vcall.init_ip, vcall.do_ip + 1);
    let do_op = &ops[vcall.do_ip];
    let result_unused =
        do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;

    let lbl_abort = if vcall.produced_tmps.is_empty()
        || (mode.is_frameless() && vcall.nested_user_call.is_some())
    {
        slow_init
    } else {
        a.label()
    };

    if !result_unused
        && let Operand::Tmp(dst) = do_op.result
        && !vcall.args.contains(&VirtualArg::Op(do_op.result))
        && !vcall.produced_tmps.contains(&dst)
    {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow_init);
    }
    for &arg in &vcall.args {
        if let VirtualArg::Defaulted { cv, tmp, .. } = arg {
            // Skipping a TMP write must not skip the release of a live owner.
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, tmp, slow_init);
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
            a.b_cond(Cond::Eq, slow_init);
        }
        if let VirtualArg::Op(Operand::Tmp(t)) = arg
            && !vcall.produced_tmps.contains(&t)
        {
            emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow_init);
        }
    }
    for &t in &vcall.produced_tmps {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, slow_init);
    }

    // If any argument borrows `$this->props[slot]` directly, guard `MJ_THIS_PROPS` + flags once!
    let uses_this_prop_arg = vcall.args.iter().any(|arg| arg.uses_this());
    if uses_this_prop_arg {
        a.cbz(MJ_THIS_PROPS, slow_init);
        a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
        a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
        a.tst_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, slow_init);
    }

    emit_virtual_inter_ops(
        a,
        abi,
        vm,
        literals,
        &vcall.inter_ops,
        lbl_abort,
        pinned_consts,
        pinned_tables,
        lbl_stub_clone,
        lbl_stub_drop,
    );

    emit_final_arithmetic(a, abi, literals, &vcall.args, lbl_abort);

    if let Some(ref inner) = vcall.nested_user_call {
        emit_virtual_user_call(
            a,
            abi,
            vm,
            ops,
            literals,
            inner,
            labels,
            mode,
            slow_sites,
            pinned_consts,
            pinned_tables,
            lbl_stub_clone,
            lbl_stub_drop,
            lbl_exit_interp,
            lbl_exit_frame_done,
            lbl_resume_parent,
            Some(lbl_abort),
        );
    }

    if mode.is_frameless()
        && let Some(inner) = &vcall.nested_user_call
    {
        // The inner call has committed. A failed pure builtin probe leaves
        // its result intact for SEND, including object conversions in PHP.
        let BuiltinDispatch::Fast(builtin) = vcall.dispatch else {
            unreachable!()
        };
        let (Operand::Tmp(arg), Operand::Tmp(dst)) = (ops[inner.do_ip].result, do_op.result) else {
            unreachable!()
        };
        let resume = make_slow(a, slow_sites, inner.do_ip + 1, vcall.do_ip + 1);
        emit_fast_builtin(
            a,
            vm,
            literals,
            lbl_stub_clone,
            builtin,
            &vcall.args,
            resume,
        );
        let exit = make_dtor_exit(a, slow_sites, vcall.do_ip + 1);
        a.load_scratch(RET0, RET1);
        if arg == dst {
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, dst, lbl_stub_drop, exit);
        } else {
            a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            a.mov_imm64(RET0, abi.raw_undef[0]);
            a.mov_imm64(RET1, abi.raw_undef[1]);
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, arg, lbl_stub_drop, exit);
        }
        return;
    }

    let mut lbl_post_err: Option<Label> = None;
    match &vcall.dispatch {
        BuiltinDispatch::Dimension(builtin, container, key) => {
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, *builtin as u64);
            emit_operand_ptr(a, *container, ARG2);
            emit_operand_ptr(a, *key, ARG3);
            a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
            a.call_abs(
                CALL_TMP,
                super::abi::jit_dimension_builtin as *const () as usize,
            );
            a.cbz(RET0, lbl_abort);
        }
        BuiltinDispatch::Direct(func_ref) => {
            if func_ref.fast_builtin() == Some(FastBuiltin::MbCheckEncoding) {
                emit_varg_ptr(a, vcall.args[0], MJ_SCR1);
                a.ldrb(MJ_SCR0, MJ_SCR1, 0);
                a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                a.b_cond(Cond::Hs, lbl_abort);
            }
            let func_ptr = pinned_tables.pin(func_ref.clone()) as usize;
            for (idx, &arg) in vcall.args.iter().enumerate() {
                emit_varg_ptr(a, arg, MJ_SCR0);
                a.str(MJ_SCR0, SP, OFF_ARGV + (idx as u32) * 8);
            }
            a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, func_ptr as u64);
            let argc_bits = (vcall.args.len() as u64)
                | if vcall.nested_user_call.is_some() {
                    super::abi::BUILTIN_MUST_COMPLETE as u64
                } else {
                    0
                };
            a.mov_imm64(ARG2, argc_bits);
            a.add_imm(ARG3, SP, OFF_ARGV as u16);
            a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
            a.call_abs(CALL_TMP, jit_call_builtin_direct as *const () as usize);
            if vcall.nested_user_call.is_none() {
                a.cbz(RET0, lbl_abort);
            }
            let lbl_err = a.label();
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, lbl_err);
            lbl_post_err = Some(lbl_err);
        }
        BuiltinDispatch::Fast(builtin) => {
            let builtin = *builtin;
            if vcall
                .args
                .iter()
                .any(|arg| matches!(arg, VirtualArg::ThisDim { .. }))
            {
                emit_fast_builtin(
                    a,
                    vm,
                    literals,
                    lbl_stub_clone,
                    builtin,
                    &vcall.args,
                    lbl_abort,
                );
            } else if let Some(table) = vcall.byte_table {
                emit_byte_table::<false>(a, builtin, table, vcall.args[0], lbl_abort);
            } else if let Some(matches_cv) = vcall.preg_matches_cv {
                emit_varg_ptr(a, vcall.args[0], MJ_SCR0);
                a.str(MJ_SCR0, SP, OFF_ARGV);
                emit_varg_ptr(a, vcall.args[1], MJ_SCR0);
                a.str(MJ_SCR0, SP, OFF_ARGV + 8);
                if vcall.args.len() >= 4 {
                    emit_varg_ptr(a, vcall.args[3], MJ_SCR0);
                } else {
                    a.mov_imm64(MJ_SCR0, 0);
                }
                a.str(MJ_SCR0, SP, OFF_ARGV + 16);
                if vcall.args.len() >= 5 {
                    emit_varg_ptr(a, vcall.args[4], MJ_SCR0);
                } else {
                    a.mov_imm64(MJ_SCR0, 0);
                }
                a.str(MJ_SCR0, SP, OFF_ARGV + 24);

                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                a.mov(ARG0, MJ_VM);
                a.slot_addr(ARG1, MJ_SLOTS, matches_cv);
                a.add_imm(ARG2, SP, OFF_ARGV as u16);
                a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_eval_preg_match_matches as *const () as usize);
                a.cbz(RET0, lbl_abort);
            } else if vcall.args.len() == 1
                && builtin == FastBuiltin::Strlen
                && matches!(
                    vcall.args[0],
                    VirtualArg::Op(Operand::Cv(_) | Operand::Tmp(_)) | VirtualArg::ThisProp(_)
                )
            {
                emit_varg_ptr(a, vcall.args[0], MJ_SCR1);
                a.ldrb(MJ_SCR0, MJ_SCR1, 0);
                a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                a.b_cond(Cond::Hs, lbl_abort);
                a.ldr(MJ_SCR1, MJ_SCR1, 8);
                a.ldr_w(MJ_SCR2, MJ_SCR1, 16);
                a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_SCRATCH_ZVAL as i32);
            } else if vcall.args.len() == 1
                && let Some(tc_mask) = builtin.typecheck_mask()
                && let Some(tag_mask) = typecheck_fast_tag_mask(abi, tc_mask)
                && tc_mask & mask::RESOURCE == 0
            {
                emit_varg_ptr(a, vcall.args[0], MJ_SCR1);
                a.ldrb(MJ_SCR0, MJ_SCR1, 0);
                a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                a.b_cond(Cond::Eq, lbl_abort);
                a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                a.b_cond(Cond::Eq, lbl_abort);
                let lbl_true = a.label();
                let lbl_done_tc = a.label();
                a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_true));
                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_false);
                a.b(lbl_done_tc);
                a.bind(lbl_true);
                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_true);
                a.bind(lbl_done_tc);
            } else if matches!(builtin, FastBuiltin::Strspn | FastBuiltin::Strcspn)
                && (2..=4).contains(&vcall.args.len())
                && let VirtualArg::Op(Operand::Const(mask_ci)) = vcall.args[1]
                && let Some(Zval::Str(mask_str)) = literals.get(mask_ci as usize)
            {
                let mut uniq = [0u8; 4];
                let mut n_uniq = 0usize;
                for &b in mask_str.as_bytes() {
                    if !uniq[..n_uniq.min(4)].contains(&b) {
                        if n_uniq < 4 {
                            uniq[n_uniq] = b;
                        }
                        n_uniq += 1;
                    }
                }
                if builtin == FastBuiltin::Strcspn && (1..=3).contains(&n_uniq) {
                    let packed = (uniq[0] as u64)
                        | ((uniq[1] as u64) << 8)
                        | ((uniq[2] as u64) << 16)
                        | ((n_uniq as u64) << 24);
                    emit_varg_ptr(a, vcall.args[0], ARG0);
                    a.mov_imm64(ARG1, packed);
                    if vcall.args.len() >= 3 {
                        emit_varg_ptr(a, vcall.args[2], ARG2);
                    } else {
                        a.mov_imm64(ARG2, 0);
                    }
                    if vcall.args.len() >= 4 {
                        emit_varg_ptr(a, vcall.args[3], ARG3);
                    } else {
                        a.mov_imm64(ARG3, 0);
                    }
                    a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_strcspn_memchr as *const () as usize);
                    a.cbz(RET0, lbl_abort);
                } else {
                    // Compile-time precomputed 256-bit mask: ZERO `memset`, ZERO `eval_other_builtin`!
                    let mut bits = [0u64; 4];
                    for &b in mask_str.as_bytes() {
                        bits[(b >> 6) as usize] |= 1u64 << (b & 63);
                    }
                    let mask_ptr = pinned_tables.pin(bits);
                    emit_varg_ptr(a, vcall.args[0], ARG0);
                    a.mov_imm64(ARG1, mask_ptr as u64);
                    if vcall.args.len() >= 3 {
                        emit_varg_ptr(a, vcall.args[2], ARG2);
                    } else {
                        a.mov_imm64(ARG2, 0);
                    }
                    if vcall.args.len() >= 4 {
                        emit_varg_ptr(a, vcall.args[3], ARG3);
                    } else {
                        a.mov_imm64(ARG3, 0);
                    }
                    a.mov_imm64(ARG4, u64::from(builtin == FastBuiltin::Strspn));
                    a.add_imm(ARG5, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_strspn_mask256 as *const () as usize);
                    a.cbz(RET0, lbl_abort);
                }
            } else if builtin == FastBuiltin::SubstrCompare && (3..=5).contains(&vcall.args.len()) {
                emit_varg_ptr(a, vcall.args[0], ARG0);
                emit_varg_ptr(a, vcall.args[1], ARG1);
                emit_varg_ptr(a, vcall.args[2], ARG2);
                if vcall.args.len() >= 4 {
                    emit_varg_ptr(a, vcall.args[3], ARG3);
                } else {
                    a.mov_imm64(ARG3, 0);
                }
                if vcall.args.len() >= 5 {
                    emit_varg_ptr(a, vcall.args[4], ARG4);
                } else {
                    a.mov_imm64(ARG4, 0);
                }
                a.add_imm(ARG5, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_substr_compare as *const () as usize);
                a.cbz(RET0, lbl_abort);
            } else if builtin == FastBuiltin::Strpos && (2..=3).contains(&vcall.args.len()) {
                emit_varg_ptr(a, vcall.args[0], ARG0);
                emit_varg_ptr(a, vcall.args[1], ARG1);
                if vcall.args.len() == 3 {
                    emit_varg_ptr(a, vcall.args[2], ARG2);
                } else {
                    a.mov_imm64(ARG2, 0);
                }
                a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_strpos as *const () as usize);
                a.cbz(RET0, lbl_abort);
            } else if builtin == FastBuiltin::Substr && (2..=3).contains(&vcall.args.len()) {
                emit_varg_ptr(a, vcall.args[0], ARG0);
                emit_varg_ptr(a, vcall.args[1], ARG1);
                if vcall.args.len() == 3 {
                    emit_varg_ptr(a, vcall.args[2], ARG2);
                } else {
                    a.mov_imm64(ARG2, 0);
                }
                a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_substr as *const () as usize);
                a.cbz(RET0, lbl_abort);
            } else if builtin == FastBuiltin::Strtolower && vcall.args.len() == 1 {
                emit_varg_ptr(a, vcall.args[0], ARG0);
                a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_strtolower as *const () as usize);
                a.cbz(RET0, lbl_abort);
            } else if builtin == FastBuiltin::StrStartsWith && vcall.args.len() == 2 {
                emit_varg_ptr(a, vcall.args[0], ARG0);
                emit_varg_ptr(a, vcall.args[1], ARG1);
                #[cfg(target_arch = "aarch64")]
                let done = emit_string_prefix(a, abi, lbl_abort);
                a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_str_starts_with as *const () as usize);
                a.cbz(RET0, lbl_abort);
                #[cfg(target_arch = "aarch64")]
                a.bind(done);
            } else if builtin == FastBuiltin::Strtr && vcall.args.len() == 3 {
                emit_varg_ptr(a, vcall.args[0], ARG0);
                emit_varg_ptr(a, vcall.args[1], ARG1);
                emit_varg_ptr(a, vcall.args[2], ARG2);
                a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_strtr_3arg as *const () as usize);
                a.cbz(RET0, lbl_abort);
            } else {
                emit_fast_builtin(
                    a,
                    vm,
                    literals,
                    lbl_stub_clone,
                    builtin,
                    &vcall.args,
                    lbl_abort,
                );
            }
        }
    }

    for &arg in &vcall.args {
        if let VirtualArg::Op(Operand::Tmp(t)) = arg {
            emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
            emit_store_undef(a, abi, MJ_SLOTS, t);
        }
    }
    for &t in &vcall.produced_tmps {
        if !vcall.args.contains(&VirtualArg::Op(Operand::Tmp(t))) {
            emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
            emit_store_undef(a, abi, MJ_SLOTS, t);
        }
    }

    if result_unused {
        a.load_scratch(ARG0, ARG1);
        let lbl_done = a.label();
        a.uxtb(MJ_SCR0, ARG0);
        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
        a.bl(lbl_stub_drop);
        a.bind(lbl_done);
    } else if let Operand::Tmp(dst) = do_op.result {
        a.load_scratch(MJ_SCR0, MJ_SCR1);
        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
    }

    if !vcall.produced_tmps.is_empty() || lbl_post_err.is_some() {
        let lbl_after_abort = a.label();
        a.b(lbl_after_abort);
        if let Some(lbl_err) = lbl_post_err {
            a.bind(lbl_err);
            for &arg in &vcall.args {
                if let VirtualArg::Op(Operand::Tmp(t)) = arg {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
            }
            for &t in &vcall.produced_tmps {
                if !vcall.args.contains(&VirtualArg::Op(Operand::Tmp(t))) {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
            }
            let exit = make_dtor_exit(a, slow_sites, vcall.do_ip + 1);
            a.b(exit);
        }
        if !vcall.produced_tmps.is_empty() {
            a.bind(lbl_abort);
            for &t in &vcall.produced_tmps {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
            a.b(slow_init);
        }
        a.bind(lbl_after_abort);
    }
}

fn emit_guard_user_arg(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    arg: VirtualArg,
    slow: Label,
) {
    match arg {
        VirtualArg::Op(op) => emit_guard_plain_value(a, abi, literals, op, slow),
        VirtualArg::ThisProp(slot) => {
            a.cbz(MJ_THIS_PROPS, slow);
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
            a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
            a.tst_w(MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Ne, slow);
            a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, slot as u32, MJ_SCR3);
            a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
        }
        VirtualArg::Arithmetic { .. }
        | VirtualArg::Defaulted { .. }
        | VirtualArg::ThisDim { .. } => unreachable!(),
    }
}

/// A monomorphic target with a successful inner call can enter the
/// normal native send path. No argument has changed ownership yet.
fn emit_nested_entry(
    a: &mut Assembler,
    abi: &ZvalAbi,
    call: &VirtualUserCall,
    miss: Label,
    ready: Label,
) {
    let arm = call.arms[0];
    debug_assert_eq!(call.arms.len(), 1);
    debug_assert!(call.args.len() <= arm.callee_num_params as usize);
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, arm.func_ptr as u64);
    a.call_abs(CALL_TMP, super::abi::jit_nested_entry as *const () as usize);
    a.cbz(RET0, miss);
    a.str(RET0, SP, OFF_CALLEE_ENTRY);
    match call.receiver {
        UserCallReceiver::This => a.str(MJ_THIS, SP, OFF_CALLEE_THIS),
        UserCallReceiver::NewObject { dst_tmp, .. } | UserCallReceiver::Cv(dst_tmp) => {
            // The inner call used our outgoing packet. Recover the receiver
            // from its owner after a native return.
            a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
            a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
            a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
        }
        UserCallReceiver::None => {
            a.mov_imm64(MJ_SCR0, 0);
            a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
        }
        _ => unreachable!(),
    }
    a.mov_imm64(MJ_SCR2, arm.callee_num_slots as u64);
    a.b(ready);
}

fn temporary_send_mask(args: &[VirtualArg]) -> u8 {
    let mut mask = 0;
    for (i, arg) in args.iter().enumerate() {
        if matches!(arg, VirtualArg::Op(Operand::Tmp(_))) {
            mask |= 1 << i;
        }
    }
    mask
}

fn framed_output(a: &mut Assembler, reg: Reg, destination: Option<u32>) {
    if let Some(slot) = destination {
        a.slot_addr(reg, MJ_SLOTS, slot);
    } else {
        a.add_imm(reg, SP, OFF_SCRATCH_ZVAL as u16);
    }
}

/// Emit the framed fallback after all replay guards. Only the general
/// packet can represent a committed call with temporaries to clean up.
fn emit_framed_call(
    a: &mut Assembler,
    ucall: &VirtualUserCall,
    line: u32,
    destination: Option<u32>,
) -> u8 {
    if let Some(site) = ucall.arms.first().and_then(|arm| arm.short_call) {
        // A receiver outside the compiled arm can resolve to a different
        // framed target. Only that path supplied a FuncRef in the packet.
        let dynamic = ucall.megamorphic_method.as_ref().map(|_| {
            let label = a.label();
            a.ldr(MJ_SCR0, SP, OFF_FE_ITERS);
            a.cbnz(MJ_SCR0, label);
            label
        });
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);
        if ucall.arms.len() == 1 {
            a.mov_imm64(ARG2, site as u64);
        } else {
            a.ldr(ARG2, SP, OFF_FE_ITERS + 8);
        }
        framed_output(a, ARG3, destination);
        let bridge = if ucall.args.len() <= 2 {
            for (i, reg) in [ARG4, ARG5].into_iter().enumerate() {
                if let Some(&arg) = ucall.args.get(i) {
                    emit_varg_ptr(a, arg, reg);
                } else {
                    a.mov_imm64(reg, 0);
                }
            }
            match ucall.args.len() {
                0 => super::abi::jit_call_short::<0> as *const (),
                1 => super::abi::jit_call_short::<1> as *const (),
                2 => super::abi::jit_call_short::<2> as *const (),
                _ => unreachable!(),
            }
        } else {
            for (i, &arg) in ucall.args.iter().enumerate() {
                emit_varg_ptr(a, arg, ARG4);
                a.str(ARG4, SP, OFF_ARG_PTRS + i as u32 * 8);
            }
            a.add_imm(ARG4, SP, OFF_ARG_PTRS as u16);
            a.mov_imm64(ARG5, ucall.args.len() as u64);
            super::abi::jit_call_wide as *const ()
        };
        a.call_abs(CALL_TMP, bridge as usize);
        if let Some(dynamic) = dynamic {
            let done = a.label();
            a.b(done);
            a.bind(dynamic);
            emit_framed_packet(a, ucall, line, destination);
            a.bind(done);
        }
        return 0;
    }
    emit_framed_packet(a, ucall, line, destination)
}

fn emit_framed_packet(
    a: &mut Assembler,
    ucall: &VirtualUserCall,
    line: u32,
    destination: Option<u32>,
) -> u8 {
    // Framed callers have no inline iterators. The packet and its
    // argument pointers fit entirely below the saved called scope.
    use super::abi::FramedCallTarget;
    const ARGV: u32 = std::mem::offset_of!(FramedCallTarget, argv) as u32;
    const {
        assert!(OFF_FE_ITERS + size_of::<FramedCallTarget>() as u32 <= OFF_CALLED_SCOPE);
    }
    let move_mask = temporary_send_mask(&ucall.args);
    for (idx, &arg) in ucall.args.iter().enumerate() {
        emit_varg_ptr(a, arg, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_FE_ITERS + ARGV + (idx as u32) * 8);
    }
    let mut flags_bits: u64 = if ucall.nested_user_call.is_some() {
        super::abi::FRAMED_CALL_MUST_COMPLETE as u64
    } else {
        0
    };
    if let UserCallReceiver::Tmp(slot) = ucall.receiver {
        a.slot_addr(MJ_SCR0, MJ_SLOTS, slot);
        flags_bits |= super::abi::FRAMED_CALL_MOVE_THIS as u64;
    } else {
        a.ldr(MJ_SCR0, SP, OFF_CALLEE_THIS);
        if matches!(ucall.receiver, UserCallReceiver::NewObject { .. }) {
            flags_bits |= super::abi::FRAMED_CALL_IS_CTOR as u64;
        } else if matches!(ucall.receiver, UserCallReceiver::This) {
            flags_bits |= super::abi::FRAMED_CALL_IMPLICIT_THIS as u64;
        }
    }
    a.str(MJ_SCR0, SP, OFF_FE_ITERS + 16);
    // The saved caller IP is do_ip + 1, so Frame::line() would
    // reload this exact line from the caller's op array.
    a.mov_imm64(MJ_SCR0, line as u64);
    a.str(MJ_SCR0, SP, OFF_FE_ITERS + 24);
    framed_output(a, MJ_SCR0, destination);
    a.str(MJ_SCR0, SP, OFF_FE_ITERS + 32);
    let packed = flags_bits
        | ((move_mask as u64) << 40)
        | ((ucall.args.len() as u64) << 32)
        | ((ucall.do_ip + 1) as u64);
    a.mov_imm64(MJ_SCR0, packed);
    a.str(MJ_SCR0, SP, OFF_FE_ITERS + 40);
    a.mov(ARG0, MJ_VM);
    load_fi_or_depth(a, ARG1);
    a.add_imm(ARG2, SP, OFF_FE_ITERS as u16);
    a.call_abs(CALL_TMP, jit_call_user_framed_direct as *const () as usize);
    move_mask
}

/// Probe a secondary method cache. ARG0 points at the pinned site and
/// SCR0 holds the live receiver class. No arguments have moved yet.
/// On a native hit SCR1/2 carry the entry and layout. A paused framed
/// target instead supplies the two pointers in the outgoing call packet.
fn emit_method_lookup(a: &mut Assembler, ready: Label, miss: Label, framed: Option<Label>) {
    use super::abi::{METHOD_LINKS, MethodLink, MethodSite};
    use std::mem::offset_of;
    const {
        assert!(METHOD_LINKS.is_power_of_two());
        assert!(size_of::<MethodLink>() == 32);
        assert!(size_of::<Option<Box<super::abi::FramedLinks>>>() == 8);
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
    let paused = framed.map(|_| a.label());
    a.ldr(MJ_SCR2, MJ_SCR2, 0);
    a.cbz(MJ_SCR2, paused.unwrap_or(resolve));
    a.mov(MJ_SCR1, MJ_SCR2);
    a.ldr(
        MJ_SCR2,
        MJ_SCR3,
        ROW + offset_of!(MethodLink, layout) as u32,
    );
    a.b(ready);
    if let (Some(paused), Some(framed)) = (paused, framed) {
        a.bind(paused);
        // Only framed sites have this Box. Its allocation is stable for
        // the whole lifetime of the pinned site. SCR1 still holds the row.
        a.ldr(MJ_SCR2, ARG0, offset_of!(MethodSite, framed) as u32);
        a.cbz(MJ_SCR2, resolve);
        a.add_lsl(MJ_SCR3, MJ_SCR2, MJ_SCR1, 4);
        a.ldr(MJ_SCR0, MJ_SCR3, 0);
        a.cbz(MJ_SCR0, resolve);
        a.ldr(MJ_SCR1, MJ_SCR3, 8);
        a.stp(MJ_SCR0, MJ_SCR1, SP, OFF_FE_ITERS as i32);
        a.b(framed);
    }
    a.bind(resolve);
    a.mov(ARG2, ARG0);
    a.mov(ARG0, MJ_VM);
    a.ldr(ARG1, SP, OFF_CALLEE_THIS);
    a.add_imm(ARG3, SP, OFF_CALL_TARGET as u16);
    #[cfg(target_arch = "aarch64")]
    a.str(Reg::Lr, SP, OFF_CALLEE_ENTRY);
    a.call_abs(CALL_TMP, jit_prepare_method_call as *const () as usize);
    #[cfg(target_arch = "aarch64")]
    a.ldr(Reg::Lr, SP, OFF_CALLEE_ENTRY);
    a.cbz(RET0, miss);
    if let Some(framed) = framed {
        let native = a.label();
        a.cmp_imm(RET0, 2);
        a.b_cond(Cond::Ne, native);
        a.ldr(MJ_SCR0, SP, OFF_CALL_TARGET);
        a.ldr(MJ_SCR1, SP, OFF_CALL_TARGET + 8);
        a.stp(MJ_SCR0, MJ_SCR1, SP, OFF_FE_ITERS as i32);
        a.b(framed);
        a.bind(native);
    }
    a.ldr(MJ_SCR1, SP, OFF_CALL_TARGET);
    a.ldr(MJ_SCR2, SP, OFF_CALL_TARGET + 8);
}

/// Emit a direct user call, including framed and interpreter fallbacks.
#[allow(clippy::too_many_arguments)]
fn emit_virtual_user_call(
    a: &mut Assembler,
    abi: &ZvalAbi,
    vm: &Vm<'_>,
    ops: &[Op],
    literals: &[Zval],
    ucall: &VirtualUserCall,
    labels: &[Label],
    mode: EmitMode,
    slow_sites: &mut Vec<SlowSite>,
    pinned_consts: &mut Vec<Zval>,
    pinned_tables: &mut PinnedTables,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
    lbl_resume_parent: Label,
    override_slow_init: Option<Label>,
) {
    let slow_init = override_slow_init
        .unwrap_or_else(|| make_slow(a, slow_sites, ucall.init_ip, ucall.do_ip + 1));
    if let Some((scope, called)) = ucall.relative_scope {
        // Check before producing any argument temporaries. A miss resumes
        // at INIT with the original caller and all operands intact.
        emit_called_class(a, abi, mode, Some(scope), slow_init);
        a.cmp_class(MJ_SCR3, called, MJ_SCR1);
        a.b_cond(Cond::Ne, slow_init);
    }
    let do_op = &ops[ucall.do_ip];
    let result_unused =
        do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;

    let nested_native = mode.is_frameless() && ucall.nested_user_call.is_some();
    let lbl_abort = if ucall.produced_tmps.is_empty() || nested_native {
        slow_init
    } else {
        a.label()
    };

    // Guard destination slot is scalar/undef before running
    if let UserCallReceiver::NewObject { dst_tmp, .. }
    | UserCallReceiver::InitProps { dst_tmp, .. } = ucall.receiver
    {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst_tmp, slow_init);
    }
    if !result_unused
        && let Operand::Tmp(dst) = do_op.result
        && !ucall.args.contains(&VirtualArg::Op(do_op.result))
        && !ucall.produced_tmps.contains(&dst)
        && ucall.receiver != UserCallReceiver::Tmp(dst)
        && ucall.receiver != UserCallReceiver::DynamicClosureTmp(dst)
    {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow_init);
    }
    for &t in &ucall.produced_tmps {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, slow_init);
    }

    let hdr = stack_header(a, MJ_SCR0);
    a.cbz(hdr, slow_init);
    // Bound nested frameless native C-stack depth to prevent native stack overflow on recursion.
    if mode.is_frameless() {
        a.ldr_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        a.cmp_w_imm(MJ_SCR1, 64);
        a.b_cond(Cond::Hs, slow_init);
    }

    // Resolve receiver (`callee_this`) and select matching PIC arm `(entry_ptr, slots_and_params)`!
    let is_dynamic_closure = matches!(
        ucall.receiver,
        UserCallReceiver::DynamicClosureCv(_) | UserCallReceiver::DynamicClosureTmp(_)
    );
    let may_have_extra = !ucall.args.is_empty()
        && (is_dynamic_closure
            || (ucall.megamorphic_method.is_some()
                && (ucall.arms.len() != 1 || matches!(ucall.receiver, UserCallReceiver::This)))
            || ucall
                .arms
                .iter()
                .any(|arm| ucall.args.len() > arm.callee_num_params as usize));
    let pack_arm_slots = |arm: UserCallArm| -> u64 {
        if may_have_extra {
            ((arm.callee_num_params as u64) << 32) | (arm.callee_num_slots as u64)
        } else {
            arm.callee_num_slots as u64
        }
    };
    // The framed helper derives the called scope from the declaration.
    // If an inherited entry is paused, bail out before evaluating arguments.
    let allow_framed_direct = !mode.is_frameless()
        && matches!(
            ucall.receiver,
            UserCallReceiver::None
                | UserCallReceiver::Forwarded { .. }
                | UserCallReceiver::This
                | UserCallReceiver::Cv(_)
                | UserCallReceiver::Tmp(_)
                | UserCallReceiver::NewObject { .. }
        )
        && (!ucall.arms.is_empty() || ucall.megamorphic_method.is_some());
    let lbl_framed_direct = if allow_framed_direct {
        Some(a.label())
    } else {
        None
    };
    let lbl_post_call = a.label();
    let lbl_arm_ready = a.label();

    // With a single fixed target both ABIs evaluate the same replayable
    // arguments. Check the receiver first, then prepare the sends once
    // before loading the live entry. Nested calls have their own commit
    // point and a secondary resolver can change the argument layout.
    let shared_sends = allow_framed_direct
        && ucall.nested_user_call.is_none()
        && ucall.megamorphic_method.is_none()
        && ucall.arms.len() == 1
        && ucall.arms[0].short_call.is_some();

    // On AArch64 a plain send sequence makes no calls between target
    // selection and BLR. Keep the publication load in X16 and the slot
    // count in SCR2 through the argument guards. Still save the count for
    // post-call stack holes and parent materialization. A resolver runs
    // before this live range, and rejoins with the same register contract.
    let register_call = cfg!(target_arch = "aarch64")
        && !may_have_extra
        && !is_dynamic_closure
        && !matches!(ucall.receiver, UserCallReceiver::NewObject { .. })
        && ucall.nested_user_call.is_none()
        && (ucall.inter_ops.is_empty() || shared_sends)
        && ucall.builtin_leaf.is_none()
        && ucall.array_predicate.is_none()
        && ucall.args.iter().all(|arg| match arg {
            VirtualArg::Op(Operand::Const(i)) => is_inline_literal_copyable(&literals[*i as usize]),
            VirtualArg::Op(Operand::Cv(_) | Operand::Tmp(_)) | VirtualArg::ThisProp(_) => true,
            _ => false,
        });
    let entry = if register_call { CALL_TMP } else { MJ_SCR1 };

    // A paused entry can still enter its framed specialization. For a
    // polymorphic site carry the selected plan across argument evaluation.
    // A resolver miss instead fills both words with the general target.
    let emit_arm_entry = |a: &mut Assembler, arm: UserCallArm| {
        a.mov_imm64(MJ_SCR1, arm.entry_slot_ptr as u64);
        a.ldr(entry, MJ_SCR1, 0);
        if let Some(framed) = lbl_framed_direct {
            if let Some(site) = arm.short_call {
                if ucall.arms.len() == 1 && ucall.megamorphic_method.is_none() {
                    a.cbz(entry, framed);
                } else {
                    let native = a.label();
                    a.cbnz(entry, native);
                    if ucall.megamorphic_method.is_some() {
                        a.str(entry, SP, OFF_FE_ITERS);
                    }
                    if ucall.arms.len() > 1 {
                        a.mov_imm64(MJ_SCR0, site as u64);
                        a.str(MJ_SCR0, SP, OFF_FE_ITERS + 8);
                    }
                    a.b(framed);
                    a.bind(native);
                }
            } else {
                debug_assert_ne!(arm.func_ptr, 0);
                let native = a.label();
                a.cbnz(entry, native);
                a.mov_imm64(MJ_SCR0, arm.func_ptr as u64);
                a.str(MJ_SCR0, SP, OFF_FE_ITERS);
                a.mov_imm64(MJ_SCR0, arm.oa_ptr as u64);
                a.str(MJ_SCR0, SP, OFF_FE_ITERS + 8);
                a.b(framed);
                a.bind(native);
            }
        } else {
            a.cbz(entry, slow_init);
        }
        if !register_call {
            a.str(entry, SP, OFF_CALLEE_ENTRY);
        }
        a.mov_imm64(MJ_SCR2, pack_arm_slots(arm));
    };

    // Plain sends cannot call out between a compiled arm and BLR. Keep
    // the receiver in its final ABI register. Only the lookup and general
    // framed packet need a spill. A short bridge uses the caller's owner.
    let live_receiver = register_call
        && ucall.inter_ops.is_empty()
        && matches!(
            ucall.receiver,
            UserCallReceiver::This | UserCallReceiver::Cv(_) | UserCallReceiver::Tmp(_)
        )
        && (mode.is_frameless()
            || ucall
                .arms
                .first()
                .is_some_and(|arm| arm.short_call.is_some()));
    let select_arm = |a: &mut Assembler, arm: UserCallArm| {
        if !shared_sends {
            emit_arm_entry(a, arm);
        }
    };
    let mut late_lookup = None;
    let emit_method_miss =
        |a: &mut Assembler, pinned_tables: &mut PinnedTables, lbl_mega_or_slow| {
            let Some(miss) = &ucall.megamorphic_method else {
                return;
            };
            a.bind(lbl_mega_or_slow);
            if live_receiver {
                a.str(ARG2, SP, OFF_CALLEE_THIS);
            }
            let framed: Option<Box<super::abi::FramedLinks>> =
                lbl_framed_direct.map(|_| Box::default());
            let site = pinned_tables.pin(super::abi::MethodSite {
                name: miss.name.clone(),
                scope: miss.scope,
                cold_cache: miss.cold_cache,
                nargs: ucall.args.len(),
                framed,
                entries: Default::default(),
            });
            // Failed compiled arms leave the receiver class in SCR0.
            if ucall.arms.is_empty() {
                a.ldr(MJ_SCR0, SP, OFF_CALLEE_THIS);
                a.ldr(MJ_SCR0, MJ_SCR0, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            }
            a.mov_imm64(ARG0, site as u64);
            #[cfg(target_arch = "aarch64")]
            {
                // Both modes use the caller's existing scratch packet. A null
                // entry distinguishes a framed fallback or an unresolved miss.
                let stubs = method_stubs(vm, mode.is_frameless()).expect("published method stubs");
                a.call_abs(CALL_TMP, stubs.method_lookup);
                if let Some(framed) = lbl_framed_direct {
                    let native = a.label();
                    a.cbnz(MJ_SCR1, native);
                    a.cbnz(MJ_SCR2, framed);
                    a.b(slow_init);
                    a.bind(native);
                } else {
                    a.cbz(MJ_SCR1, slow_init);
                }
            }
            #[cfg(target_arch = "x86_64")]
            {
                let ready = a.label();
                emit_method_lookup(a, ready, slow_init, lbl_framed_direct);
                a.bind(ready);
            }
            if live_receiver {
                a.ldr(ARG2, SP, OFF_CALLEE_THIS);
            }
            if register_call {
                a.mov(entry, MJ_SCR1);
            } else {
                a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
            }
            if !may_have_extra {
                // Keep the single cached arm's compact argument layout. A
                // different target with fewer parameters needs the VM's
                // extra-argument storage before any sends are consumed.
                if !ucall.args.is_empty() {
                    a.lsr_imm(MJ_SCR1, MJ_SCR2, 32);
                    a.cmp_imm(MJ_SCR1, ucall.args.len() as u16);
                    a.b_cond(Cond::Lo, slow_init);
                }
                a.and_mask(MJ_SCR2, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR1);
            }
        };

    // A miss before the child runs can replay INIT. Once it returns,
    // resume a frameless caller at SEND or use the framed committed packet.
    let mut committed_miss = None;
    if let Some(ref inner) = ucall.nested_user_call {
        if mode.is_frameless() {
            debug_assert!(!may_have_extra && ucall.inter_ops.is_empty());
            a.mov_imm64(MJ_SCR1, ucall.arms[0].entry_slot_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR1, 0);
            a.cbz(MJ_SCR1, slow_init);
        }
        if matches!(
            ucall.receiver,
            UserCallReceiver::This | UserCallReceiver::Cv(_)
        ) {
            if let UserCallReceiver::Cv(slot) = ucall.receiver {
                debug_assert!(mode.is_frameless());
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                a.b_cond(Cond::Ne, slow_init);
                a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
                a.ldr(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta + abi.zobj_ce_off);
            } else {
                a.cbz(MJ_THIS, slow_init);
                a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
            }
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            let lbl_this_ok = a.label();
            for arm in &ucall.arms {
                a.cmp_class(MJ_SCR0, arm.ce_id.unwrap(), MJ_SCR3);
                a.b_cond(Cond::Eq, lbl_this_ok);
            }
            a.b(slow_init);
            a.bind(lbl_this_ok);
        }
        emit_virtual_inter_ops(
            a,
            abi,
            vm,
            literals,
            &ucall.inter_ops,
            lbl_abort,
            pinned_consts,
            pinned_tables,
            lbl_stub_clone,
            lbl_stub_drop,
        );
        // Once NEW succeeds, even a receiver guard miss must preserve the
        // allocated object and the pending call instead of replaying NEW.
        let mut inner_miss = lbl_abort;
        if let UserCallReceiver::NewObject { ce_ptr, dst_tmp } = ucall.receiver {
            a.mov_imm64(ARG0, ce_ptr as u64);
            a.slot_addr(ARG1, MJ_SLOTS, dst_tmp);
            a.call_abs(CALL_TMP, jit_new_plain_obj as *const () as usize);
            a.cbz(RET0, lbl_abort);
            if mode.is_frameless() {
                inner_miss = make_slow(a, slow_sites, ucall.init_ip + 1, ucall.do_ip + 1);
            }
        }
        emit_virtual_user_call(
            a,
            abi,
            vm,
            ops,
            literals,
            inner,
            labels,
            mode,
            slow_sites,
            pinned_consts,
            pinned_tables,
            lbl_stub_clone,
            lbl_stub_drop,
            lbl_exit_interp,
            lbl_exit_frame_done,
            lbl_resume_parent,
            Some(inner_miss),
        );
        if mode.is_frameless() {
            let resume = make_slow(a, slow_sites, inner.do_ip + 1, ucall.do_ip + 1);
            committed_miss = Some(resume);
            emit_nested_entry(a, abi, ucall, resume, lbl_arm_ready);
        } else if ucall.arms.len() == 1
            && !may_have_extra
            && ucall.inter_ops.is_empty()
            && matches!(
                ucall.receiver,
                UserCallReceiver::This
                    | UserCallReceiver::None
                    | UserCallReceiver::NewObject { .. }
            )
        {
            let miss = a.label();
            committed_miss = Some(miss);
            a.mov_imm64(MJ_SCR1, ucall.arms[0].entry_slot_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR1, 0);
            a.cbz(MJ_SCR1, miss);
            emit_nested_entry(a, abi, ucall, miss, lbl_arm_ready);
            a.bind(miss);
        }
    }
    if let Some(lbl_fd) = lbl_framed_direct
        && ucall.nested_user_call.is_some()
    {
        match ucall.receiver {
            UserCallReceiver::None => {
                let arm = ucall.arms[0];
                a.mov_imm64(MJ_SCR0, 0);
                a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
                a.mov_imm64(MJ_SCR0, arm.func_ptr as u64);
                a.str(MJ_SCR0, SP, OFF_FE_ITERS);
                a.mov_imm64(MJ_SCR0, arm.oa_ptr as u64);
                a.str(MJ_SCR0, SP, OFF_FE_ITERS + 8);
                a.b(lbl_fd);
            }
            UserCallReceiver::NewObject { dst_tmp, .. } => {
                let arm = ucall.arms[0];
                a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
                a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
                a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
                a.mov_imm64(MJ_SCR0, arm.func_ptr as u64);
                a.str(MJ_SCR0, SP, OFF_FE_ITERS);
                a.mov_imm64(MJ_SCR0, arm.oa_ptr as u64);
                a.str(MJ_SCR0, SP, OFF_FE_ITERS + 8);
                a.b(lbl_fd);
            }
            UserCallReceiver::This => {
                a.str(MJ_THIS, SP, OFF_CALLEE_THIS);
                a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                for (idx, arm) in ucall.arms.iter().enumerate() {
                    let lbl_next = if idx + 1 < ucall.arms.len() {
                        Some(a.label())
                    } else {
                        None
                    };
                    if let Some(next) = lbl_next {
                        a.cmp_class(MJ_SCR0, arm.ce_id.unwrap(), MJ_SCR3);
                        a.b_cond(Cond::Ne, next);
                    }
                    a.mov_imm64(MJ_SCR1, arm.func_ptr as u64);
                    a.str(MJ_SCR1, SP, OFF_FE_ITERS);
                    a.mov_imm64(MJ_SCR1, arm.oa_ptr as u64);
                    a.str(MJ_SCR1, SP, OFF_FE_ITERS + 8);
                    a.b(lbl_fd);
                    if let Some(next) = lbl_next {
                        a.bind(next);
                    }
                }
            }
            _ => unreachable!("nested_user_call only supports None/This/NewObject"),
        }
    }

    match ucall.receiver {
        // Nested calls already branched to the native sends or committed fallback.
        _ if ucall.nested_user_call.is_some() => {}
        UserCallReceiver::None
        | UserCallReceiver::InheritedStatic(_)
        | UserCallReceiver::Forwarded { .. } => {
            let arm = ucall.arms[0];
            if let UserCallReceiver::Forwarded { scope, constructor } = ucall.receiver {
                a.cbz(MJ_THIS, slow_init);
                // The called class still comes from the live receiver.
                // Reuse the same ancestry cache as parameter type checks.
                let compatible = a.label();
                a.ldr(MJ_SCR2, MJ_THIS, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                a.cmp_class(MJ_SCR2, scope, MJ_SCR3);
                a.b_cond(Cond::Eq, compatible);
                a.sub_imm(MJ_SCR1, MJ_THIS, abi.zobj_rc_delta as u16);
                emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, scope, pinned_tables);
                a.cbz(RET0, slow_init);
                a.bind(compatible);
                // Root membership can change across calls and collections.
                a.ldr_w(MJ_SCR1, MJ_THIS, abi.zobj_gc_idx_off);
                if constructor {
                    let rooted = a.label();
                    a.cbnz_w(MJ_SCR1, rooted);
                    a.mov(ARG0, MJ_THIS);
                    a.call_abs(
                        CALL_TMP,
                        super::abi::jit_root_forwarded_ctor as *const () as usize,
                    );
                    a.cbz(RET0, slow_init);
                    a.bind(rooted);
                } else {
                    a.cbz_w(MJ_SCR1, slow_init);
                }
                a.str(MJ_THIS, SP, OFF_CALLEE_THIS);
            } else {
                a.mov_imm64(MJ_SCR0, 0);
                a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
            }
            select_arm(a, arm);
        }
        UserCallReceiver::This | UserCallReceiver::Cv(_) | UserCallReceiver::Tmp(_) => {
            let receiver =
                if let UserCallReceiver::Cv(slot) | UserCallReceiver::Tmp(slot) = ucall.receiver {
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, slow_init);
                    let obj = if live_receiver { ARG2 } else { MJ_SCR0 };
                    a.ldr_slot_payload(obj, MJ_SLOTS, slot, MJ_SCR3);
                    a.add_imm(obj, obj, abi.zobj_rc_delta as u16);
                    obj
                } else {
                    a.cbz(MJ_THIS, slow_init);
                    if live_receiver {
                        a.mov(ARG2, MJ_THIS);
                    }
                    MJ_THIS
                };
            if !live_receiver {
                a.str(receiver, SP, OFF_CALLEE_THIS);
            }
            let miss = ucall.megamorphic_method.as_ref().map(|_| a.label());
            if ucall.arms.is_empty() {
                emit_method_miss(a, pinned_tables, miss.unwrap_or(slow_init));
            } else {
                a.ldr(MJ_SCR0, receiver, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                for (idx, arm) in ucall.arms.iter().enumerate() {
                    let next = (idx + 1 < ucall.arms.len()).then(|| a.label());
                    a.cmp_class(MJ_SCR0, arm.ce_id.unwrap(), MJ_SCR3);
                    a.b_cond(Cond::Ne, next.or(miss).unwrap_or(slow_init));
                    select_arm(a, *arm);
                    if let Some(next) = next {
                        a.b(lbl_arm_ready);
                        a.bind(next);
                    }
                }
                // Let the last (usually only) arm fall into the sends.
                late_lookup = miss;
            }
        }
        UserCallReceiver::DynamicClosureCv(cl_slot)
        | UserCallReceiver::DynamicClosureTmp(cl_slot) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cl_slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, slow_init);
            // Compute `obj_ptr = payload + zobj_rc_delta` in `MJ_SCR0`.
            a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, cl_slot, MJ_SCR3);
            a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
            // Inline 4-entry ClosurePic validated by `closure_drop_epoch`.
            let pic_ptr = pinned_tables.pin(ClosurePic::default()) as usize;
            let epoch_ptr = crate::object::closure_drop_epoch_ptr() as usize;
            let active_closure_ptr = std::ptr::from_ref(&vm.active_closure_obj) as usize;
            let lbl_pic_miss = a.label();
            let lbl_pic_hit = a.label();
            a.mov_imm64(MJ_SCR4, pic_ptr as u64);
            a.mov_imm64(MJ_SCR1, epoch_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR1, 0);
            a.ldr(MJ_SCR2, MJ_SCR4, 0);
            a.cmp(MJ_SCR1, MJ_SCR2);
            a.b_cond(Cond::Ne, lbl_pic_miss);
            for k in 0..4u32 {
                let base = 16 + k * 32;
                let lbl_next = if k < 3 { a.label() } else { lbl_pic_miss };
                a.ldr(MJ_SCR1, MJ_SCR4, base);
                a.cmp(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_next);
                a.ldr(MJ_SCR1, MJ_SCR4, base + 8);
                a.ldr(MJ_SCR1, MJ_SCR1, 0);
                a.cbz(MJ_SCR1, lbl_pic_miss);
                a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
                a.ldr(MJ_SCR2, MJ_SCR4, base + 16);
                if !may_have_extra {
                    a.and_mask(MJ_SCR2, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR1);
                }
                a.ldr(MJ_SCR1, MJ_SCR4, base + 24);
                a.str(MJ_SCR1, SP, OFF_CALLEE_THIS);
                a.mov_imm64(MJ_SCR3, active_closure_ptr as u64);
                a.ldr(MJ_SCR1, MJ_SCR3, 0);
                a.str(MJ_SCR1, SP, OFF_PREV_CLOSURE);
                a.str(MJ_SCR0, MJ_SCR3, 0);
                let hdr = stack_header(a, MJ_SCR1);
                a.str(MJ_SCR0, hdr, VM_STACK_ACTIVE_CLOSURE_OFFSET);
                if matches!(ucall.receiver, UserCallReceiver::DynamicClosureCv(_)) {
                    let lbl_rooted = a.label();
                    a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_gc_idx_off);
                    a.cbnz_w(MJ_SCR1, lbl_rooted);
                    a.str(MJ_SCR2, SP, OFF_ARGV);
                    a.mov(ARG0, MJ_SCR0);
                    a.call_abs(CALL_TMP, jit_note_obj_possible_root as *const () as usize);
                    a.ldr(MJ_SCR2, SP, OFF_ARGV);
                    a.bind(lbl_rooted);
                }
                a.b(lbl_pic_hit);
                if k < 3 {
                    a.bind(lbl_next);
                }
            }
            a.bind(lbl_pic_miss);
            a.mov(ARG1, MJ_SCR0);
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG2, ucall.args.len() as u64);
            a.add_imm(ARG3, SP, OFF_CALL_TARGET as u16);
            a.mov_imm64(ARG4, pic_ptr as u64);
            a.call_abs(CALL_TMP, jit_prepare_closure_call_pic as *const () as usize);
            a.cbz(RET0, slow_init);
            a.ldr(MJ_SCR1, SP, OFF_CALL_TARGET); // entry
            a.str(MJ_SCR1, SP, OFF_CALLEE_ENTRY);
            a.ldr(MJ_SCR2, SP, OFF_CALL_TARGET + 8); // slots_and_params
            if !may_have_extra {
                a.and_mask(MJ_SCR2, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR1);
            }
            a.ldr(MJ_SCR0, SP, OFF_CALL_TARGET + 16); // this_obj
            a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
            a.ldr(MJ_SCR0, SP, OFF_CALL_TARGET + 24); // prev_closure_obj
            a.str(MJ_SCR0, SP, OFF_PREV_CLOSURE);
            a.bind(lbl_pic_hit);
        }
        UserCallReceiver::InitProps { plan, dst_tmp } => {
            emit_virtual_inter_ops(
                a,
                abi,
                vm,
                literals,
                &ucall.inter_ops,
                lbl_abort,
                pinned_consts,
                pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
            );
            for (i, &arg) in ucall.args.iter().enumerate() {
                emit_varg_ptr(a, arg, MJ_SCR0);
                a.str(MJ_SCR0, SP, OFF_ARG_PTRS + 8 * i as u32);
            }
            let plan_ptr = pinned_tables.pin(plan) as usize;
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, plan_ptr as u64);
            a.add_imm(ARG2, SP, OFF_ARG_PTRS as u16);
            a.slot_addr(ARG3, MJ_SLOTS, dst_tmp);
            a.call_abs(CALL_TMP, jit_new_initialized_obj as *const () as usize);
            if !ucall.produced_tmps.is_empty() {
                let cleanup = a.label();
                a.b(cleanup);
                a.bind(lbl_abort);
                a.mov_imm64(RET0, 0);
                a.bind(cleanup);
                for &t in &ucall.produced_tmps {
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
            }
            a.cbz(RET0, slow_init);
            // Once published, a pending collection must not replay NEW.
            let exit = make_dtor_exit(a, slow_sites, ucall.do_ip + 1);
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, exit);
            return;
        }
        UserCallReceiver::NewObject { .. } => {
            let arm = ucall.arms[0];
            select_arm(a, arm);
        }
    }
    a.bind(lbl_arm_ready);
    let lbl_abort_post_closure = if is_dynamic_closure {
        a.label()
    } else {
        committed_miss.unwrap_or(lbl_abort)
    };

    let prepare_sends =
        |a: &mut Assembler, pinned_consts: &mut Vec<Zval>, pinned_tables: &mut PinnedTables| {
            emit_virtual_inter_ops(
                a,
                abi,
                vm,
                literals,
                &ucall.inter_ops,
                lbl_abort_post_closure,
                pinned_consts,
                pinned_tables,
                lbl_stub_clone,
                lbl_stub_drop,
            );
            for &arg in &ucall.args {
                emit_guard_user_arg(a, abi, literals, arg, lbl_abort_post_closure);
            }
        };
    if shared_sends {
        prepare_sends(a, pinned_consts, pinned_tables);
        emit_arm_entry(a, ucall.arms[0]);
    }

    // Save `alloc_slots` into `OFF_ARGV` (and `callee_num_slots` / `callee_num_params` when surplus args are possible).
    if may_have_extra {
        a.and_mask(MJ_SCR0, MJ_SCR2, 0xFFFF_FFFF, MJ_SCR3); // callee_num_slots
        a.lsr_imm(MJ_SCR1, MJ_SCR2, 32); // callee_num_params
        a.str(MJ_SCR0, SP, OFF_ARGV + 16);
        a.str(MJ_SCR1, SP, OFF_ARGV + 24);
        a.mov_imm64(MJ_SCR3, ucall.args.len() as u64);
        a.cmp(MJ_SCR3, MJ_SCR1);
        let lbl_no_extra = a.label();
        a.b_cond(Cond::Ls, lbl_no_extra);
        a.sub(MJ_SCR3, MJ_SCR3, MJ_SCR1); // extra = nargs - num_params
        a.add(MJ_SCR0, MJ_SCR0, MJ_SCR3); // alloc_slots = callee_num_slots + extra
        a.bind(lbl_no_extra);
        a.str(MJ_SCR0, SP, OFF_ARGV);
    } else {
        a.str(MJ_SCR2, SP, OFF_ARGV);
    }

    if !shared_sends {
        prepare_sends(a, pinned_consts, pinned_tables);
    }

    // A resolved function or static method can expose its entire return
    // expression. Keep the normal call below for coercions and guard misses.
    let leaf_done = if let Some(leaf) = &ucall.builtin_leaf
        && let Operand::Tmp(dst) = do_op.result
    {
        let done = a.label();
        let miss = a.label();
        a.cmp_imm(MJ_TIMEOUT, 1);
        a.b_cond(Cond::Ls, miss);
        debug_assert_eq!(ucall.arms.len(), 1);
        // BuiltinLeaf requires frameless eligibility (at most 128 slots).
        // Check the tail here and the live VM inside the operation's bridge.
        emit_leaf_capacity(a, ucall.arms[0].callee_num_slots, miss);
        match leaf {
            BuiltinLeaf::Table(builtin, table) => {
                emit_byte_table::<true>(a, *builtin, *table, ucall.args[0], miss);
            }
            BuiltinLeaf::Test(plan) => {
                a.mov(ARG0, MJ_VM);
                a.mov_imm64(ARG1, *plan as u64);
                emit_varg_ptr(a, ucall.args[0], ARG2);
                a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, jit_builtin_test as *const () as usize);
                a.cbz(RET0, miss);
            }
        }
        a.load_scratch(RET0, RET1);
        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
        a.sub_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
        a.b(done);
        a.bind(miss);
        Some(done)
    } else {
        None
    };

    // No nested argument evaluation remains once the reservation starts.
    let hdr = stack_header(a, MJ_SCR0);
    let old_sp = MJ_SAVED_SP.unwrap_or(MJ_SCR1);
    a.ldp_slot(old_sp, MJ_SCR4, hdr, 0, MJ_SCR3); // sp, cap
    if !register_call {
        a.ldr(MJ_SCR2, SP, OFF_ARGV);
    }
    a.add(MJ_SCR3, old_sp, MJ_SCR2); // new_sp = old_sp + callee_num_slots
    a.cmp(MJ_SCR3, MJ_SCR4);
    a.b_cond(Cond::Hi, lbl_abort_post_closure);
    // Check the entry, depth and contiguous stack capacity even on a
    // borrowed return. No callee slots have been committed at this point.
    let predicate_done = if let Some(predicate) = ucall.array_predicate
        && let Operand::Tmp(dst) = do_op.result
    {
        let done = a.label();
        let read = match predicate {
            array_predicate::ArrayPredicate::Contains { array, key } => {
                guarded_read::GuardedRead::analyze(
                    ops,
                    literals,
                    labels,
                    ucall.do_ip,
                    Operand::Cv(array),
                    Operand::Cv(key),
                )
            }
            _ => None,
        };
        predicate.emit(a, abi, dst, slow_init, done, read);
        Some(done)
    } else {
        None
    };
    if let UserCallReceiver::NewObject { ce_ptr, dst_tmp } = ucall.receiver
        && ucall.nested_user_call.is_none()
    {
        // Allocate the new object BEFORE committing `hdr.sp` so OOM aborts cleanly!
        a.mov_imm64(ARG0, ce_ptr as u64);
        a.slot_addr(ARG1, MJ_SLOTS, dst_tmp);
        a.call_abs(CALL_TMP, jit_new_plain_obj as *const () as usize);
        a.cbz(RET0, lbl_abort_post_closure);
        a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
        a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
        a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
        // Re-read the current stack position after allocating the receiver.
        let hdr = stack_header(a, MJ_SCR0);
        a.ldr(old_sp, hdr, 0);
        a.ldr(MJ_SCR2, SP, OFF_ARGV);
        a.add(MJ_SCR3, old_sp, MJ_SCR2);
    }
    a.str(MJ_SCR3, hdr, 0);
    if MJ_SAVED_SP.is_none() {
        a.str(old_sp, SP, OFF_SAVED_SP);
    }
    // `callee_slots = hdr + 64 + old_sp * 16`
    a.add_imm(MJ_SCR0, hdr, VM_STACK_SLOTS_OFFSET as u16);
    a.add_lsl(MJ_SCR0, MJ_SCR0, old_sp, 4);
    a.str(MJ_SCR0, SP, OFF_CALLEE_SLOTS);

    // Surplus arguments end at the allocation boundary. Compute their
    // base once, biased by the total argument count so both layouts use
    // the same constant index. The cleanup loop reuses this scratch word.
    const EXTRA_BASE: u32 = OFF_ARGV + 32;
    if may_have_extra {
        // A predicate miss preserves the stack pointers but clobbers SCR2.
        if predicate_done.is_some() {
            a.ldr(MJ_SCR2, SP, OFF_ARGV);
        }
        a.add_lsl(MJ_SCR3, MJ_SCR0, MJ_SCR2, 4);
        a.sub_imm(MJ_SCR3, MJ_SCR3, (ucall.args.len() * 16) as u16);
        a.str(MJ_SCR3, SP, EXTRA_BASE);
    }
    // On AArch64 SCR0 holds the reservation across inline sends. On
    // x86-64 it aliases RET0. A general literal clone can call the VM.
    let mut slots_live = cfg!(target_arch = "aarch64") && !may_have_extra;
    for (idx, &arg) in ucall.args.iter().enumerate() {
        match arg {
            VirtualArg::Op(Operand::Cv(slot)) => {
                a.ldp_slot(RET0, RET1, MJ_SLOTS, slot, MJ_SCR3);
                emit_retain_plain(a, abi, plain_tag_mask(abi));
            }
            VirtualArg::ThisProp(slot) => {
                a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, slot as u32, MJ_SCR3);
                emit_retain_plain(a, abi, plain_tag_mask(abi));
            }
            VirtualArg::Op(op) => {
                if let Operand::Const(i) = op
                    && !is_inline_literal_copyable(&literals[i as usize])
                {
                    slots_live = false;
                }
                emit_read_owned_value(a, abi, literals, op, RET0, RET1, lbl_stub_clone)
            }
            VirtualArg::Arithmetic { .. }
            | VirtualArg::Defaulted { .. }
            | VirtualArg::ThisDim { .. } => unreachable!(),
        }
        if slots_live {
            a.stp_slot(RET0, RET1, MJ_SCR0, idx as u32, MJ_SCR4);
            continue;
        }
        a.ldr(MJ_SCR3, SP, OFF_CALLEE_SLOTS);
        if may_have_extra {
            // The clone stub may clobber every scratch register.
            let param = a.label();
            a.ldr(MJ_SCR4, SP, OFF_ARGV + 24);
            a.cmp_imm(MJ_SCR4, idx as u16);
            a.b_cond(Cond::Hi, param);
            a.ldr(MJ_SCR3, SP, EXTRA_BASE);
            a.bind(param);
        }
        a.stp_slot(RET0, RET1, MJ_SCR3, idx as u32, MJ_SCR4);
    }

    if live_receiver {
        // SCR0 still holds the reservation after inline sends. Save it
        // before the return-slot initializer reuses the scratch registers.
        a.mov(ARG1, MJ_SCR0);
    }

    // Decrement timeout poll budget once per call (guarantees bounded execution even in recursion!)
    a.subs_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
    let lbl_timeout_ok = a.label();
    a.b_cond(Cond::Ne, lbl_timeout_ok);
    a.mov_imm64(MJ_TIMEOUT, 1);
    a.bind(lbl_timeout_ok);

    // Materialization consumes this slot when it builds the child frame.
    // Otherwise the native caller releases the receiver on return.
    let receiver_tmp = match ucall.receiver {
        UserCallReceiver::Tmp(slot) | UserCallReceiver::DynamicClosureTmp(slot) => Some(slot),
        _ => None,
    };
    if mode.is_frameless() {
        // Publish the parent only after all replay guards and sends.
        let hdr = stack_header(a, MJ_SCR0);
        a.ldr(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
        a.str(MJ_SCR1, SP, OFF_FL_LINK);
        a.mov_imm64(MJ_SCR1, ucall.do_ip as u64);
        a.str(MJ_SCR1, SP, OFF_FL_LINK + 24);

        // Push link & increment frameless_depth
        a.add_imm(MJ_SCR1, SP, OFF_FL_LINK as u16);
        a.str(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
        a.ldr_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        a.add_imm(MJ_SCR1, MJ_SCR1, 1);
        a.str_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
    }

    // Pass the caller continuation so materialization can publish its call site.
    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
    a.mov(ARG0, MJ_VM);
    #[cfg(target_arch = "aarch64")]
    {
        const { assert!(OFF_CALLEE_SLOTS + 8 == OFF_CALLEE_THIS) };
        if !live_receiver {
            a.ldp(ARG1, ARG2, SP, OFF_CALLEE_SLOTS as i32);
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        a.ldr(ARG1, SP, OFF_CALLEE_SLOTS);
        a.ldr(ARG2, SP, OFF_CALLEE_THIS);
    }
    a.mov(ARG3, MJ_TIMEOUT);
    let mut info = super::abi::pack_frameless_call(
        ucall.do_ip + 1,
        ucall.args.len(),
        ucall.receiver == UserCallReceiver::This,
        receiver_tmp,
    );
    if let UserCallReceiver::InheritedStatic(called) = ucall.receiver {
        info |= super::abi::INHERITED_STATIC | ((called as usize) << 48);
    } else if matches!(ucall.receiver, UserCallReceiver::NewObject { .. }) {
        info |= super::abi::NEW_RECEIVER << 48;
    }
    a.mov_imm64(ARG4, info as u64);
    a.add_imm(ARG5, SP, OFF_SCRATCH_ZVAL as u16);
    if !register_call {
        a.ldr(CALL_TMP, SP, OFF_CALLEE_ENTRY);
    }
    a.blr(CALL_TMP);

    // The AArch64 unlink and stack pop use only scratch registers. Keep
    // X0 live if there is no intervening receiver or argument cleanup.
    let cleanup_tmps = ucall
        .produced_tmps
        .iter()
        .copied()
        .filter(|&t| !ucall.args.contains(&VirtualArg::Op(Operand::Tmp(t))));
    let live_status = cfg!(target_arch = "aarch64")
        && !may_have_extra
        && (mode.is_frameless() || receiver_tmp.is_none())
        && cleanup_tmps.clone().next().is_none();
    a.mov(MJ_TIMEOUT, RET1);
    if !live_status {
        a.str(RET0, SP, OFF_ARGV + 8);
    }

    // A materialized parent no longer owns the link. Ordinary calls
    // can go straight to recovery. Closures and surplus sends must first
    // restore the active closure and finish releasing extra arguments.
    let deferred_resume =
        (mode.is_frameless() && (is_dynamic_closure || may_have_extra)).then(|| a.label());
    if mode.is_frameless() {
        a.ldr(MJ_SCR1, SP, OFF_FL_LINK + 40);
        a.cbnz(MJ_SCR1, deferred_resume.unwrap_or(lbl_resume_parent));
        let hdr = stack_header(a, MJ_SCR0);
        a.ldr(MJ_SCR1, SP, OFF_FL_LINK); // prev
        a.str(MJ_SCR1, hdr, VM_STACK_FRAMELESS_TOP_OFFSET);
        a.ldr_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        a.sub_imm(MJ_SCR1, MJ_SCR1, 1);
        a.str_w(MJ_SCR1, hdr, VM_STACK_FRAMELESS_DEPTH_OFFSET);
        if let Some(label) = deferred_resume {
            a.bind(label);
        }
    }

    // Restore `vm.active_closure_obj` and `hdr.active_closure` inline!
    if is_dynamic_closure {
        let active_closure_ptr = std::ptr::from_ref(&vm.active_closure_obj) as usize;
        a.ldr(MJ_SCR0, SP, OFF_PREV_CLOSURE);
        a.mov_imm64(MJ_SCR1, active_closure_ptr as u64);
        a.str(MJ_SCR0, MJ_SCR1, 0);
        let hdr = stack_header(a, MJ_SCR1);
        a.str(MJ_SCR0, hdr, VM_STACK_ACTIVE_CLOSURE_OFFSET);
    }

    // Drop any surplus arguments stored in `[callee_num_slots .. alloc_slots)` before popping VmStack.
    // If the callee materialized, those slots are already `Undef` (scalar_tag_mask skips drop).
    if may_have_extra {
        a.ldr(MJ_SCR0, SP, OFF_ARGV + 16); // cur = callee_num_slots
        a.ldr(MJ_SCR1, SP, OFF_ARGV); // end = alloc_slots
        a.cmp(MJ_SCR0, MJ_SCR1);
        let lbl_extra_done = a.label();
        a.b_cond(Cond::Hs, lbl_extra_done);
        a.str(MJ_SCR0, SP, OFF_ARGV + 32);
        let lbl_extra_loop = a.label();
        a.bind(lbl_extra_loop);
        a.ldr(MJ_SCR0, SP, OFF_ARGV + 32);
        a.ldr(MJ_SCR3, SP, OFF_CALLEE_SLOTS);
        a.add_lsl(MJ_SCR3, MJ_SCR3, MJ_SCR0, 4);
        a.ldr(ARG0, MJ_SCR3, 0);
        a.ldr(ARG1, MJ_SCR3, 8);
        // Restore slot to Undef before running any destructor.
        a.mov_imm64(MJ_SCR1, abi.tag_undef as u64);
        a.mov_imm64(MJ_SCR2, 0);
        a.stp(MJ_SCR1, MJ_SCR2, MJ_SCR3, 0);
        a.uxtb(MJ_SCR1, ARG0);
        let lbl_extra_next = a.label();
        a.branch_tag(
            MJ_SCR1,
            abi.scalar_tag_mask,
            MJ_SCR2,
            InMask(lbl_extra_next),
        );
        a.bl(lbl_stub_drop);
        a.cbz(RET0, lbl_extra_next);
        if !mode.is_frameless() {
            a.mov_imm64(MJ_SCR1, METHOD_EXIT_FRAME_DONE as u64);
            a.str(MJ_SCR1, SP, OFF_ARGV + 8);
        }
        a.bind(lbl_extra_next);
        a.ldr(MJ_SCR0, SP, OFF_ARGV + 32);
        a.add_imm(MJ_SCR0, MJ_SCR0, 1);
        a.str(MJ_SCR0, SP, OFF_ARGV + 32);
        a.ldr(MJ_SCR1, SP, OFF_ARGV);
        a.cmp(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Lo, lbl_extra_loop);
        a.bind(lbl_extra_done);
    }

    if deferred_resume.is_some() {
        if cfg!(target_arch = "aarch64") && !live_status {
            a.ldr(RET0, SP, OFF_ARGV + 8);
        }
        a.ldr(MJ_SCR1, SP, OFF_FL_LINK + 40);
        a.cbnz(MJ_SCR1, lbl_resume_parent);
    }
    // The child is still the top reservation unless there are holes.
    let hdr = stack_header(a, MJ_SCR0);
    a.ldrb(MJ_SCR1, hdr, VM_STACK_HAS_HOLES_OFFSET);
    let lbl_pop_slow = a.label();
    a.cbnz_w(MJ_SCR1, lbl_pop_slow);
    let saved = MJ_SAVED_SP.unwrap_or_else(|| {
        a.ldr(MJ_SCR2, SP, OFF_SAVED_SP);
        MJ_SCR2
    });
    a.str(saved, hdr, 0);
    a.bind(lbl_post_call);
    // A framed caller can reenter PHP while releasing the receiver. Clear
    // the slot first and propagate a throwing destructor like a failed call.
    if !mode.is_frameless()
        && let UserCallReceiver::Tmp(slot) | UserCallReceiver::DynamicClosureTmp(slot) =
            ucall.receiver
    {
        let done = a.label();
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, done);
        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot, MJ_SCR3);
        emit_store_undef(a, abi, MJ_SLOTS, slot);
        a.bl(lbl_stub_drop);
        a.cbz(RET0, done);
        a.mov_imm64(MJ_SCR0, METHOD_EXIT_FRAME_DONE as u64);
        a.str(MJ_SCR0, SP, OFF_ARGV + 8);
        a.bind(done);
    }
    for t in cleanup_tmps {
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }

    const { assert!(METHOD_EXIT_RETURN == usize::MAX) };
    if !live_status {
        a.ldr(RET0, SP, OFF_ARGV + 8);
    }
    a.adds_imm(RET0, RET0, 1);
    let lbl_call_ok = a.label();
    let unwind = a.label();
    a.b_cond(Cond::Ne, unwind);
    a.bind(lbl_call_ok);
    let deferred_receiver = receiver_tmp.filter(|_| mode.is_frameless());
    if result_unused {
        a.load_scratch(ARG0, ARG1);
        let lbl_done = a.label();
        a.uxtb(MJ_SCR0, ARG0);
        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
        a.bl(lbl_stub_drop);
        a.bind(lbl_done);
    } else if let Operand::Tmp(dst) = do_op.result
        && deferred_receiver != Some(dst)
    {
        a.load_scratch(MJ_SCR0, MJ_SCR1);
        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
    }

    if let Some(slot) = deferred_receiver {
        let exit = make_dtor_exit(a, slow_sites, ucall.do_ip + 1);
        if !result_unused && do_op.result == Operand::Tmp(slot) {
            a.load_scratch(RET0, RET1);
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, slot, lbl_stub_drop, exit);
        } else {
            a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot, MJ_SCR3);
            emit_store_undef(a, abi, MJ_SLOTS, slot);
            a.bl(lbl_stub_drop);
            a.cbnz(RET0, exit);
        }
    }

    // Keep the normal return contiguous. Only stack holes, unwinds,
    // and secondary targets need these out-of-line continuations.
    let lbl_after_abort = a.label();
    a.b(lbl_after_abort);
    a.bind(lbl_pop_slow);
    if live_status {
        a.str(RET0, SP, OFF_ARGV + 8);
    }
    a.ldr(ARG0, SP, OFF_CALLEE_SLOTS);
    a.ldr(ARG1, SP, OFF_ARGV);
    a.call_abs(CALL_TMP, jit_free_vm_stack_slots_slow as *const () as usize);
    if live_status {
        a.ldr(RET0, SP, OFF_ARGV + 8);
    }

    a.b(lbl_post_call);
    a.bind(unwind);
    // Drop any owned return value written before a destructor exception unwound!
    a.load_scratch(ARG0, ARG1);
    let lbl_unwind_drop_done = a.label();
    a.uxtb(MJ_SCR0, ARG0);
    a.branch_tag(
        MJ_SCR0,
        abi.scalar_tag_mask,
        MJ_SCR1,
        InMask(lbl_unwind_drop_done),
    );
    a.bl(lbl_stub_drop);
    a.bind(lbl_unwind_drop_done);
    // Exception/exit/bailout escaped from frameless callee!
    if mode.is_frameless() {
        a.b(lbl_exit_frame_done);
    } else {
        // Exit Framed JIT at `do_ip + 1` so `Vm::execute` handles `try/catch` at exact IP!
        a.mov_imm64(RET0, (ucall.do_ip + 1) as u64);
        a.b(lbl_exit_interp);
    }

    if let Some(label) = late_lookup {
        emit_method_miss(a, pinned_tables, label);
        a.b(lbl_arm_ready);
    }
    if is_dynamic_closure
        || (!nested_native && !ucall.produced_tmps.is_empty())
        || lbl_framed_direct.is_some()
    {
        if let Some(lbl_fd) = lbl_framed_direct {
            a.bind(lbl_fd);
            if ucall.nested_user_call.is_none() {
                if !shared_sends {
                    prepare_sends(a, pinned_consts, pinned_tables);
                }
                if let UserCallReceiver::NewObject { ce_ptr, dst_tmp } = ucall.receiver {
                    a.mov_imm64(ARG0, ce_ptr as u64);
                    a.slot_addr(ARG1, MJ_SLOTS, dst_tmp);
                    a.call_abs(CALL_TMP, jit_new_plain_obj as *const () as usize);
                    a.cbz(RET0, lbl_abort);
                    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, dst_tmp, MJ_SCR3);
                    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
                    a.str(MJ_SCR0, SP, OFF_CALLEE_THIS);
                }
            }
            // A direct bridge writes the result only on success. If the
            // bridge takes all temporary sends, no cleanup can observe
            // scratch or change status between return and publication.
            let direct_return = ucall.nested_user_call.is_none()
                && receiver_tmp.is_none()
                && ucall
                    .produced_tmps
                    .iter()
                    .all(|&t| ucall.args.contains(&VirtualArg::Op(Operand::Tmp(t))));
            if !direct_return {
                a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
            }
            // finish_direct_call only writes after the child has retired
            // successfully. A disjoint, scalar-guarded result can receive
            // that owner directly. Aliases and discarded values still use
            // scratch so that argument moves and cleanup stay ordered.
            let destination = match do_op.result {
                Operand::Tmp(dst)
                    if direct_return
                        && !result_unused
                        && !ucall.args.contains(&VirtualArg::Op(do_op.result))
                        && !matches!(ucall.receiver, UserCallReceiver::NewObject { .. }) =>
                {
                    Some(dst)
                }
                _ => None,
            };
            let move_mask = emit_framed_call(a, ucall, do_op.line, destination);
            if ucall.nested_user_call.is_none() {
                if let UserCallReceiver::NewObject { dst_tmp, .. } = ucall.receiver {
                    let lbl_fd_new_ok = a.label();
                    a.cbnz(RET0, lbl_fd_new_ok);
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, dst_tmp, lbl_stub_drop);
                    emit_store_undef(a, abi, MJ_SLOTS, dst_tmp);
                    a.b(lbl_abort);
                    a.bind(lbl_fd_new_ok);
                } else {
                    a.cbz(RET0, lbl_abort);
                }
            }
            // The committed fallback can unwind before it takes the arguments.
            // A successful call has already emptied every temporary send.
            if ucall.nested_user_call.is_some() && move_mask != 0 {
                let taken = a.label();
                a.mov_imm64(MJ_SCR1, METHOD_EXIT_RETURN as u64);
                a.cmp(RET0, MJ_SCR1);
                a.b_cond(Cond::Eq, taken);
                for &arg in &ucall.args {
                    if let VirtualArg::Op(Operand::Tmp(t)) = arg {
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(a, abi, MJ_SLOTS, t);
                    }
                }
                a.mov_imm64(RET0, METHOD_EXIT_FRAME_DONE as u64);
                a.bind(taken);
            }
            if direct_return {
                // A miss has already branched to replay. On unwind the
                // bridge owns any discarded result, so skip scratch cleanup.
                a.adds_imm(RET0, RET0, 1);
                a.b_cond(
                    Cond::Eq,
                    if destination.is_some() {
                        lbl_after_abort
                    } else {
                        lbl_call_ok
                    },
                );
                a.b(lbl_unwind_drop_done);
            } else {
                if !live_status {
                    a.str(RET0, SP, OFF_ARGV + 8);
                }
                a.b(lbl_post_call);
            }
        }
        if is_dynamic_closure {
            a.bind(lbl_abort_post_closure);
            let active_closure_ptr = std::ptr::from_ref(&vm.active_closure_obj) as usize;
            a.ldr(MJ_SCR0, SP, OFF_PREV_CLOSURE);
            a.mov_imm64(MJ_SCR1, active_closure_ptr as u64);
            a.str(MJ_SCR0, MJ_SCR1, 0);
            let hdr = stack_header(a, MJ_SCR1);
            a.str(MJ_SCR0, hdr, VM_STACK_ACTIVE_CLOSURE_OFFSET);
        }
        if !ucall.produced_tmps.is_empty()
            || (ucall.nested_user_call.is_some()
                && matches!(ucall.receiver, UserCallReceiver::NewObject { .. }))
        {
            a.bind(lbl_abort);
            if ucall.nested_user_call.is_some()
                && let UserCallReceiver::NewObject { dst_tmp, .. } = ucall.receiver
            {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, dst_tmp, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, dst_tmp);
            }
            for &t in &ucall.produced_tmps {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
        }
        a.b(slow_init);
    }
    a.bind(lbl_after_abort);
    if let Some(done) = leaf_done {
        a.bind(done);
    }
    if let Some(done) = predicate_done {
        a.bind(done);
    }
}

/// Resolve a static property's `RefCell<Zval>` cell pointer at compile time for
/// `self::$prop` or `ClassName::$prop` when `ce.statics_ready` is already true.
fn resolve_static_prop_cell(
    vm: &Vm<'_>,
    scope_id: Option<ClassId>,
    op: &Op,
    literals: &[Zval],
) -> Option<usize> {
    let Operand::Const(pi) = op.op2 else {
        return None;
    };
    let Zval::Str(pname) = literals.get(pi as usize)? else {
        return None;
    };
    let ce = if op.op1.is_unused() {
        let mode = op.ext & 0xFF;
        if mode == fetch_class::SELF {
            crate::class::class_by_id(scope_id?)
        } else {
            return None;
        }
    } else if let Operand::Const(ci) = op.op1
        && let Some(Zval::Str(cname)) = literals.get(ci as usize)
    {
        let b = cname.as_bytes();
        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
        vm.classes
            .get(trimmed.to_ascii_lowercase().as_slice())?
            .clone()
    } else {
        return None;
    };
    if !ce.statics_ready.get() {
        return None;
    }
    let info = ce.props.get(pname)?;
    if !info.is_static() || info.has_hooks() {
        return None;
    }
    let visible = if info.flags & acc::PUBLIC != 0 {
        true
    } else if info.flags & acc::PRIVATE != 0 {
        scope_id == Some(info.ce)
    } else {
        scope_id.is_some_and(|sid| sid == ce.id || sid == info.ce)
    };
    if !visible {
        return None;
    }
    let cell = ce.statics.get(info.slot as usize)?;
    Some(Rc::as_ptr(cell) as usize)
}

fn resolve_static_prop_write(
    vm: &Vm<'_>,
    scope_id: Option<ClassId>,
    abi: &ZvalAbi,
    op: &Op,
    literals: &[Zval],
) -> Option<(usize, u32, Option<ClassId>)> {
    let Operand::Const(pi) = op.op2 else {
        return None;
    };
    let Zval::Str(pname) = literals.get(pi as usize)? else {
        return None;
    };
    let ce = if op.op1.is_unused() {
        let mode = op.ext & 0xFF;
        if mode == fetch_class::SELF {
            crate::class::class_by_id(scope_id?)
        } else {
            return None;
        }
    } else if let Operand::Const(ci) = op.op1
        && let Some(Zval::Str(cname)) = literals.get(ci as usize)
    {
        let b = cname.as_bytes();
        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
        vm.classes
            .get(trimmed.to_ascii_lowercase().as_slice())?
            .clone()
    } else {
        return None;
    };
    if !ce.statics_ready.get() {
        return None;
    }
    let info = ce.props.get(pname)?;
    if !info.is_static() || info.has_hooks() || info.is_readonly() {
        return None;
    }
    let visible = if info.flags & acc::PUBLIC != 0 {
        true
    } else if info.flags & acc::PRIVATE != 0 {
        scope_id == Some(info.ce)
    } else {
        scope_id.is_some_and(|sid| sid == ce.id || sid == info.ce)
    };
    if !visible {
        return None;
    }
    if info.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET) != 0 && scope_id != Some(info.ce) {
        return None;
    }
    let cell = ce.statics.get(info.slot as usize)?;
    let cell_ptr = Rc::as_ptr(cell) as usize;
    if let Some(ty) = &info.ty {
        let tag_mask = type_decl_fast_tag_mask(abi, ty);
        let target_ce = if ty.classes.is_empty() {
            None
        } else if ty.classes.len() == 1 {
            match &ty.classes[0] {
                crate::types::TypeClass::Name(cname) => {
                    let b = cname.as_bytes();
                    if b.eq_ignore_ascii_case(b"self") || b.eq_ignore_ascii_case(b"static") {
                        Some(ce.id)
                    } else {
                        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                        vm.classes
                            .get(trimmed.to_ascii_lowercase().as_slice())
                            .map(|c| c.id)
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if tag_mask != 0 || target_ce.is_some() {
            return Some((cell_ptr, tag_mask, target_ce));
        }
        None
    } else {
        let all_plain =
            abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
        Some((cell_ptr, all_plain, None))
    }
}

/// Require a writable string slot declared by the exact calling class.
/// The helper also checks the live slot, including reference wrappers.
fn concat_property_slot(scope: ClassId, operand: Operand, literals: &[Zval]) -> Option<usize> {
    let Operand::Const(index) = operand else {
        return None;
    };
    let Zval::Str(name) = literals.get(index as usize)? else {
        return None;
    };
    crate::class::query_class_by_id(scope, |ce| {
        let prop = ce.props.get(name)?;
        (!ce.has_internal_property_handlers
            && prop.ce == scope
            && prop.flags & acc::DEPRECATED == 0
            && !prop.is_static()
            && !prop.is_readonly()
            && !prop.is_virtual()
            && !prop.has_hooks()
            && prop
                .ty
                .as_ref()
                .is_none_or(|ty| ty.mask & mask::STRING != 0))
        .then_some(prop.slot as usize)
    })?
}

/// Declared slots keep their offsets in plain subclasses. The method
/// prologue checks this invariant before setting MJ_THIS_PROPS.
fn declared_this_prop_slot(
    scope: Option<ClassId>,
    operand: Operand,
    literals: &[Zval],
) -> Option<usize> {
    let Operand::Const(index) = operand else {
        return None;
    };
    let Zval::Str(name) = literals.get(index as usize)? else {
        return None;
    };
    crate::class::query_class_by_id(scope?, |ce| {
        let info = ce.props.get(name)?;
        (!info.is_static() && info.hooks[0].is_none() && !info.is_virtual())
            .then_some(info.slot as usize)
    })?
}

fn resolve_this_prop_slot(
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    cache_site: u32,
    prop_name_op: Operand,
    literals: &[Zval],
) -> Option<usize> {
    if let Some(slot) = declared_this_prop_slot(scope_id, prop_name_op, literals) {
        return Some(slot);
    }
    if cache_site != 0
        && let Some(ce_id) = expected_this_ce
        && scope_id.is_none_or(|sid| sid == ce_id)
    {
        return oa.property_cache.get(cache_site, ce_id, scope_id);
    }
    None
}

/// Resolve a `$this->prop` write target `(slot, rhs_tag_mask, optional_single_class_id)`
/// directly from `scope_ce.props` (invariant across ALL plain subclasses!) with
/// `property_cache` fallback.
#[allow(clippy::too_many_arguments)]
fn resolve_this_prop_write(
    vm: &Vm<'_>,
    oa: &OpArray,
    abi: &ZvalAbi,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    cache_site: u32,
    prop_name_op: Operand,
    literals: &[Zval],
    backing_write: bool,
) -> Option<(usize, u32, Option<ClassId>)> {
    if let Some(sid) = scope_id
        && let Operand::Const(ci) = prop_name_op
        && let Some(Zval::Str(name)) = literals.get(ci as usize)
        && let Some(info) = crate::class::query_class_by_id(sid, |ce| {
            let info = ce.props.get(name)?;
            if !info.is_static()
                && (!info.has_hooks() || (backing_write && info.ce == sid))
                && !info.is_virtual()
                && !info.is_readonly()
                && (info.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET) == 0 || info.ce == sid)
            {
                Some((info.slot as usize, info.ty.clone()))
            } else {
                None
            }
        })
        .flatten()
    {
        let (slot, ty_opt) = info;
        if let Some(ty) = ty_opt {
            let tag_mask = type_decl_fast_tag_mask(abi, &ty);
            let target_ce = if ty.classes.is_empty() {
                None
            } else if ty.classes.len() == 1 {
                match &ty.classes[0] {
                    crate::types::TypeClass::Name(cname) => {
                        let b = cname.as_bytes();
                        if b.eq_ignore_ascii_case(b"self") || b.eq_ignore_ascii_case(b"static") {
                            Some(sid)
                        } else {
                            let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                            vm.classes
                                .get(trimmed.to_ascii_lowercase().as_slice())
                                .map(|c| c.id)
                        }
                    }
                    _ => None,
                }
            } else {
                None
            };
            if tag_mask != 0 || target_ce.is_some() {
                return Some((slot, tag_mask, target_ce));
            }
        } else {
            let all_plain =
                abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
            return Some((slot, all_plain, None));
        }
    }
    if cache_site != 0
        && let Some(ce_id) = expected_this_ce
        && scope_id.is_none_or(|sid| sid == ce_id)
        && let Some((slot, accepted)) = oa.property_cache.get_write(cache_site, ce_id, scope_id)
        && let Some((tag_mask, target_ce)) = property_write_type_guard(abi, accepted, None)
    {
        return Some((slot, tag_mask, target_ce));
    }
    None
}

fn property_write_type_guard(
    abi: &ZvalAbi,
    accepted: PropertyWrite,
    target_ce: Option<ClassId>,
) -> Option<(u32, Option<ClassId>)> {
    let target_ce = target_ce.or_else(|| accepted.classes.map(|c| c[0]));
    let tag_mask = type_mask_to_tag_mask(abi, accepted.mask);
    if tag_mask != 0 || target_ce.is_some() {
        Some((tag_mask, target_ce))
    } else {
        None
    }
}

fn emit_guard_prop_write_type(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    rhs_op: Operand,
    (tag_mask, target_ce): (u32, Option<ClassId>),
    slow: Label,
    pinned_tables: &mut PinnedTables,
) {
    let lbl_ok = a.label();
    emit_load_operand_tag(a, literals, rhs_op, MJ_SCR0, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
    a.b_cond(Cond::Eq, slow);
    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
    a.b_cond(Cond::Eq, slow);
    if tag_mask != 0 {
        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_ok));
    }
    if let Some(ce_id) = target_ce
        && matches!(rhs_op, Operand::Cv(_) | Operand::Tmp(_))
    {
        let idx = match rhs_op {
            Operand::Cv(i) | Operand::Tmp(i) => i,
            _ => unreachable!(),
        };
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, idx, MJ_SCR3);
        a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
        a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
        a.cmp_class(MJ_SCR2, ce_id, MJ_SCR3);
        a.b_cond(Cond::Eq, lbl_ok);
        emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, ce_id, pinned_tables);
        a.cbnz(RET0, lbl_ok);
    }
    a.b(slow);
    a.bind(lbl_ok);
}

/// Only the VM publishes these sites, after evaluating a lexical default.
/// Preserve the cache's declaring scope and leave coercion to RECV_INIT.
fn cached_lexical_default(
    oa: &OpArray,
    scope: Option<ClassId>,
    op: &Op,
    ty: Option<&TypeDecl>,
) -> Option<Zval> {
    let id = scope?;
    let index = oa.class_constant_cache.get(op.jmp, id)?;
    let (parent, name) = op.lexical_default(&oa.cexprs)?;
    let scope = crate::class::class_by_id(id);
    let class = if parent {
        scope.parent.as_ref()?
    } else {
        &scope
    };
    let (key, constant) = class.consts.get_index(index)?;
    let value = constant.value.try_borrow().ok()?;
    (key == name
        && is_inline_literal_copyable(&value)
        && ty.is_none_or(|ty| crate::vm::calls::accepts_plain_value_cached(ty, &value, None)))
    .then(|| value.clone())
}

fn resolve_folded_class_const(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    op: &Op,
) -> Option<Zval> {
    if !op.op1.is_unused() {
        if let Some(v) = oa
            .class_constant_cache
            .get_named_const_value(op.jmp, scope_id)
        {
            return Some(v);
        }
        if let (Operand::Const(class_ci), Operand::Const(name_ci)) = (op.op1, op.op2)
            && let (Some(Zval::Str(cname)), Some(Zval::Str(kname))) = (
                oa.literals.get(class_ci as usize),
                oa.literals.get(name_ci as usize),
            )
            && let Some(ce) = vm.classes.get(&cname.to_ascii_lowercase())
            && !vm.unresolved_variance.contains(&ce.id)
        {
            let c = ce.consts.get(kname)?;
            if c.flags & acc::DEPRECATED != 0 {
                return None;
            }
            if c.flags & (acc::PRIVATE | acc::PROTECTED) != 0 && scope_id != Some(c.ce) {
                return None;
            }
            let v = c.value.try_borrow().ok()?;
            return if v.is_undef() { None } else { Some(v.clone()) };
        }
        None
    } else if (op.ext & 0xff) == fetch_class::SELF {
        let cid = scope_id?;
        if op.jmp != 0
            && let Some(v) = oa
                .class_constant_cache
                .get_const_value(op.jmp, cid, scope_id)
        {
            return Some(v);
        }
        if let Operand::Const(ci) = op.op2
            && let Some(Zval::Str(name)) = oa.literals.get(ci as usize)
        {
            return crate::class::query_class_by_id(cid, |ce| {
                let c = ce.consts.get(name)?;
                if c.flags & acc::DEPRECATED != 0 {
                    return None;
                }
                let v = c.value.try_borrow().ok()?;
                if v.is_undef() { None } else { Some(v.clone()) }
            })
            .flatten();
        }
        None
    } else {
        None
    }
}

fn resolve_folded_global_const(vm: &Vm<'_>, op: &Op, literals: &[Zval]) -> Option<Zval> {
    let Operand::Const(ci) = op.op1 else {
        return None;
    };
    let Zval::Str(raw) = literals.get(ci as usize)? else {
        return None;
    };
    let name = raw.as_bytes().strip_prefix(b"\\").unwrap_or(raw.as_bytes());
    let entry = vm.get_constant_entry(name).or_else(|| {
        let p = name.iter().rposition(|&b| b == b'\\')?;
        let mut k = name[..p].to_ascii_lowercase();
        k.extend_from_slice(&name[p..]);
        vm.get_constant_entry(k.as_slice())
    })?;
    if !entry.attrs.is_empty() {
        return None;
    }
    if let Some(p) = name.iter().rposition(|&b| b == b'\\') {
        let mut k = name[..p].to_ascii_lowercase();
        k.extend_from_slice(&name[p..]);
        if crate::builtins::declarations::deprecated_const(&k).is_some() {
            return None;
        }
    } else if crate::builtins::declarations::deprecated_const(name).is_some() {
        return None;
    }
    if is_inline_literal_copyable(&entry.value) || matches!(entry.value, Zval::Arr(_)) {
        Some(entry.value.clone())
    } else {
        None
    }
}

// ============================================================================
// Portable Frame / Operand / Property / Type Emitters
// ============================================================================

/// Load the late-bound class ID into MJ_SCR3 using the same precedence
/// as frame materialization. The declaring scope remains lexical.
fn emit_called_class(
    a: &mut Assembler,
    abi: &ZvalAbi,
    mode: EmitMode,
    scope: Option<ClassId>,
    slow: Label,
) {
    if !mode.is_frameless() {
        a.ldr(MJ_SCR3, SP, OFF_CALLED_SCOPE);
        a.cbz(MJ_SCR3, slow);
        a.sub_imm(MJ_SCR3, MJ_SCR3, 1);
        return;
    }
    let no_receiver = a.label();
    let done = a.label();
    a.cbz(MJ_THIS, no_receiver);
    a.ldr(MJ_SCR3, MJ_THIS, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR3, MJ_SCR3, abi.ce_rc_id_off);
    a.b(done);
    a.bind(no_receiver);
    load_fi_or_depth(a, MJ_SCR3);
    a.lsr_imm(MJ_SCR3, MJ_SCR3, 48);
    a.mov_imm64(MJ_SCR0, (super::abi::INHERITED_STATIC >> 48) as u64);
    a.tst_w(MJ_SCR3, MJ_SCR0);
    let inherited = a.label();
    a.b_cond(Cond::Ne, inherited);
    if let Some(id) = scope {
        a.mov_imm64(MJ_SCR3, id as u64);
        a.b(done);
    } else {
        a.b(slow);
    }
    a.bind(inherited);
    a.and_mask(
        MJ_SCR3,
        MJ_SCR3,
        super::abi::CALL_CONTEXT_MASK as u64,
        MJ_SCR0,
    );
    a.bind(done);
}

fn emit_materialize_packet(a: &mut Assembler, num_fe_iters: usize) {
    a.stp(MJ_SLOTS, MJ_THIS, SP, OFF_PARENT_MAT_PKT as i32);
    let iters = if num_fe_iters > 0 {
        a.add_imm(MJ_SCR0, SP, OFF_FE_ITERS as u16);
        MJ_SCR0
    } else {
        a.store_operand(MJ_SCR0, 0)
    };
    a.str(iters, SP, OFF_PARENT_MAT_PKT + 16);
    if let (Some(out), Some(info)) = (MJ_OUT_RET, MJ_FI) {
        a.stp(out, info, SP, (OFF_PARENT_MAT_PKT + 24) as i32);
    } else {
        load_out_ret(a, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_PARENT_MAT_PKT + 24);
        load_fi_or_depth(a, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_PARENT_MAT_PKT + 32);
    }
}

// AArch64 already saves two more registers in the method prologue.
// Keep the segment base for the activation and the old stack position
// from reservation to pop. Other targets use the existing spill slots.
fn store_stack_header(a: &mut Assembler, src: Reg) {
    if let Some(reg) = MJ_STACK_HDR {
        a.mov(reg, src);
    } else {
        a.str(src, SP, OFF_STACK_HDR);
    }
}

fn stack_header(a: &mut Assembler, scratch: Reg) -> Reg {
    MJ_STACK_HDR.unwrap_or_else(|| {
        a.ldr(scratch, SP, OFF_STACK_HDR);
        scratch
    })
}

fn store_fi_or_depth(a: &mut Assembler, src: Reg) {
    if let Some(r) = MJ_FI {
        a.mov(r, src);
    } else {
        a.str(src, SP, OFF_FI_OR_DEPTH);
    }
}

fn load_fi_or_depth(a: &mut Assembler, dst: Reg) {
    if let Some(r) = MJ_FI {
        a.mov(dst, r);
    } else {
        a.ldr(dst, SP, OFF_FI_OR_DEPTH);
    }
}

fn store_out_ret(a: &mut Assembler, src: Reg) {
    if let Some(r) = MJ_OUT_RET {
        a.mov(r, src);
    } else {
        a.str(src, SP, OFF_OUT_RET);
    }
}

fn load_out_ret(a: &mut Assembler, dst: Reg) {
    if let Some(r) = MJ_OUT_RET {
        a.mov(dst, r);
    } else {
        a.ldr(dst, SP, OFF_OUT_RET);
    }
}

fn store_lits(a: &mut Assembler, address: u64) {
    let dst = MJ_LITS.unwrap_or(MJ_SCR0);
    a.mov_imm64(dst, address);
    if MJ_LITS.is_none() {
        a.str(dst, SP, OFF_LITS);
    }
}

fn load_lits(a: &mut Assembler, dst: Reg) {
    if let Some(r) = MJ_LITS {
        a.mov(dst, r);
    } else {
        a.ldr(dst, SP, OFF_LITS);
    }
}

fn make_slow(
    a: &mut Assembler,
    slow_sites: &mut Vec<SlowSite>,
    ip: usize,
    expected_next: usize,
) -> Label {
    let label = a.label();
    slow_sites.push(SlowSite {
        label,
        ip,
        action: SlowAction::Execute { expected_next },
    });
    label
}

fn make_dtor_exit(a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, next_ip: usize) -> Label {
    let label = a.label();
    slow_sites.push(SlowSite {
        label,
        ip: next_ip,
        action: SlowAction::Exit,
    });
    label
}

/// Select a straight-line prefix of a literal. Stop at the first computed
/// key, duplicate, reference or expression with its own bytecode. A partial
/// table remains an ordinary array for the rest of the expression.
fn array_prefix(oa: &OpArray, ip: usize, targets: &[bool]) -> Option<(u32, usize, bool)> {
    let init = &oa.ops[ip];
    let Operand::Tmp(dst) = init.result else {
        return None;
    };
    let keyed = !init.op2.is_unused();
    let capacity = (init.ext >> 1) as usize;
    // Bound both the compile-time uniqueness scan and the allocation made
    // without an intervening opcode event check.
    if capacity > 64 || init.ext & 1 != 0 {
        return None;
    }
    let mut end = ip;
    for op in oa.ops[ip..].iter().take(64) {
        if end != ip
            && (op.code != Opcode::AddArrayElement
                || op.ext != 0
                || op.result != init.result
                || targets[end])
        {
            break;
        }
        let prefix = &oa.ops[ip..end];
        match op.op1 {
            Operand::Const(i)
                if !matches!(
                    oa.literals[i as usize],
                    Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
                ) => {}
            Operand::Cv(_) => {}
            Operand::Tmp(t) if t != dst && !prefix.iter().any(|prev| prev.op1 == op.op1) => {}
            _ => break,
        }
        if keyed {
            let Operand::Const(i) = op.op2 else { break };
            let Zval::Str(key) = &oa.literals[i as usize] else {
                break;
            };
            if crate::array::numeric_key(key).is_some() || prefix.iter().any(|prev| {
                matches!(prev.op2, Operand::Const(j) if matches!(&oa.literals[j as usize], Zval::Str(k) if k == key))
            }) {
                break;
            }
        } else if !op.op2.is_unused() {
            break;
        }
        end += 1;
    }
    let count = end - ip;
    // The packed builder derives its capacity from the supplied values.
    (count >= 2 && (keyed || count >= capacity)).then_some((dst, end, keyed))
}

fn closure_tail(
    vm: &Vm<'_>,
    oa: &OpArray,
    targets: &[bool],
    start: usize,
    argno: usize,
) -> Option<(usize, super::abi::ClosureTail)> {
    use crate::compile::expr::SEND_ARGS;
    let ops = &oa.ops;
    let first = ops.get(start)?;
    let (send_ip, cv, transform) = match first.code {
        Opcode::SendVarEx | Opcode::SendVar => {
            let Operand::Cv(cv) = first.op1 else {
                return None;
            };
            (start, cv, None)
        }
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
            let (end, builtin, args) = nested_builtin(
                vm,
                oa,
                None,
                None,
                targets,
                start,
                (start + 3).min(ops.len()),
            )?;
            let [VirtualArg::Op(Operand::Cv(cv))] = args.as_slice() else {
                return None;
            };
            let Operand::Tmp(tmp) = ops[end].result else {
                return None;
            };
            if ops.get(end + 1)?.op1 != Operand::Tmp(tmp) {
                return None;
            }
            (end + 1, *cv, Some((builtin, tmp)))
        }
        _ => return None,
    };
    let send = &ops[send_ip];
    let call_ip = send_ip + 1;
    if !matches!(
        send.code,
        Opcode::SendVarEx | Opcode::SendVar | Opcode::SendVal
    ) || !send.op2.is_unused()
        || (send.ext & SEND_ARGS) as usize != argno
        || ops.get(call_ip)?.code != Opcode::DoFcall
        || targets[start..=call_ip].contains(&true)
    {
        return None;
    }
    Some((call_ip, super::abi::ClosureTail { cv, transform }))
}

/// Merge a closure declaration, its value captures and its positional
/// SEND. An interior entry must still execute the original instructions.
fn closure_send(
    vm: &Vm<'_>,
    oa: &OpArray,
    ip: usize,
    targets: &[bool],
) -> Option<super::abi::ClosureSend> {
    use crate::compile::expr::{BIND_REF, SEND_ARGS};
    let ops = &oa.ops;
    let init = match ops[ip].code {
        Opcode::InitFcallByName | Opcode::InitNsFcallByName
            if ops[ip].ext == 0 && ops[ip].jmp == 0 =>
        {
            true
        }
        Opcode::DeclareLambdaFunction => false,
        _ => return None,
    };
    let declaration = ip + usize::from(init);
    let decl = ops.get(declaration)?;
    let (Opcode::DeclareLambdaFunction, Operand::Tmp(tmp)) = (decl.code, decl.result) else {
        return None;
    };
    let func = oa.funcs.get(decl.ext as usize)?;
    let body = func.op_array()?;
    // A static initializer could consult the VM before the first capture.
    if body.statics.iter().any(|s| !s.bound) {
        return None;
    }
    let mut captures = Vec::new();
    let mut p = declaration + 1;
    while let Some(bind) = ops.get(p).filter(|op| op.code == Opcode::BindLexical) {
        let Operand::Cv(src) = bind.op2 else {
            return None;
        };
        let index = (bind.ext >> 2) as usize;
        if bind.op1 != decl.result
            || bind.ext & BIND_REF != 0
            || index >= body.statics.len()
            || captures.iter().any(|&(_, dst)| dst == index)
        {
            return None;
        }
        captures.push((src as usize, index));
        p += 1;
    }
    let send = ops.get(p)?;
    if send.code != Opcode::SendVal
        || send.op1 != decl.result
        || !send.op2.is_unused()
        || targets[ip + 1..=p].contains(&true)
    {
        return None;
    }
    let argument = (send.ext & SEND_ARGS).checked_sub(1)? as usize;
    let (call_ip, tail) = match closure_tail(vm, oa, targets, p + 1, argument + 2) {
        Some((ip, tail)) => (ip, Some(tail)),
        None => (p + 1, None),
    };
    let invoke = ops
        .get(call_ip)
        .filter(|next| next.code == Opcode::DoFcall && !targets[call_ip])
        .map(|op| (call_ip, op.clone()));
    Some(super::abi::ClosureSend {
        init,
        // A resolved global function is stable for the request. Keep
        // user functions weak to avoid a cycle through their op array.
        target: init
            .then(|| oa.cached_function(ip))
            .flatten()
            .filter(|f| matches!(f.body, FuncBody::Builtin(_))),
        declaration,
        func: func.clone(),
        tmp: tmp as usize,
        captures: captures.into_boxed_slice(),
        argument,
        invoke,
        tail,
    })
}

/// Recognize a private literal, optionally followed by a property read
/// supplying the other operand. Do not cross an incoming control-flow edge.
fn fresh_array_lhs(ops: &[Op], ip: usize, targets: &[bool]) -> bool {
    let add = &ops[ip];
    if !matches!(add.op1, Operand::Tmp(_)) || targets[ip] || ip == 0 {
        return false;
    }
    let mut start = ip - 1;
    if ops[start].code == Opcode::FetchObjR
        && ops[start].result == add.op2
        && start > 0
        && !targets[start]
    {
        start -= 1;
    }
    let init = &ops[start];
    init.code == Opcode::InitArray && init.ext & 1 == 0 && init.result == add.op1
}

fn pending_init(op: &Op) -> bool {
    match op.code {
        Opcode::InitMethodCall => op.jmp == 0 && op.ext & !METHOD_NAME_LOWERCASE != 0,
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => op.jmp == 0 && op.ext == 0,
        Opcode::InitStaticMethodCall => {
            op.jmp != 0
                && matches!(op.op1, Operand::Const(_))
                && op.class_call_span() == 0
                && op.ext & crate::opcode::PARENT_HOOK == 0
        }
        _ => false,
    }
}

/// A call with an argument expression cannot be virtualized as a whole.
/// Keep its pending target in the VM, but lower each contiguous group
/// of positional sends as one operation with a single by-value guard.
fn positional_run(ops: &[Op], ip: usize, targets: &[bool]) -> Option<(usize, usize)> {
    use crate::compile::expr::{SEND_ARGS, SEND_FROM_CALL, SEND_VAL_EX};
    let init = pending_init(&ops[ip]);
    if !init
        && !matches!(
            ops[ip].code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
    {
        return None;
    }
    let start = ip + usize::from(init);
    let first = ops.get(start)?.ext & SEND_ARGS;
    if first == 0 || (init && first != 1) {
        return None;
    }
    let mut end = start;
    while let Some(send) = ops.get(end)
        && end - start < crate::opcode::MAX_ADJACENT_ARGS as usize
        && (end == ip || !targets[end])
        && matches!(
            send.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send.op2.is_unused()
        && send.ext & !(SEND_ARGS | SEND_FROM_CALL | SEND_VAL_EX) == 0
        && send.ext & SEND_ARGS == first + (end - start) as u32
        && is_readable_op(send.op1)
    {
        end += 1;
    }
    if end - ip < 2 {
        return None;
    }
    let invoke = ops
        .get(end)
        .is_some_and(|op| op.code == Opcode::DoFcall && !targets[end]);
    Some((start, end + usize::from(invoke)))
}

fn framed_handler(ops: &[Op], ip: usize) -> Option<(usize, usize)> {
    use super::abi;
    let op = ops.get(ip)?;
    // Preserve the VM's fused sends and adjacent call spans. A named
    // static cache entry needs no late-bound or lexical scope lookup.
    if pending_init(op)
        && ops.get(ip + 1).is_some_and(|next| {
            !matches!(
                next.code,
                Opcode::SendVal
                    | Opcode::SendVar
                    | Opcode::SendVarEx
                    | Opcode::PathBegin
                    | Opcode::DoFcall
            )
        })
    {
        return Some((abi::jit_begin_pending as *const () as usize, ip + 1));
    }
    let handler = match op.code {
        Opcode::PathBegin
            if matches!(
                (op.ext, op.op1),
                (path_base::THIS, Operand::Unused) | (path_base::VAR, Operand::Cv(_))
            ) && let Some(prop) = ops.get(ip + 1)
                && prop.code == Opcode::PathObj
                && matches!(prop.op2, Operand::Const(_))
                && let Some(dim) = ops.get(ip + 2)
                && dim.op1 == Operand::Path
                && matches!(
                    dim.code,
                    Opcode::AssignDim | Opcode::AssignDimOp | Opcode::UnsetDim
                ) =>
        {
            return Some((abi::jit_property_dimension as *const () as usize, ip + 3));
        }
        Opcode::FeResetR => abi::jit_reset_iterator as *const (),
        // Keep the VM's fused fetch/echo path when available.
        Opcode::FeFetchR
            if !ops
                .get(ip + 1)
                .is_some_and(|next| next.code == Opcode::Echo) =>
        {
            abi::jit_fetch_iterator as *const ()
        }
        Opcode::RecvInit | Opcode::RecvVariadic => abi::jit_receive as *const (),
        Opcode::SendUnpack => abi::jit_unpack as *const (),
        Opcode::AssignOp if op.ext == Opcode::Concat as u32 => abi::jit_concat_assign as *const (),
        Opcode::InitMethodCall if op.jmp == 0 => abi::jit_begin_method as *const (),
        Opcode::InitStaticMethodCall if op.class_call_span() == 0 => {
            abi::jit_begin_static as *const ()
        }
        Opcode::InitStaticMethodCall => {
            return Some((
                abi::jit_adjacent_static as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::AssignObj | Opcode::AssignObjOp => abi::jit_assign_property as *const (),
        Opcode::New => abi::jit_begin_new as *const (),
        Opcode::InitMethodCall if op.ext != 0 => {
            return Some((
                abi::jit_adjacent_call::<true> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
            return Some((
                abi::jit_adjacent_call::<false> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        // Other flags can select a fused path argument in try_jit_dispatch.
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.ext == 0 => {
            abi::jit_begin_function as *const ()
        }
        _ => return None,
    };
    Some((handler as usize, ip + 1))
}

#[allow(clippy::too_many_arguments)]
fn emit_framed_handler(
    a: &mut Assembler,
    handler: usize,
    ip: usize,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    a.mov(ARG0, MJ_VM);
    load_fi_or_depth(a, ARG1);
    a.mov_imm64(ARG2, ip as u64);
    a.call_abs(CALL_TMP, handler);
    emit_framed_result(
        a,
        expected_next,
        op_labels,
        lbl_dispatch_ip,
        lbl_exit_interp,
        lbl_exit_frame_done,
    );
}

fn emit_framed_result(
    a: &mut Assembler,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    let lbl_ok = a.label();
    a.cbz(RET1, lbl_ok);
    a.cmp_imm(RET1, 2);
    a.b_cond(Cond::Eq, lbl_exit_frame_done);
    a.b(lbl_exit_interp);
    a.bind(lbl_ok);
    if expected_next < op_labels.len() {
        a.mov_imm64(MJ_SCR3, expected_next as u64);
        a.cmp(RET0, MJ_SCR3);
        a.b_cond(Cond::Eq, op_labels[expected_next]);
    }
    a.b(lbl_dispatch_ip);
}

#[allow(clippy::too_many_arguments)]
fn emit_op_slow(
    a: &mut Assembler,
    mode: EmitMode,
    ip: usize,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    #[cfg(feature = "jit-profile")]
    a.region("slow", Some(ip));
    match mode {
        EmitMode::Framed => emit_framed_handler(
            a,
            jit_exec_op_slow as *const () as usize,
            ip,
            expected_next,
            op_labels,
            lbl_dispatch_ip,
            lbl_exit_interp,
            lbl_exit_frame_done,
        ),
        EmitMode::Frameless { .. } => {
            a.mov_imm64(ARG2, ip as u64);
            a.b(lbl_dispatch_ip);
        }
    }
}

fn is_readable_op(op: Operand) -> bool {
    matches!(op, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
}

fn is_inline_literal_copyable(val: &Zval) -> bool {
    matches!(
        val,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
}

fn raw_zval_words(val: &Zval) -> [u64; 2] {
    unsafe { std::ptr::read(val as *const Zval as *const [u64; 2]) }
}

impl Assembler {
    /// Most request-local class IDs fit the immediate compare shared by
    /// both backends. Keep the full 32-bit comparison for larger tables.
    fn cmp_class(&mut self, actual: Reg, expected: ClassId, scratch: Reg) {
        if expected < 4096 {
            self.cmp_w_imm(actual, expected as u16);
        } else {
            self.mov_imm64(scratch, u64::from(expected));
            self.cmp_w(actual, scratch);
        }
    }

    /// Extract a contiguous field in place. The scratch register may be
    /// the destination when the mask must be materialized separately.
    fn and_mask(&mut self, dst: Reg, src: Reg, mask: u64, scratch: Reg) {
        debug_assert_ne!(src, scratch);
        #[cfg(target_arch = "aarch64")]
        if self.and_immediate(dst, src, mask) {
            return;
        }
        self.mov_imm64(scratch, mask);
        self.and(dst, src, scratch);
    }

    fn load_scratch(&mut self, lo: Reg, hi: Reg) {
        #[cfg(target_arch = "aarch64")]
        self.ldp(lo, hi, SP, OFF_SCRATCH_ZVAL as i32);
        #[cfg(target_arch = "x86_64")]
        {
            self.ldr(lo, SP, OFF_SCRATCH_ZVAL);
            self.ldr(hi, SP, OFF_SCRATCH_ZVAL + 8);
        }
    }

    /// In a store source operand AArch64 register 31 denotes the zero
    /// register. Keep the full payload initialized even for tag-only values.
    fn store_operand(&mut self, tmp: Reg, word: u64) -> Reg {
        #[cfg(target_arch = "aarch64")]
        if word == 0 {
            return Reg::SpZr;
        }
        self.mov_imm64(tmp, word);
        tmp
    }

    fn store_constant_pair(&mut self, base: Reg, offset: u32, words: [u64; 2]) {
        debug_assert!(base != MJ_SCR0 && base != MJ_SCR1);
        let lo = self.store_operand(MJ_SCR0, words[0]);
        let hi = self.store_operand(MJ_SCR1, words[1]);
        self.stp(lo, hi, base, offset as i32);
    }
}

fn emit_store_undef(a: &mut Assembler, abi: &ZvalAbi, base: Reg, slot_idx: u32) {
    a.mov_imm64(MJ_SCR3, abi.raw_undef[0]);
    let hi = a.store_operand(MJ_SCR4, abi.raw_undef[1]);
    a.stp_slot(MJ_SCR3, hi, base, slot_idx, MJ_SCR5);
}

fn emit_store_bool_const(a: &mut Assembler, abi: &ZvalAbi, base: Reg, slot_idx: u32, val: bool) {
    let raw = if val {
        abi.raw_bool_true
    } else {
        abi.raw_bool_false
    };
    a.mov_imm64(MJ_SCR3, raw[0]);
    let hi = a.store_operand(MJ_SCR4, raw[1]);
    a.stp_slot(MJ_SCR3, hi, base, slot_idx, MJ_SCR5);
}

fn emit_operand_ptr(a: &mut Assembler, op: Operand, dst: Reg) {
    match op {
        Operand::Cv(i) | Operand::Tmp(i) => a.slot_addr(dst, MJ_SLOTS, i),
        Operand::Const(i) => {
            load_lits(a, dst);
            a.slot_addr(dst, dst, i);
        }
        _ => unreachable!(),
    }
}

fn emit_load_operand_tag(a: &mut Assembler, literals: &[Zval], op: Operand, dst: Reg, tmp: Reg) {
    match op {
        Operand::Cv(i) | Operand::Tmp(i) => a.ldrb_slot(dst, MJ_SLOTS, i, tmp),
        Operand::Const(i) => {
            let tag = raw_zval_words(&literals[i as usize])[0] & 0xFF;
            a.mov_imm64(dst, tag);
        }
        _ => unreachable!(),
    }
}

/// Forward two plain integer property reads to a branch. No slot has been
/// modified at a miss, so the ordinary fetches can still run in source order
/// (including hooks, references, type coercion and temporary destruction).
fn emit_property_comparison(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    scope: Option<ClassId>,
    ip: usize,
    labels: &[Label],
) {
    let [first, second, cmp, branch, ..] = &oa.ops[ip..] else {
        return;
    };
    if second.code != Opcode::FetchObjR
        || cmp.ext != FUSE_NEXT_BRANCH
        || !matches!(cmp.result, Operand::Tmp(_))
        || !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
        || branch.op1 != cmp.result
        || branch.jmp as usize <= ip + 3
        || branch.jmp as usize >= oa.ops.len()
        || first.result == second.result
    {
        return;
    }
    let cond = match cmp.code {
        Opcode::IsSmaller => Cond::Lt,
        Opcode::IsSmallerOrEqual => Cond::Le,
        Opcode::IsEqual => Cond::Eq,
        Opcode::IsNotEqual => Cond::Ne,
        _ => return,
    };
    let (left, right) = if (cmp.op1, cmp.op2) == (first.result, second.result) {
        (MJ_SCR5, MJ_SCR4)
    } else if (cmp.op2, cmp.op1) == (first.result, second.result) {
        (MJ_SCR4, MJ_SCR5)
    } else {
        return;
    };
    let resolve = |fetch: &Op| {
        let (Operand::Tmp(dst), Operand::Const(_)) = (fetch.result, fetch.op2) else {
            return None;
        };
        if fetch.ext == 0 {
            return None;
        }
        match fetch.op1 {
            Operand::Cv(cv) => {
                let (ce, slot) = oa.property_cache.recent_for_scope(fetch.ext, scope)?;
                Some((dst, Some((cv, ce)), slot))
            }
            // The prologue validates MJ_THIS_PROPS against the declaring scope.
            // A declared slot may never have populated a runtime cache entry.
            Operand::Unused => {
                let slot = declared_this_prop_slot(scope, fetch.op2, &oa.literals)?;
                Some((dst, None, slot))
            }
            _ => None,
        }
    };
    let (Some(x), Some(y)) = (resolve(first), resolve(second)) else {
        return;
    };
    let fallback = a.label();
    for ((dst, receiver, slot), payload) in [(x, MJ_SCR5), (y, MJ_SCR4)] {
        // The ordinary comparison consumes both temporaries, leaving them undefined.
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, dst, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Ne, fallback);
        let base = if let Some((cv, ce)) = receiver {
            emit_resolve_cv_obj_props(a, abi, cv, ce, fallback);
            a.ldr(MJ_SCR2, SP, OFF_CV_PROPS);
            MJ_SCR2
        } else {
            a.cbz(MJ_THIS_PROPS, fallback);
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
            a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
            a.tst_w(MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Ne, fallback);
            MJ_THIS_PROPS
        };
        a.ldp_slot(MJ_SCR3, payload, base, slot as u32, MJ_SCR1);
        a.uxtb(MJ_SCR3, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR3, abi.tag_long as u16);
        a.b_cond(Cond::Ne, fallback);
    }
    a.cmp(left, right);
    let taken = if branch.code == Opcode::JmpZ {
        cond.invert()
    } else {
        cond
    };
    a.b_cond(taken, labels[branch.jmp as usize]);
    a.b(labels[ip + 4]);
    a.bind(fallback);
}

/// A run of by-value list assignments from the same temporary. Keep the
/// source alive through the normal final FREE, including on a partial list.
struct PackedList {
    source: u32,
    writes: Vec<ListWrite>,
    owner: Option<ClassId>,
    end: usize,
}

struct ListWrite {
    index: u32,
    tmp: u32,
    base: Reg,
    dst: u32,
    tags: u32,
}

impl PackedList {
    fn analyze(
        vm: &Vm<'_>,
        oa: &OpArray,
        scope: Option<ClassId>,
        abi: &ZvalAbi,
        ip: usize,
    ) -> Option<Self> {
        let Operand::Tmp(source) = oa.ops[ip].op1 else {
            return None;
        };
        let mut end = ip;
        let mut writes: Vec<ListWrite> = Vec::new();
        let mut owner = None;
        // Bound native code size. Longer lists can start another run.
        while writes.len() < 16 {
            let [read, assign, rest @ ..] = &oa.ops[end..] else {
                break;
            };
            let (Operand::Const(key), Operand::Tmp(tmp)) = (read.op2, read.result) else {
                break;
            };
            if read.code != Opcode::FetchListR
                || read.ext != 0
                || read.op1 != Operand::Tmp(source)
                || tmp == source
                || !assign.result.is_unused()
            {
                break;
            }
            let Zval::Long(index @ 0..=4094) = oa.literals[key as usize] else {
                break;
            };
            let (base, dst, tags, width) = match assign.code {
                Opcode::Assign
                    if assign.op2 == read.result
                        && let Operand::Cv(dst) = assign.op1 =>
                {
                    (MJ_SLOTS, dst, plain_tag_mask(abi), 2)
                }
                Opcode::AssignObj
                    if assign.op1.is_unused()
                        && assign.ext == 0
                        && let [data, free, ..] = rest
                        && data.code == Opcode::OpData
                        && data.op1 == read.result
                        && free.code == Opcode::Free
                        && free.op1 == read.result
                        && let Some(sid) = scope
                        && let Some((slot, tags, None)) = resolve_this_prop_write(
                            vm,
                            oa,
                            abi,
                            scope,
                            None,
                            0,
                            assign.op2,
                            &oa.literals,
                            false,
                        ) =>
                {
                    // No coercion, class resolution or property hooks during commit.
                    owner = Some(sid);
                    (MJ_THIS_PROPS, slot as u32, tags & plain_tag_mask(abi), 4)
                }
                _ => break,
            };
            if tags == 0 || writes.iter().any(|w| w.base == base && w.dst == dst) {
                break;
            }
            writes.push(ListWrite {
                index: index as u32,
                tmp,
                base,
                dst,
                tags,
            });
            end += width;
        }
        (writes.len() >= 2 && end < oa.ops.len()).then_some(Self {
            source,
            writes,
            owner,
            end,
        })
    }

    fn emit(&self, a: &mut Assembler, abi: &ZvalAbi, done: Label) {
        let miss = a.label();
        if let Some(owner) = self.owner {
            a.cbz(MJ_THIS_PROPS, miss);
            a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
            a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
            a.cmp_class(MJ_SCR0, owner, MJ_SCR1);
            a.b_cond(Cond::Ne, miss);
        }
        // Check every destination before taking the packed view. An alias,
        // final release or typed-property failure must see earlier writes
        // performed in order by the original opcodes.
        for w in &self.writes {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, w.tmp, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
            a.b_cond(Cond::Ne, miss);
            if w.base == MJ_THIS_PROPS {
                emit_guard_obj_slot_writable(a, abi, MJ_THIS, w.dst as usize, miss);
            }
            emit_guard_scalar_slot(a, abi, w.base, w.dst, miss);
        }
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, self.source, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, miss);
        a.slot_addr(ARG0, MJ_SLOTS, self.source);
        a.call_abs(
            CALL_TMP,
            super::abi::jit_packed_read_view as *const () as usize,
        );
        let required = self.writes.iter().map(|w| w.index).max().unwrap() + 1;
        a.cmp_imm(RET1, required as u16);
        a.b_cond(Cond::Lo, miss);
        a.mov(MJ_SCR5, RET0);
        for w in &self.writes {
            a.ldrb_slot(MJ_SCR0, MJ_SCR5, w.index, MJ_SCR3);
            // ArraySlot can also encode a hole or a promoted read handle.
            a.cmp_w_imm(MJ_SCR0, 32);
            a.b_cond(Cond::Hs, miss);
            a.branch_tag(MJ_SCR0, w.tags, MJ_SCR1, OutsideMask(miss));
        }
        // Retaining a guarded element preserves the packed view in SCR5.
        for w in &self.writes {
            a.ldp_slot(RET0, RET1, MJ_SCR5, w.index, MJ_SCR3);
            emit_retain_plain(a, abi, w.tags);
            a.stp_slot(RET0, RET1, w.base, w.dst, MJ_SCR3);
        }
        a.b(done);
        a.bind(miss);
    }
}

fn integer_offset_candidate(literals: &[Zval], key: Operand) -> bool {
    match key {
        Operand::Const(i) => matches!(literals[i as usize], Zval::Long(_)),
        Operand::Cv(_) | Operand::Tmp(_) => true,
        _ => false,
    }
}

/// MJ_SCR2 holds a live string header. The unsigned bounds check also
/// rejects negative offsets, which the ordinary read resolves from the end.
/// Transferred buffers carry a separate byte pointer and use that path too.
fn emit_string_offset(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    key: Operand,
    dst: u32,
    fallback: Label,
) {
    use crate::kernel::string::{BUFFER_BIN, PhpStringHeader};
    emit_load_long_or_slow(a, abi, literals, key, MJ_SCR1, MJ_SCR0, fallback);
    a.ldr_w(
        MJ_SCR0,
        MJ_SCR2,
        std::mem::offset_of!(PhpStringHeader, len) as u32,
    );
    a.cmp(MJ_SCR1, MJ_SCR0);
    a.b_cond(Cond::Hs, fallback);
    a.ldrb(
        MJ_SCR0,
        MJ_SCR2,
        std::mem::offset_of!(PhpStringHeader, bin) as u32,
    );
    a.cmp_w_imm(MJ_SCR0, BUFFER_BIN as u16);
    a.b_cond(Cond::Eq, fallback);
    a.add(MJ_SCR2, MJ_SCR2, MJ_SCR1);
    a.ldrb(MJ_SCR1, MJ_SCR2, size_of::<PhpStringHeader>() as u32);
    a.mov_imm64(MJ_SCR3, super::abi::BYTE_STRINGS.as_ptr() as u64);
    a.add_lsl(MJ_SCR3, MJ_SCR3, MJ_SCR1, 4);
    a.ldp_slot(RET0, RET1, MJ_SCR3, 0, MJ_SCR4);
    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
    if let Operand::Tmp(t) = key
        && t != dst
    {
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
}

/// Identify the true edge of a property membership test. Only boolean
/// conversions may separate the probe and the branch. In particular a
/// negated test can jump over arbitrary code on the *other* edge.
struct PropertyProbe {
    key: Operand,
    isset: bool,
    value: u32,
    unused: Vec<u32>,
    hit: Label,
    missing: Label,
}

impl PropertyProbe {
    fn analyze(ops: &[Op], ip: usize, labels: &[Label]) -> Option<Self> {
        let prop = &ops[ip];
        if !matches!(prop.op2, Operand::Const(_)) {
            return None;
        }
        let test = &ops[ip + 1];
        let (key, isset) = match test.code {
            Opcode::ArrayKeyExists if test.op2 == prop.result => (test.op1, false),
            Opcode::IssetIsEmptyDimObj if test.ext & 1 == 0 && test.op1 == prop.result => {
                (test.op2, true)
            }
            _ => return None,
        };
        if !matches!(key, Operand::Cv(_) | Operand::Const(_)) {
            return None;
        }
        let mut inverted = false;
        let mut condition = test.result;
        let mut at = ip + 2;
        while let Some(op) = ops.get(at)
            && matches!(op.code, Opcode::Bool | Opcode::QmAssign | Opcode::BoolNot)
            && op.op1 == condition
            && matches!(op.result, Operand::Tmp(_))
        {
            inverted ^= op.code == Opcode::BoolNot;
            condition = op.result;
            at += 1;
        }
        let branch = ops.get(at)?;
        if !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
            || branch.op1 != condition
            || !branch.result.is_unused()
            || branch.jmp as usize <= at
        {
            return None;
        }
        let jump_on_hit = (branch.code == Opcode::JmpNz) ^ inverted;
        // Straight-line isset on $this already has a short-circuit lowering.
        if isset && prop.op1.is_unused() && !jump_on_hit && !inverted {
            return None;
        }
        let (read, missing) = if jump_on_hit {
            (branch.jmp as usize, at + 1)
        } else {
            (at + 1, branch.jmp as usize)
        };
        let [again, fetch, ..] = ops.get(read..)? else {
            return None;
        };
        if again.code != Opcode::FetchObjR
            || again.op1 != prop.op1
            || again.op2 != prop.op2
            || fetch.code != Opcode::FetchDimR
            || fetch.op1 != again.result
            || fetch.op2 != key
        {
            return None;
        }
        let Operand::Tmp(value) = fetch.result else {
            return None;
        };
        let mut unused = Vec::new();
        for op in ops[ip + 1..at].iter().chain([again, fetch]) {
            let Operand::Tmp(tmp) = op.result else {
                return None;
            };
            if op.result != prop.result && !unused.contains(&tmp) {
                unused.push(tmp);
            }
        }
        Some(Self {
            key,
            isset,
            value,
            unused,
            hit: *labels.get(read + 2)?,
            missing: *labels.get(missing)?,
        })
    }

    fn emit(&self, a: &mut Assembler, abi: &ZvalAbi, base: Reg, slot: u32, tmp: u32) {
        let fallback = a.label();
        // No skipped instruction may own a live temporary. A missing key
        // never writes the destination, even if it aliases the first TMP.
        for &t in &self.unused {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
            a.b_cond(Cond::Ne, fallback);
        }
        a.slot_addr(ARG0, base, slot);
        emit_operand_ptr(a, self.key, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, self.value);
        let helper = if self.isset {
            super::abi::jit_guarded_dim::<true> as *const ()
        } else {
            super::abi::jit_guarded_dim::<false> as *const ()
        };
        a.call_abs(CALL_TMP, helper as usize);
        if base == MJ_SCR5 {
            a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
        }
        a.cbz(RET0, fallback);
        if tmp != self.value {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, self.hit);
        if tmp == self.value {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.b(self.missing);
        a.bind(fallback);
    }
}

/// Forward a non-null array element directly to the result of ?? or ??=.
/// The null edge enters the original fallback expression, which may have
/// arbitrary side effects. Keep both bytecode entries for independent entry,
/// unsupported offsets and non-array containers.
fn emit_coalesced_offset(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ops: &[Op],
    ip: usize,
    labels: &[Label],
    base: Reg,
    slot: u32,
) {
    let [dim, test, _, ..] = &ops[ip..] else {
        return;
    };
    let (Operand::Tmp(tmp), Operand::Tmp(dst)) = (dim.result, test.result) else {
        return;
    };
    if dim.code != Opcode::FetchDimIs
        || dim.ext != 0
        || !matches!(dim.op2, Operand::Cv(_) | Operand::Const(_))
        || test.code != Opcode::Coalesce
        || test.op1 != dim.result
        || test.jmp as usize <= ip + 1
        || test.jmp as usize >= labels.len()
    {
        return;
    }
    // Skipped temporaries must already be empty. The property path has
    // guarded its first slot as scalar, so clear it after a committed read.
    let property = match dim.op1 {
        Operand::Tmp(t) if t != dst => Some(t),
        Operand::Tmp(_) => return,
        _ => None,
    };
    let miss = a.label();
    if tmp != dst && property != Some(tmp) {
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, tmp, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Ne, miss);
    }
    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, miss);
    a.slot_addr(ARG0, base, slot);
    emit_operand_ptr(a, dim.op2, ARG1);
    a.slot_addr(ARG2, MJ_SLOTS, dst);
    a.call_abs(
        CALL_TMP,
        super::abi::jit_guarded_dim::<true> as *const () as usize,
    );
    if base == MJ_SCR5 {
        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
    }
    a.cbz(RET0, miss);
    if let Some(t) = property {
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
    a.cmp_imm(RET0, 1);
    a.b_cond(Cond::Eq, labels[test.jmp as usize]);
    if tmp == dst {
        emit_store_undef(a, abi, MJ_SLOTS, tmp);
    }
    a.b(labels[ip + 2]);
    a.bind(miss);
}

/// Borrow the guarded property through a callback-free read. The caller
/// has already checked the property temporary. Keep both original opcode
/// entries for misses, including uninitialized, hooked and reference reads.
fn emit_property_offset(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    ip: usize,
    base: Reg,
    slot: u32,
    labels: &[Label],
) {
    let [read, dim, _, ..] = &oa.ops[ip..] else {
        return;
    };
    let (Operand::Tmp(tmp), Operand::Tmp(dst)) = (read.result, dim.result) else {
        return;
    };
    if let Some(probe) = PropertyProbe::analyze(&oa.ops, ip, labels) {
        probe.emit(a, abi, base, slot, tmp);
        return;
    }
    if !matches!(dim.code, Opcode::FetchDimR | Opcode::FetchDimIs)
        || dim.op1 != read.result
        || dim.op2 == read.result
        || dim.ext != 0
    {
        return;
    }
    emit_coalesced_offset(a, abi, &oa.ops, ip + 1, labels, base, slot);
    let string = integer_offset_candidate(&oa.literals, dim.op2);
    // The existing property_dim lowering covers implicit array receivers.
    let array = base == MJ_SCR5 && matches!(dim.op2, Operand::Cv(_) | Operand::Const(_));
    if !string && !array {
        return;
    }
    let fallback = a.label();
    let hit = a.label();
    if dst != tmp {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, fallback);
    }
    a.ldrb_slot(MJ_SCR0, base, slot, MJ_SCR3);
    if array {
        let other = a.label();
        a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, other);
        a.slot_addr(ARG0, base, slot);
        emit_operand_ptr(a, dim.op2, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, dst);
        a.mov_imm64(ARG3, u64::from(dim.code == Opcode::FetchDimIs));
        a.call_abs(CALL_TMP, jit_fetch_dim_r as *const () as usize);
        a.cbnz(RET0, hit);
        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
        a.b(fallback);
        a.bind(other);
    }
    if string {
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, fallback);
        a.ldr_slot_payload(MJ_SCR2, base, slot, MJ_SCR3);
        emit_string_offset(a, abi, &oa.literals, dim.op2, dst, fallback);
    } else {
        a.b(fallback);
    }
    a.bind(hit);
    if tmp != dst {
        emit_store_undef(a, abi, MJ_SLOTS, tmp);
    }
    a.b(labels[ip + 2]);
    a.bind(fallback);
}

/// The resolver populates a line only after a declared, visible, unhooked
/// lookup. An exact class hit can reuse the offset, but the object, backing
/// store, borrow state and value must all be checked on every read.
fn emit_cached_property_read(
    a: &mut Assembler,
    abi: &ZvalAbi,
    receiver: u32,
    temporary: bool,
    site: *const super::abi::PropertyReadSite,
    loaded: Label,
) {
    use super::abi::{PROPERTY_READ_LINES, PropertyReadSite};
    const { assert!(PROPERTY_READ_LINES.is_power_of_two() && size_of::<[usize; 2]>() == 16) };
    let miss = a.label();
    let heap = a.label();
    let bounds = a.label();
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, receiver, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
    a.b_cond(Cond::Ne, miss);
    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, receiver, MJ_SCR3);
    if temporary {
        a.ldr(MJ_SCR1, MJ_SCR0, 0);
        a.cmp_imm(MJ_SCR1, 1);
        a.b_cond(Cond::Ls, miss);
    }
    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR1, MJ_SCR1, abi.ce_rc_id_off);
    a.and_mask(MJ_SCR2, MJ_SCR1, (PROPERTY_READ_LINES - 1) as u64, MJ_SCR3);
    let lines = site as usize + std::mem::offset_of!(PropertyReadSite, entries);
    a.mov_imm64(MJ_SCR5, lines as u64);
    a.add_lsl(MJ_SCR5, MJ_SCR5, MJ_SCR2, 4);
    a.ldp_slot(MJ_SCR2, MJ_SCR3, MJ_SCR5, 0, MJ_SCR4);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, miss);
    a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_flags_off);
    a.mov_imm64(MJ_SCR2, BLOCKED_OBJ_FLAGS as u64);
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, miss);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_props_borrow_off);
    a.cbnz(MJ_SCR1, miss);
    a.ldrb(MJ_SCR1, MJ_SCR0, abi.zobj_props_tag_off);
    a.cmp_w_imm(MJ_SCR1, 5);
    a.b_cond(Cond::Eq, heap);
    a.add_imm(MJ_SCR5, MJ_SCR0, abi.zobj_props_inline_off as u16);
    a.b(bounds);
    a.bind(heap);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_props_len_off);
    a.ldr(MJ_SCR5, MJ_SCR0, abi.zobj_props_ptr_off);
    a.bind(bounds);
    a.cmp(MJ_SCR3, MJ_SCR1);
    a.b_cond(Cond::Hs, miss);
    a.add_lsl(MJ_SCR5, MJ_SCR5, MJ_SCR3, 4);
    a.ldp_slot(RET0, RET1, MJ_SCR5, 0, MJ_SCR4);
    a.uxtb(MJ_SCR3, RET0);
    a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(miss));
    emit_retain_plain(a, abi, plain_tag_mask(abi));
    a.str(RET0, SP, OFF_SCRATCH_ZVAL);
    a.str(RET1, SP, OFF_SCRATCH_ZVAL + 8);
    a.b(loaded);
    a.bind(miss);
}

fn emit_resolve_cv_obj_props(
    a: &mut Assembler,
    abi: &ZvalAbi,
    obj_cv: u32,
    cached_ce: ClassId,
    slow: Label,
) {
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
    a.b_cond(Cond::Ne, slow);
    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR1, MJ_SCR1, abi.ce_rc_id_off);
    a.cmp_class(MJ_SCR1, cached_ce, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_flags_off);
    a.mov_imm64(MJ_SCR2, BLOCKED_OBJ_FLAGS as u64);
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_props_borrow_off);
    a.cbnz(MJ_SCR1, slow);
    a.str(MJ_SCR0, SP, OFF_CV_OBJ);
    a.ldrb(MJ_SCR1, MJ_SCR0, abi.zobj_props_tag_off);
    let lbl_heap = a.label();
    let lbl_done = a.label();
    a.cmp_w_imm(MJ_SCR1, 5);
    a.b_cond(Cond::Eq, lbl_heap);
    a.cbz_w(MJ_SCR1, slow);
    a.add_imm(MJ_SCR2, MJ_SCR0, abi.zobj_props_inline_off as u16);
    a.b(lbl_done);
    a.bind(lbl_heap);
    a.ldr(MJ_SCR2, MJ_SCR0, abi.zobj_props_ptr_off);
    a.bind(lbl_done);
    a.str(MJ_SCR2, SP, OFF_CV_PROPS);
}

fn emit_guard_obj_slot_writable(
    a: &mut Assembler,
    abi: &ZvalAbi,
    obj_reg: Reg,
    prop_slot: usize,
    slow: Label,
) {
    a.ldr_w(MJ_SCR0, obj_reg, abi.zobj_flags_off);
    let flag_mask = if prop_slot < 8 {
        BLOCKED_OBJ_FLAGS
    } else {
        BLOCKED_OBJ_FLAGS | oflags::HAS_OVERFLOW_SLOT_FLAGS
    };
    a.mov_imm64(MJ_SCR1, flag_mask as u64);
    a.tst_w(MJ_SCR0, MJ_SCR1);
    a.b_cond(Cond::Ne, slow);
    if prop_slot < 8 {
        a.ldr_w(MJ_SCR0, obj_reg, abi.zobj_slot_flags_off);
        a.mov_imm64(MJ_SCR1, 0xFu64 << (prop_slot * 4));
        a.tst_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, slow);
    }
}

fn emit_clone_defined_prop_to_slot(
    a: &mut Assembler,
    abi: &ZvalAbi,
    dst: u32,
    slow: Label,
    lbl_stub_clone: Label,
    this_prop: Option<usize>,
) {
    a.uxtb(MJ_SCR3, RET0);
    a.cmp_w_imm(MJ_SCR3, abi.tag_undef as u16);
    a.b_cond(Cond::Eq, slow);
    a.cmp_w_imm(MJ_SCR3, abi.tag_ref as u16);
    let done = a.label();
    if let Some(slot) = this_prop {
        let plain = a.label();
        a.b_cond(Cond::Ne, plain);
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        a.slot_addr(ARG1, MJ_SLOTS, dst);
        a.call_abs(
            CALL_TMP,
            super::abi::jit_read_array_reference as *const () as usize,
        );
        a.cbz(RET0, slow);
        a.b(done);
        a.bind(plain);
    } else {
        a.b_cond(Cond::Eq, slow);
    }
    let lbl_store = a.label();
    a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(lbl_store));
    a.bl(lbl_stub_clone);
    a.bind(lbl_store);
    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
    a.bind(done);
}

fn type_decl_fast_tag_mask(abi: &ZvalAbi, ty: &TypeDecl) -> u32 {
    let mut m = 0u32;
    if ty.mask & mask::NULL != 0 {
        m |= 1u32 << abi.tag_null;
    }
    if ty.mask & (mask::FALSE | mask::TRUE) == (mask::FALSE | mask::TRUE) {
        m |= 1u32 << abi.tag_bool;
    }
    if ty.mask & mask::LONG != 0 {
        m |= 1u32 << abi.tag_long;
    }
    if ty.mask & mask::DOUBLE != 0 {
        m |= 1u32 << abi.tag_double;
    }
    if ty.mask & mask::STRING != 0 {
        m |= 0xFFFFu32;
    }
    if ty.mask & (mask::ARRAY | mask::ITERABLE) != 0 {
        m |= 1u32 << abi.tag_arr;
    }
    if ty.mask & mask::OBJECT != 0 {
        m |= 1u32 << abi.tag_obj;
    }
    m
}

fn resolve_single_type_class_id(
    vm: &Vm<'_>,
    scope_id: Option<ClassId>,
    ty: &TypeDecl,
) -> Option<ClassId> {
    if ty.classes.is_empty() && ty.mask & mask::ITERABLE != 0 {
        return vm.classes.get(b"traversable".as_slice()).map(|c| c.id);
    }
    if ty.classes.len() != 1 {
        return None;
    }
    match &ty.classes[0] {
        crate::types::TypeClass::Name(cname) => {
            let b = cname.as_bytes();
            if b.eq_ignore_ascii_case(b"self") {
                scope_id
            } else if b.eq_ignore_ascii_case(b"static") {
                None
            } else {
                let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                vm.classes
                    .get(trimmed.to_ascii_lowercase().as_slice())
                    .map(|c| c.id)
            }
        }
        _ => None,
    }
}

/// The exact-class comparison has already loaded the receiver's class ID.
/// Both ways must miss before we walk the ancestry and replace the older line.
fn emit_subtype_check(
    a: &mut Assembler,
    abi: &ZvalAbi,
    payload: Reg,
    class: Reg,
    target: ClassId,
    pinned_tables: &mut PinnedTables,
) {
    use super::abi::{SubtypeCache, SubtypeLine, SubtypeSet};
    let Some(interface) = crate::class::query_class_by_id(target, ClassEntry::is_interface) else {
        a.mov(ARG0, payload);
        a.mov_imm64(ARG1, target as u64);
        a.call_abs(CALL_TMP, jit_instanceof_ce as *const () as usize);
        return;
    };
    let cache = SubtypeCache::default();
    let mask = cache.len() - 1;
    debug_assert!(cache.len().is_power_of_two());
    const { assert!(size_of::<SubtypeLine>() == 16 && size_of::<SubtypeSet>() == 32) };
    let table = pinned_tables.pin(cache);
    let done = a.label();
    a.and_mask(MJ_SCR3, class, mask as u64, MJ_SCR5);
    a.mov_imm64(MJ_SCR5, table as u64);
    #[cfg(target_arch = "aarch64")]
    a.add_lsl(MJ_SCR5, MJ_SCR5, MJ_SCR3, 5);
    #[cfg(target_arch = "x86_64")]
    {
        a.add(MJ_SCR3, MJ_SCR3, MJ_SCR3);
        a.add_lsl(MJ_SCR5, MJ_SCR5, MJ_SCR3, 4);
    }
    for way in 0..2 {
        a.ldp_slot(MJ_SCR3, RET0, MJ_SCR5, way, MJ_SCR0);
        a.cmp(MJ_SCR3, class);
        a.b_cond(Cond::Eq, done);
    }
    // RET1 can alias ARG2. Capture the payload before passing the cache line.
    a.add_imm(ARG0, payload, abi.zobj_rc_delta as u16);
    a.mov_imm64(ARG1, target as u64);
    a.mov(ARG2, MJ_SCR5);
    let check = if interface {
        super::abi::jit_subtype::<true> as *const ()
    } else {
        super::abi::jit_subtype::<false> as *const ()
    };
    a.call_abs(CALL_TMP, check as usize);
    a.bind(done);
}

/// MJ_SCR0 holds the tag of MJ_SLOTS[slot_idx]. Both the fast mask
/// and the object path reject Undef and Ref, including missing arguments.
fn emit_guard_loaded_type(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot_idx: u32,
    ty: &TypeDecl,
    (cached_ce, decl_ce): (u32, Option<ClassId>),
    slow: Label,
    pinned_tables: &mut PinnedTables,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    let tag_mask = type_decl_fast_tag_mask(abi, ty);
    let check_callable = ty.mask & mask::CALLABLE != 0;
    if cached_ce == 0 && decl_ce.is_none() && !check_callable {
        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, OutsideMask(slow));
    } else {
        let lbl_ok = a.label();
        if tag_mask != 0 {
            a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_ok));
        }
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot_idx, MJ_SCR3);
        if cached_ce != 0 || decl_ce.is_some() {
            a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
            a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
            if cached_ce != 0 {
                a.cmp_class(MJ_SCR2, cached_ce, MJ_SCR3);
                a.b_cond(Cond::Eq, lbl_ok);
            }
            if let Some(dce) = decl_ce {
                if cached_ce == 0 || dce != cached_ce {
                    a.cmp_class(MJ_SCR2, dce, MJ_SCR3);
                    a.b_cond(Cond::Eq, lbl_ok);
                }
                emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, dce, pinned_tables);
                a.cbnz(RET0, lbl_ok);
            }
        }
        if check_callable {
            a.ldr_slot_payload(ARG0, MJ_SLOTS, slot_idx, MJ_SCR3);
            a.add_imm(ARG0, ARG0, abi.zobj_rc_delta as u16);
            a.call_abs(CALL_TMP, jit_is_callable_obj as *const () as usize);
            a.cbnz(RET0, lbl_ok);
        }
        a.b(slow);
        a.bind(lbl_ok);
    }
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

fn emit_guard_static_return(
    a: &mut Assembler,
    abi: &ZvalAbi,
    mode: EmitMode,
    slot: u32,
    ty: &TypeDecl,
    slow: Label,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    let ok = a.label();
    let plain = type_decl_fast_tag_mask(abi, ty);
    if plain != 0 || mode.is_frameless() {
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
        if plain != 0 {
            a.branch_tag(MJ_SCR0, plain, MJ_SCR1, InMask(ok));
        }
    }
    if mode.is_frameless() {
        // An ordinary instance activation materializes with the receiver's
        // runtime class. Exact equality proves the return type. A different
        // class may still be a subclass, so leave that decision to the VM.
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, slow);
        a.cbz(MJ_THIS, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot, MJ_SCR3);
        a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
        a.ldr(MJ_SCR1, MJ_THIS, abi.zobj_ce_off);
        a.cmp(MJ_SCR2, MJ_SCR1);
        a.b_cond(Cond::Ne, slow);
    } else {
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);
        a.mov_imm64(ARG2, slot as u64);
        a.call_abs(CALL_TMP, jit_static_return_matches as *const () as usize);
        a.cbz(RET0, slow);
    }
    a.bind(ok);
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

#[allow(clippy::too_many_arguments)]
fn emit_guard_typed_operand(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    ty: &TypeDecl,
    (cached_ce, decl_ce): (u32, Option<ClassId>),
    slow: Label,
    pinned_tables: &mut PinnedTables,
) {
    match op {
        Operand::Cv(i) | Operand::Tmp(i) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, i, MJ_SCR3);
            emit_guard_loaded_type(a, abi, i, ty, (cached_ce, decl_ce), slow, pinned_tables);
        }
        Operand::Const(ci) => {
            let v = &literals[ci as usize];
            let ok = match v {
                Zval::Null => ty.mask & mask::NULL != 0,
                Zval::Bool(false) => ty.mask & mask::FALSE != 0,
                Zval::Bool(true) => ty.mask & mask::TRUE != 0,
                Zval::Long(_) => ty.mask & mask::LONG != 0,
                Zval::Double(_) => ty.mask & mask::DOUBLE != 0,
                Zval::Str(_) => ty.mask & mask::STRING != 0,
                Zval::Arr(_) => ty.mask & mask::ARRAY != 0,
                _ => false,
            };
            if !ok {
                a.b(slow);
            }
        }
        _ => a.b(slow),
    }
}

enum ReturnOperand {
    Plain(Operand, Option<u32>),
    Verified(Operand, Option<u32>),
}

fn emit_inline_return_operand(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    source: ReturnOperand,
    slow: Label,
    lbl_stub_clone: Label,
    lbl_exit_return: Label,
) {
    let (op, verified, untouched) = match source {
        ReturnOperand::Plain(op, untouched) => (op, false, untouched),
        ReturnOperand::Verified(op, untouched) => (op, true, untouched),
    };
    match op {
        Operand::Const(ci)
            if is_inline_literal_copyable(&literals[ci as usize])
                || matches!(literals[ci as usize], Zval::Arr(_)) =>
        {
            emit_read_owned_value(a, abi, literals, op, RET0, RET1, lbl_stub_clone);
        }
        Operand::Tmp(i) | Operand::Cv(i) => {
            a.ldp_slot(RET0, RET1, MJ_SLOTS, i, MJ_SCR3);
            let cv = matches!(op, Operand::Cv(_));
            if cv || !verified {
                a.uxtb(MJ_SCR3, RET0);
                if !verified {
                    emit_guard_return_tag(a, abi, None, slow);
                }
            }
            // A fused VerifyReturnType has already rejected Undef and Ref.
            // CV ownership still depends on the runtime tag.
            if cv {
                let clone = a.label();
                let store = a.label();
                let move_mask = abi.scalar_tag_mask | 0xFFFFu32;
                a.branch_tag(MJ_SCR3, move_mask, MJ_SCR4, OutsideMask(clone));
                emit_store_undef(a, abi, MJ_SLOTS, i);
                a.b(store);
                a.bind(clone);
                a.bl(lbl_stub_clone);
                a.bind(store);
            } else {
                emit_store_undef(a, abi, MJ_SLOTS, i);
            }
        }
        _ => {
            a.b(slow);
            return;
        }
    }
    load_out_ret(a, MJ_SCR3);
    a.stp(RET0, RET1, MJ_SCR3, 0);
    if let Some(untouched) = untouched {
        a.mov_imm64(MJ_SCR0, untouched as u64);
        a.str_w(
            MJ_SCR0,
            MJ_SCR3,
            std::mem::offset_of!(FramedReturn, untouched) as u32,
        );
    }
    a.b(lbl_exit_return);
}

fn emit_load_const_cloned(
    a: &mut Assembler,
    abi: &ZvalAbi,
    val: &Zval,
    dst0: Reg,
    dst1: Reg,
    lbl_stub_clone: Label,
) {
    let [w0, w1] = raw_zval_words(val);
    a.mov_imm64(dst0, w0);
    a.mov_imm64(dst1, w1);
    if !matches!(
        val,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ) {
        let tag = (w0 & 0xFF) as u8;
        if tag < abi.str_tag_limit && (tag & 4) != 0 {
            // Immortal/static string: zero rc traffic!
        } else if tag < abi.str_tag_limit || tag == abi.tag_arr {
            a.ldr(MJ_SCR3, dst1, 0);
            a.add_imm(MJ_SCR3, MJ_SCR3, 1);
            a.str(MJ_SCR3, dst1, 0);
        } else {
            debug_assert!(dst0 == RET0 && dst1 == RET1);
            a.bl(lbl_stub_clone);
        }
    }
}

enum TagBranch {
    InMask(Label),
    OutsideMask(Label),
}
use TagBranch::{InMask, OutsideMask};

impl Assembler {
    /// Test a Zval tag against a compile-time mask. Preserve the tag for
    /// subsequent class and ownership checks. Only scratch may be overwritten.
    fn branch_tag(&mut self, tag: Reg, mask: u32, scratch: Reg, branch: TagBranch) {
        debug_assert!(tag != scratch);
        let first = mask.trailing_zeros();
        let width = mask.count_ones();
        // Plain values commonly fill a prefix of the tag space except for
        // Undef. Compare both bounds without loading and shifting a bitmap.
        #[cfg(target_arch = "aarch64")]
        if width > 1 && first == 0 && width + 1 == 32 - mask.leading_zeros() {
            self.cmp_tag_except(tag, (width + 1) as u16, mask.trailing_ones());
            match branch {
                InMask(target) => self.b_cond(Cond::Ne, target),
                OutsideMask(target) => self.b_cond(Cond::Eq, target),
            }
            return;
        }
        let cond = if width == 1 {
            self.cmp_w_imm(tag, first as u16);
            Cond::Eq
        } else if width > 0 && first + width == 32 - mask.leading_zeros() {
            // For a contiguous run, unsigned (tag - first) < width also
            // rejects tags below first by underflow. Derive bounds from
            // the probed ABI rather than assuming any particular tag order.
            let offset = if first == 0 {
                tag
            } else {
                self.sub_imm(scratch, tag, first as u16);
                scratch
            };
            self.cmp_w_imm(offset, width as u16);
            Cond::Lo
        } else {
            self.mov_imm64(scratch, mask as u64);
            match branch {
                InMask(target) => self.test_bit_nonzero(scratch, tag, target),
                OutsideMask(target) => self.test_bit_zero(scratch, tag, target),
            }
            return;
        };
        match branch {
            InMask(target) => self.b_cond(cond, target),
            OutsideMask(target) => self.b_cond(cond.invert(), target),
        }
    }
}

// A declared return mask only contains defined, non-reference tags.
fn emit_guard_return_tag(a: &mut Assembler, abi: &ZvalAbi, required: Option<u32>, slow: Label) {
    if let Some(mask) = required {
        a.branch_tag(MJ_SCR3, mask, MJ_SCR4, OutsideMask(slow));
    } else {
        a.cmp_w_imm(MJ_SCR3, abi.tag_undef as u16);
        a.b_cond(Cond::Eq, slow);
        a.cmp_w_imm(MJ_SCR3, abi.tag_ref as u16);
        a.b_cond(Cond::Eq, slow);
    }
}

/// Same arguments and status as jit_assign_ref_slot. A scalar replacement
/// cannot allocate or queue a destructor. Keep the original arguments live
/// until every guard passes so the bridge can handle all other writes.
#[cfg(target_arch = "aarch64")]
fn emit_scalar_ref_store(a: &mut Assembler, abi: &ZvalAbi, vm: &Vm<'_>) {
    let fallback = a.label();
    if abi.zref_fast_layout
        && let Some((borrow, len)) = abi.zref_sources
    {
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
    }
    a.bind(fallback);
    a.tail_call_abs(jit_assign_ref_slot as *const () as usize);
}

/// An identity cast owns a copy of a local, but can consume a temporary
/// in place. The ordinary cast handles conversions, references and NaNs.
/// A speculative string copy must still observe earlier allocation failures.
fn emit_identity_cast(
    a: &mut Assembler,
    source: Operand,
    kind: u32,
    dst: u32,
    speculative: Option<&Vm<'_>>,
    done: Label,
    clone: Label,
) {
    use crate::compile::expr::{CAST_ARRAY, CAST_BOOL, CAST_LONG, CAST_STRING};
    let (Operand::Cv(slot) | Operand::Tmp(slot)) = source else {
        return;
    };
    let abi = ZvalAbi::get();
    let (tag, miss) = match kind {
        CAST_STRING => (abi.str_tag_limit, Cond::Hs),
        CAST_ARRAY => (abi.tag_arr, Cond::Ne),
        CAST_LONG => (abi.tag_long, Cond::Ne),
        CAST_BOOL => (abi.tag_bool, Cond::Ne),
        _ => return,
    };
    let convert = a.label();
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, tag as u16);
    a.b_cond(miss, convert);
    let owned = matches!(kind, CAST_STRING | CAST_ARRAY);
    if owned && let Some(vm) = speculative {
        a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
        a.ldrb(MJ_SCR0, MJ_SCR0, 0);
        a.cbnz_w(MJ_SCR0, convert);
    }
    if slot != dst {
        a.ldp_slot(RET0, RET1, MJ_SLOTS, slot, MJ_SCR3);
        if matches!(source, Operand::Tmp(_)) {
            emit_store_undef(a, abi, MJ_SLOTS, slot);
        } else if owned {
            a.bl(clone);
        }
        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
    }
    a.b(done);
    a.bind(convert);
}

fn emit_guard_scalar_slot(a: &mut Assembler, abi: &ZvalAbi, base: Reg, slot_idx: u32, slow: Label) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    a.ldrb_slot(MJ_SCR0, base, slot_idx, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, OutsideMask(slow));
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

fn emit_guard_safe_overwrite_or_str(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    slow: Label,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    // Allow Undef/Null/Bool/Long/Double/Str/Arr/Obj (all < 32); reject Ref/Indirect/Res/Enum/Lazy.
    a.ldrb_slot(MJ_SCR0, base, slot_idx, MJ_SCR3);
    let safe_mask = abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
    a.branch_tag(MJ_SCR0, safe_mask, MJ_SCR1, OutsideMask(slow));
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

/// Overwrite `base[slot_idx]` with the owned new `Zval` in `(RET0, RET1)`, then
/// drop the previous value via `lbl_stub_drop`. If a destructor was queued/threw,
/// branches to `dtor_exit` (at `next_ip`, with the new value already installed).
fn emit_overwrite_slot_and_drop(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    lbl_stub_drop: Label,
    dtor_exit: Label,
) {
    // Keep the incoming pair in RET0/RET1 until the store. On AArch64
    // they alias ARG0/ARG1, so stage the old owner in separate registers
    // and prepare drop arguments only on the non-scalar path.
    debug_assert!(matches!(base, MJ_SLOTS | MJ_THIS_PROPS | MJ_SCR5));
    a.ldp_slot(MJ_SCR3, MJ_SCR4, base, slot_idx, MJ_SCR1);
    a.stp_slot(RET0, RET1, base, slot_idx, MJ_SCR1);
    let lbl_done = a.label();
    a.uxtb(MJ_SCR0, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
    a.mov(ARG0, MJ_SCR3);
    a.mov(ARG1, MJ_SCR4);
    a.bl(lbl_stub_drop);
    a.cbnz(RET0, dtor_exit);
    a.bind(lbl_done);
}

fn emit_drop_slot_already_guarded(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    lbl_stub_drop: Label,
) {
    let lbl_done = a.label();
    a.ldrb_slot(MJ_SCR0, base, slot_idx, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
    a.ldp_slot(ARG0, ARG1, base, slot_idx, MJ_SCR3);
    a.bl(lbl_stub_drop);
    a.bind(lbl_done);
}

fn emit_check_and_drop_slot_safe(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    slow: Label,
    lbl_stub_drop: Label,
) {
    emit_guard_safe_overwrite_or_str(a, abi, base, slot_idx, slow);
    emit_drop_slot_already_guarded(a, abi, base, slot_idx, lbl_stub_drop);
}

fn emit_consume_two_tmps(
    a: &mut Assembler,
    abi: &ZvalAbi,
    op1: Operand,
    op2: Operand,
    lbl_stub_drop: Label,
) {
    if let Operand::Tmp(t) = op1 {
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
    if let Operand::Tmp(t) = op2
        && op2 != op1
    {
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
}

fn plain_tag_mask(abi: &ZvalAbi) -> u32 {
    (abi.scalar_tag_mask & !(1u32 << abi.tag_undef))
        | 0xFFFFu32
        | (1u32 << abi.tag_arr)
        | (1u32 << abi.tag_obj)
}

fn emit_guard_plain_value(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    slow: Label,
) {
    match op {
        Operand::Const(ci) => {
            let v = &literals[ci as usize];
            if matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
                a.b(slow);
            }
        }
        Operand::Cv(i) | Operand::Tmp(i) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, i, MJ_SCR3);
            a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
        }
        _ => a.b(slow),
    }
}

fn emit_clone_slot(a: &mut Assembler, abi: &ZvalAbi, base: Reg, i: u32, lbl_stub_clone: Label) {
    a.ldp_slot(RET0, RET1, base, i, MJ_SCR3);
    let lbl_done = a.label();
    a.uxtb(MJ_SCR3, RET0);
    a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(lbl_done));
    a.bl(lbl_stub_clone);
    a.bind(lbl_done);
}

fn emit_read_owned_value(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    dst0: Reg,
    dst1: Reg,
    lbl_stub_clone: Label,
) {
    debug_assert!(dst0 == RET0 && dst1 == RET1);
    match op {
        Operand::Tmp(i) => {
            a.ldp_slot(RET0, RET1, MJ_SLOTS, i, MJ_SCR3);
            emit_store_undef(a, abi, MJ_SLOTS, i);
        }
        Operand::Cv(i) => emit_clone_slot(a, abi, MJ_SLOTS, i, lbl_stub_clone),
        Operand::Const(i) => {
            let lit = &literals[i as usize];
            if is_inline_literal_copyable(lit) {
                emit_load_const_cloned(a, abi, lit, RET0, RET1, lbl_stub_clone);
            } else {
                load_lits(a, MJ_SCR3);
                a.ldp_slot(RET0, RET1, MJ_SCR3, i, MJ_SCR4);
                a.bl(lbl_stub_clone);
            }
        }
        _ => unreachable!(),
    }
}

/// Ordinary comparisons consume both temporaries, while CASE retains the
/// subject. Route to the caller's cleanup only after both inputs are known
/// to be numbers or both are strings.
fn emit_loose_comparison(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: &Op,
    yes: Label,
    no: Label,
    slow: Label,
) {
    let (cond, kind) = match op.code {
        Opcode::IsSmaller => (Cond::Lt, 0),
        Opcode::IsSmallerOrEqual => (Cond::Le, 1),
        Opcode::IsEqual | Opcode::Case => (Cond::Eq, 2),
        Opcode::IsNotEqual => (Cond::Ne, 3),
        _ => unreachable!(),
    };
    // A literal without digits cannot be numeric. Once the other
    // operand is known to be a string, equality is byte equality.
    if matches!(op.code, Opcode::IsEqual | Opcode::IsNotEqual | Opcode::Case)
        && let (Operand::Const(i), other) | (other, Operand::Const(i)) = (op.op1, op.op2)
        && let Zval::Str(s) = &literals[i as usize]
        && !s.as_bytes().iter().any(u8::is_ascii_digit)
    {
        emit_load_operand_tag(a, literals, other, MJ_SCR0, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, slow);
        let (eq, ne) = if op.code == Opcode::IsNotEqual {
            (no, yes)
        } else {
            (yes, no)
        };
        emit_strict_identity(a, abi, literals, op.op1, op.op2, eq, ne, slow);
        return;
    }
    let can_be_long = |v| match v {
        Operand::Const(i) => matches!(literals[i as usize], Zval::Long(_)),
        _ => true,
    };
    if can_be_long(op.op1) && can_be_long(op.op2) {
        let fallback = a.label();
        emit_load_long_or_slow(a, abi, literals, op.op1, MJ_SCR0, MJ_SCR3, fallback);
        emit_load_long_or_slow(a, abi, literals, op.op2, MJ_SCR1, MJ_SCR3, fallback);
        a.cmp(MJ_SCR0, MJ_SCR1);
        a.b_cond(cond, yes);
        a.b(no);
        a.bind(fallback);
    }
    emit_operand_ptr(a, op.op1, ARG0);
    emit_operand_ptr(a, op.op2, ARG1);
    a.mov_imm64(ARG2, kind);
    a.call_abs(CALL_TMP, jit_scalar_cmp as *const () as usize);
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, slow);
    a.cbnz(RET0, yes);
    a.b(no);
}

fn emit_final_arithmetic(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    args: &[VirtualArg],
    lbl_abort: Label,
) {
    if let Some(&VirtualArg::Arithmetic { code, lhs, rhs }) = args.last() {
        emit_integer_argument(a, abi, literals, code, lhs, rhs, lbl_abort);
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_INT_ARG as i32);
    }
}

/// PHP arithmetic converts booleans to 0 or 1. Keep strict comparisons,
/// indexing, other conversions and overflowing results on their own paths.
fn emit_integer_argument(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    code: Opcode,
    lhs: Operand,
    rhs: Operand,
    slow: Label,
) {
    for (op, dst) in [(lhs, MJ_SCR0), (rhs, MJ_SCR1)] {
        match op {
            Operand::Const(i) if let Zval::Bool(b) = literals[i as usize] => {
                a.mov_imm64(dst, u64::from(b));
            }
            Operand::Cv(i) | Operand::Tmp(i) => {
                let integer = a.label();
                let done = a.label();
                a.ldrb_slot(MJ_SCR3, MJ_SLOTS, i, MJ_SCR4);
                a.cmp_w_imm(MJ_SCR3, abi.tag_long as u16);
                a.b_cond(Cond::Eq, integer);
                a.cmp_w_imm(MJ_SCR3, abi.tag_bool as u16);
                a.b_cond(Cond::Ne, slow);
                a.slot_addr(MJ_SCR3, MJ_SLOTS, i);
                a.ldrb(dst, MJ_SCR3, abi.bool_byte_offset);
                a.b(done);
                a.bind(integer);
                a.ldr_slot_payload(dst, MJ_SLOTS, i, MJ_SCR4);
                a.bind(done);
            }
            _ => emit_load_long_or_slow(a, abi, literals, op, dst, MJ_SCR3, slow),
        }
    }
    match code {
        Opcode::Add | Opcode::Sub => {
            if code == Opcode::Add {
                a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            } else {
                a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            }
            a.b_cond(Cond::Vs, slow);
        }
        Opcode::Mul => a.mul_checked(MJ_SCR2, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SCR5, slow),
        Opcode::Mod => {
            a.smod_checked(MJ_SCR0, MJ_SCR0, MJ_SCR1, MJ_SCR2, slow);
            a.mov(MJ_SCR2, MJ_SCR0);
        }
        _ => unreachable!(),
    }
}

fn emit_load_long_or_slow(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    dst: Reg,
    tmp: Reg,
    slow: Label,
) {
    match op {
        Operand::Const(i) => {
            if let Zval::Long(n) = literals[i as usize] {
                a.mov_imm64(dst, n as u64);
            } else {
                a.b(slow);
            }
        }
        Operand::Cv(i) | Operand::Tmp(i) => {
            a.ldrb_slot(tmp, MJ_SLOTS, i, MJ_SCR4);
            a.cmp_w_imm(tmp, abi.tag_long as u16);
            a.b_cond(Cond::Ne, slow);
            a.ldr_slot_payload(dst, MJ_SLOTS, i, MJ_SCR4);
        }
        _ => a.b(slow),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_truth_branch(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    lbl_true: Label,
    lbl_false: Label,
    slow: Label,
    lbl_stub_drop: Label,
) {
    if let Operand::Const(ci) = op {
        let truth = match &literals[ci as usize] {
            Zval::Null => Some(false),
            Zval::Bool(b) => Some(*b),
            Zval::Long(n) => Some(*n != 0),
            Zval::Double(f) if f.is_finite() => Some(*f != 0.0),
            Zval::Str(s) => Some(!s.is_empty() && s.as_bytes() != b"0"),
            _ => None,
        };
        match truth {
            Some(true) => a.b(lbl_true),
            Some(false) => a.b(lbl_false),
            None => a.b(slow),
        }
        return;
    }

    let (slot, drop_tmp) = match op {
        Operand::Cv(i) => (i, None),
        Operand::Tmp(i) => (i, Some(lbl_stub_drop)),
        _ => {
            a.b(slow);
            return;
        }
    };
    emit_slot_truth_branch(a, abi, slot, drop_tmp, lbl_true, lbl_false, slow);
}

/// A borrowed test leaves the slot intact on both edges. A consuming test
/// releases the temporary once its truth value is known.
fn emit_slot_truth_branch(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot_idx: u32,
    drop_tmp: Option<Label>,
    lbl_true: Label,
    lbl_false: Label,
    slow: Label,
) {
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot_idx, MJ_SCR3);

    let lbl_not_bool = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.tag_bool as u16);
    a.b_cond(Cond::Ne, lbl_not_bool);
    a.slot_addr(MJ_SCR1, MJ_SLOTS, slot_idx);
    a.ldrb(MJ_SCR2, MJ_SCR1, abi.bool_byte_offset);
    if drop_tmp.is_some() {
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.cbnz_w(MJ_SCR2, lbl_true);
    a.b(lbl_false);

    a.bind(lbl_not_bool);
    #[cfg(target_arch = "aarch64")]
    {
        let stubs = a.truth_stubs.expect("method truth stubs");
        a.slot_addr(ARG0, MJ_SLOTS, slot_idx);
        a.call_abs(CALL_TMP, stubs[usize::from(drop_tmp.is_some())]);
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Hi, slow);
        a.b_cond(Cond::Eq, lbl_true);
        a.b(lbl_false);
    }
    #[cfg(target_arch = "x86_64")]
    emit_non_bool_truth_branch(a, abi, slot_idx, drop_tmp, lbl_true, lbl_false, slow);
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
    // The shared stub reserves its own scratch word above the saved pair.
    #[cfg(target_arch = "aarch64")]
    const SCRATCH: u32 = 16;
    #[cfg(target_arch = "x86_64")]
    const SCRATCH: u32 = OFF_SCRATCH_ZVAL;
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
    a.mov(ARG0, MJ_SCR1);
    a.mov(ARG1, MJ_SCR2);
    a.call_abs(CALL_TMP, jit_str_len1_truthy as *const () as usize);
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
    a.call_abs(CALL_TMP, jit_arr_is_nonempty as *const () as usize);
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
    // User classes never have custom `(bool)` cast handlers and are always truthy.
    a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
    a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_flags_off);
    a.mov_imm64(MJ_SCR3, cflags::INTERNAL as u64);
    a.tst_w(MJ_SCR2, MJ_SCR3);
    a.b_cond(Cond::Ne, slow);
    if let Some(lbl_stub_drop) = drop_tmp {
        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, slot_idx, MJ_SCR3);
        a.bl(lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.b(lbl_true);
}

/// Both headers (SCR1, SCR3) have at least SCR4 bytes. Leave the original
/// operands intact on fallthrough for transferred buffers and long inputs.
#[cfg(target_arch = "aarch64")]
fn emit_inline_bytes(a: &mut Assembler, equal: Label, different: Label) {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    let fallback = a.label();
    a.cmp_w_imm(MJ_SCR4, 64);
    a.b_cond(Cond::Hi, fallback);
    for header in [MJ_SCR1, MJ_SCR3] {
        a.ldrb(
            MJ_SCR5,
            header,
            std::mem::offset_of!(PhpStringHeader, bin) as u32,
        );
        a.cmp_w_imm(MJ_SCR5, BUFFER_BIN as u16);
        a.b_cond(Cond::Eq, fallback);
    }
    a.add_imm(ARG2, MJ_SCR1, HEADER_SIZE as u16);
    a.add_imm(ARG3, MJ_SCR3, HEADER_SIZE as u16);
    a.mov(ARG4, MJ_SCR4);
    a.cmp_bytes();
    a.b_cond(Cond::Eq, equal);
    a.b(different);
    a.bind(fallback);
}

/// Borrow both operands until the surrounding builtin span consumes its
/// temporaries. Non-string arguments still require PHP argument handling.
#[cfg(target_arch = "aarch64")]
fn emit_string_prefix(a: &mut Assembler, abi: &ZvalAbi, abort: Label) -> Label {
    let yes = a.label();
    let no = a.label();
    let done = a.label();
    let fallback = a.label();
    for (arg, header) in [(ARG0, MJ_SCR1), (ARG1, MJ_SCR3)] {
        a.ldrb(MJ_SCR0, arg, 0);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, abort);
        a.ldr(header, arg, 8);
    }
    a.ldr_w(MJ_SCR4, MJ_SCR3, 16);
    a.ldr_w(MJ_SCR5, MJ_SCR1, 16);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Hi, no);
    emit_inline_bytes(a, yes, no);
    a.b(fallback);
    a.bind(yes);
    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_true);
    a.b(done);
    a.bind(no);
    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_false);
    a.b(done);
    a.bind(fallback);
    done
}

/// Compare an already length-checked string in SCR0/SCR1 with a literal.
/// The op array owns the string for the lifetime of the compiled code.
fn emit_string_literal_eq(a: &mut Assembler, literal: &Zval, equal: Label) {
    let [tag, ptr] = raw_zval_words(literal);
    a.mov_imm64(MJ_SCR3, ptr);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, equal);
    #[cfg(target_arch = "aarch64")]
    let different = {
        let different = a.label();
        let Zval::Str(text) = literal else {
            unreachable!()
        };
        if let [byte] = text.as_bytes() {
            use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
            let fallback = a.label();
            a.ldrb(
                MJ_SCR4,
                MJ_SCR1,
                std::mem::offset_of!(PhpStringHeader, bin) as u32,
            );
            a.cmp_w_imm(MJ_SCR4, BUFFER_BIN as u16);
            a.b_cond(Cond::Eq, fallback);
            a.ldrb(MJ_SCR4, MJ_SCR1, HEADER_SIZE as u32);
            a.cmp_w_imm(MJ_SCR4, u16::from(*byte));
            a.b_cond(Cond::Eq, equal);
            a.b(different);
            a.bind(fallback);
        } else if text.len() <= 64 {
            a.mov_imm64(MJ_SCR4, text.len() as u64);
            emit_inline_bytes(a, equal, different);
        }
        different
    };
    a.mov(ARG0, MJ_SCR0);
    a.mov(ARG1, MJ_SCR1);
    a.mov_imm64(ARG2, tag);
    a.mov(ARG3, MJ_SCR3);
    a.call_abs(CALL_TMP, jit_str_eq_raw as *const () as usize);
    a.cbnz(RET0, equal);
    #[cfg(target_arch = "aarch64")]
    a.bind(different);
}

/// A literal fixes the only tag that can match. Keep the dynamic operand
/// borrowed; its caller still owns any temporary cleanup on both edges.
fn emit_literal_identity(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot: u32,
    literal: &Zval,
    equal: Label,
    different: Label,
    slow: Label,
) -> bool {
    if !matches!(
        literal,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Str(_)
    ) {
        return false;
    }
    a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, slot, MJ_SCR4);
    a.uxtb(MJ_SCR3, MJ_SCR0);
    emit_guard_return_tag(a, abi, None, slow);
    match literal {
        Zval::Null => a.cmp_w_imm(MJ_SCR3, abi.tag_null as u16),
        Zval::Bool(value) => {
            a.cmp_w_imm(MJ_SCR3, abi.tag_bool as u16);
            a.b_cond(Cond::Ne, different);
            a.slot_addr(MJ_SCR4, MJ_SLOTS, slot);
            a.ldrb(MJ_SCR3, MJ_SCR4, abi.bool_byte_offset);
            a.cmp_w_imm(MJ_SCR3, u16::from(*value));
        }
        Zval::Long(value) => {
            a.cmp_w_imm(MJ_SCR3, abi.tag_long as u16);
            a.b_cond(Cond::Ne, different);
            a.mov_imm64(MJ_SCR4, *value as u64);
            a.cmp(MJ_SCR1, MJ_SCR4);
        }
        Zval::Str(text) => {
            a.cmp_w_imm(MJ_SCR3, abi.str_tag_limit as u16);
            a.b_cond(Cond::Hs, different);
            a.ldr_w(MJ_SCR4, MJ_SCR1, 16);
            a.mov_imm64(MJ_SCR5, text.len() as u64);
            a.cmp_w(MJ_SCR4, MJ_SCR5);
            if !text.is_empty() {
                a.b_cond(Cond::Ne, different);
                emit_string_literal_eq(a, literal, equal);
                a.b(different);
                return true;
            }
        }
        _ => unreachable!(),
    }
    a.b_cond(Cond::Eq, equal);
    a.b(different);
    true
}

/// For a small, validated strict string dispatch site, test the subject
/// once and share length checks. Equal-length arms stay in source order.
/// Frameless methods can jump directly to each arm without an IP table.
fn emit_string_match(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    ip: usize,
    targets: &[bool],
    labels: &[Label],
    slow_sites: &mut Vec<SlowSite>,
) -> Option<usize> {
    let subject = oa.ops[ip].op1;
    let (Operand::Cv(slot) | Operand::Tmp(slot)) = subject else {
        return None;
    };
    let mut end = ip;
    let mut arms = Vec::new();
    while let Some(case) = oa.ops.get(end)
        && case.code == Opcode::CaseStrict
    {
        // CaseDispatch already proved the common subject, JmpNz pairs and
        // forward targets. Bound the size of the emitted comparison chain.
        if arms.len() == 16 || case.result == subject {
            return None;
        }
        let Operand::Const(index) = case.op2 else {
            return None;
        };
        let literal @ Zval::Str(text) = oa.literals.get(index as usize)? else {
            return None;
        };
        arms.push((text.len(), literal, labels[oa.ops[end + 1].jmp as usize]));
        end += 2;
    }
    let &miss = labels.get(end)?;
    if targets[ip + 1..end].contains(&true) {
        return None;
    }
    arms.sort_by_key(|&(len, _, _)| len);
    let slow = make_slow(a, slow_sites, ip, ip + 1);
    a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, slot, MJ_SCR4);
    a.uxtb(MJ_SCR3, MJ_SCR0);
    emit_guard_return_tag(a, abi, None, slow);
    a.cmp_w_imm(MJ_SCR3, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, miss);
    a.ldr_w(MJ_SCR4, MJ_SCR1, 16);
    for group in arms.chunk_by(|x, y| x.0 == y.0) {
        let next = a.label();
        a.mov_imm64(MJ_SCR5, group[0].0 as u64);
        a.cmp_w(MJ_SCR4, MJ_SCR5);
        a.b_cond(Cond::Ne, next);
        for (i, &(_, literal, hit)) in group.iter().enumerate() {
            if i != 0 {
                // The previous byte comparison may have clobbered the pair.
                a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, slot, MJ_SCR4);
            }
            emit_string_literal_eq(a, literal, hit);
        }
        a.b(miss);
        a.bind(next);
    }
    Some(end)
}

#[allow(clippy::too_many_arguments)]
fn emit_strict_identity(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op1: Operand,
    op2: Operand,
    lbl_eq: Label,
    lbl_ne: Label,
    slow: Label,
) {
    if let (Operand::Cv(slot) | Operand::Tmp(slot), Operand::Const(index))
    | (Operand::Const(index), Operand::Cv(slot) | Operand::Tmp(slot)) = (op1, op2)
        && emit_literal_identity(
            a,
            abi,
            slot,
            &literals[index as usize],
            lbl_eq,
            lbl_ne,
            slow,
        )
    {
        return;
    }
    match op1 {
        Operand::Cv(i) | Operand::Tmp(i) => a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, i, MJ_SCR4),
        Operand::Const(i) => {
            let [w0, w1] = raw_zval_words(&literals[i as usize]);
            a.mov_imm64(MJ_SCR0, w0);
            a.mov_imm64(MJ_SCR1, w1);
        }
        _ => {
            a.b(slow);
            return;
        }
    }
    match op2 {
        Operand::Cv(i) | Operand::Tmp(i) => a.ldp_slot(MJ_SCR2, MJ_SCR3, MJ_SLOTS, i, MJ_SCR4),
        Operand::Const(i) => {
            let [w0, w1] = raw_zval_words(&literals[i as usize]);
            a.mov_imm64(MJ_SCR2, w0);
            a.mov_imm64(MJ_SCR3, w1);
        }
        _ => {
            a.b(slow);
            return;
        }
    }

    a.uxtb(MJ_SCR5, MJ_SCR2);
    a.uxtb(MJ_SCR4, MJ_SCR0);

    let ref_pair = matches!((op1, op2), (Operand::Cv(_), Operand::Cv(_))).then(|| a.label());
    for tag in [MJ_SCR4, MJ_SCR5] {
        a.cmp_w_imm(tag, abi.tag_undef as u16);
        a.b_cond(Cond::Eq, slow);
        a.cmp_w_imm(tag, abi.tag_ref as u16);
        a.b_cond(Cond::Eq, ref_pair.unwrap_or(slow));
    }

    let lbl_op1_not_str = a.label();
    a.cmp_w_imm(MJ_SCR4, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, lbl_op1_not_str);
    a.cmp_w_imm(MJ_SCR5, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, lbl_ne);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, lbl_eq);
    a.ldr_w(MJ_SCR4, MJ_SCR1, 16);
    a.ldr_w(MJ_SCR5, MJ_SCR3, 16);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Ne, lbl_ne);
    #[cfg(target_arch = "aarch64")]
    emit_inline_bytes(a, lbl_eq, lbl_ne);
    a.mov(ARG0, MJ_SCR0);
    a.mov(ARG1, MJ_SCR1);
    a.mov(ARG2, MJ_SCR2);
    a.mov(ARG3, MJ_SCR3);
    a.call_abs(CALL_TMP, jit_str_eq_raw as *const () as usize);
    a.cbnz(RET0, lbl_eq);
    a.b(lbl_ne);

    a.bind(lbl_op1_not_str);
    a.cmp_w_imm(MJ_SCR5, abi.str_tag_limit as u16);
    a.b_cond(Cond::Lo, lbl_ne);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Ne, lbl_ne);

    a.cmp_w_imm(MJ_SCR4, abi.tag_null as u16);
    a.b_cond(Cond::Eq, lbl_eq);
    let lbl_not_long = a.label();
    a.cmp_w_imm(MJ_SCR4, abi.tag_long as u16);
    a.b_cond(Cond::Ne, lbl_not_long);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, lbl_eq);
    a.b(lbl_ne);

    a.bind(lbl_not_long);
    let lbl_not_bool = a.label();
    a.cmp_w_imm(MJ_SCR4, abi.tag_bool as u16);
    a.b_cond(Cond::Ne, lbl_not_bool);
    let shift = ((abi.bool_byte_offset % 8) * 8) as u8;
    let (r_a, r_b) = if abi.bool_byte_offset < 8 {
        (MJ_SCR0, MJ_SCR2)
    } else {
        (MJ_SCR1, MJ_SCR3)
    };
    if shift > 0 {
        a.lsr_imm(MJ_SCR4, r_a, shift);
        a.lsr_imm(MJ_SCR5, r_b, shift);
    } else {
        a.mov(MJ_SCR4, r_a);
        a.mov(MJ_SCR5, r_b);
    }
    a.mov_imm64(MJ_SCR0, 1);
    a.and(MJ_SCR4, MJ_SCR4, MJ_SCR0);
    a.and(MJ_SCR5, MJ_SCR5, MJ_SCR0);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Eq, lbl_eq);
    a.b(lbl_ne);

    a.bind(lbl_not_bool);
    a.cmp_w_imm(MJ_SCR4, abi.tag_obj as u16);
    let not_object = a.label();
    a.b_cond(Cond::Ne, not_object);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, lbl_eq);
    a.b(lbl_ne);

    a.bind(not_object);
    a.cmp_w_imm(MJ_SCR4, abi.tag_arr as u16);
    a.b_cond(Cond::Ne, slow);
    emit_operand_ptr(a, op1, ARG0);
    emit_operand_ptr(a, op2, ARG1);
    a.call_abs(
        CALL_TMP,
        super::abi::jit_array_identity as *const () as usize,
    );
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, slow);
    a.cbnz(RET0, lbl_eq);
    a.b(lbl_ne);

    if let Some(label) = ref_pair {
        a.bind(label);
        emit_operand_ptr(a, op1, ARG0);
        emit_operand_ptr(a, op2, ARG1);
        a.call_abs(CALL_TMP, jit_identical_longs as *const () as usize);
        a.cmp_imm(RET0, 2);
        a.b_cond(Cond::Eq, slow);
        a.cbnz(RET0, lbl_eq);
        a.b(lbl_ne);
    }
}

fn typecheck_fast_tag_mask(abi: &ZvalAbi, ext: u32) -> Option<u32> {
    let bool_bits = ext & (mask::FALSE | mask::TRUE);
    if bool_bits != 0 && bool_bits != (mask::FALSE | mask::TRUE) {
        return None;
    }
    let mut m = 0u32;
    if ext & mask::NULL != 0 {
        m |= 1u32 << abi.tag_null;
    }
    if bool_bits != 0 {
        m |= 1u32 << abi.tag_bool;
    }
    if ext & mask::LONG != 0 {
        m |= 1u32 << abi.tag_long;
    }
    if ext & mask::DOUBLE != 0 {
        m |= 1u32 << abi.tag_double;
    }
    if ext & mask::STRING != 0 {
        m |= 0xFFFFu32;
    }
    if ext & mask::ARRAY != 0 {
        m |= 1u32 << abi.tag_arr;
    }
    if ext & mask::OBJECT != 0 {
        m |= 1u32 << abi.tag_obj;
    }
    Some(m)
}

fn type_mask_to_tag_mask(abi: &ZvalAbi, ty_mask: u32) -> u32 {
    if ty_mask == 0 {
        return 0;
    }
    let mut m = 0u32;
    if ty_mask & mask::NULL != 0 {
        m |= 1u32 << abi.tag_null;
    }
    if ty_mask & (mask::FALSE | mask::TRUE) == (mask::FALSE | mask::TRUE) {
        m |= 1u32 << abi.tag_bool;
    }
    if ty_mask & mask::LONG != 0 {
        m |= 1u32 << abi.tag_long;
    }
    if ty_mask & mask::DOUBLE != 0 {
        m |= 1u32 << abi.tag_double;
    }
    if ty_mask & mask::STRING != 0 {
        m |= 0xFFFFu32;
    }
    if ty_mask & mask::ARRAY != 0 {
        m |= 1u32 << abi.tag_arr;
    }
    if ty_mask & mask::OBJECT != 0 {
        m |= 1u32 << abi.tag_obj;
    }
    m
}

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

    #[cfg(target_arch = "aarch64")]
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
                assert_eq!(a.pos(), 3);
                a.mov_imm64(RET0, 0);
                a.ret();
                a.bind(taken);
                a.mov_imm64(RET0, 1);
                a.ret();
                let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
                // SAFETY: this leaf accepts one integer in X0 and returns a boolean word.
                let run: extern "C" fn(u32) -> u32 = unsafe { std::mem::transmute(entry) };
                for tag in 0..=255 {
                    let member = tag < 32 && mask & (1 << tag) != 0;
                    assert_eq!(run(tag), u32::from(member == inside));
                }
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_leaf_guard_reads_live_request_state() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let func = vm.find_function(b"strlen").unwrap();
        let frame = || crate::vm::Frame::new(func.clone(), None);
        vm.frames.reserve_exact(2);
        vm.frames.push(frame());
        // Other tests can run requests concurrently. Isolate the process
        // guard while exercising the exact emitted loads and branches.
        let signals = AtomicUsize::new(1);
        let mut a = Assembler::new();
        let ready = a.label();
        let check = a.label();
        emit_leaf_context(&mut a, &vm, &signals, ready, check);
        a.bind(check);
        a.mov_imm64(RET0, 0);
        a.ret();
        a.bind(ready);
        a.mov_imm64(RET0, 1);
        a.ret();
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the stub only uses caller-saved registers and returns
        // one word. The VM, code lease and atomic outlive every invocation.
        let run: extern "C" fn() -> usize = unsafe { std::mem::transmute(entry) };
        assert_eq!(run(), 1);
        signals.store(2, Ordering::Release);
        assert_eq!(run(), 0);
        signals.store(1, Ordering::Release);
        vm.ext.pcntl_mut();
        assert_eq!(run(), 0);
        vm.ext.pcntl = None;
        vm.sandbox = Some(Default::default());
        assert_eq!(run(), 0);
        vm.sandbox = None;
        vm.stack_limit = usize::MAX;
        assert_eq!(run(), 0);
        vm.stack_limit = 0;
        vm.exc_handler_call = true;
        assert_eq!(run(), 0);
        vm.exc_handler_call = false;
        vm.error_handler_call = true;
        assert_eq!(run(), 0);
        vm.error_handler_call = false;
        vm.exception = Some(ZObj::new_unregistered_for_probe(
            vm.find_class_noload(b"stdclass").unwrap(),
            vec![],
        ));
        assert_eq!(run(), 0);
        vm.exception = None;
        vm.delayed_oom = Some(crate::mem::DelayedOom {
            tried: 1,
            limit: 1,
            file: crate::zval::ZStr::empty(),
            line: 1,
        });
        assert_eq!(run(), 0);
        vm.delayed_oom = None;
        for bit in [crate::safepoint::DTORS, crate::safepoint::OVERFLOW] {
            vm.safepoint.set(bit);
            assert_eq!(run(), 0);
            vm.safepoint.set(0);
        }
        assert_eq!(run(), 1);
        vm.timer.set_timeout(60);
        assert_eq!(run(), 0);
        assert_eq!(super::super::abi::jit_leaf_context(&vm), 0);
        vm.timer.set_timeout(0);
        assert_eq!(run(), 0);
        assert_eq!(super::super::abi::jit_leaf_context(&vm), 1);
        assert_eq!(run(), 1);
        while vm.frames.len() < vm.frames.capacity() {
            vm.frames.push(frame());
        }
        assert_eq!(run(), 0);
        vm.frames.reserve_exact(4);
        assert_eq!(run(), 1);
    }

    #[test]
    fn packed_property_arguments_preserve_values_and_fallbacks() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Values {
                public function __construct(public array $items) {}
            }
            class Source {
                public string $label = "left";
                public mixed $item = 42;
                function values() { return new Values([$this->label, $this->item, $this->label]); }
            }
            class Child extends Source {
                public string $label { get { echo "get:"; return "right"; } }
            }
            $s = new Source;
            for ($i = 0; $i < 256; ++$i) $v = $s->values();
            echo implode(',', $v->items), ':';
            $alias = &$s->item;
            $alias = 7;
            $v = $s->values();
            $alias = 9;
            echo $v->items[1], ':', $s->values()->items[1], ':';
            $alias = new stdClass;
            echo (int)($s->values()->items[1] === $alias), ':';
            echo implode(',', (new Child)->values()->items), ':';
            unset($s->label);
            try { $s->values(); } catch (Error $e) { echo "uninitialized"; }
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            b"left,42,left:7:9:1:get:get:right,42,right:uninitialized"
        );
        let source = &vm.classes[b"source".as_slice()];
        let oa = source.methods[b"values".as_slice()].op_array().unwrap();
        let (plan, _, _) =
            property_list_initializer(oa, Some(source.id), 0, &collect_jump_targets(oa)).unwrap();
        assert_eq!(&*plan.reads, &[0, 1, 0]);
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
    fn inline_getter_checks_the_non_null_edge_and_return_type() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Item {}
            class Box {
                public mixed $cached = null;
                function get(): Item {
                    if ($this->cached !== null) return $this->cached;
                    echo "init:";
                    return $this->cached = new Item;
                }
                function other() {
                    if ($this->cached !== null) return $this->different;
                    return null;
                }
            }
            function readBox($box) { return $box->get(); }
            $box = new Box;
            for ($i = 0; $i < 200; ++$i) readBox($box);
            $box->cached = null;
            readBox($box);
            $box->cached = false;
            try { readBox($box); } catch (TypeError $e) { echo "type"; }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"init:init:type");
        let oa = vm.functions[b"readbox".as_slice()].op_array().unwrap();
        let leaves =
            analyze_inlined_leaf_calls(&vm, oa, &collect_jump_targets(oa), &mut Vec::new());
        assert!(
            leaves
                .values()
                .any(|leaf| leaf.arms.iter().any(|arm| matches!(
                    arm.body,
                    InlinedLeafBody::ThisPropRead {
                        non_null: true,
                        return_class: Some(_),
                        ..
                    }
                )))
        );
        let ce = &vm.classes[b"box".as_slice()];
        let other = &ce.methods[b"other".as_slice()];
        assert!(classify_inlined_leaf(&vm, Some(ce), other, other.op_array().unwrap()).is_none());
    }

    #[test]
    fn typed_leaf_arguments_preserve_dispatch_and_verification() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            interface Item {}
            class A implements Item {}
            class B implements Item {}
            class Box {
                function __construct(public mixed $item) {}
                function get(): ?Item { return $this->item; }
                function ready(): bool { return true; }
                static function emptyItem(): ?self { return null; }
            }
            class Other {
                function __construct(public mixed $value) {}
                function get(): ?Item { return $this->value; }
                function ready(): bool { return false; }
            }
            class Late extends Box {
                function get(): ?Item { echo "late:"; return new B; }
            }
            function kind(?Item $item) {
                return $item === null ? 1 : ($item instanceof A ? 2 : 3);
            }
            function readBox($box) {
                return kind($box->get()) + (int)$box->ready() + (int)(Box::emptyItem() !== null);
            }
            function readItem($box) { return $box->get(); }
            $a = new Box(new A);
            $b = new Other(new B);
            $sum = 0;
            for ($i = 0; $i < 200; ++$i) {
                $box = $i % 2 ? $a : $b;
                $sum += readBox($box);
                if (readItem($box) !== $box->get()) echo "wrong";
            }
            echo $sum, ':';
            $a->item = null;
            echo readBox($a), ':', readBox(new Late(null)), ':';
            $alias = &$a->item;
            $alias = new B;
            echo readBox($a), ':';
            $alias = 1;
            try { readBox($a); } catch (TypeError $e) { echo "type"; }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"600:2:late:4:4:type");
        let oa = vm.functions[b"readitem".as_slice()].op_array().unwrap();
        let leaves =
            analyze_inlined_leaf_calls(&vm, oa, &collect_jump_targets(oa), &mut Vec::new());
        assert!(
            leaves
                .values()
                .any(|leaf| leaf.arms.iter().all(|arm| matches!(
                    arm.body,
                    InlinedLeafBody::ThisPropRead {
                        return_class: Some(_),
                        ..
                    }
                )))
        );
        let oa = vm.functions[b"readbox".as_slice()].op_array().unwrap();
        let leaves =
            analyze_inlined_leaf_calls(&vm, oa, &collect_jump_targets(oa), &mut Vec::new());
        assert!(leaves.values().any(|leaf| {
            leaf.arms
                .iter()
                .any(|arm| matches!(arm.body, InlinedLeafBody::ConstReturn(_)))
        }));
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
