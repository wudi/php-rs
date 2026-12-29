//! Whole functions and speculative OSR share scalar control flow, byte
//! strings, packed arrays and declared property reads.
//! CV and property writes stay in SSA until exit. Packed stores commit in
//! order after proving exclusive ownership and scalar replacement. Calls into
//! PHP and operations that can move an owner end the region.

mod build;
mod cfg;
mod emit;
mod func;
#[path = "ir.rs"]
mod graph;
mod liveness;
mod opt;
mod regalloc;
#[cfg(test)]
mod tests;

use super::abi::{LoopExit, ZvalAbi};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::vm::Vm;
use crate::zval::Zval;
pub(super) use func::{CompiledFunc, ObjMethodEntry, call_packed, compile_func};

/// Signature of a JIT-compiled OSR loop entry point.
pub(crate) type LoopEntryFn = unsafe extern "C" fn(
    vm: *mut Vm<'_>,
    slots: *mut Zval,
    literals: *const Zval,
    oa: *const OpArray,
    fi: usize,
    timeout: u64,
) -> LoopExit;

/// A short positional call with a literal pattern, offset or length, or a
/// unary call on an indexed byte. Only the builder has the resolved callee
/// and can verify builtin identity, types and the property cache.
fn probe_call(ops: &[Op]) -> Option<usize> {
    use Opcode::*;
    // The compiler marks adjacent sends in jmp and property sends in ext.
    // An indexed path is unmarked, so recognize just the unary form here.
    let init = &ops[0];
    let end = if (3..=6).contains(&init.jmp) {
        init.jmp as usize
    } else if ops.get(1)?.code == PathBegin {
        let field = ops.get(2)?;
        match field.code {
            PathDim => 4,
            PathObj if field.jmp != 0 => {
                if ops.get(3)?.code == PathDim {
                    5
                } else if (5..=8).contains(&init.ext) {
                    init.ext as usize
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    } else {
        return None;
    };
    let call = ops.get(end)?;
    if call.code != DoFcall || call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
        return None;
    }
    let args = &ops[1..end];
    let scan = match args {
        [.., dim, send] if dim.code == PathDim => {
            send.code == SendVarEx && send.op1 == Operand::Path && send.op2.is_unused()
        }
        _ => args.iter().skip(1).any(|op| {
            matches!(op.code, SendVal | SendVar | SendVarEx)
                && matches!(op.op1, Operand::Const(_) | Operand::Cv(_))
                && op.op2.is_unused()
        }),
    };
    scan.then_some(end + 1)
}

pub(super) const MAX_LOOP_OPS: usize = 256;

/// Framed code can be published before the first trip through a scanner.
/// Limit late probes to byte, property and positional scan candidates.
pub(super) fn scan_candidate(ops: &[Op]) -> bool {
    use Opcode::*;
    ops.len() <= MAX_LOOP_OPS
        && ops.iter().enumerate().any(|(i, op)| match op.code {
            Strlen | FetchDimR | IssetIsEmptyDimObj => true,
            FetchObjR | AssignObj | AssignObjOp | PreIncObj | PostIncObj | PreDecObj
            | PostDecObj => op.op1.is_unused() && matches!(op.op2, Operand::Const(_)),
            InitFcallByName | InitNsFcallByName => probe_call(&ops[i..]).is_some(),
            _ => false,
        })
}

/// A structural filter only. The builder checks owners and cache proofs.
pub(super) fn probe_candidate(mut ops: &[Op]) -> bool {
    use crate::compile::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG};
    use crate::opcode::{FUSE_NEXT_BRANCH, Opcode::*};
    // A scan with an internal branch can have an unsupported arm. Let the
    // builder prove that a native path actually reaches the backedge.
    if scan_candidate(ops)
        && ops
            .iter()
            .rev()
            .skip(1)
            .any(|op| matches!(op.code, JmpZ | JmpNz | JmpZEx | JmpNzEx))
    {
        return true;
    }
    while let Some((op, rest)) = ops.split_first() {
        match op.code {
            Nop | Free | Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx | PreInc | PostInc | PreDec
            | PostDec | Assign | QmAssign | CopyTmp | Case | CaseStrict | TypeCheck | Bool
            | BoolNot | BoolXor | BwNot | Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr
            | BwXor | IsEqual | IsNotEqual | IsIdentical | IsNotIdentical | IsSmaller
            | IsSmallerOrEqual | Strlen | Count | FetchDimR => {}
            AssignObj | AssignObjOp | PreIncObj | PostIncObj | PreDecObj | PostDecObj
                if op.jmp != 0
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                    && matches!(op.op2, Operand::Const(_)) => {}
            OpData | AssignDim | AssignDimOp | PathBegin | PathObj | IssetIsEmptyCv
            | IssetIsEmptyPropObj => {}
            AssignOp
                if matches!(
                    crate::vm::paths::opcode_from_ext(op.ext),
                    Add | Sub | Mul | Div | Mod | Sl | Sr | BwAnd | BwOr | BwXor
                ) => {}
            Cast if matches!(op.ext, CAST_BOOL | CAST_DOUBLE | CAST_LONG) => {}
            IssetIsEmptyDimObj if op.ext & !(1 | FUSE_NEXT_BRANCH) == 0 => {}
            FetchObjR
                if op.ext != 0
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                    && matches!(op.op2, Operand::Const(_)) => {}
            InitFcallByName | InitNsFcallByName => {
                let Some(span) = probe_call(ops) else {
                    return false;
                };
                ops = &ops[span..];
                continue;
            }
            _ => return false,
        }
        ops = rest;
    }
    true
}

pub(super) fn compile_loop(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    header: usize,
    backedge: usize,
) -> Option<LoopEntryFn> {
    if !ZvalAbi::get().slot_size_16 || vm.sandbox.is_some() {
        return None;
    }
    let mut graph = build::build(vm, fi, oa, header, backedge)?;
    opt::optimize(&mut graph);
    let plan = regalloc::allocate(&graph)?;
    emit::emit_loop(&graph, &plan, Some((&vm.frames[fi].func, oa)))
}
