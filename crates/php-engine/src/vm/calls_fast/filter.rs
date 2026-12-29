//! Borrow the fields of a row while evaluating a side-effect-free filter.
//! A miss releases all borrows before invoking the original callback.

use super::{Call, Op, OpArray, Opcode, Operand, Vm, ZArray, ZStr, Zval, acc};
use crate::types::mask;
use crate::vm::execute::{scalar_case_matches, slot_is_safe_overwrite};
use crate::vm::ops::pure_truthy;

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
}

enum Comparison<'a> {
    Truthy,
    Identical(&'a Zval, bool),
    Ordered {
        literal: &'a Zval,
        reversed: bool,
        inclusive: bool,
    },
}

impl Comparison<'_> {
    #[inline]
    fn accepts(&self, v: &Zval) -> Option<bool> {
        match *self {
            Self::Truthy if slot_is_safe_overwrite(v) && !v.is_undef() => pure_truthy(v),
            Self::Truthy => None,
            Self::Identical(literal, expected) => {
                scalar_case_matches(v, literal, true).map(|eq| eq == expected)
            }
            Self::Ordered {
                literal,
                reversed,
                inclusive,
            } => {
                let (a, b) = if reversed { (literal, v) } else { (v, literal) };
                match (a, b) {
                    (Zval::Long(x), Zval::Long(y)) => Some(x < y || (inclusive && x == y)),
                    (Zval::Double(x), Zval::Double(y)) => Some(x < y || (inclusive && x == y)),
                    _ => None,
                }
            }
        }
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
        if !matches!(
            cmp.code,
            Opcode::IsSmaller
                | Opcode::IsSmallerOrEqual
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical
        ) || !matches!(cmp.result, Operand::Tmp(_))
        {
            return None;
        }
        let (literal, reversed) = match (cmp.op1, cmp.op2) {
            (v, Operand::Const(i)) if v == read.result => (i, false),
            (Operand::Const(i), v) if v == read.result => (i, true),
            _ => return None,
        };
        let literal = &oa.literals[literal as usize];
        let comparison = match cmp.code {
            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                Comparison::Identical(literal, cmp.code == Opcode::IsIdentical)
            }
            _ => Comparison::Ordered {
                literal,
                reversed,
                inclusive: cmp.code == Opcode::IsSmallerOrEqual,
            },
        };
        Some((Self { key, comparison }, cmp.result))
    }

    #[inline]
    fn test(&self, row: &ZArray, then: Option<(bool, &Comparison<'_>)>) -> Option<bool> {
        let check = |v: &Zval| {
            let first = self.comparison.accepts(v)?;
            match then {
                Some((skip, second)) if first != skip => second.accepts(v),
                _ => Some(first),
            }
        };
        match self.key {
            FieldKey::Index(i) => row.query_int(i, check)?,
            FieldKey::Name(name) => row.query_zstr(name, check)?,
        }
    }
}

struct RowPredicate<'a> {
    first: FieldTest<'a>,
    /// The boolean outcome that skips the second test, and the test itself.
    short_circuit: Option<(bool, FieldTest<'a>)>,
    same_field: bool,
}

impl<'a> RowPredicate<'a> {
    fn parse(oa: &'a OpArray, returns_bool: bool) -> Option<Self> {
        let [recv, body @ .., ret] = &oa.ops[..] else {
            return None;
        };
        if recv.code != Opcode::Recv || recv.result != Operand::Cv(0) || ret.code != Opcode::Return
        {
            return None;
        }
        // A comparison or a short-circuit expression always produces bool.
        // A bare field could require coercion, so keep its verifier in the VM.
        let (body, output) = if returns_bool {
            let [expr @ .., verify] = body else {
                return None;
            };
            if verify.code != Opcode::VerifyReturnType || verify.result != ret.op1 {
                return None;
            }
            (expr, verify.op1)
        } else {
            (body, ret.op1)
        };
        if body.len() <= 2 {
            let (first, result) = FieldTest::parse(oa, body)?;
            return (output == result
                && (!returns_bool || !matches!(first.comparison, Comparison::Truthy)))
            .then_some(Self {
                first,
                short_circuit: None,
                same_field: false,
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
            same_field: first.key == second.key,
            first,
            short_circuit: Some((branch.code == Opcode::JmpNzEx, second)),
        })
    }

    fn test(&self, value: &Zval) -> Option<bool> {
        let Zval::Arr(row) = value else { return None };
        let Some((skip, second)) = &self.short_circuit else {
            return self.first.test(row, None);
        };
        if self.same_field {
            return self.first.test(row, Some((*skip, &second.comparison)));
        }
        let first = self.first.test(row, None)?;
        if first == *skip {
            Some(first)
        } else {
            second.test(row, None)
        }
    }
}

impl Vm<'_> {
    /// The caller has excluded fibers and reference elements. Only the value
    /// parameter may be read. USE_BOTH's extra key is unobservable here.
    /// Return the first unprocessed physical bucket, including holes.
    pub(crate) fn filter_row_prefix(
        &self,
        call: &Call,
        input: &ZArray,
        mode: i64,
        out: &mut ZArray,
    ) -> usize {
        let func = &call.func;
        let Some(oa) = func.op_array() else { return 0 };
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return 0;
        }
        if mode == 2
            || !(3..=9).contains(&oa.ops.len())
            || call.magic_name.is_some()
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
                .is_some_and(|ty| ty.mask != mask::ARRAY || !ty.classes.is_empty())
            || func.params[0].by_ref
            || oa.is_generator
            || !oa.auto_globals.is_empty()
            || !oa.statics.is_empty()
            || self.exiting
            || self.bailout
            || self.abandoning
            || !self.can_omit_prefix_frame()
            || self.frames.len() == self.frames.capacity()
            || !crate::kernel::stack::frame_slots_available(
                oa.num_slots as usize + usize::from(mode == 1),
            )
        {
            return 0;
        }
        let Some(plan) = RowPredicate::parse(oa, func.ret_type.is_some()) else {
            return 0;
        };
        let Some(processed) = input.filter_prefix(out, |value| {
            if !self.can_enter_direct_call() || crate::mem::overflow_pending() {
                return None;
            }
            plan.test(value)
        }) else {
            return input.used();
        };
        // next_valid_entry uses physical positions. Only a partial miss
        // in a table with holes needs to translate the live count.
        if input.len() == input.used() {
            return processed;
        }
        let mut pos = 0;
        for _ in 0..processed {
            pos = input.valid_pos(pos) + 1;
        }
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::Key;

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
        let limit = Zval::Long(3);
        let equal = Comparison::Identical(&limit, true);
        assert_eq!(field.test(&row, Some((false, &equal))), Some(true));
        let fallback = Comparison::Ordered {
            literal: &Zval::Null,
            reversed: false,
            inclusive: false,
        };
        assert_eq!(field.test(&row, Some((true, &fallback))), Some(true));
        assert_eq!(field.test(&row, Some((false, &fallback))), None);
        let other = FieldTest {
            key: FieldKey::parse(&padded).unwrap(),
            comparison: Comparison::Truthy,
        };
        assert_eq!(other.test(&row, None), Some(false));
        row.remove(&Key::Int(1));
        assert_eq!(field.test(&row, None), None);
    }
}
