//! Cranelift SSA code generation for Tier-1 JIT functions and OSR loops.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, Block, InstBuilder, MemFlagsData, Type, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Linkage, Module};

use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::vm::paths::opcode_from_ext;
use crate::zval::Zval;

use super::analyze::{FuncPlan, LoopPlan, SelfCallSite, successors};
use super::{
    CompiledFunc, CompiledLoop, FuncEntryFn, JIT_POLL_INTERVAL, JitCtx, LoopEntryFn, STATUS_DEOPT,
    STATUS_FALLBACK_ENTRY, STATUS_OK, ScalarTy,
};

// Byte offsets in `#[repr(C)] struct JitCtx` (verified at compile time below).
const OFF_PCNTL_PTR: i32 = std::mem::offset_of!(JitCtx, pcntl_interrupt) as i32;
const OFF_TIMER_PTR: i32 = std::mem::offset_of!(JitCtx, timer_expired) as i32;
const OFF_REC_LIMIT: i32 = std::mem::offset_of!(JitCtx, recursion_limit) as i32;
const OFF_POLL_CD: i32 = std::mem::offset_of!(JitCtx, poll_countdown) as i32;
const OFF_STATUS: i32 = std::mem::offset_of!(JitCtx, status) as i32;
const OFF_RESUME_IP: i32 = std::mem::offset_of!(JitCtx, resume_ip) as i32;

#[inline]
fn cl_type(ty: ScalarTy) -> Type {
    match ty {
        ScalarTy::Int => types::I64,
        ScalarTy::Float => types::F64,
        ScalarTy::Bool => types::I8,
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

    let mut deopt_valid_masks: Vec<(u32, u64)> = plan.exits.clone();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let slots_ptr = b.block_params(entry)[0];
        let ctx_ptr = b.block_params(entry)[1];

        let vars = declare_slot_vars(&mut b, &plan.slots);
        // Load live-in slots from slots_buf; zero-init locals so SSA is always defined.
        for (idx, &(_php_slot, ty)) in plan.slots.iter().enumerate() {
            if (plan.live_in_mask & (1u64 << idx)) != 0 {
                let raw = b.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    slots_ptr,
                    (idx * 8) as i32,
                );
                let val = decode_slot_val(&mut b, raw, ty);
                b.def_var(vars[idx], val);
            } else {
                let z = zero_val(&mut b, ty);
                b.def_var(vars[idx], z);
            }
        }

        let countdown = b.declare_var(types::I64);
        let init_cd = b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        b.def_var(countdown, init_cd);

        // Create basic blocks for all reachable IPs inside the region + exit blocks.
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
            slots: &plan.slots,
            slot_index: &plan.slot_index,
            vars: &vars,
            ip_blocks: &ip_blocks,
            exit_blocks: &exit_blocks,
            ctx_ptr,
            slots_ptr: Some(slots_ptr),
            countdown: Some(countdown),
            self_ref: None,
            self_calls: &[],
            ret_ty: None,
            ret_widen_float: false,
            is_recursive: false,
            deopt_blocks: &mut deopt_blocks,
        };

        lowerer.lower_blocks(&plan.reachable)?;

        // Emit normal exit blocks (spill written slots and return target_ip with STATUS_OK).
        for &(exit_ip, valid_mask) in &plan.exits {
            let blk = exit_blocks[&exit_ip];
            b.switch_to_block(blk);
            spill_slots(
                &mut b,
                slots_ptr,
                &plan.slots,
                &vars,
                valid_mask & plan.written_mask,
            );
            let ok = b.ins().iconst(types::I32, STATUS_OK as i64);
            b.ins()
                .store(MemFlagsData::trusted(), ok, ctx_ptr, OFF_STATUS);
            let tip = b.ins().iconst(types::I32, exit_ip as i64);
            b.ins()
                .store(MemFlagsData::trusted(), tip, ctx_ptr, OFF_RESUME_IP);
            b.ins().return_(&[tip]);
        }

        // Emit cold deopt blocks (spill all valid slots and return resume_ip with STATUS_DEOPT).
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
            spill_slots(&mut b, slots_ptr, &plan.slots, &vars, mask);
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
        exit_valid_masks: deopt_valid_masks,
        entry_fn,
    })
}

/// Compile a verified scalar user function into native machine code.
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

/// Compile a non-recursive scalar function with exact OSR deoptimization.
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
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // slots_buf: *mut i64
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // ctx: *mut JitCtx
    ctx.func.signature.returns.push(AbiParam::new(types::I64)); // raw return bits

    let func_id = module
        .declare_function(
            &format!("phprs_fn_{unique_id}"),
            Linkage::Local,
            &ctx.func.signature,
        )
        .ok()?;

    let mut deopt_valid_masks: Vec<(u32, u64)> = Vec::new();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let slots_ptr = b.block_params(entry)[0];
        let ctx_ptr = b.block_params(entry)[1];

        let vars = declare_slot_vars(&mut b, &plan.slots);
        // Load parameter slots (0..param_tys.len()); zero-init remaining slots.
        for (idx, &(php_slot, ty)) in plan.slots.iter().enumerate() {
            if (php_slot as usize) < plan.param_tys.len() {
                let raw = b.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    slots_ptr,
                    (idx * 8) as i32,
                );
                let val = decode_slot_val(&mut b, raw, ty);
                b.def_var(vars[idx], val);
            } else {
                let z = zero_val(&mut b, ty);
                b.def_var(vars[idx], z);
            }
        }

        let countdown = b.declare_var(types::I64);
        let init_cd = b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        b.def_var(countdown, init_cd);

        let ip_blocks = create_ip_blocks(&mut b, &plan.reachable);
        let empty_exits = HashMap::new();
        b.ins().jump(ip_blocks[&0], &[]);

        let mut deopt_blocks: Vec<(u32, Block)> = Vec::new();
        let mut lowerer = Lowerer {
            b: &mut b,
            oa,
            ptr_ty,
            slots: &plan.slots,
            slot_index: &plan.slot_index,
            vars: &vars,
            ip_blocks: &ip_blocks,
            exit_blocks: &empty_exits,
            ctx_ptr,
            slots_ptr: Some(slots_ptr),
            countdown: Some(countdown),
            self_ref: None,
            self_calls: &[],
            ret_ty: plan.ret_ty,
            ret_widen_float: plan.ret_widen_float,
            is_recursive: false,
            deopt_blocks: &mut deopt_blocks,
        };

        lowerer.lower_blocks(&plan.reachable)?;

        for &(deopt_ip, blk) in &deopt_blocks {
            let mask = plan.def_before.get(deopt_ip as usize).copied().unwrap_or(0);
            if !deopt_valid_masks.iter().any(|&(ip, _)| ip == deopt_ip) {
                deopt_valid_masks.push((deopt_ip, mask));
            }
            b.switch_to_block(blk);
            spill_slots(&mut b, slots_ptr, &plan.slots, &vars, mask);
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
        deopt_valid_masks,
        entry_fn,
    })
}

/// Compile a self-recursive pure scalar function using a direct register-ABI
/// inner function (for zero-overhead native recursion) plus a thin wrapper.
fn compile_recursive_function(
    module: &mut JITModule,
    ctx: &mut Context,
    fb_ctx: &mut FunctionBuilderContext,
    oa: &OpArray,
    plan: &FuncPlan,
    unique_id: u64,
) -> Option<CompiledFunc> {
    let ptr_ty = module.target_config().pointer_type();
    let ret_cl = plan.ret_ty.map_or(types::I64, cl_type);

    // 1. Inner fast recursive function: `(arg0, ..., argN-1, ctx_ptr) -> ret_cl`.
    module.clear_context(ctx);
    for &ty in &plan.param_tys {
        ctx.func.signature.params.push(AbiParam::new(cl_type(ty)));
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

    {
        let self_ref = module.declare_func_in_func(inner_id, &mut ctx.func);
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let ctx_ptr = b.block_params(entry)[plan.param_tys.len()];
        let fallback_blk = b.create_block();

        // Check recursion limit and poll countdown on entry!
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

        // Periodic interrupt poll across recursive calls.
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
        let vars = declare_slot_vars(&mut b, &plan.slots);
        for (idx, &(php_slot, ty)) in plan.slots.iter().enumerate() {
            if (php_slot as usize) < plan.param_tys.len() {
                let pval = b.block_params(entry)[php_slot as usize];
                b.def_var(vars[idx], pval);
            } else {
                let z = zero_val(&mut b, ty);
                b.def_var(vars[idx], z);
            }
        }

        let countdown = b.declare_var(types::I64);
        let init_cd = b.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        b.def_var(countdown, init_cd);

        let ip_blocks = create_ip_blocks(&mut b, &plan.reachable);
        let empty_exits = HashMap::new();
        b.ins().jump(ip_blocks[&0], &[]);

        let mut deopt_blocks: Vec<(u32, Block)> = Vec::new();
        let mut lowerer = Lowerer {
            b: &mut b,
            oa,
            ptr_ty,
            slots: &plan.slots,
            slot_index: &plan.slot_index,
            vars: &vars,
            ip_blocks: &ip_blocks,
            exit_blocks: &empty_exits,
            ctx_ptr,
            slots_ptr: None,
            countdown: Some(countdown),
            self_ref: Some(self_ref),
            self_calls: &plan.self_calls,
            ret_ty: plan.ret_ty,
            ret_widen_float: plan.ret_widen_float,
            is_recursive: true,
            deopt_blocks: &mut deopt_blocks,
        };

        lowerer.lower_blocks(&plan.reachable)?;

        // Any deopt inside a pure recursive function jumps to fallback_blk (0 side effects).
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

    // 2. Thin C-ABI trampoline: `(args_buf: *mut i64, ctx: *mut JitCtx) -> i64`.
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
            call_args.push(decode_slot_val(&mut b, raw, ty));
        }
        call_args.push(ctx_ptr);
        let call = b.ins().call(inner_ref, &call_args);
        let res = b.inst_results(call)[0];
        let encoded = match plan.ret_ty {
            Some(ty) => encode_slot_val(&mut b, res, ty),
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
        deopt_valid_masks: Vec::new(),
        entry_fn,
    })
}

fn declare_slot_vars(b: &mut FunctionBuilder<'_>, slots: &[(u32, ScalarTy)]) -> Vec<Variable> {
    slots
        .iter()
        .map(|&(_, ty)| b.declare_var(cl_type(ty)))
        .collect()
}

fn create_ip_blocks(b: &mut FunctionBuilder<'_>, reachable: &[usize]) -> HashMap<usize, Block> {
    let mut map = HashMap::with_capacity(reachable.len());
    for &ip in reachable {
        map.insert(ip, b.create_block());
    }
    map
}

fn zero_val(b: &mut FunctionBuilder<'_>, ty: ScalarTy) -> Value {
    match ty {
        ScalarTy::Int => b.ins().iconst(types::I64, 0),
        ScalarTy::Float => b.ins().f64const(0.0),
        ScalarTy::Bool => b.ins().iconst(types::I8, 0),
    }
}

fn zero_cl_val(b: &mut FunctionBuilder<'_>, ty: Type) -> Value {
    if ty == types::F64 {
        b.ins().f64const(0.0)
    } else {
        b.ins().iconst(ty, 0)
    }
}

fn decode_slot_val(b: &mut FunctionBuilder<'_>, raw: Value, ty: ScalarTy) -> Value {
    match ty {
        ScalarTy::Int => raw,
        ScalarTy::Float => b.ins().bitcast(types::F64, MemFlagsData::new(), raw),
        ScalarTy::Bool => b.ins().ireduce(types::I8, raw),
    }
}

fn encode_slot_val(b: &mut FunctionBuilder<'_>, val: Value, ty: ScalarTy) -> Value {
    match ty {
        ScalarTy::Int => val,
        ScalarTy::Float => b.ins().bitcast(types::I64, MemFlagsData::new(), val),
        ScalarTy::Bool => b.ins().uextend(types::I64, val),
    }
}

fn spill_slots(
    b: &mut FunctionBuilder<'_>,
    slots_ptr: Value,
    slots: &[(u32, ScalarTy)],
    vars: &[Variable],
    mask: u64,
) {
    for (idx, &(_, ty)) in slots.iter().enumerate() {
        if (mask & (1u64 << idx)) != 0 {
            let v = b.use_var(vars[idx]);
            let raw = encode_slot_val(b, v, ty);
            b.ins()
                .store(MemFlagsData::trusted(), raw, slots_ptr, (idx * 8) as i32);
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
    slots: &'a [(u32, ScalarTy)],
    slot_index: &'a HashMap<u32, usize>,
    vars: &'a [Variable],
    ip_blocks: &'a HashMap<usize, Block>,
    exit_blocks: &'a HashMap<u32, Block>,
    ctx_ptr: Value,
    #[allow(dead_code)] // kept for symmetry between leaf & recursive lowerers
    slots_ptr: Option<Value>,
    countdown: Option<Variable>,
    self_ref: Option<cranelift_codegen::ir::FuncRef>,
    self_calls: &'a [SelfCallSite],
    ret_ty: Option<ScalarTy>,
    ret_widen_float: bool,
    is_recursive: bool,
    deopt_blocks: &'a mut Vec<(u32, Block)>,
}

impl<'a, 'b> Lowerer<'a, 'b> {
    fn deopt_block(&mut self, ip: usize) -> Block {
        let ip32 = ip as u32;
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

    fn read_operand(&mut self, o: Operand) -> Option<(Value, ScalarTy)> {
        match o {
            Operand::Const(c) => match self.oa.literals.get(c as usize)? {
                Zval::Long(n) => Some((self.b.ins().iconst(types::I64, *n), ScalarTy::Int)),
                Zval::Double(d) => Some((self.b.ins().f64const(*d), ScalarTy::Float)),
                Zval::Bool(v) => Some((self.b.ins().iconst(types::I8, *v as i64), ScalarTy::Bool)),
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

    fn slot_ty(&self, o: Operand) -> Option<ScalarTy> {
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
                self.b.def_var(self.vars[idx], val);
                Some(())
            }
            Operand::Unused => Some(()),
            _ => None,
        }
    }

    /// Convert a scalar value to an `i8` truthiness flag (`0` or `1`).
    /// For `Float`, checks `NaN` first and deopts to match PHP 8.5's warning.
    fn to_bool(&mut self, ip: usize, val: Value, ty: ScalarTy) -> Value {
        match ty {
            ScalarTy::Bool => val,
            ScalarTy::Int => self.b.ins().icmp_imm_s(IntCC::NotEqual, val, 0),
            ScalarTy::Float => {
                let is_nan = self.b.ins().fcmp(FloatCC::Unordered, val, val);
                let ok_blk = self.b.create_block();
                let deopt = self.deopt_block(ip);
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

    /// Emit a jump to `target_ip`, inserting a fast countdown interrupt check
    /// whenever `target_ip <= current_ip` (loop back-edge).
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
        // If either edge is a back-edge, route through a tiny trampoline block so
        // the back-edge countdown poll runs only when the back-edge is taken.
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
        ip: usize,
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
                self.guard_zero(ip, of);
                Some((res, ScalarTy::Int))
            }
            (Sub, ScalarTy::Int, ScalarTy::Int) => {
                let (res, of) = self.b.ins().ssub_overflow(a, b_val);
                self.guard_zero(ip, of);
                Some((res, ScalarTy::Int))
            }
            (Mul, ScalarTy::Int, ScalarTy::Int) => {
                let (res, of) = self.b.ins().smul_overflow(a, b_val);
                self.guard_zero(ip, of);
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
                self.guard_zero(ip, is_zero);
                Some((self.b.ins().fdiv(fa, fb), ScalarTy::Float))
            }
            (Mod, ScalarTy::Int, ScalarTy::Int) => {
                let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, b_val, 0);
                self.guard_zero(ip, is_zero);
                // PHP: `PHP_INT_MIN % -1 === 0` (avoid hardware SIGFPE trap on `srem`).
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
                // Deopt on negative shift (ArithmeticError) or >= 64 (let interpreter produce exact 0).
                let ok = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, b_val, 64);
                self.guard_nonzero(ip, ok);
                Some((self.b.ins().ishl(a, b_val), ScalarTy::Int))
            }
            (Sr, ScalarTy::Int, ScalarTy::Int) => {
                let ok = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, b_val, 64);
                self.guard_nonzero(ip, ok);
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
                // Exact match for `threeway`: if a == b { 0 } else if a < b { -1 } else { 1 }.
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

    /// If `flag != 0`, branch to cold deopt block for `ip`.
    fn guard_zero(&mut self, ip: usize, flag: Value) {
        let ok = self.b.create_block();
        let deopt = self.deopt_block(ip);
        self.b.ins().brif(flag, deopt, &[], ok, &[]);
        self.b.switch_to_block(ok);
    }

    /// If `flag == 0`, branch to cold deopt block for `ip`.
    fn guard_nonzero(&mut self, ip: usize, flag: Value) {
        let ok = self.b.create_block();
        let deopt = self.deopt_block(ip);
        self.b.ins().brif(flag, ok, &[], deopt, &[]);
        self.b.switch_to_block(ok);
    }

    fn lower_blocks(&mut self, reachable: &[usize]) -> Option<()> {
        let self_call_by_do: HashMap<usize, &SelfCallSite> = self
            .self_calls
            .iter()
            .map(|sc| (sc.do_fcall_ip, sc))
            .collect();
        let self_call_skip: HashSet<usize> = self
            .self_calls
            .iter()
            .flat_map(|sc| {
                std::iter::once(sc.init_ip).chain(sc.arg_ops.iter().map(|&(sip, _, _)| sip))
            })
            .collect();

        for &ip in reachable {
            let blk = self.ip_blocks[&ip];
            self.b.switch_to_block(blk);
            let op = &self.oa.ops[ip];

            if self_call_skip.contains(&ip) {
                self.jump_to(ip, ip + 1)?;
                continue;
            }
            if let Some(sc) = self_call_by_do.get(&ip) {
                let callee = self.self_ref?;
                let mut args = Vec::with_capacity(sc.arg_ops.len() + 1);
                for &(_, operand, _) in &sc.arg_ops {
                    let (v, _) = self.read_operand(operand)?;
                    args.push(v);
                }
                args.push(self.ctx_ptr);
                let call = self.b.ins().call(callee, &args);
                let res = self.b.inst_results(call)[0];

                // If the recursive call bailed out, immediately unwind!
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
                self.guard_zero(ip, failed);

                self.write_operand(op.result, res)?;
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

    /// Lower a single opcode. Returns `true` if this opcode emitted a terminator.
    fn lower_op(&mut self, ip: usize, op: &Op) -> Option<bool> {
        use Opcode::*;
        match op.code {
            Nop | Free | Recv | RecvInit => Some(false),
            Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsIdentical
            | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual | Spaceship => {
                let (a, aty) = self.read_operand(op.op1)?;
                let (b, bty) = self.read_operand(op.op2)?;
                let (r, _) = self.lower_binary(ip, op.code, a, aty, b, bty)?;
                self.write_operand(op.result, r)?;
                Some(false)
            }
            BwNot => {
                let (a, _) = self.read_operand(op.op1)?;
                let r = self.b.ins().bnot(a);
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Bool => {
                let (a, aty) = self.read_operand(op.op1)?;
                let r = self.to_bool(ip, a, aty);
                self.write_operand(op.result, r)?;
                Some(false)
            }
            BoolNot => {
                let (a, aty) = self.read_operand(op.op1)?;
                let truthy = self.to_bool(ip, a, aty);
                let one = self.b.ins().iconst(types::I8, 1);
                let r = self.b.ins().bxor(truthy, one);
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Cast => {
                let (a, aty) = self.read_operand(op.op1)?;
                let r = match op.ext {
                    CAST_LONG => match aty {
                        ScalarTy::Int => a,
                        ScalarTy::Bool => self.b.ins().uextend(types::I64, a),
                        ScalarTy::Float => return None,
                    },
                    CAST_DOUBLE => self.as_f64(a, aty),
                    CAST_BOOL => self.to_bool(ip, a, aty),
                    _ => return None,
                };
                self.write_operand(op.result, r)?;
                Some(false)
            }
            QmAssign | CopyTmp => {
                let (a, _) = self.read_operand(op.op1)?;
                self.write_operand(op.result, a)?;
                Some(false)
            }
            VerifyReturnType => {
                if op.op1.is_unused() {
                    return Some(false);
                }
                let (a, aty) = self.read_operand(op.op1)?;
                let dst_is_float = self.slot_ty(op.result) == Some(ScalarTy::Float);
                let r = if (self.ret_widen_float || dst_is_float) && aty == ScalarTy::Int {
                    self.b.ins().fcvt_from_sint(types::F64, a)
                } else {
                    a
                };
                self.write_operand(op.result, r)?;
                Some(false)
            }
            Assign => {
                let (v, _) = self.read_operand(op.op2)?;
                self.write_operand(op.op1, v)?;
                self.write_operand(op.result, v)?;
                Some(false)
            }
            AssignOp => {
                let (a, aty) = self.read_operand(op.op1)?;
                let (b, bty) = self.read_operand(op.op2)?;
                let (r, _) = self.lower_binary(ip, opcode_from_ext(op.ext), a, aty, b, bty)?;
                self.write_operand(op.op1, r)?;
                self.write_operand(op.result, r)?;
                Some(false)
            }
            PreInc | PreDec | PostInc | PostDec => {
                let (a, aty) = self.read_operand(op.op1)?;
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
                let (a, aty) = self.read_operand(op.op1)?;
                let truthy = self.to_bool(ip, a, aty);
                let (then_ip, else_ip) = if op.code == JmpNz {
                    (op.jmp as usize, ip + 1)
                } else {
                    (ip + 1, op.jmp as usize)
                };
                self.branch_on(ip, truthy, then_ip, else_ip)?;
                Some(true)
            }
            JmpZEx | JmpNzEx => {
                let (a, aty) = self.read_operand(op.op1)?;
                let truthy = self.to_bool(ip, a, aty);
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
                if self.is_recursive {
                    // Restore recursion budget on normal return.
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
                    Some(rty) => {
                        let (v, vty) = self.read_operand(op.op1)?;
                        let v = if rty == ScalarTy::Float && vty == ScalarTy::Int {
                            self.b.ins().fcvt_from_sint(types::F64, v)
                        } else {
                            v
                        };
                        if self.is_recursive {
                            v
                        } else {
                            encode_slot_val(self.b, v, rty)
                        }
                    }
                    None => self.b.ins().iconst(types::I64, 0),
                };
                self.b.ins().return_(&[ret_val]);
                Some(true)
            }
            _ => None,
        }
    }
}
