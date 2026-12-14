//! Tier-2 optimizing JIT powered by Cranelift (`cranelift-codegen` + `cranelift-jit`).
//!
//! Promotes hot `OpArray`s from Tier-1 (`fast_jit`) into SSA-optimized native
//! machine code via Cranelift's e-graph optimizer and `regalloc2`. Shares the
//! exact [`crate::fast_jit::JitCtx`] / `JitEntryFn` ABI so Tier-1 and Tier-2
//! functions interoperate transparently.

#![allow(clippy::too_many_arguments, dead_code)]

use std::cell::RefCell;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MachMemFlags, Signature, Value, types};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::Module;

use crate::fast_jit::{HelperTable, JitCtx, Layout, RET_DEOPT, RET_DONE, can_change_ip, layout};
use crate::func::Func;
use crate::opcode::{OpArray, Opcode, Operand};

/// Tier-2 promotion threshold (invocations of a Tier-1 compiled function).
pub(crate) const TIER2_THRESHOLD: u16 = 128;

struct CraneliftEngine {
    module: JITModule,
    ctx: cranelift_codegen::Context,
    builder_ctx: FunctionBuilderContext,
    call_conv: CallConv,
}

impl CraneliftEngine {
    fn new() -> Option<Self> {
        let mut flag_builder = settings::builder();
        flag_builder.set("opt_level", "speed").ok()?;
        flag_builder.set("use_colocated_libcalls", "false").ok()?;
        flag_builder.set("is_pic", "false").ok()?;
        let isa_builder = cranelift_native::builder().ok()?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .ok()?;
        let call_conv = isa.default_call_conv();
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let module = JITModule::new(builder);
        let ctx = module.make_context();
        Some(Self {
            module,
            ctx,
            builder_ctx: FunctionBuilderContext::new(),
            call_conv,
        })
    }

    fn compile(&mut self, oa: &OpArray, func: &Func, caller_scope: Option<u32>) -> usize {
        let l = layout();
        if !l.valid || oa.ops.is_empty() || oa.ops.len() > 2048 || oa.num_slots > 512 {
            return 0;
        }

        self.module.clear_context(&mut self.ctx);
        let frontend_cfg = self.module.target_config();
        let ptr_ty = frontend_cfg.pointer_type();

        // Entry signature: extern "C" fn(*mut JitCtx) -> u64
        self.ctx.func.signature.call_conv = self.call_conv;
        self.ctx.func.signature.params.push(AbiParam::new(ptr_ty));
        self.ctx
            .func
            .signature
            .returns
            .push(AbiParam::new(types::I64));

        {
            let mut builder = FunctionBuilder::new(&mut self.ctx.func, &mut self.builder_ctx);
            let lowerer = Lowerer::new(l, oa, func, caller_scope, self.call_conv, ptr_ty);
            lowerer.lower(&mut builder);
            builder.finalize(frontend_cfg);
        }

        let Ok(func_id) = self
            .module
            .declare_anonymous_function(&self.ctx.func.signature)
        else {
            return 0;
        };
        if self.module.define_function(func_id, &mut self.ctx).is_err() {
            return 0;
        }
        if self.module.finalize_definitions().is_err() {
            return 0;
        }
        self.module.get_finalized_function(func_id) as usize
    }
}

thread_local! {
    static ENGINE: RefCell<Option<CraneliftEngine>> = const { RefCell::new(None) };
}

/// Compile a hot `OpArray` into Tier-2 Cranelift native code.
/// Returns `0` on failure (caller keeps Tier-1 code).
// Keep compiler scratch space off the interpreter stack, including
// when this backend is linked but runtime compilation is disabled.
#[inline(never)]
pub(crate) fn compile_op_array(oa: &OpArray, func: &Func, caller_scope: Option<u32>) -> usize {
    #[cfg(feature = "vm-profile")]
    return crate::vm_profile::compilation(|| compile_frame(oa, func, caller_scope));
    #[cfg(not(feature = "vm-profile"))]
    compile_frame(oa, func, caller_scope)
}

fn compile_frame(oa: &OpArray, func: &Func, caller_scope: Option<u32>) -> usize {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let engine = slot.get_or_insert_with(|| {
            CraneliftEngine::new().expect("Cranelift native ISA unavailable")
        });
        engine.compile(oa, func, caller_scope)
    })
}

struct HelperSigs {
    exec_op: cranelift_codegen::ir::SigRef,
    fast_return: cranelift_codegen::ir::SigRef,
    drop_slot: cranelift_codegen::ir::SigRef,
    clone_to_slot: cranelift_codegen::ir::SigRef,
    truthy_ptr: cranelift_codegen::ir::SigRef,
    identical_ptrs: cranelift_codegen::ir::SigRef,
}

struct Lowerer<'a> {
    l: &'static Layout,
    oa: &'a OpArray,
    func: &'a Func,
    caller_scope: Option<u32>,
    call_conv: CallConv,
    ptr_ty: types::Type,
}

impl<'a> Lowerer<'a> {
    fn new(
        l: &'static Layout,
        oa: &'a OpArray,
        func: &'a Func,
        caller_scope: Option<u32>,
        call_conv: CallConv,
        ptr_ty: types::Type,
    ) -> Self {
        Self {
            l,
            oa,
            func,
            caller_scope,
            call_conv,
            ptr_ty,
        }
    }

    fn import_sigs(&self, b: &mut FunctionBuilder<'_>) -> HelperSigs {
        let make_sig =
            |b: &mut FunctionBuilder<'_>, params: &[types::Type], ret: Option<types::Type>| {
                let mut sig = Signature::new(self.call_conv);
                for &p in params {
                    sig.params.push(AbiParam::new(p));
                }
                if let Some(r) = ret {
                    sig.returns.push(AbiParam::new(r));
                }
                b.import_signature(sig)
            };
        let p = self.ptr_ty;
        HelperSigs {
            exec_op: make_sig(b, &[p, types::I32], Some(types::I64)),
            fast_return: make_sig(b, &[p, types::I32, types::I32], Some(types::I64)),
            drop_slot: make_sig(b, &[p], None),
            clone_to_slot: make_sig(b, &[p, p], None),
            truthy_ptr: make_sig(b, &[p], Some(types::I64)),
            identical_ptrs: make_sig(b, &[p, p], Some(types::I64)),
        }
    }

    fn compute_prefix_slots(&self) -> Vec<u32> {
        let ops = &self.oa.ops;
        let nops = ops.len();
        let mut earliest_back_target = nops;
        for (i, op) in ops.iter().enumerate() {
            if matches!(
                op.code,
                Opcode::Jmp
                    | Opcode::JmpZ
                    | Opcode::JmpNz
                    | Opcode::JmpZEx
                    | Opcode::JmpNzEx
                    | Opcode::Coalesce
                    | Opcode::FeResetR
                    | Opcode::FeResetRw
                    | Opcode::FeFetchR
                    | Opcode::FeFetchRw
            ) && (op.jmp as usize) <= i
                && (op.jmp as usize) < earliest_back_target
            {
                earliest_back_target = op.jmp as usize;
            }
        }
        let mut prefix_max_slot = self.func.num_params();
        let mut prefix_slots = vec![self.oa.num_slots; nops];
        for (i, op) in ops.iter().enumerate() {
            for operand in [op.op1, op.op2, op.result] {
                if let Operand::Cv(s) | Operand::Tmp(s) = operand {
                    let s1 = s as usize + 1;
                    if s1 > prefix_max_slot {
                        prefix_max_slot = s1;
                    }
                }
            }
            if i < earliest_back_target {
                prefix_slots[i] = (prefix_max_slot as u32).min(self.oa.num_slots);
            }
        }
        prefix_slots
    }

    fn lower(self, b: &mut FunctionBuilder<'_>) {
        let ops = &self.oa.ops;
        let nops = ops.len();
        let prefix_slots = self.compute_prefix_slots();
        let sigs = self.import_sigs(b);
        let mem = MachMemFlags::trusted();

        // Create one Cranelift block per bytecode IP + end + epilogues + dynamic dispatch.
        let entry_blk = b.create_block();
        b.append_block_params_for_function_params(entry_blk);
        let mut op_blks = Vec::with_capacity(nops + 1);
        for _ in 0..=nops {
            op_blks.push(b.create_block());
        }
        let blk_ret_done = b.create_block();
        let blk_ret_deopt = b.create_block();
        let blk_dispatch = b.create_block();
        b.append_block_param(blk_dispatch, types::I32);

        let timeout_var: Variable = b.declare_var(types::I64);

        // --- Entry block ---
        b.switch_to_block(entry_blk);
        let ctx_ptr = b.block_params(entry_blk)[0];
        let slots_ptr = b.ins().load(
            self.ptr_ty,
            mem,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, slots) as i32,
        );
        let this_ptr = b.ins().load(
            self.ptr_ty,
            mem,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, this_ptr) as i32,
        );
        let lits_ptr = b.ins().load(
            self.ptr_ty,
            mem,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, literals) as i32,
        );
        let helpers_ptr = b.ins().load(
            self.ptr_ty,
            mem,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, helpers) as i32,
        );
        let init_timeout = b.ins().load(
            types::I64,
            mem,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, timeout_countdown) as i32,
        );
        b.def_var(timeout_var, init_timeout);

        let resume_ip = b.ins().load(
            types::I32,
            mem,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, resume_ip) as i32,
        );
        b.ins().jump(blk_dispatch, &[resume_ip.into()]);

        // --- Dynamic IP dispatch switch ---
        b.switch_to_block(blk_dispatch);
        let disp_ip = b.block_params(blk_dispatch)[0];
        {
            let mut sw = Switch::new();
            for (i, &blk) in op_blks.iter().enumerate().take(nops) {
                sw.set_entry(i as u128, blk);
            }
            sw.emit(b, disp_ip, blk_ret_done);
        }

        // --- End-of-ops block -> RET_DONE ---
        b.switch_to_block(op_blks[nops]);
        b.ins().jump(blk_ret_done, &[]);

        // --- Epilogue: RET_DONE ---
        b.switch_to_block(blk_ret_done);
        let final_t = b.use_var(timeout_var);
        b.ins().store(
            mem,
            final_t,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, timeout_countdown) as i32,
        );
        let ret_done_val = b.ins().iconst(types::I64, RET_DONE as i64);
        b.ins().return_(&[ret_done_val]);

        // --- Epilogue: RET_DEOPT ---
        b.switch_to_block(blk_ret_deopt);
        let final_t2 = b.use_var(timeout_var);
        b.ins().store(
            mem,
            final_t2,
            ctx_ptr,
            std::mem::offset_of!(JitCtx, timeout_countdown) as i32,
        );
        let ret_deopt_val = b.ins().iconst(types::I64, RET_DEOPT as i64);
        b.ins().return_(&[ret_deopt_val]);

        let env = LowerEnv {
            l: self.l,
            oa: self.oa,
            ctx_ptr,
            slots_ptr,
            this_ptr,
            lits_ptr,
            helpers_ptr,
            timeout_var,
            sigs: &sigs,
            op_blks: &op_blks,
            blk_ret_done,
            blk_ret_deopt,
            blk_dispatch,
            ptr_ty: self.ptr_ty,
            mem,
        };

        // --- Lower each bytecode instruction ---
        for ip in 0..nops {
            b.switch_to_block(op_blks[ip]);
            let op = &ops[ip];
            let next_blk = op_blks[ip + 1];

            let lowered = match op.code {
                Opcode::Nop | Opcode::Ticks => {
                    b.ins().jump(next_blk, &[]);
                    true
                }
                Opcode::Jmp => {
                    let target = op.jmp as usize;
                    if target <= ip {
                        env.emit_backedge_poll(b, ip as u32, op_blks[target]);
                    } else {
                        b.ins().jump(op_blks[target], &[]);
                    }
                    true
                }
                Opcode::JmpZ | Opcode::JmpNz => {
                    env.emit_jmp_cond(b, ip, op, op.code == Opcode::JmpNz, next_blk)
                }
                Opcode::Coalesce => env.emit_coalesce(b, ip, op, next_blk),
                Opcode::BoolNot => env.emit_bool_not(b, ip, op, next_blk),
                Opcode::Assign => env.emit_assign(b, ip, op, next_blk),
                Opcode::QmAssign | Opcode::CopyTmp => env.emit_qm_assign(b, ip, op, next_blk),
                Opcode::Free => env.emit_free(b, op, next_blk),
                Opcode::Add | Opcode::Sub | Opcode::Mul => env.emit_int_arith(b, ip, op, next_blk),
                Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                    env.emit_inc_dec(b, ip, op, next_blk)
                }
                Opcode::IsIdentical | Opcode::IsNotIdentical => {
                    env.emit_identical(b, ip, op, op.code == Opcode::IsNotIdentical, next_blk)
                }
                Opcode::IsSmaller | Opcode::IsSmallerOrEqual => {
                    env.emit_int_cmp(b, ip, op, op.code == Opcode::IsSmallerOrEqual, next_blk)
                }
                Opcode::FetchObjR => env.emit_fetch_obj_r(b, ip, op, self.caller_scope, next_blk),
                Opcode::AssignObj => {
                    env.emit_branch_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, assign_obj),
                    );
                    true
                }
                Opcode::FetchDimR => {
                    env.emit_branch_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, fetch_dim),
                    );
                    true
                }
                Opcode::AssignDim => {
                    env.emit_branch_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, assign_dim),
                    );
                    true
                }
                Opcode::Concat => {
                    env.emit_seq_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, concat),
                        next_blk,
                    );
                    true
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    env.emit_seq_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, send_val),
                        next_blk,
                    );
                    true
                }
                Opcode::FeFetchR => {
                    env.emit_branch_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, fe_fetch),
                    );
                    true
                }
                Opcode::FeResetR => {
                    env.emit_branch_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, fe_reset),
                    );
                    true
                }
                Opcode::DoFcall => {
                    env.emit_branch_helper(
                        b,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, fast_do_fcall),
                    );
                    true
                }
                Opcode::IssetIsEmptyCv => env.emit_isset_cv(b, ip, op, next_blk),
                Opcode::TypeCheck => env.emit_type_check_op(b, ip, op, next_blk),
                Opcode::Return => {
                    env.sync_timeout(b);
                    let fptr = env.load_helper(b, std::mem::offset_of!(HelperTable, fast_return));
                    let ip_val = b.ins().iconst(types::I32, ip as i64);
                    let pref_val = b.ins().iconst(types::I32, prefix_slots[ip] as i64);
                    let call = b.ins().call_indirect(
                        env.sigs.fast_return,
                        fptr,
                        &[env.ctx_ptr, ip_val, pref_val],
                    );
                    let rv = b.inst_results(call)[0];
                    let zero = b.ins().iconst(types::I64, 0);
                    let ok = b.ins().icmp(IntCC::Equal, rv, zero);
                    let slow = b.create_block();
                    b.ins().brif(ok, blk_ret_done, &[], slow, &[]);
                    b.switch_to_block(slow);
                    env.emit_fallback(b, ip as u32, true, next_blk);
                    true
                }
                _ => false,
            };

            if !lowered {
                env.emit_fallback(b, ip as u32, can_change_ip(op.code), next_blk);
            }
        }

        b.seal_all_blocks();
    }
}

struct LowerEnv<'a> {
    l: &'static Layout,
    oa: &'a OpArray,
    ctx_ptr: Value,
    slots_ptr: Value,
    this_ptr: Value,
    lits_ptr: Value,
    helpers_ptr: Value,
    timeout_var: Variable,
    sigs: &'a HelperSigs,
    op_blks: &'a [cranelift_codegen::ir::Block],
    blk_ret_done: cranelift_codegen::ir::Block,
    blk_ret_deopt: cranelift_codegen::ir::Block,
    blk_dispatch: cranelift_codegen::ir::Block,
    ptr_ty: types::Type,
    mem: MachMemFlags,
}

impl LowerEnv<'_> {
    fn sync_timeout(&self, b: &mut FunctionBuilder<'_>) {
        let t = b.use_var(self.timeout_var);
        b.ins().store(
            self.mem,
            t,
            self.ctx_ptr,
            std::mem::offset_of!(JitCtx, timeout_countdown) as i32,
        );
    }

    fn reload_timeout(&self, b: &mut FunctionBuilder<'_>) {
        let t = b.ins().load(
            types::I64,
            self.mem,
            self.ctx_ptr,
            std::mem::offset_of!(JitCtx, timeout_countdown) as i32,
        );
        b.def_var(self.timeout_var, t);
    }

    fn load_helper(&self, b: &mut FunctionBuilder<'_>, offset: usize) -> Value {
        b.ins()
            .load(self.ptr_ty, self.mem, self.helpers_ptr, offset as i32)
    }

    fn slot_addr(&self, b: &mut FunctionBuilder<'_>, slot: u32) -> Value {
        b.ins().iadd_imm_s(self.slots_ptr, (slot as i64) * 16)
    }

    fn lit_addr(&self, b: &mut FunctionBuilder<'_>, idx: u32) -> Value {
        b.ins().iadd_imm_s(self.lits_ptr, (idx as i64) * 16)
    }

    fn operand_addr(&self, b: &mut FunctionBuilder<'_>, op: Operand) -> Option<Value> {
        match op {
            Operand::Cv(s) | Operand::Tmp(s) => Some(self.slot_addr(b, s)),
            Operand::Const(c) => Some(self.lit_addr(b, c)),
            _ => None,
        }
    }

    /// Emit scalar-tag check: returns `i8` bool (1 if tag is a no-Drop scalar).
    fn is_scalar_tag(&self, b: &mut FunctionBuilder<'_>, tag: Value) -> Value {
        let diff = b.ins().iadd_imm_s(tag, -(self.l.scalar_min as i64));
        let span = (self.l.scalar_max - self.l.scalar_min) as i64;
        b.ins()
            .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, diff, span)
    }

    /// Release any refcounted value currently in `dst_slot` before overwriting it.
    fn drop_slot_if_needed(&self, b: &mut FunctionBuilder<'_>, dst_slot: u32) {
        let dst = self.slot_addr(b, dst_slot);
        let old_tag = b
            .ins()
            .load(types::I8, self.mem, dst, self.l.tag_off as i32);
        let scalar = self.is_scalar_tag(b, old_tag);
        let slow = b.create_block();
        let cont = b.create_block();
        b.ins().brif(scalar, cont, &[], slow, &[]);
        b.switch_to_block(slow);
        let fptr = self.load_helper(b, std::mem::offset_of!(HelperTable, drop_slot));
        b.ins().call_indirect(self.sigs.drop_slot, fptr, &[dst]);
        b.ins().jump(cont, &[]);
        b.switch_to_block(cont);
    }

    /// Store a `Zval::Long(val)` into `dst_slot` (dropping old value if needed).
    fn store_long(&self, b: &mut FunctionBuilder<'_>, dst_slot: u32, val: Value) {
        self.drop_slot_if_needed(b, dst_slot);
        let dst = self.slot_addr(b, dst_slot);
        let tag_word = b.ins().iconst(types::I64, self.l.long_tag as i64);
        let tag_off = if self.l.long_off == 8 { 0 } else { 8 };
        b.ins().store(self.mem, tag_word, dst, tag_off);
        b.ins().store(self.mem, val, dst, self.l.long_off as i32);
    }

    /// Store a `Zval::Bool(val_i8)` (0 or 1) into `dst_slot`.
    fn store_bool(&self, b: &mut FunctionBuilder<'_>, dst_slot: u32, val_i8: Value) {
        self.drop_slot_if_needed(b, dst_slot);
        let dst = self.slot_addr(b, dst_slot);
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().store(self.mem, zero, dst, 0);
        b.ins().store(self.mem, zero, dst, 8);
        let tag = b.ins().iconst(types::I8, self.l.bool_tag as i64);
        b.ins().store(self.mem, tag, dst, self.l.tag_off as i32);
        b.ins()
            .store(self.mem, val_i8, dst, self.l.bool_val_off as i32);
    }

    /// Store `Zval::Undef` into `dst_slot` (without dropping old value — caller already moved/dropped).
    fn store_undef_raw(&self, b: &mut FunctionBuilder<'_>, dst_slot: u32) {
        let dst = self.slot_addr(b, dst_slot);
        let tag = b.ins().iconst(types::I8, self.l.undef_tag as i64);
        b.ins().store(self.mem, tag, dst, self.l.tag_off as i32);
    }

    /// Copy/clone 16-byte Zval from `src_addr` into `dst_slot` (after dropping `dst_slot`).
    /// Uses inline scalar copy + inline Rc bump when `inline_rc_ok`, falling back to `clone_to_slot`.
    fn clone_addr_to_slot(&self, b: &mut FunctionBuilder<'_>, src_addr: Value, dst_slot: u32) {
        self.drop_slot_if_needed(b, dst_slot);
        let dst = self.slot_addr(b, dst_slot);
        let tag = b
            .ins()
            .load(types::I8, self.mem, src_addr, self.l.tag_off as i32);
        let is_scalar = self.is_scalar_tag(b, tag);

        let fast_copy = b.create_block();
        let non_scalar = b.create_block();
        let done = b.create_block();

        b.ins().brif(is_scalar, fast_copy, &[], non_scalar, &[]);

        b.switch_to_block(fast_copy);
        let lo = b.ins().load(types::I64, self.mem, src_addr, 0);
        let hi = b.ins().load(types::I64, self.mem, src_addr, 8);
        b.ins().store(self.mem, lo, dst, 0);
        b.ins().store(self.mem, hi, dst, 8);
        b.ins().jump(done, &[]);

        b.switch_to_block(non_scalar);
        if self.l.inline_rc_ok {
            let is_str = b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, tag, 0x0F);
            let is_arr = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.arr_tag as i64);
            let is_obj = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.obj_tag as i64);
            let is_rc = b.ins().bor(is_str, is_arr);
            let is_rc = b.ins().bor(is_rc, is_obj);

            let rc_blk = b.create_block();
            let slow_blk = b.create_block();
            b.ins().brif(is_rc, rc_blk, &[], slow_blk, &[]);

            b.switch_to_block(rc_blk);
            let rc_ptr = b.ins().load(self.ptr_ty, self.mem, src_addr, 8);
            let strong = b.ins().load(types::I64, self.mem, rc_ptr, 0);
            let strong1 = b.ins().iadd_imm_s(strong, 1);
            b.ins().store(self.mem, strong1, rc_ptr, 0);
            let lo2 = b.ins().load(types::I64, self.mem, src_addr, 0);
            b.ins().store(self.mem, lo2, dst, 0);
            b.ins().store(self.mem, rc_ptr, dst, 8);
            b.ins().jump(done, &[]);

            b.switch_to_block(slow_blk);
            let fptr = self.load_helper(b, std::mem::offset_of!(HelperTable, clone_to_slot));
            b.ins()
                .call_indirect(self.sigs.clone_to_slot, fptr, &[dst, src_addr]);
            b.ins().jump(done, &[]);
        } else {
            let fptr = self.load_helper(b, std::mem::offset_of!(HelperTable, clone_to_slot));
            b.ins()
                .call_indirect(self.sigs.clone_to_slot, fptr, &[dst, src_addr]);
            b.ins().jump(done, &[]);
        }

        b.switch_to_block(done);
    }

    fn emit_backedge_poll(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: u32,
        target: cranelift_codegen::ir::Block,
    ) {
        let t = b.use_var(self.timeout_var);
        let t1 = b.ins().iadd_imm_s(t, -1);
        b.def_var(self.timeout_var, t1);
        let expired = b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, t1, 0);
        let poll_blk = b.create_block();
        b.ins().brif(expired, poll_blk, &[], target, &[]);

        b.switch_to_block(poll_blk);
        self.sync_timeout(b);
        let fptr = self.load_helper(b, std::mem::offset_of!(HelperTable, timer_tick));
        let ip_val = b.ins().iconst(types::I32, ip as i64);
        let call = b
            .ins()
            .call_indirect(self.sigs.exec_op, fptr, &[self.ctx_ptr, ip_val]);
        let rv = b.inst_results(call)[0];
        self.reload_timeout(b);
        let ok = b.ins().icmp_imm_s(IntCC::Equal, rv, 0);
        b.ins().brif(ok, target, &[], self.blk_ret_done, &[]);
    }

    fn emit_seq_helper(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: u32,
        helper_off: usize,
        next_blk: cranelift_codegen::ir::Block,
    ) {
        self.sync_timeout(b);
        let fptr = self.load_helper(b, helper_off);
        let ip_val = b.ins().iconst(types::I32, ip as i64);
        let call = b
            .ins()
            .call_indirect(self.sigs.exec_op, fptr, &[self.ctx_ptr, ip_val]);
        let rv = b.inst_results(call)[0];
        self.reload_timeout(b);
        let ok = b.ins().icmp_imm_s(IntCC::Equal, rv, 0);
        let slow = b.create_block();
        b.ins().brif(ok, next_blk, &[], slow, &[]);
        b.switch_to_block(slow);
        // Sequential helpers have already executed the opcode. Status 1
        // leaves the compiled frame and 2 resumes at the VM's updated IP.
        // Replaying the instruction can repeat side effects after a throw.
        let done = b.ins().icmp_imm_s(IntCC::Equal, rv, 1);
        b.ins()
            .brif(done, self.blk_ret_done, &[], self.blk_ret_deopt, &[]);
    }

    fn emit_branch_helper(&self, b: &mut FunctionBuilder<'_>, ip: u32, helper_off: usize) {
        self.sync_timeout(b);
        let fptr = self.load_helper(b, helper_off);
        let ip_val = b.ins().iconst(types::I32, ip as i64);
        let call = b
            .ins()
            .call_indirect(self.sigs.exec_op, fptr, &[self.ctx_ptr, ip_val]);
        let rv = b.inst_results(call)[0];
        self.reload_timeout(b);
        let neg1 = b.ins().iconst(types::I64, -1);
        let is_done = b.ins().icmp(IntCC::Equal, rv, neg1);
        let disp = b.create_block();
        b.ins().brif(is_done, self.blk_ret_done, &[], disp, &[]);

        b.switch_to_block(disp);
        let next_ip = b.ins().ireduce(types::I32, rv);
        b.ins().jump(self.blk_dispatch, &[next_ip.into()]);
    }

    fn emit_isset_cv(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        // Only inline `isset($cv)` (ext == 0); `empty($cv)` falls back.
        if op.ext != 0 {
            return false;
        }
        let Operand::Cv(si) = op.op1 else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let addr = self.slot_addr(b, si);
        let tag = b
            .ins()
            .load(types::I8, self.mem, addr, self.l.tag_off as i32);
        let is_ref = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.ref_tag as i64);
        let slow = b.create_block();
        let fast = b.create_block();
        b.ins().brif(is_ref, slow, &[], fast, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let is_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.undef_tag as i64);
        let is_null = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.null_tag as i64);
        let missing = b.ins().bor(is_undef, is_null);
        let isset = b.ins().bxor_imm_s(missing, 1);
        self.store_bool(b, dst, isset);
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_type_check_op(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        use crate::opcode::FUSE_NEXT_BRANCH;
        use crate::types::mask as type_check_mask;
        let Some(src) = self.operand_addr(b, op.op1) else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let mask = op.ext & !FUSE_NEXT_BRANCH;
        let target_tag = match mask {
            type_check_mask::NULL => Some(self.l.null_tag),
            type_check_mask::BOOL => Some(self.l.bool_tag),
            type_check_mask::LONG => Some(self.l.long_tag),
            type_check_mask::DOUBLE => Some(self.l.double_tag),
            type_check_mask::ARRAY => Some(self.l.arr_tag),
            type_check_mask::OBJECT => Some(self.l.obj_tag),
            _ => None,
        };
        let is_string_check = mask == type_check_mask::STRING;
        if target_tag.is_none() && !is_string_check {
            return false;
        }
        let tag = b
            .ins()
            .load(types::I8, self.mem, src, self.l.tag_off as i32);
        let is_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.undef_tag as i64);
        let is_ref = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.ref_tag as i64);
        let bail = b.ins().bor(is_undef, is_ref);
        let slow = b.create_block();
        let fast = b.create_block();
        b.ins().brif(bail, slow, &[], fast, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let matched = if is_string_check {
            b.ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, tag, 0x0F)
        } else {
            b.ins()
                .icmp_imm_s(IntCC::Equal, tag, target_tag.unwrap() as i64)
        };
        if let Operand::Tmp(ti) = op.op1
            && ti != dst
        {
            self.drop_slot_if_needed(b, ti);
            self.store_undef_raw(b, ti);
        }
        self.store_bool(b, dst, matched);
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_fallback(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: u32,
        branching: bool,
        next_blk: cranelift_codegen::ir::Block,
    ) {
        if branching {
            self.emit_branch_helper(b, ip, std::mem::offset_of!(HelperTable, exec_op));
        } else {
            self.emit_seq_helper(
                b,
                ip,
                std::mem::offset_of!(HelperTable, exec_op_seq),
                next_blk,
            );
        }
    }

    fn emit_jmp_cond(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        jump_if_true: bool,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Some(src) = self.operand_addr(b, op.op1) else {
            return false;
        };
        let is_tmp = matches!(op.op1, Operand::Tmp(_));
        let tag = b
            .ins()
            .load(types::I8, self.mem, src, self.l.tag_off as i32);

        let is_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.undef_tag as i64);
        let is_ref = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.ref_tag as i64);
        let need_slow = b.ins().bor(is_undef, is_ref);

        let slow_blk = b.create_block();
        let fast_blk = b.create_block();
        b.ins().brif(need_slow, slow_blk, &[], fast_blk, &[]);

        b.switch_to_block(slow_blk);
        self.emit_fallback(b, ip as u32, true, next_blk);

        b.switch_to_block(fast_blk);
        let truthy_blk = b.create_block();
        b.append_block_param(truthy_blk, types::I8);

        let is_bool = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.bool_tag as i64);
        let bool_blk = b.create_block();
        let chk_long = b.create_block();
        b.ins().brif(is_bool, bool_blk, &[], chk_long, &[]);

        b.switch_to_block(bool_blk);
        let bv = b
            .ins()
            .load(types::I8, self.mem, src, self.l.bool_val_off as i32);
        b.ins().jump(truthy_blk, &[bv.into()]);

        b.switch_to_block(chk_long);
        let is_long = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.long_tag as i64);
        let long_blk = b.create_block();
        let chk_null = b.create_block();
        b.ins().brif(is_long, long_blk, &[], chk_null, &[]);

        b.switch_to_block(long_blk);
        let lv = b
            .ins()
            .load(types::I64, self.mem, src, self.l.long_off as i32);
        let lnz = b.ins().icmp_imm_s(IntCC::NotEqual, lv, 0);
        b.ins().jump(truthy_blk, &[lnz.into()]);

        b.switch_to_block(chk_null);
        let is_null = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.null_tag as i64);
        let null_blk = b.create_block();
        let helper_blk = b.create_block();
        b.ins().brif(is_null, null_blk, &[], helper_blk, &[]);

        b.switch_to_block(null_blk);
        let z0 = b.ins().iconst(types::I8, 0);
        b.ins().jump(truthy_blk, &[z0.into()]);

        b.switch_to_block(helper_blk);
        let fptr = self.load_helper(b, std::mem::offset_of!(HelperTable, truthy_ptr));
        let call = b.ins().call_indirect(self.sigs.truthy_ptr, fptr, &[src]);
        let tr64 = b.inst_results(call)[0];
        let tr8 = b.ins().icmp_imm_s(IntCC::NotEqual, tr64, 0);
        b.ins().jump(truthy_blk, &[tr8.into()]);

        b.switch_to_block(truthy_blk);
        let is_truthy = b.block_params(truthy_blk)[0];
        if is_tmp && let Operand::Tmp(ti) = op.op1 {
            self.drop_slot_if_needed(b, ti);
            self.store_undef_raw(b, ti);
        }
        let target_ip = op.jmp as usize;
        let taken_blk = if target_ip <= ip {
            let poll = b.create_block();
            let fall = next_blk;
            if jump_if_true {
                b.ins().brif(is_truthy, poll, &[], fall, &[]);
            } else {
                b.ins().brif(is_truthy, fall, &[], poll, &[]);
            }
            b.switch_to_block(poll);
            self.emit_backedge_poll(b, ip as u32, self.op_blks[target_ip]);
            return true;
        } else {
            self.op_blks[target_ip]
        };
        if jump_if_true {
            b.ins().brif(is_truthy, taken_blk, &[], next_blk, &[]);
        } else {
            b.ins().brif(is_truthy, next_blk, &[], taken_blk, &[]);
        }
        true
    }

    fn emit_coalesce(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Some(src) = self.operand_addr(b, op.op1) else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let tag = b
            .ins()
            .load(types::I8, self.mem, src, self.l.tag_off as i32);
        let is_ref = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.ref_tag as i64);
        let slow_blk = b.create_block();
        let fast_blk = b.create_block();
        b.ins().brif(is_ref, slow_blk, &[], fast_blk, &[]);

        b.switch_to_block(slow_blk);
        self.emit_fallback(b, ip as u32, true, next_blk);

        b.switch_to_block(fast_blk);
        let is_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.undef_tag as i64);
        let is_null = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.null_tag as i64);
        let is_missing = b.ins().bor(is_undef, is_null);
        let hit_blk = b.create_block();
        b.ins().brif(is_missing, next_blk, &[], hit_blk, &[]);

        b.switch_to_block(hit_blk);
        if let Operand::Tmp(ti) = op.op1 {
            if ti != dst {
                self.drop_slot_if_needed(b, dst);
                let daddr = self.slot_addr(b, dst);
                let lo = b.ins().load(types::I64, self.mem, src, 0);
                let hi = b.ins().load(types::I64, self.mem, src, 8);
                b.ins().store(self.mem, lo, daddr, 0);
                b.ins().store(self.mem, hi, daddr, 8);
                self.store_undef_raw(b, ti);
            }
        } else {
            self.clone_addr_to_slot(b, src, dst);
        }
        b.ins().jump(self.op_blks[op.jmp as usize], &[]);
        true
    }

    fn emit_bool_not(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Some(src) = self.operand_addr(b, op.op1) else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let tag = b
            .ins()
            .load(types::I8, self.mem, src, self.l.tag_off as i32);
        let is_bool = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.bool_tag as i64);
        let fast = b.create_block();
        let slow = b.create_block();
        b.ins().brif(is_bool, fast, &[], slow, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let bv = b
            .ins()
            .load(types::I8, self.mem, src, self.l.bool_val_off as i32);
        let inv = b.ins().bxor_imm_s(bv, 1);
        self.store_bool(b, dst, inv);
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_assign(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Operand::Cv(dst) = op.op1 else {
            return false;
        };
        if !op.result.is_unused() {
            return false;
        }
        let Some(src) = self.operand_addr(b, op.op2) else {
            return false;
        };
        // Bail if dst currently holds a Zval::Ref (assign-through-ref).
        let dst_addr = self.slot_addr(b, dst);
        let dst_tag = b
            .ins()
            .load(types::I8, self.mem, dst_addr, self.l.tag_off as i32);
        let dst_ref = b
            .ins()
            .icmp_imm_s(IntCC::Equal, dst_tag, self.l.ref_tag as i64);

        let src_tag = b
            .ins()
            .load(types::I8, self.mem, src, self.l.tag_off as i32);
        let src_ref = b
            .ins()
            .icmp_imm_s(IntCC::Equal, src_tag, self.l.ref_tag as i64);
        let src_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, src_tag, self.l.undef_tag as i64);
        let bail = b.ins().bor(dst_ref, src_ref);
        let bail = b.ins().bor(bail, src_undef);

        let slow = b.create_block();
        let fast = b.create_block();
        b.ins().brif(bail, slow, &[], fast, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        if let Operand::Tmp(ti) = op.op2 {
            // Move Tmp -> Cv without cloning
            self.drop_slot_if_needed(b, dst);
            let lo = b.ins().load(types::I64, self.mem, src, 0);
            let hi = b.ins().load(types::I64, self.mem, src, 8);
            b.ins().store(self.mem, lo, dst_addr, 0);
            b.ins().store(self.mem, hi, dst_addr, 8);
            self.store_undef_raw(b, ti);
        } else if op.op2 != Operand::Cv(dst) {
            self.clone_addr_to_slot(b, src, dst);
        }
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_qm_assign(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Some(src) = self.operand_addr(b, op.op1) else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let src_tag = b
            .ins()
            .load(types::I8, self.mem, src, self.l.tag_off as i32);
        let src_ref = b
            .ins()
            .icmp_imm_s(IntCC::Equal, src_tag, self.l.ref_tag as i64);
        let src_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, src_tag, self.l.undef_tag as i64);
        let bail = b.ins().bor(src_ref, src_undef);

        let slow = b.create_block();
        let fast = b.create_block();
        b.ins().brif(bail, slow, &[], fast, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        if op.code == Opcode::QmAssign
            && let Operand::Tmp(ti) = op.op1
        {
            if ti != dst {
                self.drop_slot_if_needed(b, dst);
                let dst_addr = self.slot_addr(b, dst);
                let lo = b.ins().load(types::I64, self.mem, src, 0);
                let hi = b.ins().load(types::I64, self.mem, src, 8);
                b.ins().store(self.mem, lo, dst_addr, 0);
                b.ins().store(self.mem, hi, dst_addr, 8);
                self.store_undef_raw(b, ti);
            }
        } else if op.op1 != Operand::Cv(dst) {
            self.clone_addr_to_slot(b, src, dst);
        }
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_free(
        &self,
        b: &mut FunctionBuilder<'_>,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Operand::Tmp(ti) = op.op1 else {
            return false;
        };
        self.drop_slot_if_needed(b, ti);
        self.store_undef_raw(b, ti);
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_int_arith(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let (Some(a1), Some(a2)) = (self.operand_addr(b, op.op1), self.operand_addr(b, op.op2))
        else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let t1 = b.ins().load(types::I8, self.mem, a1, self.l.tag_off as i32);
        let t2 = b.ins().load(types::I8, self.mem, a2, self.l.tag_off as i32);
        let ok1 = b.ins().icmp_imm_s(IntCC::Equal, t1, self.l.long_tag as i64);
        let ok2 = b.ins().icmp_imm_s(IntCC::Equal, t2, self.l.long_tag as i64);
        let both = b.ins().band(ok1, ok2);

        let fast = b.create_block();
        let slow = b.create_block();
        b.ins().brif(both, fast, &[], slow, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let v1 = b
            .ins()
            .load(types::I64, self.mem, a1, self.l.long_off as i32);
        let v2 = b
            .ins()
            .load(types::I64, self.mem, a2, self.l.long_off as i32);
        let (res, ovf) = match op.code {
            Opcode::Add => b.ins().sadd_overflow(v1, v2),
            Opcode::Sub => b.ins().ssub_overflow(v1, v2),
            Opcode::Mul => b.ins().smul_overflow(v1, v2),
            _ => unreachable!(),
        };
        let ok_blk = b.create_block();
        b.ins().brif(ovf, slow, &[], ok_blk, &[]);

        b.switch_to_block(ok_blk);
        self.store_long(b, dst, res);
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_inc_dec(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Operand::Cv(slot) = op.op1 else {
            return false;
        };
        let addr = self.slot_addr(b, slot);
        let tag = b
            .ins()
            .load(types::I8, self.mem, addr, self.l.tag_off as i32);
        let is_long = b
            .ins()
            .icmp_imm_s(IntCC::Equal, tag, self.l.long_tag as i64);

        let fast = b.create_block();
        let slow = b.create_block();
        b.ins().brif(is_long, fast, &[], slow, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let cur = b
            .ins()
            .load(types::I64, self.mem, addr, self.l.long_off as i32);
        let one = b.ins().iconst(types::I64, 1);
        let (next_val, ovf) = match op.code {
            Opcode::PreInc | Opcode::PostInc => b.ins().sadd_overflow(cur, one),
            Opcode::PreDec | Opcode::PostDec => b.ins().ssub_overflow(cur, one),
            _ => unreachable!(),
        };
        let ok_blk = b.create_block();
        b.ins().brif(ovf, slow, &[], ok_blk, &[]);

        b.switch_to_block(ok_blk);
        b.ins()
            .store(self.mem, next_val, addr, self.l.long_off as i32);
        if let Operand::Tmp(dst) | Operand::Cv(dst) = op.result {
            let out_val = match op.code {
                Opcode::PreInc | Opcode::PreDec => next_val,
                Opcode::PostInc | Opcode::PostDec => cur,
                _ => unreachable!(),
            };
            self.store_long(b, dst, out_val);
        }
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_identical(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        negate: bool,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let (Some(a1), Some(a2)) = (self.operand_addr(b, op.op1), self.operand_addr(b, op.op2))
        else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let t1 = b.ins().load(types::I8, self.mem, a1, self.l.tag_off as i32);
        let t2 = b.ins().load(types::I8, self.mem, a2, self.l.tag_off as i32);

        let u1 = b
            .ins()
            .icmp_imm_s(IntCC::Equal, t1, self.l.undef_tag as i64);
        let u2 = b
            .ins()
            .icmp_imm_s(IntCC::Equal, t2, self.l.undef_tag as i64);
        let r1 = b.ins().icmp_imm_s(IntCC::Equal, t1, self.l.ref_tag as i64);
        let r2 = b.ins().icmp_imm_s(IntCC::Equal, t2, self.l.ref_tag as i64);
        let bail = b.ins().bor(u1, u2);
        let bail = b.ins().bor(bail, r1);
        let bail = b.ins().bor(bail, r2);

        let slow = b.create_block();
        let fast = b.create_block();
        b.ins().brif(bail, slow, &[], fast, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let res_blk = b.create_block();
        b.append_block_param(res_blk, types::I8);

        let both_long = {
            let l1 = b.ins().icmp_imm_s(IntCC::Equal, t1, self.l.long_tag as i64);
            let l2 = b.ins().icmp_imm_s(IntCC::Equal, t2, self.l.long_tag as i64);
            b.ins().band(l1, l2)
        };
        let long_blk = b.create_block();
        let other_blk = b.create_block();
        b.ins().brif(both_long, long_blk, &[], other_blk, &[]);

        b.switch_to_block(long_blk);
        let v1 = b
            .ins()
            .load(types::I64, self.mem, a1, self.l.long_off as i32);
        let v2 = b
            .ins()
            .load(types::I64, self.mem, a2, self.l.long_off as i32);
        let eq = b.ins().icmp(IntCC::Equal, v1, v2);
        b.ins().jump(res_blk, &[eq.into()]);

        b.switch_to_block(other_blk);
        let fptr = self.load_helper(b, std::mem::offset_of!(HelperTable, identical_ptrs));
        let call = b
            .ins()
            .call_indirect(self.sigs.identical_ptrs, fptr, &[a1, a2]);
        let rv = b.inst_results(call)[0];
        let eq2 = b.ins().icmp_imm_s(IntCC::NotEqual, rv, 0);
        b.ins().jump(res_blk, &[eq2.into()]);

        b.switch_to_block(res_blk);
        let eq_val = b.block_params(res_blk)[0];
        let final_bool = if negate {
            b.ins().bxor_imm_s(eq_val, 1)
        } else {
            eq_val
        };
        if let Operand::Tmp(ti) = op.op1
            && ti != dst
        {
            self.drop_slot_if_needed(b, ti);
            self.store_undef_raw(b, ti);
        }
        if let Operand::Tmp(ti) = op.op2
            && ti != dst
            && op.op2 != op.op1
        {
            self.drop_slot_if_needed(b, ti);
            self.store_undef_raw(b, ti);
        }
        self.store_bool(b, dst, final_bool);
        b.ins().jump(next_blk, &[]);
        true
    }

    fn emit_int_cmp(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        or_equal: bool,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let (Some(a1), Some(a2)) = (self.operand_addr(b, op.op1), self.operand_addr(b, op.op2))
        else {
            return false;
        };
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        let t1 = b.ins().load(types::I8, self.mem, a1, self.l.tag_off as i32);
        let t2 = b.ins().load(types::I8, self.mem, a2, self.l.tag_off as i32);
        let ok1 = b.ins().icmp_imm_s(IntCC::Equal, t1, self.l.long_tag as i64);
        let ok2 = b.ins().icmp_imm_s(IntCC::Equal, t2, self.l.long_tag as i64);
        let both = b.ins().band(ok1, ok2);

        let fast = b.create_block();
        let slow = b.create_block();
        b.ins().brif(both, fast, &[], slow, &[]);

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(fast);
        let v1 = b
            .ins()
            .load(types::I64, self.mem, a1, self.l.long_off as i32);
        let v2 = b
            .ins()
            .load(types::I64, self.mem, a2, self.l.long_off as i32);
        let cc = if or_equal {
            IntCC::SignedLessThanOrEqual
        } else {
            IntCC::SignedLessThan
        };
        let cmp = b.ins().icmp(cc, v1, v2);
        self.store_bool(b, dst, cmp);
        b.ins().jump(next_blk, &[]);
        true
    }

    /// Lower the same borrowed read as the ARM64 frame compiler. The miss
    /// block materializes the property and leaves FetchDimR reachable.
    fn emit_property_index(
        &self,
        b: &mut FunctionBuilder<'_>,
        plan: crate::fast_jit::PropertyIndex,
        property: Value,
        tag: Value,
        miss: cranelift_codegen::ir::Block,
    ) {
        let guard = |b: &mut FunctionBuilder<'_>, ok| {
            let cont = b.create_block();
            b.ins().brif(ok, cont, &[], miss, &[]);
            b.switch_to_block(cont);
        };
        let l = self.l;
        let is_array = b.ins().icmp_imm_s(IntCC::Equal, tag, l.arr_tag as i64);
        guard(b, is_array);
        for slot in [plan.array_tmp, plan.result] {
            let addr = self.slot_addr(b, slot);
            let old = b.ins().load(types::I8, self.mem, addr, l.tag_off as i32);
            let scalar = self.is_scalar_tag(b, old);
            guard(b, scalar);
        }
        let key = self.operand_addr(b, plan.key).unwrap();
        let kind = b.ins().load(types::I8, self.mem, key, l.tag_off as i32);
        let integer = b.ins().icmp_imm_s(IntCC::Equal, kind, l.long_tag as i64);
        guard(b, integer);
        let index = b.ins().load(types::I64, self.mem, key, l.long_off as i32);
        let raw = b.ins().load(self.ptr_ty, self.mem, property, 8);
        let array = b.ins().iadd_imm_s(raw, l.rc_box_bias as i64);
        for offset in [l.arr_shared_off, l.arr_borrow_off, l.arr_disc_off] {
            let word = b.ins().load(types::I64, self.mem, array, offset as i32);
            let zero = b.ins().icmp_imm_s(IntCC::Equal, word, 0);
            guard(b, zero);
        }
        let flags = b
            .ins()
            .load(types::I8, self.mem, array, l.arr_flags_off as i32);
        let reset = b.ins().band_imm_s(flags, 1);
        let ready = b.ins().icmp_imm_s(IntCC::Equal, reset, 0);
        guard(b, ready);
        let len = b
            .ins()
            .load(types::I64, self.mem, array, l.arr_packed_len_off as i32);
        let inside = b.ins().icmp(IntCC::UnsignedLessThan, index, len);
        guard(b, inside);
        let values = b
            .ins()
            .load(self.ptr_ty, self.mem, array, l.arr_packed_ptr_off as i32);
        let offset = b.ins().ishl_imm_u(index, 4);
        let element = b.ins().iadd(values, offset);
        let kind = b.ins().load(types::I8, self.mem, element, l.tag_off as i32);
        let scalar = self.is_scalar_tag(b, kind);
        guard(b, scalar);
        let defined = b
            .ins()
            .icmp_imm_s(IntCC::NotEqual, kind, l.undef_tag as i64);
        guard(b, defined);
        let dst = self.slot_addr(b, plan.result);
        if plan.result != plan.array_tmp {
            self.store_undef_raw(b, plan.array_tmp);
        }
        for off in [0, 8] {
            let word = b.ins().load(types::I64, self.mem, element, off);
            b.ins().store(self.mem, word, dst, off);
        }
        b.ins().jump(self.op_blks[plan.resume], &[]);
    }

    fn emit_fetch_obj_r(
        &self,
        b: &mut FunctionBuilder<'_>,
        ip: usize,
        op: &crate::opcode::Op,
        caller_scope: Option<u32>,
        next_blk: cranelift_codegen::ir::Block,
    ) -> bool {
        let Some((cached_ce, cached_scope, prop_slot)) = self.oa.property_cache.peek_recent(op.ext)
        else {
            return false;
        };
        if cached_scope != caller_scope {
            return false;
        }
        let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
            return false;
        };
        if !matches!(op.op1, Operand::Unused | Operand::Cv(_)) {
            return false;
        }

        let slow = b.create_block();
        let have_obj = b.create_block();
        b.append_block_param(have_obj, self.ptr_ty);

        match op.op1 {
            Operand::Unused => {
                let is_null = b.ins().icmp_imm_s(IntCC::Equal, self.this_ptr, 0);
                b.ins()
                    .brif(is_null, slow, &[], have_obj, &[self.this_ptr.into()]);
            }
            Operand::Cv(si) => {
                let saddr = self.slot_addr(b, si);
                let tag = b
                    .ins()
                    .load(types::I8, self.mem, saddr, self.l.tag_off as i32);
                let is_obj = b.ins().icmp_imm_s(IntCC::Equal, tag, self.l.obj_tag as i64);
                let load_obj = b.create_block();
                b.ins().brif(is_obj, load_obj, &[], slow, &[]);
                b.switch_to_block(load_obj);
                let raw = b
                    .ins()
                    .load(self.ptr_ty, self.mem, saddr, self.l.obj_ptr_off as i32);
                let obj = if self.l.rc_box_bias != 0 {
                    b.ins().iadd_imm_s(raw, self.l.rc_box_bias as i64)
                } else {
                    raw
                };
                b.ins().jump(have_obj, &[obj.into()]);
            }
            _ => unreachable!(),
        }

        b.switch_to_block(slow);
        self.emit_fallback(b, ip as u32, false, next_blk);

        b.switch_to_block(have_obj);
        let obj = b.block_params(have_obj)[0];
        let ce = b
            .ins()
            .load(self.ptr_ty, self.mem, obj, self.l.zobj_ce_off as i32);
        let ce_id = b
            .ins()
            .load(types::I32, self.mem, ce, self.l.ce_id_off as i32);
        let ce_ok = b.ins().icmp_imm_s(IntCC::Equal, ce_id, cached_ce as i64);
        let chk_flags = b.create_block();
        b.ins().brif(ce_ok, chk_flags, &[], slow, &[]);

        b.switch_to_block(chk_flags);
        let flags = b
            .ins()
            .load(types::I32, self.mem, obj, self.l.zobj_flags_off as i32);
        let blocked = b.ins().band_imm_s(flags, self.l.prop_blocked_flags as i64);
        let flags_ok = b.ins().icmp_imm_s(IntCC::Equal, blocked, 0);
        let chk_borrow = b.create_block();
        b.ins().brif(flags_ok, chk_borrow, &[], slow, &[]);

        b.switch_to_block(chk_borrow);
        let borrow = b.ins().load(
            types::I64,
            self.mem,
            obj,
            self.l.zobj_props_borrow_off as i32,
        );
        let not_mut = b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, borrow, 0);
        let chk_len = b.create_block();
        b.ins().brif(not_mut, chk_len, &[], slow, &[]);

        b.switch_to_block(chk_len);
        let plen = b
            .ins()
            .load(types::I64, self.mem, obj, self.l.zobj_props_len_off as i32);
        let in_bounds = b
            .ins()
            .icmp_imm_s(IntCC::UnsignedGreaterThan, plen, prop_slot as i64);
        let read_blk = b.create_block();
        b.ins().brif(in_bounds, read_blk, &[], slow, &[]);

        b.switch_to_block(read_blk);
        let pptr = b
            .ins()
            .load(self.ptr_ty, self.mem, obj, self.l.zobj_props_ptr_off as i32);
        let val_addr = b.ins().iadd_imm_s(pptr, (prop_slot as i64) * 16);
        let vtag = b
            .ins()
            .load(types::I8, self.mem, val_addr, self.l.tag_off as i32);
        let v_undef = b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, self.l.undef_tag as i64);
        let v_ref = b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, self.l.ref_tag as i64);
        let v_bad = b.ins().bor(v_undef, v_ref);
        let copy_blk = b.create_block();
        b.ins().brif(v_bad, slow, &[], copy_blk, &[]);

        b.switch_to_block(copy_blk);
        if let Some(plan) = crate::fast_jit::PropertyIndex::analyze(self.oa, ip, self.l) {
            let miss = b.create_block();
            self.emit_property_index(b, plan, val_addr, vtag, miss);
            b.switch_to_block(miss);
        }
        self.clone_addr_to_slot(b, val_addr, dst);
        b.ins().jump(next_blk, &[]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Vm;

    #[test]
    fn cranelift_compiles_and_executes_hot_php_loop() {
        let _request = crate::RequestGuard::begin();
        let src = r#"<?php
function sum_to(int $n): int {
    $s = 0;
    for ($i = 1; $i <= $n; $i++) {
        $s = $s + $i;
    }
    return $s;
}
$total = 0;
for ($k = 0; $k < 200; $k++) {
    $total += sum_to(50);
}
echo $total;
"#;
        let mut vm = Vm::new();
        vm.run_stdin_source(src.as_bytes());
        assert!(vm.exception.is_none());
        let func = vm.find_function(b"sum_to").expect("sum_to defined");
        let oa = func.op_array().expect("op_array");
        let code_ptr = compile_op_array(oa, &func, None);
        assert!(code_ptr > 1, "Cranelift failed to compile sum_to");
        // Install Tier-2 Cranelift code and execute via Vm
        oa.fast_jit_code.set(code_ptr);
        let res = vm.call_value(
            &crate::zval::Zval::str(b"sum_to".to_vec()),
            vec![crate::zval::Zval::Long(100)],
        );
        assert!(matches!(res, Some(crate::zval::Zval::Long(5050))));
    }
}
