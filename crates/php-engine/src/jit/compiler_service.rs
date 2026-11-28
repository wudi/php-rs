//! Thread-confined Cranelift state with owned, Send-only lowering messages.
//!
//! Snapshots are compiler inputs, never executable PHP op arrays. PHP handles
//! stay on their request thread; literals are resolved again by the execution
//! thread's string scope. No backend state is moved between threads.

#![forbid(unsafe_code)]

use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;

use cranelift_codegen::Context;
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::JITModule;

use super::analyze::{FuncPlan, LoopPlan};
use super::{CompiledFunc, CompiledLoop, build_jit_module, lower};
use crate::opcode::{Op, OpArray, OpArrayRef, Opcode, Operand};
use crate::owned_vec::OwnedVec;
use crate::zval::{StringHandle, ZStr, Zval};

const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct CodeSnapshot {
    ops: Vec<Op>,
    literals: Vec<Literal>,
}

enum Literal {
    // An opaque value outside the lowered operation set. Its index stays
    // present, but the PHP value itself never leaves the request thread.
    Unused,
    Undef,
    Null,
    Long(i64),
    Double(f64),
    Bool(bool),
    String(Vec<u8>, bool, bool),
}

impl CodeSnapshot {
    fn new(oa: &OpArray, reachable: Option<&[usize]>, remaining: &mut usize) -> Option<Self> {
        // Bound the transfer payload before copying it. Opaque literals are
        // allowed only when the lowering operation set cannot reference them.
        let bytes = oa
            .ops
            .len()
            .checked_mul(size_of::<Op>())?
            .checked_add(oa.literals.len().checked_mul(size_of::<Literal>())?)?;
        let bytes = oa
            .literals
            .iter()
            .try_fold(bytes, |bytes, value| match value {
                Zval::Str(s) => bytes.checked_add(s.len()),
                _ => Some(bytes),
            })?;
        if bytes > *remaining {
            return None;
        }
        let mut required = std::collections::HashSet::new();
        let mut visit = |op: &Op| {
            for operand in [op.op1, op.op2, op.result] {
                if let Operand::Const(index) = operand {
                    required.insert(index as usize);
                }
            }
        };
        if let Some(reachable) = reachable {
            for &ip in reachable {
                visit(oa.ops.get(ip)?);
                if let Some(data) = oa.ops.get(ip + 1).filter(|op| op.code == Opcode::OpData) {
                    visit(data);
                }
            }
        } else {
            // Inlined bodies are small; conservatively retain all their reads.
            for op in &oa.ops {
                visit(op);
            }
        }
        *remaining = remaining.checked_sub(bytes)?;
        Some(Self {
            ops: oa.ops.to_vec(),
            literals: oa
                .literals
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    Some(match value {
                        Zval::Undef => Literal::Undef,
                        Zval::Null => Literal::Null,
                        Zval::Long(n) => Literal::Long(*n),
                        Zval::Double(n) => Literal::Double(*n),
                        Zval::Bool(b) => Literal::Bool(*b),
                        Zval::Str(s) => Literal::String(
                            s.as_bytes().to_vec(),
                            s.is_valid_utf8(),
                            s.is_interned(),
                        ),
                        _ if !required.contains(&index) => Literal::Unused,
                        _ => return None,
                    })
                })
                .collect::<Option<_>>()?,
        })
    }

    fn into_local(self) -> OpArrayRef {
        OpArrayRef::new(OpArray {
            // The snapshot crosses threads as plain Rust storage. Its
            // opcode buffer keeps that provenance when moved into this view.
            ops: OwnedVec::from_legacy_vec(self.ops),
            literals: OwnedVec::from_exact_iter(self.literals.into_iter().map(
                |value| match value {
                    Literal::Unused | Literal::Undef => Zval::Undef,
                    Literal::Null => Zval::Null,
                    Literal::Long(n) => Zval::Long(n),
                    Literal::Double(n) => Zval::Double(n),
                    Literal::Bool(b) => Zval::Bool(b),
                    Literal::String(bytes, utf8, interned) => Zval::Str(ZStr::from_template(
                        StringHandle::new(bytes),
                        utf8,
                        interned,
                    )),
                },
            )),
            ..OpArray::default()
        })
    }
}

enum Job {
    #[cfg(test)]
    Poison(Sender<bool>),
    Function(
        CodeSnapshot,
        FuncPlan<CodeSnapshot>,
        Sender<Option<CompiledFunc<()>>>,
    ),
    Loop(
        CodeSnapshot,
        LoopPlan<CodeSnapshot>,
        Sender<Option<CompiledLoop<()>>>,
    ),
}

struct CompilerState {
    module: JITModule,
    ctx: Context,
    fb_ctx: FunctionBuilderContext,
    next_id: u64,
    failed: bool,
}

impl CompilerState {
    fn guarded<T>(&mut self, compile: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.failed {
            return None;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compile(self))) {
            Ok(compiled) => compiled,
            Err(_) => {
                // Never reuse a partially changed compiler after unwind. Keep
                // its module alive for existing code owners until disconnect.
                self.failed = true;
                None
            }
        }
    }

    fn function(
        &mut self,
        code: CodeSnapshot,
        plan: FuncPlan<CodeSnapshot>,
    ) -> Option<CompiledFunc<()>> {
        self.guarded(|state| {
            let oa = code.into_local();
            let plan = plan
                .try_map_code(&mut |code| Ok::<_, std::convert::Infallible>(code.into_local()))
                .unwrap_or_else(|never| match never {});
            let id = state.next_id;
            state.next_id += 1;
            lower::compile_function(
                &mut state.module,
                &mut state.ctx,
                &mut state.fb_ctx,
                &oa,
                &plan,
                id,
            )
            .map(|compiled| compiled.without_inlined_oas())
        })
    }

    fn region(
        &mut self,
        code: CodeSnapshot,
        plan: LoopPlan<CodeSnapshot>,
    ) -> Option<CompiledLoop<()>> {
        self.guarded(|state| {
            let oa = code.into_local();
            let plan = plan
                .try_map_code(&mut |code| Ok::<_, std::convert::Infallible>(code.into_local()))
                .unwrap_or_else(|never| match never {});
            let id = state.next_id;
            state.next_id += 1;
            lower::compile_loop(
                &mut state.module,
                &mut state.ctx,
                &mut state.fb_ctx,
                &oa,
                &plan,
                id,
            )
            .map(|compiled| compiled.without_inlined_oas())
        })
    }
}

/// Every shared compiled entry holds this service through SharedCodeOwner.
/// Its last owner closes the queue, then joins the thread after backend cleanup.
/// The backend is constructed, used and dropped on that same thread.
pub(super) struct CompilerService {
    process_id: u32,
    sender: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl CompilerService {
    pub(super) fn new() -> Option<Self> {
        let (sender, receiver) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("php-rs-jit".into())
            .spawn(move || {
                // These are Rust compiler allocations, never PHP request values.
                // The guard stays on this thread and spans backend destruction.
                let _metadata = crate::mem::pause();
                let Some((module, ctx)) = build_jit_module() else {
                    let _ = ready.send(false);
                    return;
                };
                let mut state = CompilerState {
                    module,
                    ctx,
                    fb_ctx: FunctionBuilderContext::new(),
                    next_id: 0,
                    failed: false,
                };
                if ready.send(true).is_err() {
                    return;
                }
                while let Ok(job) = receiver.recv() {
                    match job {
                        #[cfg(test)]
                        Job::Poison(reply) => {
                            let running = !state.failed;
                            let _ = state.guarded::<()>(|_| panic!("forced compiler unwind"));
                            let _ = reply.send(running && state.failed);
                        }
                        Job::Function(code, plan, reply) => {
                            let _ = reply.send(state.function(code, plan));
                        }
                        Job::Loop(code, plan, reply) => {
                            let _ = reply.send(state.region(code, plan));
                        }
                    }
                }
            })
            .ok()?;
        if started.recv().ok() != Some(true) {
            drop(sender);
            let _ = worker.join();
            return None;
        }
        Some(Self {
            process_id: std::process::id(),
            sender: Some(sender),
            worker: Some(worker),
        })
    }

    #[cfg(test)]
    pub(super) fn fail_for_test(&self) -> bool {
        let (reply, result) = mpsc::channel();
        self.sender
            .as_ref()
            .is_some_and(|sender| sender.send(Job::Poison(reply)).is_ok())
            && result.recv().ok() == Some(true)
    }

    pub(super) fn function(&self, oa: &OpArray, plan: &FuncPlan) -> Option<CompiledFunc<()>> {
        if self.process_id != std::process::id() {
            return None;
        }
        let mut remaining = MAX_SNAPSHOT_BYTES;
        let code = CodeSnapshot::new(oa, Some(&plan.reachable), &mut remaining)?;
        let plan = plan
            .clone()
            .try_map_code(&mut |oa: OpArrayRef| {
                CodeSnapshot::new(&oa, None, &mut remaining).ok_or(())
            })
            .ok()?;
        let (reply, result) = mpsc::channel();
        self.sender
            .as_ref()?
            .send(Job::Function(code, plan, reply))
            .ok()?;
        result.recv().ok().flatten()
    }

    pub(super) fn region(&self, oa: &OpArray, plan: &LoopPlan) -> Option<CompiledLoop<()>> {
        if self.process_id != std::process::id() {
            return None;
        }
        let mut remaining = MAX_SNAPSHOT_BYTES;
        let code = CodeSnapshot::new(oa, Some(&plan.reachable), &mut remaining)?;
        let plan = plan
            .clone()
            .try_map_code(&mut |oa: OpArrayRef| {
                CodeSnapshot::new(&oa, None, &mut remaining).ok_or(())
            })
            .ok()?;
        let (reply, result) = mpsc::channel();
        self.sender
            .as_ref()?
            .send(Job::Loop(code, plan, reply))
            .ok()?;
        result.recv().ok().flatten()
    }
}

impl Drop for CompilerService {
    fn drop(&mut self) {
        if self.process_id != std::process::id() {
            // The parent worker vanished at fork, leaving channel/thread state
            // that cannot be closed or joined in this process. Retain only that
            // inherited Rust metadata; no PHP request values enter the queue.
            std::mem::forget(self.sender.take());
            std::mem::forget(self.worker.take());
            return;
        }
        // No backend reply contains a service owner. Thus this final drop can
        // never run on the compiler thread and joining cannot join itself.
        drop(self.sender.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
