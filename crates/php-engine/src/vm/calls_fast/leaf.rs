//! Check and evaluate user-function leaves without allocating a frame.

use super::fast_spec::FastBuiltinSpec;
use super::{
    Call, FastBuiltin, FuncBody, FuncRef, MAX_FRAMES, Op, Opcode, Operand, Vm, ZArray, Zval, acc,
    accepts_plain_value_cached, unary_scalar_bound,
};
use crate::array::ArrayHandle;

impl Vm<'_> {
    #[inline(always)]
    fn unary_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        code: Opcode,
        value: &Zval,
        result: Operand,
    ) -> Option<Zval> {
        let param = func.params.first()?;
        if func.params.len() != 1
            || param.by_ref
            || param.default.is_some()
            || param.variadic
            || !matches!(value, Zval::Long(_))
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let value = crate::vm::ops::plain_numeric_result(code, value, value)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    #[inline(always)]
    fn conditional_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        plan: crate::opcode::LeafPlan,
        literals: &[Zval],
        value: &Zval,
        result: Operand,
    ) -> Option<Zval> {
        let crate::opcode::LeafPlan::ConditionalNumeric {
            compare,
            compare_literal,
            then_code,
            then_literal,
            else_code,
            else_literal,
        } = plan
        else {
            return None;
        };
        let param = func.params.first()?;
        if func.params.len() != 1
            || param.by_ref
            || param.default.is_some()
            || param.variadic
            || !matches!(value, Zval::Long(_))
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let Zval::Long(input) = value else {
            return None;
        };
        let Zval::Long(bound) = literals.get(compare_literal as usize)? else {
            return None;
        };
        let take_then = match compare {
            Opcode::IsSmaller => input < bound,
            Opcode::IsSmallerOrEqual => input <= bound,
            _ => return None,
        };
        let (code, literal) = if take_then {
            (then_code, then_literal)
        } else {
            (else_code, else_literal)
        };
        let rhs = literals.get(literal as usize)?;
        let value = crate::vm::ops::plain_numeric_result(code, value, rhs)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    #[inline(always)]
    fn composed_unary_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        outer_oa: &crate::opcode::OpArrayRef,
        plan: crate::opcode::LeafPlan,
        value: &Zval,
        result: Operand,
    ) -> Option<Zval> {
        let crate::opcode::LeafPlan::ComposedUnaryNumeric {
            call_ip,
            code,
            literal,
        } = plan
        else {
            return None;
        };
        let param = func.params.first()?;
        if func.params.len() != 1
            || param.by_ref
            || param.default.is_some()
            || param.variadic
            || !matches!(value, Zval::Long(_))
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let inner = outer_oa.cached_function(call_ip as usize)?;
        if inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return None;
        }
        let FuncBody::User(inner_oa) = &inner.body else {
            return None;
        };
        if !inner_oa.auto_globals.is_empty() || inner.is_variadic() {
            return None;
        }
        let crate::opcode::LeafPlan::UnaryNumeric { code: inner_code } = inner_oa.leaf_plan()
        else {
            return None;
        };
        let value =
            self.unary_numeric_leaf_value(fi, &inner, inner_code, value, Operand::Unused)?;
        let rhs = outer_oa.literals.get(literal as usize)?;
        let value = crate::vm::ops::plain_numeric_result(code, &value, rhs)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    #[inline(always)]
    fn composed_chain_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        outer_oa: &crate::opcode::OpArrayRef,
        plan: crate::opcode::LeafPlan,
        sends: &[Op],
        result: Operand,
    ) -> Option<Zval> {
        let crate::opcode::LeafPlan::ComposedChainNumeric {
            call_ip,
            inner_literal,
            code,
            literal,
        } = plan
        else {
            return None;
        };
        if sends.len() != 2
            || func.params.len() != 2
            || func.params.iter().any(|param| {
                param.by_ref || param.default.is_some() || param.variadic || param.ty.is_some()
            })
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let frame = &self.frames[fi];
        let value = |send: &Op| -> Option<&Zval> {
            match send.op1 {
                Operand::Cv(i) => Some(&frame.slots[i as usize]),
                Operand::Const(i) => Some(&frame.oa()?.literals[i as usize]),
                _ => None,
            }
        };
        let left = value(&sends[0])?;
        let right = value(&sends[1])?;
        if !matches!(left, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_))
            || !matches!(right, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_))
        {
            return None;
        }
        let inner = outer_oa.cached_function(call_ip as usize)?;
        if inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return None;
        }
        let FuncBody::User(inner_oa) = &inner.body else {
            return None;
        };
        if !inner_oa.auto_globals.is_empty() || inner.is_variadic() {
            return None;
        }
        let crate::opcode::LeafPlan::LocalChainNumeric { first, second } = inner_oa.leaf_plan()
        else {
            return None;
        };
        if inner.params.len() != 3
            || inner.params.iter().any(|param| {
                param.by_ref || param.default.is_some() || param.variadic || param.ty.is_some()
            })
        {
            return None;
        }
        self.check_leaf_frame(fi, &inner, Operand::Unused)?;
        let third = outer_oa.literals.get(inner_literal as usize)?;
        if !matches!(third, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
            return None;
        }
        let mut value = crate::vm::ops::plain_numeric_result(first, left, right)?;
        value = crate::vm::ops::plain_numeric_result(second, &value, third)?;
        if inner
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        let rhs = outer_oa.literals.get(literal as usize)?;
        let value = crate::vm::ops::plain_numeric_result(code, &value, rhs)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    /// Validate the wrapper and the live namespace resolution before borrowing
    /// any input. The transform's INIT immediately follows its single RECV.
    fn check_string_transform(
        &self,
        fi: usize,
        func: &FuncRef,
        result: Operand,
        builtin: FastBuiltin,
        input: crate::zval::Ty,
    ) -> Option<()> {
        if !Self::accepts_transform_input(func, input) {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let inner = func.op_array()?.cached_function(1)?;
        (FastBuiltinSpec::checked_id(self, &inner, 1) == Some(builtin)).then_some(())
    }

    fn transform_string(&self, builtin: FastBuiltin, value: &Zval) -> Option<Zval> {
        let Zval::Str(s) = value else { return None };
        if !crate::mem::has_string_result_headroom(unary_scalar_bound(builtin, s.len())?) {
            return None;
        }
        let value = self.eval_fast_fused_builtin(builtin, &[value])?;
        self.guard_builtin_oom(value)
    }

    /// A missing key, reference or non-string must execute the original
    /// read and SEND so diagnostics and conversions retain their frames.
    pub(in crate::vm) fn string_transform_leaf(
        &self,
        fi: usize,
        func: &FuncRef,
        result: Operand,
        key: Option<u32>,
        builtin: FastBuiltin,
        value: &Zval,
    ) -> Option<Zval> {
        match (key, value) {
            (None, Zval::Str(_)) => {
                self.check_string_transform(fi, func, result, builtin, value.ty())?;
                self.transform_string(builtin, value)
            }
            // Leave shared rows to the frameless JIT. For a temporary with
            // just the selected string there are no other owners to retire.
            (Some(key), Zval::Arr(array))
                if ArrayHandle::strong_count(array) == 1 && array.len() == 1 =>
            {
                self.check_string_transform(fi, func, result, builtin, value.ty())?;
                let key = func.op_array()?.literals.get(key as usize)?;
                crate::vm::execute::query_plain_dimension(array, key, |v| {
                    self.transform_string(builtin, v)
                })??
            }
            _ => None,
        }
    }

    /// Process only the non-reentrant prefix of a dense map. The callback
    /// cannot change resolution or observe borrowed strings in this loop.
    /// Resume at the first unprocessed row after releasing the table borrow.
    pub(crate) fn map_string_prefix(&self, call: &Call, input: &ZArray, out: &mut ZArray) -> usize {
        let func = &call.func;
        let Some(oa) = func.op_array() else { return 0 };
        let crate::opcode::LeafPlan::StringUnaryTransform { key: None, builtin } = oa.leaf_plan()
        else {
            return 0;
        };
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return 0;
        }
        if call.this.is_some()
            || call.magic_name.is_some()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::FAKE_CLOSURE)
                != 0
            || !oa.statics.is_empty()
            || self.exiting
            || self.bailout
            || self.abandoning
            || self
                .check_string_transform(
                    self.frames.len() - 1,
                    func,
                    Operand::Unused,
                    builtin,
                    crate::zval::Ty::String,
                )
                .is_none()
        {
            return 0;
        }
        debug_assert!(out.is_empty());
        let _ = input.try_for_each_entry(|_, v| {
            if !self.can_enter_direct_call() || crate::mem::overflow_pending() {
                return Err(());
            }
            out.push(self.transform_string(builtin, v).ok_or(())?);
            Ok(())
        });
        out.len()
    }

    /// Both callers validated the positional sends and the plan's arity.
    #[inline(always)]
    pub(super) fn try_value_leaf(
        &self,
        fi: usize,
        func: &FuncRef,
        sends: &[Op],
        result: Operand,
    ) -> Option<Zval> {
        use crate::types::mask;

        if func.params.len() != sends.len() {
            return None;
        }
        let plan = func.op_array()?.leaf_plan();
        if matches!(plan, crate::opcode::LeafPlan::ComposedChainNumeric { .. }) {
            return self.composed_chain_numeric_leaf_value(
                fi,
                func,
                func.op_array()?,
                plan,
                sends,
                result,
            );
        }
        if plan == crate::opcode::LeafPlan::StringLength {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            let Zval::Str(string) = value else {
                return None;
            };
            if func.params[0]
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
                || func
                    .ret_type
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(crate::zval::Ty::Long))
            {
                return None;
            }
            return Some(Zval::Long(string.len() as i64));
        }
        if let crate::opcode::LeafPlan::StringOrd { call_ip } = plan {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let oa = func.op_array()?;
            let inner = oa.cached_function(call_ip as usize)?;
            if FastBuiltinSpec::checked_id(self, &inner, 1) != Some(crate::func::FastBuiltin::Ord) {
                return None;
            }
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            let Zval::Str(string) = value else {
                return None;
            };
            if string.len() != 1
                || func.params[0]
                    .ty
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            let value = Zval::Long(string.as_bytes()[0] as i64);
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            return Some(value);
        }
        if let crate::opcode::LeafPlan::StringUnaryTransform { key, builtin } = plan {
            let [send] = sends else { return None };
            let frame = &self.frames[fi];
            let value = match send.op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            return self.string_transform_leaf(fi, func, result, key, builtin, value);
        }
        if let crate::opcode::LeafPlan::StringSubstring { call_ip, args } = plan {
            let count = args as usize;
            if sends.len() != count
                || func.params.len() != count
                || func
                    .params
                    .iter()
                    .any(|param| param.by_ref || param.default.is_some() || param.variadic)
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let oa = func.op_array()?;
            let inner = oa.cached_function(call_ip as usize)?;
            if FastBuiltinSpec::checked_id(self, &inner, count)
                != Some(crate::func::FastBuiltin::Substr)
            {
                return None;
            }
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa()?.literals[i as usize]),
                    _ => None,
                }
            };
            let first = value(&sends[0])?;
            let second = value(&sends[1])?;
            let third = (count == 3).then(|| value(&sends[2])).flatten();
            if !matches!(first, Zval::Str(_))
                || !matches!(second, Zval::Long(_))
                || (count == 3 && !matches!(third, Some(Zval::Long(_) | Zval::Null)))
            {
                return None;
            }
            let null = Zval::Null;
            let values = [first, second, third.unwrap_or(&null)];
            if func
                .params
                .iter()
                .zip(&values[..count])
                .any(|(param, value)| {
                    param
                        .ty
                        .as_ref()
                        .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
                })
            {
                return None;
            }
            let value =
                self.eval_fast_fused_builtin(crate::func::FastBuiltin::Substr, &values[..count])?;
            let value = self.guard_builtin_oom(value)?;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            return Some(value);
        }
        if let crate::opcode::LeafPlan::StringBinaryQuery { call_ip, builtin } = plan {
            if sends.len() != 2
                || func.params.len() != 2
                || func
                    .params
                    .iter()
                    .any(|param| param.by_ref || param.default.is_some() || param.variadic)
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let oa = func.op_array()?;
            let inner = oa.cached_function(call_ip as usize)?;
            if FastBuiltinSpec::checked_id(self, &inner, 2) != Some(builtin) {
                return None;
            }
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa()?.literals[i as usize]),
                    _ => None,
                }
            };
            let left = value(&sends[0])?;
            let right = value(&sends[1])?;
            if !matches!(left, Zval::Str(_)) || !matches!(right, Zval::Str(_)) {
                return None;
            }
            if func.params.iter().zip([left, right]).any(|(param, value)| {
                param
                    .ty
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            }) {
                return None;
            }
            let value = self.eval_fast_fused_builtin(builtin, &[left, right])?;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            return Some(value);
        }
        if matches!(plan, crate::opcode::LeafPlan::CountReturn { .. }) {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            let Zval::Arr(array) = value else {
                return None;
            };
            if func.params[0]
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
                || func
                    .ret_type
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(crate::zval::Ty::Long))
            {
                return None;
            }
            return Some(Zval::Long(array.len() as i64));
        }
        if let crate::opcode::LeafPlan::TypePredicate { mask } = plan {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            if value.is_undef()
                || value.is_ref()
                || func.params[0]
                    .ty
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            let accepted = crate::vm::typecheck::plain_type_mask(value) & mask != 0;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(crate::zval::Ty::True))
            {
                return None;
            }
            return Some(Zval::Bool(accepted));
        }
        if let crate::opcode::LeafPlan::NumericChain { code, args } = plan {
            if sends.len() != args as usize
                || func.params.iter().any(|param| {
                    param.by_ref || param.default.is_some() || param.variadic || param.ty.is_some()
                })
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa()?.literals[i as usize]),
                    _ => None,
                }
            };
            let first = value(&sends[0])?;
            if !matches!(first, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
                return None;
            }
            let mut accumulated = first.clone();
            for send in &sends[1..] {
                let rhs = value(send)?;
                if !matches!(rhs, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
                    return None;
                }
                accumulated = crate::vm::ops::plain_numeric_result(code, &accumulated, rhs)?;
            }
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(accumulated.ty()))
            {
                return None;
            }
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.binary_numeric_returns);
            return Some(accumulated);
        }
        if let crate::opcode::LeafPlan::LocalChainNumeric { first, second } = plan {
            if sends.len() != 3
                || func
                    .params
                    .iter()
                    .any(|param| param.by_ref || param.default.is_some() || param.variadic)
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa()?.literals[i as usize]),
                    _ => None,
                }
            };
            let (left, middle, right) = (value(&sends[0])?, value(&sends[1])?, value(&sends[2])?);
            if !matches!(
                (left, middle, right),
                (
                    Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
                    Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
                    Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)
                )
            ) {
                return None;
            }
            let value = crate::vm::ops::plain_numeric_result(first, left, middle)?;
            let value = crate::vm::ops::plain_numeric_result(second, &value, right)?;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.binary_numeric_returns);
            return Some(value);
        }
        if let crate::opcode::LeafPlan::BinaryNumeric { code }
        | crate::opcode::LeafPlan::LocalBinaryNumeric { code } = plan
        {
            if sends.len() != 2 || !func.accepts_plain_binary_leaf() {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa()?.literals[i as usize]),
                    _ => None,
                }
            };
            let (left, right) = (value(&sends[0])?, value(&sends[1])?);
            let (
                Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
                Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
            ) = (left, right)
            else {
                return None;
            };
            let value = crate::vm::ops::plain_numeric_result(code, left, right)?;
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.binary_numeric_returns);
            return Some(value);
        }
        if let crate::opcode::LeafPlan::UnaryNumeric { code } = plan {
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            return self.unary_numeric_leaf_value(fi, func, code, value, result);
        }
        if matches!(plan, crate::opcode::LeafPlan::ConditionalNumeric { .. }) {
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa()?.literals[i as usize],
                _ => return None,
            };
            return self.conditional_numeric_leaf_value(
                fi,
                func,
                plan,
                &frame.oa()?.literals,
                value,
                result,
            );
        }
        if plan != crate::opcode::LeafPlan::ReturnArgument {
            return self.array_predicate(fi, func, sends, result);
        }

        let frame = &self.frames[fi];
        let value = match sends[0].op1 {
            Operand::Cv(n) => &frame.slots[n as usize],
            Operand::Const(n) => &frame.oa()?.literals[n as usize],
            _ => return None,
        };
        let kind = crate::vm::typecheck::plain_type_mask(value);
        let plain =
            mask::NULL | mask::BOOL | mask::LONG | mask::DOUBLE | mask::STRING | mask::ARRAY;
        if value.is_undef() || kind & plain == 0 {
            return None;
        }
        let input = func.params[0].ty.as_ref().map_or(plain, |ty| ty.mask);
        let output = func.ret_type.as_ref().map_or(plain, |ty| ty.mask);
        if input & output & kind == 0 {
            match value {
                // RECV and VERIFY_RETURN_TYPE can each widen an integer,
                // even in strict mode. A widened argument stays a float.
                Zval::Long(n)
                    if input & (mask::LONG | mask::DOUBLE) != 0 && output & mask::DOUBLE != 0 =>
                {
                    self.check_leaf_frame(fi, func, result)?;
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.widened_returns);
                    return Some(Zval::Double(*n as f64));
                }
                Zval::Str(s) => {
                    // The caller controls RECV strictness. The callee controls
                    // RETURN strictness. Never speculate on a callable check
                    // or on a floating conversion that could issue a warning.
                    let accepts = if input & mask::STRING == 0 {
                        input & !mask::NULL == mask::LONG
                            && output & mask::LONG != 0
                            && !frame.oa()?.strict_types
                    } else {
                        output & !mask::NULL == mask::LONG && !func.op_array()?.strict_types
                    };
                    if !accepts {
                        return None;
                    }
                    // Match parse_arg_long_weak's integer range and precision
                    // tests. In particular i64::MAX rounds up when cast to f64.
                    use crate::vm::ops::{Num, fits_long, is_numeric_str};
                    let n = match is_numeric_str(s, false)?.num {
                        Num::Long(n) => n,
                        Num::Double(d) if fits_long(d) && (d as i64) as f64 == d => d as i64,
                        Num::Double(_) => return None,
                    };
                    self.check_leaf_frame(fi, func, result)?;
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.integer_string_returns);
                    return Some(Zval::Long(n));
                }
                _ => return None,
            }
        }
        self.check_leaf_frame(fi, func, result)?;
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.argument_returns);
        Some(value.clone())
    }

    fn array_predicate(
        &self,
        fi: usize,
        func: &FuncRef,
        sends: &[Op],
        result: Operand,
    ) -> Option<Zval> {
        self.check_leaf_frame(fi, func, result)?;
        let oa = func.op_array()?;
        if let crate::opcode::LeafPlan::ArrayPredicate {
            namespace_fallback: true,
        } = oa.leaf_plan()
        {
            // The first invocation must resolve the call normally. A shadow,
            // expired binding or custom implementation needs the real frame.
            let predicate = oa.cached_function(1)?;
            if self.frames.len() + 1 >= MAX_FRAMES
                || FastBuiltinSpec::checked_id(self, &predicate, 1) != Some(FastBuiltin::IsArray)
            {
                return None;
            }
        }
        let frame = &self.frames[fi];
        let arg = |i: usize| {
            let value = match sends[i].op1 {
                Operand::Cv(n) => &frame.slots[n as usize],
                Operand::Const(n) => &frame.oa()?.literals[n as usize],
                _ => return None,
            };
            if !matches!(
                value,
                Zval::Arr(_) | Zval::Long(_) | Zval::Str(_) | Zval::Bool(_)
            ) {
                return None;
            }
            func.params[i]
                .ty
                .as_ref()
                .is_none_or(|ty| accepts_plain_value_cached(ty, value, None))
                .then_some(value)
        };
        let array @ Zval::Arr(_) = arg(0)? else {
            return None;
        };
        let found = match sends.len() {
            1 => true,
            2 => crate::vm::execute::array_key_exists_fast(array, arg(1)?)?,
            _ => return None,
        };
        let value = Zval::Bool(found);
        if let Some(ty) = &func.ret_type
            && !accepts_plain_value_cached(ty, &value, None)
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count_select(
            sends.len() == 1,
            |c| &c.array_predicates,
            |c| &c.array_key_predicates,
        );
        Some(value)
    }

    /// As for try_value_leaf, both callers have validated the sends.
    pub(super) fn array_key_prefix(
        &self,
        fi: usize,
        func: &FuncRef,
        sends: &[Op],
        missing: Option<&Zval>,
    ) -> Option<Zval> {
        let [array, key] = sends else { return None };
        let frame = &self.frames[fi];
        if func.params.len() != 2
            || func.returns_ref()
            || func.ret_type.is_some()
            || func.params.iter().any(|p| p.ty.is_some())
            || !self.can_omit_prefix_frame()
        {
            return None;
        }
        let value = |send: &Op| match send.op1 {
            Operand::Cv(i) => &frame.slots[i as usize],
            Operand::Const(i) => &frame.oa().unwrap().literals[i as usize],
            _ => unreachable!(),
        };
        let Zval::Arr(container) = value(array) else {
            return None;
        };
        // Keep conversion, reference reads and complex owners on the
        // original path. A present null is a hit, unlike isset().
        match crate::vm::execute::query_plain_dimension(container, value(key), |v| {
            crate::vm::execute::slot_is_safe_overwrite(v).then(|| v.clone())
        })? {
            Some(hit) => {
                #[cfg(feature = "vm-profile")]
                if hit.is_some() {
                    crate::vm_profile::count(|c| &c.array_prefix_hits);
                }
                hit
            }
            None => {
                #[cfg(feature = "vm-profile")]
                if missing.is_some() {
                    crate::vm_profile::count(|c| &c.array_prefix_defaults);
                }
                missing.cloned()
            }
        }
    }

    /// A pure scalar expression has already filled a pending positional
    /// argument. Omit only the user frame, keeping the ordinary expression
    /// and SEND side effects intact.
    pub(in crate::vm) fn try_pending_pure_numeric_leaf(&mut self, fi: usize, op: &Op) -> bool {
        let Some(call_ip) = self.frames[fi].ip.checked_sub(1).map(|ip| ip as usize) else {
            return false;
        };
        let Some(oa) = self.frames[fi].oa() else {
            return false;
        };
        if call_ip < 3 || oa.ops[call_ip - 3].ext != crate::opcode::FUSE_PURE_NUMERIC_CALL {
            return false;
        }
        let Some(call) = self.frames[fi].calls.last() else {
            return false;
        };
        if call.has_named
            || call.named.is_some()
            || call.magic_name.is_some()
            || call.this.is_some()
            || call.closure.is_some()
            || call.is_ctor
            || call.dynamic
            || call.extra_named
            || call.args.len() != 1
            || call.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
        {
            return false;
        }
        let FuncBody::User(callee_oa) = &call.func.body else {
            return false;
        };
        if !callee_oa.auto_globals.is_empty() || call.func.is_variadic() {
            return false;
        }
        let plan = callee_oa.leaf_plan();
        if !matches!(
            plan,
            crate::opcode::LeafPlan::UnaryNumeric { .. }
                | crate::opcode::LeafPlan::ConditionalNumeric { .. }
                | crate::opcode::LeafPlan::ComposedUnaryNumeric { .. }
        ) {
            return false;
        }
        let Some(argument) = call.args.first() else {
            return false;
        };
        let value = match plan {
            crate::opcode::LeafPlan::UnaryNumeric { code } => {
                self.unary_numeric_leaf_value(fi, &call.func, code, argument, op.result)
            }
            crate::opcode::LeafPlan::ConditionalNumeric { .. } => self
                .conditional_numeric_leaf_value(
                    fi,
                    &call.func,
                    plan,
                    &callee_oa.literals,
                    argument,
                    op.result,
                ),
            crate::opcode::LeafPlan::ComposedUnaryNumeric { .. } => self
                .composed_unary_numeric_leaf_value(
                    fi, &call.func, callee_oa, plan, argument, op.result,
                ),
            _ => None,
        };
        let Some(value) = value else {
            return false;
        };
        self.frames[fi].calls.pop();
        self.finish_direct_result(fi, call_ip, op, value);
        true
    }
}
