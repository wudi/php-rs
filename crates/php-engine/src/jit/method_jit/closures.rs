//! Plan contiguous closure captures and positional sends with an optional call tail.

use super::{FuncBody, OpArray, Opcode, Operand, VirtualArg, Vm, nested_builtin};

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
) -> Option<(usize, crate::jit::abi::ClosureTail)> {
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
    Some((call_ip, crate::jit::abi::ClosureTail { cv, transform }))
}

/// Merge a closure declaration, its value captures and its positional
/// SEND. An interior entry must still execute the original instructions.
pub(super) fn closure_send(
    vm: &Vm<'_>,
    oa: &OpArray,
    ip: usize,
    targets: &[bool],
) -> Option<crate::jit::abi::ClosureSend> {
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
    Some(crate::jit::abi::ClosureSend {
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
