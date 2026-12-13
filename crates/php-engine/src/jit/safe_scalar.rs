//! Checked execution for compiled scalar PHP leaf functions and loops.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use super::{
    JIT_POLL_INTERVAL, JitCtx, JitIterBuf, MAX_JIT_SLOTS, ScalarTy, ValTy,
    analyze::{
        AssocAccess, BuiltinArg, BuiltinIntrinsicKind, BuiltinIntrinsicSite, FuncPlan,
        InlinedFuncSite, InlinedMethodSite, LoopPlan, PropAccess, SelfCallSite,
    },
    array_owner, helpers, object_owner, safe_string, string_owner, string_summary,
};
use crate::compile::expr::{CAST_DOUBLE, CAST_STRING};
use crate::opcode::{OpArray, Opcode, Operand};
use crate::vm::paths::opcode_from_ext;

#[cfg(any(
    all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[path = "native.rs"]
mod native;

const INTEGER: ValTy = ValTy::Scalar(ScalarTy::Int);
const FLOAT: ValTy = ValTy::Scalar(ScalarTy::Float);
const BOOLEAN: ValTy = ValTy::Scalar(ScalarTy::Bool);

#[derive(Clone, Copy)]
enum Word {
    Slot(usize),
    WidenIntSlot(usize),
    Literal(i64),
    StringLiteral(u32),
}

impl Word {
    fn from_operand(oa: &OpArray, slots: Slots<'_>, operand: Operand, ty: ValTy) -> Option<Self> {
        let (word, actual) = Self::typed(oa, slots, operand)?;
        (actual == ty).then_some(word)
    }

    fn typed(oa: &OpArray, slots: Slots<'_>, operand: Operand) -> Option<(Self, ValTy)> {
        if let Operand::Const(index) = operand {
            let literal = oa.literals.get(index as usize)?;
            if let crate::zval::Zval::Str(value) = literal {
                let word = if slots.summary_strings {
                    Self::Literal(string_summary::encode(value.as_bytes(), 1)?)
                } else {
                    Self::StringLiteral(index)
                };
                return Some((word, ValTy::Str));
            }
            let ty = ScalarTy::from_zval(literal)?;
            return Some((Self::Literal(ty.encode_zval(literal)?), ValTy::Scalar(ty)));
        }
        let (index, ty) = slots.typed(operand)?;
        Some((Self::Slot(index), ty))
    }

    #[inline(always)]
    fn read(self, slots: &[i64; MAX_JIT_SLOTS]) -> i64 {
        match self {
            Self::Slot(index) => slots[index],
            Self::WidenIntSlot(index) => (slots[index] as f64).to_bits() as i64,
            Self::Literal(value) => value,
            Self::StringLiteral(index) => helpers::phprs_jit_lit_str_word(index),
        }
    }
}

#[derive(Clone, Copy)]
struct Slots<'a> {
    types: &'a [(u32, ValTy)],
    index: &'a HashMap<u32, usize>,
    builtins: &'a [BuiltinIntrinsicSite],
    inlined: &'a [InlinedFuncSite],
    methods: &'a [InlinedMethodSite],
    self_calls: &'a [SelfCallSite],
    assoc_accesses: &'a HashMap<usize, AssocAccess>,
    prop_accesses: &'a HashMap<usize, PropAccess>,
    fe_iter_index: &'a HashMap<u32, usize>,
    str_buf_index: &'a HashMap<u32, usize>,
    str_buf_offset: usize,
    summary_strings: bool,
}

impl Slots<'_> {
    fn can_summarize_strings(self, oa: &OpArray, reachable: &[usize]) -> bool {
        self.str_buf_index.is_empty()
            && self.assoc_accesses.is_empty()
            && self.inlined.is_empty()
            && self
                .builtins
                .iter()
                .all(|site| safe_string::query_arity(site.kind) != Some(2))
            && reachable.iter().all(|&ip| {
                let op = &oa.ops[ip];
                if matches!(op.code, Opcode::Recv | Opcode::RecvInit) {
                    return true;
                }
                let is_string = |operand| {
                    Word::typed(oa, self, operand).is_some_and(|(_, ty)| ty == ValTy::Str)
                };
                !is_string(op.result)
                    && !(matches!(op.code, Opcode::Assign | Opcode::AssignOp) && is_string(op.op1))
                    && !(op.code == Opcode::ArrayKeyExists && is_string(op.op1))
                    && !(matches!(op.code, Opcode::IsIdentical | Opcode::IsNotIdentical)
                        && is_string(op.op1)
                        && is_string(op.op2))
            })
    }

    fn uses_string_owners(self, oa: &OpArray, reachable: &[usize]) -> bool {
        !self.summary_strings
            && (self.types.iter().any(|&(_, ty)| ty == ValTy::Str)
                || self
                    .builtins
                    .iter()
                    .any(|site| safe_string::query_arity(site.kind).is_some())
                || super::analyze::reads_string_literals(oa, reachable))
    }

    fn find(self, operand: Operand, ty: ValTy) -> Option<usize> {
        let (index, actual) = self.typed(operand)?;
        (actual == ty).then_some(index)
    }

    fn typed(self, operand: Operand) -> Option<(usize, ValTy)> {
        let (Operand::Cv(php_slot) | Operand::Tmp(php_slot)) = operand else {
            return None;
        };
        let &index = self.index.get(&php_slot)?;
        let &(expected, ty) = self.types.get(index)?;
        (index < MAX_JIT_SLOTS && expected == php_slot).then_some((index, ty))
    }
}

#[derive(Clone, Copy)]
enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Remainder,
    ShiftLeft,
    ShiftRight,
    BitAnd,
    BitOr,
    BitXor,
    Float {
        operator: FloatArithmetic,
        left: FloatInput,
        right: FloatInput,
    },
}

impl Arithmetic {
    fn from_opcode(opcode: Opcode, left: ValTy, right: ValTy, result: ValTy) -> Option<Self> {
        if result == FLOAT && (left == FLOAT || right == FLOAT) {
            let operator = match opcode {
                Opcode::Add => FloatArithmetic::Add,
                Opcode::Sub => FloatArithmetic::Subtract,
                Opcode::Mul => FloatArithmetic::Multiply,
                Opcode::Div => FloatArithmetic::Divide,
                _ => return None,
            };
            return Some(Self::Float {
                operator,
                left: FloatInput::for_type(left)?,
                right: FloatInput::for_type(right)?,
            });
        }
        if (left, right, result) != (INTEGER, INTEGER, INTEGER) {
            return None;
        }
        match opcode {
            Opcode::Add => Some(Self::Add),
            Opcode::Sub => Some(Self::Subtract),
            Opcode::Mul => Some(Self::Multiply),
            Opcode::Mod => Some(Self::Remainder),
            Opcode::Sl => Some(Self::ShiftLeft),
            Opcode::Sr => Some(Self::ShiftRight),
            Opcode::BwAnd => Some(Self::BitAnd),
            Opcode::BwOr => Some(Self::BitOr),
            Opcode::BwXor => Some(Self::BitXor),
            _ => None,
        }
    }

    fn can_deopt(self) -> bool {
        // Native floating-point operations replay in the VM when they produce
        // a NaN. Keep the initialized-slot mask at each potential exit.
        matches!(
            self,
            Self::Add
                | Self::Subtract
                | Self::Multiply
                | Self::Remainder
                | Self::ShiftLeft
                | Self::ShiftRight
                | Self::Float { .. }
        )
    }

    fn apply(self, left: i64, right: i64) -> Option<i64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
            Self::Remainder if right == -1 => Some(0),
            Self::Remainder => left.checked_rem(right),
            Self::ShiftLeft | Self::ShiftRight => {
                let count = u64::try_from(right).ok()?;
                if count >= u64::from(i64::BITS) {
                    return Some(if matches!(self, Self::ShiftRight) && left < 0 {
                        -1
                    } else {
                        0
                    });
                }
                if matches!(self, Self::ShiftLeft) {
                    Some(left << count)
                } else {
                    Some(left >> count)
                }
            }
            Self::BitAnd => Some(left & right),
            Self::BitOr => Some(left | right),
            Self::BitXor => Some(left ^ right),
            Self::Float {
                operator,
                left: lhs,
                right: rhs,
            } => operator.apply(lhs.decode(left), rhs.decode(right)),
        }
    }
}

#[derive(Clone, Copy)]
enum FloatInput {
    Bits,
    Integer,
}

impl FloatInput {
    fn for_type(ty: ValTy) -> Option<Self> {
        match ty {
            FLOAT => Some(Self::Bits),
            INTEGER => Some(Self::Integer),
            _ => None,
        }
    }

    fn decode(self, word: i64) -> f64 {
        match self {
            Self::Bits => f64::from_bits(word as u64),
            Self::Integer => word as f64,
        }
    }
}

#[derive(Clone, Copy)]
enum FloatArithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
}

impl FloatArithmetic {
    fn apply(self, left: f64, right: f64) -> Option<i64> {
        let value = match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
            Self::Multiply => left * right,
            Self::Divide if right != 0.0 => left / right,
            Self::Divide => return None,
        };
        Some(value.to_bits() as i64)
    }
}

#[derive(Clone, Copy)]
enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    ThreeWay,
}

impl Comparison {
    fn apply(self, left: i64, right: i64) -> i64 {
        match self {
            Self::Equal => i64::from(left == right),
            Self::NotEqual => i64::from(left != right),
            Self::Less => i64::from(left < right),
            Self::LessOrEqual => i64::from(left <= right),
            Self::ThreeWay => left.cmp(&right) as i64,
        }
    }

    fn apply_float(self, left: f64, right: f64) -> i64 {
        match self {
            Self::Equal => i64::from(left == right),
            Self::NotEqual => i64::from(left != right),
            Self::Less => i64::from(left < right),
            Self::LessOrEqual => i64::from(left <= right),
            Self::ThreeWay if left == right => 0,
            Self::ThreeWay if left < right => -1,
            Self::ThreeWay => 1,
        }
    }
}

#[derive(Clone, Copy)]
enum Builtin {
    AbsInt(Word),
    IntDiv(Word, Word),
    IntMinMax {
        left: Word,
        right: Word,
        minimum: bool,
    },
    FloatPair {
        kind: BuiltinIntrinsicKind,
        left: (Word, FloatInput),
        right: (Word, FloatInput),
    },
    Float {
        kind: BuiltinIntrinsicKind,
        argument: Word,
        encoding: FloatInput,
    },
    String {
        kind: BuiltinIntrinsicKind,
        first: Word,
        second: Option<Word>,
        summary: bool,
    },
}

impl Builtin {
    fn compile(oa: &OpArray, slots: Slots<'_>, site: &BuiltinIntrinsicSite) -> Option<Self> {
        let read = |&(ip, arg, ty): &(usize, BuiltinArg, ValTy)| {
            let BuiltinArg::Direct(arg) = arg else {
                return None;
            };
            let send = oa.ops.get(ip)?;
            if send.op1 != arg
                || !matches!(
                    send.code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                )
                || !send.op2.is_unused()
            {
                return None;
            }
            Some((Word::from_operand(oa, slots, arg, ty)?, ty))
        };
        use BuiltinIntrinsicKind::*;
        match (site.kind, site.arg_ops.as_slice()) {
            (Strlen | Ord, [first]) => {
                let (first, ValTy::Str) = read(first)? else {
                    return None;
                };
                Some(Self::String {
                    kind: site.kind,
                    first,
                    second: None,
                    summary: slots.summary_strings,
                })
            }
            (StrStartsWith | StrEndsWith | StrContains | Strcmp, [first, second]) => {
                let (first, ValTy::Str) = read(first)? else {
                    return None;
                };
                let (second, ValTy::Str) = read(second)? else {
                    return None;
                };
                Some(Self::String {
                    kind: site.kind,
                    first,
                    second: Some(second),
                    summary: false,
                })
            }
            (Intdiv, [left, right]) => {
                let (left, INTEGER) = read(left)? else {
                    return None;
                };
                let (right, INTEGER) = read(right)? else {
                    return None;
                };
                Some(Self::IntDiv(left, right))
            }
            (Min | Max | Fmod, [left, right]) => {
                let (left, left_ty) = read(left)?;
                let (right, right_ty) = read(right)?;
                if site.kind != Fmod && left_ty == INTEGER && right_ty == INTEGER {
                    return Some(Self::IntMinMax {
                        left,
                        right,
                        minimum: site.kind == Min,
                    });
                }
                Some(Self::FloatPair {
                    kind: site.kind,
                    left: (left, FloatInput::for_type(left_ty)?),
                    right: (right, FloatInput::for_type(right_ty)?),
                })
            }
            (
                Abs | Sqrt | Floor | Ceil | Sin | Cos | Exp | Log | IsNan | IsFinite | IsInfinite,
                [argument],
            ) => {
                let (argument, ty) = read(argument)?;
                if site.kind == Abs && ty == INTEGER {
                    return Some(Self::AbsInt(argument));
                }
                Some(Self::Float {
                    kind: site.kind,
                    argument,
                    encoding: FloatInput::for_type(ty)?,
                })
            }
            _ => None,
        }
    }

    fn can_deopt(self) -> bool {
        matches!(
            self,
            Self::AbsInt(_)
                | Self::IntDiv(..)
                | Self::String { .. }
                | Self::FloatPair {
                    kind: BuiltinIntrinsicKind::Min | BuiltinIntrinsicKind::Max,
                    ..
                }
                | Self::Float {
                    kind: BuiltinIntrinsicKind::Sqrt
                        | BuiltinIntrinsicKind::Floor
                        | BuiltinIntrinsicKind::Ceil,
                    ..
                }
        )
    }

    fn execute(self, slots: &[i64; MAX_JIT_SLOTS]) -> Option<i64> {
        use BuiltinIntrinsicKind::*;
        match self {
            Self::AbsInt(value) => value.read(slots).checked_abs(),
            Self::IntDiv(left, right) => left.read(slots).checked_div(right.read(slots)),
            Self::IntMinMax {
                left,
                right,
                minimum,
            } => {
                let left = left.read(slots);
                let right = right.read(slots);
                Some(if minimum {
                    left.min(right)
                } else {
                    left.max(right)
                })
            }
            Self::FloatPair {
                kind,
                left: (left, left_encoding),
                right: (right, right_encoding),
            } => {
                let left = left_encoding.decode(left.read(slots));
                let right = right_encoding.decode(right.read(slots));
                let value = match kind {
                    Fmod => left % right,
                    Min | Max if left.is_nan() || right.is_nan() => return None,
                    Min => {
                        if left <= right {
                            left
                        } else {
                            right
                        }
                    }
                    Max => {
                        if left >= right {
                            left
                        } else {
                            right
                        }
                    }
                    _ => unreachable!("checked binary numeric intrinsic"),
                };
                Some(value.to_bits() as i64)
            }
            Self::String {
                kind,
                first,
                second,
                summary,
            } => {
                let first = first.read(slots);
                if summary {
                    safe_string::query_summary(kind, first)
                } else {
                    safe_string::query_owned(kind, first, second.map(|word| word.read(slots)))
                }
            }
            Self::Float {
                kind,
                argument,
                encoding,
            } => {
                let value = encoding.decode(argument.read(slots));
                Some(match kind {
                    Abs => value.abs().to_bits() as i64,
                    Sqrt => value.sqrt().to_bits() as i64,
                    Floor => value.floor().to_bits() as i64,
                    Ceil => value.ceil().to_bits() as i64,
                    Sin => value.sin().to_bits() as i64,
                    Cos => value.cos().to_bits() as i64,
                    Exp => value.exp().to_bits() as i64,
                    Log => value.ln().to_bits() as i64,
                    IsNan => i64::from(value.is_nan()),
                    IsFinite => i64::from(value.is_finite()),
                    IsInfinite => i64::from(value.is_infinite()),
                    _ => unreachable!("checked numeric intrinsic"),
                })
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ArrayKey {
    Index(Word),
    Literal { index: u32, hash: u64 },
}

impl ArrayKey {
    fn value(self, array: i64, slots: &[i64; MAX_JIT_SLOTS]) -> Option<crate::zval::Zval> {
        match self {
            Self::Index(index) => {
                let index = usize::try_from(index.read(slots)).ok()?;
                array_owner::with(array, |owner| owner.jit_packed_get(index)).flatten()
            }
            Self::Literal { index, hash } => string_owner::with_literal(index, |key| {
                array_owner::with(array, |owner| owner.jit_get_str_hashed(key, hash)).flatten()
            })
            .flatten(),
        }
    }

    fn read(self, array: i64, slots: &[i64; MAX_JIT_SLOTS], element: ScalarTy) -> Option<i64> {
        element.encode_zval(&self.value(array, slots)?)
    }

    fn write(self, array: i64, slots: &[i64; MAX_JIT_SLOTS], value: crate::zval::Zval) -> bool {
        match self {
            Self::Index(index) => array_owner::packed_set(array, index.read(slots), value),
            Self::Literal { index, hash } => {
                string_owner::with_literal(index, |key| {
                    array_owner::assoc_set(array, key, hash, value)
                }) == Some(true)
            }
        }
    }
}

fn array_access(
    oa: &OpArray,
    slots: Slots<'_>,
    ip: usize,
    base: Operand,
    offset: Operand,
) -> Option<(Word, ArrayKey, ValTy)> {
    let (array, ty) = Word::typed(oa, slots, base)?;
    let (key, element) = match ty {
        ValTy::PackedArr(element) => (
            ArrayKey::Index(Word::from_operand(oa, slots, offset, INTEGER)?),
            ValTy::Scalar(element),
        ),
        ValTy::AssocArr => {
            let access = slots.assoc_accesses.get(&ip)?;
            if offset != Operand::Const(access.lit_idx) {
                return None;
            }
            (
                ArrayKey::Literal {
                    index: access.lit_idx,
                    hash: access.key_hash,
                },
                access.ty,
            )
        }
        _ => return None,
    };
    Some((array, key, element))
}

#[derive(Clone, Copy)]
enum Receiver {
    This,
    Local(Word),
}

impl Receiver {
    fn read(self, slots: &[i64; MAX_JIT_SLOTS], ctx: &JitCtx) -> i64 {
        match self {
            Self::This => ctx.this_word,
            Self::Local(word) => word.read(slots),
        }
    }
}

#[derive(Clone, Copy)]
struct Property {
    receiver: Receiver,
    class_slot: u8,
    slot: u32,
    ty: ScalarTy,
}

impl Property {
    fn compile(oa: &OpArray, slots: Slots<'_>, ip: usize, operand: Operand) -> Option<Self> {
        let access = slots.prop_accesses.get(&ip)?;
        let receiver = if operand.is_unused() {
            Receiver::This
        } else if matches!(operand, Operand::Cv(_)) {
            let (word, ValTy::Obj(_)) = Word::typed(oa, slots, operand)? else {
                return None;
            };
            Receiver::Local(word)
        } else {
            return None;
        };
        Some(Self {
            receiver,
            class_slot: access.class_slot,
            slot: access.slot,
            ty: access.ty,
        })
    }

    fn receiver(self, slots: &[i64; MAX_JIT_SLOTS], ctx: &JitCtx) -> i64 {
        self.receiver.read(slots, ctx)
    }

    fn read(self, slots: &[i64; MAX_JIT_SLOTS], ctx: &JitCtx) -> Option<i64> {
        let word = self.receiver(slots, ctx);
        let class = *ctx.class_ids.get(usize::from(self.class_slot))?;
        let value = match self.ty {
            ScalarTy::Int => helpers::phprs_jit_obj_get_int(word, class, self.slot),
            ScalarTy::Float => {
                helpers::phprs_jit_obj_get_float(word, class, self.slot).to_bits() as i64
            }
            ScalarTy::Bool => i64::from(helpers::phprs_jit_obj_get_bool(word, class, self.slot)),
        };
        (helpers::phprs_jit_object_failed() == 0).then_some(value)
    }

    fn update_values(
        self,
        rhs: Word,
        operation: Option<Arithmetic>,
        slots: &[i64; MAX_JIT_SLOTS],
        ctx: &JitCtx,
    ) -> Option<(i64, i64)> {
        let rhs = rhs.read(slots);
        if let Some(operation) = operation {
            let old = self.read(slots, ctx)?;
            Some((old, operation.apply(old, rhs)?))
        } else {
            Some((rhs, rhs))
        }
    }

    fn write(self, slots: &[i64; MAX_JIT_SLOTS], ctx: &JitCtx, value: i64) -> bool {
        let word = self.receiver(slots, ctx);
        let Some(&class) = ctx.class_ids.get(usize::from(self.class_slot)) else {
            return false;
        };
        let failed = match self.ty {
            ScalarTy::Int => helpers::phprs_jit_obj_set_int(word, class, self.slot, value),
            ScalarTy::Float => helpers::phprs_jit_obj_set_float(
                word,
                class,
                self.slot,
                f64::from_bits(value as u64),
            ),
            ScalarTy::Bool => {
                helpers::phprs_jit_obj_set_bool(word, class, self.slot, u8::from(value != 0))
            }
        };
        failed == 0
    }
}

fn paired_data(oa: &OpArray, ips: &mut impl Iterator<Item = usize>, ip: usize) -> Option<Operand> {
    let data_ip = ip.checked_add(1)?;
    let data = oa.ops.get(data_ip)?;
    (data.code == Opcode::OpData && ips.next() == Some(data_ip)).then_some(data.op1)
}

pub(crate) struct InlineCall {
    body: InlineBody,
    args: Vec<Word>,
    preparation: Vec<Step>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "The code and method variants share the inline call allocation"
)]
enum InlineBody {
    Function {
        code: Function,
        slot_count: usize,
        literals: Option<u32>,
        parameters: Vec<StringTarget>,
    },
    Method {
        receiver: Receiver,
        class_slot: u8,
        path: ReturnPath,
        writes_property: bool,
    },
}

impl InlineCall {
    fn compile(oa: &OpArray, slots: Slots<'_>, site: &InlinedFuncSite) -> Option<Self> {
        // The analyzer admits only acyclic helpers without observable writes.
        let plan = &site.plan;
        if plan.uses_objects
            || plan.this_class_id.is_some()
            || !plan.fe_iters.is_empty()
            || !plan.self_calls.is_empty()
            || plan.arr_write_mask != 0
        {
            return None;
        }
        let args = site
            .arg_ops
            .iter()
            .map(|&(_, operand, ty)| Word::from_operand(oa, slots, operand, ty))
            .collect::<Option<Vec<_>>>()?;
        let offset = slots
            .str_buf_offset
            .checked_add(slots.str_buf_index.len())?;
        let parameters = plan
            .param_tys
            .iter()
            .enumerate()
            .filter(|&(index, &ty)| {
                ty == ValTy::Str && plan.str_buf_index.contains_key(&(index as u32))
            })
            .map(|(index, _)| {
                let buffer = *plan.str_buf_index.get(&(index as u32))?;
                Some(StringTarget {
                    slot: index,
                    buffer: Some(u32::try_from(offset.checked_add(buffer)?).ok()?),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let code = Function::compile_at(&site.callee_oa, plan, Some(offset))?;
        Some(Self {
            body: InlineBody::Function {
                code,
                slot_count: plan.slots.len(),
                parameters,
                literals: site.lit_slot.map(|slot| u32::from(slot) + 1),
            },
            preparation: Self::prepare_arguments(
                oa,
                slots,
                site.init_ip,
                site.do_fcall_ip,
                &site.arg_ops,
            )?,
            args,
        })
    }

    fn uses_string_owners(&self) -> bool {
        match &self.body {
            InlineBody::Function { code, literals, .. } => {
                literals.is_some() || code.uses_string_owners()
            }
            InlineBody::Method { .. } => false,
        }
    }

    fn compile_method(oa: &OpArray, slots: Slots<'_>, site: &InlinedMethodSite) -> Option<Self> {
        let receiver = if site.obj_op.is_unused() {
            Receiver::This
        } else {
            let (word, ValTy::Obj(_)) = Word::typed(oa, slots, site.obj_op)? else {
                return None;
            };
            Receiver::Local(word)
        };
        let args = site
            .arg_ops
            .iter()
            .enumerate()
            .map(|(index, &(_, operand, ty))| {
                if site.local_slots.get(index) != Some(&(index as u32, ty)) {
                    return None;
                }
                Word::from_operand(oa, slots, operand, ValTy::Scalar(ty))
            })
            .collect::<Option<Vec<_>>>()?;
        let types = site
            .local_slots
            .iter()
            .map(|&(slot, ty)| (slot, ValTy::Scalar(ty)))
            .collect::<Vec<_>>();
        let method = &site.m_oa;
        let ret = method.ops.iter().position(|op| op.code == Opcode::Return)?;
        let reachable = (0..=ret).collect::<Vec<_>>();
        let path = ReturnPath::compile(
            method,
            Slots {
                types: &types,
                index: &site.local_slot_index,
                builtins: &[],
                inlined: &[],
                methods: &[],
                self_calls: &[],
                assoc_accesses: &HashMap::new(),
                prop_accesses: &site.prop_accesses,
                fe_iter_index: &HashMap::new(),
                str_buf_index: &HashMap::new(),
                str_buf_offset: 0,
                summary_strings: false,
            },
            &reachable,
            ReturnContract::function(site.ret_ty.map(ValTy::Scalar), site.ret_widen_float),
        )?;
        let writes = path
            .steps
            .iter()
            .filter(|step| matches!(step, Step::WriteProperty { .. }))
            .count();
        if writes > 1 {
            return None;
        }
        Some(Self {
            body: InlineBody::Method {
                receiver,
                class_slot: site.class_slot,
                path,
                writes_property: writes == 1,
            },
            preparation: Self::prepare_arguments(
                oa,
                slots,
                site.init_ip,
                site.do_fcall_ip,
                &site.arg_ops,
            )?,
            args,
        })
    }

    fn prepare_arguments<T>(
        oa: &OpArray,
        slots: Slots<'_>,
        init_ip: usize,
        call_ip: usize,
        sends: &[(usize, Operand, T)],
    ) -> Option<Vec<Step>> {
        let mut pending = sends.iter().peekable();
        let mut evaluation = Vec::new();
        for ip in init_ip.checked_add(1)?..call_ip {
            let op = oa.ops.get(ip)?;
            if pending.peek().is_some_and(|send| send.0 == ip) {
                pending.next();
                continue;
            }
            // These operations can update private temporaries and can fail
            // guards. They cannot call PHP or change a caller-owned value.
            if !matches!(
                op.code,
                Opcode::Add
                    | Opcode::Sub
                    | Opcode::Mul
                    | Opcode::Div
                    | Opcode::Mod
                    | Opcode::Sl
                    | Opcode::Sr
                    | Opcode::BwAnd
                    | Opcode::BwOr
                    | Opcode::BwXor
                    | Opcode::BwNot
                    | Opcode::IsIdentical
                    | Opcode::IsNotIdentical
                    | Opcode::IsEqual
                    | Opcode::IsNotEqual
                    | Opcode::IsSmaller
                    | Opcode::IsSmallerOrEqual
                    | Opcode::Spaceship
                    | Opcode::Bool
                    | Opcode::BoolNot
            ) || !matches!(op.result, Operand::Tmp(_))
            {
                return None;
            }
            evaluation.push(ip);
        }
        if pending.next().is_some() {
            return None;
        }
        // A previously sent temporary must keep its value while subsequent
        // arguments are prepared. Distinct PHP expression results normally
        // have their own TMPs, but the verified region must prove this.
        for &(send_ip, operand, _) in sends {
            if evaluation
                .iter()
                .any(|&ip| ip > send_ip && oa.ops[ip].result == operand)
            {
                return None;
            }
        }
        steps(oa, slots, &evaluation)
    }

    fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS], ctx: &mut JitCtx) -> Option<i64> {
        if self.preparation.is_empty() {
            return self.execute_with_arguments(slots, ctx);
        }
        // Preserve the state at INIT_CALL until preparation and the helper
        // both succeed. Any guard failure can replay the entire PHP call.
        let mut staged = *slots;
        run_steps(&self.preparation, &mut staged, ctx, &[]).ok()?;
        let result = self.execute_with_arguments(&staged, ctx)?;
        *slots = staged;
        Some(result)
    }

    fn execute_with_arguments(
        &self,
        slots: &[i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
    ) -> Option<i64> {
        let mut local = [0; MAX_JIT_SLOTS];
        for (target, argument) in local.iter_mut().zip(&self.args) {
            *target = argument.read(slots);
        }
        match &self.body {
            InlineBody::Function {
                code,
                literals,
                parameters,
                slot_count,
            } => {
                debug_assert!(*slot_count <= local.len());
                for &target in parameters {
                    target.copy(local[target.slot], &mut local)?;
                }
                let previous_literals = match literals {
                    Some(table) => Some(string_owner::switch_literals(*table)?),
                    None => None,
                };
                let result = code.execute(&mut local, ctx, || false).ok();
                if let Some(table) = previous_literals {
                    string_owner::switch_literals(table)?;
                }
                result
            }
            InlineBody::Method {
                receiver,
                class_slot,
                path,
                writes_property,
            } => {
                let word = receiver.read(slots, ctx);
                let class = *ctx.class_ids.get(usize::from(*class_slot))?;
                if object_owner::with(word, |object| {
                    object.ce.id == class
                        && object.flags.get() & super::analyze::OBJ_UNSAFE_FLAGS == 0
                }) != Some(true)
                {
                    return None;
                }
                let previous = std::mem::replace(&mut ctx.this_word, word);
                let result = if *writes_property {
                    path.execute_with_deferred_write(&mut local, ctx)
                } else {
                    path.execute(&mut local, ctx, &[])
                }
                .ok();
                ctx.this_word = previous;
                result
            }
        }
    }
}

fn direct_call_result(
    oa: &OpArray,
    ips: &mut impl Iterator<Item = usize>,
    init_ip: usize,
    call_ip: usize,
    args: impl ExactSizeIterator<Item = usize>,
) -> Option<Operand> {
    let first = init_ip.checked_add(1)?;
    let ops_left = args.len() + 1;
    // No argument calculation or branch runs inside the skipped call setup.
    if !args.eq(first..call_ip) || !ips.take(ops_left).eq(first..=call_ip) {
        return None;
    }
    let call = oa.ops.get(call_ip)?;
    (call.code == Opcode::DoFcall).then_some(call.result)
}

fn inlined_call_result(
    oa: &OpArray,
    ips: &mut impl Iterator<Item = usize>,
    init_ip: usize,
    call_ip: usize,
) -> Option<Operand> {
    let count = call_ip.checked_sub(init_ip)?;
    if !ips.take(count).eq(init_ip.checked_add(1)?..=call_ip) {
        return None;
    }
    let call = oa.ops.get(call_ip)?;
    (call.code == Opcode::DoFcall).then_some(call.result)
}

#[derive(Clone, Copy)]
struct StringTarget {
    slot: usize,
    buffer: Option<u32>,
}

impl StringTarget {
    fn compile(slots: Slots<'_>, operand: Operand) -> Option<Self> {
        let (Operand::Cv(php_slot) | Operand::Tmp(php_slot)) = operand else {
            return None;
        };
        let slot = slots.find(operand, ValTy::Str)?;
        let buffer = slots
            .str_buf_index
            .get(&php_slot)
            .map(|&index| u32::try_from(index + slots.str_buf_offset))
            .transpose()
            .ok()?;
        Some(Self { slot, buffer })
    }

    fn copy(self, source: i64, slots: &mut [i64; MAX_JIT_SLOTS]) -> Option<()> {
        if source == 0 {
            return None;
        }
        let word = if let Some(buffer) = self.buffer {
            let word = helpers::phprs_jit_str_buf_word(buffer);
            if word == 0 || helpers::phprs_jit_str_assign(word, source) != 0 {
                return None;
            }
            word
        } else {
            source
        };
        slots[self.slot] = word;
        Some(())
    }

    fn reset(self, source: i64, ty: ValTy, slots: &mut [i64; MAX_JIT_SLOTS]) -> Option<()> {
        let word = helpers::phprs_jit_str_buf_word(self.buffer?);
        if word == 0 {
            return None;
        }
        let failure = match ty {
            ValTy::Str => helpers::phprs_jit_str_reset_str(word, source),
            INTEGER => helpers::phprs_jit_str_reset_int(word, source),
            FLOAT => helpers::phprs_jit_str_reset_float(word, f64::from_bits(source as u64)),
            BOOLEAN => helpers::phprs_jit_str_reset_bool(word, u8::from(source != 0)),
            _ => return None,
        };
        if failure != 0 {
            return None;
        }
        slots[self.slot] = word;
        Some(())
    }

    fn append(self, source: i64, ty: ValTy, slots: &[i64; MAX_JIT_SLOTS]) -> Option<()> {
        let word = helpers::phprs_jit_str_buf_word(self.buffer?);
        if word == 0 || slots[self.slot] != word {
            return None;
        }
        let failure = match ty {
            ValTy::Str => helpers::phprs_jit_str_append_str(word, source),
            INTEGER => helpers::phprs_jit_str_append_int(word, source),
            FLOAT => helpers::phprs_jit_str_append_float(word, f64::from_bits(source as u64)),
            BOOLEAN => helpers::phprs_jit_str_append_bool(word, u8::from(source != 0)),
            _ => return None,
        };
        (failure == 0).then_some(())
    }
}

#[derive(Clone, Copy)]
enum InlineTarget {
    Scalar(usize),
    String(StringTarget),
    Discard,
}

impl InlineTarget {
    fn compile(slots: Slots<'_>, result: Operand, ty: Option<ValTy>) -> Option<Self> {
        if result.is_unused() {
            return Some(Self::Discard);
        }
        let ty = ty?;
        if ty == ValTy::Str {
            let target = StringTarget::compile(slots, result)?;
            target.buffer?;
            Some(Self::String(target))
        } else {
            Some(Self::Scalar(slots.find(result, ty)?))
        }
    }
}

#[derive(Clone, Copy)]
struct Truth {
    word: Word,
    ty: ValTy,
    summary: bool,
}

impl Truth {
    fn compile(oa: &OpArray, slots: Slots<'_>, operand: Operand) -> Option<Self> {
        let (word, ty) = Word::typed(oa, slots, operand)?;
        if !ty.is_scalar() && ty != ValTy::Str {
            return None;
        }
        Some(Self {
            word,
            ty,
            summary: slots.summary_strings,
        })
    }

    fn read(self, slots: &[i64; MAX_JIT_SLOTS]) -> Option<bool> {
        let word = self.word.read(slots);
        match self.ty {
            INTEGER | BOOLEAN => Some(word != 0),
            FLOAT => {
                let value = f64::from_bits(word as u64);
                (!value.is_nan()).then_some(value != 0.0)
            }
            ValTy::Str if self.summary => {
                let length = string_summary::length(word);
                Some(length != 0 && (length != 1 || string_summary::first_byte(word) != b'0'))
            }
            ValTy::Str => {
                string_owner::with_bytes(word, |bytes| !bytes.is_empty() && bytes != b"0")
            }
            _ => unreachable!("admitted truth operand"),
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Assign {
        target: usize,
        result: Option<usize>,
        source: Word,
    },
    Calculate {
        target: usize,
        operator: Arithmetic,
        left: Word,
        right: Word,
        resume_ip: u32,
    },
    Update {
        target: usize,
        result: Option<usize>,
        result_is_old: bool,
        operator: Arithmetic,
        right: Word,
        resume_ip: u32,
    },
    Compare {
        target: usize,
        condition: Comparison,
        left: Word,
        right: Word,
    },
    CompareFloat {
        target: usize,
        condition: Comparison,
        left: (Word, FloatInput),
        right: (Word, FloatInput),
    },
    CompareString {
        target: usize,
        left: Word,
        right: Word,
        invert: bool,
        resume_ip: u32,
    },
    Truth {
        target: usize,
        input: Truth,
        invert: bool,
        resume_ip: u32,
    },
    BitNot {
        target: usize,
        value: Word,
    },
    CastIntToFloat {
        target: usize,
        value: Word,
    },
    Builtin {
        target: usize,
        function: Builtin,
        resume_ip: u32,
    },
    Inline {
        target: InlineTarget,
        index: usize,
        resume_ip: u32,
    },
    Recurse {
        target: usize,
        index: usize,
    },
    MoveString {
        target: StringTarget,
        source: Word,
        resume_ip: u32,
    },
    AppendString {
        target: StringTarget,
        source: Word,
        ty: ValTy,
        resume_ip: u32,
    },
    ResetString {
        target: StringTarget,
        source: Word,
        ty: ValTy,
        resume_ip: u32,
    },
    ConcatString {
        target: StringTarget,
        left: (Word, ValTy),
        right: (Word, ValTy),
        resume_ip: u32,
    },
    CountArray {
        target: usize,
        array: Word,
        resume_ip: u32,
    },
    ReadArray {
        target: usize,
        array: Word,
        key: ArrayKey,
        element: ScalarTy,
        resume_ip: u32,
    },
    ReadStringArray {
        target: StringTarget,
        array: Word,
        key: ArrayKey,
        resume_ip: u32,
    },
    IssetArray {
        target: usize,
        array: Word,
        lit_index: u32,
        hash: u64,
        resume_ip: u32,
    },
    ArrayKeyExists {
        target: usize,
        array: Word,
        key: Word,
        string_key: bool,
        resume_ip: u32,
    },
    PushPacked {
        array: Word,
        element: ScalarTy,
        value: Word,
        resume_ip: u32,
    },
    WriteArray {
        array: Word,
        key: ArrayKey,
        element: ScalarTy,
        rhs: Word,
        operation: Option<Arithmetic>,
        resume_ip: u32,
    },
    ReadProperty {
        target: usize,
        property: Property,
        resume_ip: u32,
    },
    WriteProperty {
        property: Property,
        rhs: Word,
        operation: Option<Arithmetic>,
        result: Option<(usize, bool)>,
        resume_ip: u32,
    },
    FreeIterator {
        iterator: usize,
        resume_ip: u32,
    },
}

impl Step {
    fn deopt_ip(&self) -> Option<u32> {
        match *self {
            Self::Calculate {
                operator,
                resume_ip,
                ..
            }
            | Self::Update {
                operator,
                resume_ip,
                ..
            } => operator.can_deopt().then_some(resume_ip),
            Self::Builtin {
                function,
                resume_ip,
                ..
            } => function.can_deopt().then_some(resume_ip),
            Self::Inline { resume_ip, .. }
            | Self::MoveString { resume_ip, .. }
            | Self::AppendString { resume_ip, .. }
            | Self::ResetString { resume_ip, .. }
            | Self::ConcatString { resume_ip, .. }
            | Self::CompareString { resume_ip, .. }
            | Self::Truth { resume_ip, .. }
            | Self::CountArray { resume_ip, .. }
            | Self::ReadArray { resume_ip, .. }
            | Self::ReadStringArray { resume_ip, .. }
            | Self::IssetArray { resume_ip, .. }
            | Self::ArrayKeyExists { resume_ip, .. }
            | Self::PushPacked { resume_ip, .. }
            | Self::WriteArray { resume_ip, .. }
            | Self::ReadProperty { resume_ip, .. }
            | Self::WriteProperty { resume_ip, .. }
            | Self::FreeIterator { resume_ip, .. } => Some(resume_ip),
            _ => None,
        }
    }
}

fn steps(oa: &OpArray, slots: Slots<'_>, ips: &[usize]) -> Option<Vec<Step>> {
    let read = |operand| Word::typed(oa, slots, operand);
    let mut steps = Vec::with_capacity(ips.len());
    let mut ips = ips.iter().copied();
    while let Some(ip) = ips.next() {
        let op = oa.ops.get(ip)?;
        if let Some((index, call)) = slots
            .self_calls
            .iter()
            .enumerate()
            .find(|(_, site)| site.do_fcall_ip == ip)
        {
            if op.code != Opcode::DoFcall || call.init_ip >= ip {
                return None;
            }
            let (target, ty) = slots.typed(op.result)?;
            if !ty.is_scalar() {
                return None;
            }
            steps.push(Step::Recurse { target, index });
            continue;
        }
        if slots
            .self_calls
            .iter()
            .any(|site| site.init_ip == ip || site.arg_ops.iter().any(|arg| arg.0 == ip))
        {
            // Evaluating the arguments remains in the ordinary instruction
            // sequence. Only the VM's call setup and argument sends are omitted.
            continue;
        }
        if op.code == Opcode::InitMethodCall {
            let (index, call) = slots
                .methods
                .iter()
                .enumerate()
                .find(|(_, site)| site.init_ip == ip)?;
            let result = inlined_call_result(oa, &mut ips, ip, call.do_fcall_ip)?;
            steps.push(Step::Inline {
                target: InlineTarget::compile(slots, result, call.ret_ty.map(ValTy::Scalar))?,
                index: slots.inlined.len().checked_add(index)?,
                resume_ip: u32::try_from(ip).ok()?,
            });
            continue;
        }
        if matches!(op.code, Opcode::InitFcallByName | Opcode::InitNsFcallByName) {
            let resume_ip = u32::try_from(ip).ok()?;
            if let Some(call) = slots.builtins.iter().find(|site| site.init_ip == ip) {
                let result = direct_call_result(
                    oa,
                    &mut ips,
                    ip,
                    call.do_fcall_ip,
                    call.arg_ops.iter().map(|arg| arg.0),
                )?;
                steps.push(Step::Builtin {
                    target: slots.find(result, ValTy::Scalar(call.ret_ty))?,
                    function: Builtin::compile(oa, slots, call)?,
                    resume_ip,
                });
            } else {
                let (index, call) = slots
                    .inlined
                    .iter()
                    .enumerate()
                    .find(|(_, site)| site.init_ip == ip)?;
                let result = inlined_call_result(oa, &mut ips, ip, call.do_fcall_ip)?;
                let target = InlineTarget::compile(slots, result, call.plan.ret_ty)?;
                steps.push(Step::Inline {
                    target,
                    index,
                    resume_ip,
                });
            }
            continue;
        }
        let result = |ty| {
            if op.result.is_unused() {
                Some(None)
            } else {
                Some(Some(slots.find(op.result, ty)?))
            }
        };
        let step = match op.code {
            Opcode::Nop | Opcode::Free | Opcode::Recv | Opcode::RecvInit => continue,
            Opcode::Assign => {
                let (source, ty) = read(op.op2)?;
                if ty == ValTy::Str && op.result.is_unused() {
                    steps.push(Step::MoveString {
                        target: StringTarget::compile(slots, op.op1)?,
                        source,
                        resume_ip: u32::try_from(ip).ok()?,
                    });
                    continue;
                }
                if !ty.is_scalar() {
                    return None;
                }
                Step::Assign {
                    target: slots.find(op.op1, ty)?,
                    result: result(ty)?,
                    source,
                }
            }
            Opcode::AssignOp
                if opcode_from_ext(op.ext) == Opcode::Concat && op.result.is_unused() =>
            {
                let target = StringTarget::compile(slots, op.op1)?;
                target.buffer?;
                let (source, ty) = read(op.op2)?;
                if ty != ValTy::Str && !ty.is_scalar() {
                    return None;
                }
                Step::AppendString {
                    target,
                    source,
                    ty,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::AssignOp if matches!(op.op1, Operand::Cv(_)) => {
                let (target, ty) = slots.typed(op.op1)?;
                let (right, right_ty) = read(op.op2)?;
                Step::Update {
                    target,
                    result: result(ty)?,
                    result_is_old: false,
                    operator: Arithmetic::from_opcode(opcode_from_ext(op.ext), ty, right_ty, ty)?,
                    right,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::PreInc | Opcode::PreDec | Opcode::PostInc | Opcode::PostDec
                if matches!(op.op1, Operand::Cv(_)) && op.result != op.op1 =>
            {
                let (target, ty) = slots.typed(op.op1)?;
                let operation = if matches!(op.code, Opcode::PreInc | Opcode::PostInc) {
                    Opcode::Add
                } else {
                    Opcode::Sub
                };
                Step::Update {
                    target,
                    result: result(ty)?,
                    result_is_old: matches!(op.code, Opcode::PostInc | Opcode::PostDec),
                    operator: Arithmetic::from_opcode(operation, ty, ty, ty)?,
                    right: Word::Literal(if ty == FLOAT {
                        1.0f64.to_bits() as i64
                    } else {
                        1
                    }),
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::Cast if op.ext == CAST_STRING => {
                let target = StringTarget::compile(slots, op.result)?;
                target.buffer?;
                let (source, ty) = read(op.op1)?;
                let resume_ip = u32::try_from(ip).ok()?;
                if ty == ValTy::Str {
                    Step::MoveString {
                        target,
                        source,
                        resume_ip,
                    }
                } else if ty.is_scalar() {
                    Step::ResetString {
                        target,
                        source,
                        ty,
                        resume_ip,
                    }
                } else {
                    return None;
                }
            }
            Opcode::Concat => {
                let target = StringTarget::compile(slots, op.result)?;
                target.buffer?;
                let left = read(op.op1)?;
                let right = read(op.op2)?;
                if [left.1, right.1]
                    .into_iter()
                    .any(|ty| ty != ValTy::Str && !ty.is_scalar())
                {
                    return None;
                }
                let resume_ip = u32::try_from(ip).ok()?;
                if op.result == op.op1 {
                    if left.1 != ValTy::Str {
                        return None;
                    }
                    Step::AppendString {
                        target,
                        source: right.0,
                        ty: right.1,
                        resume_ip,
                    }
                } else {
                    Step::ConcatString {
                        target,
                        left,
                        right,
                        resume_ip,
                    }
                }
            }
            Opcode::RopeInit | Opcode::RopeAdd => {
                let target = StringTarget::compile(slots, op.result)?;
                target.buffer?;
                let resume_ip = u32::try_from(ip).ok()?;
                let (source, ty) = if op.code == Opcode::RopeInit {
                    read(op.op1)?
                } else if op.op1 == op.result {
                    read(op.op2)?
                } else {
                    return None;
                };
                if ty != ValTy::Str && !ty.is_scalar() {
                    return None;
                }
                if op.code == Opcode::RopeInit {
                    Step::ResetString {
                        target,
                        source,
                        ty,
                        resume_ip,
                    }
                } else {
                    Step::AppendString {
                        target,
                        source,
                        ty,
                        resume_ip,
                    }
                }
            }
            Opcode::Bool | Opcode::BoolNot | Opcode::Cast
                if op.code != Opcode::Cast || op.ext == crate::compile::expr::CAST_BOOL =>
            {
                Step::Truth {
                    target: slots.find(op.result, BOOLEAN)?,
                    input: Truth::compile(oa, slots, op.op1)?,
                    invert: op.code == Opcode::BoolNot,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::BwNot => Step::BitNot {
                target: slots.find(op.result, INTEGER)?,
                value: Word::from_operand(oa, slots, op.op1, INTEGER)?,
            },
            Opcode::Cast if op.ext == crate::compile::expr::CAST_LONG => {
                let (value, ty) = read(op.op1)?;
                if !matches!(ty, INTEGER | BOOLEAN) {
                    return None;
                }
                Step::Assign {
                    target: slots.find(op.result, INTEGER)?,
                    result: None,
                    source: value,
                }
            }
            Opcode::Cast if op.ext == CAST_DOUBLE => {
                let target = slots.find(op.result, FLOAT)?;
                let (value, ty) = read(op.op1)?;
                match ty {
                    INTEGER | BOOLEAN => Step::CastIntToFloat { target, value },
                    FLOAT => Step::Assign {
                        target,
                        result: None,
                        source: value,
                    },
                    _ => return None,
                }
            }
            Opcode::VerifyReturnType if op.op1.is_unused() => continue,
            Opcode::VerifyReturnType
                if !op.result.is_unused()
                    && slots.find(op.result, FLOAT).is_some()
                    && read(op.op1)?.1 == INTEGER =>
            {
                Step::CastIntToFloat {
                    target: slots.find(op.result, FLOAT)?,
                    value: Word::from_operand(oa, slots, op.op1, INTEGER)?,
                }
            }
            Opcode::VerifyReturnType | Opcode::QmAssign | Opcode::CopyTmp => {
                // The analysis verified the types. The unchanged scalar
                // representation only needs to reach the destination.
                let (source, ty) = read(op.op1)?;
                if ty == ValTy::Str {
                    if !op.result.is_unused() {
                        steps.push(Step::MoveString {
                            target: StringTarget::compile(slots, op.result)?,
                            source,
                            resume_ip: u32::try_from(ip).ok()?,
                        });
                    }
                    continue;
                }
                if !ty.is_scalar() {
                    return None;
                }
                let Some(target) = result(ty)? else {
                    continue;
                };
                Step::Assign {
                    target,
                    result: None,
                    source,
                }
            }
            Opcode::AssignDim
                if op.op2.is_unused()
                    && op.result.is_unused()
                    && matches!(op.op1, Operand::Cv(_)) =>
            {
                let (array, ValTy::PackedArr(element)) = read(op.op1)? else {
                    return None;
                };
                let data = paired_data(oa, &mut ips, ip)?;
                Step::PushPacked {
                    array,
                    element,
                    value: Word::from_operand(oa, slots, data, ValTy::Scalar(element))?,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::AssignDim | Opcode::AssignDimOp
                if op.result.is_unused() && matches!(op.op1, Operand::Cv(_)) =>
            {
                let (array, key, ty) = array_access(oa, slots, ip, op.op1, op.op2)?;
                let element = ty.as_scalar()?;
                let data = paired_data(oa, &mut ips, ip)?;
                let operation = if op.code == Opcode::AssignDimOp {
                    Some(Arithmetic::from_opcode(
                        opcode_from_ext(op.ext),
                        ty,
                        ty,
                        ty,
                    )?)
                } else {
                    None
                };
                Step::WriteArray {
                    array,
                    key,
                    element,
                    rhs: Word::from_operand(oa, slots, data, ty)?,
                    operation,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::FetchObjR => {
                let property = Property::compile(oa, slots, ip, op.op1)?;
                Step::ReadProperty {
                    target: slots.find(op.result, ValTy::Scalar(property.ty))?,
                    property,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::AssignObj | Opcode::AssignObjOp if op.result.is_unused() => {
                let property = Property::compile(oa, slots, ip, op.op1)?;
                let (rhs, rhs_ty) = read(paired_data(oa, &mut ips, ip)?)?;
                let ty = ValTy::Scalar(property.ty);
                let operation = if op.code == Opcode::AssignObjOp {
                    Some(Arithmetic::from_opcode(
                        opcode_from_ext(op.ext),
                        ty,
                        rhs_ty,
                        ty,
                    )?)
                } else if rhs_ty == ty {
                    None
                } else {
                    return None;
                };
                Step::WriteProperty {
                    property,
                    rhs,
                    operation,
                    result: None,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::PreIncObj | Opcode::PreDecObj | Opcode::PostIncObj | Opcode::PostDecObj => {
                let property = Property::compile(oa, slots, ip, op.op1)?;
                let ty = ValTy::Scalar(property.ty);
                let opcode = if matches!(op.code, Opcode::PreIncObj | Opcode::PostIncObj) {
                    Opcode::Add
                } else {
                    Opcode::Sub
                };
                let returns_old = matches!(op.code, Opcode::PostIncObj | Opcode::PostDecObj);
                Step::WriteProperty {
                    property,
                    rhs: Word::Literal(if ty == FLOAT {
                        1.0f64.to_bits() as i64
                    } else {
                        1
                    }),
                    operation: Some(Arithmetic::from_opcode(opcode, ty, ty, ty)?),
                    result: result(ty)?.map(|target| (target, returns_old)),
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::FeFree => {
                let Operand::Tmp(iter_slot) = op.op1 else {
                    return None;
                };
                Step::FreeIterator {
                    iterator: *slots.fe_iter_index.get(&iter_slot)?,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::Strlen => {
                let (string, ValTy::Str) = read(op.op1)? else {
                    return None;
                };
                Step::Builtin {
                    target: slots.find(op.result, INTEGER)?,
                    function: Builtin::String {
                        kind: BuiltinIntrinsicKind::Strlen,
                        first: string,
                        second: None,
                        summary: slots.summary_strings,
                    },
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::TypeCheck => {
                use crate::types::mask;
                let (_, ty) = read(op.op1)?;
                let type_mask = match ty {
                    INTEGER => mask::LONG,
                    FLOAT => mask::DOUBLE,
                    BOOLEAN => mask::BOOL,
                    ValTy::PackedArr(_) | ValTy::AssocArr => mask::ARRAY,
                    ValTy::Obj(_) => mask::OBJECT,
                    ValTy::Str => mask::STRING,
                    ValTy::FeIter(_) => return None,
                };
                Step::Assign {
                    target: slots.find(op.result, BOOLEAN)?,
                    result: None,
                    source: Word::Literal(i64::from(op.ext & type_mask != 0)),
                }
            }
            Opcode::Count if op.ext <= 1 && matches!(op.op1, Operand::Cv(_)) => {
                let (array, ty) = read(op.op1)?;
                if !matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr) {
                    return None;
                }
                Step::CountArray {
                    target: slots.find(op.result, INTEGER)?,
                    array,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::FetchDimR if matches!(op.op1, Operand::Cv(_)) => {
                let (array, key, ty) = array_access(oa, slots, ip, op.op1, op.op2)?;
                let resume_ip = u32::try_from(ip).ok()?;
                if ty == ValTy::Str {
                    Step::ReadStringArray {
                        target: StringTarget::compile(slots, op.result)?,
                        array,
                        key,
                        resume_ip,
                    }
                } else {
                    Step::ReadArray {
                        target: slots.find(op.result, ty)?,
                        array,
                        key,
                        element: ty.as_scalar()?,
                        resume_ip,
                    }
                }
            }
            Opcode::ArrayKeyExists => {
                let (array, ValTy::PackedArr(_) | ValTy::AssocArr) = read(op.op2)? else {
                    return None;
                };
                let (key, key_ty) = read(op.op1)?;
                if !matches!(key_ty, ValTy::Str | INTEGER | BOOLEAN) {
                    return None;
                }
                Step::ArrayKeyExists {
                    target: slots.find(op.result, BOOLEAN)?,
                    array,
                    key,
                    string_key: key_ty == ValTy::Str,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::IssetIsEmptyDimObj if op.ext & 1 == 0 => {
                let (array, ArrayKey::Literal { index, hash }, _) =
                    array_access(oa, slots, ip, op.op1, op.op2)?
                else {
                    return None;
                };
                Step::IssetArray {
                    target: slots.find(op.result, BOOLEAN)?,
                    array,
                    lit_index: index,
                    hash,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
            Opcode::IsEqual
            | Opcode::IsNotEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::Spaceship => {
                let (left, left_ty) = read(op.op1)?;
                let (right, right_ty) = read(op.op2)?;
                let strict = matches!(op.code, Opcode::IsIdentical | Opcode::IsNotIdentical);
                let supported = |ty: ValTy| ty.is_scalar() || strict && ty == ValTy::Str;
                if !supported(left_ty) || !supported(right_ty) {
                    return None;
                }
                let target = slots.find(
                    op.result,
                    if op.code == Opcode::Spaceship {
                        INTEGER
                    } else {
                        BOOLEAN
                    },
                )?;
                if strict && left_ty != right_ty {
                    steps.push(Step::Assign {
                        target,
                        result: None,
                        source: Word::Literal(i64::from(op.code == Opcode::IsNotIdentical)),
                    });
                    continue;
                }
                let condition = match op.code {
                    Opcode::IsEqual | Opcode::IsIdentical => Comparison::Equal,
                    Opcode::IsNotEqual | Opcode::IsNotIdentical => Comparison::NotEqual,
                    Opcode::IsSmaller => Comparison::Less,
                    Opcode::IsSmallerOrEqual => Comparison::LessOrEqual,
                    Opcode::Spaceship => Comparison::ThreeWay,
                    _ => return None,
                };
                match (left_ty, right_ty) {
                    (ValTy::Str, ValTy::Str) => Step::CompareString {
                        target,
                        left,
                        right,
                        invert: op.code == Opcode::IsNotIdentical,
                        resume_ip: u32::try_from(ip).ok()?,
                    },
                    (INTEGER, INTEGER) | (BOOLEAN, BOOLEAN) => Step::Compare {
                        target,
                        condition,
                        left,
                        right,
                    },
                    (FLOAT, _) | (_, FLOAT) => Step::CompareFloat {
                        target,
                        condition,
                        left: (left, FloatInput::for_type(left_ty)?),
                        right: (right, FloatInput::for_type(right_ty)?),
                    },
                    _ => return None,
                }
            }
            code => {
                let (target, ty) = slots.typed(op.result)?;
                let (left, left_ty) = read(op.op1)?;
                let (right, right_ty) = read(op.op2)?;
                Step::Calculate {
                    target,
                    operator: Arithmetic::from_opcode(code, left_ty, right_ty, ty)?,
                    left,
                    right,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
        };
        steps.push(step);
    }
    Some(steps)
}

#[derive(Clone, Copy)]
enum ReturnContract {
    Value(ValTy),
    WidenFloat,
    Void,
    Loop,
}

impl ReturnContract {
    fn function(ty: Option<ValTy>, widen: bool) -> Self {
        match ty {
            Some(FLOAT) if widen => Self::WidenFloat,
            Some(ty) => Self::Value(ty),
            None => Self::Void,
        }
    }

    fn compile(self, oa: &OpArray, slots: Slots<'_>, operand: Operand) -> Option<Word> {
        match self {
            Self::Value(ty) => Word::from_operand(oa, slots, operand, ty),
            Self::WidenFloat => match Word::typed(oa, slots, operand)? {
                (value, FLOAT) => Some(value),
                (Word::Slot(slot), INTEGER) => Some(Word::WidenIntSlot(slot)),
                (Word::Literal(value), INTEGER) => {
                    Some(Word::Literal((value as f64).to_bits() as i64))
                }
                _ => None,
            },
            Self::Void
                if operand.is_unused()
                    || matches!(operand, Operand::Const(index)
                    if matches!(oa.literals.get(index as usize), Some(crate::zval::Zval::Null))) =>
            {
                Some(Word::Literal(0))
            }
            Self::Void | Self::Loop => None,
        }
    }
}

struct ReturnPath {
    steps: Vec<Step>,
    result: Word,
}

impl ReturnPath {
    fn compile(
        oa: &OpArray,
        slots: Slots<'_>,
        ips: &[usize],
        contract: ReturnContract,
    ) -> Option<Self> {
        let (&return_ip, body) = ips.split_last()?;
        let &first = ips.first()?;
        if !ips.iter().copied().eq(first..=return_ip) {
            return None;
        }
        let ret = oa.ops.get(return_ip)?;
        if ret.code != Opcode::Return {
            return None;
        }
        Some(Self {
            steps: steps(oa, slots, body)?,
            result: contract.compile(oa, slots, ret.op1)?,
        })
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        inlined: &[InlineCall],
    ) -> Result<i64, u32> {
        run_steps(&self.steps, slots, ctx, inlined)?;
        Ok(self.result.read(slots))
    }

    fn execute_with_deferred_write(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
    ) -> Result<i64, u32> {
        // Inlined guards resume at the caller's INIT_METHOD_CALL. Keep a
        // single speculative write local until every operation has succeeded.
        let mut pending: Option<(Property, i64, u32)> = None;
        for &step in &self.steps {
            match step {
                Step::ReadProperty {
                    target,
                    property,
                    resume_ip,
                } => {
                    slots[target] = if let Some((updated, value, _)) = pending
                        && property.class_slot == updated.class_slot
                        && property.slot == updated.slot
                    {
                        if property.ty != updated.ty {
                            return Err(resume_ip);
                        }
                        value
                    } else {
                        property.read(slots, ctx).ok_or(resume_ip)?
                    };
                }
                Step::WriteProperty {
                    property,
                    rhs,
                    operation,
                    result,
                    resume_ip,
                } => {
                    debug_assert!(pending.is_none());
                    let (old, value) = property
                        .update_values(rhs, operation, slots, ctx)
                        .ok_or(resume_ip)?;
                    pending = Some((property, value, resume_ip));
                    if let Some((target, returns_old)) = result {
                        slots[target] = if returns_old { old } else { value };
                    }
                }
                _ => run_steps(std::slice::from_ref(&step), slots, ctx, &[])?,
            }
        }
        if let Some((property, value, ip)) = pending
            && !property.write(slots, ctx, value)
        {
            return Err(ip);
        }
        Ok(self.result.read(slots))
    }
}

enum Body {
    Straight(ReturnPath),
    Split {
        prefix: Vec<Step>,
        condition: Word,
        when_zero: ReturnPath,
        otherwise: ReturnPath,
    },
    Counted(CountedFunction),
    Blocks(BlockFunction),
    Recursive(RecursiveFunction),
    String(safe_string::Function),
}

pub(crate) struct BlockFunction {
    blocks: Vec<Block>,
    poll_targets: Vec<u32>,
    branch_accumulator: Option<Box<BranchAccumulator>>,
}

struct Block {
    start_ip: u32,
    steps: Vec<Step>,
    exit: BlockExit,
}

enum BlockExit {
    Return(Word),
    Jump(BlockTarget),
    Branch {
        condition: Word,
        when_zero: BlockTarget,
        otherwise: BlockTarget,
    },
    TruthBranch {
        input: Truth,
        output: Option<usize>,
        when_zero: BlockTarget,
        otherwise: BlockTarget,
        resume_ip: u32,
    },
    ResetIterator {
        iterator: usize,
        source: Word,
        empty: BlockTarget,
        nonempty: BlockTarget,
        resume_ip: u32,
    },
    Fetch {
        iterator: usize,
        element: ScalarTy,
        value_slot: usize,
        key_slot: Option<usize>,
        exhausted: BlockTarget,
        fetched: BlockTarget,
        resume_ip: u32,
    },
}

impl BlockExit {
    fn deopt_ip(&self) -> Option<u32> {
        match *self {
            Self::TruthBranch { resume_ip, .. }
            | Self::ResetIterator { resume_ip, .. }
            | Self::Fetch { resume_ip, .. } => Some(resume_ip),
            _ => None,
        }
    }

    #[inline(always)]
    fn branch(&self, slots: &mut [i64; MAX_JIT_SLOTS]) -> Result<BlockTarget, u32> {
        match *self {
            Self::Branch {
                condition,
                when_zero,
                otherwise,
            } => Ok(if condition.read(slots) == 0 {
                when_zero
            } else {
                otherwise
            }),
            Self::TruthBranch {
                input,
                output,
                when_zero,
                otherwise,
                resume_ip,
            } => {
                let value = input.read(slots).ok_or(resume_ip)?;
                if let Some(target) = output {
                    slots[target] = i64::from(value);
                }
                Ok(if value { otherwise } else { when_zero })
            }
            _ => unreachable!("condition branch"),
        }
    }
}

#[derive(Clone, Copy)]
enum BlockTarget {
    Internal(usize),
    Exit(u32),
}

enum BlockResult {
    Returned(i64),
    Exited(u32),
}

impl BlockFunction {
    fn compile(
        oa: &OpArray,
        slots: Slots<'_>,
        reachable: &[usize],
        contract: ReturnContract,
        exits: &[(u32, u64)],
    ) -> Option<Self> {
        let mut starts = vec![*reachable.first()?];
        let mut poll_targets = Vec::new();
        for (offset, &ip) in reachable.iter().enumerate() {
            let op = oa.ops.get(ip)?;
            match op.code {
                Opcode::Jmp
                | Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::FeResetR
                | Opcode::FeFetchR => {
                    let target = op.jmp as usize;
                    if reachable.binary_search(&target).is_ok() {
                        if target <= ip {
                            poll_targets.push(op.jmp);
                        }
                        starts.push(target);
                    }
                    if op.code != Opcode::Jmp {
                        let fallthrough = ip.checked_add(1)?;
                        if reachable.binary_search(&fallthrough).is_ok() {
                            starts.push(fallthrough);
                        }
                    }
                }
                Opcode::Return => {}
                _ => continue,
            }
            if let Some(&next) = reachable.get(offset + 1) {
                starts.push(next);
            }
        }
        starts.sort_unstable();
        starts.dedup();
        let target_at = |ip: usize| {
            if let Ok(index) = starts.binary_search(&ip) {
                return Some(BlockTarget::Internal(index));
            }
            let ip = u32::try_from(ip).ok()?;
            exits
                .iter()
                .any(|&(exit, _)| exit == ip)
                .then_some(BlockTarget::Exit(ip))
        };
        let mut blocks = Vec::with_capacity(starts.len());
        for (index, &start) in starts.iter().enumerate() {
            let first = reachable.binary_search(&start).ok()?;
            let end = match starts.get(index + 1) {
                Some(next) => reachable.binary_search(next).ok()?,
                None => reachable.len(),
            };
            let ips = reachable.get(first..end)?;
            let (&tail, body) = ips.split_last()?;
            if !ips.iter().copied().eq(start..=tail) {
                return None;
            }
            let op = oa.ops.get(tail)?;
            let (body, exit) = match op.code {
                Opcode::Return => (
                    body,
                    BlockExit::Return(contract.compile(oa, slots, op.op1)?),
                ),
                Opcode::Jmp => (body, BlockExit::Jump(target_at(op.jmp as usize)?)),
                Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx => {
                    let input = Truth::compile(oa, slots, op.op1)?;
                    let target = target_at(op.jmp as usize)?;
                    let fallthrough = target_at(tail.checked_add(1)?)?;
                    let (when_zero, otherwise) = if matches!(op.code, Opcode::JmpZ | Opcode::JmpZEx)
                    {
                        (target, fallthrough)
                    } else {
                        (fallthrough, target)
                    };
                    let output = if matches!(op.code, Opcode::JmpZEx | Opcode::JmpNzEx) {
                        Some(slots.find(op.result, BOOLEAN)?)
                    } else {
                        None
                    };
                    let exit = if input.ty == BOOLEAN && output.is_none() {
                        BlockExit::Branch {
                            condition: input.word,
                            when_zero,
                            otherwise,
                        }
                    } else {
                        BlockExit::TruthBranch {
                            input,
                            output,
                            when_zero,
                            otherwise,
                            resume_ip: u32::try_from(tail).ok()?,
                        }
                    };
                    (body, exit)
                }
                Opcode::FeResetR => {
                    let Operand::Tmp(iter_slot) = op.result else {
                        return None;
                    };
                    let (source, ValTy::PackedArr(_)) = Word::typed(oa, slots, op.op1)? else {
                        return None;
                    };
                    (
                        body,
                        BlockExit::ResetIterator {
                            iterator: *slots.fe_iter_index.get(&iter_slot)?,
                            source,
                            empty: target_at(op.jmp as usize)?,
                            nonempty: target_at(tail.checked_add(1)?)?,
                            resume_ip: u32::try_from(tail).ok()?,
                        },
                    )
                }
                Opcode::FeFetchR => {
                    let Operand::Tmp(iter_slot) = op.op1 else {
                        return None;
                    };
                    let (_, ValTy::FeIter(element)) = slots.typed(op.op1)? else {
                        return None;
                    };
                    let value_slot = slots.find(op.op2, ValTy::Scalar(element))?;
                    let key_slot = if op.result.is_unused() {
                        None
                    } else {
                        Some(slots.find(op.result, INTEGER)?)
                    };
                    (
                        body,
                        BlockExit::Fetch {
                            iterator: *slots.fe_iter_index.get(&iter_slot)?,
                            element,
                            value_slot,
                            key_slot,
                            exhausted: target_at(op.jmp as usize)?,
                            fetched: target_at(tail.checked_add(1)?)?,
                            resume_ip: u32::try_from(tail).ok()?,
                        },
                    )
                }
                _ => (ips, BlockExit::Jump(target_at(tail.checked_add(1)?)?)),
            };
            blocks.push(Block {
                start_ip: u32::try_from(start).ok()?,
                steps: steps(oa, slots, body)?,
                exit,
            });
        }
        poll_targets.sort_unstable();
        poll_targets.dedup();
        let branch_accumulator = BranchAccumulator::compile(&blocks).map(Box::new);
        Some(Self {
            blocks,
            poll_targets,
            branch_accumulator,
        })
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        inlined: &[InlineCall],
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<BlockResult, u32> {
        if let Some(accumulator) = self.branch_accumulator.as_deref() {
            let [entry, _, _, _, _, _, exit] = self.blocks.as_slice() else {
                unreachable!("validated accumulator blocks");
            };
            let BlockExit::Return(result) = exit.exit else {
                unreachable!("validated accumulator return");
            };
            run_steps(&entry.steps, slots, ctx, inlined)?;
            accumulator.execute(slots, interrupted)?;
            run_steps(&exit.steps, slots, ctx, inlined)?;
            return Ok(BlockResult::Returned(result.read(slots)));
        }
        let mut current = 0;
        let mut countdown = JIT_POLL_INTERVAL;
        loop {
            let block = &self.blocks[current];
            run_steps(&block.steps, slots, ctx, inlined)?;
            let next = match block.exit {
                BlockExit::Return(word) => return Ok(BlockResult::Returned(word.read(slots))),
                BlockExit::Jump(target) => target,
                BlockExit::Branch { .. } | BlockExit::TruthBranch { .. } => {
                    block.exit.branch(slots)?
                }
                BlockExit::ResetIterator {
                    iterator,
                    source,
                    empty,
                    nonempty,
                    resume_ip,
                } => {
                    let iter = ctx.iters.get_mut(iterator).ok_or(resume_ip)?;
                    let source = source.read(slots);
                    let len =
                        array_owner::with(source, |array| array.len() as i64).ok_or(resume_ip)?;
                    let arr = array_owner::reset_iter(source, iterator as u32).ok_or(resume_ip)?;
                    *iter = JitIterBuf { arr, pos: 0, len };
                    if len == 0 { empty } else { nonempty }
                }
                BlockExit::Fetch {
                    iterator,
                    element,
                    value_slot,
                    key_slot,
                    exhausted,
                    fetched,
                    resume_ip,
                } => {
                    let iter = ctx.iters.get_mut(iterator).ok_or(resume_ip)?;
                    if iter.pos >= iter.len {
                        exhausted
                    } else {
                        let pos = iter.pos;
                        let next_pos = pos.checked_add(1).ok_or(resume_ip)?;
                        let value = ArrayKey::Index(Word::Literal(pos))
                            .read(iter.arr, slots, element)
                            .ok_or(resume_ip)?;
                        slots[value_slot] = value;
                        if let Some(slot) = key_slot {
                            slots[slot] = pos;
                        }
                        // A failed guard left both the position and the
                        // destination slots for the interpreter to retry.
                        iter.pos = next_pos;
                        fetched
                    }
                }
            };
            let next = match next {
                BlockTarget::Internal(next) => next,
                BlockTarget::Exit(ip) => return Ok(BlockResult::Exited(ip)),
            };
            // Block indices increase with opcode IP. Only a taken backward
            // edge counts toward the next interrupt check.
            if next <= current && poll_taken_edge(&mut countdown, &mut interrupted) {
                return Err(self.blocks[next].start_ip);
            }
            current = next;
        }
    }
}

/// A straight prologue and return path around one canonical for loop.
struct CountedFunction {
    prefix: Vec<Step>,
    initial_check: Step,
    counter: CounterLoop,
    header_ip: u32,
    suffix: ReturnPath,
}

impl CountedFunction {
    fn compile(
        oa: &OpArray,
        slots: Slots<'_>,
        reachable: &[usize],
        jump_ip: usize,
    ) -> Option<Self> {
        if !reachable.iter().copied().eq(0..=*reachable.last()?) {
            return None;
        }
        let header = jump_ip.checked_add(1)?;
        let comparison_ip = oa.ops.get(jump_ip)?.jmp as usize;
        if comparison_ip <= header || oa.ops.get(comparison_ip)?.code != Opcode::IsSmaller {
            return None;
        }
        let backedge = comparison_ip.checked_add(1)?;
        let branch = oa.ops.get(backedge)?;
        let header_ip = u32::try_from(header).ok()?;
        if branch.code != Opcode::JmpNz || branch.jmp != header_ip {
            return None;
        }
        let loop_steps = steps(oa, slots, reachable.get(header..backedge)?)?;
        let condition = Word::from_operand(oa, slots, branch.op1, BOOLEAN)?;
        Some(Self {
            prefix: steps(oa, slots, reachable.get(..jump_ip)?)?,
            initial_check: *loop_steps.last()?,
            counter: CounterLoop::compile(&loop_steps, condition)?,
            header_ip,
            suffix: ReturnPath::compile(
                oa,
                slots,
                reachable.get(backedge + 1..)?,
                ReturnContract::Value(INTEGER),
            )?,
        })
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        inlined: &[InlineCall],
        interrupted: impl FnMut() -> bool,
    ) -> Result<i64, u32> {
        run_steps(&self.prefix, slots, ctx, inlined)?;
        run_steps(
            std::slice::from_ref(&self.initial_check),
            slots,
            ctx,
            inlined,
        )?;
        if slots[self.counter.comparison] != 0 {
            // The initial comparison already took the first backward edge.
            self.counter
                .execute(slots, self.header_ip, JIT_POLL_INTERVAL - 1, interrupted)?;
        }
        self.suffix.execute(slots, ctx, inlined)
    }
}

struct RecursiveFunction {
    graph: BlockFunction,
    arguments: Vec<Vec<Word>>,
    parameters: Vec<usize>,
}

struct RecursiveFrame {
    slots: [i64; MAX_JIT_SLOTS],
    block: usize,
    step: usize,
    return_slot: Option<usize>,
}

impl RecursiveFrame {
    fn new(slots: [i64; MAX_JIT_SLOTS], return_slot: Option<usize>) -> Self {
        Self {
            slots,
            block: 0,
            step: 0,
            return_slot,
        }
    }
}

impl RecursiveFunction {
    fn compile(
        oa: &OpArray,
        slots: Slots<'_>,
        plan: &FuncPlan,
        reachable: &[usize],
        ret_ty: ValTy,
    ) -> Option<Self> {
        if !plan.inlined_funcs.is_empty()
            || plan.uses_objects
            || !plan.fe_iters.is_empty()
            || plan.slots.iter().any(|&(_, ty)| !ty.is_scalar())
            || slots.uses_string_owners(oa, reachable)
        {
            return None;
        }
        let graph =
            BlockFunction::compile(oa, slots, reachable, ReturnContract::Value(ret_ty), &[])?;
        // The first checked recursion implementation polls at function
        // entry and admits only bodies without loops.
        if !graph.poll_targets.is_empty() {
            return None;
        }
        let arguments = plan
            .self_calls
            .iter()
            .map(|call| {
                if call.arg_ops.len() != plan.param_tys.len() {
                    return None;
                }
                call.arg_ops
                    .iter()
                    .zip(&plan.param_tys)
                    .map(|(&(_, operand, ty), &param)| {
                        (ValTy::Scalar(ty) == param).then_some(())?;
                        Word::from_operand(oa, slots, operand, param)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .collect::<Option<Vec<_>>>()?;
        let parameters = plan
            .param_tys
            .iter()
            .enumerate()
            .map(|(index, &ty)| slots.find(Operand::Cv(u32::try_from(index).ok()?), ty))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            graph,
            arguments,
            parameters,
        })
    }

    fn execute(
        &self,
        slots: &[i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<i64, u32> {
        let limit = usize::try_from(ctx.recursion_limit).unwrap_or(0);
        let mut countdown = i64::from(ctx.poll_countdown);
        if limit == 0 || poll_taken_edge(&mut countdown, &mut interrupted) {
            return Err(0);
        }
        let mut frames = {
            let _jit_metadata = crate::mem::pause();
            Vec::with_capacity(limit.min(16))
        };
        frames.push(RecursiveFrame::new(*slots, None));
        let mut depth = 1;
        loop {
            let frame = &mut frames[depth - 1];
            let block = &self.graph.blocks[frame.block];
            if let Some(step) = block.steps.get(frame.step) {
                frame.step += 1;
                if let Step::Recurse { target, index } = *step {
                    if depth >= limit || poll_taken_edge(&mut countdown, &mut interrupted) {
                        return Err(0);
                    }
                    if depth == frames.len() {
                        if depth == frames.capacity() {
                            let _jit_metadata = crate::mem::pause();
                            frames.reserve(1);
                        }
                        frames.push(RecursiveFrame::new([0; MAX_JIT_SLOTS], None));
                    }
                    let (active, spare) = frames.split_at_mut(depth);
                    let caller = &active[depth - 1];
                    let callee = &mut spare[0];
                    // The analyzer requires a definition on every path to a
                    // read. Only the parameter slots are live on entry.
                    for (&parameter, argument) in self.parameters.iter().zip(&self.arguments[index])
                    {
                        callee.slots[parameter] = argument.read(&caller.slots);
                    }
                    callee.block = 0;
                    callee.step = 0;
                    callee.return_slot = Some(target);
                    depth += 1;
                } else {
                    run_steps(std::slice::from_ref(step), &mut frame.slots, ctx, &[])?;
                }
                continue;
            }

            let next = match block.exit {
                BlockExit::Return(value) => {
                    let value = value.read(&frame.slots);
                    let target = frame.return_slot;
                    if let Some(target) = target {
                        depth -= 1;
                        frames[depth - 1].slots[target] = value;
                        continue;
                    }
                    return Ok(value);
                }
                BlockExit::Jump(next) => next,
                BlockExit::Branch { .. } | BlockExit::TruthBranch { .. } => {
                    block.exit.branch(&mut frame.slots)?
                }
                _ => unreachable!("recursive scalar graph"),
            };
            let BlockTarget::Internal(next) = next else {
                unreachable!("whole-function recursive target");
            };
            frame.block = next;
            frame.step = 0;
        }
    }
}

pub(crate) struct Function {
    body: Body,
    inlined: Vec<InlineCall>,
    owns_strings: bool,
}

impl Function {
    pub(super) fn compile(oa: &OpArray, plan: &FuncPlan) -> Option<Self> {
        Self::compile_at(oa, plan, None)
    }

    fn compile_at(oa: &OpArray, plan: &FuncPlan, offset: Option<usize>) -> Option<Self> {
        if offset.is_none()
            && let Some(code) = safe_string::Function::compile(oa, plan)
        {
            return Some(Self {
                owns_strings: code.uses_string_owners(),
                body: Body::String(code),
                inlined: Vec::new(),
            });
        }
        let ret_ty = plan.ret_ty;
        if ret_ty.is_some_and(|ty| ty != ValTy::Str && !ty.is_scalar())
            || !plan.slots.iter().all(|&(slot, ty)| {
                ty.is_scalar()
                    || ty == ValTy::Str
                    || matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr | ValTy::Obj(_))
                        && plan.param_tys.get(slot as usize) == Some(&ty)
                    || matches!(ty, ValTy::FeIter(_)) && plan.fe_iter_index.contains_key(&slot)
            })
            || !plan
                .param_tys
                .iter()
                .enumerate()
                .all(|(index, &ty)| plan.slots.get(index) == Some(&(index as u32, ty)))
            || plan.fe_iters.iter().any(|iter| iter.arr_php_slot.is_none())
        {
            return None;
        }
        let mut slots = Slots {
            types: &plan.slots,
            index: &plan.slot_index,
            builtins: &plan.builtin_intrinsics,
            inlined: &plan.inlined_funcs,
            methods: &plan.inlined_methods,
            self_calls: &plan.self_calls,
            assoc_accesses: &plan.assoc_accesses,
            prop_accesses: &plan.prop_accesses,
            fe_iter_index: &plan.fe_iter_index,
            str_buf_index: &plan.str_buf_index,
            str_buf_offset: offset.unwrap_or(0),
            summary_strings: false,
        };
        let reachable = &plan.reachable;
        slots.summary_strings = offset.is_none()
            && ret_ty != Some(ValTy::Str)
            && slots.can_summarize_strings(oa, reachable);
        if reachable.first() != Some(&0) {
            return None;
        }
        if !plan.self_calls.is_empty() {
            if plan.ret_widen_float {
                return None;
            }
            return Some(Self {
                body: Body::Recursive(RecursiveFunction::compile(
                    oa, slots, plan, reachable, ret_ty?,
                )?),
                inlined: Vec::new(),
                owns_strings: false,
            });
        }
        let contract = ReturnContract::function(ret_ty, plan.ret_widen_float);
        let body = match contract {
            ReturnContract::Value(ty) => Self::compile_simple(oa, slots, reachable, ty),
            _ => None,
        }
        .or_else(|| {
            BlockFunction::compile(oa, slots, reachable, contract, &[]).map(Body::Blocks)
        })?;
        let mut inlined = plan
            .inlined_funcs
            .iter()
            .map(|site| InlineCall::compile(oa, slots, site))
            .collect::<Option<Vec<_>>>()?;
        for site in &plan.inlined_methods {
            inlined.push(InlineCall::compile_method(oa, slots, site)?);
        }
        let owns_strings = ret_ty == Some(ValTy::Str)
            || slots.uses_string_owners(oa, reachable)
            || !plan.assoc_accesses.is_empty()
            || inlined.iter().any(InlineCall::uses_string_owners);
        Some(Self {
            body,
            inlined,
            owns_strings,
        })
    }

    fn compile_simple(
        oa: &OpArray,
        slots: Slots<'_>,
        reachable: &[usize],
        ret_ty: ValTy,
    ) -> Option<Body> {
        let branch = reachable.iter().enumerate().find_map(|(index, &ip)| {
            let op = oa.ops.get(ip)?;
            matches!(op.code, Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz).then_some((index, ip, op))
        });
        let Some((branch_index, branch_ip, branch)) = branch else {
            return ReturnPath::compile(oa, slots, reachable, ReturnContract::Value(ret_ty))
                .map(Body::Straight);
        };
        if branch.code == Opcode::Jmp && ret_ty == INTEGER {
            return CountedFunction::compile(oa, slots, reachable, branch_ip).map(Body::Counted);
        }
        // Admit one forward branch whose two linear paths both return. The
        // unreachable instructions between them do not enter either path.
        if !reachable[..branch_index].iter().copied().eq(0..branch_ip)
            || reachable.get(branch_index + 1) != Some(&(branch_ip + 1))
        {
            return None;
        }
        let target_index = reachable.binary_search(&(branch.jmp as usize)).ok()?;
        if target_index <= branch_index + 1 {
            return None;
        }
        let prefix = steps(oa, slots, &reachable[..branch_index])?;
        let fallthrough = ReturnPath::compile(
            oa,
            slots,
            &reachable[branch_index + 1..target_index],
            ReturnContract::Value(ret_ty),
        )?;
        let target = ReturnPath::compile(
            oa,
            slots,
            &reachable[target_index..],
            ReturnContract::Value(ret_ty),
        )?;
        let (when_zero, otherwise) = if branch.code == Opcode::JmpZ {
            (target, fallthrough)
        } else {
            (fallthrough, target)
        };
        let condition = Word::from_operand(oa, slots, branch.op1, BOOLEAN)?;
        Some(Body::Split {
            prefix,
            condition,
            when_zero,
            otherwise,
        })
    }

    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    pub(super) fn can_lower_native(&self, plan: &FuncPlan) -> bool {
        let supported_body = match &self.body {
            Body::Straight(_) | Body::Split { .. } => true,
            Body::Blocks(graph) => graph.branch_accumulator.is_none(),
            _ => false,
        };
        supported_body
            && !self.owns_strings
            && plan.ret_ty.is_some_and(ValTy::is_scalar)
            && plan.slots.iter().all(|&(_, ty)| ty.is_scalar())
    }

    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    pub(super) fn has_back_edge(&self) -> bool {
        matches!(&self.body, Body::Blocks(graph) if !graph.poll_targets.is_empty())
    }

    pub(super) fn deopt_masks(&self, plan: &FuncPlan) -> Vec<(u32, u64)> {
        let mut masks = Vec::new();
        let mut collect = |steps: &[Step]| {
            masks.extend(
                steps
                    .iter()
                    .filter_map(Step::deopt_ip)
                    .filter_map(|ip| plan.def_before.get(ip as usize).map(|&mask| (ip, mask))),
            );
        };
        match &self.body {
            Body::Straight(path) => collect(&path.steps),
            Body::Split {
                prefix,
                when_zero,
                otherwise,
                ..
            } => {
                collect(prefix);
                collect(&when_zero.steps);
                collect(&otherwise.steps);
            }
            Body::Counted(counted) => {
                collect(&counted.prefix);
                collect(&counted.suffix.steps);
                for ip in [counted.header_ip, counted.counter.overflow_ip] {
                    if let Some(&mask) = plan.def_before.get(ip as usize) {
                        masks.push((ip, mask));
                    }
                }
            }
            Body::Blocks(graph) => {
                for block in &graph.blocks {
                    collect(&block.steps);
                }
                masks.extend(
                    graph
                        .poll_targets
                        .iter()
                        .copied()
                        .chain(
                            graph
                                .blocks
                                .iter()
                                .filter_map(|block| block.exit.deopt_ip()),
                        )
                        .filter_map(|ip| plan.def_before.get(ip as usize).map(|&mask| (ip, mask))),
                );
            }
            Body::Recursive(_) => {}
            Body::String(code) => {
                if let Some(&mask) = plan.def_before.get(code.resume_ip as usize) {
                    masks.push((code.resume_ip, mask));
                }
            }
        }
        masks
    }

    pub(super) fn uses_string_owners(&self) -> bool {
        self.owns_strings
    }

    #[cfg(test)]
    pub(super) fn uses_string_intrinsic(&self) -> bool {
        matches!(self.body, Body::String(_))
    }

    #[cfg(test)]
    pub(super) fn uses_counted_loop(&self) -> bool {
        matches!(self.body, Body::Counted(_))
    }

    #[cfg(test)]
    pub(super) fn uses_inlines(&self) -> bool {
        !self.inlined.is_empty()
    }

    #[cfg(test)]
    pub(super) fn uses_blocks(&self) -> bool {
        matches!(self.body, Body::Blocks(_))
    }

    #[cfg(test)]
    pub(super) fn uses_branch_accumulator(&self) -> bool {
        matches!(&self.body, Body::Blocks(code) if code.branch_accumulator.is_some())
    }

    pub(super) fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        interrupted: impl FnMut() -> bool,
    ) -> Result<i64, u32> {
        match &self.body {
            Body::Straight(path) => path.execute(slots, ctx, &self.inlined),
            Body::Split {
                prefix,
                condition,
                when_zero,
                otherwise,
            } => {
                run_steps(prefix, slots, ctx, &self.inlined)?;
                if condition.read(slots) == 0 {
                    when_zero.execute(slots, ctx, &self.inlined)
                } else {
                    otherwise.execute(slots, ctx, &self.inlined)
                }
            }
            Body::Counted(counted) => counted.execute(slots, ctx, &self.inlined, interrupted),
            Body::Blocks(graph) => match graph.execute(slots, ctx, &self.inlined, interrupted)? {
                BlockResult::Returned(result) => Ok(result),
                BlockResult::Exited(_) => unreachable!("function graph has no OSR exit"),
            },
            Body::Recursive(code) => code.execute(slots, ctx, interrupted),
            Body::String(code) => code.execute(slots),
        }
    }
}

fn run_steps(
    steps: &[Step],
    slots: &mut [i64; MAX_JIT_SLOTS],
    ctx: &mut JitCtx,
    inlined: &[InlineCall],
) -> Result<(), u32> {
    for &step in steps {
        match step {
            Step::Assign {
                target,
                result,
                source,
            } => {
                let value = source.read(slots);
                slots[target] = value;
                if let Some(result) = result {
                    slots[result] = value;
                }
            }
            Step::Calculate {
                target,
                operator,
                left,
                right,
                resume_ip,
            } => {
                // A failed guard leaves the destination undisturbed.
                let value = operator
                    .apply(left.read(slots), right.read(slots))
                    .ok_or(resume_ip)?;
                slots[target] = value;
            }
            Step::Update {
                target,
                result,
                result_is_old,
                operator,
                right,
                resume_ip,
            } => {
                let old = slots[target];
                let value = operator.apply(old, right.read(slots)).ok_or(resume_ip)?;
                slots[target] = value;
                if let Some(result) = result {
                    slots[result] = if result_is_old { old } else { value };
                }
            }
            Step::Compare {
                target,
                condition,
                left,
                right,
            } => {
                slots[target] = condition.apply(left.read(slots), right.read(slots));
            }
            Step::CompareFloat {
                target,
                condition,
                left: (left, left_encoding),
                right: (right, right_encoding),
            } => {
                slots[target] = condition.apply_float(
                    left_encoding.decode(left.read(slots)),
                    right_encoding.decode(right.read(slots)),
                );
            }
            Step::CompareString {
                target,
                left,
                right,
                invert,
                resume_ip,
            } => {
                let equal = helpers::phprs_jit_str_eq(left.read(slots), right.read(slots));
                if equal > 1 {
                    return Err(resume_ip);
                }
                slots[target] = i64::from((equal != 0) ^ invert);
            }
            Step::Truth {
                target,
                input,
                invert,
                resume_ip,
            } => {
                slots[target] = i64::from(input.read(slots).ok_or(resume_ip)? ^ invert);
            }
            Step::BitNot { target, value } => slots[target] = !value.read(slots),
            Step::CastIntToFloat { target, value } => {
                slots[target] = (value.read(slots) as f64).to_bits() as i64;
            }
            Step::Builtin {
                target,
                function,
                resume_ip,
            } => {
                slots[target] = function.execute(slots).ok_or(resume_ip)?;
            }
            Step::Recurse { .. } => unreachable!("recursion requires its frame executor"),
            Step::MoveString {
                target,
                source,
                resume_ip,
            } => {
                target.copy(source.read(slots), slots).ok_or(resume_ip)?;
            }
            Step::AppendString {
                target,
                source,
                ty,
                resume_ip,
            } => {
                target
                    .append(source.read(slots), ty, slots)
                    .ok_or(resume_ip)?;
            }
            Step::ResetString {
                target,
                source,
                ty,
                resume_ip,
            } => {
                target
                    .reset(source.read(slots), ty, slots)
                    .ok_or(resume_ip)?;
            }
            Step::ConcatString {
                target,
                left: (left, left_ty),
                right: (right, right_ty),
                resume_ip,
            } => {
                let word = helpers::phprs_jit_str_buf_word(target.buffer.ok_or(resume_ip)?);
                safe_string::concat(
                    word,
                    (left.read(slots), left_ty),
                    (right.read(slots), right_ty),
                )
                .ok_or(resume_ip)?;
                slots[target.slot] = word;
            }
            Step::Inline {
                target,
                index,
                resume_ip,
            } => {
                let helper = inlined.get(index).ok_or(resume_ip)?;
                let value = helper.execute(slots, ctx).ok_or(resume_ip)?;
                match target {
                    InlineTarget::Scalar(target) => slots[target] = value,
                    InlineTarget::String(target) => target.copy(value, slots).ok_or(resume_ip)?,
                    InlineTarget::Discard => {}
                }
            }
            Step::CountArray {
                target,
                array,
                resume_ip,
            } => {
                slots[target] = array_owner::with(array.read(slots), |array| array.len() as i64)
                    .ok_or(resume_ip)?;
            }
            Step::ReadArray {
                target,
                array,
                key,
                element,
                resume_ip,
            } => {
                slots[target] = key
                    .read(array.read(slots), slots, element)
                    .ok_or(resume_ip)?;
            }
            Step::ReadStringArray {
                target,
                array,
                key,
                resume_ip,
            } => {
                let Some(crate::zval::Zval::Str(value)) = key.value(array.read(slots), slots)
                else {
                    return Err(resume_ip);
                };
                let word = string_owner::pin(value).ok_or(resume_ip)?;
                target.copy(word, slots).ok_or(resume_ip)?;
            }
            Step::IssetArray {
                target,
                array,
                lit_index,
                hash,
                resume_ip,
            } => {
                let value = helpers::phprs_jit_assoc_isset(array.read(slots), lit_index, hash);
                if value > 1 {
                    return Err(resume_ip);
                }
                slots[target] = i64::from(value);
            }
            Step::ArrayKeyExists {
                target,
                array,
                key,
                string_key,
                resume_ip,
            } => {
                let array = array.read(slots);
                let key = key.read(slots);
                let found = if string_key {
                    string_owner::with_value(key, |key| {
                        array_owner::with(array, |owner| {
                            if let Some(index) = crate::array::numeric_key(key) {
                                owner.contains_key(&crate::array::Key::Int(index))
                            } else {
                                owner.find_zstr_pos(key).is_some()
                            }
                        })
                    })
                    .flatten()
                } else {
                    array_owner::with(array, |owner| {
                        owner.contains_key(&crate::array::Key::Int(key))
                    })
                };
                slots[target] = i64::from(found.ok_or(resume_ip)?);
            }
            Step::PushPacked {
                array,
                element,
                value,
                resume_ip,
            } => {
                let value = element.decode_zval(value.read(slots));
                if !array_owner::packed_push(array.read(slots), value) {
                    return Err(resume_ip);
                }
            }
            Step::WriteArray {
                array,
                key,
                element,
                rhs,
                operation,
                resume_ip,
            } => {
                let array = array.read(slots);
                let rhs = rhs.read(slots);
                let value = if let Some(operation) = operation {
                    let old = key.read(array, slots, element).ok_or(resume_ip)?;
                    operation.apply(old, rhs).ok_or(resume_ip)?
                } else {
                    rhs
                };
                if crate::mem::overflow_pending()
                    || !key.write(array, slots, element.decode_zval(value))
                {
                    return Err(resume_ip);
                }
            }
            Step::ReadProperty {
                target,
                property,
                resume_ip,
            } => {
                slots[target] = property.read(slots, ctx).ok_or(resume_ip)?;
            }
            Step::WriteProperty {
                property,
                rhs,
                operation,
                result,
                resume_ip,
            } => {
                let (old, value) = property
                    .update_values(rhs, operation, slots, ctx)
                    .ok_or(resume_ip)?;
                if !property.write(slots, ctx, value) {
                    return Err(resume_ip);
                }
                if let Some((target, returns_old)) = result {
                    slots[target] = if returns_old { old } else { value };
                }
            }
            Step::FreeIterator {
                iterator,
                resume_ip,
            } => {
                let iter = ctx.iters.get_mut(iterator).ok_or(resume_ip)?;
                if !array_owner::free_iter(iter.arr) {
                    return Err(resume_ip);
                }
                iter.arr = 0;
            }
        }
    }
    Ok(())
}

/// Checked on-stack replacement for a scalar loop region.
pub(super) struct Loop {
    body: LoopBody,
    inlined: Vec<InlineCall>,
    owns_strings: bool,
}

enum LoopBody {
    Linear(LinearLoop),
    Blocks(BlockFunction),
}

struct LinearLoop {
    steps: Vec<Step>,
    condition: Word,
    accumulation: Option<AccumulatorLoop>,
    counter: Option<CounterLoop>,
    header_ip: u32,
    exit_ip: u32,
}

struct UpdateSlots {
    value: usize,
    temporary: Option<usize>,
}

impl UpdateSlots {
    fn store(&self, slots: &mut [i64; MAX_JIT_SLOTS], value: i64) {
        if let Some(temporary) = self.temporary {
            slots[temporary] = value;
        }
        slots[self.value] = value;
    }
}

struct AddAssignment {
    output: UpdateSlots,
    left: Word,
    right: Word,
    ip: u32,
}

impl AddAssignment {
    fn take(steps: &[Step]) -> Option<(Self, &[Step])> {
        match steps {
            [
                Step::Update {
                    target,
                    result: None,
                    operator: Arithmetic::Add,
                    right,
                    resume_ip,
                    ..
                },
                rest @ ..,
            ] => Some((
                Self {
                    output: UpdateSlots {
                        value: *target,
                        temporary: None,
                    },
                    left: Word::Slot(*target),
                    right: *right,
                    ip: *resume_ip,
                },
                rest,
            )),
            [
                Step::Calculate {
                    target: temporary,
                    operator: Arithmetic::Add,
                    left,
                    right,
                    resume_ip,
                },
                Step::Assign {
                    target,
                    result: None,
                    source: Word::Slot(source),
                },
                rest @ ..,
            ] if temporary == source => Some((
                Self {
                    output: UpdateSlots {
                        value: *target,
                        temporary: Some(*temporary),
                    },
                    left: *left,
                    right: *right,
                    ip: *resume_ip,
                },
                rest,
            )),
            _ => None,
        }
    }
}

fn stable_slot_writes(written: &[Option<usize>], limit: Word) -> bool {
    !written
        .iter()
        .enumerate()
        .any(|(offset, slot)| slot.is_some() && written[..offset].contains(slot))
        && !matches!(limit, Word::Slot(slot) if written.contains(&Some(slot)))
}

#[inline]
fn poll_taken_edge(countdown: &mut i64, interrupted: &mut impl FnMut() -> bool) -> bool {
    *countdown -= 1;
    if *countdown != 0 {
        return false;
    }
    *countdown = JIT_POLL_INTERVAL;
    interrupted()
}

/// A positive counter and its backward comparison can stay in Rust locals.
struct CounterLoop {
    index: UpdateSlots,
    increment: i64,
    limit: Word,
    comparison: usize,
    overflow_ip: u32,
}

impl CounterLoop {
    fn compile(steps: &[Step], condition: Word) -> Option<Self> {
        let (index, rest) = AddAssignment::take(steps)?;
        let (Word::Slot(input), Word::Literal(increment)) = (index.left, index.right) else {
            return None;
        };
        let [
            Step::Compare {
                target: comparison,
                condition: Comparison::Less,
                left: Word::Slot(checked_index),
                right: limit,
            },
        ] = rest
        else {
            return None;
        };
        let value = index.output.value;
        if !matches!(condition, Word::Slot(slot) if slot == *comparison)
            || input != value
            || *checked_index != value
            || increment <= 0
            || !stable_slot_writes(
                &[Some(value), index.output.temporary, Some(*comparison)],
                *limit,
            )
        {
            return None;
        }
        Some(Self {
            index: index.output,
            increment,
            limit: *limit,
            comparison: *comparison,
            overflow_ip: index.ip,
        })
    }

    fn write_back(&self, slots: &mut [i64; MAX_JIT_SLOTS], value: i64, taken: bool) {
        self.index.store(slots, value);
        slots[self.comparison] = i64::from(taken);
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        header: u32,
        mut countdown: i64,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), u32> {
        let initial = slots[self.index.value];
        let mut value = initial;
        let limit = self.limit.read(slots);
        loop {
            let Some(next) = value.checked_add(self.increment) else {
                if value != initial {
                    self.write_back(slots, value, true);
                }
                return Err(self.overflow_ip);
            };
            value = next;
            if value >= limit {
                self.write_back(slots, value, false);
                return Ok(());
            }
            if poll_taken_edge(&mut countdown, &mut interrupted) {
                self.write_back(slots, value, true);
                return Err(header);
            }
        }
    }
}

/// An induction variable advancing by a positive constant and an accumulator
/// adding its previous value each iteration. Independent slots allow both
/// values to stay local until a normal exit, overflow or interrupt.
struct AccumulatorLoop {
    sum: UpdateSlots,
    index: UpdateSlots,
    sum_ip: u32,
    index_ip: u32,
    increment: i64,
    limit: Word,
    comparison: usize,
}

impl AccumulatorLoop {
    fn compile(steps: &[Step], condition: Word) -> Option<Self> {
        let (sum, rest) = AddAssignment::take(steps)?;
        let (index, rest) = AddAssignment::take(rest)?;
        let (Word::Slot(sum_left), Word::Slot(sum_right)) = (sum.left, sum.right) else {
            return None;
        };
        let (Word::Slot(index_left), Word::Literal(increment)) = (index.left, index.right) else {
            return None;
        };
        let [
            Step::Compare {
                target: comparison,
                condition: Comparison::Less,
                left: Word::Slot(checked_index),
                right: limit,
            },
        ] = rest
        else {
            return None;
        };
        let sum_slot = sum.output.value;
        let index_slot = index.output.value;
        if !matches!(condition, Word::Slot(slot) if slot == *comparison)
            || index_left != index_slot
            || *checked_index != index_slot
            || increment <= 0
            || !((sum_left == sum_slot && sum_right == index_slot)
                || (sum_left == index_slot && sum_right == sum_slot))
        {
            return None;
        }
        let written = [
            Some(sum_slot),
            Some(index_slot),
            sum.output.temporary,
            index.output.temporary,
            Some(*comparison),
        ];
        if !stable_slot_writes(&written, *limit) {
            return None;
        }
        Some(Self {
            sum: sum.output,
            index: index.output,
            sum_ip: sum.ip,
            index_ip: index.ip,
            increment,
            limit: *limit,
            comparison: *comparison,
        })
    }

    fn write_back(&self, slots: &mut [i64; MAX_JIT_SLOTS], sum: i64, index: i64, taken: bool) {
        self.sum.store(slots, sum);
        self.index.store(slots, index);
        slots[self.comparison] = i64::from(taken);
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        header: u32,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), u32> {
        let mut sum = slots[self.sum.value];
        let mut index = slots[self.index.value];
        let limit = self.limit.read(slots);
        let mut completed = false;
        let mut countdown = JIT_POLL_INTERVAL;
        loop {
            let Some(next_sum) = sum.checked_add(index) else {
                if completed {
                    self.write_back(slots, sum, index, true);
                }
                return Err(self.sum_ip);
            };
            let Some(next_index) = index.checked_add(self.increment) else {
                if completed {
                    self.write_back(slots, sum, index, true);
                }
                self.sum.store(slots, next_sum);
                return Err(self.index_ip);
            };
            sum = next_sum;
            index = next_index;
            if index >= limit {
                self.write_back(slots, sum, index, false);
                return Ok(());
            }
            completed = true;
            if poll_taken_edge(&mut countdown, &mut interrupted) {
                self.write_back(slots, sum, index, true);
                return Err(header);
            }
        }
    }
}

/// Counted scalar loops that add or subtract the index according to a mask
/// keep both live values and the condition temporaries in Rust locals.
struct BranchAccumulator {
    index: usize,
    sum: usize,
    mask: Word,
    expected: Word,
    limit: Word,
    masked_slot: usize,
    selected_slot: usize,
    bound_slot: usize,
    on_match: (Arithmetic, u32),
    on_mismatch: (Arithmetic, u32),
    increment_ip: u32,
    header_ip: u32,
}

struct BranchValues {
    index: i64,
    sum: i64,
    masked: i64,
    selected: bool,
}

impl BranchAccumulator {
    fn compile(blocks: &[Block]) -> Option<Self> {
        let [entry, predicate, first, second, increment, bound, exit] = blocks else {
            return None;
        };
        if !matches!(entry.exit, BlockExit::Jump(BlockTarget::Internal(5)))
            || !matches!(increment.exit, BlockExit::Jump(BlockTarget::Internal(5)))
            || !matches!(exit.exit, BlockExit::Return(_))
        {
            return None;
        }
        let [
            Step::Update {
                target: index,
                result: None,
                operator: Arithmetic::Add,
                right: Word::Literal(1),
                resume_ip: increment_ip,
                ..
            },
        ] = increment.steps.as_slice()
        else {
            return None;
        };
        let [
            Step::Compare {
                target: bound_slot,
                condition: Comparison::Less,
                left: Word::Slot(checked_index),
                right: limit,
            },
        ] = bound.steps.as_slice()
        else {
            return None;
        };
        if checked_index != index
            || !matches!(
                bound.exit,
                BlockExit::Branch {
                    condition: Word::Slot(slot),
                    when_zero: BlockTarget::Internal(6),
                    otherwise: BlockTarget::Internal(1),
                } if slot == *bound_slot
            )
        {
            return None;
        }
        let [
            Step::Calculate {
                target: masked_slot,
                operator: Arithmetic::BitAnd,
                left: Word::Slot(masked_index),
                right: mask,
                ..
            },
            Step::Compare {
                target: selected_slot,
                condition: Comparison::Equal,
                left: Word::Slot(compared_slot),
                right: expected,
            },
        ] = predicate.steps.as_slice()
        else {
            return None;
        };
        if masked_index != index || compared_slot != masked_slot {
            return None;
        }
        let (on_match, on_mismatch) = match predicate.exit {
            BlockExit::Branch {
                condition: Word::Slot(slot),
                when_zero: BlockTarget::Internal(3),
                otherwise: BlockTarget::Internal(2),
            } if slot == *selected_slot => (first, second),
            BlockExit::Branch {
                condition: Word::Slot(slot),
                when_zero: BlockTarget::Internal(2),
                otherwise: BlockTarget::Internal(3),
            } if slot == *selected_slot => (second, first),
            _ => return None,
        };
        let change = |arm: &Block| {
            let [
                Step::Update {
                    target,
                    result: None,
                    operator: operator @ (Arithmetic::Add | Arithmetic::Subtract),
                    right: Word::Slot(rhs),
                    resume_ip,
                    ..
                },
            ] = arm.steps.as_slice()
            else {
                return None;
            };
            (*rhs == *index && matches!(arm.exit, BlockExit::Jump(BlockTarget::Internal(4))))
                .then_some((*target, (*operator, *resume_ip)))
        };
        let (sum, on_match) = change(on_match)?;
        let (other_sum, on_mismatch) = change(on_mismatch)?;
        let written = [*index, sum, *masked_slot, *selected_slot, *bound_slot].map(Some);
        if sum != other_sum
            || ![mask, expected, limit]
                .into_iter()
                .all(|&input| stable_slot_writes(&written, input))
        {
            return None;
        }
        Some(Self {
            index: *index,
            sum,
            mask: *mask,
            expected: *expected,
            limit: *limit,
            masked_slot: *masked_slot,
            selected_slot: *selected_slot,
            bound_slot: *bound_slot,
            on_match,
            on_mismatch,
            increment_ip: *increment_ip,
            header_ip: predicate.start_ip,
        })
    }

    fn write_back(&self, slots: &mut [i64; MAX_JIT_SLOTS], values: BranchValues, continuing: bool) {
        slots[self.index] = values.index;
        slots[self.sum] = values.sum;
        slots[self.masked_slot] = values.masked;
        slots[self.selected_slot] = i64::from(values.selected);
        slots[self.bound_slot] = i64::from(continuing);
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), u32> {
        let limit = self.limit.read(slots);
        let index = slots[self.index];
        if index >= limit {
            slots[self.bound_slot] = 0;
            return Ok(());
        }
        let mask = self.mask.read(slots);
        let expected = self.expected.read(slots);
        let mut values = BranchValues {
            index,
            sum: slots[self.sum],
            masked: 0,
            selected: false,
        };
        // The initial condition already took one backward edge.
        let mut countdown = JIT_POLL_INTERVAL - 1;
        loop {
            values.masked = values.index & mask;
            values.selected = values.masked == expected;
            let (operator, ip) = if values.selected {
                self.on_match
            } else {
                self.on_mismatch
            };
            let Some(sum) = operator.apply(values.sum, values.index) else {
                self.write_back(slots, values, true);
                return Err(ip);
            };
            values.sum = sum;
            let Some(index) = values.index.checked_add(1) else {
                self.write_back(slots, values, true);
                return Err(self.increment_ip);
            };
            values.index = index;
            if values.index >= limit {
                self.write_back(slots, values, false);
                return Ok(());
            }
            if poll_taken_edge(&mut countdown, &mut interrupted) {
                self.write_back(slots, values, true);
                return Err(self.header_ip);
            }
        }
    }
}

impl Loop {
    pub(super) fn compile(oa: &OpArray, plan: &LoopPlan) -> Option<Self> {
        if plan.reachable.first() != Some(&plan.header_ip)
            || !plan.slots.iter().enumerate().all(|(index, &(slot, ty))| {
                ty.is_scalar()
                    || ty == ValTy::Str
                    || matches!(ty, ValTy::PackedArr(_) | ValTy::AssocArr | ValTy::Obj(_))
                        && plan.live_in_mask & (1 << index) != 0
                    || matches!(ty, ValTy::FeIter(_)) && plan.fe_iter_index.contains_key(&slot)
            })
            || plan
                .exits
                .iter()
                .any(|&(ip, _)| ip as usize <= plan.backedge_ip)
        {
            return None;
        }
        let mut slots = Slots {
            types: &plan.slots,
            index: &plan.slot_index,
            builtins: &plan.builtin_intrinsics,
            inlined: &plan.inlined_funcs,
            methods: &plan.inlined_methods,
            self_calls: &[],
            assoc_accesses: &plan.assoc_accesses,
            prop_accesses: &plan.prop_accesses,
            fe_iter_index: &plan.fe_iter_index,
            str_buf_index: &plan.str_buf_index,
            str_buf_offset: 0,
            summary_strings: false,
        };
        slots.summary_strings = slots.can_summarize_strings(oa, &plan.reachable);
        let body = LinearLoop::compile(oa, plan, slots)
            .map(LoopBody::Linear)
            .or_else(|| {
                BlockFunction::compile(
                    oa,
                    slots,
                    &plan.reachable,
                    ReturnContract::Loop,
                    &plan.exits,
                )
                .map(LoopBody::Blocks)
            })?;
        let mut inlined = plan
            .inlined_funcs
            .iter()
            .map(|site| InlineCall::compile(oa, slots, site))
            .collect::<Option<Vec<_>>>()?;
        for site in &plan.inlined_methods {
            inlined.push(InlineCall::compile_method(oa, slots, site)?);
        }
        let owns_strings = slots.uses_string_owners(oa, &plan.reachable)
            || inlined.iter().any(InlineCall::uses_string_owners);
        Some(Self {
            body,
            inlined,
            owns_strings,
        })
    }

    pub(super) fn uses_string_owners(&self) -> bool {
        self.owns_strings
    }

    #[cfg(any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    ))]
    pub(super) fn compile_native(&self, plan: &LoopPlan) -> Option<crate::jit_native::NativeCode> {
        if self.owns_strings || !plan.slots.iter().all(|&(_, ty)| ty.is_scalar()) {
            return None;
        }
        // Keep closed-form batches. All other linear regions have the same
        // control flow and resume points as a one-block graph.
        let linear;
        let graph = match &self.body {
            LoopBody::Blocks(graph) if graph.branch_accumulator.is_none() => graph,
            LoopBody::Linear(body) if body.accumulation.is_none() && body.counter.is_none() => {
                linear = BlockFunction {
                    blocks: vec![Block {
                        start_ip: body.header_ip,
                        steps: body.steps.clone(),
                        exit: BlockExit::Branch {
                            condition: body.condition,
                            when_zero: BlockTarget::Exit(body.exit_ip),
                            otherwise: BlockTarget::Internal(0),
                        },
                    }],
                    poll_targets: vec![body.header_ip],
                    branch_accumulator: None,
                };
                &linear
            }
            _ => return None,
        };
        crate::jit_native::NativeCode::compile_loop(graph, plan.slots.len(), &self.inlined)
    }

    #[cfg(test)]
    pub(super) fn uses_accumulation(&self) -> bool {
        matches!(&self.body, LoopBody::Linear(body) if body.accumulation.is_some())
    }

    #[cfg(test)]
    pub(super) fn uses_counter(&self) -> bool {
        matches!(&self.body, LoopBody::Linear(body) if body.counter.is_some())
    }

    #[cfg(test)]
    pub(super) fn uses_inlines(&self) -> bool {
        !self.inlined.is_empty()
    }

    #[cfg(test)]
    pub(super) fn uses_blocks(&self) -> bool {
        matches!(&self.body, LoopBody::Blocks(_))
    }

    pub(super) fn exit_masks(&self, plan: &LoopPlan) -> Option<Vec<(u32, u64)>> {
        let mut masks = plan.exits.clone();
        let mut append = |resume_ip: u32| {
            let offset = (resume_ip as usize).checked_sub(plan.header_ip)?;
            let mask = *plan.def_before.get(offset)?;
            masks.push((resume_ip, mask));
            Some(())
        };
        match &self.body {
            LoopBody::Linear(body) => {
                append(body.header_ip)?;
                for ip in body.steps.iter().filter_map(Step::deopt_ip) {
                    if ip != body.header_ip {
                        append(ip)?;
                    }
                }
            }
            LoopBody::Blocks(body) => {
                for &ip in &body.poll_targets {
                    append(ip)?;
                }
                for block in &body.blocks {
                    if let Some(ip) = block.exit.deopt_ip() {
                        append(ip)?;
                    }
                }
                for ip in body
                    .blocks
                    .iter()
                    .flat_map(|block| block.steps.iter().filter_map(Step::deopt_ip))
                {
                    append(ip)?;
                }
            }
        }
        Some(masks)
    }

    pub(super) fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        interrupted: impl FnMut() -> bool,
    ) -> Result<u32, u32> {
        match &self.body {
            LoopBody::Linear(body) => body.execute(slots, ctx, &self.inlined, interrupted),
            LoopBody::Blocks(body) => match body.execute(slots, ctx, &self.inlined, interrupted)? {
                BlockResult::Exited(ip) => Ok(ip),
                BlockResult::Returned(_) => unreachable!("OSR graph has no PHP return"),
            },
        }
    }
}

impl LinearLoop {
    fn compile(oa: &OpArray, plan: &LoopPlan, slots: Slots<'_>) -> Option<Self> {
        let header_ip = u32::try_from(plan.header_ip).ok()?;
        let exit_ip = u32::try_from(plan.backedge_ip.checked_add(1)?).ok()?;
        let branch = oa.ops.get(plan.backedge_ip)?;
        if branch.code != Opcode::JmpNz
            || branch.jmp != header_ip
            || !matches!(plan.exits.as_slice(), [(ip, _)] if *ip == exit_ip)
            || !plan
                .reachable
                .iter()
                .copied()
                .eq(plan.header_ip..=plan.backedge_ip)
            || plan
                .slots
                .iter()
                .any(|&(_, ty)| !matches!(ty, INTEGER | BOOLEAN))
        {
            return None;
        }
        let (_, body) = plan.reachable.split_last()?;
        let steps = steps(oa, slots, body)?;
        let condition = Word::from_operand(oa, slots, branch.op1, BOOLEAN)?;
        Some(Self {
            accumulation: AccumulatorLoop::compile(&steps, condition),
            counter: CounterLoop::compile(&steps, condition),
            steps,
            condition,
            header_ip,
            exit_ip,
        })
    }

    pub(super) fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        ctx: &mut JitCtx,
        inlined: &[InlineCall],
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<u32, u32> {
        if let Some(accumulation) = &self.accumulation {
            return accumulation
                .execute(slots, self.header_ip, interrupted)
                .map(|()| self.exit_ip);
        }
        if let Some(counter) = &self.counter {
            return counter
                .execute(slots, self.header_ip, JIT_POLL_INTERVAL, interrupted)
                .map(|()| self.exit_ip);
        }
        let mut countdown = JIT_POLL_INTERVAL;
        loop {
            run_steps(&self.steps, slots, ctx, inlined)?;
            if self.condition.read(slots) == 0 {
                return Ok(self.exit_ip);
            }
            if poll_taken_edge(&mut countdown, &mut interrupted) {
                return Err(self.header_ip);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_function_counter_polls_the_initial_taken_edge() {
        let counter = CountedFunction {
            prefix: Vec::new(),
            initial_check: Step::Compare {
                target: 1,
                condition: Comparison::Less,
                left: Word::Slot(0),
                right: Word::Literal(1_000_000),
            },
            counter: CounterLoop {
                index: UpdateSlots {
                    value: 0,
                    temporary: None,
                },
                increment: 1,
                limit: Word::Literal(1_000_000),
                comparison: 1,
                overflow_ip: 4,
            },
            header_ip: 3,
            suffix: ReturnPath {
                steps: Vec::new(),
                result: Word::Slot(0),
            },
        };
        let mut slots = [0; MAX_JIT_SLOTS];
        assert_eq!(
            counter.execute(&mut slots, &mut JitCtx::new(0, 0), &[], || true),
            Err(3)
        );
        assert_eq!(slots[0], JIT_POLL_INTERVAL - 1);
        assert_eq!(slots[1], 1);
    }

    #[test]
    fn integer_counter_keeps_stepwise_slots_on_normal_overflow_and_poll_exits() {
        let compare = Step::Compare {
            target: 2,
            condition: Comparison::Less,
            left: Word::Slot(0),
            right: Word::Slot(3),
        };
        let cases = [
            vec![
                Step::Update {
                    target: 0,
                    result: None,
                    result_is_old: false,
                    operator: Arithmetic::Add,
                    right: Word::Literal(2),
                    resume_ip: 8,
                },
                compare,
            ],
            vec![
                Step::Calculate {
                    target: 1,
                    operator: Arithmetic::Add,
                    left: Word::Slot(0),
                    right: Word::Literal(2),
                    resume_ip: 8,
                },
                Step::Assign {
                    target: 0,
                    result: None,
                    source: Word::Slot(1),
                },
                compare,
            ],
        ];
        let condition = Word::Slot(2);
        for steps in cases {
            let mut code = LinearLoop {
                steps,
                condition,
                accumulation: None,
                counter: None,
                header_ip: 7,
                exit_ip: 13,
            };
            for (start, limit, expected) in [
                (0, 7, Ok(13)),
                (i64::MAX, i64::MAX, Err(8)),
                (i64::MAX - 3, i64::MAX, Err(8)),
                (0, 1_000_000, Err(7)),
            ] {
                let mut stepwise = [31; MAX_JIT_SLOTS];
                stepwise[0] = start;
                stepwise[3] = limit;
                let mut fast = stepwise;
                code.counter = None;
                assert_eq!(
                    code.execute(&mut stepwise, &mut JitCtx::new(0, 0), &[], || true),
                    expected
                );
                code.counter = Some(CounterLoop::compile(&code.steps, condition).unwrap());
                assert_eq!(
                    code.execute(&mut fast, &mut JitCtx::new(0, 0), &[], || true),
                    expected
                );
                assert_eq!(fast, stepwise);
            }
        }
    }

    #[test]
    fn integer_updates_preserve_result_order_and_leave_both_slots_on_overflow() {
        for (operator, old, rhs, post, expected) in [
            (Arithmetic::Add, 5, 1, true, Some((6, 5))),
            (Arithmetic::Subtract, 6, 1, false, Some((5, 5))),
            (Arithmetic::Multiply, 5, 2, false, Some((10, 10))),
            (Arithmetic::Add, i64::MAX, 1, true, None),
            (Arithmetic::Subtract, i64::MIN, 1, false, None),
            (Arithmetic::Multiply, i64::MAX, 2, false, None),
        ] {
            let step = Step::Update {
                target: 0,
                result: Some(1),
                result_is_old: post,
                operator,
                right: Word::Literal(rhs),
                resume_ip: 7,
            };
            let mut slots = [31; MAX_JIT_SLOTS];
            slots[0] = old;
            let result = run_steps(&[step], &mut slots, &mut JitCtx::new(0, 0), &[]);
            assert_eq!(result, expected.map(|_| ()).ok_or(7));
            assert_eq!((slots[0], slots[1]), expected.unwrap_or((old, 31)));
        }
    }

    #[test]
    fn integer_loop_local_updates_match_stepwise_slots_on_every_exit() {
        let steps = vec![
            Step::Calculate {
                target: 2,
                operator: Arithmetic::Add,
                left: Word::Slot(0),
                right: Word::Slot(1),
                resume_ip: 7,
            },
            Step::Assign {
                target: 0,
                result: None,
                source: Word::Slot(2),
            },
            Step::Calculate {
                target: 3,
                operator: Arithmetic::Add,
                left: Word::Slot(1),
                right: Word::Literal(2),
                resume_ip: 9,
            },
            Step::Assign {
                target: 1,
                result: None,
                source: Word::Slot(3),
            },
            Step::Compare {
                target: 4,
                condition: Comparison::Less,
                left: Word::Slot(1),
                right: Word::Slot(5),
            },
        ];
        let condition = Word::Slot(4);
        let mut code = LinearLoop {
            steps,
            condition,
            accumulation: None,
            counter: None,
            header_ip: 7,
            exit_ip: 13,
        };
        for (sum, index, limit, expected) in [
            (10, 0, 5, Ok(13)),
            (i64::MAX, 1, 10, Err(7)),
            (i64::MAX - 3, 1, 10, Err(7)),
            (i64::MIN, i64::MAX, i64::MAX, Err(9)),
            (i64::MIN, i64::MAX - 3, i64::MAX, Err(9)),
            (0, 0, 1_000_000, Err(7)),
        ] {
            let mut stepwise = [17; MAX_JIT_SLOTS];
            stepwise[0] = sum;
            stepwise[1] = index;
            stepwise[5] = limit;
            let mut fast = stepwise;
            code.accumulation = None;
            assert_eq!(
                code.execute(&mut stepwise, &mut JitCtx::new(0, 0), &[], || true),
                expected
            );
            code.accumulation = Some(AccumulatorLoop::compile(&code.steps, condition).unwrap());
            assert_eq!(
                code.execute(&mut fast, &mut JitCtx::new(0, 0), &[], || true),
                expected
            );
            assert_eq!(fast, stepwise);
        }
    }

    #[test]
    fn integer_loop_polls_only_taken_edges_and_resumes_at_the_header() {
        let code = LinearLoop {
            steps: vec![Step::Calculate {
                target: 0,
                operator: Arithmetic::Add,
                left: Word::Slot(0),
                right: Word::Literal(1),
                resume_ip: 7,
            }],
            condition: Word::Slot(1),
            accumulation: None,
            counter: None,
            header_ip: 7,
            exit_ip: 9,
        };
        let mut slots = [0; MAX_JIT_SLOTS];
        assert_eq!(
            code.execute(&mut slots, &mut JitCtx::new(0, 0), &[], || panic!(
                "untaken edge"
            )),
            Ok(9)
        );
        assert_eq!(slots[0], 1);
        slots[1] = 1;
        let mut polls = 0;
        assert_eq!(
            code.execute(&mut slots, &mut JitCtx::new(0, 0), &[], || {
                polls += 1;
                polls == 2
            }),
            Err(7)
        );
        assert_eq!(slots[0], 1 + 2 * JIT_POLL_INTERVAL);
    }
}
