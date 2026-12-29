//! Speculative OSR for scalar control flow and read-only string operations.
//! Inputs are borrowed for one native activation. No instruction can call PHP,
//! mutate an owner or publish a reference. Such operations end the region.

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
