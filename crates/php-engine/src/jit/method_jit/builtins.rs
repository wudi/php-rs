//! Borrowed builtin arguments and scalar fast paths shared by both method tiers.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, FastBuiltin, Label, MJ_SCR0,
    MJ_SCR2, MJ_SCR3, MJ_SLOTS, MJ_VM, OFF_ARG_PTRS, OFF_INT_ARG, OFF_SCRATCH_ZVAL, Op, Opcode,
    Operand, RET0, RET1, SP, VirtualArg, Vm, Zval, ZvalAbi, emit_guard_scalar_slot,
    emit_integer_argument, emit_operand_ptr, emit_retain_plain, emit_varg_ptr,
    identity::emit_string_edge, request::emit_scalar_inputs,
};
use crate::jit::abi;
use crate::jit::abi::query;
use std::mem::MaybeUninit;

pub(super) fn emit_builtin_inputs(a: &mut Assembler, args: &[VirtualArg]) {
    for (&arg, reg) in args.iter().zip([ARG3, ARG4, ARG5]) {
        emit_varg_ptr(a, arg, reg);
    }
}

/// Keep a getter or another previously sent temporary live through the
/// builtin. A final integer expression uses scratch in either slot layout,
/// so a getter can still be promoted into the enclosing user call.
pub(super) fn final_arithmetic(
    ops: &[Op],
    ip: usize,
    end: usize,
    targets: &[bool],
    sends: &[(Opcode, VirtualArg)],
    produced: &[u32],
) -> Option<VirtualArg> {
    let [op, send, call, ..] = &ops[ip..end] else {
        return None;
    };
    let Operand::Tmp(dst) = op.result else {
        return None;
    };
    if !matches!(op.op1, Operand::Cv(_) | Operand::Const(_))
        || !matches!(op.op2, Operand::Cv(_) | Operand::Const(_))
        || targets[ip + 1]
        || send.code != Opcode::SendVal
        || send.op1 != op.result
        || !send.op2.is_unused()
        || call.code != Opcode::DoFcall
    {
        return None;
    }
    let shared = produced.contains(&dst);
    if !sends.iter().any(|(_, arg)| {
        matches!(arg, VirtualArg::Op(Operand::Tmp(t)) if produced.contains(t) && (!shared || *t == dst))
    }) {
        return None;
    }
    Some(VirtualArg::Arithmetic {
        elided: (!shared).then_some(dst),
        code: op.code,
        lhs: op.op1,
        rhs: op.op2,
    })
}

pub(super) fn emit_final_arithmetic(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    args: &[VirtualArg],
    lbl_abort: Label,
) {
    if let Some(&VirtualArg::Arithmetic {
        elided,
        code,
        lhs,
        rhs,
    }) = args.last()
    {
        if let Some(slot) = elided {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, slot, lbl_abort);
        }
        emit_integer_argument(a, abi, literals, code, lhs, rhs, lbl_abort);
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_INT_ARG as i32);
    }
}

enum TrimMask<'a> {
    Default,
    Literal(&'a [u8]),
}

impl TrimMask<'_> {
    /// Only prove that the edge cannot change. Delegate control bytes to
    /// the default implementation, including the ones outside its mask.
    fn guard_edge(&self, a: &mut Assembler, fallback: Label) {
        match self {
            Self::Default => {
                a.cmp_w_imm(MJ_SCR0, b' '.into());
                a.b_cond(Cond::Ls, fallback);
            }
            Self::Literal(bytes) => {
                for &byte in *bytes {
                    a.cmp_w_imm(MJ_SCR0, byte.into());
                    a.b_cond(Cond::Eq, fallback);
                }
            }
        }
    }
}

pub(super) fn literal_needle(arg: VirtualArg, literals: &[Zval]) -> Option<&[u8]> {
    let VirtualArg::Op(Operand::Const(i)) = arg else {
        return None;
    };
    let Zval::Str(s) = literals.get(i as usize)? else {
        return None;
    };
    Some(s.as_bytes())
}

/// ClassEntryData is embedded in the class allocation. Anchor its name
/// to the probed id offset so the Rc header and outer struct can vary.
fn class_name_offset(abi: &ZvalAbi) -> Option<u32> {
    use crate::class::ClassEntryData;
    use std::mem::offset_of;
    let data = abi
        .ce_rc_id_off
        .checked_sub(offset_of!(ClassEntryData, id) as u32)?;
    let name = data + offset_of!(ClassEntryData, name) as u32;
    (abi.zobj_fast_layout && abi.fast_rc_at_zero && name.is_multiple_of(8) && name < 4096)
        .then_some(name)
}

/// A class name is a borrowed ZStr. Read only its initialized flag byte
/// and header pointer and acquire a separate owner for the result.
fn emit_class_name(a: &mut Assembler, abi: &ZvalAbi, name: u32, miss: Label) {
    a.ldrb(MJ_SCR0, ARG3, 0);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj.into());
    a.b_cond(Cond::Ne, miss);
    a.ldr(MJ_SCR3, ARG3, 8);
    a.ldr(MJ_SCR3, MJ_SCR3, abi.zobj_rc_delta + abi.zobj_ce_off);
    a.ldrb(RET0, MJ_SCR3, name);
    a.ldr(RET1, MJ_SCR3, name + 8);
    emit_retain_plain(a, abi, 0xffff);
}

fn emit_edge_probe(
    a: &mut Assembler,
    vm: &Vm<'_>,
    args: &[VirtualArg],
    suffix: bool,
    literals: &[Zval],
) -> Label {
    let fallback = a.label();
    let restore = a.label();
    emit_scalar_inputs(a, vm, args, fallback);
    // ARG3 and ARG4 alias scratch on SysV. Save both pointers in the
    // comparator's input registers and restore them only on a miss.
    a.mov(ARG0, ARG3);
    a.mov(ARG1, ARG4);
    let done = emit_string_edge(
        a,
        ZvalAbi::get(),
        suffix,
        literal_needle(args[1], literals),
        restore,
    );
    a.bind(restore);
    a.mov(ARG3, ARG0);
    a.mov(ARG4, ARG1);
    a.bind(fallback);
    done
}

/// Integer division, single-byte ordinals and unchanged trims need no
/// allocation or conversion. Keep the argument registers intact until
/// every guard succeeds so the borrowed builtin can handle other inputs.
fn emit_scalar_builtin(
    a: &mut Assembler,
    vm: &Vm<'_>,
    builtin: FastBuiltin,
    args: &[VirtualArg],
    literals: &[Zval],
) -> Option<Label> {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    let abi = ZvalAbi::get();
    if matches!(
        builtin,
        FastBuiltin::StrStartsWith | FastBuiltin::StrEndsWith
    ) && args.len() == 2
    {
        return Some(emit_edge_probe(
            a,
            vm,
            args,
            builtin == FastBuiltin::StrEndsWith,
            literals,
        ));
    }
    if builtin == FastBuiltin::GetClass && args.len() == 1 {
        let name = class_name_offset(abi)?;
        let fallback = a.label();
        let done = a.label();
        emit_scalar_inputs(a, vm, args, fallback);
        a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
        a.ldrb(MJ_SCR0, MJ_SCR0, 0);
        a.cbnz_w(MJ_SCR0, fallback);
        emit_class_name(a, abi, name, fallback);
        a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
        a.b(done);
        a.bind(fallback);
        return Some(done);
    }
    let trim = match (builtin, args) {
        (FastBuiltin::Ord, [_]) | (FastBuiltin::Intdiv, [_, _]) => None,
        (FastBuiltin::Trim | FastBuiltin::Ltrim | FastBuiltin::Rtrim, [_]) => {
            Some(TrimMask::Default)
        }
        (
            FastBuiltin::Trim | FastBuiltin::Ltrim | FastBuiltin::Rtrim,
            [_, VirtualArg::Op(Operand::Const(i))],
        ) => {
            let Zval::Str(chars) = literals.get(*i as usize)? else {
                return None;
            };
            let bytes = chars.as_bytes();
            // Keep the instruction count bounded and leave range parsing
            // and diagnostics to the builtin.
            if bytes.len() > 4 || bytes.contains(&b'.') {
                return None;
            }
            Some(TrimMask::Literal(bytes))
        }
        _ => return None,
    };
    let fallback = a.label();
    let done = a.label();
    emit_scalar_inputs(a, vm, args, fallback);
    if builtin != FastBuiltin::Intdiv {
        a.ldrb(MJ_SCR0, ARG3, 0);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
        a.b_cond(Cond::Hs, fallback);
        a.ldr(MJ_SCR3, ARG3, 8);
        a.ldr_w(
            MJ_SCR2,
            MJ_SCR3,
            std::mem::offset_of!(PhpStringHeader, len) as u32,
        );
        a.ldrb(
            MJ_SCR0,
            MJ_SCR3,
            std::mem::offset_of!(PhpStringHeader, bin) as u32,
        );
        a.cmp_w_imm(MJ_SCR0, BUFFER_BIN.into());
        a.b_cond(Cond::Eq, fallback);
        if let Some(mask) = trim {
            // A nonempty string with neither requested edge matching
            // retains its original allocation. Clone after the last guard.
            a.cbz_w(MJ_SCR2, fallback);
            if builtin != FastBuiltin::Rtrim {
                a.ldrb(MJ_SCR0, MJ_SCR3, HEADER_SIZE as u32);
                mask.guard_edge(a, fallback);
            }
            if builtin != FastBuiltin::Ltrim {
                a.add(MJ_SCR3, MJ_SCR3, MJ_SCR2);
                a.ldrb(MJ_SCR0, MJ_SCR3, HEADER_SIZE as u32 - 1);
                mask.guard_edge(a, fallback);
            }
            a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
            a.ldrb(MJ_SCR0, MJ_SCR0, 0);
            a.cbnz_w(MJ_SCR0, fallback);
            a.ldp(RET0, RET1, ARG3, 0);
            emit_retain_plain(a, abi, 0xffff);
            a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
            a.b(done);
            a.bind(fallback);
            return Some(done);
        }
        a.cmp_w_imm(MJ_SCR2, 1);
        a.b_cond(Cond::Ne, fallback);
        a.ldrb(MJ_SCR2, MJ_SCR3, HEADER_SIZE as u32);
    } else {
        for arg in [ARG3, ARG4] {
            a.ldrb(MJ_SCR0, arg, 0);
            a.cmp_w_imm(MJ_SCR0, abi.tag_long.into());
            a.b_cond(Cond::Ne, fallback);
        }
        a.ldr(MJ_SCR0, ARG3, 8);
        a.ldr(MJ_SCR3, ARG4, 8);
        a.cbz(MJ_SCR3, fallback);
        // Delegate -1 as well, since MIN / -1 raises ArithmeticError.
        a.add_imm(MJ_SCR2, MJ_SCR3, 1);
        a.cbz(MJ_SCR2, fallback);
        a.sdiv(MJ_SCR2, MJ_SCR0, MJ_SCR3);
    }
    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
    a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_SCRATCH_ZVAL as i32);
    a.b(done);
    a.bind(fallback);
    Some(done)
}

/// These two-argument forms have exact input types and dedicated engine
/// implementations. Select the bridge at compile time for both call tiers.
type PairBridge = extern "C" fn(&Vm<'_>, &Zval, &Zval, &mut MaybeUninit<Zval>) -> usize;

fn pair_bridge(builtin: FastBuiltin) -> Option<PairBridge> {
    match builtin {
        FastBuiltin::PregMatch => Some(match_pair),
        FastBuiltin::Explode => Some(split_pair),
        FastBuiltin::Implode | FastBuiltin::Join => Some(join_pair),
        _ => None,
    }
}

#[inline]
fn builtin_allowed(vm: &Vm<'_>) -> bool {
    vm.sandbox.is_none() && !(vm.timer.armed() && vm.timer.expired())
}

extern "C" fn match_pair(
    vm: &Vm<'_>,
    pattern: &Zval,
    subject: &Zval,
    out: &mut MaybeUninit<Zval>,
) -> usize {
    let (Zval::Str(pattern), Zval::Str(subject)) = (pattern, subject) else {
        return 0;
    };
    if !builtin_allowed(vm) {
        return 0;
    }
    let Some(value) = crate::builtins::pcre::fast_preg_match_2(vm, pattern, subject.as_bytes())
    else {
        return 0;
    };
    out.write(value);
    1
}

extern "C" fn split_pair(
    vm: &Vm<'_>,
    separator: &Zval,
    subject: &Zval,
    out: &mut MaybeUninit<Zval>,
) -> usize {
    let (Zval::Str(separator), Zval::Str(subject)) = (separator, subject) else {
        return 0;
    };
    if separator.is_empty() || !builtin_allowed(vm) {
        return 0;
    }
    let value = crate::builtins::string::explode_value(separator, subject, i64::MAX);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    out.write(value);
    1
}

extern "C" fn join_pair(
    vm: &Vm<'_>,
    glue: &Zval,
    pieces: &Zval,
    out: &mut MaybeUninit<Zval>,
) -> usize {
    let (Zval::Str(separator), Zval::Arr(array)) = (glue, pieces) else {
        return 0;
    };
    if !builtin_allowed(vm) {
        return 0;
    }
    let Some(joined) = crate::builtins::string::implode_strings(separator, array) else {
        // Preserve the borrowed scalar-conversion path for mixed arrays.
        return abi::jit_builtin_two(vm, FastBuiltin::Implode as usize, out, glue, pieces);
    };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    out.write(Zval::Str(joined));
    1
}

/// The three-string form has no conversion, array walk or count output.
extern "C" fn replace_strings(
    vm: &Vm<'_>,
    search: &Zval,
    replacement: &Zval,
    subject: &Zval,
    out: &mut MaybeUninit<Zval>,
) -> usize {
    let (Zval::Str(search), Zval::Str(replacement), Zval::Str(subject)) =
        (search, replacement, subject)
    else {
        return 0;
    };
    if !builtin_allowed(vm) {
        return 0;
    }
    let Some(value) = crate::builtins::string::fast_str_replace(search, replacement, subject)
    else {
        return 0;
    };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    out.write(value);
    1
}

/// Both the opcode and a resolved call return an exact boolean. Keep the
/// branch label available for reentry and leave backedge polling intact.
pub(super) fn key_branch(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ops: &[Op],
    ip: usize,
    labels: &[Label],
    in_slot: bool,
) -> bool {
    let Some([call, branch, _, ..]) = ops.get(ip..) else {
        return false;
    };
    let target = branch.jmp as usize;
    let Operand::Tmp(dst) = call.result else {
        return false;
    };
    if branch.op1 != call.result
        || !branch.result.is_unused()
        || !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
        || !(ip + 2..labels.len()).contains(&target)
    {
        return false;
    }
    if in_slot {
        a.slot_addr(MJ_SCR3, MJ_SLOTS, dst);
        a.ldrb(MJ_SCR2, MJ_SCR3, abi.bool_byte_offset);
    } else {
        a.ldrb(MJ_SCR2, SP, OFF_SCRATCH_ZVAL + abi.bool_byte_offset);
    }
    super::emit_store_undef(a, abi, MJ_SLOTS, dst);
    let (yes, no) = if branch.code == Opcode::JmpNz {
        (target, ip + 2)
    } else {
        (ip + 2, target)
    };
    a.cbnz_w(MJ_SCR2, labels[yes]);
    a.b(labels[no]);
    true
}

/// Top-level and nested calls share the same borrowed argument layout.
/// Callers guard property access and keep all inputs live through the call.
pub(super) fn emit_fast_builtin(
    a: &mut Assembler,
    vm: &Vm<'_>,
    literals: &[Zval],
    builtin: FastBuiltin,
    args: &[VirtualArg],
    abort: Label,
) {
    debug_assert!((1..=5).contains(&args.len()));
    let projected = args
        .iter()
        .enumerate()
        .find_map(|(index, arg)| Some((index, arg.offset()?)));
    if projected.is_none() {
        match (builtin, args) {
            (FastBuiltin::ArrayKeyExists | FastBuiltin::KeyExists, [key, array]) => {
                emit_scalar_inputs(a, vm, &[], abort);
                emit_varg_ptr(a, *array, ARG0);
                emit_varg_ptr(a, *key, ARG1);
                a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(
                    CALL_TMP,
                    query::dimension::<{ query::EXISTS }> as *const () as usize,
                );
                a.cbz(RET0, abort);
                return;
            }
            (FastBuiltin::Substr, [text, start, length @ ..]) if length.len() <= 1 => {
                emit_scalar_inputs(a, vm, &[], abort);
                emit_varg_ptr(a, *text, ARG0);
                emit_varg_ptr(a, *start, ARG1);
                if let Some(&len) = length.first() {
                    emit_varg_ptr(a, len, ARG2);
                } else {
                    a.mov_imm64(ARG2, 0);
                }
                a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(
                    CALL_TMP,
                    abi::string_leaf::<{ FastBuiltin::Substr as u8 }> as *const () as usize,
                );
                a.cbz(RET0, abort);
                return;
            }
            (FastBuiltin::StrReplace, [search, replacement, subject]) => {
                emit_varg_ptr(a, *search, ARG1);
                emit_varg_ptr(a, *replacement, ARG2);
                emit_varg_ptr(a, *subject, ARG3);
                a.mov(ARG0, MJ_VM);
                a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
                a.call_abs(CALL_TMP, replace_strings as *const () as usize);
                a.cbz(RET0, abort);
                return;
            }
            _ => {}
        }
    }
    if projected.is_none()
        && let [first, second] = args
        && let Some(bridge) = pair_bridge(builtin)
    {
        emit_varg_ptr(a, *first, ARG1);
        emit_varg_ptr(a, *second, ARG2);
        a.mov(ARG0, MJ_VM);
        a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, bridge as usize);
        a.cbz(RET0, abort);
        return;
    }
    if projected.is_none() && args.len() <= 3 {
        let helper = match args.len() {
            1 => abi::jit_builtin_one as *const (),
            2 => abi::jit_builtin_two as *const (),
            3 => abi::jit_builtin_three as *const (),
            _ => unreachable!(),
        };
        let done = emit_scalar_builtin(a, vm, builtin, args, literals);
        if done.is_none() {
            emit_builtin_inputs(a, args);
        }
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, (builtin as u8) as u64);
        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, abort);
        if let Some(done) = done {
            a.bind(done);
        }
        return;
    }
    for (idx, &arg) in args.iter().enumerate() {
        emit_varg_ptr(a, arg, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_ARG_PTRS + (idx as u32) * 8);
    }
    let (helper, layout) = if let Some((index, key)) = projected {
        emit_operand_ptr(a, key, ARG5);
        (
            abi::jit_builtin_inputs::<false, true> as *const (),
            args.len() | (index << 8),
        )
    } else {
        {
            a.mov_imm64(ARG5, 0);
            (
                abi::jit_builtin_inputs::<false, false> as *const (),
                args.len(),
            )
        }
    };
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, (builtin as u8) as u64);
    a.mov_imm64(ARG2, layout as u64);
    a.add_imm(ARG3, SP, OFF_ARG_PTRS as u16);
    // The helper writes the result only on success. Abort never reads it.
    a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
    a.call_abs(CALL_TMP, helper as usize);
    a.cbz(RET0, abort);
}

pub(super) fn emit_split_first(
    a: &mut Assembler,
    plan: &crate::vm::calls_fast::split::SplitFirst,
    miss: Label,
) {
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(
        ARG1,
        u64::from(plan.delimiter) | ((plan.consumer as u64) << 8),
    );
    a.slot_addr(ARG2, MJ_SLOTS, plan.input);
    a.mov_imm64(ARG3, 0);
    a.slot_addr(ARG4, MJ_SLOTS, plan.result);
    a.mov_imm64(ARG5, 0);
    a.call_abs(
        CALL_TMP,
        abi::jit_explode_singleton::<true> as *const () as usize,
    );
    a.cbz(RET0, miss);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::memory::emit_code;
    use crate::jit::method_jit::{
        EmitMode, PinnedTables, VirtualInterOp, analyze_inlined_leaf_calls,
        analyze_virtual_builtin_calls, analyze_virtual_user_calls, collect_jump_targets,
    };

    /// Exercise the generated probe without the Rust fallback masking misses.
    /// Status 2 indicates a damaged argument packet on the fallback edge.
    fn native_probe(
        vm: &Vm<'_>,
        builtin: FastBuiltin,
    ) -> extern "C" fn(&Vm<'_>, &[Zval; 2], &mut Zval) -> usize {
        use crate::jit::arch::{MJ_THIS, align_frame_size};
        let frame = align_frame_size(OFF_SCRATCH_ZVAL + 16);
        let args = [
            VirtualArg::Op(Operand::Cv(0)),
            VirtualArg::Op(Operand::Cv(1)),
        ];
        let n = if builtin == FastBuiltin::GetClass {
            1
        } else {
            2
        };
        let mut a = Assembler::new();
        a.emit_func_prologue(frame);
        a.mov(MJ_VM, ARG0);
        a.mov(MJ_SLOTS, ARG1);
        a.mov(MJ_THIS, ARG2);
        let exit = a.label();
        let done = if pair_bridge(builtin).is_some()
            || matches!(
                builtin,
                FastBuiltin::ArrayKeyExists | FastBuiltin::KeyExists
            ) {
            let miss = a.label();
            let done = a.label();
            emit_fast_builtin(&mut a, vm, &[], builtin, &args, miss);
            a.b(done);
            a.bind(miss);
            done
        } else {
            let done = emit_scalar_builtin(&mut a, vm, builtin, &args[..n], &[]).unwrap();
            a.mov_imm64(RET0, 2);
            a.cmp(ARG3, MJ_SLOTS);
            a.b_cond(Cond::Ne, exit);
            if n == 2 {
                a.slot_addr(MJ_SCR3, MJ_SLOTS, 1);
                a.cmp(ARG4, MJ_SCR3);
                a.b_cond(Cond::Ne, exit);
            }
            done
        };
        a.mov_imm64(RET0, 0);
        a.b(exit);
        a.bind(done);
        a.load_scratch(RET0, RET1);
        a.stp(RET0, RET1, MJ_THIS, 0);
        a.mov_imm64(RET0, 1);
        a.bind(exit);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: This wrapper takes a VM, two readable slots and an undef
        // output slot. Tests keep that VM and its code lease alive throughout.
        unsafe { std::mem::transmute(entry) }
    }

    #[test]
    fn key_queries_leave_unsupported_arguments_and_output_untouched() {
        use crate::array::ZArray;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let query = native_probe(&vm, FastBuiltin::ArrayKeyExists);
        let alias = native_probe(&vm, FastBuiltin::KeyExists);
        let arr = Zval::arr(ZArray::from_list(vec![Zval::Null]));
        let mut out = Zval::Undef;
        let input = [Zval::str("0"), arr.clone()];
        assert_eq!(query(&vm, &input, &mut out), 1);
        assert!(matches!(out, Zval::Bool(true)));
        let mut out = Zval::Undef;
        assert_eq!(alias(&vm, &[Zval::Long(1), arr.clone()], &mut out), 1);
        assert!(matches!(out, Zval::Bool(false)));
        let mut out = Zval::Undef;
        assert_eq!(query(&vm, &[Zval::Null, arr], &mut out), 0);
        assert_eq!(query(&vm, &[Zval::Long(0), Zval::Null], &mut out), 0);
        vm.sandbox = Some(Default::default());
        assert_eq!(query(&vm, &input, &mut out), 0);
        assert!(out.is_undef());
    }

    #[test]
    fn positional_queries_branch_and_nested_strings_replay_conversions() {
        for framed in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut vm = Vm::new();
            vm.capture_output();
            let source = r#"
                namespace Sample;
                function lookup($a, $k) {
                    /* frame */
                    if (array_key_exists($k, $a)) return 'y';
                    return 'n';
                }
                function changed($from, $to, $s, $offset) {
                    /* frame */
                    return str_replace($from, $to, substr($s, $offset, 3));
                }
                function fixed($a) {
                    /* frame */
                    if (!\array_key_exists('x', $a)) return 3;
                    return 4;
                }
                for ($i=0; $i<160; ++$i) {
                    $v = lookup([null], '0') . lookup([], 1);
                    $t = changed('a', 'X', 'zabc', 1);
                    $f = fixed(['x'=>null]) + fixed([]);
                }
                echo $v, $t, $f, changed('a', 'x', 'abca', '1');
                echo changed(['a','c'], ['1','2'], 'abc', 0);
                try { lookup(null, 0); } catch (\TypeError $e) { echo 'array'; }
            "#
            .replace(
                "/* frame */",
                if framed { "static $n=0; ++$n;" } else { "" },
            );
            assert_eq!(vm.run_direct(&source), 0);
            assert_eq!(vm.take_output(), b"ynXbc7bcx1b2array");
        }
    }

    #[test]
    fn native_pairs_borrow_inputs_and_publish_only_on_success() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(vm.run_direct("preg_match('/^a/u', 'abc');"), 0);
        let split = native_probe(&vm, FastBuiltin::Explode);
        let join = native_probe(&vm, FastBuiltin::Join);
        let test = native_probe(&vm, FastBuiltin::PregMatch);
        let mut out = Zval::Undef;
        let strings = [Zval::from("::"), Zval::from("a::::b::")];
        assert_eq!(split(&vm, &strings, &mut out), 1);
        let pieces = [Zval::from("|"), out];
        let mut out = Zval::Undef;
        assert_eq!(join(&vm, &pieces, &mut out), 1);
        assert!(matches!(out, Zval::Str(s) if s.as_bytes() == b"a||b|"));
        assert!(matches!(&pieces[1], Zval::Arr(a) if a.len() == 4));
        let pattern = Zval::from("/^a/u");
        for (subject, expected) in [("abc", 1), ("b", 0)] {
            let mut out = Zval::Undef;
            assert_eq!(
                test(&vm, &[pattern.clone(), Zval::from(subject)], &mut out),
                1
            );
            assert!(matches!(out, Zval::Long(hit) if hit == expected));
        }
        let mut out = Zval::Undef;
        assert_eq!(test(&vm, &[pattern, Zval::from(vec![0xff])], &mut out), 0);
        assert_eq!(split(&vm, &[Zval::from(""), Zval::from("x")], &mut out), 0);
        assert_eq!(join(&vm, &strings, &mut out), 0);
        vm.sandbox = Some(Default::default());
        assert_eq!(split(&vm, &strings, &mut out), 0);
        assert_eq!(join(&vm, &pieces, &mut out), 0);
        assert!(out.is_undef());
    }

    #[test]
    fn native_edges_bound_reads_and_preserve_borrowed_inputs() {
        use crate::zval::ZStr;
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let text = |bytes: &[u8]| Zval::Str(ZStr::from_slice(bytes));
        for builtin in [FastBuiltin::StrStartsWith, FastBuiltin::StrEndsWith] {
            let probe = native_probe(&vm, builtin);
            let hay: Vec<u8> = (0..73).map(|i| (i * 31) as u8).collect();
            for len in 0..=65 {
                let mut needle = if builtin == FastBuiltin::StrStartsWith {
                    hay[..len].to_vec()
                } else {
                    hay[hay.len() - len..].to_vec()
                };
                for hit in [true, false] {
                    if !hit {
                        if len == 0 {
                            continue;
                        }
                        needle[len - 1] ^= 1;
                    }
                    let mut out = Zval::Undef;
                    let status = probe(&vm, &[text(&hay), text(&needle)], &mut out);
                    assert_eq!(status, usize::from(len <= 64), "length {len}");
                    if status == 1 {
                        assert!(matches!(out, Zval::Bool(v) if v == hit));
                    } else {
                        assert!(out.is_undef());
                    }
                }
            }
            let mut out = Zval::Undef;
            assert_eq!(probe(&vm, &[text(b"x"), Zval::Null], &mut out), 0);
            assert_eq!(probe(&vm, &[Zval::Null, text(b"x")], &mut out), 0);
            assert!(out.is_undef());
        }
    }

    #[test]
    fn native_class_name_returns_an_independent_string_owner() {
        use crate::{object::ZObj, zval::ZStr};
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let probe = native_probe(&vm, FastBuiltin::GetClass);
        let ce = vm.find_class_noload(b"stdclass").unwrap();
        let count = ce.name.rc_count();
        let obj = ZObj::new_unregistered_for_probe(ce.clone(), vec![]);
        let mut out = Zval::Undef;
        assert_eq!(probe(&vm, &[Zval::Obj(obj), Zval::Null], &mut out), 1);
        assert!(matches!(&out, Zval::Str(name) if ZStr::ptr_eq(name, &ce.name)));
        assert_eq!(
            ce.name.rc_count(),
            count + usize::from(ce.name.counted().is_some())
        );
        drop(out);
        assert_eq!(ce.name.rc_count(), count);
        let mut out = Zval::Undef;
        assert_eq!(probe(&vm, &[Zval::Long(1), Zval::Null], &mut out), 0);
        assert!(out.is_undef());
    }

    #[test]
    fn trim_guards_cover_all_bytes_on_the_native_backend() {
        let _request = crate::RequestGuard::begin();
        let _vm = Vm::new();
        for bytes in [None, Some(&b" \t"[..]), Some(&b"\0\x7f\x80\xff"[..])] {
            let mut a = Assembler::new();
            let fallback = a.label();
            a.mov(MJ_SCR0, ARG0);
            bytes
                .map_or(TrimMask::Default, TrimMask::Literal)
                .guard_edge(&mut a, fallback);
            a.mov_imm64(RET0, 1);
            a.ret();
            a.bind(fallback);
            a.mov_imm64(RET0, 0);
            a.ret();
            let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
            // SAFETY: This leaf takes one zero-extended byte and returns a word.
            let unchanged: extern "C" fn(usize) -> usize = unsafe { std::mem::transmute(entry) };
            for byte in 0..=255u8 {
                let hit = bytes.map_or(byte > b' ', |mask| !mask.contains(&byte));
                assert_eq!(unchanged(byte.into()), usize::from(hit), "{byte}");
            }
        }
    }

    #[test]
    fn getter_and_arithmetic_feed_one_native_user_call() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Buffer {
                public string $text = 'sample';
                function read(): string { return $this->text; }
                function wrap(string $s): string { return '[' . $s . ']'; }
            }
            function cut($b, $n) { return $b->wrap(substr($b->read(), 0, -$n)); }
            $b = new Buffer;
            for ($i = 0; $i < 180; ++$i) $v = cut($b, 2);
            echo $v;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"[samp]");
        let oa = vm.functions[b"cut".as_slice()].op_array().unwrap();
        let targets = collect_jump_targets(oa);
        let mut tables = PinnedTables::default();
        let mut cold = Vec::new();
        let leaves = analyze_inlined_leaf_calls(&vm, oa, None, None, &targets, &mut cold);
        let builtins = analyze_virtual_builtin_calls(
            &vm,
            oa,
            None,
            None,
            &leaves,
            &targets,
            &mut tables,
            &mut cold,
        );
        let calls = analyze_virtual_user_calls(
            &vm,
            oa,
            None,
            None,
            EmitMode::Framed,
            &builtins,
            &leaves,
            &targets,
            &mut tables,
            &mut cold,
        );
        assert!(calls.values().any(|call| {
            matches!(&call.inter_ops[..],
                [VirtualInterOp::Leaf(_, slot), VirtualInterOp::NestedBuiltin { args, dst_tmp, .. }]
                if slot == dst_tmp && matches!(args.last(), Some(VirtualArg::Arithmetic { elided: Some(t), .. }) if t != slot))
        }));
    }
}
