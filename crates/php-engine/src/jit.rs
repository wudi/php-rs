//! Baseline JIT for pure integer functions.
//!
//! Only a narrow, checkable class is compiled: a plain user function with one
//! untyped parameter whose body only moves integers between its own slots,
//! does checked integer arithmetic and comparisons, and calls itself. Calls
//! with any other argument, and an arithmetic overflow, deoptimise: the whole
//! call then runs in the interpreter.
//!
//! That fallback is sound because a compiled body has no observable effect
//! before it returns. It reads no globals, allocates nothing and calls nothing
//! but itself, so re-running it from the start produces exactly what the
//! interpreter would have. An ineligible callee is simply not compiled.
//!
//! Current limit: one by-value parameter; calls may only recurse into the
//! same function.

use cranelift::codegen::ir::UserFuncName;
use cranelift::jit::{JITBuilder, JITModule};
use cranelift::module::{Linkage, Module, default_libcall_names};
use cranelift::prelude::*;

use crate::func::Func;
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::Zval;

/// `OpArray::jit` sentinels. A code address is at least 4-byte aligned, so it
/// never collides with either.
pub(crate) const UNTRIED: usize = 0;
pub(crate) const INELIGIBLE: usize = 1;

/// Native recursion is capped well below the process stack; past the cap the
/// call deoptimises and the interpreter applies its own limit.
const MAX_DEPTH: i64 = 8000;

/// `extern "C" fn(arg: i64, out: *mut i64, depth: u32) -> u32`; status 0 is
/// "wrote `out`", 1 is "run this call in the interpreter".
type JitFn = unsafe extern "C" fn(i64, *mut i64, u32) -> u32;

thread_local! {
    static ENGINE: std::cell::RefCell<Option<JITModule>> = const {
        std::cell::RefCell::new(None)
    };
}

impl OpArray {
    /// The compiled entry point, if this op array is (or can be) JITed.
    pub(crate) fn jit_entry(&self, func: &Func) -> Option<usize> {
        match self.jit.get() {
            UNTRIED => {
                let entry = if eligible(func, self) {
                    compile(self).unwrap_or(INELIGIBLE)
                } else {
                    INELIGIBLE
                };
                self.jit.set(entry);
                (entry > INELIGIBLE).then_some(entry)
            }
            INELIGIBLE => None,
            entry => Some(entry),
        }
    }
}

/// Run a compiled function. `arg` is the single argument, already known to be
/// a `Long`, and `out` receives the result when the status is 0.
#[inline]
pub(crate) unsafe fn invoke(entry: usize, arg: i64, out: &mut i64) -> u32 {
    let f: JitFn = unsafe { std::mem::transmute(entry) };
    unsafe { f(arg, out as *mut i64, 0) }
}

fn lit_long(oa: &OpArray, i: u32) -> Option<i64> {
    match oa.literals.get(i as usize) {
        Some(Zval::Long(v)) => Some(*v),
        _ => None,
    }
}

/// A slot operand: CV 0 (the one parameter) or any temp, always an `i64`.
fn int_operand(oa: &OpArray, o: Operand) -> bool {
    match o {
        Operand::Cv(i) => i == 0,
        Operand::Tmp(i) => (i as usize) < oa.num_slots as usize,
        Operand::Const(i) => lit_long(oa, i).is_some(),
        Operand::Unused | Operand::Path => false,
    }
}

fn slot_operand(oa: &OpArray, o: Operand) -> bool {
    match o {
        Operand::Cv(i) => i == 0,
        Operand::Tmp(i) => (i as usize) < oa.num_slots as usize,
        Operand::Const(_) | Operand::Unused | Operand::Path => false,
    }
}

fn same_name(lit: &[u8], name: &[u8]) -> bool {
    lit.eq_ignore_ascii_case(name)
}

/// Can `oa` be compiled? Deliberately conservative: anything this does not
/// understand is left to the interpreter.
fn eligible(func: &Func, oa: &OpArray) -> bool {
    if func.scope.is_some()
        || func.is_closure()
        || func.returns_ref()
        || func.is_variadic()
        || func.ret_type.is_some()
        || func.params.len() != 1
        || func.required != 1
    {
        return false;
    }
    let p = &func.params[0];
    if p.ty.is_some() || p.by_ref || p.prefer_ref || p.variadic {
        return false;
    }
    if !oa.auto_globals.is_empty()
        || !oa.try_catch.is_empty()
        || oa.is_generator
        || oa.ops.is_empty()
    {
        return false;
    }
    let ops = &oa.ops;
    let mut middle = vec![false; ops.len()];
    let mut i = 0;
    while i < ops.len() {
        let op = &ops[i];
        let ok = match op.code {
            Opcode::Recv => {
                matches!(op.op1, Operand::Const(c) if lit_long(oa, c) == Some(1))
                    && op.result == Operand::Cv(0)
            }
            Opcode::Nop => true,
            Opcode::QmAssign => int_operand(oa, op.op1) && slot_operand(oa, op.result),
            Opcode::Add | Opcode::Sub | Opcode::Mul => {
                int_operand(oa, op.op1) && int_operand(oa, op.op2) && slot_operand(oa, op.result)
            }
            Opcode::IsSmaller | Opcode::IsSmallerOrEqual => {
                int_operand(oa, op.op1) && int_operand(oa, op.op2) && slot_operand(oa, op.result)
            }
            Opcode::SendVal => int_operand(oa, op.op1) && op.op2 == Operand::Unused,
            Opcode::DoFcall => slot_operand(oa, op.result),
            Opcode::Jmp => (op.jmp as usize) < ops.len(),
            Opcode::JmpZ | Opcode::JmpNz => {
                int_operand(oa, op.op1) && (op.jmp as usize) < ops.len()
            }
            Opcode::Return => match op.op1 {
                Operand::Const(i) => matches!(
                    oa.literals.get(i as usize),
                    Some(Zval::Long(_)) | Some(Zval::Null)
                ),
                o => int_operand(oa, o),
            },
            Opcode::InitFcallByName => {
                // `INIT_FCALL_BY_NAME <self>`, then the argument expression,
                // then one `SEND_VAL arg` + `DO_FCALL`
                if !(matches!(
                    op.op2,
                    Operand::Const(i) if matches!(
                        oa.literals.get(i as usize),
                        Some(Zval::Str(s)) if same_name(s.as_bytes(), func.name.as_bytes())
                    )
                ) && op.op1 == Operand::Unused
                    && op.result == Operand::Unused)
                {
                    false
                } else {
                    let mut j = i + 1;
                    while j < ops.len() && ops[j].code != Opcode::SendVal {
                        if matches!(
                            ops[j].code,
                            Opcode::InitFcallByName
                                | Opcode::DoFcall
                                | Opcode::Jmp
                                | Opcode::JmpZ
                                | Opcode::JmpNz
                                | Opcode::Return
                        ) {
                            return false;
                        }
                        j += 1;
                    }
                    if j + 1 >= ops.len()
                        || ops[j + 1].code != Opcode::DoFcall
                        || !int_operand(oa, ops[j].op1)
                        || ops[j].op2 != Operand::Unused
                        || !slot_operand(oa, ops[j + 1].result)
                    {
                        return false;
                    }
                    // the call's setup and argument are one unit: no jump may
                    // land inside it
                    for m in middle.iter_mut().take(j + 2).skip(i + 1) {
                        *m = true;
                    }
                    true
                }
            }
            _ => false,
        };
        if !ok {
            return false;
        }
        i += 1;
    }
    // a jump may not land inside a call's SEND/DO_FCALL
    for op in ops {
        let target = op.jmp as usize;
        if matches!(op.code, Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz)
            && middle.get(target).copied().unwrap_or(false)
        {
            return false;
        }
    }
    true
}

fn make_module() -> Option<JITModule> {
    let mut builder = settings::builder();
    builder.set("is_pic", "false").ok()?;
    builder.set("use_colocated_libcalls", "false").ok()?;
    let isa = cranelift::native::builder()
        .ok()?
        .finish(settings::Flags::new(builder))
        .ok()?;
    Some(JITModule::new(JITBuilder::with_isa(
        isa,
        default_libcall_names(),
    )))
}

fn compile(oa: &OpArray) -> Option<usize> {
    ENGINE.with(|engine| {
        let mut engine = engine.borrow_mut();
        if engine.is_none() {
            *engine = make_module();
        }
        lower(engine.as_mut()?, oa)
    })
}

/// One block per op that can be reached. Blocks created for jump targets are
/// filled when the linear walk gets to their op.
fn block_at(blocks: &mut [Option<Block>], bcx: &mut FunctionBuilder, i: usize) -> Block {
    match blocks[i] {
        Some(b) => b,
        None => {
            let b = bcx.create_block();
            blocks[i] = Some(b);
            b
        }
    }
}

fn lower(module: &mut JITModule, oa: &OpArray) -> Option<usize> {
    let ops = &oa.ops;
    let n = ops.len();
    let ptr_ty = module.target_config().pointer_type();
    let mut ctx = module.make_context();
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(types::I32));
    sig.returns.push(AbiParam::new(types::I32));
    ctx.func.signature = sig.clone();
    let sym = format!("php_jit_{:x}", oa as *const OpArray as usize);
    let fid = match module.declare_function(&sym, Linkage::Local, &sig) {
        Ok(v) => v,
        Err(_) => return None,
    };
    ctx.func.name = UserFuncName::user(0, fid.as_u32());

    {
        let mut fctx = FunctionBuilderContext::new();
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let deopt = bcx.create_block();
        let entry = bcx.create_block();
        bcx.switch_to_block(entry);
        bcx.append_block_params_for_function_params(entry);
        let args = bcx.block_params(entry).to_vec();
        let (arg, out_ptr, depth) = (args[0], args[1], args[2]);

        let vars: Vec<Variable> = (0..oa.num_slots)
            .map(|_| bcx.declare_var(types::I64))
            .collect();
        let zero = bcx.ins().iconst(types::I64, 0);
        for &v in &vars {
            bcx.def_var(v, zero);
        }
        bcx.def_var(vars[0], arg);

        let self_ref = module.declare_func_in_func(fid, &mut bcx.func);
        let out_slot =
            bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let flags = MemFlagsData::new();

        let start = bcx.create_block();
        let too_deep = bcx
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThan, depth, MAX_DEPTH);
        bcx.ins().brif(too_deep, deopt, &[], start, &[]);

        let mut blocks: Vec<Option<Block>> = vec![None; n];
        blocks[0] = Some(start);
        let mut pending: Option<Operand> = None;
        let mut i = 0;
        while i < n {
            let b = block_at(&mut blocks, &mut bcx, i);
            bcx.switch_to_block(b);
            let op = &ops[i];
            // Op index to continue at when the op falls through, and whether
            // the emitted code already ended the block.
            let next = i + 1;
            let mut terminated = false;
            let read = |bcx: &mut FunctionBuilder, o: Operand| -> Value {
                match o {
                    Operand::Const(c) => bcx.ins().iconst(types::I64, lit_long(oa, c).unwrap()),
                    Operand::Cv(s) | Operand::Tmp(s) => bcx.use_var(vars[s as usize]),
                    Operand::Unused | Operand::Path => unreachable!(),
                }
            };
            match op.code {
                Opcode::Nop | Opcode::Recv => {}
                Opcode::QmAssign => {
                    let v = read(&mut bcx, op.op1);
                    def_result(&mut bcx, &vars, op.result, v);
                }
                Opcode::Add | Opcode::Sub | Opcode::Mul => {
                    let a = read(&mut bcx, op.op1);
                    let z = read(&mut bcx, op.op2);
                    let (res, of) = match op.code {
                        Opcode::Add => bcx.ins().sadd_overflow(a, z),
                        Opcode::Sub => bcx.ins().ssub_overflow(a, z),
                        _ => bcx.ins().smul_overflow(a, z),
                    };
                    let cont = bcx.create_block();
                    bcx.ins().brif(of, deopt, &[], cont, &[]);
                    bcx.switch_to_block(cont);
                    def_result(&mut bcx, &vars, op.result, res);
                }
                Opcode::IsSmaller | Opcode::IsSmallerOrEqual => {
                    let a = read(&mut bcx, op.op1);
                    let z = read(&mut bcx, op.op2);
                    let cc = if op.code == Opcode::IsSmaller {
                        IntCC::SignedLessThan
                    } else {
                        IntCC::SignedLessThanOrEqual
                    };
                    let c = bcx.ins().icmp(cc, a, z);
                    let v = bcx.ins().uextend(types::I64, c);
                    def_result(&mut bcx, &vars, op.result, v);
                }
                Opcode::Jmp => {
                    let target = block_at(&mut blocks, &mut bcx, op.jmp as usize);
                    bcx.ins().jump(target, &[]);
                    terminated = true;
                }
                Opcode::JmpZ | Opcode::JmpNz => {
                    let v = read(&mut bcx, op.op1);
                    let cc = if op.code == Opcode::JmpZ {
                        IntCC::Equal
                    } else {
                        IntCC::NotEqual
                    };
                    let c = bcx.ins().icmp_imm_s(cc, v, 0);
                    let taken = block_at(&mut blocks, &mut bcx, op.jmp as usize);
                    let fall = block_at(&mut blocks, &mut bcx, i + 1);
                    bcx.ins().brif(c, taken, &[], fall, &[]);
                    terminated = true;
                }
                Opcode::Return => {
                    match op.op1 {
                        Operand::Const(c) if lit_long(oa, c).is_none() => {
                            // `return null` (unreachable in the compiled class)
                            bcx.ins().jump(deopt, &[]);
                        }
                        o => {
                            let v = read(&mut bcx, o);
                            bcx.ins().store(flags, v, out_ptr, 0);
                            let ok = bcx.ins().iconst(types::I32, 0);
                            bcx.ins().return_(&[ok]);
                        }
                    }
                    terminated = true;
                }
                Opcode::InitFcallByName => {}
                Opcode::SendVal => pending = Some(op.op1),
                Opcode::DoFcall => {
                    let a = read(&mut bcx, pending.take().expect("eligible call"));
                    let deeper = bcx.ins().iadd_imm_s(depth, 1);
                    let slot = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let call = bcx.ins().call(self_ref, &[a, slot, deeper]);
                    let status = bcx.inst_results(call)[0];
                    let ok = bcx.ins().icmp_imm_s(IntCC::Equal, status, 0);
                    let cont = bcx.create_block();
                    bcx.ins().brif(ok, cont, &[], deopt, &[]);
                    bcx.switch_to_block(cont);
                    let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                    def_result(&mut bcx, &vars, op.result, v);
                }
                _ => unreachable!("eligible op"),
            }
            if !terminated {
                if next < n {
                    let target = block_at(&mut blocks, &mut bcx, next);
                    bcx.ins().jump(target, &[]);
                } else {
                    bcx.ins().jump(deopt, &[]);
                }
            }
            i = next;
        }

        bcx.switch_to_block(deopt);
        let bad = bcx.ins().iconst(types::I32, 1);
        bcx.ins().return_(&[bad]);

        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    module.define_function(fid, &mut ctx).ok()?;
    module.clear_context(&mut ctx);
    module.finalize_definitions().ok()?;
    Some(module.get_finalized_function(fid) as usize)
}

fn def_result(bcx: &mut FunctionBuilder, vars: &[Variable], result: Operand, v: Value) {
    if let Operand::Cv(s) | Operand::Tmp(s) = result {
        bcx.def_var(vars[s as usize], v);
    }
}
