//! Plan contiguous closure captures and positional sends with an optional call tail.

use super::fcall::{dispatch_framed_call, finish_pending_child, jit_begin_pending};
use super::{FuncBody, Op, OpArray, Opcode, Operand, VirtualArg, Vm, Zval, nested_builtin};
use crate::jit::abi::{SlowOpResult, can_fuse_opcodes, finish_committed_op, resume_slow_op};
use crate::object::ZObj;

impl crate::jit::OpArrayJit {
    /// Only a pure integer entry can be retried without a callback frame.
    /// In particular, an object factory can allocate a visible handle.
    #[inline]
    pub(crate) fn integer_callback(
        &self,
        vm: &Vm<'_>,
        func: &crate::func::FuncRef,
        oa: &crate::opcode::OpArrayRef,
        args: &mut [Zval],
    ) -> Option<Zval> {
        if !crate::jit::enabled()
            || matches!(self.func_state.get(), crate::jit::FuncState::Unsupported)
            || !args.iter().all(|v| matches!(v, Zval::Long(_)))
            || !Self::can_enter_frameless(vm)
            || crate::jit::abi::jit_can_inline_leaf(vm, oa.num_slots as usize) == 0
        {
            return None;
        }
        let compiled = self.get_or_compile_func(vm, func, oa, None)?;
        if !matches!(compiled, crate::jit::ir::CompiledFunc::IntFunc { .. }) {
            return None;
        }
        let result = self.invoke_compiled_func(vm, compiled, None, args)?;
        #[cfg(test)]
        INTEGER_CALLBACKS.set(INTEGER_CALLBACKS.get() + 1);
        Some(result)
    }

    /// Hoist the entry lookup out of a non-reentrant map. Cold callbacks
    /// warm up through the ordinary invoker with the builtin frame present.
    pub(crate) fn integer_mapper<'a>(
        &'a self,
        vm: &'a Vm<'_>,
    ) -> Option<impl Fn(i64) -> Option<Zval> + 'a> {
        let crate::jit::FuncState::Compiled(
            compiled @ crate::jit::ir::CompiledFunc::IntFunc { num_params: 1, .. },
        ) = self.func_state.get()
        else {
            return None;
        };
        Some(move |x| {
            let result = self.invoke_compiled_func(vm, compiled, None, &mut [Zval::Long(x)])?;
            #[cfg(test)]
            MAPPED_INTEGERS.set(MAPPED_INTEGERS.get() + 1);
            Some(result)
        })
    }
}

#[cfg(test)]
thread_local! {
    static TRANSFORMED_SENDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MAPPED_INTEGERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INTEGER_CALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Captures have consecutive static indices. Require consecutive local
/// destinations too, so a single range can be filled without aliasing.
/// Ordinary static initializers and independent entries end the run.
pub(super) fn capture_run(
    oa: &OpArray,
    ip: usize,
    cv: u32,
    start: usize,
    targets: &[bool],
) -> Option<(usize, u64)> {
    use crate::compile::stmt::{STATIC_BIND_IMPLICIT, STATIC_BIND_REF, STATIC_IDX_MASK};
    let mut count = 0;
    let mut references = 0;
    for op in oa.ops[ip..].iter().take(u64::BITS as usize) {
        if op.code != Opcode::BindStatic
            || (count != 0 && targets[ip + count])
            || op.op1 != Operand::Cv(cv + count as u32)
            || op.ext & !(STATIC_IDX_MASK | STATIC_BIND_REF | STATIC_BIND_IMPLICIT) != 0
            || (op.ext & STATIC_IDX_MASK) as usize != start + count
            || !oa.statics.get(start + count)?.bound
        {
            break;
        }
        if op.ext & STATIC_BIND_REF != 0 {
            references |= 1 << count;
        }
        count += 1;
    }
    (count >= 2).then_some((count, references))
}

fn closure_tail(
    vm: &Vm<'_>,
    oa: &OpArray,
    targets: &[bool],
    start: usize,
    argno: usize,
) -> Option<(usize, ClosureTail)> {
    use crate::compile::expr::SEND_ARGS;
    let ops = &oa.ops;
    let first = ops.get(start)?;
    let (send_ip, cv, transform) = match first.code {
        Opcode::SendVarEx | Opcode::SendVar => {
            let Operand::Cv(cv) = first.op1 else {
                return None;
            };
            (start, cv, None)
        }
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
            let (end, builtin, args) = nested_builtin(
                vm,
                oa,
                None,
                None,
                targets,
                start,
                (start + 3).min(ops.len()),
            )?;
            let [VirtualArg::Op(Operand::Cv(cv))] = args.as_slice() else {
                return None;
            };
            let Operand::Tmp(tmp) = ops[end].result else {
                return None;
            };
            if ops.get(end + 1)?.op1 != Operand::Tmp(tmp) {
                return None;
            }
            (end + 1, *cv, Some((builtin, tmp)))
        }
        _ => return None,
    };
    let send = &ops[send_ip];
    let call_ip = send_ip + 1;
    if !matches!(
        send.code,
        Opcode::SendVarEx | Opcode::SendVar | Opcode::SendVal
    ) || !send.op2.is_unused()
        || (send.ext & SEND_ARGS) as usize != argno
        || ops.get(call_ip)?.code != Opcode::DoFcall
        || targets[start..=call_ip].contains(&true)
    {
        return None;
    }
    Some((call_ip, ClosureTail { cv, transform }))
}

/// Merge a closure declaration, its value captures and its positional
/// SEND. An interior entry must still execute the original instructions.
pub(super) fn closure_send(
    vm: &Vm<'_>,
    oa: &OpArray,
    ip: usize,
    targets: &[bool],
) -> Option<ClosureSend> {
    use crate::compile::expr::{BIND_REF, SEND_ARGS};
    let ops = &oa.ops;
    let init = match ops[ip].code {
        Opcode::InitFcallByName | Opcode::InitNsFcallByName
            if ops[ip].ext == 0 && ops[ip].jmp == 0 =>
        {
            true
        }
        Opcode::DeclareLambdaFunction => false,
        _ => return None,
    };
    let declaration = ip + usize::from(init);
    let decl = ops.get(declaration)?;
    let (Opcode::DeclareLambdaFunction, Operand::Tmp(tmp)) = (decl.code, decl.result) else {
        return None;
    };
    let func = oa.funcs.get(decl.ext as usize)?;
    let body = func.op_array()?;
    // A static initializer could consult the VM before the first capture.
    if body.statics.iter().any(|s| !s.bound) {
        return None;
    }
    let mut captures = Vec::new();
    let mut p = declaration + 1;
    while let Some(bind) = ops.get(p).filter(|op| op.code == Opcode::BindLexical) {
        let Operand::Cv(src) = bind.op2 else {
            return None;
        };
        let index = (bind.ext >> 2) as usize;
        if bind.op1 != decl.result
            || bind.ext & BIND_REF != 0
            || index >= body.statics.len()
            || captures.iter().any(|&(_, dst)| dst == index)
        {
            return None;
        }
        captures.push((src as usize, index));
        p += 1;
    }
    let send = ops.get(p)?;
    if send.code != Opcode::SendVal
        || send.op1 != decl.result
        || !send.op2.is_unused()
        || targets[ip + 1..=p].contains(&true)
    {
        return None;
    }
    let argument = (send.ext & SEND_ARGS).checked_sub(1)? as usize;
    let (call_ip, tail) = match closure_tail(vm, oa, targets, p + 1, argument + 2) {
        Some((ip, tail)) => (ip, Some(tail)),
        None => (p + 1, None),
    };
    let invoke = ops
        .get(call_ip)
        .filter(|next| next.code == Opcode::DoFcall && !targets[call_ip])
        .map(|op| (call_ip, op.clone()));
    Some(ClosureSend {
        init,
        // A resolved global function is stable for the request. Keep
        // user functions weak to avoid a cycle through their op array.
        target: init
            .then(|| oa.cached_function(ip))
            .flatten()
            .filter(|f| matches!(f.body, FuncBody::Builtin(_))),
        declaration,
        func: func.clone(),
        tmp: tmp as usize,
        captures: captures.into_boxed_slice(),
        argument,
        invoke,
        tail,
    })
}

/// The final positional argument following a closure, optionally passed
/// through an already resolved unary builtin.
pub(in crate::jit) struct ClosureTail {
    pub(in crate::jit) cv: u32,
    pub(in crate::jit) transform: Option<(crate::func::FastBuiltin, u32)>,
}

impl ClosureTail {
    #[inline(always)]
    fn source<'a>(
        &self,
        slots: &'a [Zval],
        target: &crate::func::Func,
        index: usize,
    ) -> Option<&'a Zval> {
        let value = &slots[self.cv as usize];
        if target.arg_by_ref(index)
            || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
        {
            return None;
        }
        Some(value)
    }

    /// A nested builtin needs access to the VM after the closure SEND.
    #[inline(never)]
    fn transformed(
        &self,
        vm: &Vm<'_>,
        fi: usize,
        index: usize,
        direct: Option<&crate::func::Func>,
    ) -> Option<Zval> {
        let frame = &vm.frames[fi];
        let target = match direct {
            Some(func) => func,
            None => &frame.calls.last()?.func,
        };
        let value = self.source(&frame.slots, target, index)?;
        let (builtin, tmp) = self.transform?;
        if !frame.slots[tmp as usize].is_undef()
            || vm.sandbox.is_some()
            || !crate::mem::has_reference_headroom()
        {
            return None;
        }
        vm.eval_fast_fused_builtin(builtin, &[value])
    }
}

/// A fresh closure sent positionally. A fused INIT still resolves the
/// actual target before any capture is read. No closure is shared by calls.
pub(in crate::jit) struct ClosureSend {
    pub(in crate::jit) init: bool,
    pub(in crate::jit) target: Option<crate::func::FuncRef>,
    pub(in crate::jit) declaration: usize,
    pub(in crate::jit) func: crate::func::FuncRef,
    pub(in crate::jit) tmp: usize,
    pub(in crate::jit) captures: Box<[(usize, usize)]>,
    pub(in crate::jit) argument: usize,
    pub(in crate::jit) invoke: Option<(usize, Op)>,
    pub(in crate::jit) tail: Option<ClosureTail>,
}

pub(in crate::jit) fn jit_send_closure(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
) -> SlowOpResult {
    let ip = site.declaration;
    let builtin = if let Some(target) = &site.target {
        if let Some((call_ip, call)) = &site.invoke
            && site.argument == 0
            && !target.arg_by_ref(0)
            && vm.frames.len() == fi + 1
            && site
                .tail
                .as_ref()
                .is_none_or(|tail| tail.source(&vm.frames[fi].slots, target, 1).is_some())
            && can_fuse_opcodes(vm)
            && let Some(args) =
                crate::args::ArgumentValues::try_stack_capacity(target.num_params().clamp(4, 8))
        {
            return invoke_closure_builtin(vm, fi, site, target, *call_ip, call, args);
        }
        // Build the pending call with its final SEND reservation. Stack
        // slots are preinitialized, uncharged and invisible at length zero.
        debug_assert!(site.init);
        vm.push_resolved_call(
            fi,
            ip - 1,
            #[inline(always)]
            || {
                let args = crate::args::ArgumentValues::try_stack_capacity(
                    target.num_params().clamp(4, 8),
                )
                .map(crate::value_buffer::ValueBuffer::from_values)
                .unwrap_or_default();
                crate::vm::Call::with_args(target.clone(), args)
            },
        );
        if vm.jit_has_pending_events() {
            release_closure_reservation(vm, fi);
            return finish_committed_op(vm, fi, ip - 1);
        }
        if site.argument != 0 || target.arg_by_ref(0) {
            return resume_closure_declaration(vm, fi, site);
        }
        true
    } else {
        if site.init {
            let result = jit_begin_pending(vm, fi, ip - 1);
            if result.status != 0 || result.next_ip != ip {
                return result;
            }
        }
        let Some(call) = vm.frames[fi].calls.last() else {
            return resume_closure_declaration(vm, fi, site);
        };
        if vm.jit_has_pending_events()
            || call.magic_name.is_some()
            || call.has_named
            || call.args.len() != site.argument
            || call.func.arg_by_ref(site.argument)
        {
            return resume_closure_declaration(vm, fi, site);
        }
        matches!(call.func.body, crate::func::FuncBody::Builtin(_))
    };
    if vm.timer.armed() || crate::builtins::pcntl::asynchronous_interrupts_enabled() {
        return resume_closure_declaration(vm, fi, site);
    }
    let Some(closure) = vm.create_closure_for_send(fi, &site.func, &site.captures, site.tmp) else {
        return resume_closure_declaration(vm, fi, site);
    };
    if vm.jit_has_pending_events() {
        return finish_closure_declaration(vm, fi, site, closure);
    }
    let send = ip + 1 + site.captures.len();
    let frame = &mut vm.frames[fi];
    let pending = frame.calls.last_mut().unwrap();
    // The reserved case can send both owners through the same borrow.
    // Growth needs an event boundary and a fresh lookup of the call.
    let (pending, slots) = if pending.args.len() < pending.args.capacity() {
        pending.args.push(Zval::Obj(closure));
        (pending, &frame.slots)
    } else {
        if grow_closure_send(vm, fi, closure) {
            return finish_committed_op(vm, fi, send);
        }
        let frame = &mut vm.frames[fi];
        (frame.calls.last_mut().unwrap(), &frame.slots)
    };
    #[cfg(test)]
    crate::jit::TEST_CLOSURE_SENDS.set(crate::jit::TEST_CLOSURE_SENDS.get() + 1);
    if let Some((call_ip, call)) = &site.invoke {
        if let Some(tail) = &site.tail {
            // A rejected tail resumes after the committed closure SEND.
            let resume = SlowOpResult {
                next_ip: send + 1,
                status: 0,
            };
            let check_events = if tail.transform.is_none() {
                let Some(value) = tail.source(slots, &pending.func, site.argument + 1) else {
                    return resume;
                };
                let grew = pending.args.len() == pending.args.capacity();
                pending.args.push(value.clone());
                grew
            } else {
                let Some(value) = tail.transformed(vm, fi, site.argument + 1, None) else {
                    return resume;
                };
                vm.frames[fi].calls.last_mut().unwrap().args.push(value);
                true
            };
            #[cfg(test)]
            crate::jit::TEST_CLOSURE_TAILS.set(crate::jit::TEST_CLOSURE_TAILS.get() + 1);
            if check_events && vm.jit_has_pending_events() {
                return finish_committed_op(vm, fi, call_ip - 1);
            }
        }
        return SlowOpResult {
            next_ip: call_ip + 1,
            status: dispatch_framed_call(vm, fi, *call_ip, call, builtin),
        };
    }
    SlowOpResult {
        next_ip: send + 1,
        status: 0,
    }
}

#[cold]
fn grow_closure_send(vm: &mut Vm<'_>, fi: usize, closure: ZObj) -> bool {
    let state: &mut crate::vm::VmState = vm;
    let pending = state.frames[fi].calls.last_mut().unwrap();
    pending.push_positional(&mut state.slot_pool, Zval::Obj(closure));
    vm.jit_has_pending_events()
}

/// INIT through the final SEND cannot run PHP on this path. Dispatch the
/// resolved positional builtin directly without pushing a pending Call.
fn invoke_closure_builtin(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
    target: &crate::func::FuncRef,
    call_ip: usize,
    op: &Op,
    mut args: crate::args::ArgumentValues,
) -> SlowOpResult {
    let init = site.declaration - 1;
    vm.frames[fi].ip = site.declaration as u32;
    let closure = match vm.create_closure_for_send(fi, &site.func, &site.captures, site.tmp) {
        Some(obj) if !vm.jit_has_pending_events() => obj,
        closure => {
            drop(args);
            vm.push_resolved_call(fi, init, || crate::vm::Call::new(target.clone()));
            return match closure {
                Some(obj) => finish_closure_declaration(vm, fi, site, obj),
                None if vm.jit_has_pending_events() => finish_committed_op(vm, fi, init),
                None => resume_slow_op(vm, fi, site.declaration),
            };
        }
    };
    args.push(Zval::Obj(closure));
    #[cfg(test)]
    crate::jit::TEST_CLOSURE_SENDS.set(crate::jit::TEST_CLOSURE_SENDS.get() + 1);
    if let Some(tail) = &site.tail {
        // The declaration only copied captures. Acquire the checked CV
        // after the closure, in SEND order, without retaining a frame borrow.
        if tail.transform.is_some() {
            let Some(value) = tail.transformed(vm, fi, 1, Some(target)) else {
                let send = site.declaration + 1 + site.captures.len();
                return restore_closure_call(vm, fi, send, target, args);
            };
            args.push(value);
            #[cfg(test)]
            TRANSFORMED_SENDS.set(TRANSFORMED_SENDS.get() + 1);
            if vm.jit_has_pending_events() {
                return restore_closure_call(vm, fi, call_ip - 1, target, args);
            }
        } else {
            args.push(crate::kernel::vec::clone_slot(
                &vm.frames[fi].slots[tail.cv as usize],
            ));
        }
        #[cfg(test)]
        crate::jit::TEST_CLOSURE_TAILS.set(crate::jit::TEST_CLOSURE_TAILS.get() + 1);
    }
    vm.frames[fi].ip = call_ip as u32 + 1;
    let args = crate::value_buffer::ValueBuffer::from_values(args);
    vm.dispatch_direct_positional_builtin(fi, op, target.clone(), args);
    let status = if vm.frames.len() == fi + 1 {
        usize::from(vm.jit_has_pending_events())
    } else {
        finish_pending_child(vm, fi + 1, false)
    };
    SlowOpResult {
        next_ip: call_ip + 1,
        status,
    }
}

/// The closure has already acquired its handle and captures. Publish
/// exactly the committed SENDs before resuming the nested expression.
#[cold]
fn restore_closure_call(
    vm: &mut Vm<'_>,
    fi: usize,
    send: usize,
    target: &crate::func::FuncRef,
    args: crate::args::ArgumentValues,
) -> SlowOpResult {
    vm.push_resolved_call(fi, send, || {
        crate::vm::Call::with_args(
            target.clone(),
            crate::value_buffer::ValueBuffer::from_values(args),
        )
    });
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, send);
    }
    SlowOpResult {
        next_ip: send + 1,
        status: 0,
    }
}

/// Before SEND the interpreter expects an empty, unreserved Call. Give
/// back the speculative stack range before any diagnostic or reentry.
#[cold]
fn release_closure_reservation(vm: &mut Vm<'_>, fi: usize) {
    let args = &mut vm.frames[fi].calls.last_mut().unwrap().args;
    debug_assert!(args.is_empty());
    *args = Default::default();
}

#[cold]
fn resume_closure_declaration(vm: &mut Vm<'_>, fi: usize, site: &ClosureSend) -> SlowOpResult {
    if site.target.is_some() {
        release_closure_reservation(vm, fi);
    }
    resume_slow_op(vm, fi, site.declaration)
}

/// An allocation event belongs to DECLARE, before any BIND_LEXICAL.
/// The original CVs still own every speculative copy. Release those copies
/// without queuing GC roots before a handler can change the source slots.
#[cold]
fn finish_closure_declaration(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
    closure: ZObj,
) -> SlowOpResult {
    if site.target.is_some() {
        release_closure_reservation(vm, fi);
    }
    if !site.captures.is_empty() {
        Vm::closure_data(&closure, |data| {
            crate::vm::gc::suppress_roots(|| data.statics.borrow_mut().fill(Zval::Undef));
        });
    }
    vm.frames[fi].slots[site.tmp] = Zval::Obj(closure);
    finish_committed_op(vm, fi, site.declaration)
}

#[test]
fn pure_integer_callbacks_and_framed_coercions_preserve_results() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let before = INTEGER_CALLBACKS.get();
    let mapped = MAPPED_INTEGERS.get();
    assert_eq!(
        vm.run_direct(
            r#"
            function shiftValue(int $v): int { return $v + 3; }
            $adjust = static fn(int $v): int => $v + 2;
            for ($i = 0; $i < 80; ++$i) {
                $a = array_map($adjust, [$i, 2, 3]);
                $b = array_map('shiftValue', $a);
            }
            echo implode(',', $b), '/', implode(',', array_map($adjust, [1, '4', 6]));
            $empty = [1, 2];
            unset($empty[0], $empty[1]);
            $out = array_map($adjust, $empty);
            $out[] = 4;
            echo '/', array_key_first($out);
            try { array_map($adjust, [2, [], 3]); }
            catch (TypeError $e) { echo '/', $e->getTrace()[1]['function']; }
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"84,7,8/3,6,8/2/array_map");
    assert!(INTEGER_CALLBACKS.get() - before > 100);
    assert!(MAPPED_INTEGERS.get() - mapped > 100);
}

#[test]
fn transformed_closure_send_keeps_the_committed_closure_on_a_miss() {
    let before = TRANSFORMED_SENDS.get();
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
            function addToValues($values, $n) {
                static $calls = 0;
                ++$calls;
                return array_map(static fn($v) => $v + $n, array_values($values));
            }
            for ($i = 0; $i < 120; ++$i) $a = addToValues(['x' => 3], $i);
            echo $a[0];
            try { addToValues(null, 2); }
            catch (TypeError $e) { echo '/', $e->getTrace()[0]['function']; }
            echo '/', addToValues([5], 2)[0];
            "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"122/array_values/7");
    assert!(TRANSFORMED_SENDS.get() - before > 50);
}
