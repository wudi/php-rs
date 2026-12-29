//! Project the first field of a temporary split. The original calls remain
//! available for coercion, diagnostics and non-builtin namespace resolutions.

use super::{FastBuiltin, FuncRef, OpArray, Opcode, Operand, Vm, ZStr, Zval, acc};

pub(crate) struct SplitFirst {
    pub(crate) delimiter: u8,
    pub(crate) input: u32,
    pub(crate) array: u32,
    pub(crate) result: u32,
    pub(crate) consumer: FastBuiltin,
    pub(crate) next: usize,
}

pub(super) fn checked_builtin(vm: &Vm<'_>, func: &FuncRef, nargs: usize) -> Option<FastBuiltin> {
    if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
        || !vm.bundled_function_semantics(func)
        || !func.accepts_positional_values(nargs)
    {
        return None;
    }
    func.fast_builtin()
}

impl SplitFirst {
    pub(crate) fn resolve(vm: &Vm<'_>, oa: &OpArray, ip: usize) -> Option<Self> {
        Self::resolve_with(oa, ip, |site, nargs| {
            checked_builtin(vm, &oa.cached_function(site)?, nargs)
        })
    }

    pub(super) fn resolve_with(
        oa: &OpArray,
        ip: usize,
        mut builtin: impl FnMut(usize, usize) -> Option<FastBuiltin>,
    ) -> Option<Self> {
        let ops = &oa.ops;
        let init = &ops[ip];
        if !matches!(
            init.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) {
            return None;
        }
        // split_first_span proved the two positional sends, result uses
        // and constant index. Property calls can also have an eight-op span.
        let (inner, consumer) = if init.jmp == 3 && init.ext == 4 {
            (ip, FastBuiltin::Explode)
        } else if init.ext == 8
            && matches!(
                ops[ip + 1].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
        {
            let consumer = builtin(ip, 1)?;
            if !matches!(
                consumer,
                FastBuiltin::Rawurldecode | FastBuiltin::Urldecode | FastBuiltin::Strlen
            ) {
                return None;
            }
            (ip + 1, consumer)
        } else {
            return None;
        };
        if builtin(inner, 2)? != FastBuiltin::Explode {
            return None;
        }
        let last = ip + init.ext as usize;
        let (Operand::Const(sep), Operand::Cv(input), Operand::Tmp(array), Operand::Tmp(result)) = (
            ops[inner + 1].op1,
            ops[inner + 2].op1,
            ops[inner + 3].result,
            ops[last].result,
        ) else {
            return None;
        };
        let Zval::Str(sep) = &oa.literals[sep as usize] else {
            return None;
        };
        let [delimiter] = sep.as_bytes() else {
            return None;
        };
        Some(Self {
            delimiter: *delimiter,
            input,
            array,
            result,
            consumer,
            next: last + 1,
        })
    }
}

pub(super) const MAX_INPUT: usize = 128;

#[inline]
pub(super) fn bounded_prefix(s: &[u8], delimiter: u8) -> Option<&[u8]> {
    // Bound the elided array and string allocations. Leave tight budgets
    // to the original call so allocation diagnostics retain their frames.
    if s.len() > MAX_INPUT || !crate::mem::has_string_result_headroom(s.len()) {
        return None;
    }
    // Tiny components often have no delimiter. Avoid setting up a
    // vector search for less than one word.
    let end = if s.len() < 8 {
        s.iter().position(|&byte| byte == delimiter)
    } else {
        memchr::memchr(delimiter, s)
    }
    .unwrap_or(s.len());
    Some(&s[..end])
}

pub(crate) fn evaluate(
    vm: &Vm<'_>,
    delimiter: u8,
    input: &Zval,
    consumer: FastBuiltin,
) -> Option<Zval> {
    let Zval::Str(s) = input else { return None };
    if !vm.can_enter_direct_call() || !vm.can_omit_prefix_frame() || vm.abandoning {
        return None;
    }
    let part = bounded_prefix(s, delimiter)?;
    Some(match consumer {
        // Match explode_parts' ownership for a nonempty unsplit input.
        FastBuiltin::Explode => Zval::Str(if part.len() == s.len() && !part.is_empty() {
            s.clone()
        } else {
            ZStr::from_slice_fast(part)
        }),
        FastBuiltin::Rawurldecode | FastBuiltin::Urldecode => Zval::Str(
            crate::builtins::string::url_decode_string(part, consumer == FastBuiltin::Urldecode),
        ),
        FastBuiltin::Strlen => Zval::Long(part.len() as i64),
        _ => return None,
    })
}

impl Vm<'_> {
    pub(super) fn try_split_first(&mut self, fi: usize, ip: usize) -> bool {
        let frame = &self.frames[fi];
        if let Some(cold) = &frame.cold
            && (!matches!(cold.path.base, crate::vm::PathBase::None) || !cold.path.segs.is_empty())
        {
            return false;
        }
        let Some(plan) = frame
            .oa
            .as_ref()
            .and_then(|oa| SplitFirst::resolve(self, oa, ip))
        else {
            return false;
        };
        if !frame.slots[plan.array as usize].is_undef()
            || !frame.slots[plan.result as usize].is_undef()
        {
            return false;
        }
        let Some(value) = evaluate(
            self,
            plan.delimiter,
            &frame.slots[plan.input as usize],
            plan.consumer,
        ) else {
            return false;
        };
        let frame = &mut self.frames[fi];
        frame.ip = plan.next as u32;
        frame.slots[plan.result as usize] = value;
        true
    }
}
