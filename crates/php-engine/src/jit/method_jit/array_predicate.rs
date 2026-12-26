//! Prove a single return path for an array and an optional int|string key.
//! Only the selected path must be pure. All other inputs keep the native call.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, Cond, Label, MJ_SCR2, MJ_SCR4, MJ_SLOTS, MJ_TIMEOUT,
    OutsideMask, RET0, VirtualArg, ZvalAbi, emit_store_bool_const, jit_array_key_exists,
};
use crate::func::{FastBuiltin, FuncRef, acc};
use crate::opcode::{LeafPlan, OpArrayRef, Opcode, Operand, adjacent_call_end};
use crate::types::mask;
use crate::vm::Vm;
use crate::zval::Ty;

#[derive(Clone, Copy)]
pub(super) enum ArrayPredicate {
    Accepts { array: u32 },
    Contains { array: u32, key: u32 },
}

// A namespace fallback is usable only after this request resolved the call.
fn builtin(vm: &Vm<'_>, oa: &OpArrayRef, ip: usize, arity: usize) -> Option<FastBuiltin> {
    let func = oa.cached_function(ip)?;
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !vm.bundled_function_semantics(&func)
        || !func.accepts_positional_values(arity)
    {
        return None;
    }
    func.fast_builtin()
}

impl ArrayPredicate {
    // The caller has already checked frameless eligibility and exact positional sends.
    pub(super) fn analyze(
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &OpArrayRef,
        args: &[VirtualArg],
    ) -> Option<Self> {
        if func.hook.is_some()
            || func.params.len() != args.len()
            || !oa.try_catch.is_empty()
            || func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(Ty::True) || !ty.accepts_scalar(Ty::False))
        {
            return None;
        }
        let [VirtualArg::Op(Operand::Cv(array)), rest @ ..] = args else {
            return None;
        };
        if func.params[0]
            .ty
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(Ty::Array))
        {
            return None;
        }
        match rest {
            [] => {
                match oa.leaf_plan() {
                    LeafPlan::TypePredicate { mask: mask::ARRAY }
                    | LeafPlan::ArrayPredicate {
                        namespace_fallback: false,
                    } => {}
                    LeafPlan::ArrayPredicate {
                        namespace_fallback: true,
                    } if builtin(vm, oa, 1, 1)? == FastBuiltin::IsArray => {}
                    _ => return None,
                }
                Some(Self::Accepts { array: *array })
            }
            [VirtualArg::Op(Operand::Cv(key))]
                if func.params[1].ty.as_ref().is_none_or(|ty| {
                    ty.accepts_scalar(Ty::Long) && ty.accepts_scalar(Ty::String)
                }) =>
            {
                if !matches!(oa.leaf_plan(), LeafPlan::ArrayKeyPredicate) {
                    prove_key_query(vm, oa)?;
                }
                Some(Self::Contains {
                    array: *array,
                    key: *key,
                })
            }
            _ => None,
        }
    }

    pub(super) fn emit(
        self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        dst: u32,
        slow: Label,
        done: Label,
        read: Option<super::guarded_read::GuardedRead>,
    ) {
        // Until all tags match, preserve the stack header, old and new SP
        // in SCR0, SCR1 and SCR3 for the ordinary frameless call.
        let call = a.label();
        let array = match self {
            Self::Accepts { array } | Self::Contains { array, .. } => array,
        };
        a.ldrb_slot(MJ_SCR2, MJ_SLOTS, array, MJ_SCR4);
        a.cmp_w_imm(MJ_SCR2, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, call);
        a.cmp_imm(MJ_TIMEOUT, 1);
        a.b_cond(Cond::Ls, call);
        match self {
            Self::Accepts { .. } => emit_store_bool_const(a, abi, MJ_SLOTS, dst, true),
            Self::Contains { key, .. } => {
                a.ldrb_slot(MJ_SCR2, MJ_SLOTS, key, MJ_SCR4);
                let keys = ((1u32 << abi.str_tag_limit) - 1) | (1u32 << abi.tag_long);
                a.branch_tag(MJ_SCR2, keys, MJ_SCR4, OutsideMask(call));
                if let Some(read) = read {
                    read.emit(a, abi, slow);
                    a.bind(call);
                    return;
                }
                a.slot_addr(ARG0, MJ_SLOTS, array);
                a.slot_addr(ARG1, MJ_SLOTS, key);
                a.slot_addr(ARG2, MJ_SLOTS, dst);
                a.call_abs(CALL_TMP, jit_array_key_exists as *const () as usize);
                a.cbz(RET0, slow);
            }
        }
        a.sub_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
        a.b(done);
        a.bind(call);
    }
}

/// Follow forward branches proved by the two argument tags. Track just the
/// last boolean temporary, rejecting any unproved operation or use of an
/// older result. No writes to parameters or calls into user code are allowed.
fn prove_key_query(vm: &Vm<'_>, oa: &OpArrayRef) -> Option<()> {
    let ops = &oa.ops;
    let array = Operand::Cv(0);
    let key = Operand::Cv(1);
    for (i, arg) in [array, key].into_iter().enumerate() {
        let recv = ops.get(i)?;
        if recv.code != Opcode::Recv || recv.result != arg {
            return None;
        }
    }
    let mut ip = 2;
    let mut known_false = None;
    let result = loop {
        let op = ops.get(ip)?;
        let mut end = ip;
        match op.code {
            Opcode::InstanceOf if op.op1 == array && matches!(op.op2, Operand::Const(_)) => {}
            Opcode::TypeCheck if op.op1 == key && matches!(op.ext, mask::DOUBLE | mask::NULL) => {}
            Opcode::InitNsFcallByName | Opcode::InitFcallByName => {
                end = adjacent_call_end(ops, ip)?;
                let sends = &ops[ip + 1..end];
                match (builtin(vm, oa, ip, sends.len())?, sends) {
                    (FastBuiltin::IsFloat | FastBuiltin::IsDouble | FastBuiltin::IsNull, [a])
                        if a.op1 == key => {}
                    (FastBuiltin::ArrayKeyExists | FastBuiltin::KeyExists, [k, a])
                        if k.op1 == key && a.op1 == array =>
                    {
                        break end;
                    }
                    _ => return None,
                }
            }
            Opcode::ArrayKeyExists if op.op1 == key && op.op2 == array => break ip,
            Opcode::Bool | Opcode::JmpNzEx if known_false == Some(op.op1) => {}
            Opcode::JmpZ if known_false == Some(op.op1) && op.jmp as usize > ip => {
                known_false = None;
                ip = op.jmp as usize;
                continue;
            }
            _ => return None,
        }
        if !matches!(ops[end].result, Operand::Tmp(_)) {
            return None;
        }
        known_false = Some(ops[end].result);
        ip = end + 1;
    };
    let mut value = ops[result].result;
    if !matches!(value, Operand::Tmp(_)) {
        return None;
    }
    let mut tail = &ops[result + 1..];
    if let [verify, rest @ ..] = tail
        && verify.code == Opcode::VerifyReturnType
        && verify.op1 == value
        && matches!(verify.result, Operand::Tmp(_))
    {
        value = verify.result;
        tail = rest;
    }
    matches!(tail, [ret, ..] if ret.code == Opcode::Return && ret.op1 == value).then_some(())
}
