//! Executable source lines and interpreter hooks for coverage drivers.

use indexmap::IndexSet;

use crate::compile::{ClassDecl, CompiledFile};
use crate::func::{Func, FuncBody};
use crate::opcode::{Op, OpArray, Opcode};
use crate::vm::Vm;

pub(crate) fn executable_lines(compiled: &CompiledFile) -> IndexSet<u32> {
    let mut lines = IndexSet::new();
    discover(&compiled.main, &mut lines);
    for class in &compiled.classes {
        discover_class(class, &mut lines);
    }
    for function in &compiled.functions {
        discover_function(function, &mut lines);
    }
    lines
}

impl Vm<'_> {
    /// These fast paths can execute opcodes without entering the dispatcher.
    #[inline]
    pub(crate) fn can_skip_dispatch_for_coverage(&self) -> bool {
        #[cfg(feature = "ext-pcov")]
        if self.ext.pcov.is_some() {
            return false;
        }
        #[cfg(feature = "ext-xdebug")]
        if self.ext.xdebug.is_some() {
            return false;
        }
        true
    }

    pub(crate) fn coverage_file(&mut self, compiled: &CompiledFile, _is_eval: bool) {
        #[cfg(feature = "ext-pcov")]
        if !_is_eval {
            super::pcov::remember_file(self, compiled);
        }
        #[cfg(feature = "ext-xdebug")]
        if let Some(state) = self.ext.xdebug.as_mut() {
            state.coverage.remember_file(compiled);
        }
    }

    #[inline]
    pub(crate) fn coverage_opcode(&mut self, oa: &OpArray, op: &Op) {
        #[cfg(feature = "ext-pcov")]
        if let Some(state) = self.ext.pcov.as_mut() {
            state.record(&oa.filename, op);
        }
        #[cfg(feature = "ext-xdebug")]
        if let Some(state) = self.ext.xdebug.as_mut() {
            state.coverage.record(&oa.filename, op);
        }
    }
}

pub(crate) fn is_executable(op: &Op) -> bool {
    use Opcode::*;
    op.line != 0
        && !matches!(
            op.code,
            Nop | OpData
                | FeFree
                | Free
                | AssertCheck
                | VerifyReturnType
                | Recv
                | RecvInit
                | RecvVariadic
                | SendVal
                | SendVarEx
                | SendRef
                | SendUnpack
                | PathBegin
                | PathDim
                | PathObj
                | DeclareClass
                | DeclareAnonClass
                | DeclareFunction
                | DeclareConst
                | FastRet
                | FastCall
                | DiscardException
                | Ticks
                | BindGlobal
                | GeneratorCreate
        )
}

fn discover(oa: &OpArray, lines: &mut IndexSet<u32>) {
    use Opcode::*;

    let mut reached = vec![false; oa.ops.len()];
    let mut pending = vec![0];
    while let Some(ip) = pending.pop() {
        let Some(seen) = reached.get_mut(ip) else {
            continue;
        };
        if std::mem::replace(seen, true) {
            continue;
        }
        let op = &oa.ops[ip];
        for region in oa
            .try_catch
            .iter()
            .filter(|region| region.try_op as usize == ip)
        {
            pending.extend(
                [region.catch_op, region.finally_op]
                    .into_iter()
                    .filter(|&target| target != 0)
                    .map(|target| target as usize),
            );
        }
        match op.code {
            Return | ReturnByRef | GeneratorReturn | Throw | Exit | MatchError | FastRet => {}
            Jmp => pending.push(op.jmp as usize),
            AssertCheck | JmpZ | JmpNz | JmpZEx | JmpNzEx | JmpSet | JmpNull | Coalesce
            | FeResetR | FeResetRw | FeFetchR | FeFetchRw | FastCall => {
                pending.extend([ip + 1, op.jmp as usize]);
            }
            Catch if op.ext & 1 == 0 => pending.extend([ip + 1, op.jmp as usize]),
            _ => pending.push(ip + 1),
        }
    }
    for (op, reachable) in oa.ops.iter().zip(reached) {
        if reachable && is_executable(op) {
            lines.insert(op.line);
        }
    }
    for function in &oa.funcs {
        discover_function(function, lines);
    }
    for class in &oa.classes {
        discover_class(class, lines);
    }
}

fn discover_function(function: &Func, lines: &mut IndexSet<u32>) {
    if !function.is_abstract()
        && let FuncBody::User(oa) = &function.body
    {
        discover(oa, lines);
    }
}

fn discover_class(class: &ClassDecl, lines: &mut IndexSet<u32>) {
    for method in &class.methods {
        discover_function(method, lines);
    }
    for prop in &class.props {
        for hook in prop.hooks.iter().flatten() {
            discover_function(hook, lines);
        }
    }
}
