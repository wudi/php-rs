//! Speculative OSR for scalar control flow, byte strings and declared properties.
//! Owners are borrowed for one native activation. Scalar writes stay in SSA
//! until exit. Calls into PHP and operations that can move an owner end the region.

mod build;
mod emit;
#[path = "ir.rs"]
mod graph;
mod opt;
mod regalloc;
#[cfg(test)]
mod tests;

use super::{abi::ZvalAbi, loop_jit::LoopEntryFn};
use crate::{opcode::OpArray, vm::Vm};

/// Early OSR has less evidence than a hot backedge. Restrict it to simple
/// scalar loops without calls, cursor state or effectful arms that would
/// immediately return to the interpreter. Normal OSR still sees every loop.
pub(super) fn probe_candidate(ops: &[crate::opcode::Op]) -> bool {
    use crate::opcode::{FUSE_NEXT_BRANCH, Opcode::*};
    ops.iter().all(|op| match op.code {
        Nop | Free | Jmp | JmpZ | JmpNz | JmpZEx | JmpNzEx | PreInc | PostInc | PreDec
        | PostDec | Assign | QmAssign | CopyTmp | Case | CaseStrict | TypeCheck | Bool
        | BoolNot | BwNot | Add | Sub | Mul | Mod | Sl | Sr | BwAnd | BwOr | BwXor | IsEqual
        | IsNotEqual | IsIdentical | IsNotIdentical | IsSmaller | IsSmallerOrEqual | Strlen
        | Count | FetchDimR => true,
        AssignOp => matches!(
            crate::vm::paths::opcode_from_ext(op.ext),
            Add | Sub | Mul | Mod | Sl | Sr | BwAnd | BwOr | BwXor
        ),
        IssetIsEmptyDimObj => matches!(op.ext, 0 | FUSE_NEXT_BRANCH),
        _ => false,
    })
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
    emit::emit(&graph, &plan)
}
