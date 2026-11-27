//! Cranelift SSA code generation for Tier-1 / Tier-2 / Tier-3 JIT functions
//! and OSR loops (scalars, packed arrays, packed foreach, typed objects,
//! method inlining, and cross-function scalar CFG inlining).

use std::collections::{HashMap, HashSet};

use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, Function, InstBuilder, MemFlagsData, Signature, Type, Value, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Linkage, Module};

use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG, CAST_STRING};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::types::mask;
use crate::vm::paths::opcode_from_ext;
use crate::zval::Zval;

use super::analyze::{
    AssocAccess, BuiltinArg, BuiltinIntrinsicKind, BuiltinIntrinsicSite, FuncPlan, InlinedFuncSite,
    InlinedMethodSite, LoopPlan, PropAccess, SelfCallSite, successors,
};
use super::{
    CompiledFeIter, CompiledFunc, CompiledLoop, FuncEntryFn, JIT_POLL_INTERVAL, JitCtx, JitIterBuf,
    LoopEntryFn, MAX_JIT_CLASSES, MAX_JIT_INLINED_LITS, STATUS_DEOPT, STATUS_FALLBACK_ENTRY,
    STATUS_OK, ScalarTy, ValTy,
};

const OFF_PCNTL_PTR: i32 = std::mem::offset_of!(JitCtx, pcntl_interrupt) as i32;
const OFF_TIMER_PTR: i32 = std::mem::offset_of!(JitCtx, timer_expired) as i32;
const OFF_LITERALS: i32 = std::mem::offset_of!(JitCtx, literals) as i32;
const OFF_THIS_PTR: i32 = std::mem::offset_of!(JitCtx, this_ptr) as i32;
const OFF_REC_LIMIT: i32 = std::mem::offset_of!(JitCtx, recursion_limit) as i32;
const OFF_POLL_CD: i32 = std::mem::offset_of!(JitCtx, poll_countdown) as i32;
const OFF_STATUS: i32 = std::mem::offset_of!(JitCtx, status) as i32;
const OFF_RESUME_IP: i32 = std::mem::offset_of!(JitCtx, resume_ip) as i32;
const OFF_CLASS_IDS: i32 = std::mem::offset_of!(JitCtx, class_ids) as i32;
const OFF_INLINED_LITS: i32 = std::mem::offset_of!(JitCtx, inlined_literals) as i32;
const OFF_ITERS_BASE: i32 = std::mem::offset_of!(JitCtx, iters) as i32;
const ITER_STRIDE: i32 = std::mem::size_of::<JitIterBuf>() as i32;
const ITER_OFF_ARR: i32 = std::mem::offset_of!(JitIterBuf, arr) as i32;
const ITER_OFF_POS: i32 = std::mem::offset_of!(JitIterBuf, pos) as i32;
const ITER_OFF_LEN: i32 = std::mem::offset_of!(JitIterBuf, len) as i32;

#[inline]
fn cl_scalar_type(ty: ScalarTy) -> Type {
    match ty {
        ScalarTy::Int => types::I64,
        ScalarTy::Float => types::F64,
        ScalarTy::Bool => types::I8,
    }
}

#[inline]
fn cl_val_type(ty: ValTy, ptr_ty: Type) -> Type {
    match ty {
        ValTy::Scalar(s) => cl_scalar_type(s),
        ValTy::PackedArr(_) | ValTy::AssocArr | ValTy::Obj(_) => ptr_ty,
        ValTy::Str => types::I64,
        ValTy::FeIter(_) => types::I64,
    }
}

/// SSA register triplet for one active packed `foreach` iterator.
#[derive(Clone, Copy)]
struct IterVars {
    arr: Variable,
    pos: Variable,
    len: Variable,
    elem_ty: ScalarTy,
}

/// Imported Cranelift `FuncRef`s for Tier-2 / Tier-3 C-ABI helpers.
#[derive(Clone, Copy)]
struct HelperRefs {
    arr_len: FuncRef,
    arr_get_int: FuncRef,
    arr_get_float: FuncRef,
    arr_get_bool: FuncRef,
    arr_set_int: FuncRef,
    arr_set_float: FuncRef,
    arr_set_bool: FuncRef,
    obj_get_int: FuncRef,
    obj_get_float: FuncRef,
    obj_get_bool: FuncRef,
    obj_get_str: FuncRef,
    obj_set_int: FuncRef,
    obj_set_float: FuncRef,
    obj_set_bool: FuncRef,
    obj_add_int: FuncRef,
    fmod: FuncRef,
    sin: FuncRef,
    cos: FuncRef,
    exp: FuncRef,
    log: FuncRef,
    lit_str_word: FuncRef,
    str_eq: FuncRef,
    str_cmp: FuncRef,
    str_starts_with: FuncRef,
    str_ends_with: FuncRef,
    str_contains: FuncRef,
    assoc_get_int: FuncRef,
    assoc_get_float: FuncRef,
    assoc_get_bool: FuncRef,
    assoc_get_str: FuncRef,
    assoc_set_int: FuncRef,
    assoc_set_float: FuncRef,
    assoc_set_bool: FuncRef,
    assoc_isset: FuncRef,
    str_buf_ptr: FuncRef,
    str_reset_str: FuncRef,
    str_reset_int: FuncRef,
    str_reset_float: FuncRef,
    str_reset_bool: FuncRef,
    str_append_str: FuncRef,
    str_append_int: FuncRef,
    str_append_float: FuncRef,
    str_append_bool: FuncRef,
    arr_push_int: FuncRef,
    arr_push_float: FuncRef,
    arr_push_bool: FuncRef,
    arr_key_exists_str: FuncRef,
    arr_key_exists_int: FuncRef,
    arr_sum_int: FuncRef,
    arr_sum_float: FuncRef,
    str_spn: FuncRef,
    str_cspn: FuncRef,
    substr_count: FuncRef,
}

impl HelperRefs {
    fn declare(module: &mut JITModule, func: &mut Function) -> Option<Self> {
        let ptr_ty = module.target_config().pointer_type();
        let cc = module.target_config().default_call_conv;

        let mut decl = |name: &str, params: &[Type], ret: Type| -> Option<FuncRef> {
            let mut sig = Signature::new(cc);
            for &p in params {
                sig.params.push(AbiParam::new(p));
            }
            sig.returns.push(AbiParam::new(ret));
            let id = module.declare_function(name, Linkage::Import, &sig).ok()?;
            Some(module.declare_func_in_func(id, func))
        };

        Some(Self {
            arr_len: decl("phprs_jit_arr_len", &[ptr_ty], types::I64)?,
            arr_get_int: decl(
                "phprs_jit_arr_get_int",
                &[ptr_ty, types::I64, ptr_ty],
                types::I64,
            )?,
            arr_get_float: decl(
                "phprs_jit_arr_get_float",
                &[ptr_ty, types::I64, ptr_ty],
                types::F64,
            )?,
            arr_get_bool: decl(
                "phprs_jit_arr_get_bool",
                &[ptr_ty, types::I64, ptr_ty],
                types::I8,
            )?,
            arr_set_int: decl(
                "phprs_jit_arr_set_int",
                &[ptr_ty, types::I64, types::I64],
                types::I32,
            )?,
            arr_set_float: decl(
                "phprs_jit_arr_set_float",
                &[ptr_ty, types::I64, types::F64],
                types::I32,
            )?,
            arr_set_bool: decl(
                "phprs_jit_arr_set_bool",
                &[ptr_ty, types::I64, types::I8],
                types::I32,
            )?,
            obj_get_int: decl(
                "phprs_jit_obj_get_int",
                &[ptr_ty, types::I32, types::I32, ptr_ty],
                types::I64,
            )?,
            obj_get_float: decl(
                "phprs_jit_obj_get_float",
                &[ptr_ty, types::I32, types::I32, ptr_ty],
                types::F64,
            )?,
            obj_get_bool: decl(
                "phprs_jit_obj_get_bool",
                &[ptr_ty, types::I32, types::I32, ptr_ty],
                types::I8,
            )?,
            obj_get_str: decl(
                "phprs_jit_obj_get_str",
                &[ptr_ty, types::I32, types::I32, ptr_ty],
                ptr_ty,
            )?,
            obj_set_int: decl(
                "phprs_jit_obj_set_int",
                &[ptr_ty, types::I32, types::I32, types::I64],
                types::I32,
            )?,
            obj_set_float: decl(
                "phprs_jit_obj_set_float",
                &[ptr_ty, types::I32, types::I32, types::F64],
                types::I32,
            )?,
            obj_set_bool: decl(
                "phprs_jit_obj_set_bool",
                &[ptr_ty, types::I32, types::I32, types::I8],
                types::I32,
            )?,
            obj_add_int: decl(
                "phprs_jit_obj_add_int",
                &[ptr_ty, types::I32, types::I32, types::I64],
                types::I32,
            )?,
            fmod: decl("phprs_jit_fmod", &[types::F64, types::F64], types::F64)?,
            sin: decl("phprs_jit_sin", &[types::F64], types::F64)?,
            cos: decl("phprs_jit_cos", &[types::F64], types::F64)?,
            exp: decl("phprs_jit_exp", &[types::F64], types::F64)?,
            log: decl("phprs_jit_log", &[types::F64], types::F64)?,
            lit_str_word: decl("phprs_jit_lit_str_word", &[types::I32], types::I64)?,
            str_eq: decl("phprs_jit_str_eq", &[types::I64, types::I64], types::I8)?,
            str_cmp: decl("phprs_jit_str_cmp", &[types::I64, types::I64], types::I64)?,
            str_starts_with: decl(
                "phprs_jit_str_starts_with",
                &[types::I64, types::I64],
                types::I8,
            )?,
            str_ends_with: decl(
                "phprs_jit_str_ends_with",
                &[types::I64, types::I64],
                types::I8,
            )?,
            str_contains: decl(
                "phprs_jit_str_contains",
                &[types::I64, types::I64],
                types::I8,
            )?,
            assoc_get_int: decl(
                "phprs_jit_assoc_get_int",
                &[ptr_ty, types::I32, types::I64, ptr_ty],
                types::I64,
            )?,
            assoc_get_float: decl(
                "phprs_jit_assoc_get_float",
                &[ptr_ty, types::I32, types::I64, ptr_ty],
                types::F64,
            )?,
            assoc_get_bool: decl(
                "phprs_jit_assoc_get_bool",
                &[ptr_ty, types::I32, types::I64, ptr_ty],
                types::I8,
            )?,
            assoc_get_str: decl(
                "phprs_jit_assoc_get_str",
                &[ptr_ty, types::I32, types::I64, ptr_ty],
                types::I64,
            )?,
            assoc_set_int: decl(
                "phprs_jit_assoc_set_int",
                &[ptr_ty, types::I32, types::I64, types::I64, ptr_ty],
                types::I32,
            )?,
            assoc_set_float: decl(
                "phprs_jit_assoc_set_float",
                &[ptr_ty, types::I32, types::I64, types::F64, ptr_ty],
                types::I32,
            )?,
            assoc_set_bool: decl(
                "phprs_jit_assoc_set_bool",
                &[ptr_ty, types::I32, types::I64, types::I8, ptr_ty],
                types::I32,
            )?,
            assoc_isset: decl(
                "phprs_jit_assoc_isset",
                &[ptr_ty, types::I32, types::I64, ptr_ty],
                types::I8,
            )?,
            str_buf_ptr: decl("phprs_jit_str_buf_ptr", &[types::I32, ptr_ty], ptr_ty)?,
            str_reset_str: decl("phprs_jit_str_reset_str", &[ptr_ty, ptr_ty], types::I32)?,
            str_reset_int: decl("phprs_jit_str_reset_int", &[ptr_ty, types::I64], types::I32)?,
            str_reset_float: decl(
                "phprs_jit_str_reset_float",
                &[ptr_ty, types::F64, ptr_ty],
                types::I32,
            )?,
            str_reset_bool: decl("phprs_jit_str_reset_bool", &[ptr_ty, types::I8], types::I32)?,
            str_append_str: decl("phprs_jit_str_append_str", &[ptr_ty, ptr_ty], types::I32)?,
            str_append_int: decl(
                "phprs_jit_str_append_int",
                &[ptr_ty, types::I64],
                types::I32,
            )?,
            str_append_float: decl(
                "phprs_jit_str_append_float",
                &[ptr_ty, types::F64, ptr_ty],
                types::I32,
            )?,
            str_append_bool: decl(
                "phprs_jit_str_append_bool",
                &[ptr_ty, types::I8],
                types::I32,
            )?,
            arr_push_int: decl("phprs_jit_arr_push_int", &[ptr_ty, types::I64], types::I32)?,
            arr_push_float: decl(
                "phprs_jit_arr_push_float",
                &[ptr_ty, types::F64],
                types::I32,
            )?,
            arr_push_bool: decl("phprs_jit_arr_push_bool", &[ptr_ty, types::I8], types::I32)?,
            arr_key_exists_str: decl("phprs_jit_arr_key_exists_str", &[ptr_ty, ptr_ty], types::I8)?,
            arr_key_exists_int: decl(
                "phprs_jit_arr_key_exists_int",
                &[types::I64, ptr_ty],
                types::I8,
            )?,
            arr_sum_int: decl("phprs_jit_arr_sum_int", &[ptr_ty, ptr_ty], types::I64)?,
            arr_sum_float: decl("phprs_jit_arr_sum_float", &[ptr_ty, ptr_ty], types::F64)?,
            str_spn: decl(
                "phprs_jit_strspn",
                &[ptr_ty, ptr_ty, types::I64],
                types::I64,
            )?,
            str_cspn: decl(
                "phprs_jit_strcspn",
                &[ptr_ty, ptr_ty, types::I64],
                types::I64,
            )?,
            substr_count: decl(
                "phprs_jit_substr_count",
                &[ptr_ty, ptr_ty, ptr_ty],
                types::I64,
            )?,
        })
    }
}

fn init_iter_vars(
    b: &mut FunctionBuilder<'_>,
    fe_iters: &[CompiledFeIter],
    ctx_ptr: Value,
    ptr_ty: Type,
) -> Vec<IterVars> {
    let mut out = Vec::with_capacity(fe_iters.len());
    for (iid, fi) in fe_iters.iter().enumerate() {
        let arr = b.declare_var(ptr_ty);
        let pos = b.declare_var(types::I64);
        let len = b.declare_var(types::I64);
        if fi.arr_php_slot.is_none() {
            let base = OFF_ITERS_BASE + (iid as i32) * ITER_STRIDE;
            let a = b.ins().load(
                ptr_ty,
                MemFlagsData::trusted(),
                ctx_ptr,
                base + ITER_OFF_ARR,
            );
            let p = b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                ctx_ptr,
                base + ITER_OFF_POS,
            );
            let l = b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                ctx_ptr,
                base + ITER_OFF_LEN,
            );
            b.def_var(arr, a);
            b.def_var(pos, p);
            b.def_var(len, l);
        } else {
            let z_ptr = b.ins().iconst(ptr_ty, 0);
            let z_i64 = b.ins().iconst(types::I64, 0);
            b.def_var(arr, z_ptr);
            b.def_var(pos, z_i64);
            b.def_var(len, z_i64);
        }
        out.push(IterVars {
            arr,
            pos,
            len,
            elem_ty: fi.elem_ty,
        });
    }
    out
}

fn spill_iter_vars(b: &mut FunctionBuilder<'_>, iter_vars: &[IterVars], ctx_ptr: Value) {
    for (iid, iv) in iter_vars.iter().enumerate() {
        let base = OFF_ITERS_BASE + (iid as i32) * ITER_STRIDE;
        let a = b.use_var(iv.arr);
        let p = b.use_var(iv.pos);
        let l = b.use_var(iv.len);
        b.ins()
            .store(MemFlagsData::trusted(), a, ctx_ptr, base + ITER_OFF_ARR);
        b.ins()
            .store(MemFlagsData::trusted(), p, ctx_ptr, base + ITER_OFF_POS);
        b.ins()
            .store(MemFlagsData::trusted(), l, ctx_ptr, base + ITER_OFF_LEN);
    }
}

/// Compile a verified OSR loop region into native machine code.
pub fn compile_loop(
    module: &mut JITModule,
    ctx: &mut Context,
    fb_ctx: &mut FunctionBuilderContext,
    oa: &OpArray,
    plan: &LoopPlan,
    unique_id: u64,
) -> Option<CompiledLoop> {
    let ptr_ty = module.target_config().pointer_type();
    module.clear_context(ctx);
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // slots_buf: *mut i64
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // ctx: *mut JitCtx
    ctx.func.signature.returns.push(AbiParam::new(types::I32)); // target_ip

    let func_id = module
        .declare_function(
            &format!("phprs_loop_{unique_id}"),
            Linkage::Local,
            &ctx.func.signature,
        )
        .ok()?;
    let helpers = HelperRefs::declare(module, &mut ctx.func)?;
    let mut uses_string_owners = false;

    let mut deopt_valid_masks: Vec<(u32, u64)> = plan.exits.clone();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let slots_ptr = b.block_params(entry)[0];
        let ctx_ptr = b.block_params(entry)[1];

        let vars = declare_slot_vars(&mut b, &plan.slots, ptr_ty);
        for (idx, &(_php_slot, ty)) in plan.slots.iter().enumerate() {
            if (plan.live_in_mask & (1u64 << idx)) != 0 && !matches!(ty, ValTy::FeIter(_)) {
                let raw = b.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    slots_ptr,
                    (idx * 8) as i32,
                );
                let val = decode_val(&mut b, raw, ty, ptr_ty);
                b.def_var(vars[idx], val);
            } else {
                let z = zero_val(&mut b, ty, ptr_ty);
                b.def_var(vars[idx], z);
            }
        }
        let iter_vars = init_iter_vars(&mut b, &plan.fe_iters, ctx_ptr, ptr_ty);

        let countdown = b.declare_var(types::I64);
        let init_cd = b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        b.def_var(countdown, init_cd);

        let ip_blocks = create_ip_blocks(&mut b, &plan.reachable);
        let mut exit_blocks: HashMap<u32, Block> = HashMap::new();
        for &(exit_ip, _) in &plan.exits {
            exit_blocks.insert(exit_ip, b.create_block());
        }

        b.ins().jump(ip_blocks[&plan.header_ip], &[]);

        let mut deopt_blocks: Vec<(u32, Block)> = Vec::new();
        let mut lowerer = Lowerer {
            b: &mut b,
            oa,
            ptr_ty,
            helpers,
            string_owners: &mut uses_string_owners,
            slots: &plan.slots,
            slot_index: &plan.slot_index,
            vars: &vars,
            iter_vars: &iter_vars,
            fe_iter_index: &plan.fe_iter_index,
            str_buf_index: &plan.str_buf_index,
            str_buf_offset: 0,
            callee_str_buf_base: plan.str_buf_slots.len(),
            ip_blocks: &ip_blocks,
            exit_blocks: &exit_blocks,
            ctx_ptr,
            countdown: Some(countdown),
            self_ref: None,
            self_calls: &[],
            prop_accesses: &plan.prop_accesses,
            assoc_accesses: &plan.assoc_accesses,
            inlined_methods: &plan.inlined_methods,
            inlined_funcs: &plan.inlined_funcs,
            builtin_intrinsics: &plan.builtin_intrinsics,
            ret_ty: None,
            ret_widen_float: false,
            param_count: 0,
            is_recursive: false,
            deopt_override: None,
            return_join_block: None,
            deopt_blocks: &mut deopt_blocks,
        };

        lowerer.lower_blocks(&plan.reachable)?;

        // Normal exits: spill written scalar slots + iterators and return target_ip with STATUS_OK.
        for &(exit_ip, valid_mask) in &plan.exits {
            let blk = exit_blocks[&exit_ip];
            b.switch_to_block(blk);
            spill_scalar_slots(
                &mut b,
                slots_ptr,
                &plan.slots,
                &vars,
                valid_mask & plan.written_mask,
            );
            spill_iter_vars(&mut b, &iter_vars, ctx_ptr);
            let ok = b.ins().iconst(types::I32, STATUS_OK as i64);
            b.ins()
                .store(MemFlagsData::trusted(), ok, ctx_ptr, OFF_STATUS);
            let tip = b.ins().iconst(types::I32, exit_ip as i64);
            b.ins()
                .store(MemFlagsData::trusted(), tip, ctx_ptr, OFF_RESUME_IP);
            b.ins().return_(&[tip]);
        }

        // Cold deopt blocks: spill all valid scalar slots + iterators and return resume_ip.
        for &(deopt_ip, blk) in &deopt_blocks {
            let mask = plan
                .def_before
                .get((deopt_ip as usize).saturating_sub(plan.header_ip))
                .copied()
                .unwrap_or(plan.live_in_mask);
            if !deopt_valid_masks.iter().any(|&(ip, _)| ip == deopt_ip) {
                deopt_valid_masks.push((deopt_ip, mask));
            }
            b.switch_to_block(blk);
            spill_scalar_slots(&mut b, slots_ptr, &plan.slots, &vars, mask);
            spill_iter_vars(&mut b, &iter_vars, ctx_ptr);
            let st = b.ins().iconst(types::I32, STATUS_DEOPT as i64);
            b.ins()
                .store(MemFlagsData::trusted(), st, ctx_ptr, OFF_STATUS);
            let tip = b.ins().iconst(types::I32, deopt_ip as i64);
            b.ins()
                .store(MemFlagsData::trusted(), tip, ctx_ptr, OFF_RESUME_IP);
            b.ins().return_(&[tip]);
        }

        b.seal_all_blocks();
        b.finalize(module.target_config());
    }

    module.define_function(func_id, ctx).ok()?;
    module.finalize_definitions().ok()?;
    let ptr = module.get_finalized_function(func_id);
    // SAFETY: signature matches `(slots_buf: *mut i64, ctx: *mut JitCtx) -> u32`.
    let entry_fn: LoopEntryFn = unsafe { std::mem::transmute(ptr) };

    Some(CompiledLoop {
        header_ip: plan.header_ip as u32,
        backedge_ip: plan.backedge_ip as u32,
        slots: plan.slots.clone(),
        live_in_mask: plan.live_in_mask,
        written_mask: plan.written_mask,
        arr_write_mask: plan.arr_write_mask,
        dense_arr_mask: plan.dense_arr_mask,
        fe_iters: plan.fe_iters.clone(),
        str_buf_slots: plan.str_buf_slots.clone(),
        total_str_bufs: plan.total_str_bufs,
        exit_valid_masks: deopt_valid_masks,
        this_class_id: plan.this_class_id,
        class_ids: plan.class_ids_array(),
        inlined_literals: plan.inlined_literals_array(),
        _inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        entry_fn,
        deopt_blacklisted: None,
        _code_owner: None,
        uses_string_owners,
    })
}

/// Compile a verified scalar/array/foreach user function into native machine code.
pub fn compile_function(
    module: &mut JITModule,
    ctx: &mut Context,
    fb_ctx: &mut FunctionBuilderContext,
    oa: &OpArray,
    plan: &FuncPlan,
    unique_id: u64,
) -> Option<CompiledFunc> {
    if !plan.self_calls.is_empty() {
        compile_recursive_function(module, ctx, fb_ctx, oa, plan, unique_id)
    } else {
        compile_leaf_function(module, ctx, fb_ctx, oa, plan, unique_id)
    }
}

fn compile_leaf_function(
    module: &mut JITModule,
    ctx: &mut Context,
    fb_ctx: &mut FunctionBuilderContext,
    oa: &OpArray,
    plan: &FuncPlan,
    unique_id: u64,
) -> Option<CompiledFunc> {
    let ptr_ty = module.target_config().pointer_type();
    module.clear_context(ctx);
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // slots_buf
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // ctx
    ctx.func.signature.returns.push(AbiParam::new(types::I64));

    let func_id = module
        .declare_function(
            &format!("phprs_fn_{unique_id}"),
            Linkage::Local,
            &ctx.func.signature,
        )
        .ok()?;
    let helpers = HelperRefs::declare(module, &mut ctx.func)?;
    let mut uses_string_owners = false;

    let mut deopt_valid_masks: Vec<(u32, u64)> = Vec::new();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let slots_ptr = b.block_params(entry)[0];
        let ctx_ptr = b.block_params(entry)[1];

        let vars = declare_slot_vars(&mut b, &plan.slots, ptr_ty);
        for (idx, &(php_slot, ty)) in plan.slots.iter().enumerate() {
            if (php_slot as usize) < plan.param_tys.len() {
                let raw = b.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    slots_ptr,
                    (idx * 8) as i32,
                );
                let val = decode_val(&mut b, raw, ty, ptr_ty);
                b.def_var(vars[idx], val);
            } else {
                let z = zero_val(&mut b, ty, ptr_ty);
                b.def_var(vars[idx], z);
            }
        }
        let iter_vars = init_iter_vars(&mut b, &plan.fe_iters, ctx_ptr, ptr_ty);

        let countdown = b.declare_var(types::I64);
        let init_cd = b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        b.def_var(countdown, init_cd);

        let ip_blocks = create_ip_blocks(&mut b, &plan.reachable);
        let mut deopt_blocks: Vec<(u32, Block)> = Vec::new();
        let mut cold_exit_blocks: HashMap<u32, Block> = HashMap::new();
        for &cold_ip in &plan.cold_deopts {
            let blk = b.create_block();
            deopt_blocks.push((cold_ip as u32, blk));
            cold_exit_blocks.insert(cold_ip as u32, blk);
        }
        b.ins().jump(ip_blocks[&0], &[]);

        let mut lowerer = Lowerer {
            b: &mut b,
            oa,
            ptr_ty,
            helpers,
            string_owners: &mut uses_string_owners,
            slots: &plan.slots,
            slot_index: &plan.slot_index,
            vars: &vars,
            iter_vars: &iter_vars,
            fe_iter_index: &plan.fe_iter_index,
            str_buf_index: &plan.str_buf_index,
            str_buf_offset: 0,
            callee_str_buf_base: plan.str_buf_slots.len(),
            ip_blocks: &ip_blocks,
            exit_blocks: &cold_exit_blocks,
            ctx_ptr,
            countdown: Some(countdown),
            self_ref: None,
            self_calls: &[],
            prop_accesses: &plan.prop_accesses,
            assoc_accesses: &plan.assoc_accesses,
            inlined_methods: &[],
            inlined_funcs: &plan.inlined_funcs,
            builtin_intrinsics: &plan.builtin_intrinsics,
            ret_ty: plan.ret_ty,
            ret_widen_float: plan.ret_widen_float,
            param_count: plan.param_tys.len(),
            is_recursive: false,
            deopt_override: None,
            return_join_block: None,
            deopt_blocks: &mut deopt_blocks,
        };

        lowerer.lower_blocks(&plan.reachable)?;

        for &(deopt_ip, blk) in &deopt_blocks {
            let mask = plan.def_before.get(deopt_ip as usize).copied().unwrap_or(0);
            if !deopt_valid_masks.iter().any(|&(ip, _)| ip == deopt_ip) {
                deopt_valid_masks.push((deopt_ip, mask));
            }
            b.switch_to_block(blk);
            spill_scalar_slots(&mut b, slots_ptr, &plan.slots, &vars, mask);
            spill_iter_vars(&mut b, &iter_vars, ctx_ptr);
            let st = b.ins().iconst(types::I32, STATUS_DEOPT as i64);
            b.ins()
                .store(MemFlagsData::trusted(), st, ctx_ptr, OFF_STATUS);
            let tip = b.ins().iconst(types::I32, deopt_ip as i64);
            b.ins()
                .store(MemFlagsData::trusted(), tip, ctx_ptr, OFF_RESUME_IP);
            let z = b.ins().iconst(types::I64, 0);
            b.ins().return_(&[z]);
        }

        b.seal_all_blocks();
        b.finalize(module.target_config());
    }

    module.define_function(func_id, ctx).ok()?;
    module.finalize_definitions().ok()?;
    let ptr = module.get_finalized_function(func_id);
    // SAFETY: signature matches `(slots_buf: *mut i64, ctx: *mut JitCtx) -> i64`.
    let entry_fn: FuncEntryFn = unsafe { std::mem::transmute(ptr) };

    Some(CompiledFunc {
        param_tys: plan.param_tys.clone(),
        ret_ty: plan.ret_ty,
        is_recursive: false,
        slots: plan.slots.clone(),
        arr_write_mask: plan.arr_write_mask,
        dense_arr_mask: plan.dense_arr_mask,
        fe_iters: plan.fe_iters.clone(),
        str_buf_slots: plan.str_buf_slots.clone(),
        total_str_bufs: plan.total_str_bufs,
        deopt_valid_masks,
        this_class_id: plan.this_class_id,
        class_ids: plan.class_ids_array(),
        inlined_literals: plan.inlined_literals_array(),
        _inlined_oas: plan.inlined_oas.clone(),
        uses_objects: plan.uses_objects,
        entry_fn,
        deopt_blacklisted: None,
        _code_owner: None,
        uses_string_owners,
    })
}

fn compile_recursive_function(
    module: &mut JITModule,
    ctx: &mut Context,
    fb_ctx: &mut FunctionBuilderContext,
    oa: &OpArray,
    plan: &FuncPlan,
    unique_id: u64,
) -> Option<CompiledFunc> {
    let ptr_ty = module.target_config().pointer_type();
    let scalar_ret_ty = plan.ret_ty.and_then(ValTy::as_scalar);
    let ret_cl = scalar_ret_ty.map_or(types::I64, cl_scalar_type);

    module.clear_context(ctx);
    for &ty in &plan.param_tys {
        ctx.func
            .signature
            .params
            .push(AbiParam::new(cl_val_type(ty, ptr_ty)));
    }
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // ctx_ptr
    ctx.func.signature.returns.push(AbiParam::new(ret_cl));

    let inner_id: FuncId = module
        .declare_function(
            &format!("phprs_rec_inner_{unique_id}"),
            Linkage::Local,
            &ctx.func.signature,
        )
        .ok()?;
    let helpers = HelperRefs::declare(module, &mut ctx.func)?;
    let mut uses_string_owners = false;

    {
        let self_ref = module.declare_func_in_func(inner_id, &mut ctx.func);
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let ctx_ptr = b.block_params(entry)[plan.param_tys.len()];
        let fallback_blk = b.create_block();

        let rec = b
            .ins()
            .load(types::I32, MemFlagsData::trusted(), ctx_ptr, OFF_REC_LIMIT);
        let rec_ok = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, rec, 0);
        let after_rec = b.create_block();
        b.ins().brif(rec_ok, after_rec, &[], fallback_blk, &[]);

        b.switch_to_block(after_rec);
        let rec_dec = b.ins().iadd_imm_s(rec, -1);
        b.ins()
            .store(MemFlagsData::trusted(), rec_dec, ctx_ptr, OFF_REC_LIMIT);

        let cd = b
            .ins()
            .load(types::I32, MemFlagsData::trusted(), ctx_ptr, OFF_POLL_CD);
        let cd_next = b.ins().iadd_imm_s(cd, -1);
        let poll_zero = b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, cd_next, 0);
        let poll_blk = b.create_block();
        let body_start = b.create_block();
        b.ins()
            .store(MemFlagsData::trusted(), cd_next, ctx_ptr, OFF_POLL_CD);
        b.ins().brif(poll_zero, poll_blk, &[], body_start, &[]);

        b.switch_to_block(poll_blk);
        let reset = b.ins().iconst(types::I32, JIT_POLL_INTERVAL);
        b.ins()
            .store(MemFlagsData::trusted(), reset, ctx_ptr, OFF_POLL_CD);
        let interrupted = load_interrupt_flag(&mut b, ptr_ty, ctx_ptr);
        b.ins()
            .brif(interrupted, fallback_blk, &[], body_start, &[]);

        b.switch_to_block(body_start);
        let vars = declare_slot_vars(&mut b, &plan.slots, ptr_ty);
        for (idx, &(php_slot, ty)) in plan.slots.iter().enumerate() {
            if (php_slot as usize) < plan.param_tys.len() {
                let pval = b.block_params(entry)[php_slot as usize];
                b.def_var(vars[idx], pval);
            } else {
                let z = zero_val(&mut b, ty, ptr_ty);
                b.def_var(vars[idx], z);
            }
        }

        let countdown = b.declare_var(types::I64);
        let init_cd = b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        b.def_var(countdown, init_cd);

        let ip_blocks = create_ip_blocks(&mut b, &plan.reachable);
        let empty_exits = HashMap::new();
        let empty_props = HashMap::new();
        let empty_fe_idx = HashMap::new();
        let empty_str_idx = HashMap::new();
        b.ins().jump(ip_blocks[&0], &[]);

        let mut deopt_blocks: Vec<(u32, Block)> = Vec::new();
        let mut lowerer = Lowerer {
            b: &mut b,
            oa,
            ptr_ty,
            helpers,
            string_owners: &mut uses_string_owners,
            slots: &plan.slots,
            slot_index: &plan.slot_index,
            vars: &vars,
            iter_vars: &[],
            fe_iter_index: &empty_fe_idx,
            str_buf_index: &empty_str_idx,
            str_buf_offset: 0,
            callee_str_buf_base: 0,
            ip_blocks: &ip_blocks,
            exit_blocks: &empty_exits,
            ctx_ptr,
            countdown: Some(countdown),
            self_ref: Some(self_ref),
            self_calls: &plan.self_calls,
            prop_accesses: &empty_props,
            assoc_accesses: &plan.assoc_accesses,
            inlined_methods: &[],
            inlined_funcs: &[],
            builtin_intrinsics: &plan.builtin_intrinsics,
            ret_ty: plan.ret_ty,
            ret_widen_float: plan.ret_widen_float,
            param_count: plan.param_tys.len(),
            is_recursive: true,
            deopt_override: None,
            return_join_block: None,
            deopt_blocks: &mut deopt_blocks,
        };

        lowerer.lower_blocks(&plan.reachable)?;

        for &(_, blk) in &deopt_blocks {
            b.switch_to_block(blk);
            b.ins().jump(fallback_blk, &[]);
        }

        b.switch_to_block(fallback_blk);
        let st = b.ins().iconst(types::I32, STATUS_FALLBACK_ENTRY as i64);
        b.ins()
            .store(MemFlagsData::trusted(), st, ctx_ptr, OFF_STATUS);
        let z = zero_cl_val(&mut b, ret_cl);
        b.ins().return_(&[z]);

        b.seal_all_blocks();
        b.finalize(module.target_config());
    }
    module.define_function(inner_id, ctx).ok()?;

    // Wrapper: `(args_buf: *mut i64, ctx: *mut JitCtx) -> i64`.
    module.clear_context(ctx);
    ctx.func.signature.params.push(AbiParam::new(ptr_ty));
    ctx.func.signature.params.push(AbiParam::new(ptr_ty));
    ctx.func.signature.returns.push(AbiParam::new(types::I64));

    let wrap_id = module
        .declare_function(
            &format!("phprs_rec_wrap_{unique_id}"),
            Linkage::Local,
            &ctx.func.signature,
        )
        .ok()?;
    {
        let inner_ref = module.declare_func_in_func(inner_id, &mut ctx.func);
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let args_ptr = b.block_params(entry)[0];
        let ctx_ptr = b.block_params(entry)[1];
        let mut call_args = Vec::with_capacity(plan.param_tys.len() + 1);
        for (i, &ty) in plan.param_tys.iter().enumerate() {
            let raw = b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                args_ptr,
                (i * 8) as i32,
            );
            call_args.push(decode_val(&mut b, raw, ty, ptr_ty));
        }
        call_args.push(ctx_ptr);
        let call = b.ins().call(inner_ref, &call_args);
        let res = b.inst_results(call)[0];
        let encoded = match scalar_ret_ty {
            Some(ty) => encode_scalar_val(&mut b, res, ty),
            None => res,
        };
        b.ins().return_(&[encoded]);
        b.finalize(module.target_config());
    }
    module.define_function(wrap_id, ctx).ok()?;
    module.finalize_definitions().ok()?;
    let ptr = module.get_finalized_function(wrap_id);
    // SAFETY: signature matches `(slots_buf: *mut i64, ctx: *mut JitCtx) -> i64`.
    let entry_fn: FuncEntryFn = unsafe { std::mem::transmute(ptr) };

    Some(CompiledFunc {
        param_tys: plan.param_tys.clone(),
        ret_ty: plan.ret_ty,
        is_recursive: true,
        slots: plan.slots.clone(),
        arr_write_mask: 0,
        dense_arr_mask: 0,
        fe_iters: Vec::new(),
        str_buf_slots: Vec::new(),
        total_str_bufs: 0,
        deopt_valid_masks: Vec::new(),
        this_class_id: None,
        class_ids: [0; MAX_JIT_CLASSES],
        inlined_literals: [std::ptr::null(); MAX_JIT_INLINED_LITS],
        _inlined_oas: Vec::new(),
        uses_objects: false,
        entry_fn,
        deopt_blacklisted: None,
        _code_owner: None,
        uses_string_owners,
    })
}

fn declare_slot_vars(
    b: &mut FunctionBuilder<'_>,
    slots: &[(u32, ValTy)],
    ptr_ty: Type,
) -> Vec<Variable> {
    slots
        .iter()
        .map(|&(_, ty)| b.declare_var(cl_val_type(ty, ptr_ty)))
        .collect()
}

fn create_ip_blocks(b: &mut FunctionBuilder<'_>, reachable: &[usize]) -> HashMap<usize, Block> {
    let mut map = HashMap::with_capacity(reachable.len());
    for &ip in reachable {
        map.insert(ip, b.create_block());
    }
    map
}

fn zero_val(b: &mut FunctionBuilder<'_>, ty: ValTy, ptr_ty: Type) -> Value {
    match ty {
        ValTy::Scalar(ScalarTy::Int) | ValTy::FeIter(_) | ValTy::Str => {
            b.ins().iconst(types::I64, 0)
        }
        ValTy::Scalar(ScalarTy::Float) => b.ins().f64const(0.0),
        ValTy::Scalar(ScalarTy::Bool) => b.ins().iconst(types::I8, 0),
        ValTy::PackedArr(_) | ValTy::AssocArr | ValTy::Obj(_) => b.ins().iconst(ptr_ty, 0),
    }
}

fn zero_cl_val(b: &mut FunctionBuilder<'_>, ty: Type) -> Value {
    if ty == types::F64 {
        b.ins().f64const(0.0)
    } else {
        b.ins().iconst(ty, 0)
    }
}

fn decode_val(b: &mut FunctionBuilder<'_>, raw: Value, ty: ValTy, ptr_ty: Type) -> Value {
    match ty {
        ValTy::Scalar(ScalarTy::Int) | ValTy::FeIter(_) | ValTy::Str => raw,
        ValTy::Scalar(ScalarTy::Float) => b.ins().bitcast(types::F64, MemFlagsData::new(), raw),
        ValTy::Scalar(ScalarTy::Bool) => b.ins().ireduce(types::I8, raw),
        ValTy::PackedArr(_) | ValTy::AssocArr | ValTy::Obj(_) => {
            if ptr_ty == types::I64 {
                raw
            } else {
                b.ins().ireduce(ptr_ty, raw)
            }
        }
    }
}

fn encode_scalar_val(b: &mut FunctionBuilder<'_>, val: Value, ty: ScalarTy) -> Value {
    match ty {
        ScalarTy::Int => val,
        ScalarTy::Float => b.ins().bitcast(types::I64, MemFlagsData::new(), val),
        ScalarTy::Bool => b.ins().uextend(types::I64, val),
    }
}

fn spill_scalar_slots(
    b: &mut FunctionBuilder<'_>,
    slots_ptr: Value,
    slots: &[(u32, ValTy)],
    vars: &[Variable],
    mask: u64,
) {
    for (idx, &(_, ty)) in slots.iter().enumerate() {
        if (mask & (1u64 << idx)) != 0 {
            match ty {
                ValTy::Scalar(s) => {
                    let v = b.use_var(vars[idx]);
                    let raw = encode_scalar_val(b, v, s);
                    b.ins()
                        .store(MemFlagsData::trusted(), raw, slots_ptr, (idx * 8) as i32);
                }
                ValTy::Str => {
                    let v = b.use_var(vars[idx]);
                    let raw = if b.func.dfg.value_type(v) == types::I64 {
                        v
                    } else {
                        b.ins().uextend(types::I64, v)
                    };
                    b.ins()
                        .store(MemFlagsData::trusted(), raw, slots_ptr, (idx * 8) as i32);
                }
                _ => {}
            }
        }
    }
}

fn load_interrupt_flag(b: &mut FunctionBuilder<'_>, ptr_ty: Type, ctx_ptr: Value) -> Value {
    let p_pcntl = b
        .ins()
        .load(ptr_ty, MemFlagsData::trusted(), ctx_ptr, OFF_PCNTL_PTR);
    let f_pcntl = b.ins().load(types::I8, MemFlagsData::trusted(), p_pcntl, 0);
    let p_timer = b
        .ins()
        .load(ptr_ty, MemFlagsData::trusted(), ctx_ptr, OFF_TIMER_PTR);
    let f_timer = b.ins().load(types::I8, MemFlagsData::trusted(), p_timer, 0);
    b.ins().bor(f_pcntl, f_timer)
}

struct Lowerer<'a, 'b> {
    b: &'a mut FunctionBuilder<'b>,
    oa: &'a OpArray,
    ptr_ty: Type,
    helpers: HelperRefs,
    string_owners: &'a mut bool,
    slots: &'a [(u32, ValTy)],
    slot_index: &'a HashMap<u32, usize>,
    vars: &'a [Variable],
    iter_vars: &'a [IterVars],
    fe_iter_index: &'a HashMap<u32, usize>,
    str_buf_index: &'a HashMap<u32, usize>,
    str_buf_offset: usize,
    callee_str_buf_base: usize,
    ip_blocks: &'a HashMap<usize, Block>,
    exit_blocks: &'a HashMap<u32, Block>,
    ctx_ptr: Value,
    countdown: Option<Variable>,
    self_ref: Option<FuncRef>,
    self_calls: &'a [SelfCallSite],
    prop_accesses: &'a HashMap<usize, PropAccess>,
    assoc_accesses: &'a HashMap<usize, AssocAccess>,
    inlined_methods: &'a [InlinedMethodSite],
    inlined_funcs: &'a [InlinedFuncSite],
    builtin_intrinsics: &'a [BuiltinIntrinsicSite],
    ret_ty: Option<ValTy>,
    ret_widen_float: bool,
    param_count: usize,
    is_recursive: bool,
    deopt_override: Option<usize>,
    return_join_block: Option<Block>,
    deopt_blocks: &'a mut Vec<(u32, Block)>,
}

impl<'a, 'b> Lowerer<'a, 'b> {
    fn deopt_block(&mut self, ip: usize) -> Block {
        let ip32 = self.deopt_override.unwrap_or(ip) as u32;
        if let Some(&(_, blk)) = self.deopt_blocks.iter().find(|&&(i, _)| i == ip32) {
            return blk;
        }
        let blk = self.b.create_block();
        self.deopt_blocks.push((ip32, blk));
        blk
    }

    fn target_block(&self, target_ip: usize) -> Option<Block> {
        if let Some(&blk) = self.ip_blocks.get(&target_ip) {
            Some(blk)
        } else {
            self.exit_blocks.get(&(target_ip as u32)).copied()
        }
    }

    fn read_val(&mut self, o: Operand) -> Option<(Value, ValTy)> {
        match o {
            Operand::Const(c) => match self.oa.literals.get(c as usize)? {
                Zval::Long(n) => Some((
                    self.b.ins().iconst(types::I64, *n),
                    ValTy::Scalar(ScalarTy::Int),
                )),
                Zval::Double(d) => {
                    Some((self.b.ins().f64const(*d), ValTy::Scalar(ScalarTy::Float)))
                }
                Zval::Bool(v) => Some((
                    self.b.ins().iconst(types::I8, *v as i64),
                    ValTy::Scalar(ScalarTy::Bool),
                )),
                Zval::Str(_) => {
                    *self.string_owners = true;
                    let lit_idx = self.b.ins().iconst(types::I32, c as i64);
                    let call = self.b.ins().call(self.helpers.lit_str_word, &[lit_idx]);
                    Some((self.b.inst_results(call)[0], ValTy::Str))
                }
                _ => None,
            },
            Operand::Cv(i) | Operand::Tmp(i) => {
                let idx = *self.slot_index.get(&i)?;
                let ty = self.slots[idx].1;
                Some((self.b.use_var(self.vars[idx]), ty))
            }
            _ => None,
        }
    }

    fn read_scalar(&mut self, o: Operand) -> Option<(Value, ScalarTy)> {
        let (v, ty) = self.read_val(o)?;
        Some((v, ty.as_scalar()?))
    }

    fn read_obj_ptr(&mut self, o: Operand) -> Option<Value> {
        if o.is_unused() {
            Some(self.b.ins().load(
                self.ptr_ty,
                MemFlagsData::trusted(),
                self.ctx_ptr,
                OFF_THIS_PTR,
            ))
        } else {
            Some(self.read_val(o)?.0)
        }
    }

    fn to_bool_val(&mut self, deopt_ip: usize, val: Value, ty: ValTy) -> Option<Value> {
        match ty {
            ValTy::Scalar(s) => Some(self.to_bool(deopt_ip, val, s)),
            ValTy::Str => {
                let invalid = self.b.ins().icmp_imm_s(IntCC::Equal, val, 0);
                self.guard_zero(deopt_ip, invalid);
                let shifted = self
                    .b
                    .ins()
                    .ushr_imm_s(val, super::string_summary::LENGTH_SHIFT);
                let len = self
                    .b
                    .ins()
                    .band_imm_u(shifted, super::string_summary::LENGTH_MASK as i64);
                let nonempty = self.b.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
                let multiple = self.b.ins().icmp_imm_s(IntCC::NotEqual, len, 1);
                let first = self.b.ins().band_imm_u(val, 255);
                let not_zero = self.b.ins().icmp_imm_s(IntCC::NotEqual, first, b'0' as i64);
                let truthy = self.b.ins().bor(multiple, not_zero);
                Some(self.b.ins().band(nonempty, truthy))
            }
            _ => None,
        }
    }

    fn slot_ty(&self, o: Operand) -> Option<ValTy> {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => {
                let idx = *self.slot_index.get(&i)?;
                Some(self.slots[idx].1)
            }
            _ => None,
        }
    }

    fn write_operand(&mut self, o: Operand, val: Value) -> Option<()> {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => {
                let idx = *self.slot_index.get(&i)?;
                // A changed string slot must be recoverable at every exit.
                // Read-only metadata inspection alone needs no owner table.
                if self.slots[idx].1 == ValTy::Str {
                    *self.string_owners = true;
                }
                self.b.def_var(self.vars[idx], val);
                Some(())
            }
            Operand::Unused => Some(()),
            _ => None,
        }
    }

    fn to_bool(&mut self, deopt_ip: usize, val: Value, ty: ScalarTy) -> Value {
        match ty {
            ScalarTy::Bool => val,
            ScalarTy::Int => self.b.ins().icmp_imm_s(IntCC::NotEqual, val, 0),
            ScalarTy::Float => {
                let is_nan = self.b.ins().fcmp(FloatCC::Unordered, val, val);
                let ok_blk = self.b.create_block();
                let deopt = self.deopt_block(deopt_ip);
                self.b.ins().brif(is_nan, deopt, &[], ok_blk, &[]);
                self.b.switch_to_block(ok_blk);
                let zero = self.b.ins().f64const(0.0);
                self.b.ins().fcmp(FloatCC::NotEqual, val, zero)
            }
        }
    }

    fn as_f64(&mut self, val: Value, ty: ScalarTy) -> Value {
        match ty {
            ScalarTy::Float => val,
            ScalarTy::Int => self.b.ins().fcvt_from_sint(types::F64, val),
            ScalarTy::Bool => {
                let ext = self.b.ins().uextend(types::I64, val);
                self.b.ins().fcvt_from_sint(types::F64, ext)
            }
        }
    }

    fn check_ctx_status(&mut self, deopt_ip: usize) {
        let st = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.ctx_ptr,
            OFF_STATUS,
        );
        let failed = self
            .b
            .ins()
            .icmp_imm_s(IntCC::NotEqual, st, STATUS_OK as i64);
        self.guard_zero(deopt_ip, failed);
    }

    fn emit_arr_get(
        &mut self,
        deopt_ip: usize,
        arr_ptr: Value,
        idx: Value,
        elem_ty: ScalarTy,
    ) -> Value {
        let fref = match elem_ty {
            ScalarTy::Int => self.helpers.arr_get_int,
            ScalarTy::Float => self.helpers.arr_get_float,
            ScalarTy::Bool => self.helpers.arr_get_bool,
        };
        let call = self.b.ins().call(fref, &[arr_ptr, idx, self.ctx_ptr]);
        let val = self.b.inst_results(call)[0];
        self.check_ctx_status(deopt_ip);
        val
    }

    fn emit_arr_set(
        &mut self,
        deopt_ip: usize,
        arr_ptr: Value,
        idx: Value,
        val: Value,
        elem_ty: ScalarTy,
    ) {
        let fref = match elem_ty {
            ScalarTy::Int => self.helpers.arr_set_int,
            ScalarTy::Float => self.helpers.arr_set_float,
            ScalarTy::Bool => self.helpers.arr_set_bool,
        };
        let call = self.b.ins().call(fref, &[arr_ptr, idx, val]);
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
    }

    fn emit_arr_push(&mut self, deopt_ip: usize, arr_ptr: Value, val: Value, elem_ty: ScalarTy) {
        let fref = match elem_ty {
            ScalarTy::Int => self.helpers.arr_push_int,
            ScalarTy::Float => self.helpers.arr_push_float,
            ScalarTy::Bool => self.helpers.arr_push_bool,
        };
        let call = self.b.ins().call(fref, &[arr_ptr, val]);
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
    }

    fn emit_assoc_get(
        &mut self,
        deopt_ip: usize,
        arr_ptr: Value,
        acc: AssocAccess,
    ) -> Option<Value> {
        *self.string_owners = true;
        let fref = match acc.ty {
            ValTy::Scalar(ScalarTy::Int) => self.helpers.assoc_get_int,
            ValTy::Scalar(ScalarTy::Float) => self.helpers.assoc_get_float,
            ValTy::Scalar(ScalarTy::Bool) => self.helpers.assoc_get_bool,
            ValTy::Str => self.helpers.assoc_get_str,
            _ => return None,
        };
        let lit_idx = self.b.ins().iconst(types::I32, acc.lit_idx as i64);
        let key_hash = self.b.ins().iconst(types::I64, acc.key_hash as i64);
        let call = self
            .b
            .ins()
            .call(fref, &[arr_ptr, lit_idx, key_hash, self.ctx_ptr]);
        let val = self.b.inst_results(call)[0];
        self.check_ctx_status(deopt_ip);
        Some(val)
    }

    fn emit_assoc_set(
        &mut self,
        deopt_ip: usize,
        arr_ptr: Value,
        acc: AssocAccess,
        val: Value,
        elem_ty: ScalarTy,
    ) {
        *self.string_owners = true;
        let fref = match elem_ty {
            ScalarTy::Int => self.helpers.assoc_set_int,
            ScalarTy::Float => self.helpers.assoc_set_float,
            ScalarTy::Bool => self.helpers.assoc_set_bool,
        };
        let lit_idx = self.b.ins().iconst(types::I32, acc.lit_idx as i64);
        let key_hash = self.b.ins().iconst(types::I64, acc.key_hash as i64);
        let call = self
            .b
            .ins()
            .call(fref, &[arr_ptr, lit_idx, key_hash, val, self.ctx_ptr]);
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
    }

    fn load_class_id(&mut self, class_slot: u8) -> Value {
        self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.ctx_ptr,
            OFF_CLASS_IDS + (class_slot as i32) * 4,
        )
    }

    fn emit_obj_get(&mut self, deopt_ip: usize, obj_ptr: Value, acc: PropAccess) -> Option<Value> {
        let fref = match acc.ty {
            ValTy::Scalar(ScalarTy::Int) => self.helpers.obj_get_int,
            ValTy::Scalar(ScalarTy::Float) => self.helpers.obj_get_float,
            ValTy::Scalar(ScalarTy::Bool) => self.helpers.obj_get_bool,
            ValTy::Str => self.helpers.obj_get_str,
            _ => return None,
        };
        let cid = self.load_class_id(acc.class_slot);
        let slot = self.b.ins().iconst(types::I32, acc.slot as i64);
        let call = self.b.ins().call(fref, &[obj_ptr, cid, slot, self.ctx_ptr]);
        let val = self.b.inst_results(call)[0];
        self.check_ctx_status(deopt_ip);
        Some(val)
    }

    fn emit_obj_set(
        &mut self,
        deopt_ip: usize,
        obj_ptr: Value,
        acc: PropAccess,
        val: Value,
    ) -> Option<()> {
        let fref = match acc.ty {
            ValTy::Scalar(ScalarTy::Int) => self.helpers.obj_set_int,
            ValTy::Scalar(ScalarTy::Float) => self.helpers.obj_set_float,
            ValTy::Scalar(ScalarTy::Bool) => self.helpers.obj_set_bool,
            _ => return None,
        };
        let cid = self.load_class_id(acc.class_slot);
        let slot = self.b.ins().iconst(types::I32, acc.slot as i64);
        let call = self.b.ins().call(fref, &[obj_ptr, cid, slot, val]);
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
        Some(())
    }

    fn emit_obj_add_int(&mut self, deopt_ip: usize, obj_ptr: Value, acc: PropAccess, delta: Value) {
        let cid = self.load_class_id(acc.class_slot);
        let slot = self.b.ins().iconst(types::I32, acc.slot as i64);
        let call = self
            .b
            .ins()
            .call(self.helpers.obj_add_int, &[obj_ptr, cid, slot, delta]);
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
    }

    fn str_buf_id(&self, o: Operand) -> Option<usize> {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => self
                .str_buf_index
                .get(&i)
                .map(|&id| id + self.str_buf_offset),
            _ => None,
        }
    }

    fn emit_str_buf_ptr(&mut self, buf_id: usize) -> Value {
        let id = self.b.ins().iconst(types::I32, buf_id as i64);
        let call = self
            .b
            .ins()
            .call(self.helpers.str_buf_ptr, &[id, self.ctx_ptr]);
        self.b.inst_results(call)[0]
    }

    fn emit_str_reset(&mut self, deopt_ip: usize, dst: Value, val: Value, ty: ValTy) -> Option<()> {
        let call = match ty {
            ValTy::Str => self.b.ins().call(self.helpers.str_reset_str, &[dst, val]),
            ValTy::Scalar(ScalarTy::Int) => {
                self.b.ins().call(self.helpers.str_reset_int, &[dst, val])
            }
            ValTy::Scalar(ScalarTy::Float) => self
                .b
                .ins()
                .call(self.helpers.str_reset_float, &[dst, val, self.ctx_ptr]),
            ValTy::Scalar(ScalarTy::Bool) => {
                self.b.ins().call(self.helpers.str_reset_bool, &[dst, val])
            }
            _ => return None,
        };
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
        Some(())
    }

    fn emit_str_append(
        &mut self,
        deopt_ip: usize,
        dst: Value,
        val: Value,
        ty: ValTy,
    ) -> Option<()> {
        let call = match ty {
            ValTy::Str => self.b.ins().call(self.helpers.str_append_str, &[dst, val]),
            ValTy::Scalar(ScalarTy::Int) => {
                self.b.ins().call(self.helpers.str_append_int, &[dst, val])
            }
            ValTy::Scalar(ScalarTy::Float) => self
                .b
                .ins()
                .call(self.helpers.str_append_float, &[dst, val, self.ctx_ptr]),
            ValTy::Scalar(ScalarTy::Bool) => {
                self.b.ins().call(self.helpers.str_append_bool, &[dst, val])
            }
            _ => return None,
        };
        let rc = self.b.inst_results(call)[0];
        let failed = self.b.ins().icmp_imm_s(IntCC::NotEqual, rc, 0);
        self.guard_zero(deopt_ip, failed);
        Some(())
    }

    /// Write a `ValTy::Str` or scalar into `dst_op`, cloning into `dst_op`'s own
    /// `JitStrPool` buffer when `dst_op` is tracked in `str_buf_index` (preserving PHP COW).
    fn write_val_cow(
        &mut self,
        deopt_ip: usize,
        dst_op: Operand,
        val: Value,
        ty: ValTy,
    ) -> Option<()> {
        if ty == ValTy::Str
            && let Some(buf_id) = self.str_buf_id(dst_op)
        {
            let dst = self.emit_str_buf_ptr(buf_id);
            self.emit_str_reset(deopt_ip, dst, val, ValTy::Str)?;
            return self.write_operand(dst_op, dst);
        }
        self.write_operand(dst_op, val)
    }

    fn jump_to(&mut self, current_ip: usize, target_ip: usize) -> Option<()> {
        let dest = self.target_block(target_ip)?;
        if target_ip <= current_ip
            && let Some(cd_var) = self.countdown
        {
            let cd = self.b.use_var(cd_var);
            let next = self.b.ins().iadd_imm_s(cd, -1);
            self.b.def_var(cd_var, next);
            let hit = self.b.ins().icmp_imm_s(IntCC::Equal, next, 0);
            let poll_blk = self.b.create_block();
            self.b.ins().brif(hit, poll_blk, &[], dest, &[]);

            self.b.switch_to_block(poll_blk);
            let reset = self.b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
            self.b.def_var(cd_var, reset);
            let interrupted = load_interrupt_flag(self.b, self.ptr_ty, self.ctx_ptr);
            let deopt = self.deopt_block(target_ip);
            self.b.ins().brif(interrupted, deopt, &[], dest, &[]);
        } else {
            self.b.ins().jump(dest, &[]);
        }
        Some(())
    }

    fn branch_on(
        &mut self,
        current_ip: usize,
        cond: Value,
        then_ip: usize,
        else_ip: usize,
    ) -> Option<()> {
        let then_back = then_ip <= current_ip;
        let else_back = else_ip <= current_ip;
        let then_blk = if then_back {
            self.b.create_block()
        } else {
            self.target_block(then_ip)?
        };
        let else_blk = if else_back {
            self.b.create_block()
        } else {
            self.target_block(else_ip)?
        };
        self.b.ins().brif(cond, then_blk, &[], else_blk, &[]);
        if then_back {
            self.b.switch_to_block(then_blk);
            self.jump_to(current_ip, then_ip)?;
        }
        if else_back {
            self.b.switch_to_block(else_blk);
            self.jump_to(current_ip, else_ip)?;
        }
        Some(())
    }

    fn lower_binary(
        &mut self,
        deopt_ip: usize,
        code: Opcode,
        a: Value,
        aty: ScalarTy,
        b_val: Value,
        bty: ScalarTy,
    ) -> Option<(Value, ScalarTy)> {
        use Opcode::*;
        match (code, aty, bty) {
            (Add, ScalarTy::Int, ScalarTy::Int) => {
                let (res, of) = self.b.ins().sadd_overflow(a, b_val);
                self.guard_zero(deopt_ip, of);
                Some((res, ScalarTy::Int))
            }
            (Sub, ScalarTy::Int, ScalarTy::Int) => {
                let (res, of) = self.b.ins().ssub_overflow(a, b_val);
                self.guard_zero(deopt_ip, of);
                Some((res, ScalarTy::Int))
            }
            (Mul, ScalarTy::Int, ScalarTy::Int) => {
                let (res, of) = self.b.ins().smul_overflow(a, b_val);
                self.guard_zero(deopt_ip, of);
                Some((res, ScalarTy::Int))
            }
            (Add, ScalarTy::Float, _) | (Add, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((self.b.ins().fadd(fa, fb), ScalarTy::Float))
            }
            (Sub, ScalarTy::Float, _) | (Sub, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((self.b.ins().fsub(fa, fb), ScalarTy::Float))
            }
            (Mul, ScalarTy::Float, _) | (Mul, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((self.b.ins().fmul(fa, fb), ScalarTy::Float))
            }
            (Div, ScalarTy::Float, _) | (Div, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                let zero = self.b.ins().f64const(0.0);
                let is_zero = self.b.ins().fcmp(FloatCC::Equal, fb, zero);
                self.guard_zero(deopt_ip, is_zero);
                Some((self.b.ins().fdiv(fa, fb), ScalarTy::Float))
            }
            (Mod, ScalarTy::Int, ScalarTy::Int) => {
                let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, b_val, 0);
                self.guard_zero(deopt_ip, is_zero);
                let is_neg1 = self.b.ins().icmp_imm_s(IntCC::Equal, b_val, -1);
                let neg1_blk = self.b.create_block();
                let rem_blk = self.b.create_block();
                let merge = self.b.create_block();
                self.b.append_block_param(merge, types::I64);
                self.b.ins().brif(is_neg1, neg1_blk, &[], rem_blk, &[]);

                self.b.switch_to_block(neg1_blk);
                let z = self.b.ins().iconst(types::I64, 0);
                self.b.ins().jump(merge, &[z.into()]);

                self.b.switch_to_block(rem_blk);
                let r = self.b.ins().srem(a, b_val);
                self.b.ins().jump(merge, &[r.into()]);

                self.b.switch_to_block(merge);
                Some((self.b.block_params(merge)[0], ScalarTy::Int))
            }
            (Sl, ScalarTy::Int, ScalarTy::Int) => {
                let ok = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, b_val, 64);
                self.guard_nonzero(deopt_ip, ok);
                Some((self.b.ins().ishl(a, b_val), ScalarTy::Int))
            }
            (Sr, ScalarTy::Int, ScalarTy::Int) => {
                let ok = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, b_val, 64);
                self.guard_nonzero(deopt_ip, ok);
                Some((self.b.ins().sshr(a, b_val), ScalarTy::Int))
            }
            (BwAnd, ScalarTy::Int, ScalarTy::Int) => {
                Some((self.b.ins().band(a, b_val), ScalarTy::Int))
            }
            (BwOr, ScalarTy::Int, ScalarTy::Int) => {
                Some((self.b.ins().bor(a, b_val), ScalarTy::Int))
            }
            (BwXor, ScalarTy::Int, ScalarTy::Int) => {
                Some((self.b.ins().bxor(a, b_val), ScalarTy::Int))
            }
            (IsIdentical, ScalarTy::Int, ScalarTy::Int)
            | (IsEqual, ScalarTy::Int, ScalarTy::Int) => {
                Some((self.b.ins().icmp(IntCC::Equal, a, b_val), ScalarTy::Bool))
            }
            (IsNotIdentical, ScalarTy::Int, ScalarTy::Int)
            | (IsNotEqual, ScalarTy::Int, ScalarTy::Int) => {
                Some((self.b.ins().icmp(IntCC::NotEqual, a, b_val), ScalarTy::Bool))
            }
            (IsSmaller, ScalarTy::Int, ScalarTy::Int) => Some((
                self.b.ins().icmp(IntCC::SignedLessThan, a, b_val),
                ScalarTy::Bool,
            )),
            (IsSmallerOrEqual, ScalarTy::Int, ScalarTy::Int) => Some((
                self.b.ins().icmp(IntCC::SignedLessThanOrEqual, a, b_val),
                ScalarTy::Bool,
            )),
            (Spaceship, ScalarTy::Int, ScalarTy::Int) => {
                let lt = self.b.ins().icmp(IntCC::SignedLessThan, a, b_val);
                let gt = self.b.ins().icmp(IntCC::SignedGreaterThan, a, b_val);
                let lt64 = self.b.ins().uextend(types::I64, lt);
                let gt64 = self.b.ins().uextend(types::I64, gt);
                Some((self.b.ins().isub(gt64, lt64), ScalarTy::Int))
            }
            (IsIdentical, ScalarTy::Bool, ScalarTy::Bool)
            | (IsEqual, ScalarTy::Bool, ScalarTy::Bool) => {
                Some((self.b.ins().icmp(IntCC::Equal, a, b_val), ScalarTy::Bool))
            }
            (IsNotIdentical, ScalarTy::Bool, ScalarTy::Bool)
            | (IsNotEqual, ScalarTy::Bool, ScalarTy::Bool) => {
                Some((self.b.ins().icmp(IntCC::NotEqual, a, b_val), ScalarTy::Bool))
            }
            (IsSmaller, ScalarTy::Bool, ScalarTy::Bool) => Some((
                self.b.ins().icmp(IntCC::UnsignedLessThan, a, b_val),
                ScalarTy::Bool,
            )),
            (IsSmallerOrEqual, ScalarTy::Bool, ScalarTy::Bool) => Some((
                self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, a, b_val),
                ScalarTy::Bool,
            )),
            (Spaceship, ScalarTy::Bool, ScalarTy::Bool) => {
                let a64 = self.b.ins().uextend(types::I64, a);
                let b64 = self.b.ins().uextend(types::I64, b_val);
                Some((self.b.ins().isub(a64, b64), ScalarTy::Int))
            }
            (IsIdentical, ScalarTy::Float, ScalarTy::Float) => {
                Some((self.b.ins().fcmp(FloatCC::Equal, a, b_val), ScalarTy::Bool))
            }
            (IsNotIdentical, ScalarTy::Float, ScalarTy::Float) => Some((
                self.b.ins().fcmp(FloatCC::NotEqual, a, b_val),
                ScalarTy::Bool,
            )),
            (IsIdentical, _, _) => Some((self.b.ins().iconst(types::I8, 0), ScalarTy::Bool)),
            (IsNotIdentical, _, _) => Some((self.b.ins().iconst(types::I8, 1), ScalarTy::Bool)),
            (IsEqual, ScalarTy::Float, _) | (IsEqual, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((self.b.ins().fcmp(FloatCC::Equal, fa, fb), ScalarTy::Bool))
            }
            (IsNotEqual, ScalarTy::Float, _) | (IsNotEqual, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((self.b.ins().fcmp(FloatCC::NotEqual, fa, fb), ScalarTy::Bool))
            }
            (IsSmaller, ScalarTy::Float, _) | (IsSmaller, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((self.b.ins().fcmp(FloatCC::LessThan, fa, fb), ScalarTy::Bool))
            }
            (IsSmallerOrEqual, ScalarTy::Float, _) | (IsSmallerOrEqual, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                Some((
                    self.b.ins().fcmp(FloatCC::LessThanOrEqual, fa, fb),
                    ScalarTy::Bool,
                ))
            }
            (Spaceship, ScalarTy::Float, _) | (Spaceship, _, ScalarTy::Float) => {
                let fa = self.as_f64(a, aty);
                let fb = self.as_f64(b_val, bty);
                let eq = self.b.ins().fcmp(FloatCC::Equal, fa, fb);
                let lt = self.b.ins().fcmp(FloatCC::LessThan, fa, fb);
                let neg1 = self.b.ins().iconst(types::I64, -1);
                let pos1 = self.b.ins().iconst(types::I64, 1);
                let zero = self.b.ins().iconst(types::I64, 0);
                let lt_or_gt = self.b.ins().select(lt, neg1, pos1);
                Some((self.b.ins().select(eq, zero, lt_or_gt), ScalarTy::Int))
            }
            _ => None,
        }
    }

    fn guard_zero(&mut self, deopt_ip: usize, flag: Value) {
        let ok = self.b.create_block();
        let deopt = self.deopt_block(deopt_ip);
        self.b.ins().brif(flag, deopt, &[], ok, &[]);
        self.b.switch_to_block(ok);
    }

    fn guard_nonzero(&mut self, deopt_ip: usize, flag: Value) {
        let ok = self.b.create_block();
        let deopt = self.deopt_block(deopt_ip);
        self.b.ins().brif(flag, ok, &[], deopt, &[]);
        self.b.switch_to_block(ok);
    }

    /// Inline an acyclic helper function (full CFG with branches, multiple
    /// `Return`s, Tier-4/5 builtin intrinsics, associative-array reads, and
    /// Tier-7 string/rope builders) right at `do_fcall_ip`.
    /// Any deopt inside the helper jumps to `site.init_ip` (0 side effects).
    fn lower_inlined_func(&mut self, site: &InlinedFuncSite, call_result: Operand) -> Option<()> {
        let c_oa = &site.callee_oa;
        let c_plan = &site.plan;
        // Preserve root caller's `init_ip` across depth-2 nested inlining so any
        // deopt anywhere inside a nested helper replays from the top-level call.
        let deopt_ip = self.deopt_override.unwrap_or(site.init_ip);

        // 1. Evaluate all caller arguments BEFORE swapping `ctx.literals`.
        let mut arg_vals = Vec::with_capacity(site.arg_ops.len());
        for &(_, arg_op, _) in &site.arg_ops {
            let (v, ty) = self.read_val(arg_op)?;
            arg_vals.push((v, ty));
        }

        // 2. Swap `ctx.literals` to the callee's literals slice if needed (`PROCESS_JIT`-safe).
        let saved_lits = if let Some(lit_slot) = site.lit_slot {
            let saved = self.b.ins().load(
                self.ptr_ty,
                MemFlagsData::trusted(),
                self.ctx_ptr,
                OFF_LITERALS,
            );
            let ptr_bytes = self.ptr_ty.bytes() as i32;
            let callee_lits = self.b.ins().load(
                self.ptr_ty,
                MemFlagsData::trusted(),
                self.ctx_ptr,
                OFF_INLINED_LITS + (lit_slot as i32) * ptr_bytes,
            );
            self.b.ins().store(
                MemFlagsData::trusted(),
                callee_lits,
                self.ctx_ptr,
                OFF_LITERALS,
            );
            Some(saved)
        } else {
            None
        };

        // 3. Declare fresh SSA variables for the callee's slots and bind parameters
        //    (cloning any mutable `ValTy::Str` param into its own callee `JitStrPool` slot).
        let c_vars = declare_slot_vars(self.b, &c_plan.slots, self.ptr_ty);
        let c_buf_base = self.callee_str_buf_base;
        for (idx, &(php_slot, ty)) in c_plan.slots.iter().enumerate() {
            if (php_slot as usize) < arg_vals.len() {
                let (v, vty) = arg_vals[php_slot as usize];
                if ty == ValTy::Str
                    && let Some(&c_bid) = c_plan.str_buf_index.get(&php_slot)
                {
                    let dst = self.emit_str_buf_ptr(c_buf_base + c_bid);
                    self.emit_str_reset(deopt_ip, dst, v, vty)?;
                    self.b.def_var(c_vars[idx], dst);
                } else {
                    self.b.def_var(c_vars[idx], v);
                }
            } else {
                let z = zero_val(self.b, ty, self.ptr_ty);
                self.b.def_var(c_vars[idx], z);
            }
        }

        // 4. Lower the callee CFG via a child `Lowerer` targeting `join_blk`.
        let c_blocks = create_ip_blocks(self.b, &c_plan.reachable);
        let join_blk = self.b.create_block();
        if let Some(rty) = c_plan.ret_ty {
            self.b
                .append_block_param(join_blk, cl_val_type(rty, self.ptr_ty));
        }
        self.b.ins().jump(c_blocks[&0], &[]);

        let mut child_exits = HashMap::new();
        for &cold_ip in &c_plan.cold_deopts {
            let dblk = self.deopt_block(deopt_ip);
            child_exits.insert(cold_ip as u32, dblk);
        }
        let mut child = Lowerer {
            b: self.b,
            oa: c_oa,
            ptr_ty: self.ptr_ty,
            helpers: self.helpers,
            slots: &c_plan.slots,
            slot_index: &c_plan.slot_index,
            vars: &c_vars,
            iter_vars: &[],
            fe_iter_index: &c_plan.fe_iter_index,
            str_buf_index: &c_plan.str_buf_index,
            str_buf_offset: c_buf_base,
            callee_str_buf_base: c_buf_base + c_plan.str_buf_slots.len(),
            ip_blocks: &c_blocks,
            exit_blocks: &child_exits,
            ctx_ptr: self.ctx_ptr,
            countdown: None,
            self_ref: None,
            self_calls: &[],
            prop_accesses: &c_plan.prop_accesses,
            assoc_accesses: &c_plan.assoc_accesses,
            inlined_methods: &[],
            inlined_funcs: &c_plan.inlined_funcs,
            builtin_intrinsics: &c_plan.builtin_intrinsics,
            ret_ty: c_plan.ret_ty,
            ret_widen_float: c_plan.ret_widen_float,
            param_count: c_plan.param_tys.len(),
            is_recursive: false,
            deopt_override: Some(deopt_ip),
            return_join_block: Some(join_blk),
            deopt_blocks: self.deopt_blocks,
        };
        child.lower_blocks(&c_plan.reachable)?;

        // 5. Restore caller's `ctx.literals` and write back return value (COW-safe for `ValTy::Str`).
        self.b.switch_to_block(join_blk);
        if let Some(saved) = saved_lits {
            self.b
                .ins()
                .store(MemFlagsData::trusted(), saved, self.ctx_ptr, OFF_LITERALS);
        }
        if let Some(rty) = c_plan.ret_ty {
            let rv = self.b.block_params(join_blk)[0];
            self.write_val_cow(deopt_ip, call_result, rv, rty)?;
        }
        Some(())
    }

    /// Inline a verified straight-line method body right at `do_fcall_ip`.
    fn lower_inlined_method(
        &mut self,
        site: &InlinedMethodSite,
        call_result: Operand,
    ) -> Option<()> {
        let (obj_ptr, _) = self.read_val(site.obj_op)?;
        let deopt_ip = site.init_ip;

        let m_vars: Vec<Variable> = site
            .local_slots
            .iter()
            .map(|&(_, ty)| self.b.declare_var(cl_scalar_type(ty)))
            .collect();
        for (idx, &(php_slot, ty)) in site.local_slots.iter().enumerate() {
            if (php_slot as usize) < site.arg_ops.len() {
                let (_, arg_op, _) = site.arg_ops[php_slot as usize];
                let (v, _) = self.read_scalar(arg_op)?;
                self.b.def_var(m_vars[idx], v);
            } else {
                let z = zero_val(self.b, ValTy::Scalar(ty), self.ptr_ty);
                self.b.def_var(m_vars[idx], z);
            }
        }

        let m_oa = &site.m_oa;
        let read_m = |this: &mut Self, o: Operand| -> Option<(Value, ScalarTy)> {
            match o {
                Operand::Const(c) => match m_oa.literals.get(c as usize)? {
                    Zval::Long(n) => Some((this.b.ins().iconst(types::I64, *n), ScalarTy::Int)),
                    Zval::Double(d) => Some((this.b.ins().f64const(*d), ScalarTy::Float)),
                    Zval::Bool(v) => {
                        Some((this.b.ins().iconst(types::I8, *v as i64), ScalarTy::Bool))
                    }
                    _ => None,
                },
                Operand::Cv(i) | Operand::Tmp(i) => {
                    let idx = *site.local_slot_index.get(&i)?;
                    Some((this.b.use_var(m_vars[idx]), site.local_slots[idx].1))
                }
                _ => None,
            }
        };
        let write_m = |this: &mut Self, o: Operand, val: Value| -> Option<()> {
            match o {
                Operand::Cv(i) | Operand::Tmp(i) => {
                    let idx = *site.local_slot_index.get(&i)?;
                    this.b.def_var(m_vars[idx], val);
                    Some(())
                }
                Operand::Unused => Some(()),
                _ => None,
            }
        };

        use Opcode::*;
        for (mip, mop) in m_oa.ops.iter().enumerate() {
            match mop.code {
                Nop | Free | OpData | Recv | RecvInit => {}
                Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsIdentical
                | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual
                | Spaceship => {
                    let (a, aty) = read_m(self, mop.op1)?;
                    let (b, bty) = read_m(self, mop.op2)?;
                    let (r, _) = self.lower_binary(deopt_ip, mop.code, a, aty, b, bty)?;
                    write_m(self, mop.result, r)?;
                }
                BwNot => {
                    let (a, _) = read_m(self, mop.op1)?;
                    let r = self.b.ins().bnot(a);
                    write_m(self, mop.result, r)?;
                }
                Bool => {
                    let (a, aty) = read_m(self, mop.op1)?;
                    let r = self.to_bool(deopt_ip, a, aty);
                    write_m(self, mop.result, r)?;
                }
                BoolNot => {
                    let (a, aty) = read_m(self, mop.op1)?;
                    let t = self.to_bool(deopt_ip, a, aty);
                    let one = self.b.ins().iconst(types::I8, 1);
                    let r = self.b.ins().bxor(t, one);
                    write_m(self, mop.result, r)?;
                }
                Cast => {
                    let (a, aty) = read_m(self, mop.op1)?;
                    let r = match mop.ext {
                        CAST_LONG => match aty {
                            ScalarTy::Int => a,
                            ScalarTy::Bool => self.b.ins().uextend(types::I64, a),
                            ScalarTy::Float => return None,
                        },
                        CAST_DOUBLE => self.as_f64(a, aty),
                        CAST_BOOL => self.to_bool(deopt_ip, a, aty),
                        _ => return None,
                    };
                    write_m(self, mop.result, r)?;
                }
                QmAssign | CopyTmp => {
                    let (a, _) = read_m(self, mop.op1)?;
                    write_m(self, mop.result, a)?;
                }
                VerifyReturnType => {
                    if !mop.op1.is_unused() {
                        let (a, aty) = read_m(self, mop.op1)?;
                        let dst_is_float = match mop.result {
                            Operand::Cv(i) | Operand::Tmp(i) => site
                                .local_slot_index
                                .get(&i)
                                .is_some_and(|&idx| site.local_slots[idx].1 == ScalarTy::Float),
                            _ => false,
                        };
                        let r = if (site.ret_widen_float || dst_is_float) && aty == ScalarTy::Int {
                            self.b.ins().fcvt_from_sint(types::F64, a)
                        } else {
                            a
                        };
                        write_m(self, mop.result, r)?;
                    }
                }
                Assign => {
                    let (v, _) = read_m(self, mop.op2)?;
                    write_m(self, mop.op1, v)?;
                    write_m(self, mop.result, v)?;
                }
                AssignOp => {
                    let (a, aty) = read_m(self, mop.op1)?;
                    let (b, bty) = read_m(self, mop.op2)?;
                    let (r, _) =
                        self.lower_binary(deopt_ip, opcode_from_ext(mop.ext), a, aty, b, bty)?;
                    write_m(self, mop.op1, r)?;
                    write_m(self, mop.result, r)?;
                }
                PreInc | PreDec | PostInc | PostDec => {
                    let (a, aty) = read_m(self, mop.op1)?;
                    let inc = matches!(mop.code, PreInc | PostInc);
                    let next = match aty {
                        ScalarTy::Int => {
                            let one = self.b.ins().iconst(types::I64, 1);
                            let (r, of) = if inc {
                                self.b.ins().sadd_overflow(a, one)
                            } else {
                                self.b.ins().ssub_overflow(a, one)
                            };
                            self.guard_zero(deopt_ip, of);
                            r
                        }
                        ScalarTy::Float => {
                            let one = self.b.ins().f64const(1.0);
                            if inc {
                                self.b.ins().fadd(a, one)
                            } else {
                                self.b.ins().fsub(a, one)
                            }
                        }
                        ScalarTy::Bool => return None,
                    };
                    write_m(self, mop.op1, next)?;
                    let res = if matches!(mop.code, PreInc | PreDec) {
                        next
                    } else {
                        a
                    };
                    write_m(self, mop.result, res)?;
                }
                FetchObjR => {
                    let acc = *site.prop_accesses.get(&mip)?;
                    let v = self.emit_obj_get(deopt_ip, obj_ptr, acc)?;
                    write_m(self, mop.result, v)?;
                }
                AssignObj => {
                    let acc = *site.prop_accesses.get(&mip)?;
                    let (v, _) = read_m(self, m_oa.ops[mip + 1].op1)?;
                    self.emit_obj_set(deopt_ip, obj_ptr, acc, v)?;
                }
                AssignObjOp => {
                    let acc = *site.prop_accesses.get(&mip)?;
                    let acc_scalar = acc.ty.as_scalar()?;
                    let (rhs, rhs_ty) = read_m(self, m_oa.ops[mip + 1].op1)?;
                    let bin = opcode_from_ext(mop.ext);
                    if bin == Add && acc_scalar == ScalarTy::Int && rhs_ty == ScalarTy::Int {
                        self.emit_obj_add_int(deopt_ip, obj_ptr, acc, rhs);
                    } else {
                        let cur = self.emit_obj_get(deopt_ip, obj_ptr, acc)?;
                        let (next, _) =
                            self.lower_binary(deopt_ip, bin, cur, acc_scalar, rhs, rhs_ty)?;
                        self.emit_obj_set(deopt_ip, obj_ptr, acc, next)?;
                    }
                }
                PreIncObj | PostIncObj | PreDecObj | PostDecObj => {
                    let acc = *site.prop_accesses.get(&mip)?;
                    let acc_scalar = acc.ty.as_scalar()?;
                    let inc = matches!(mop.code, PreIncObj | PostIncObj);
                    if mop.result.is_unused() && acc_scalar == ScalarTy::Int {
                        let delta = self.b.ins().iconst(types::I64, if inc { 1 } else { -1 });
                        self.emit_obj_add_int(deopt_ip, obj_ptr, acc, delta);
                    } else {
                        let cur = self.emit_obj_get(deopt_ip, obj_ptr, acc)?;
                        let next = match acc_scalar {
                            ScalarTy::Int => {
                                let one = self.b.ins().iconst(types::I64, 1);
                                let (r, of) = if inc {
                                    self.b.ins().sadd_overflow(cur, one)
                                } else {
                                    self.b.ins().ssub_overflow(cur, one)
                                };
                                self.guard_zero(deopt_ip, of);
                                r
                            }
                            ScalarTy::Float => {
                                let one = self.b.ins().f64const(1.0);
                                if inc {
                                    self.b.ins().fadd(cur, one)
                                } else {
                                    self.b.ins().fsub(cur, one)
                                }
                            }
                            ScalarTy::Bool => return None,
                        };
                        self.emit_obj_set(deopt_ip, obj_ptr, acc, next)?;
                        let res = if matches!(mop.code, PreIncObj | PreDecObj) {
                            next
                        } else {
                            cur
                        };
                        write_m(self, mop.result, res)?;
                    }
                }
                Return => {
                    if let Some(rty) = site.ret_ty {
                        let (v, vty) = read_m(self, mop.op1)?;
                        let v = if rty == ScalarTy::Float && vty == ScalarTy::Int {
                            self.b.ins().fcvt_from_sint(types::F64, v)
                        } else {
                            v
                        };
                        self.write_operand(call_result, v)?;
                    }
                    break;
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// Lower a Tier-4 native builtin call intrinsic directly to Cranelift IR
    fn read_builtin_arg(&mut self, deopt_ip: usize, arg: BuiltinArg) -> Option<(Value, ValTy)> {
        match arg {
            BuiltinArg::Direct(opnd) => self.read_val(opnd),
            BuiltinArg::Dim {
                dim_ip,
                arr_slot,
                key_op,
                ..
            } => {
                let (arr_ptr, arr_ty) = self.read_val(Operand::Cv(arr_slot))?;
                match arr_ty {
                    ValTy::AssocArr => {
                        let acc = *self.assoc_accesses.get(&dim_ip)?;
                        Some((self.emit_assoc_get(deopt_ip, arr_ptr, acc)?, acc.ty))
                    }
                    ValTy::PackedArr(elem_ty) => {
                        let (idx, _) = self.read_scalar(key_op)?;
                        Some((
                            self.emit_arr_get(deopt_ip, arr_ptr, idx, elem_ty),
                            ValTy::Scalar(elem_ty),
                        ))
                    }
                    _ => None,
                }
            }
            BuiltinArg::Prop {
                prop_ip, obj_op, ..
            } => {
                let acc = *self.prop_accesses.get(&prop_ip)?;
                let obj_ptr = self.read_obj_ptr(obj_op)?;
                Some((self.emit_obj_get(deopt_ip, obj_ptr, acc)?, acc.ty))
            }
        }
    }

    fn read_builtin_scalar(
        &mut self,
        deopt_ip: usize,
        arg: BuiltinArg,
    ) -> Option<(Value, ScalarTy)> {
        let (v, ty) = self.read_builtin_arg(deopt_ip, arg)?;
        Some((v, ty.as_scalar()?))
    }

    /// Lower a Tier-4 / Tier-5 native builtin intrinsic directly to Cranelift IR
    /// or a fast C-ABI math/string helper. Any deopt guard jumps to `site.init_ip`.
    fn lower_builtin_intrinsic(
        &mut self,
        site: &BuiltinIntrinsicSite,
        call_result: Operand,
    ) -> Option<()> {
        use BuiltinIntrinsicKind::*;
        let deopt_ip = site.init_ip;

        let res = match site.kind {
            Abs => {
                let (_, arg0, ty0) = site.arg_ops[0];
                let (v, _) = self.read_builtin_scalar(deopt_ip, arg0)?;
                match ty0 {
                    ValTy::Scalar(ScalarTy::Int) => {
                        // In PHP 8.5, abs(PHP_INT_MIN) promotes to float; deopt to interpreter.
                        let is_min = self.b.ins().icmp_imm_s(IntCC::Equal, v, i64::MIN);
                        self.guard_zero(deopt_ip, is_min);
                        let zero = self.b.ins().iconst(types::I64, 0);
                        let neg = self.b.ins().isub(zero, v);
                        let is_neg = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                        self.b.ins().select(is_neg, neg, v)
                    }
                    ValTy::Scalar(ScalarTy::Float) => self.b.ins().fabs(v),
                    _ => return None,
                }
            }
            Intdiv => {
                let (_, arg0, _) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (a, _) = self.read_builtin_scalar(deopt_ip, arg0)?;
                let (b, _) = self.read_builtin_scalar(deopt_ip, arg1)?;
                let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                self.guard_zero(deopt_ip, is_zero);
                let is_min = self.b.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
                let is_neg1 = self.b.ins().icmp_imm_s(IntCC::Equal, b, -1);
                let ovf = self.b.ins().band(is_min, is_neg1);
                self.guard_zero(deopt_ip, ovf);
                self.b.ins().sdiv(a, b)
            }
            Min | Max => {
                let (_, arg0, ty0) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (a, _) = self.read_builtin_scalar(deopt_ip, arg0)?;
                let (b, _) = self.read_builtin_scalar(deopt_ip, arg1)?;
                match ty0 {
                    ValTy::Scalar(ScalarTy::Int) => {
                        let cc = if site.kind == Min {
                            IntCC::SignedLessThanOrEqual
                        } else {
                            IntCC::SignedGreaterThanOrEqual
                        };
                        let cmp = self.b.ins().icmp(cc, a, b);
                        self.b.ins().select(cmp, a, b)
                    }
                    ValTy::Scalar(ScalarTy::Float) => {
                        let unord = self.b.ins().fcmp(FloatCC::Unordered, a, b);
                        self.guard_zero(deopt_ip, unord);
                        let cc = if site.kind == Min {
                            FloatCC::LessThanOrEqual
                        } else {
                            FloatCC::GreaterThanOrEqual
                        };
                        let cmp = self.b.ins().fcmp(cc, a, b);
                        self.b.ins().select(cmp, a, b)
                    }
                    _ => return None,
                }
            }
            Sqrt | Floor | Ceil | Sin | Cos | Exp | Log => {
                let (_, arg0, _) = site.arg_ops[0];
                let (v, ty0) = self.read_builtin_scalar(deopt_ip, arg0)?;
                let f = self.as_f64(v, ty0);
                match site.kind {
                    Sqrt => self.b.ins().sqrt(f),
                    Floor => self.b.ins().floor(f),
                    Ceil => self.b.ins().ceil(f),
                    Sin => {
                        let c = self.b.ins().call(self.helpers.sin, &[f]);
                        self.b.inst_results(c)[0]
                    }
                    Cos => {
                        let c = self.b.ins().call(self.helpers.cos, &[f]);
                        self.b.inst_results(c)[0]
                    }
                    Exp => {
                        let c = self.b.ins().call(self.helpers.exp, &[f]);
                        self.b.inst_results(c)[0]
                    }
                    Log => {
                        let c = self.b.ins().call(self.helpers.log, &[f]);
                        self.b.inst_results(c)[0]
                    }
                    _ => unreachable!(),
                }
            }
            Fmod => {
                let (_, arg0, _) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (a, ta) = self.read_builtin_scalar(deopt_ip, arg0)?;
                let (b, tb) = self.read_builtin_scalar(deopt_ip, arg1)?;
                let fa = self.as_f64(a, ta);
                let fb = self.as_f64(b, tb);
                let c = self.b.ins().call(self.helpers.fmod, &[fa, fb]);
                self.b.inst_results(c)[0]
            }
            IsNan | IsFinite | IsInfinite => {
                let (_, arg0, _) = site.arg_ops[0];
                let (v, ty0) = self.read_builtin_scalar(deopt_ip, arg0)?;
                match ty0 {
                    ScalarTy::Int => {
                        let c = if site.kind == IsFinite { 1 } else { 0 };
                        self.b.ins().iconst(types::I8, c)
                    }
                    ScalarTy::Float => match site.kind {
                        IsNan => self.b.ins().fcmp(FloatCC::Unordered, v, v),
                        IsFinite => {
                            let av = self.b.ins().fabs(v);
                            let inf = self.b.ins().f64const(f64::INFINITY);
                            self.b.ins().fcmp(FloatCC::LessThan, av, inf)
                        }
                        IsInfinite => {
                            let av = self.b.ins().fabs(v);
                            let inf = self.b.ins().f64const(f64::INFINITY);
                            self.b.ins().fcmp(FloatCC::Equal, av, inf)
                        }
                        _ => unreachable!(),
                    },
                    _ => return None,
                }
            }
            Strlen | Ord => {
                let (_, arg0, _) = site.arg_ops[0];
                if let BuiltinArg::Direct(Operand::Const(c)) = arg0
                    && let Some(Zval::Str(s)) = self.oa.literals.get(c as usize)
                {
                    if site.kind == Strlen {
                        self.b.ins().iconst(types::I64, s.len() as i64)
                    } else if s.len() == 1 {
                        self.b.ins().iconst(types::I64, s.as_bytes()[0] as i64)
                    } else {
                        // PHP 8.5 deprecates ord() on len != 1: reject literal folding.
                        return None;
                    }
                } else {
                    let (summary, _) = self.read_builtin_arg(deopt_ip, arg0)?;
                    let len = self
                        .b
                        .ins()
                        .ushr_imm_s(summary, super::string_summary::LENGTH_SHIFT);
                    let len = self
                        .b
                        .ins()
                        .band_imm_u(len, super::string_summary::LENGTH_MASK as i64);
                    if site.kind == Strlen {
                        len
                    } else {
                        // PHP 8.5 deprecates lengths other than one. Resume at
                        // the call so the interpreter emits the exact warning.
                        let wrong_len = self.b.ins().icmp_imm_s(IntCC::NotEqual, len, 1);
                        self.guard_zero(deopt_ip, wrong_len);
                        self.b.ins().band_imm_u(summary, 255)
                    }
                }
            }
            StrStartsWith | StrEndsWith | StrContains | Strcmp => {
                *self.string_owners = true;
                let (_, arg0, _) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (p0, _) = self.read_builtin_arg(deopt_ip, arg0)?;
                let (p1, _) = self.read_builtin_arg(deopt_ip, arg1)?;
                let fref = match site.kind {
                    StrStartsWith => self.helpers.str_starts_with,
                    StrEndsWith => self.helpers.str_ends_with,
                    StrContains => self.helpers.str_contains,
                    Strcmp => self.helpers.str_cmp,
                    _ => unreachable!(),
                };
                let call = self.b.ins().call(fref, &[p0, p1]);
                let result = self.b.inst_results(call)[0];
                let invalid = if site.kind == Strcmp {
                    self.b.ins().icmp_imm_s(IntCC::Equal, result, i64::MIN)
                } else {
                    self.b
                        .ins()
                        .icmp_imm_s(IntCC::UnsignedGreaterThan, result, 1)
                };
                self.guard_zero(deopt_ip, invalid);
                result
            }
            ArrayKeyExists => {
                let (_, arg0, ty0) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (k, _) = self.read_builtin_arg(deopt_ip, arg0)?;
                let (arr_ptr, _) = self.read_builtin_arg(deopt_ip, arg1)?;
                let fref = match ty0 {
                    ValTy::Str => self.helpers.arr_key_exists_str,
                    ValTy::Scalar(ScalarTy::Int) => self.helpers.arr_key_exists_int,
                    _ => return None,
                };
                let call = self.b.ins().call(fref, &[k, arr_ptr]);
                self.b.inst_results(call)[0]
            }
            ArraySum => {
                let (_, arg0, ty0) = site.arg_ops[0];
                let (arr_ptr, _) = self.read_builtin_arg(deopt_ip, arg0)?;
                let fref = match ty0 {
                    ValTy::PackedArr(ScalarTy::Int) => self.helpers.arr_sum_int,
                    ValTy::PackedArr(ScalarTy::Float) => self.helpers.arr_sum_float,
                    _ => return None,
                };
                let call = self.b.ins().call(fref, &[arr_ptr, self.ctx_ptr]);
                let res = self.b.inst_results(call)[0];
                self.check_ctx_status(deopt_ip);
                res
            }
            Strspn | Strcspn => {
                let (_, arg0, _) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (p0, _) = self.read_builtin_arg(deopt_ip, arg0)?;
                let (p1, _) = self.read_builtin_arg(deopt_ip, arg1)?;
                let offset = if site.arg_ops.len() == 3 {
                    let (_, arg2, _) = site.arg_ops[2];
                    let (v, _) = self.read_builtin_scalar(deopt_ip, arg2)?;
                    v
                } else {
                    self.b.ins().iconst(types::I64, 0)
                };
                let fref = if site.kind == Strspn {
                    self.helpers.str_spn
                } else {
                    self.helpers.str_cspn
                };
                let call = self.b.ins().call(fref, &[p0, p1, offset]);
                self.b.inst_results(call)[0]
            }
            SubstrCount => {
                let (_, arg0, _) = site.arg_ops[0];
                let (_, arg1, _) = site.arg_ops[1];
                let (p0, _) = self.read_builtin_arg(deopt_ip, arg0)?;
                let (p1, _) = self.read_builtin_arg(deopt_ip, arg1)?;
                let call = self
                    .b
                    .ins()
                    .call(self.helpers.substr_count, &[p0, p1, self.ctx_ptr]);
                let res = self.b.inst_results(call)[0];
                self.check_ctx_status(deopt_ip);
                res
            }
        };

        self.write_operand(call_result, res)?;
        Some(())
    }

    fn lower_blocks(&mut self, reachable: &[usize]) -> Option<()> {
        let self_call_by_do: HashMap<usize, &SelfCallSite> = self
            .self_calls
            .iter()
            .map(|sc| (sc.do_fcall_ip, sc))
            .collect();
        let inlined_m_by_do: HashMap<usize, &InlinedMethodSite> = self
            .inlined_methods
            .iter()
            .map(|m| (m.do_fcall_ip, m))
            .collect();
        let inlined_f_by_do: HashMap<usize, &InlinedFuncSite> = self
            .inlined_funcs
            .iter()
            .map(|f| (f.do_fcall_ip, f))
            .collect();
        let builtin_by_do: HashMap<usize, &BuiltinIntrinsicSite> = self
            .builtin_intrinsics
            .iter()
            .map(|bi| (bi.do_fcall_ip, bi))
            .collect();
        let skip_ips: HashSet<usize> = self
            .self_calls
            .iter()
            .flat_map(|sc| {
                std::iter::once(sc.init_ip).chain(sc.arg_ops.iter().map(|&(sip, _, _)| sip))
            })
            .chain(self.inlined_methods.iter().flat_map(|m| {
                std::iter::once(m.init_ip).chain(m.arg_ops.iter().map(|&(sip, _, _)| sip))
            }))
            .chain(self.inlined_funcs.iter().flat_map(|f| {
                std::iter::once(f.init_ip).chain(f.arg_ops.iter().map(|&(sip, _, _)| sip))
            }))
            .chain(self.builtin_intrinsics.iter().flat_map(|bi| {
                let mut ips: Vec<usize> = Vec::with_capacity(1 + bi.arg_ops.len() * 3);
                ips.push(bi.init_ip);
                for &(sip, arg, _) in &bi.arg_ops {
                    ips.push(sip);
                    match arg {
                        BuiltinArg::Dim {
                            begin_ip, dim_ip, ..
                        } => {
                            ips.push(begin_ip);
                            ips.push(dim_ip);
                        }
                        BuiltinArg::Prop {
                            begin_ip, prop_ip, ..
                        } => {
                            ips.push(begin_ip);
                            ips.push(prop_ip);
                        }
                        BuiltinArg::Direct(_) => {}
                    }
                }
                ips
            }))
            .collect();

        for &ip in reachable {
            let blk = self.ip_blocks[&ip];
            self.b.switch_to_block(blk);
            let op = &self.oa.ops[ip];

            if skip_ips.contains(&ip) {
                self.jump_to(ip, ip + 1)?;
                continue;
            }
            if let Some(sc) = self_call_by_do.get(&ip) {
                let callee = self.self_ref?;
                let mut args = Vec::with_capacity(sc.arg_ops.len() + 1);
                for &(_, operand, _) in &sc.arg_ops {
                    let (v, _) = self.read_scalar(operand)?;
                    args.push(v);
                }
                args.push(self.ctx_ptr);
                let call = self.b.ins().call(callee, &args);
                let res = self.b.inst_results(call)[0];
                self.check_ctx_status(ip);
                self.write_operand(op.result, res)?;
                self.jump_to(ip, ip + 1)?;
                continue;
            }
            if let Some(site) = inlined_m_by_do.get(&ip) {
                self.lower_inlined_method(site, op.result)?;
                self.jump_to(ip, ip + 1)?;
                continue;
            }
            if let Some(site) = inlined_f_by_do.get(&ip) {
                self.lower_inlined_func(site, op.result)?;
                self.jump_to(ip, ip + 1)?;
                continue;
            }
            if let Some(site) = builtin_by_do.get(&ip) {
                self.lower_builtin_intrinsic(site, op.result)?;
                self.jump_to(ip, ip + 1)?;
                continue;
            }

            let terminated = self.lower_op(ip, op)?;
            if !terminated {
                let succs = successors(ip, op);
                if succs.len() == 1 {
                    self.jump_to(ip, succs[0])?;
                }
            }
        }
        Some(())
    }

    fn lower_op(&mut self, ip: usize, op: &Op) -> Option<bool> {
        use Opcode::*;
        match op.code {
            Nop | Free | OpData | Recv => Some(false),
            RecvInit => {
                if let Operand::Cv(i) = op.result
                    && (i as usize) >= self.param_count
                {
                    let (v, vt) = self.read_val(op.op2)?;
                    self.write_val_cow(ip, op.result, v, vt)?;
                }
                Some(false)
            }
            FeResetR => {
                let Operand::Tmp(iter_slot) = op.result else {
                    return None;
                };
                let iid = *self.fe_iter_index.get(&iter_slot)?;
                let iv = self.iter_vars[iid];
                let (arr_ptr, _) = self.read_val(op.op1)?;
                let call = self.b.ins().call(self.helpers.arr_len, &[arr_ptr]);
                let len = self.b.inst_results(call)[0];
                let zero = self.b.ins().iconst(types::I64, 0);
                self.b.def_var(iv.arr, arr_ptr);
                self.b.def_var(iv.pos, zero);
                self.b.def_var(iv.len, len);
                let empty = self.b.ins().icmp_imm_s(IntCC::Equal, len, 0);
                self.branch_on(ip, empty, op.jmp as usize, ip + 1)?;
                Some(true)
            }
            FeFetchR => {
                let Operand::Tmp(iter_slot) = op.op1 else {
                    return None;
                };
                let iid = *self.fe_iter_index.get(&iter_slot)?;
                let iv = self.iter_vars[iid];
                let pos = self.b.use_var(iv.pos);
                let len = self.b.use_var(iv.len);
                let done = self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, pos, len);
                let body_blk = self.b.create_block();
                let exit_blk = self.target_block(op.jmp as usize)?;
                self.b.ins().brif(done, exit_blk, &[], body_blk, &[]);

                self.b.switch_to_block(body_blk);
                let arr_ptr = self.b.use_var(iv.arr);
                // Deopt inside emit_arr_get preserves `iv.pos == pos` (un-incremented).
                let val = self.emit_arr_get(ip, arr_ptr, pos, iv.elem_ty);
                self.write_operand(op.op2, val)?;
                if !op.result.is_unused() {
                    self.write_operand(op.result, pos)?;
                }
                let next_pos = self.b.ins().iadd_imm_s(pos, 1);
                self.b.def_var(iv.pos, next_pos);
                self.jump_to(ip, ip + 1)?;
                Some(true)
            }
            FeFree => {
                if let Operand::Tmp(iter_slot) = op.op1
                    && let Some(&iid) = self.fe_iter_index.get(&iter_slot)
                {
                    let null_ptr = self.b.ins().iconst(self.ptr_ty, 0);
                    self.b.def_var(self.iter_vars[iid].arr, null_ptr);
                }
                Some(false)
            }
            Count => {
                let (arr_ptr, _) = self.read_val(op.op1)?;
                let call = self.b.ins().call(self.helpers.arr_len, &[arr_ptr]);
                let len = self.b.inst_results(call)[0];
                self.write_operand(op.result, len)?;
                Some(false)
            }
            TypeCheck => {
                let ty = match op.op1 {
                    Operand::Const(c) => match self.oa.literals.get(c as usize)? {
                        Zval::Str(_) => ValTy::Str,
                        other => ValTy::Scalar(ScalarTy::from_zval(other)?),
                    },
                    Operand::Cv(i) | Operand::Tmp(i) => {
                        let idx = *self.slot_index.get(&i)?;
                        self.slots[idx].1
                    }
                    _ => return None,
                };
                let matched = match ty {
                    ValTy::Scalar(ScalarTy::Int) => (op.ext & mask::LONG) != 0,
                    ValTy::Scalar(ScalarTy::Float) => (op.ext & mask::DOUBLE) != 0,
                    ValTy::Scalar(ScalarTy::Bool) => (op.ext & mask::BOOL) != 0,
                    ValTy::PackedArr(_) | ValTy::AssocArr => (op.ext & mask::ARRAY) != 0,
                    ValTy::Obj(_) => (op.ext & mask::OBJECT) != 0,
                    ValTy::Str => (op.ext & mask::STRING) != 0,
                    ValTy::FeIter(_) => return None,
                };
                let res = self.b.ins().iconst(types::I8, matched as i64);
                self.write_operand(op.result, res)?;
                Some(false)
            }
            IssetIsEmptyDimObj => {
                *self.string_owners = true;
                let (arr_ptr, arr_ty) = self.read_val(op.op1)?;
                if arr_ty != ValTy::AssocArr {
                    return None;
                }
                let acc = *self.assoc_accesses.get(&ip)?;
                let lit_idx = self.b.ins().iconst(types::I32, acc.lit_idx as i64);
                let key_hash = self.b.ins().iconst(types::I64, acc.key_hash as i64);
                let call = self.b.ins().call(
                    self.helpers.assoc_isset,
                    &[arr_ptr, lit_idx, key_hash, self.ctx_ptr],
                );
                let res = self.b.inst_results(call)[0];
                self.write_operand(op.result, res)?;
                Some(false)
            }
            FetchDimR => {
                let (arr_ptr, arr_ty) = self.read_val(op.op1)?;
                let val = match arr_ty {
                    ValTy::PackedArr(elem_ty) => {
                        let (idx, _) = self.read_scalar(op.op2)?;
                        self.emit_arr_get(ip, arr_ptr, idx, elem_ty)
                    }
                    ValTy::AssocArr => {
                        let acc = *self.assoc_accesses.get(&ip)?;
                        self.emit_assoc_get(ip, arr_ptr, acc)?
                    }
                    _ => return None,
                };
                self.write_operand(op.result, val)?;
                Some(false)
            }
            AssignDim => {
                let (arr_ptr, arr_ty) = self.read_val(op.op1)?;
                let (val, _) = self.read_scalar(self.oa.ops[ip + 1].op1)?;
                if op.op2.is_unused() {
                    let ValTy::PackedArr(elem_ty) = arr_ty else {
                        return None;
                    };
                    self.emit_arr_push(ip, arr_ptr, val, elem_ty);
                } else {
                    match arr_ty {
                        ValTy::PackedArr(elem_ty) => {
                            let (idx, _) = self.read_scalar(op.op2)?;
                            self.emit_arr_set(ip, arr_ptr, idx, val, elem_ty);
                        }
                        ValTy::AssocArr => {
                            let acc = *self.assoc_accesses.get(&ip)?;
                            let elem_ty = acc.ty.as_scalar()?;
                            self.emit_assoc_set(ip, arr_ptr, acc, val, elem_ty);
                        }
                        _ => return None,
                    }
                }
                Some(false)
            }
            AssignDimOp => {
                let (arr_ptr, arr_ty) = self.read_val(op.op1)?;
                let (rhs, rhs_ty) = self.read_scalar(self.oa.ops[ip + 1].op1)?;
                match arr_ty {
                    ValTy::PackedArr(elem_ty) => {
                        let (idx, _) = self.read_scalar(op.op2)?;
                        let cur = self.emit_arr_get(ip, arr_ptr, idx, elem_ty);
                        let (next, _) = self.lower_binary(
                            ip,
                            opcode_from_ext(op.ext),
                            cur,
                            elem_ty,
                            rhs,
                            rhs_ty,
                        )?;
                        self.emit_arr_set(ip, arr_ptr, idx, next, elem_ty);
                    }
                    ValTy::AssocArr => {
                        let acc = *self.assoc_accesses.get(&ip)?;
                        let elem_ty = acc.ty.as_scalar()?;
                        let cur = self.emit_assoc_get(ip, arr_ptr, acc)?;
                        let (next, _) = self.lower_binary(
                            ip,
                            opcode_from_ext(op.ext),
                            cur,
                            elem_ty,
                            rhs,
                            rhs_ty,
                        )?;
                        self.emit_assoc_set(ip, arr_ptr, acc, next, elem_ty);
                    }
                    _ => return None,
                }
                Some(false)
            }
            FetchObjR => {
                let acc = *self.prop_accesses.get(&ip)?;
                let obj_ptr = self.read_obj_ptr(op.op1)?;
                let v = self.emit_obj_get(ip, obj_ptr, acc)?;
                self.write_val_cow(ip, op.result, v, acc.ty)?;
                Some(false)
            }
            AssignObj => {
                let acc = *self.prop_accesses.get(&ip)?;
                let obj_ptr = self.read_obj_ptr(op.op1)?;
                let (v, _) = self.read_scalar(self.oa.ops[ip + 1].op1)?;
                self.emit_obj_set(ip, obj_ptr, acc, v)?;
                Some(false)
            }
            AssignObjOp => {
                let acc = *self.prop_accesses.get(&ip)?;
                let acc_scalar = acc.ty.as_scalar()?;
                let obj_ptr = self.read_obj_ptr(op.op1)?;
                let (rhs, rhs_ty) = self.read_scalar(self.oa.ops[ip + 1].op1)?;
                let bin = opcode_from_ext(op.ext);
                if bin == Add && acc_scalar == ScalarTy::Int && rhs_ty == ScalarTy::Int {
                    self.emit_obj_add_int(ip, obj_ptr, acc, rhs);
                } else {
                    let cur = self.emit_obj_get(ip, obj_ptr, acc)?;
                    let (next, _) = self.lower_binary(ip, bin, cur, acc_scalar, rhs, rhs_ty)?;
                    self.emit_obj_set(ip, obj_ptr, acc, next)?;
                }
                Some(false)
            }
            PreIncObj | PostIncObj | PreDecObj | PostDecObj => {
                let acc = *self.prop_accesses.get(&ip)?;
                let acc_scalar = acc.ty.as_scalar()?;
                let obj_ptr = self.read_obj_ptr(op.op1)?;
                let inc = matches!(op.code, PreIncObj | PostIncObj);
                if op.result.is_unused() && acc_scalar == ScalarTy::Int {
                    let delta = self.b.ins().iconst(types::I64, if inc { 1 } else { -1 });
                    self.emit_obj_add_int(ip, obj_ptr, acc, delta);
                } else {
                    let cur = self.emit_obj_get(ip, obj_ptr, acc)?;
                    let next = match acc_scalar {
                        ScalarTy::Int => {
                            let one = self.b.ins().iconst(types::I64, 1);
                            let (r, of) = if inc {
                                self.b.ins().sadd_overflow(cur, one)
                            } else {
                                self.b.ins().ssub_overflow(cur, one)
                            };
                            self.guard_zero(ip, of);
                            r
                        }
                        ScalarTy::Float => {
                            let one = self.b.ins().f64const(1.0);
                            if inc {
                                self.b.ins().fadd(cur, one)
                            } else {
                                self.b.ins().fsub(cur, one)
                            }
                        }
                        ScalarTy::Bool => return None,
                    };
                    self.emit_obj_set(ip, obj_ptr, acc, next)?;
                    let res = if matches!(op.code, PreIncObj | PreDecObj) {
                        next
                    } else {
                        cur
                    };
                    self.write_operand(op.result, res)?;
                }
                Some(false)
            }
            Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsIdentical
            | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual | Spaceship
            | Case | CaseStrict => {
                let eff_code = match op.code {
                    CaseStrict => IsIdentical,
                    Case => IsEqual,
                    other => other,
                };
                let (a, av) = self.read_val(op.op1)?;
                let (b, bv) = self.read_val(op.op2)?;
                let r = if (matches!(eff_code, IsIdentical | IsNotIdentical)
                    && (av == ValTy::Str || bv == ValTy::Str))
                    || (matches!(eff_code, IsEqual | IsNotEqual)
                        && av == ValTy::Str
                        && bv == ValTy::Str)
                {
                    let eq = if av == ValTy::Str && bv == ValTy::Str {
                        *self.string_owners = true;
                        let call = self.b.ins().call(self.helpers.str_eq, &[a, b]);
                        let result = self.b.inst_results(call)[0];
                        let invalid =
                            self.b
                                .ins()
                                .icmp_imm_s(IntCC::UnsignedGreaterThan, result, 1);
                        self.guard_zero(ip, invalid);
                        result
                    } else {
                        self.b.ins().iconst(types::I8, 0)
                    };
                    if matches!(eff_code, IsNotIdentical | IsNotEqual) {
                        let one = self.b.ins().iconst(types::I8, 1);
                        self.b.ins().bxor(eq, one)
                    } else {
                        eq
                    }
                } else {
                    let (aty, bty) = (av.as_scalar()?, bv.as_scalar()?);
                    let (res, _) = self.lower_binary(ip, eff_code, a, aty, b, bty)?;
                    res
                };
                self.write_operand(op.result, r)?;
                Some(false)
            }
            BwNot => {
                let (a, _) = self.read_scalar(op.op1)?;
                let r = self.b.ins().bnot(a);
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Bool => {
                let (a, av) = self.read_val(op.op1)?;
                let r = self.to_bool_val(ip, a, av)?;
                self.write_operand(op.result, r)?;
                Some(false)
            }
            BoolNot => {
                let (a, av) = self.read_val(op.op1)?;
                let truthy = self.to_bool_val(ip, a, av)?;
                let one = self.b.ins().iconst(types::I8, 1);
                let r = self.b.ins().bxor(truthy, one);
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Cast => {
                let (a, av) = self.read_val(op.op1)?;
                if op.ext == CAST_STRING {
                    let dst = self.emit_str_buf_ptr(self.str_buf_id(op.result)?);
                    self.emit_str_reset(ip, dst, a, av)?;
                    self.write_operand(op.result, dst)?;
                    return Some(false);
                }
                let r = if op.ext == CAST_BOOL {
                    self.to_bool_val(ip, a, av)?
                } else {
                    let aty = av.as_scalar()?;
                    match op.ext {
                        CAST_LONG => match aty {
                            ScalarTy::Int => a,
                            ScalarTy::Bool => self.b.ins().uextend(types::I64, a),
                            ScalarTy::Float => return None,
                        },
                        CAST_DOUBLE => self.as_f64(a, aty),
                        _ => return None,
                    }
                };
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Concat => {
                let dst = self.emit_str_buf_ptr(self.str_buf_id(op.result)?);
                let (a, aty) = self.read_val(op.op1)?;
                let (b, bty) = self.read_val(op.op2)?;
                if op.result != op.op1 {
                    self.emit_str_reset(ip, dst, a, aty)?;
                }
                self.emit_str_append(ip, dst, b, bty)?;
                self.write_operand(op.result, dst)?;
                Some(false)
            }
            RopeInit => {
                let (v, ty) = self.read_val(op.op1)?;
                let dst = self.emit_str_buf_ptr(self.str_buf_id(op.result)?);
                self.emit_str_reset(ip, dst, v, ty)?;
                self.write_operand(op.result, dst)?;
                Some(false)
            }
            RopeAdd => {
                let (v, ty) = self.read_val(op.op2)?;
                let dst = self.emit_str_buf_ptr(self.str_buf_id(op.result)?);
                self.emit_str_append(ip, dst, v, ty)?;
                self.write_operand(op.result, dst)?;
                Some(false)
            }
            QmAssign | CopyTmp => {
                let (a, av) = self.read_val(op.op1)?;
                self.write_val_cow(ip, op.result, a, av)?;
                Some(false)
            }
            VerifyReturnType => {
                if op.op1.is_unused() {
                    return Some(false);
                }
                let (a, av) = self.read_val(op.op1)?;
                if av == ValTy::Str {
                    self.write_val_cow(ip, op.result, a, ValTy::Str)?;
                    return Some(false);
                }
                let aty = av.as_scalar()?;
                let dst_is_float = self.slot_ty(op.result) == Some(ValTy::Scalar(ScalarTy::Float));
                let r = if (self.ret_widen_float || dst_is_float) && aty == ScalarTy::Int {
                    self.b.ins().fcvt_from_sint(types::F64, a)
                } else {
                    a
                };
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Assign => {
                let (v, vt) = self.read_val(op.op2)?;
                self.write_val_cow(ip, op.op1, v, vt)?;
                self.write_val_cow(ip, op.result, v, vt)?;
                Some(false)
            }
            AssignOp => {
                let bin = opcode_from_ext(op.ext);
                if bin == Concat {
                    let dst = self.emit_str_buf_ptr(self.str_buf_id(op.op1)?);
                    let (b, bty) = self.read_val(op.op2)?;
                    self.emit_str_append(ip, dst, b, bty)?;
                    self.write_operand(op.op1, dst)?;
                    return Some(false);
                }
                let (a, aty) = self.read_scalar(op.op1)?;
                let (b, bty) = self.read_scalar(op.op2)?;
                let (r, _) = self.lower_binary(ip, bin, a, aty, b, bty)?;
                self.write_operand(op.op1, r)?;
                self.write_operand(op.result, r)?;
                Some(false)
            }
            PreInc | PreDec | PostInc | PostDec => {
                let (a, aty) = self.read_scalar(op.op1)?;
                let inc = matches!(op.code, PreInc | PostInc);
                let next = match aty {
                    ScalarTy::Int => {
                        let one = self.b.ins().iconst(types::I64, 1);
                        let (r, of) = if inc {
                            self.b.ins().sadd_overflow(a, one)
                        } else {
                            self.b.ins().ssub_overflow(a, one)
                        };
                        self.guard_zero(ip, of);
                        r
                    }
                    ScalarTy::Float => {
                        let one = self.b.ins().f64const(1.0);
                        if inc {
                            self.b.ins().fadd(a, one)
                        } else {
                            self.b.ins().fsub(a, one)
                        }
                    }
                    ScalarTy::Bool => return None,
                };
                self.write_operand(op.op1, next)?;
                let res = if matches!(op.code, PreInc | PreDec) {
                    next
                } else {
                    a
                };
                self.write_operand(op.result, res)?;
                Some(false)
            }
            Jmp => {
                self.jump_to(ip, op.jmp as usize)?;
                Some(true)
            }
            JmpZ | JmpNz => {
                let (a, av) = self.read_val(op.op1)?;
                let truthy = self.to_bool_val(ip, a, av)?;
                let (then_ip, else_ip) = if op.code == JmpNz {
                    (op.jmp as usize, ip + 1)
                } else {
                    (ip + 1, op.jmp as usize)
                };
                self.branch_on(ip, truthy, then_ip, else_ip)?;
                Some(true)
            }
            JmpZEx | JmpNzEx => {
                let (a, av) = self.read_val(op.op1)?;
                let truthy = self.to_bool_val(ip, a, av)?;
                self.write_operand(op.result, truthy)?;
                let (then_ip, else_ip) = if op.code == JmpNzEx {
                    (op.jmp as usize, ip + 1)
                } else {
                    (ip + 1, op.jmp as usize)
                };
                self.branch_on(ip, truthy, then_ip, else_ip)?;
                Some(true)
            }
            Return => {
                if let Some(join_blk) = self.return_join_block {
                    match self.ret_ty {
                        Some(ValTy::Scalar(rty)) => {
                            let (v, vty) = self.read_scalar(op.op1)?;
                            let v = if rty == ScalarTy::Float && vty == ScalarTy::Int {
                                self.b.ins().fcvt_from_sint(types::F64, v)
                            } else {
                                v
                            };
                            self.b.ins().jump(join_blk, &[v.into()]);
                        }
                        Some(ValTy::Str) => {
                            let (v, _) = self.read_val(op.op1)?;
                            self.b.ins().jump(join_blk, &[v.into()]);
                        }
                        Some(_) => return None,
                        None => {
                            self.b.ins().jump(join_blk, &[]);
                        }
                    }
                    return Some(true);
                }
                if self.is_recursive {
                    let rec = self.b.ins().load(
                        types::I32,
                        MemFlagsData::trusted(),
                        self.ctx_ptr,
                        OFF_REC_LIMIT,
                    );
                    let rec_inc = self.b.ins().iadd_imm_s(rec, 1);
                    self.b.ins().store(
                        MemFlagsData::trusted(),
                        rec_inc,
                        self.ctx_ptr,
                        OFF_REC_LIMIT,
                    );
                } else {
                    let ok = self.b.ins().iconst(types::I32, STATUS_OK as i64);
                    self.b
                        .ins()
                        .store(MemFlagsData::trusted(), ok, self.ctx_ptr, OFF_STATUS);
                }

                let ret_val = match self.ret_ty {
                    Some(ValTy::Scalar(rty)) => {
                        let (v, vty) = self.read_scalar(op.op1)?;
                        let v = if rty == ScalarTy::Float && vty == ScalarTy::Int {
                            self.b.ins().fcvt_from_sint(types::F64, v)
                        } else {
                            v
                        };
                        if self.is_recursive {
                            v
                        } else {
                            encode_scalar_val(self.b, v, rty)
                        }
                    }
                    Some(ValTy::Str) => {
                        let (v, _) = self.read_val(op.op1)?;
                        if self.b.func.dfg.value_type(v) == types::I64 {
                            v
                        } else {
                            self.b.ins().uextend(types::I64, v)
                        }
                    }
                    Some(_) => return None,
                    None => self.b.ins().iconst(types::I64, 0),
                };
                self.b.ins().return_(&[ret_val]);
                Some(true)
            }
            _ => None,
        }
    }
}
