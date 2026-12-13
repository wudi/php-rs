//! Shared machine-code lowering for scalar regions.

use cranelift_codegen::ir::{
    AbiParam, Block as ClifBlock, InstBuilder, MachMemFlags, MemFlagsData, SigRef, Signature,
    Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::{FunctionBuilder, Variable};

use super::{
    Arithmetic, BOOLEAN, BlockExit, BlockFunction, BlockTarget, Body, Builtin, Comparison, FLOAT,
    FloatArithmetic, FloatInput, Function, INTEGER, InlineBody, InlineCall, InlineTarget,
    ReturnPath, Step, Truth, Word,
};
use crate::jit::{JIT_POLL_INTERVAL, analyze::BuiltinIntrinsicKind};

impl BlockFunction {
    pub(crate) fn lower_native(
        &self,
        builder: &mut FunctionBuilder<'_>,
        slot_count: usize,
        inlined: &[InlineCall],
    ) -> Option<()> {
        let mut lower = Lowering::new(builder, slot_count)?;
        let builder = &mut *lower.builder;
        let countdown = builder.declare_var(types::I64);
        let interval = builder.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        builder.def_var(countdown, interval);
        let mut poll_sig = Signature::new(builder.func.signature.call_conv);
        poll_sig.returns.push(AbiParam::new(types::I8));
        let poll_sig = builder.import_signature(poll_sig);
        let targets: Vec<_> = self
            .blocks
            .iter()
            .map(|block| {
                let target = builder.create_block();
                let back_edge = self
                    .poll_targets
                    .binary_search(&block.start_ip)
                    .is_ok()
                    .then(|| builder.create_block());
                (target, back_edge)
            })
            .collect();
        builder.ins().jump(targets.first()?.0, &[]);
        for (index, block) in self.blocks.iter().enumerate() {
            lower.builder.switch_to_block(targets[index].0);
            lower.steps(&block.steps, inlined)?;
            lower.terminate(&targets, index, &block.exit)?;
        }
        for (&(target, edge), block) in targets.iter().zip(&self.blocks) {
            if let Some(edge) = edge {
                lower.poll_edge(poll_sig, countdown, edge, target, block.start_ip);
            }
        }
        lower.emit_exits();
        Some(())
    }
}

impl Function {
    pub(crate) fn lower_native(
        &self,
        builder: &mut FunctionBuilder<'_>,
        slot_count: usize,
    ) -> Option<()> {
        if let Body::Blocks(graph) = &self.body {
            return graph.lower_native(builder, slot_count, &self.inlined);
        }
        let mut lower = Lowering::new(builder, slot_count)?;
        let value = lower.function_value(self)?;
        lower.return_value(value);
        lower.emit_exits();
        Some(())
    }
}

struct Lowering<'b, 'f> {
    builder: &'b mut FunctionBuilder<'f>,
    input: Value,
    poll: Value,
    slots: Vec<Variable>,
    exits: Vec<(ClifBlock, u32, bool)>,
    inline_resume: Option<u32>,
}

impl<'b, 'f> Lowering<'b, 'f> {
    fn new(builder: &'b mut FunctionBuilder<'f>, slot_count: usize) -> Option<Self> {
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let &[input, poll] = builder.block_params(entry) else {
            return None;
        };
        let slots = (0..slot_count)
            .map(|index| {
                let slot = builder.declare_var(types::I64);
                let value = builder.ins().load(
                    types::I64,
                    MachMemFlags::trusted(),
                    input,
                    (index * size_of::<i64>()) as i32,
                );
                builder.def_var(slot, value);
                slot
            })
            .collect();
        Some(Self {
            builder,
            input,
            poll,
            slots,
            exits: Vec::new(),
            inline_resume: None,
        })
    }

    fn steps(&mut self, steps: &[Step], inlined: &[InlineCall]) -> Option<()> {
        for &step in steps {
            if let Step::Inline {
                target,
                index,
                resume_ip,
            } = step
            {
                let value = self.inline(inlined.get(index)?, resume_ip)?;
                match target {
                    InlineTarget::Scalar(slot) => self.write(slot, value)?,
                    InlineTarget::Discard => {}
                    InlineTarget::String(_) => return None,
                }
            } else {
                self.step(step)?;
            }
        }
        Some(())
    }

    fn inline(&mut self, call: &InlineCall, resume_ip: u32) -> Option<Value> {
        let InlineBody::Function {
            code,
            slot_count,
            parameters,
            literals: None,
        } = &call.body
        else {
            return None;
        };
        if !parameters.is_empty() || code.owns_strings || call.args.len() > *slot_count {
            return None;
        }
        // All guards inside an inline tree replay the outer INIT_CALL.
        // Keep the caller variables intact until the helper has returned.
        let outer = self.inline_resume;
        self.inline_resume = Some(outer.unwrap_or(resume_ip));
        let caller = self.slots.clone();
        if !call.preparation.is_empty() {
            for slot in &mut self.slots {
                let value = self.builder.use_var(*slot);
                *slot = self.builder.declare_var(types::I64);
                self.builder.def_var(*slot, value);
            }
            self.steps(&call.preparation, &[])?;
        }
        let mut locals = Vec::with_capacity(*slot_count);
        for index in 0..*slot_count {
            let slot = self.builder.declare_var(types::I64);
            let value = match call.args.get(index) {
                Some(&arg) => self.word(arg)?,
                None => self.builder.ins().iconst(types::I64, 0),
            };
            self.builder.def_var(slot, value);
            locals.push(slot);
        }
        let prepared = std::mem::replace(&mut self.slots, locals);
        let result = self.function_value(code)?;
        self.slots = caller;
        if !call.preparation.is_empty() {
            for (&slot, temp) in self.slots.iter().zip(prepared) {
                let value = self.builder.use_var(temp);
                self.builder.def_var(slot, value);
            }
        }
        self.inline_resume = outer;
        Some(result)
    }

    fn function_value(&mut self, function: &Function) -> Option<Value> {
        let inlined = &function.inlined;
        match &function.body {
            Body::Straight(path) => self.path_value(path, inlined),
            Body::Split {
                prefix,
                condition,
                when_zero,
                otherwise,
            } => {
                self.steps(prefix, inlined)?;
                let condition = self.word(*condition)?;
                let zero = self.builder.create_block();
                let nonzero = self.builder.create_block();
                let join = self.builder.create_block();
                let result = self.builder.declare_var(types::I64);
                self.builder.ins().brif(condition, nonzero, &[], zero, &[]);
                for (block, path) in [(zero, when_zero), (nonzero, otherwise)] {
                    self.builder.switch_to_block(block);
                    let value = self.path_value(path, inlined)?;
                    self.builder.def_var(result, value);
                    self.builder.ins().jump(join, &[]);
                }
                self.builder.switch_to_block(join);
                Some(self.builder.use_var(result))
            }
            _ => None,
        }
    }

    fn path_value(&mut self, path: &ReturnPath, inlined: &[InlineCall]) -> Option<Value> {
        self.steps(&path.steps, inlined)?;
        self.word(path.result)
    }

    fn return_value(&mut self, value: Value) {
        // On success the function uses word zero for the scalar result. Guard
        // exits preserve the slot layout so the interpreter can resume.
        self.builder
            .ins()
            .store(MachMemFlags::trusted(), value, self.input, 0);
        let status = self.builder.ins().iconst(types::I64, 0);
        self.builder.ins().return_(&[status]);
    }

    fn word(&mut self, word: Word) -> Option<Value> {
        match word {
            Word::Slot(index) => Some(self.builder.use_var(*self.slots.get(index)?)),
            Word::Literal(value) => Some(self.builder.ins().iconst(types::I64, value)),
            Word::WidenIntSlot(index) => {
                let word = self.builder.use_var(*self.slots.get(index)?);
                let float = self.float_value(word, FloatInput::Integer);
                Some(self.float_bits(float))
            }
            Word::StringLiteral(_) => None,
        }
    }

    fn write(&mut self, index: usize, value: Value) -> Option<()> {
        self.builder.def_var(*self.slots.get(index)?, value);
        Some(())
    }

    fn bool_word(&mut self, value: Value) -> Value {
        self.builder.ins().uextend(types::I64, value)
    }

    fn float_value(&mut self, word: Value, encoding: FloatInput) -> Value {
        match encoding {
            FloatInput::Bits => self
                .builder
                .ins()
                .bitcast(types::F64, MemFlagsData::new(), word),
            FloatInput::Integer => self.builder.ins().fcvt_from_sint(types::F64, word),
        }
    }

    fn float_bits(&mut self, value: Value) -> Value {
        self.builder
            .ins()
            .bitcast(types::I64, MemFlagsData::new(), value)
    }

    fn truth_word(&mut self, input: Truth, resume_ip: u32) -> Option<Value> {
        let word = self.word(input.word)?;
        match input.ty {
            INTEGER | BOOLEAN => Some(word),
            FLOAT => {
                let float = self.float_value(word, FloatInput::Bits);
                let is_nan = self.builder.ins().fcmp(FloatCC::Unordered, float, float);
                self.deopt_if(is_nan, resume_ip);
                let zero = self.builder.ins().f64const(0.0);
                let nonzero = self.builder.ins().fcmp(FloatCC::NotEqual, float, zero);
                Some(self.bool_word(nonzero))
            }
            _ => None,
        }
    }

    fn arithmetic(
        &mut self,
        operator: Arithmetic,
        left: Value,
        right: Value,
        resume_ip: u32,
    ) -> Option<Value> {
        let ins = self.builder.ins();
        let (value, overflow) = match operator {
            Arithmetic::Add => ins.sadd_overflow(left, right),
            Arithmetic::Subtract => ins.ssub_overflow(left, right),
            Arithmetic::Multiply => ins.smul_overflow(left, right),
            Arithmetic::BitAnd => return Some(ins.band(left, right)),
            Arithmetic::BitOr => return Some(ins.bor(left, right)),
            Arithmetic::BitXor => return Some(ins.bxor(left, right)),
            Arithmetic::Remainder => {
                let zero = ins.icmp_imm_s(IntCC::Equal, right, 0);
                self.deopt_if(zero, resume_ip);
                // Signed remainder is defined for i64::MIN with a divisor of
                // -1. Its result is zero, even though the quotient overflows.
                return Some(self.builder.ins().srem(left, right));
            }
            Arithmetic::ShiftLeft | Arithmetic::ShiftRight => {
                return Some(self.shift(operator, left, right, resume_ip));
            }
            Arithmetic::Float {
                operator,
                left: left_encoding,
                right: right_encoding,
            } => {
                let left = self.float_value(left, left_encoding);
                let right = self.float_value(right, right_encoding);
                return Some(self.float_arithmetic(operator, left, right, resume_ip));
            }
        };
        // Overflow leaves the destination untouched. Only the preceding
        // instructions are visible when PHP re-executes this opcode.
        self.deopt_if(overflow, resume_ip);
        Some(value)
    }

    fn shift(&mut self, operator: Arithmetic, left: Value, right: Value, resume_ip: u32) -> Value {
        let negative = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, right, 0);
        self.deopt_if(negative, resume_ip);
        // Machine shifts mask the count. PHP returns zero for an oversized
        // left shift and sign-extends the original value for a right shift.
        let last_bit = i64::from(i64::BITS - 1);
        if matches!(operator, Arithmetic::ShiftRight) {
            let cap = self.builder.ins().iconst(types::I64, last_bit);
            let count = self.builder.ins().smin(right, cap);
            self.builder.ins().sshr(left, count)
        } else {
            let oversized =
                self.builder
                    .ins()
                    .icmp_imm_s(IntCC::SignedGreaterThan, right, last_bit);
            let shifted = self.builder.ins().ishl(left, right);
            let zero = self.builder.ins().iconst(types::I64, 0);
            self.builder.ins().select(oversized, zero, shifted)
        }
    }

    fn float_arithmetic(
        &mut self,
        operator: FloatArithmetic,
        left: Value,
        right: Value,
        resume_ip: u32,
    ) -> Value {
        let value = match operator {
            FloatArithmetic::Add => self.builder.ins().fadd(left, right),
            FloatArithmetic::Subtract => self.builder.ins().fsub(left, right),
            FloatArithmetic::Multiply => self.builder.ins().fmul(left, right),
            FloatArithmetic::Divide => {
                let zero = self.builder.ins().f64const(0.0);
                let is_zero = self.builder.ins().fcmp(FloatCC::Equal, right, zero);
                self.deopt_if(is_zero, resume_ip);
                self.builder.ins().fdiv(left, right)
            }
        };
        self.checked_float_bits(value, resume_ip)
    }

    fn checked_float_bits(&mut self, value: Value, resume_ip: u32) -> Value {
        // Packed doubles in PHP expose NaN bits. Let the VM produce those
        // bits at the original opcode, before committing the destination.
        let is_nan = self.builder.ins().fcmp(FloatCC::Unordered, value, value);
        self.deopt_if(is_nan, resume_ip);
        self.float_bits(value)
    }

    fn float_comparison(&mut self, condition: Comparison, left: Value, right: Value) -> Value {
        let cc = match condition {
            Comparison::Equal => FloatCC::Equal,
            Comparison::NotEqual => FloatCC::NotEqual,
            Comparison::Less => FloatCC::LessThan,
            Comparison::LessOrEqual => FloatCC::LessThanOrEqual,
            Comparison::ThreeWay => {
                let equal = self.builder.ins().fcmp(FloatCC::Equal, left, right);
                let less = self.builder.ins().fcmp(FloatCC::LessThan, left, right);
                return self.three_way(equal, less);
            }
        };
        let compared = self.builder.ins().fcmp(cc, left, right);
        self.bool_word(compared)
    }

    fn integer_comparison(&mut self, condition: Comparison, left: Value, right: Value) -> Value {
        let cc = match condition {
            Comparison::Equal => IntCC::Equal,
            Comparison::NotEqual => IntCC::NotEqual,
            Comparison::Less => IntCC::SignedLessThan,
            Comparison::LessOrEqual => IntCC::SignedLessThanOrEqual,
            Comparison::ThreeWay => {
                let equal = self.builder.ins().icmp(IntCC::Equal, left, right);
                let less = self.builder.ins().icmp(IntCC::SignedLessThan, left, right);
                return self.three_way(equal, less);
            }
        };
        let compared = self.builder.ins().icmp(cc, left, right);
        self.bool_word(compared)
    }

    fn three_way(&mut self, equal: Value, less: Value) -> Value {
        let zero = self.builder.ins().iconst(types::I64, 0);
        let negative = self.builder.ins().iconst(types::I64, -1);
        let positive = self.builder.ins().iconst(types::I64, 1);
        let nonzero = self.builder.ins().select(less, negative, positive);
        self.builder.ins().select(equal, zero, nonzero)
    }

    fn builtin(&mut self, function: Builtin, resume_ip: u32) -> Option<Value> {
        let value = match function {
            Builtin::AbsInt(argument) => {
                let value = self.word(argument)?;
                let minimum = self.builder.ins().icmp_imm_s(IntCC::Equal, value, i64::MIN);
                self.deopt_if(minimum, resume_ip);
                self.builder.ins().iabs(value)
            }
            Builtin::IntDiv(left, right) => {
                let left = self.word(left)?;
                let right = self.word(right)?;
                let zero = self.builder.ins().icmp_imm_s(IntCC::Equal, right, 0);
                let negative_one = self.builder.ins().icmp_imm_s(IntCC::Equal, right, -1);
                let minimum = self.builder.ins().icmp_imm_s(IntCC::Equal, left, i64::MIN);
                let overflow = self.builder.ins().band(minimum, negative_one);
                let invalid = self.builder.ins().bor(zero, overflow);
                self.deopt_if(invalid, resume_ip);
                self.builder.ins().sdiv(left, right)
            }
            Builtin::IntMinMax {
                left,
                right,
                minimum,
            } => {
                let left = self.word(left)?;
                let right = self.word(right)?;
                if minimum {
                    self.builder.ins().smin(left, right)
                } else {
                    self.builder.ins().smax(left, right)
                }
            }
            Builtin::Float {
                kind,
                argument,
                encoding,
            } => {
                let word = self.word(argument)?;
                return self.float_builtin(kind, word, encoding, resume_ip);
            }
            _ => return None,
        };
        Some(value)
    }

    fn float_builtin(
        &mut self,
        kind: BuiltinIntrinsicKind,
        word: Value,
        encoding: FloatInput,
        resume_ip: u32,
    ) -> Option<Value> {
        use BuiltinIntrinsicKind::*;
        if matches!(kind, IsNan | IsFinite | IsInfinite) {
            if matches!(encoding, FloatInput::Integer) {
                return Some(
                    self.builder
                        .ins()
                        .iconst(types::I64, i64::from(kind == IsFinite)),
                );
            }
            let magnitude = self.builder.ins().band_imm_s(word, i64::MAX);
            let cc = match kind {
                IsNan => IntCC::UnsignedGreaterThan,
                IsFinite => IntCC::UnsignedLessThan,
                _ => IntCC::Equal,
            };
            let result =
                self.builder
                    .ins()
                    .icmp_imm_s(cc, magnitude, f64::INFINITY.to_bits() as i64);
            return Some(self.bool_word(result));
        }
        let float = self.float_value(word, encoding);
        let result = match kind {
            Abs => {
                let absolute = self.builder.ins().fabs(float);
                return Some(self.float_bits(absolute));
            }
            Sqrt => self.builder.ins().sqrt(float),
            Floor => self.builder.ins().floor(float),
            Ceil => self.builder.ins().ceil(float),
            _ => return None,
        };
        Some(self.checked_float_bits(result, resume_ip))
    }

    fn deopt_if(&mut self, condition: Value, resume_ip: u32) {
        let success = self.builder.create_block();
        let deopt = self.exit(self.inline_resume.unwrap_or(resume_ip), true);
        self.builder.ins().brif(condition, deopt, &[], success, &[]);
        self.builder.switch_to_block(success);
    }

    fn step(&mut self, step: Step) -> Option<()> {
        match step {
            Step::Assign {
                target,
                result,
                source,
            } => {
                let value = self.word(source)?;
                self.write(target, value)?;
                if let Some(result) = result {
                    self.write(result, value)?;
                }
            }
            Step::Calculate {
                target,
                operator,
                left,
                right,
                resume_ip,
            } => {
                let lhs = self.word(left)?;
                let rhs = self.word(right)?;
                let value = self.arithmetic(operator, lhs, rhs, resume_ip)?;
                self.write(target, value)?;
            }
            Step::Update {
                target,
                result,
                result_is_old,
                operator,
                right,
                resume_ip,
            } => {
                let old = self.word(Word::Slot(target))?;
                let rhs = self.word(right)?;
                let value = self.arithmetic(operator, old, rhs, resume_ip)?;
                self.write(target, value)?;
                if let Some(result) = result {
                    self.write(result, if result_is_old { old } else { value })?;
                }
            }
            Step::Compare {
                target,
                condition,
                left,
                right,
            } => {
                let left = self.word(left)?;
                let right = self.word(right)?;
                let value = self.integer_comparison(condition, left, right);
                self.write(target, value)?;
            }
            Step::CompareFloat {
                target,
                condition,
                left: (left, left_encoding),
                right: (right, right_encoding),
            } => {
                let left = self.word(left)?;
                let right = self.word(right)?;
                let left = self.float_value(left, left_encoding);
                let right = self.float_value(right, right_encoding);
                let value = self.float_comparison(condition, left, right);
                self.write(target, value)?;
            }
            Step::Truth {
                target,
                input,
                invert,
                resume_ip,
            } => {
                let input = self.truth_word(input, resume_ip)?;
                let cc = if invert {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let tested = self.builder.ins().icmp_imm_s(cc, input, 0);
                let value = self.bool_word(tested);
                self.write(target, value)?;
            }
            Step::BitNot { target, value } => {
                let input = self.word(value)?;
                let value = self.builder.ins().bnot(input);
                self.write(target, value)?;
            }
            Step::CastIntToFloat { target, value } => {
                let value = self.word(value)?;
                let value = self.float_value(value, FloatInput::Integer);
                let bits = self.float_bits(value);
                self.write(target, bits)?;
            }
            Step::Builtin {
                target,
                function,
                resume_ip,
            } => {
                let value = self.builtin(function, resume_ip)?;
                self.write(target, value)?;
            }
            _ => return None,
        }
        Some(())
    }

    fn terminate(
        &mut self,
        targets: &[(ClifBlock, Option<ClifBlock>)],
        index: usize,
        exit: &BlockExit,
    ) -> Option<()> {
        let (condition, when_zero, otherwise) = match *exit {
            BlockExit::Return(word) => {
                let value = self.word(word)?;
                self.return_value(value);
                return Some(());
            }
            BlockExit::Jump(target) => {
                let target = self.target(targets, index, target)?;
                self.builder.ins().jump(target, &[]);
                return Some(());
            }
            BlockExit::Branch {
                condition,
                when_zero,
                otherwise,
            } => (self.word(condition)?, when_zero, otherwise),
            BlockExit::TruthBranch {
                input,
                output,
                when_zero,
                otherwise,
                resume_ip,
            } => {
                let condition = self.truth_word(input, resume_ip)?;
                if let Some(output) = output {
                    let truth = self.builder.ins().icmp_imm_s(IntCC::NotEqual, condition, 0);
                    let value = self.bool_word(truth);
                    self.write(output, value)?;
                }
                (condition, when_zero, otherwise)
            }
            _ => return None,
        };
        let when_zero = self.target(targets, index, when_zero)?;
        let otherwise = self.target(targets, index, otherwise)?;
        self.builder
            .ins()
            .brif(condition, otherwise, &[], when_zero, &[]);
        Some(())
    }

    fn target(
        &mut self,
        targets: &[(ClifBlock, Option<ClifBlock>)],
        index: usize,
        target: BlockTarget,
    ) -> Option<ClifBlock> {
        match target {
            BlockTarget::Internal(next) if next <= index => targets.get(next)?.1,
            BlockTarget::Internal(next) => Some(targets.get(next)?.0),
            BlockTarget::Exit(ip) => Some(self.exit(ip, false)),
        }
    }

    fn poll_edge(
        &mut self,
        poll_sig: SigRef,
        countdown: Variable,
        edge: ClifBlock,
        target: ClifBlock,
        header_ip: u32,
    ) {
        let poll = self.builder.create_block();
        self.builder.switch_to_block(edge);
        let remaining = self.builder.use_var(countdown);
        let remaining = self.builder.ins().iadd_imm_s(remaining, -1);
        self.builder.def_var(countdown, remaining);
        self.builder.ins().brif(remaining, target, &[], poll, &[]);
        self.builder.switch_to_block(poll);
        let interval = self.builder.ins().iconst(types::I64, JIT_POLL_INTERVAL);
        self.builder.def_var(countdown, interval);
        let call = self.builder.ins().call_indirect(poll_sig, self.poll, &[]);
        let interrupted = self.builder.inst_results(call)[0];
        let deopt = self.exit(header_ip, true);
        self.builder
            .ins()
            .brif(interrupted, deopt, &[], target, &[]);
    }

    fn exit(&mut self, ip: u32, deopt: bool) -> ClifBlock {
        let block = self.builder.create_block();
        self.exits.push((block, ip, deopt));
        block
    }

    fn emit_exits(&mut self) {
        for &(block, ip, deopt) in &self.exits {
            self.builder.switch_to_block(block);
            // The VM selects the valid PHP slots for this exit. Every slot
            // holds a scalar word, with doubles stored as their raw bits.
            for (index, &slot) in self.slots.iter().enumerate() {
                let value = self.builder.use_var(slot);
                self.builder.ins().store(
                    MachMemFlags::trusted(),
                    value,
                    self.input,
                    (index * size_of::<i64>()) as i32,
                );
            }
            let status = (i64::from(deopt) << 32) | i64::from(ip);
            let result = self.builder.ins().iconst(types::I64, status);
            self.builder.ins().return_(&[result]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::{MAX_JIT_SLOTS, safe_scalar::Block};
    use crate::jit_native::NativeCode;

    extern "C" fn keep_running() -> u8 {
        0
    }

    extern "C" fn interrupt() -> u8 {
        1
    }

    #[test]
    fn nested_guards_resume_before_argument_preparation_with_caller_slots() {
        let helper = |steps, inlined, argument, preparation| InlineCall {
            body: InlineBody::Function {
                code: Function {
                    body: Body::Straight(ReturnPath {
                        steps,
                        result: Word::Slot(1),
                    }),
                    inlined,
                    owns_strings: false,
                },
                slot_count: 2,
                literals: None,
                parameters: vec![],
            },
            args: vec![argument],
            preparation,
        };
        let add = |left, target, resume_ip| Step::Calculate {
            target,
            operator: Arithmetic::Add,
            left: Word::Slot(left),
            right: Word::Literal(1),
            resume_ip,
        };
        let call = |target, resume_ip| Step::Inline {
            target: InlineTarget::Scalar(target),
            index: 0,
            resume_ip,
        };
        let inner = helper(vec![add(0, 1, 2)], vec![], Word::Slot(0), vec![]);
        let outer = helper(
            vec![call(1, 5)],
            vec![inner],
            Word::Slot(3),
            vec![add(0, 3, 19)],
        );
        let graph = BlockFunction {
            blocks: vec![Block {
                start_ip: 16,
                steps: vec![add(1, 1, 16), call(2, 18)],
                exit: BlockExit::Jump(BlockTarget::Exit(24)),
            }],
            poll_targets: vec![],
            branch_accumulator: None,
        };
        let code = NativeCode::compile_loop(&graph, 4, &[outer]).expect("nested inlines");
        let mut slots = [0; MAX_JIT_SLOTS];
        for input in [i64::MAX, i64::MAX - 1] {
            slots[..5].copy_from_slice(&[input, 10, 99, 88, 77]);
            assert_eq!(code.execute(&mut slots, keep_running), Err(18));
            assert_eq!(&slots[..5], &[input, 11, 99, 88, 77]);
        }
        slots[..5].copy_from_slice(&[3, 10, 99, 88, 77]);
        assert_eq!(code.execute(&mut slots, keep_running), Ok(24));
        assert_eq!(&slots[..5], &[3, 11, 5, 4, 77]);
    }

    #[test]
    fn native_function_returns_scalar_and_preserves_slots_on_overflow() {
        let function = Function {
            body: Body::Split {
                prefix: vec![Step::Assign {
                    target: 2,
                    result: None,
                    source: Word::Literal(19),
                }],
                condition: Word::Slot(1),
                when_zero: ReturnPath {
                    steps: vec![],
                    result: Word::Slot(2),
                },
                otherwise: ReturnPath {
                    steps: vec![Step::Calculate {
                        target: 2,
                        operator: Arithmetic::Add,
                        left: Word::Slot(0),
                        right: Word::Slot(2),
                        resume_ip: 5,
                    }],
                    result: Word::Slot(2),
                },
            },
            inlined: vec![],
            owns_strings: false,
        };
        let code = NativeCode::compile_function(&function, 3).expect("native scalar function");
        let mut slots = [0; MAX_JIT_SLOTS];
        slots[..4].copy_from_slice(&[i64::MAX, 0, 0, 99]);
        assert_eq!(code.execute(&mut slots, keep_running), Ok(0));
        assert_eq!(slots[0], 19);

        slots[..4].copy_from_slice(&[3, 1, 0, 99]);
        assert_eq!(code.execute(&mut slots, keep_running), Ok(0));
        assert_eq!(slots[0], 22);

        slots[..4].copy_from_slice(&[i64::MAX, 1, 0, 99]);
        assert_eq!(code.execute(&mut slots, keep_running), Err(5));
        assert_eq!(&slots[..4], &[i64::MAX, 1, 19, 99]);
    }

    #[test]
    fn native_leaf_deadline_promotes_once_and_releases_its_checked_snapshot() {
        use std::sync::Arc;

        use crate::jit::{
            FunctionEntry,
            native_leaf::{BATCH_DEADLINE, NativeLeaf},
        };

        let function = Function {
            body: Body::Straight(ReturnPath {
                steps: vec![],
                result: Word::Slot(0),
            }),
            inlined: vec![],
            owns_strings: false,
        };
        let leaf = Arc::new(NativeLeaf::new(function, 1, Some(Arc::default())));
        let FunctionEntry::Tiered { checked, .. } = leaf.bind() else {
            panic!("new leaf must start checked");
        };
        let weak = Arc::downgrade(&checked);
        for _ in 1..BATCH_DEADLINE {
            assert_eq!(leaf.record_completion(&checked, false), (0, 0));
        }
        assert!(leaf.native().is_none());
        let compiled = std::thread::scope(|scope| {
            let workers = std::array::from_fn::<_, 4, _>(|_| {
                scope.spawn(|| leaf.record_completion(&checked, false))
            });
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap().0)
                .sum::<u64>()
        });
        assert_eq!(compiled, 1);

        let FunctionEntry::Native(native) = leaf.bind() else {
            panic!("compiled leaf must bind as native");
        };
        drop(checked);
        assert!(weak.upgrade().is_none());
        let mut slots = [0; MAX_JIT_SLOTS];
        slots[0] = 19;
        assert_eq!(native.execute(&mut slots, keep_running), Ok(0));
        assert_eq!(slots[0], 19);
    }

    #[test]
    fn native_leaf_group_publishes_supported_entries_and_keeps_code_alive() {
        use std::sync::Arc;

        use crate::jit::{
            FunctionEntry,
            native_leaf::{BATCH_SIZE, NATIVE_LEAF_THRESHOLD, NativeBatch, NativeLeaf},
        };

        let batch = Arc::new(NativeBatch::default());
        let leaves: Vec<_> = (0..BATCH_SIZE)
            .map(|index| {
                let function = Function {
                    body: Body::Straight(ReturnPath {
                        steps: vec![],
                        result: Word::Literal(index as i64),
                    }),
                    inlined: vec![],
                    owns_strings: false,
                };
                let slot_count = if index == 0 { MAX_JIT_SLOTS + 1 } else { 1 };
                Arc::new(NativeLeaf::new(function, slot_count, Some(batch.clone())))
            })
            .collect();
        for (index, leaf) in leaves.iter().enumerate() {
            let FunctionEntry::Tiered { checked, .. } = leaf.bind() else {
                panic!("new leaf must start checked");
            };
            for _ in 1..NATIVE_LEAF_THRESHOLD {
                assert_eq!(leaf.record_completion(&checked, false), (0, 0));
            }
            let promotions = leaf.record_completion(&checked, false);
            if index + 1 == BATCH_SIZE {
                assert_eq!(promotions, ((BATCH_SIZE - 1) as u64, 1));
            } else {
                assert_eq!(promotions, (0, 0));
            }
        }
        assert!(matches!(leaves[0].bind(), FunctionEntry::Checked(_)));
        let FunctionEntry::Native(last_entry) = leaves[BATCH_SIZE - 1].bind() else {
            panic!("supported leaf must bind as native");
        };
        drop(batch);
        drop(leaves);
        let mut slots = [0; MAX_JIT_SLOTS];
        assert_eq!(last_entry.execute(&mut slots, keep_running), Ok(0));
        assert_eq!(slots[0], (BATCH_SIZE - 1) as i64);
    }

    #[test]
    fn native_truth_preserves_signed_zero_and_exits_before_writing_on_nan() {
        let input = Truth {
            word: Word::Literal((-0.0_f64).to_bits() as i64),
            ty: FLOAT,
            summary: false,
        };
        let mut graph = BlockFunction {
            blocks: vec![Block {
                start_ip: 17,
                steps: vec![Step::Truth {
                    target: 0,
                    input,
                    invert: false,
                    resume_ip: 17,
                }],
                exit: BlockExit::Jump(BlockTarget::Exit(20)),
            }],
            poll_targets: vec![],
            branch_accumulator: None,
        };
        let code = NativeCode::compile_loop(&graph, 1, &[]).expect("native float truth");
        let mut slots = [1; MAX_JIT_SLOTS];
        assert_eq!(code.execute(&mut slots, keep_running), Ok(20));
        assert_eq!(slots[0], 0);

        graph.blocks[0].steps.clear();
        graph.blocks[0].exit = BlockExit::TruthBranch {
            input: Truth {
                word: Word::Slot(1),
                ..input
            },
            output: Some(0),
            when_zero: BlockTarget::Exit(20),
            otherwise: BlockTarget::Exit(21),
            resume_ip: 17,
        };
        let code = NativeCode::compile_loop(&graph, 2, &[]).expect("native float truth branch");
        for (value, outcome, truth) in [
            (-0.0, Ok(20), 0),
            (f64::INFINITY, Ok(21), 1),
            (f64::NAN, Err(17), 99),
        ] {
            slots[..2].copy_from_slice(&[99, value.to_bits() as i64]);
            assert_eq!(code.execute(&mut slots, keep_running), outcome);
            assert_eq!(slots[0], truth);
        }
    }

    #[test]
    fn exits_commit_only_completed_instructions_and_poll_on_the_back_edge() {
        let increment = |target, resume_ip| Step::Update {
            target,
            result: None,
            result_is_old: false,
            operator: Arithmetic::Add,
            right: Word::Literal(1),
            resume_ip,
        };
        let graph = BlockFunction {
            blocks: vec![Block {
                start_ip: 17,
                steps: vec![
                    increment(2, 17),
                    increment(0, 18),
                    Step::Compare {
                        target: 3,
                        condition: Comparison::Less,
                        left: Word::Slot(0),
                        right: Word::Slot(1),
                    },
                ],
                exit: BlockExit::Branch {
                    condition: Word::Slot(3),
                    when_zero: BlockTarget::Exit(21),
                    otherwise: BlockTarget::Internal(0),
                },
            }],
            poll_targets: vec![17],
            branch_accumulator: None,
        };
        let code = NativeCode::compile_loop(&graph, 4, &[]).expect("native integer loop");
        let mut slots = [0; MAX_JIT_SLOTS];
        slots[..5].copy_from_slice(&[0, 4, 0, 0, 99]);
        assert_eq!(code.execute(&mut slots, keep_running), Ok(21));
        assert_eq!(&slots[..5], &[4, 4, 4, 0, 99]);

        slots[..4].copy_from_slice(&[i64::MAX, i64::MAX, 0, 0]);
        assert_eq!(code.execute(&mut slots, keep_running), Err(18));
        assert_eq!(&slots[..4], &[i64::MAX, i64::MAX, 1, 0]);

        slots[..4].copy_from_slice(&[0, JIT_POLL_INTERVAL + 1, 0, 0]);
        assert_eq!(code.execute(&mut slots, interrupt), Err(17));
        assert_eq!(
            &slots[..4],
            &[
                JIT_POLL_INTERVAL,
                JIT_POLL_INTERVAL + 1,
                JIT_POLL_INTERVAL,
                1
            ]
        );
    }
}
