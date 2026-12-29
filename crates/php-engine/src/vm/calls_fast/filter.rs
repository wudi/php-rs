//! Borrow scalar values and row fields while evaluating a side-effect-free filter.
//! A miss releases all borrows before invoking the original callback.

use super::fast_spec::{Other, Query, VmDispatch};
use super::{Call, Op, OpArray, Opcode, Operand, Vm, ZArray, ZStr, Zval, acc};
use super::{FastBuiltin, FuncRef, split};
use crate::types::mask;
use crate::vm::calls::FixedCallback;
use crate::vm::execute::slot_is_safe_overwrite;

// Normalize literal offsets once per invocation. Each row still resolves
// its own live key, including mixed layouts and duplicate property names.
#[derive(PartialEq)]
enum FieldKey<'a> {
    Index(i64),
    Name(&'a ZStr),
}

impl<'a> FieldKey<'a> {
    fn parse(key: &'a Zval) -> Option<Self> {
        Some(match key {
            Zval::Long(i) => Self::Index(*i),
            Zval::Str(s) => crate::array::numeric_key(s).map_or(Self::Name(s), Self::Index),
            _ => return None,
        })
    }

    fn prepare(&self) {
        if let Self::Name(name) = self {
            let _ = name.array_hash();
        }
    }

    #[inline(always)]
    fn query(&self, row: &ZArray, check: impl FnOnce(&Zval) -> Option<bool>) -> Option<bool> {
        match *self {
            Self::Index(i) => row.query_int(i, check)?,
            Self::Name(name) => row.query_zstr(name, check)?,
        }
    }
}

enum Comparison<'a> {
    Truthy,
    IdenticalInt(i64, bool),
    IdenticalStr(&'a ZStr, bool),
    IdenticalBool(bool, bool),
    IdenticalFloat(f64, bool),
    IdenticalNull(bool),
    OrderedInt {
        bound: i64,
        reversed: bool,
        inclusive: bool,
    },
    OrderedFloat {
        bound: f64,
        reversed: bool,
        inclusive: bool,
    },
}

impl<'a> Comparison<'a> {
    fn parse(oa: &'a OpArray, cmp: &Op, value: Operand) -> Option<Self> {
        if !matches!(cmp.result, Operand::Tmp(_)) {
            return None;
        }
        let (literal, reversed) = match (cmp.op1, cmp.op2) {
            (v, Operand::Const(i)) if v == value => (i, false),
            (Operand::Const(i), v) if v == value => (i, true),
            _ => return None,
        };
        let literal = &oa.literals[literal as usize];
        let expected = cmp.code == Opcode::IsIdentical;
        let inclusive = cmp.code == Opcode::IsSmallerOrEqual;
        Some(match cmp.code {
            Opcode::IsIdentical | Opcode::IsNotIdentical => match literal {
                Zval::Str(s) => Self::IdenticalStr(s, expected),
                Zval::Long(n) => Self::IdenticalInt(*n, expected),
                Zval::Bool(b) => Self::IdenticalBool(*b, expected),
                Zval::Double(d) => Self::IdenticalFloat(*d, expected),
                Zval::Null => Self::IdenticalNull(expected),
                _ => return None,
            },
            Opcode::IsSmaller | Opcode::IsSmallerOrEqual => match literal {
                Zval::Long(n) => Self::OrderedInt {
                    bound: *n,
                    reversed,
                    inclusive,
                },
                Zval::Double(d) => Self::OrderedFloat {
                    bound: *d,
                    reversed,
                    inclusive,
                },
                _ => return None,
            },
            _ => return None,
        })
    }

    #[inline(always)]
    fn accepts(&self, v: &Zval) -> Option<bool> {
        Some(match *self {
            Self::Truthy => match v {
                Zval::Null => false,
                Zval::Bool(b) => *b,
                Zval::Long(n) => *n != 0,
                Zval::Double(d) if !d.is_nan() => *d != 0.0,
                Zval::Str(s) => !s.is_empty() && s.as_bytes() != b"0",
                _ => return None,
            },
            Self::OrderedInt {
                bound,
                reversed,
                inclusive,
            } => {
                let Zval::Long(x) = v else { return None };
                (if reversed { bound < *x } else { *x < bound }) || (inclusive && *x == bound)
            }
            Self::OrderedFloat {
                bound,
                reversed,
                inclusive,
            } => {
                let Zval::Double(x) = v else { return None };
                (if reversed { bound < *x } else { *x < bound }) || (inclusive && *x == bound)
            }
            // Truth tests and ordered comparisons already checked the type.
            // Only strict comparisons can accept a different scalar type.
            _ if !slot_is_safe_overwrite(v) || v.is_undef() => return None,
            Self::IdenticalStr(s, expected) => matches!(v, Zval::Str(x) if x == s) == expected,
            Self::IdenticalInt(n, expected) => matches!(v, Zval::Long(x) if *x == n) == expected,
            Self::IdenticalBool(b, expected) => matches!(v, Zval::Bool(x) if *x == b) == expected,
            Self::IdenticalFloat(d, expected) => {
                matches!(v, Zval::Double(x) if *x == d) == expected
            }
            Self::IdenticalNull(expected) => matches!(v, Zval::Null) == expected,
        })
    }
}

struct FieldTest<'a> {
    key: FieldKey<'a>,
    comparison: Comparison<'a>,
}

impl<'a> FieldTest<'a> {
    /// A single dimension read, optionally compared to a literal. Return
    /// the actual result operand so the caller can verify the entire use chain.
    fn parse(oa: &'a OpArray, ops: &[Op]) -> Option<(Self, Operand)> {
        let [read, tail @ ..] = ops else { return None };
        let Operand::Const(key) = read.op2 else {
            return None;
        };
        if read.code != Opcode::FetchDimR
            || read.op1 != Operand::Cv(0)
            || !matches!(read.result, Operand::Tmp(_))
        {
            return None;
        }
        let key = FieldKey::parse(&oa.literals[key as usize])?;
        let [cmp] = tail else {
            return tail.is_empty().then_some((
                Self {
                    key,
                    comparison: Comparison::Truthy,
                },
                read.result,
            ));
        };
        let comparison = Comparison::parse(oa, cmp, read.result)?;
        Some((Self { key, comparison }, cmp.result))
    }

    #[inline(always)]
    fn test(&self, row: &ZArray) -> Option<bool> {
        self.key.query(
            row,
            #[inline(always)]
            |v| self.comparison.accepts(v),
        )
    }

    #[inline(always)]
    fn test_same(&self, row: &ZArray, skip: bool, second: &Comparison<'_>) -> Option<bool> {
        self.key.query(
            row,
            #[inline(always)]
            |v| {
                let first = self.comparison.accepts(v)?;
                if first == skip {
                    Some(first)
                } else {
                    second.accepts(v)
                }
            },
        )
    }
}

struct RowPredicate<'a> {
    first: FieldTest<'a>,
    /// The boolean outcome that skips the second test, and the test itself.
    short_circuit: Option<(bool, FieldTest<'a>)>,
}

impl<'a> RowPredicate<'a> {
    fn parse(oa: &'a OpArray, body: &[Op], output: Operand, returns_bool: bool) -> Option<Self> {
        if body.len() <= 2 {
            let (first, result) = FieldTest::parse(oa, body)?;
            return (output == result
                && (!returns_bool || !matches!(first.comparison, Comparison::Truthy)))
            .then_some(Self {
                first,
                short_circuit: None,
            });
        }
        let [terms @ .., cast] = body else {
            return None;
        };
        let pos = terms
            .iter()
            .position(|op| matches!(op.code, Opcode::JmpZEx | Opcode::JmpNzEx))?;
        let branch = &terms[pos];
        let (first, lhs) = FieldTest::parse(oa, &terms[..pos])?;
        let (second, rhs) = FieldTest::parse(oa, &terms[pos + 1..])?;
        if branch.op1 != lhs
            || branch.jmp as usize != body.len() + 1
            || !matches!(branch.result, Operand::Tmp(_))
            || branch.result != output
            || cast.code != Opcode::Bool
            || cast.op1 != rhs
            || cast.result != output
        {
            return None;
        }
        Some(Self {
            first,
            short_circuit: Some((branch.code == Opcode::JmpNzEx, second)),
        })
    }
}

enum ValueExpr {
    Argument,
    Length,
    Split(u8, FastBuiltin),
}

impl ValueExpr {
    // The caller checks the final SEND or comparison against this operand.
    fn parse(
        oa: &OpArray,
        ip: usize,
        expr: &[Op],
        mut builtin: impl FnMut(usize, usize) -> Option<FastBuiltin>,
    ) -> Option<(Self, Operand)> {
        match expr {
            [] => return Some((Self::Argument, Operand::Cv(0))),
            [op] if op.code == Opcode::Strlen && op.op1 == Operand::Cv(0) => {
                return Some((Self::Length, op.result));
            }
            [init, sep, arg, call, begin, dim] if begin.code == Opcode::PathBegin => {
                // A dimension passed directly to a call is a path, not FETCH_DIM_R.
                let (Operand::Const(key), Operand::Const(index)) = (sep.op1, dim.op2) else {
                    return None;
                };
                if init.jmp != 3
                    || arg.op1 != Operand::Cv(0)
                    || begin.ext != crate::opcode::path_base::VAR
                    || begin.op1 != call.result
                    || dim.code != Opcode::PathDim
                    || dim.op1 != Operand::Path
                    || !matches!(oa.literals[index as usize], Zval::Long(0))
                    || builtin(ip, 2)? != FastBuiltin::Explode
                {
                    return None;
                }
                let Zval::Str(s) = &oa.literals[key as usize] else {
                    return None;
                };
                let [delimiter] = s.as_bytes() else {
                    return None;
                };
                return Some((Self::Split(*delimiter, FastBuiltin::Explode), Operand::Path));
            }
            _ => {}
        }
        let split = split::SplitFirst::resolve_with(oa, ip, &mut builtin)?;
        if split.input != 0 {
            return None;
        }
        let result = Operand::Tmp(split.result);
        let (consumer, value) = match expr.get(split.next - ip..)? {
            [] => (split.consumer, result),
            [op] if op.code == Opcode::Strlen
                && op.op1 == result
                && split.consumer == FastBuiltin::Explode =>
            {
                (FastBuiltin::Strlen, op.result)
            }
            _ => return None,
        };
        Some((Self::Split(split.delimiter, consumer), value))
    }
}

enum ValueTest<'a> {
    Compare(Comparison<'a>),
    Member(&'a ZArray, bool),
}

// The captured set was checked for scalar-only storage before the
// traversal. Neither reference handling nor an owned search result is needed.
#[inline(never)]
fn contains_integer(array: &ZArray, needle: i64) -> bool {
    array
        .try_for_each_entry(|_, candidate| {
            if matches!(candidate, Zval::Long(n) if *n == needle) {
                Err(())
            } else {
                Ok(())
            }
        })
        .is_err()
}

#[inline(never)]
fn contains_bytes(array: &ZArray, needle: &[u8]) -> bool {
    let first = needle.first();
    array
        .try_for_each_entry(|_, candidate| {
            if let Zval::Str(s) = candidate
                && s.len() == needle.len()
                && s.first() == first
                && s.as_bytes() == needle
            {
                return Err(());
            }
            Ok(())
        })
        .is_err()
}

impl ValueTest<'_> {
    #[inline(always)]
    fn scalar(&self, value: &Zval) -> Option<bool> {
        match self {
            Self::Compare(cmp) => cmp.accepts(value),
            Self::Member(array, expected) => {
                let found = match value {
                    Zval::Str(s) => contains_bytes(array, s),
                    Zval::Long(n) => contains_integer(array, *n),
                    Zval::Null | Zval::Bool(_) | Zval::Double(_) => {
                        let Zval::Bool(found) = super::query::strict_search(false, value, array)?
                        else {
                            return None;
                        };
                        found
                    }
                    _ => return None,
                };
                Some(found == *expected)
            }
        }
    }

    #[inline(always)]
    fn bytes(&self, bytes: &[u8]) -> Option<bool> {
        match self {
            Self::Member(array, expected) => Some(contains_bytes(array, bytes) == *expected),
            Self::Compare(Comparison::IdenticalStr(s, expected)) => {
                Some((s.as_bytes() == bytes) == *expected)
            }
            _ => None,
        }
    }
}

struct ValuePredicate<'a> {
    expr: ValueExpr,
    test: ValueTest<'a>,
}

impl<'a> ValuePredicate<'a> {
    fn parse(
        oa: &'a OpArray,
        body: &[Op],
        output: Operand,
        captures: &'a [Zval],
        mut builtin: impl FnMut(usize, usize) -> Option<FastBuiltin>,
    ) -> Option<Self> {
        if oa.statics.is_empty() {
            let [expr @ .., cmp] = body else { return None };
            if cmp.result != output
                || !matches!(
                    cmp.code,
                    Opcode::IsIdentical
                        | Opcode::IsNotIdentical
                        | Opcode::IsSmaller
                        | Opcode::IsSmallerOrEqual
                )
            {
                return None;
            }
            let (expr, value) = ValueExpr::parse(oa, 1, expr, builtin)?;
            return Some(Self {
                expr,
                test: ValueTest::Compare(Comparison::parse(oa, cmp, value)?),
            });
        }
        let (body, expected, result) = match body {
            [rest @ .., op] if op.code == Opcode::BoolNot && op.result == output => {
                (rest, false, op.op1)
            }
            _ => (body, true, output),
        };
        let [bind, _, expr @ .., needle, set, strict, call] = body else {
            return None;
        };
        let [Zval::Arr(array)] = captures else {
            return None;
        };
        let Operand::Const(i) = strict.op1 else {
            return None;
        };
        let send = |op: &Op, n| {
            matches!(op.code, Opcode::SendVarEx | Opcode::SendVal)
                && op.op2.is_unused()
                && op.ext & crate::compile::expr::SEND_ARGS == n
        };
        if oa.statics.len() != 1
            || !oa.statics[0].bound
            || bind.code != Opcode::BindStatic
            || bind.ext & !crate::compile::stmt::STATIC_BIND_IMPLICIT != 0
            || !matches!(bind.op1, Operand::Cv(n) if n != 0)
            || !send(needle, 1)
            || !send(set, 2)
            || set.op1 != bind.op1
            || !send(strict, 3)
            || !matches!(oa.literals[i as usize], Zval::Bool(true))
            || call.code != Opcode::DoFcall
            || call.result != result
            || !array.has_only_scalars()
            || builtin(2, 3)? != FastBuiltin::InArray
        {
            return None;
        }
        let (expr, value) = ValueExpr::parse(oa, 3, expr, builtin)?;
        (needle.op1 == value).then_some(Self {
            expr,
            test: ValueTest::Member(array, expected),
        })
    }

    fn run(&self, vm: &Vm<'_>, input: &ZArray, out: &mut ZArray, typed: bool) -> Option<usize> {
        let test = &self.test;
        match self.expr {
            ValueExpr::Argument => vm.run_filter_prefix(input, out, |value| {
                if typed && !matches!(value, Zval::Str(_)) {
                    return None;
                }
                test.scalar(value)
            }),
            ValueExpr::Length => vm.run_filter_prefix(input, out, |value| {
                test.scalar(&Zval::Long(value.as_zstr()?.len() as i64))
            }),
            ValueExpr::Split(delimiter, consumer)
                if matches!(consumer.spec().dispatch, VmDispatch::Query(Query::Length)) =>
            {
                vm.run_filter_prefix(input, out, |value| {
                    let part = split::bounded_prefix(value.as_zstr()?, delimiter)?;
                    test.scalar(&Zval::Long(part.len() as i64))
                })
            }
            ValueExpr::Split(delimiter, consumer) => {
                let decode = match consumer.spec().dispatch {
                    VmDispatch::Other(Other::Explode) => None,
                    VmDispatch::Other(Other::UrlDecode { plus }) => Some(plus),
                    _ => return None,
                };
                vm.run_filter_prefix(input, out, |value| {
                    let part = split::bounded_prefix(value.as_zstr()?, delimiter)?;
                    if let Some(plus) = decode
                        && let Some(start) = crate::builtins::string::decode_marker(part, plus)
                    {
                        // URL decoding can only shrink the bounded prefix.
                        let mut decoded = [0; split::MAX_INPUT];
                        decoded[..start].copy_from_slice(&part[..start]);
                        let len = crate::builtins::string::decode_into(
                            &part[start..],
                            plus,
                            &mut decoded[start..],
                        )
                        .len();
                        return test.bytes(&decoded[..start + len]);
                    }
                    test.bytes(part)
                })
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    static FAST_VALUES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Vm<'_> {
    // A borrowed traversal cannot install an exception or delayed OOM.
    // Allocations still update the safepoint word and signals can arrive
    // asynchronously, so poll both before each elided callback.
    #[inline(always)]
    fn prefix_events_clear(&self) -> bool {
        self.safepoint.get() == 0 && !crate::builtins::pcntl::interrupt_requested()
    }

    /// A resolved unary builtin cannot change frames, arm a timer or run
    /// PHP during the borrowed traversal. Check frame eligibility once, but
    /// poll for interrupts and recheck allocation headroom for every value.
    pub(crate) fn unary_scalar_prefix(
        &self,
        builtin: FastBuiltin,
    ) -> impl Fn(&Zval) -> Option<Zval> + '_ {
        let ready = self.can_omit_direct_call();
        move |value| {
            if !ready
                || !self.prefix_events_clear()
                || value.is_undef()
                || !slot_is_safe_overwrite(value)
            {
                return None;
            }
            let len = value.as_zstr().map_or(0, ZStr::len);
            let bound = super::unary_scalar_bound(builtin, len)?;
            if !crate::mem::has_string_result_headroom(bound) {
                return None;
            }
            self.eval_fast_fused_builtin(builtin, &[value])
        }
    }

    fn filter_body<'a>(
        &self,
        func: &'a FuncRef,
        param: u32,
        extra_key: bool,
    ) -> Option<(&'a OpArray, &'a [Op], Operand)> {
        let oa = func.op_array()?;
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return None;
        }
        if !(3..=21).contains(&oa.ops.len())
            || func.hook.is_some()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::FAKE_CLOSURE)
                != 0
            || func.returns_ref()
            || func.is_variadic()
            || func
                .ret_type
                .as_ref()
                .is_some_and(|ty| ty.mask != mask::BOOL || !ty.classes.is_empty())
            || func.params.len() != 1
            || func.params[0]
                .ty
                .as_ref()
                .is_some_and(|ty| ty.mask != param || !ty.classes.is_empty())
            || func.params[0].by_ref
            || oa.is_generator
            || !oa.auto_globals.is_empty()
            || self.exiting
            || self.bailout
            || self.abandoning
            || !self.can_omit_prefix_frame()
            || self.frames.len() == self.frames.capacity()
            || !crate::kernel::stack::frame_slots_available(
                oa.num_slots as usize + usize::from(extra_key),
            )
        {
            return None;
        }
        // Block closures may have an unreachable implicit return after the
        // explicit one. The plans below verify every op up to that return.
        let [recv, ops @ ..] = &oa.ops[..] else {
            return None;
        };
        if recv.code != Opcode::Recv || recv.result != Operand::Cv(0) {
            return None;
        }
        let end = ops.iter().position(|op| op.code == Opcode::Return)?;
        let output = ops[end].op1;
        match &ops[..end] {
            [expr @ .., verify]
                if verify.code == Opcode::VerifyReturnType && verify.result == output =>
            {
                Some((oa, expr, verify.op1))
            }
            body => Some((oa, body, output)),
        }
    }

    // Keep name resolution out of the repeated cached-site checks.
    #[cold]
    #[inline(never)]
    fn resolve_filter_site(&mut self, oa: &OpArray, init: &Op) -> Option<FuncRef> {
        let mut lookup = |operand| {
            let Operand::Const(i) = operand else {
                return None;
            };
            let Zval::Str(name) = &oa.literals[i as usize] else {
                return None;
            };
            self.find_function(name)
        };
        lookup(init.op2).or_else(|| match init.code {
            Opcode::InitNsFcallByName => lookup(init.op1),
            _ => None,
        })
    }

    /// Only value-mode closures reach this path. Keep the closure's own
    /// static slots borrowed until the last pure test, never across fallback.
    pub(crate) fn filter_value_prefix(
        &mut self,
        callback: &FixedCallback<'_, 1>,
        input: &ZArray,
        out: &mut ZArray,
    ) -> Option<usize> {
        let FixedCallback::Closure { func, closure, .. } = callback else {
            return Some(0);
        };
        let Some((oa, body, output)) = self.filter_body(func, mask::STRING, false) else {
            return Some(0);
        };
        // Literal comparisons do not need the closure's capture storage.
        let (extra, statics);
        let captures = if oa.statics.is_empty() {
            &[][..]
        } else {
            extra = closure.extra.borrow();
            let crate::object::Extra::Closure(data) = &*extra else {
                return Some(0);
            };
            statics = data.statics.borrow();
            &statics[..]
        };
        // Resolve cold sites in INIT order, including namespace fallback.
        // Publish those resolutions only if a callback actually ran.
        let mut cold = smallvec::SmallVec::<[(usize, FuncRef); 3]>::new();
        let builtin = |ip: usize, nargs| {
            let init = &oa.ops[ip];
            if !matches!(
                init.code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            ) {
                return None;
            }
            if let Some(f) = oa.cached_function(ip) {
                return split::checked_builtin(self, &f, nargs);
            }
            let f = self.resolve_filter_site(oa, init)?;
            let kind = split::checked_builtin(self, &f, nargs)?;
            cold.push((ip, f));
            Some(kind)
        };
        let Some(plan) = ValuePredicate::parse(oa, body, output, captures, builtin) else {
            return Some(0);
        };
        let typed = func.params[0].ty.is_some();
        let pos = plan.run(self, input, out, typed);
        if !cold.is_empty() && pos != Some(0) {
            for (ip, f) in cold {
                oa.set_cached_function(ip, f);
            }
        }
        pos
    }

    /// The caller has excluded fibers and reference elements. Only the value
    /// parameter may be read. USE_BOTH's extra key is unobservable here.
    pub(crate) fn filter_row_prefix(
        &self,
        call: &Call,
        input: &ZArray,
        mode: i64,
        out: &mut ZArray,
    ) -> Option<usize> {
        if mode == 2 || call.magic_name.is_some() {
            return Some(0);
        }
        let Some((oa, body, output)) = self.filter_body(&call.func, mask::ARRAY, mode == 1) else {
            return Some(0);
        };
        if !oa.statics.is_empty() {
            return Some(0);
        }
        let Some(plan) = RowPredicate::parse(oa, body, output, call.func.ret_type.is_some()) else {
            return Some(0);
        };
        // Each row probes its own table, but all probes share the literal hashes.
        plan.first.key.prepare();
        if let Some((skip, second)) = plan.short_circuit {
            let first = plan.first;
            if first.key == second.key {
                return self.run_filter_prefix(input, out, |value| {
                    first.test_same(value.as_arr()?, skip, &second.comparison)
                });
            }
            second.key.prepare();
            if let (&FieldKey::Name(lhs), &FieldKey::Name(rhs)) = (&first.key, &second.key) {
                let (left, right) = (first.comparison, second.comparison);
                return self.run_filter_prefix(input, out, |value| {
                    let row = value.as_arr()?;
                    let result = row.query_zstr(
                        lhs,
                        #[inline(always)]
                        |v| left.accepts(v),
                    )??;
                    if result == skip {
                        return Some(result);
                    }
                    row.query_zstr(
                        rhs,
                        #[inline(always)]
                        |v| right.accepts(v),
                    )?
                });
            }
            return self.run_filter_prefix(input, out, |value| {
                let row = value.as_arr()?;
                let result = first.test(row)?;
                if result == skip {
                    Some(result)
                } else {
                    second.test(row)
                }
            });
        }

        let comparison = plan.first.comparison;
        let name = match plan.first.key {
            FieldKey::Index(i) => {
                return self.run_filter_prefix(input, out, |value| {
                    let Zval::Arr(row) = value else { return None };
                    row.query_int(i, |v| comparison.accepts(v))?
                });
            }
            FieldKey::Name(name) => name,
        };
        // Keep the common comparisons constant inside the loop. The remaining
        // cases share one instantiation of the named-field traversal.
        match comparison {
            Comparison::Truthy => {
                self.filter_named_prefix(input, out, name, |v| Comparison::Truthy.accepts(v))
            }
            Comparison::IdenticalInt(n, eq) => self.filter_named_prefix(input, out, name, |v| {
                Comparison::IdenticalInt(n, eq).accepts(v)
            }),
            Comparison::IdenticalStr(s, eq) => self.filter_named_prefix(input, out, name, |v| {
                Comparison::IdenticalStr(s, eq).accepts(v)
            }),
            Comparison::IdenticalBool(b, eq) => self.filter_named_prefix(input, out, name, |v| {
                Comparison::IdenticalBool(b, eq).accepts(v)
            }),
            Comparison::OrderedInt {
                bound,
                reversed,
                inclusive,
            } => self.filter_named_prefix(input, out, name, |v| {
                Comparison::OrderedInt {
                    bound,
                    reversed,
                    inclusive,
                }
                .accepts(v)
            }),
            other => self.filter_named_prefix(input, out, name, |v| other.accepts(v)),
        }
    }

    fn filter_named_prefix(
        &self,
        input: &ZArray,
        out: &mut ZArray,
        name: &ZStr,
        test: impl Fn(&Zval) -> Option<bool>,
    ) -> Option<usize> {
        self.run_filter_prefix(input, out, |value| {
            let Zval::Arr(row) = value else { return None };
            row.query_zstr(name, &test)?
        })
    }

    /// Return the first unprocessed physical bucket, or None on completion.
    /// The full traversal needs no further borrow to recover its end offset.
    fn run_filter_prefix(
        &self,
        input: &ZArray,
        out: &mut ZArray,
        test: impl Fn(&Zval) -> Option<bool>,
    ) -> Option<usize> {
        // The pure prefix cannot change frames or enter a handler. Interrupts
        // and allocation failures can still arrive between any two rows.
        if !self.direct_call_context() || self.delayed_oom.is_some() || self.exception.is_some() {
            return Some(0);
        }
        let processed = input.filter_prefix(out, |value| {
            if !self.prefix_events_clear() {
                return None;
            }
            let keep = test(value)?;
            #[cfg(test)]
            FAST_VALUES.set(FAST_VALUES.get() + 1);
            Some(keep)
        })?;
        Some(filter_resume_position(input, processed))
    }
}

// Share the partial-traversal path across predicate specializations. Resume
// just after the last tested bucket, including any following holes.
#[inline(never)]
fn filter_resume_position(input: &ZArray, processed: usize) -> usize {
    if processed == 0 {
        return 0;
    }
    let len = input.len();
    let used = input.used();
    if len == used {
        return processed;
    }
    if processed > len / 2 {
        let mut pos = used;
        // Include the last processed entry to recover the position
        // immediately after it, even if a gap follows.
        for _ in processed..=len {
            pos = input.prev_pos(pos).expect("processed live filter bucket");
        }
        return pos + 1;
    }
    let mut pos = 0;
    for _ in 0..processed {
        pos = input.valid_pos(pos) + 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::Key;

    fn check_filter(src: &str, expected: &str, fast_values: usize) {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        FAST_VALUES.set(0);
        let status = vm.run_stdin_source(src.as_bytes());
        let output = String::from_utf8(vm.take_output()).unwrap();
        assert_eq!(status, 0, "{output}");
        assert_eq!(output, expected);
        assert_eq!(FAST_VALUES.get(), fast_values);
    }

    #[test]
    fn prefix_rejects_handler_context_and_pending_exceptions_before_testing() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let input = ZArray::from_list(vec![Zval::Long(1)]);
        let mut out = ZArray::new();
        vm.error_handler_call = true;
        assert_eq!(
            vm.run_filter_prefix(&input, &mut out, |_| panic!()),
            Some(0)
        );
        vm.error_handler_call = false;
        vm.plain_error("pending");
        assert!(vm.exception.is_some());
        assert_eq!(
            vm.run_filter_prefix(&input, &mut out, |_| panic!()),
            Some(0)
        );
        assert!(vm.unary_scalar_prefix(FastBuiltin::Strlen)(&Zval::str("x")).is_none());
        vm.exception = None;
        assert_eq!(vm.run_filter_prefix(&input, &mut out, |_| Some(true)), None);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn membership_skips_holes_and_rejects_close_binary_and_numeric_values() {
        check_filter(
            r#"<?php
            $set = ['gone', 'az', 'abc', "a\0b", 3, '', -2, '003'];
            unset($set[0]);
            $in = ['bz', 'aa', "a\0c", '3', 3, 3.0, '', -2, '003', "a\0b", 'abc'];
            echo implode(',', array_keys(array_filter($in, fn($v) => in_array($v, $set, true)))), '/';
            echo implode(',', array_keys(array_filter(['', 'ab', 'abc', 'abcd'], fn($s) => !in_array(strlen($s), $set, true))));
            "#,
            "4,6,7,8,9,10/0,1,3",
            15,
        );
    }

    #[test]
    fn partial_filters_recover_the_same_physical_position_from_either_end() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        for mixed in [false, true] {
            let mut input = ZArray::from_list((0..10).map(Zval::Long).collect());
            if mixed {
                input.set(Key::from("tail"), Zval::Long(10));
            }
            for i in [0, 2, 5, 6, 8] {
                input.remove(&Key::Int(i));
            }
            for (processed, expected) in [0, 2, 4, 5, 8, 10]
                .into_iter()
                .enumerate()
                .take(input.len())
            {
                let mut out = ZArray::new();
                let count = std::cell::Cell::new(0);
                let pos = vm.run_filter_prefix(&input, &mut out, |_| {
                    let i = count.get();
                    count.set(i + 1);
                    (i != processed).then_some(true)
                });
                assert_eq!(pos, Some(expected));
                assert_eq!(out.len(), processed);
            }
        }
    }

    #[test]
    fn scalar_filters_resume_before_object_membership_and_typed_coercions() {
        check_filter(
            r#"<?php
            $v = new stdClass;
            $set = [null];
            $input = [null, 'a', $v, 'b'];
            $out = array_filter($input, static fn($x) => !in_array($x, $set, true));
            echo implode('', array_keys($out)), '/', (int) ($out[2] === $v), '/';
            $out = array_filter(['x', 1, ''], static fn(string $s) => $s !== '');
            echo implode('', array_keys($out)), '/', gettype($out[1]);
            "#,
            "123/1/01/integer",
            3,
        );
    }

    #[test]
    fn prefix_stops_at_heap_overflow_and_resumes_after_consumption() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let input = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        let mut out = ZArray::new();
        let unary = vm.unary_scalar_prefix(FastBuiltin::Strlen);
        let text = Zval::str("abc");
        assert!(matches!(unary(&text), Some(Zval::Long(3))));
        let pos = vm.run_filter_prefix(&input, &mut out, |_| {
            assert!(crate::mem::demand_add(usize::MAX));
            Some(true)
        });
        assert_eq!((pos, out.len()), (Some(1), 1));
        assert!(crate::mem::overflow_pending());
        assert_ne!(vm.safepoint.get() & crate::safepoint::OVERFLOW, 0);
        assert!(unary(&text).is_none());
        assert_eq!(crate::mem::take_overflow(), Some(usize::MAX));
        assert_eq!(vm.safepoint.get() & crate::safepoint::OVERFLOW, 0);
        assert!(matches!(unary(&text), Some(Zval::Long(3))));
        assert!(unary(&Zval::Long(3)).is_none());
        let mut out = ZArray::new();
        assert_eq!(vm.run_filter_prefix(&input, &mut out, |_| Some(true)), None);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn unary_callbacks_resume_at_coercions_and_preserve_keys() {
        check_filter(
            r#"<?php
            $a = ['x'=>'', 'y'=>'abc', 'z'=>12, 'w'=>'d'];
            echo implode(',', array_map('strlen', $a)), '/';
            echo implode('', array_keys(array_filter($a, 'strlen'))), '/';
            echo implode(',', array_map('strlen', array_values($a)));
            "#,
            "0,3,2,1/yzw/0,3,2,1",
            0,
        );
    }

    #[test]
    fn short_lists_decode_borrowed_prefixes_and_keep_keys() {
        check_filter(
            r#"<?php
            declare(strict_types=1);
            namespace Values;
            $blocked = ['a', '', 'two words', "b\0"];
            foreach (['a', 'a&b', 'a&b&=0', '%61=x&two%20words=y&b%00&+'] as $s) {
                $kept = array_filter(explode('&', $s), static function (string $x) use ($blocked): bool {
                    return !in_array(rawurldecode(explode('=', $x)[0]), $blocked, true);
                });
                echo '[', implode(',', array_keys($kept)), ']';
            }
            "#,
            "[][1][1][3]",
            10,
        );
    }

    #[test]
    fn split_consumers_use_the_live_closure_capture() {
        check_filter(
            r#"<?php
            $make = fn($set) => fn($s) => in_array(urldecode(explode(':', $s)[0]), $set, true);
            $a = $make(['a b', '%ZZ', '']);
            $b = $make(['a+b']);
            $input = ['u'=>'a+b:x', 'v'=>'a%2Bb', 'w'=>'%ZZ', 'z'=>':'];
            foreach ([$a, $b, $a] as $f) echo implode('', array_keys(array_filter($input, $f))), '/';
            $set = ['0', 'a+b', 3];
            echo implode('', array_keys(array_filter(['0:', 'a+b:', '3:'], fn($s) => in_array(explode(':', $s)[0], $set, true))));
            echo implode('', array_keys(array_filter(['0:', 'a+b:', '3:'], fn($s) => in_array(strlen(explode(':', $s)[0]), $set, true))));
            "#,
            "uwz/v/uwz/011",
            18,
        );
    }

    #[test]
    fn direct_membership_and_literal_comparisons_are_type_sensitive() {
        check_filter(
            r#"<?php
            $set = [null, 0, true, 1.5, 'x'];
            $input = [false, null, '0', 0, true, 1.5, 'x', ''];
            echo implode('', array_keys(array_filter($input, fn($x): bool => in_array($x, $set, true)))), '/';
            echo implode('', array_keys(array_filter($input, fn($x) => $x !== null))), '/';
            echo implode('', array_keys(array_filter($input, fn($x) => '' !== $x))), '/';
            echo implode('', array_filter(['', '0', 'a'], fn(string $s): bool => strlen($s) > 0)), '/';
            echo implode('', array_filter(['a=a', '=b', 'x'], fn($s) => explode('=', $s)[0] !== '')), '/';
            echo implode('', array_filter(['%61=1', 'b'], fn($s) => rawurldecode(explode('=', $s)[0]) === 'a'));
            "#,
            "13456/0234567/0123456/0a/a=ax/%61=1",
            32,
        );
    }

    #[test]
    fn a_typed_miss_resumes_after_the_accepted_prefix() {
        check_filter(
            r#"<?php
            declare(strict_types=1);
            $set = ['x','1'];
            $f = fn(string $s): bool => in_array($s, $set, true);
            $input = ['x','removed',1,'x'];
            unset($input[1]);
            echo implode(',', array_keys(array_filter($input, $f))), '/';
            try { array_filter(['x', []], $f); } catch (TypeError $e) { echo get_class($e); }
            "#,
            "0,2,3/TypeError",
            2,
        );
    }

    #[test]
    fn non_strict_references_wrong_types_and_key_modes_fall_back() {
        check_filter(
            r#"<?php
            $set = [1];
            echo count(array_filter(['1'], fn($v) => in_array($v, $set, false)));
            $f = function ($v) use (&$set) { return in_array($v, $set, true); };
            echo count(array_filter([1], $f));
            $set = ['x'];
            $g = fn($v) => in_array($v, $set, true);
            echo count(array_filter(['x'=>'y'], $g, ARRAY_FILTER_USE_KEY));
            echo count(array_filter(['x'=>'y'], $g, ARRAY_FILTER_USE_BOTH));
            echo count(array_filter(['x'], fn($v): int => in_array($v, $set, true)));
            echo count(array_filter(['x'], fn(...$v) => in_array($v, $set, true)));
            try { array_filter(['x'], fn($v, $extra) => in_array($v, $set, true)); }
            catch (ArgumentCountError $e) { echo 'args'; }
            echo count(@array_filter(['x'], fn(&$v) => in_array($v, $set, true)));
            $set = null;
            try { array_filter(['x'], fn($x) => in_array($x, $set, true)); }
            catch (TypeError $e) { echo get_class($e); }
            "#,
            "111010args1TypeError",
            0,
        );
    }

    #[test]
    fn namespaced_overrides_run_with_all_side_effects() {
        check_filter(
            r#"<?php
            namespace Outer {
                function in_array($v, $set, $strict) { echo $v; return false; }
                $set = ['x'];
                $f = fn($x) => !in_array($x, $set, true);
                echo count(array_filter(['x','y'], $f)), count(array_filter(['z'], $f));
            }
            namespace Inner {
                function rawurldecode($s) { echo $s; return 'override'; }
                $set = ['override'];
                echo count(array_filter(['a=2','b'], fn($x) => in_array(rawurldecode(explode('=', $x)[0]), $set, true)));
            }
            "#,
            "xy2z1ab2",
            0,
        );
    }

    #[test]
    fn nonzero_offsets_side_effects_and_long_inputs_are_not_projected() {
        check_filter(
            r#"<?php
            $set = ['b'];
            echo count(array_filter(['a=b'], fn($s) => in_array(explode('=', $s)[1], $set, true)));
            echo count(array_filter(['a=b'], function ($s) use ($set) { echo 'called'; return in_array($s, $set, true); }));
            $f = fn($s) => in_array(explode('|', $s)[0], $set, true);
            echo count(array_filter(['b', 'b|'.str_repeat('x', 128), 'a'], $f));
            "#,
            "1called02",
            1,
        );
    }

    #[test]
    fn row_literals_keep_type_order_nan_and_short_circuit_rules() {
        check_filter(
            r#"<?php
            $rows = [['x'=>0], ['x'=>1], ['x'=>2], ['x'=>'1'], ['x'=>true], ['x'=>null]];
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['x'] === 1 || $r['x'] === true))), '/';
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['x'] === '1' || $r['x'] === null))), '/';
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['x'] >= 1 && $r['x'] < 2))), '/';
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['x'])));
            "#,
            "14/35/13/1234",
            21,
        );
        assert_eq!(Comparison::Truthy.accepts(&Zval::Double(f64::NAN)), None);
        let bound = Comparison::OrderedFloat {
            bound: 2.5,
            reversed: true,
            inclusive: true,
        };
        assert_eq!(bound.accepts(&Zval::Double(2.5)), Some(true));
        assert_eq!(bound.accepts(&Zval::Double(f64::NAN)), Some(false));
        assert_eq!(bound.accepts(&Zval::Long(3)), None);
    }

    #[test]
    fn single_field_comparisons_keep_strict_types_and_order() {
        check_filter(
            r#"<?php
            $rows = [['k'=>null], ['k'=>false], ['k'=>0], ['k'=>'0'], ['k'=>1.5], ['k'=>true]];
            foreach ([
                fn($r) => $r['k'],
                fn($r) => $r['k'] === 0,
                fn($r) => '0' !== $r['k'],
                fn($r) => $r['k'] === false,
                fn($r) => 1.5 === $r['k'],
                fn($r) => $r['k'] !== null,
            ] as $f) echo implode('', array_keys(array_filter($rows, $f))), '/';
            echo implode('', array_keys(array_filter([['k'=>1], ['k'=>2], ['k'=>3]], fn($r) => 2 <= $r['k']))), '/';
            echo implode('', array_keys(array_filter([['k'=>1.5], ['k'=>2.5]], fn($r) => $r['k'] < 2.5))), '/';
            echo implode('', array_keys(array_filter([[1], [0], [1]], fn($r) => $r[0] === 1)));
            "#,
            "45/2/01245/1/4/12345/12/0/02",
            44,
        );
    }

    #[test]
    fn paired_fields_short_circuit_named_indexed_and_repeated_reads() {
        check_filter(
            r#"<?php
            $rows = [['a'=>false], ['a'=>'x', 'b'=>49], ['b'=>50, 'a'=>'x'], ['a'=>true, 'b'=>51]];
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['a'] && $r['b'] >= 50))), '/';
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['a'] === 'x' && $r['b'] > 49))), '/';
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['a'] === false || $r['b'] < 50))), '/';
            $rows = [[0], [1, 3], [2, 1], [3, 4]];
            foreach ([
                fn($r) => $r[0] && $r[1] > 2,
                fn($r) => $r[0] === 0 || $r[1] < 2,
                fn($r) => $r[0] >= 1 && $r['0'] < 3,
                fn($r) => $r[0] < 1 || $r[0] >= 3,
            ] as $f) echo implode('', array_keys(array_filter($rows, $f))), '/';
            "#,
            "23/2/01/13/02/12/03/",
            7 * 4,
        );
    }

    #[test]
    fn paired_names_resume_at_missing_referenced_and_invalid_rows() {
        check_filter(
            r#"<?php
            $and = fn(array $r): bool => $r['a'] && $r['b'] >= 2;
            $or = fn(array $r): bool => $r['a'] || $r['b'] === 2;
            set_error_handler(function ($level, $message) { echo $message, '/'; });
            $rows = [['a'=>false], [], ['a'=>true, 'b'=>3], ['a'=>true], ['a'=>true, 'b'=>2]];
            unset($rows[1]);
            echo implode('', array_keys(array_filter($rows, $and))), '/';
            $n = 2;
            $rows = [['a'=>true], ['a'=>false, 'b'=>&$n], ['a'=>false, 'b'=>1]];
            echo implode('', array_keys(array_filter($rows, $or))), '/';
            echo implode('', array_keys(array_filter([['a'=>false], ['a'=>&$n, 'b'=>3]], $and))), '/';
            try { array_filter([['a'=>true], 1], $or); }
            catch (TypeError $e) { echo get_class($e); }
            "#,
            "Undefined array key \"b\"/24/01/1/TypeError",
            2 + 1 + 1 + 1,
        );
    }

    #[test]
    fn row_short_circuit_skips_missing_fields_and_resumes_on_references_and_non_arrays() {
        check_filter(
            r#"<?php
            $n = 1;
            $rows = [['k'=>false], ['k'=>true, 0=>1], ['k'=>true, 0=>&$n], ['k'=>true, 0=>2]];
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['k'] && $r[0] === 1))), '/';
            echo implode('', array_keys(array_filter($rows, fn($r) => $r['k'] === false || $r[0] === 2))), '/';
            echo implode('', array_keys(array_filter([['k'=>1], ['k'=>&$n], ['k'=>2]], fn($r) => $r['k'] === 1))), '/';
            try { array_filter([['k'=>1], 1], fn(array $r) => $r['k'] === 1); }
            catch (TypeError $e) { echo 'type'; }
            "#,
            "12/03/01/type",
            // Both short-circuit predicates stop at the third row's reference.
            2 + 2 + 1 + 1,
        );
        let test = FieldTest {
            key: FieldKey::Index(0),
            comparison: Comparison::IdenticalNull(false),
        };
        let mut row = ZArray::new();
        row.push(Zval::Ref(crate::zval::ZRef::new(Zval::Long(1))));
        assert_eq!(test.test(&row), None);
    }

    #[test]
    fn named_filter_resumes_at_the_first_missing_field_after_holes() {
        check_filter(
            r#"<?php
            $rows = [['k'=>1], [], [0, 'k'=>2], [], ['k'=>1]];
            unset($rows[1]);
            set_error_handler(function () { echo 'missing/'; });
            echo implode(',', array_keys(array_filter($rows, fn($r) => $r['k'] === 1)));
            "#,
            "missing/0,4",
            2,
        );
    }

    #[test]
    fn normalized_fields_preserve_short_circuit_and_fallback() {
        let _request = crate::RequestGuard::begin();
        let index = Zval::str("1");
        let padded = Zval::str("01");
        let mut row = ZArray::new();
        row.set(Key::Int(1), Zval::Long(3));
        row.set(Key::Str(ZStr::from("01")), Zval::Long(0));
        let field = FieldTest {
            key: FieldKey::parse(&index).unwrap(),
            comparison: Comparison::Truthy,
        };
        let equal = Comparison::IdenticalInt(3, true);
        assert_eq!(field.test_same(&row, false, &equal), Some(true));
        let fallback = Comparison::OrderedFloat {
            bound: 3.0,
            reversed: false,
            inclusive: false,
        };
        assert_eq!(field.test_same(&row, true, &fallback), Some(true));
        assert_eq!(field.test_same(&row, false, &fallback), None);
        let other = FieldTest {
            key: FieldKey::parse(&padded).unwrap(),
            comparison: Comparison::Truthy,
        };
        assert_eq!(other.test(&row), Some(false));
        row.remove(&Key::Int(1));
        assert_eq!(field.test(&row), None);
    }
}
