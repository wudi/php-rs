//! Reuse temporary storage whose lifetime ends with an explicit take.

use crate::opcode::{NewLive, Op, OpArray, Opcode, Operand};
use crate::types::mask;
use smallvec::{SmallVec, smallvec};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Discarded expression results can leave holes in the temporary numbering.
/// Compact only completely absent operands, preserving the order of owners
/// even for generators, exception handlers and compiled regions.
pub(super) fn number_temporaries(ops: &mut [Op], cvs: u32, count: u32) -> (u32, Vec<NewLive>) {
    #[derive(Clone, Copy, Default)]
    struct Usage {
        slot: u32,
        read_end: u32,
        last_free: u32,
    }
    if count == 0 {
        return (cvs, Vec::new());
    }
    let mut usage: SmallVec<[Usage; 8]> = smallvec![Usage::default(); count as usize];
    for (ip, op) in ops.iter().enumerate() {
        for operand in [op.op1, op.op2] {
            if let Operand::Tmp(t) = operand {
                usage[t as usize].read_end = ip as u32 + 1;
            }
        }
        if let Operand::Tmp(t) = op.result {
            // Mark even write-only operands before assigning physical slots.
            usage[t as usize].slot = 1;
        }
        if matches!(op.code, Opcode::Free | Opcode::FeFree)
            && let Operand::Tmp(t) = op.op1
        {
            usage[t as usize].last_free = ip as u32;
        }
    }
    let mut next = cvs;
    for temp in &mut usage {
        if temp.slot != 0 || temp.read_end != 0 {
            temp.slot = next;
            next += 1;
        }
    }
    let mut new_live = Vec::new();
    for ip in 0..ops.len() {
        let op = &ops[ip];
        // FREE_ON_RETURN attributes exceptions to the loop's own free.
        // A nested loop's tail may itself have a forwarding distance.
        if matches!(op.code, Opcode::Free | Opcode::FeFree)
            && op.ext & 1 != 0
            && let Operand::Tmp(t) = op.op1
        {
            let last = usage[t as usize].last_free as usize;
            if last > ip {
                let tail = &ops[last];
                let extra = if tail.ext & 1 != 0 { tail.jmp } else { 0 };
                ops[ip].jmp = (last - ip) as u32 + extra;
            }
        }
        let op = &mut ops[ip];
        if op.code == Opcode::New
            && let Operand::Tmp(t) = op.result
        {
            let temp = usage[t as usize];
            let start = ip as u32 + 1;
            new_live.push(NewLive {
                start,
                call: op.jmp,
                end: if temp.read_end == 0 {
                    start
                } else {
                    temp.read_end
                },
                slot: temp.slot,
            });
        }
        for operand in [&mut op.op1, &mut op.op2, &mut op.result] {
            if let Operand::Tmp(t) = operand {
                *t = usage[*t as usize].slot;
            }
        }
    }
    (next, new_live)
}

#[derive(Clone, Copy, Default)]
struct Temp {
    definition: Option<usize>,
    read: Option<usize>,
    pinned: bool,
    taken: bool,
    scalar_only: bool,
    short_circuit: bool,
}

fn jump_target(op: &Op) -> bool {
    use Opcode::*;
    matches!(
        op.code,
        Jmp | JmpZ
            | JmpNz
            | JmpZEx
            | JmpNzEx
            | JmpSet
            | Coalesce
            | JmpNull
            | Catch
            | FastCall
            | FeResetR
            | FeResetRw
            | FeFetchR
            | FeFetchRw
            | AssertCheck
            | New
    ) || (op.code == CaseStrict && op.jmp != 0)
        || (op.code == BindStatic && op.ext & super::stmt::STATIC_INIT_OR_JMP != 0)
}

fn takes_operand(code: Opcode, operand: usize, previous: Option<Opcode>) -> bool {
    use Opcode::*;
    match (code, operand) {
        (Assign, 1) => true,
        (RopeInit | Coalesce, 0) | (RopeAdd, 1) => true,
        // A packed call argument may fold intervening class constants
        // and build the array at SEND. Keep each folded input distinct.
        (AddArrayElement, 0) if previous == Some(FetchClassConstant) => false,
        // Literal keys and values are consumed before another instruction
        // can use their storage. Even reference elements take the raw TMP.
        (InitArray | AddArrayElement, _) | (AddArrayUnpack, 0) => true,
        (OpData, 0) => matches!(previous, Some(AssignObj | AssignObjOp)),
        // Binary handlers take both temporary inputs with rd(). Numeric
        // shortcuts may leave a plain number behind, but never a live owner.
        // Keep the result in a separate slot until both reads have finished.
        (
            Add | Sub | Mul | Div | Mod | Sl | Sr | Concat | BwOr | BwAnd | BwXor | Pow | BoolXor
            | IsIdentical | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual
            | Spaceship,
            _,
        ) => true,
        (
            FetchDimR | FetchDimIs | FetchObjR | FetchObjIs | IssetIsEmptyDimObj
            | IssetIsEmptyPropObj | ArrayKeyExists,
            _,
        ) => true,
        (
            Free | BoolNot | Bool | BwNot | Cast | QmAssign | Count | Strlen | TypeCheck | JmpZ
            | JmpNz | JmpZEx | JmpNzEx | JmpSet | VerifyReturnType | Return | ReturnByRef | Throw
            | Echo | SendVal | SendVar | SendVarEx,
            0,
        ) => true,
        _ => false,
    }
}

fn produces_temporary(code: Opcode) -> bool {
    use Opcode::*;
    matches!(
        code,
        InitArray
            | RopeInit
            | Coalesce
            | JmpSet
            | FetchObjR
            | FetchObjIs
            | FetchDimR
            | FetchDimIs
            | FetchConstant
            | FetchClassConstant
            | FetchClassName
            | Strlen
            | Count
            | DoFcall
            | Add
            | Sub
            | Mul
            | Div
            | Mod
            | Sl
            | Sr
            | Concat
            | BwOr
            | BwAnd
            | BwXor
            | Pow
            | BoolNot
            | BoolXor
            | IsIdentical
            | IsNotIdentical
            | IsEqual
            | IsNotEqual
            | IsSmaller
            | IsSmallerOrEqual
            | Spaceship
            | Bool
            | Cast
            | VerifyReturnType
            | TypeCheck
    )
}

/// Result types guaranteed on normal completion. Arithmetic can be
/// overloaded by extension objects, so its result is deliberately unknown.
fn scalar_result(code: Opcode) -> Option<u32> {
    use Opcode::*;
    match code {
        IsIdentical
        | IsNotIdentical
        | IsEqual
        | IsNotEqual
        | IsSmaller
        | IsSmallerOrEqual
        | BoolNot
        | Bool
        | BoolXor
        | JmpZEx
        | JmpNzEx
        | TypeCheck
        | IssetIsEmptyCv
        | IssetIsEmptyThis
        | IssetIsEmptyVar
        | IssetIsEmptyStaticProp
        | IssetIsEmptyDimObj
        | IssetIsEmptyPropObj
        | ArrayKeyExists
        | InstanceOf => Some(mask::BOOL),
        Spaceship | FuncNumArgs | Strlen | Count => Some(mask::LONG),
        _ => None,
    }
}

/// Check every writer before physical slot reuse. A short circuit can
/// bypass the final instruction, and a nullsafe edge may write null.
pub(super) fn result_fits(ops: &[Op], value: Operand, accepted: u32) -> bool {
    use super::expr::*;
    use Opcode::*;

    let mut defined = false;
    for op in ops.iter().rev().filter(|op| op.result == value) {
        let result = match op.code {
            RopeInit | RopeAdd | Concat => mask::STRING,
            InitArray | AddArrayElement | AddArrayUnpack => mask::ARRAY,
            Cast => match op.ext {
                CAST_LONG => mask::LONG,
                CAST_DOUBLE => mask::DOUBLE,
                CAST_STRING => mask::STRING,
                CAST_ARRAY => mask::ARRAY,
                CAST_OBJECT => mask::OBJECT,
                _ => return false,
            },
            code => match scalar_result(code) {
                Some(result) => result,
                None => return false,
            },
        };
        if result & accepted != result {
            return false;
        }
        defined = true;
    }
    defined
}

pub(super) fn reuse_temporaries(oa: &mut OpArray) {
    let cvs = oa.vars.len() as u32;
    let temp_count = (oa.num_slots - cvs) as usize;
    // Suspended values use tmp_def for forced close. They need a stable
    // definition even if their next normal read is in the same block.
    if temp_count < 2 || oa.is_generator {
        return;
    }

    let _scratch = crate::mem::pause();
    // Keep short functions' scratch storage inline. Mark block starts first,
    // then turn the marks into block numbers in the operand pass.
    let mut blocks: SmallVec<[u32; 32]> = smallvec![0; oa.ops.len() + 1];
    let handlers = !oa.try_catch.is_empty();
    for region in &oa.try_catch {
        // Exception dispatch can enter a handler without executing the
        // preceding instruction. FAST_RET also resumes at a FAST_CALL exit.
        for entry in [
            region.try_op,
            region.catch_op,
            region.finally_op,
            region.finally_end,
        ] {
            blocks[entry as usize] = 1;
        }
    }
    let mut backedge = false;
    for (ip, op) in oa.ops.iter().enumerate() {
        if jump_target(op) {
            backedge |= op.jmp as usize <= ip && !(op.code == Opcode::Catch && op.jmp == 0);
            blocks[op.jmp as usize] = 1;
            blocks[ip + 1] = 1;
        } else if matches!(
            op.code,
            Opcode::Return
                | Opcode::FastRet
                | Opcode::ReturnByRef
                | Opcode::Throw
                | Opcode::MatchError
                | Opcode::Exit
        ) {
            blocks[ip + 1] = 1;
        }
    }
    let mut block = 0;
    let mut temps: SmallVec<[Temp; 8]> = smallvec![Temp::default(); temp_count];
    let mut previous = None;
    for (ip, op) in oa.ops.iter().enumerate() {
        block += blocks[ip];
        blocks[ip] = block;
        for (operand, value) in [op.op1, op.op2].into_iter().enumerate() {
            if let Operand::Tmp(slot) = value {
                // ROPE_ADD reads and writes its accumulator in place. Its
                // interpolation input is a separate, consuming read.
                if op.code == Opcode::RopeAdd && operand == 0 && value == op.result {
                    continue;
                }
                let temp = &mut temps[(slot - cvs) as usize];
                temp.pinned |= temp.read.replace(ip).is_some();
                temp.taken = takes_operand(op.code, operand, previous);
            }
        }
        previous = Some(op.code);
        if let Operand::Tmp(slot) = op.result {
            let temp = &mut temps[(slot - cvs) as usize];
            if let Some(start) = temp.definition {
                // Keep an array or string builder live through all of its
                // inputs until the first consumer of the finished value.
                let first = &oa.ops[start];
                if temp.read.is_none()
                    && matches!(
                        (first.code, op.code),
                        (
                            Opcode::InitArray,
                            Opcode::AddArrayElement | Opcode::AddArrayUnpack
                        ) | (Opcode::RopeInit, Opcode::RopeAdd)
                    )
                {
                    continue;
                }
                // Both paths define the same result. Keep the whole
                // interval live, including the fallback expression.
                temp.short_circuit = first.jmp as usize == ip + 1
                    && matches!(
                        (first.code, op.code),
                        (Opcode::JmpZEx | Opcode::JmpNzEx, Opcode::Bool)
                            | (Opcode::Coalesce | Opcode::JmpSet, Opcode::QmAssign)
                    );
                temp.pinned |= !temp.short_circuit;
            } else {
                temp.definition = Some(ip);
            }
            // Arithmetic on extension objects may itself produce an owner.
            temp.scalar_only = scalar_result(op.code).is_some();
            if !temp.scalar_only && !temp.short_circuit && !produces_temporary(op.code) {
                temp.pinned = true;
            }
        }
    }

    // Keep temporaries inside an open call distinct until its DO_FCALL so
    // fused virtual-call lowering can evaluate every argument's intermediate
    // ops before reading the sent slots. Release at `do_ip - 1` so DO_FCALL's
    // own result may still reuse a consumed argument slot (e.g. f($x->get())).
    let mut call_release: SmallVec<[usize; 32]> = smallvec![0; oa.ops.len()];
    let mut open_calls: SmallVec<[(usize, bool); 8]> = SmallVec::new();
    for (ip, op) in oa.ops.iter().enumerate() {
        match op.code {
            Opcode::InitFcallByName
            | Opcode::InitNsFcallByName
            | Opcode::InitDynamicCall
            | Opcode::InitUserCall
            | Opcode::InitMethodCall
            | Opcode::InitStaticMethodCall => open_calls.push((ip, false)),
            Opcode::New => open_calls.push((ip, true)),
            Opcode::DoFcall | Opcode::CallableConvert => {
                if let Some((init_ip, is_new)) = open_calls.pop() {
                    if is_new && !open_calls.is_empty() {
                        continue;
                    }
                    let release = ip.saturating_sub(1);
                    for slot in &mut call_release[init_ip + 1..ip] {
                        if *slot == 0 {
                            *slot = release;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut next = cvs;
    let mut mapping: SmallVec<[u32; 8]> = smallvec![0; temp_count];
    // The two pools own disjoint physical slots. An intervening scalar may
    // allocate a slot, so the most recently allocated slot need not belong
    // to the last heap-owning temporary.
    let mut scalars = BinaryHeap::<Reverse<(usize, u32)>>::new();
    let mut owners = SmallVec::<[(u32, usize); 8]>::new();
    let mut depth = 0;
    let mut last_start = 0;
    for (dest, temp) in mapping.iter_mut().zip(temps) {
        let interval = temp.definition.zip(temp.read).filter(|&(start, end)| {
            !temp.pinned
                && start < end
                && (blocks[start] == blocks[end]
                    || (temp.short_circuit && oa.ops[start].jmp as usize == end))
        });
        let Some((start, end)) = interval.filter(|&(start, end)| {
            // In a protected function, an owner must be taken immediately
            // by a plain assignment. If an interrupt prevents that read,
            // unwinding leaves the block and cannot reenter it or reuse the
            // slot from a handler. Pin all owners in cyclic control flow.
            temp.scalar_only
                || (temp.taken
                    && (!handlers
                        || (!backedge
                            && end == start + 1
                            && oa.ops[end].code == Opcode::Assign
                            && matches!(oa.ops[end].op1, Operand::Cv(_)))))
        }) else {
            // An owner with unknown lifetime must keep its position relative
            // to every other owner, including on exceptional exits.
            owners.clear();
            depth = 0;
            *dest = next;
            next += 1;
            continue;
        };
        let release = end.max(call_release[start]).max(call_release[end]);
        if temp.scalar_only {
            // Only the last use of each scalar slot matters. Intervals are
            // closed because the result cannot overwrite either input.
            *dest = if let Some(&Reverse((last, slot))) = scalars.peek()
                && last < start
            {
                scalars.pop();
                slot
            } else {
                let slot = next;
                next += 1;
                slot
            };
            scalars.push(Reverse((release, *dest)));
            continue;
        }

        // Keep live owners ordered by logical slot. Reuse only an expired
        // suffix, never a hole below another live owner. If allocation and
        // definition order differ, start a fresh run.
        if start < last_start || (handlers && blocks[start] != blocks[last_start]) {
            owners.clear();
            depth = 0;
        }
        last_start = start;
        while depth > 0 && owners[depth - 1].1 < start {
            depth -= 1;
        }
        if depth == owners.len() {
            owners.push((next, release));
            next += 1;
        } else {
            owners[depth].1 = release;
        }
        *dest = owners[depth].0;
        depth += 1;
    }
    if next >= oa.num_slots {
        return;
    }

    for op in &mut oa.ops {
        for operand in [&mut op.op1, &mut op.op2, &mut op.result] {
            if let Operand::Tmp(slot) = operand {
                *slot = mapping[(*slot - cvs) as usize];
            }
        }
    }
    for range in &mut oa.new_live {
        range.slot = mapping[(range.slot - cvs) as usize];
    }
    oa.num_slots = next;
}

/// Store a count of untouched trailing slots in RETURN.jmp. Before the
/// earliest backedge target only the lexical prefix can have run. Catch
/// dispatch goes forward, but a finally block can return to an earlier IP.
/// Keep every CV and both input operands, since some ops mutate their inputs.
pub(super) fn mark_return_tails(oa: &mut OpArray) {
    const MIN_TAIL: u32 = 32;
    let mut used = oa.vars.len() as u32;
    if oa.num_slots < used + MIN_TAIL
        || oa.is_generator
        || oa.try_catch.iter().any(|tc| tc.finally_op != 0)
    {
        return;
    }
    let limit = oa
        .ops
        .iter()
        .enumerate()
        .filter_map(|(ip, op)| {
            (jump_target(op)
                && !(op.code == Opcode::Catch && op.jmp == 0)
                && (op.jmp as usize) < ip)
                .then_some(op.jmp as usize)
        })
        .min()
        .unwrap_or(oa.ops.len());
    for op in &mut oa.ops.make_mut()[..limit] {
        for operand in [op.op1, op.op2, op.result] {
            if let Operand::Tmp(i) = operand {
                used = used.max(i + 1);
            }
        }
        if used + MIN_TAIL > oa.num_slots {
            break;
        }
        if op.code == Opcode::Return {
            op.jmp = oa.num_slots - used;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestEnv;

    impl crate::compile::CompileEnv for TestEnv {
        fn class_exists(&self, _: &[u8]) -> bool {
            false
        }

        fn function_exists(&self, _: &[u8]) -> bool {
            false
        }
    }

    fn compile_generated(source: String) -> crate::compile::CompiledFile {
        let ast = php_parser::parse(source.as_bytes()).expect("generated PHP parses");
        let (file, _) = crate::compile::compile(
            &TestEnv,
            &ast,
            b"slots-regression.php",
            source.as_bytes(),
            false,
            false,
        )
        .expect("generated PHP compiles");
        file
    }

    #[test]
    fn return_tails_keep_locals_and_stop_at_backedges_and_finally() {
        let work = "$n += $a[0];".repeat(64);
        let file = compile_generated(format!(
            "<?php
            function early($a, $stop) {{
                if ($stop) return 1;
                $n = 0; {work} return $n;
            }}
            function chained($a, $stop) {{
                done: if ($stop) return 1;
                goto start;
                middle: goto done;
                start: $n = 0; {work} $stop = true; goto middle;
            }}
            function guarded($a, $stop) {{
                try {{ if ($stop) return 1; $n = 0; {work} return $n; }}
                finally {{ echo 'done'; }}
            }}
            function suspended($a, $stop) {{
                if ($stop) return 1; $n = 0; {work} yield $n;
            }}
            function caught($a, $stop) {{
                try {{ if ($stop) return $a[0]; }}
                catch (Throwable $e) {{ return 0; }}
                $n = 0; {work} return $n;
            }}"
        ));
        let body = |i: usize| file.functions[i].op_array().unwrap();
        let first = |oa: &OpArray| {
            oa.ops
                .iter()
                .find(|op| matches!(op.code, Opcode::Return | Opcode::GeneratorReturn))
                .unwrap()
                .jmp
        };
        let early = body(0);
        assert!(early.num_slots >= 64);
        assert_eq!(first(early), early.num_slots - early.vars.len() as u32);
        for i in 1..=3 {
            assert!(body(i).num_slots >= 64);
            assert_eq!(first(body(i)), 0);
        }
        let caught = body(4);
        assert!(first(caught) >= 32 && first(caught) < caught.num_slots - caught.vars.len() as u32);
    }

    /// Only for the forward-only match and switch bodies below. Count live
    /// values at opcode boundaries, including the branch input and subject,
    /// independently of the number of reserved frame slots.
    fn dispatch_peak_live(oa: &OpArray) -> u32 {
        let bit = |operand| match operand {
            Operand::Cv(i) | Operand::Tmp(i) => 1_u64 << i,
            Operand::Const(_) | Operand::Unused => 0,
            Operand::Path => panic!("unexpected path operand"),
        };
        assert!(oa.num_slots <= 64);
        let mut live = vec![0_u64; oa.ops.len() + 1];
        for (ip, op) in oa.ops.iter().enumerate().rev() {
            let target = op.jmp as usize;
            let next = live[ip + 1];
            let out = match op.code {
                Opcode::Return => 0,
                Opcode::Jmp if target > ip => live[target],
                Opcode::JmpNz if target > ip => next | live[target],
                Opcode::CaseStrict if target > ip => next | live[target],
                Opcode::Recv | Opcode::Case | Opcode::CaseStrict | Opcode::QmAssign => next,
                _ => panic!("unexpected dispatch control flow at {ip}"),
            };
            live[ip] = (out & !bit(op.result)) | bit(op.op1) | bit(op.op2);
        }
        live.into_iter().map(u64::count_ones).max().unwrap()
    }

    #[test]
    #[ignore = "isolated compiler measurement, run optimized with --ignored --nocapture"]
    fn literal_dispatch_metrics() {
        use std::fmt::Write;
        use std::time::Instant;
        for size in [4, 16, 256, 1024] {
            for strict in [false, true] {
                for integers in [false, true] {
                    let mut source = String::from("<?php function f($x) {");
                    source.push_str(if strict {
                        "return match ($x) {"
                    } else {
                        "switch ($x) {"
                    });
                    for i in 0..size {
                        let key = if integers {
                            (i - size / 2).to_string()
                        } else {
                            format!("'id{i:04}'")
                        };
                        if strict {
                            write!(source, "{key}=>{i},").unwrap();
                        } else {
                            write!(source, "case {key}:return {i};").unwrap();
                        }
                    }
                    source.push_str(if strict {
                        "default=>-1};}"
                    } else {
                        "default:return -1;}}"
                    });
                    let src = source.as_bytes();
                    let ast = php_parser::parse(src).unwrap();
                    let compile = || {
                        crate::compile::compile(&TestEnv, &ast, b"dispatch.php", src, false, false)
                            .unwrap()
                    };
                    let (file, warnings) = compile();
                    assert!(warnings.is_empty());
                    let oa = file.functions[0].op_array().unwrap();
                    let peak = dispatch_peak_live(oa);
                    assert_eq!(peak, 2);
                    let mut samples = [0; 11];
                    for sample in &mut samples {
                        let start = Instant::now();
                        let result = std::hint::black_box(compile());
                        *sample = start.elapsed().as_nanos();
                        drop(result);
                    }
                    samples.sort_unstable();
                    println!(
                        "labels={size} strict={strict} integers={integers} ops={} slots={} peak_live={peak} table_bytes={} compile_ns={}",
                        oa.ops.len(),
                        oa.num_slots,
                        oa.case_dispatch.heap_size(),
                        samples[5]
                    );
                }
            }
        }
    }

    fn op(code: Opcode, op1: Operand, op2: Operand, result: Operand) -> Op {
        Op {
            code,
            op1,
            op2,
            result,
            ext: 0,
            jmp: 0,
            line: 1,
        }
    }

    #[test]
    fn discarded_results_leave_no_slot_or_gap_in_cleanup_ranges() {
        use Operand::{Cv, Tmp, Unused};
        let mut ops = [
            op(Opcode::PostInc, Cv(0), Unused, Unused),
            op(Opcode::New, Unused, Unused, Tmp(2)),
            op(Opcode::DoFcall, Unused, Unused, Unused),
            op(Opcode::Assign, Cv(0), Tmp(2), Unused),
            op(Opcode::FeFree, Tmp(3), Unused, Unused),
            op(Opcode::FeFree, Tmp(3), Unused, Unused),
        ];
        ops[1].jmp = 2;
        ops[4].ext = 1;
        let (count, ranges) = number_temporaries(&mut ops, 1, 5);
        assert_eq!(count, 3);
        assert_eq!(ops[1].result, Tmp(1));
        assert_eq!(ops[3].op2, Tmp(1));
        assert_eq!(ops[4].op1, Tmp(2));
        assert_eq!(ops[4].jmp, 1);
        let [range] = ranges.as_slice() else {
            panic!("missing NEW range")
        };
        assert_eq!(
            (range.slot, range.start, range.call, range.end),
            (1, 2, 2, 4)
        );
    }

    #[test]
    fn branch_conditions_do_not_materialize_boolean_results() {
        let file = compile_generated(
            "<?php function f($a, $b, $c) {
                if (!($a && !$b) || $c) return 1;
                while ($a && ($b || !$c)) { $a = false; }
                return 0;
            }"
            .to_owned(),
        );
        let body = file.functions[0].op_array().unwrap();
        assert_eq!(body.num_slots, 3);
        assert_eq!(
            body.ops
                .iter()
                .filter(|op| matches!(op.code, Opcode::JmpZ | Opcode::JmpNz))
                .count(),
            6
        );
    }

    #[test]
    fn array_builders_span_all_appends_and_reuse_consumed_storage() {
        let build = "$a = [$v, [$v], ...$rest, $v . 'x' => $v . 'y'];";
        let file = compile_generated(format!(
            "<?php function f($v, $rest) {{ {} return $a; }}",
            build.repeat(32)
        ));
        let body = file.functions[0].op_array().unwrap();
        let mut outer = None;
        let mut builds = 0;
        for op in &body.ops {
            match op.code {
                Opcode::InitArray if outer.is_none() => outer = Some(op.result),
                Opcode::InitArray => assert_ne!(Some(op.result), outer),
                Opcode::AddArrayElement | Opcode::AddArrayUnpack => {
                    assert_eq!(Some(op.result), outer);
                    assert_ne!(op.result, op.op1);
                    assert_ne!(op.result, op.op2);
                }
                Opcode::Assign => {
                    assert_eq!(Some(op.op2), outer.take());
                    builds += 1;
                }
                _ => {}
            }
        }
        assert_eq!(builds, 32);
        // Three CVs, one outer array, and at most two simultaneous inputs.
        assert_eq!(body.num_slots, 6);
    }

    #[test]
    fn small_functions_reuse_taken_inputs_and_keep_predicates_separate() {
        let file = compile_generated(
            "<?php function f($a) {
                if (isset($a[0]['key'])) return $a[0]['key'];
                return isset($a[1]['key']);
            }"
            .to_owned(),
        );
        let body = file.functions[0].op_array().unwrap();
        // One local, two overlapping dimension reads and one boolean.
        assert_eq!(body.num_slots, 4);
        let tests: Vec<_> = body
            .ops
            .iter()
            .filter(|op| op.code == Opcode::IssetIsEmptyDimObj)
            .collect();
        assert_eq!(tests.len(), 2);
        assert_eq!(tests[0].result, tests[1].result);
        assert_eq!(tests[0].op1, tests[1].op1);
        assert_ne!(tests[0].op1, tests[0].result);
    }

    #[test]
    fn isset_short_circuits_into_the_last_predicate_result() {
        let file = compile_generated(
            "<?php function f($a, $b, $c) { return isset($a, $b[0], $c?->key); }".to_owned(),
        );
        let body = file.functions[0].op_array().unwrap();
        assert!(!body.ops.iter().any(|op| op.code == Opcode::QmAssign));
        let end = body
            .ops
            .iter()
            .position(|op| op.code == Opcode::Return)
            .unwrap();
        let result = body.ops[end].op1;
        assert!(matches!(result, Operand::Tmp(_)));
        assert_eq!(body.ops[end - 1].result, result);
        let mut edges = 0;
        for op in &body.ops[..end] {
            if matches!(op.code, Opcode::JmpZEx | Opcode::JmpNull) {
                assert_eq!(op.jmp as usize, end);
                assert_eq!(op.result, result);
                assert_ne!(op.op1, result);
                edges += 1;
            }
        }
        assert_eq!(edges, 3);
    }

    #[test]
    fn adjacent_consumed_temporaries_share_slots_without_crossing_a_jump() {
        let mut oa = OpArray {
            num_slots: 41,
            vars: vec![crate::zval::ZStr::from("value")],
            ..OpArray::default()
        };
        let ignored = Operand::Unused;
        let value = Operand::Cv(0);
        for slot in 1..41 {
            oa.ops
                .push(op(Opcode::Concat, value, value, Operand::Tmp(slot)));
            if slot == 20 {
                let mut jump = op(Opcode::Jmp, ignored, ignored, ignored);
                jump.jmp = oa.ops.len() as u32 + 1;
                oa.ops.push(jump);
            }
            oa.ops
                .push(op(Opcode::Assign, value, Operand::Tmp(slot), ignored));
        }
        oa.ops.push(op(Opcode::Echo, value, ignored, ignored));
        reuse_temporaries(&mut oa);
        assert_eq!(oa.num_slots, 4);
        let mut reads = oa.ops.iter().filter(|op| op.code == Opcode::Assign);
        for (index, assign) in reads.by_ref().enumerate() {
            let expected = match index {
                0..19 => 1,
                19 => 2,
                _ => 3,
            };
            assert_eq!(assign.op2, Operand::Tmp(expected));
        }
    }

    #[test]
    fn overlapping_scalar_and_owned_values_never_alias() {
        let mut oa = OpArray {
            num_slots: 81,
            vars: vec![crate::zval::ZStr::from("text")],
            ..OpArray::default()
        };
        let cv = Operand::Cv(0);
        let skip = Operand::Unused;
        for i in (1..81).step_by(4) {
            let [a, n, b, c] = [i, i + 1, i + 2, i + 3].map(Operand::Tmp);
            oa.ops.push(op(Opcode::Concat, cv, cv, a));
            oa.ops.push(op(Opcode::Assign, cv, a, skip));
            oa.ops.push(op(Opcode::Strlen, cv, skip, n));
            oa.ops.push(op(Opcode::Concat, cv, cv, b));
            oa.ops.push(op(Opcode::Concat, n, b, c));
            oa.ops.push(op(Opcode::Echo, c, skip, skip));
        }
        reuse_temporaries(&mut oa);
        assert_eq!(oa.num_slots, 4);
        let (expressions, remainder) = oa.ops.as_chunks::<6>();
        assert!(remainder.is_empty());
        for ops in expressions {
            let concat = &ops[4];
            assert_eq!(concat.op1, ops[2].result);
            assert_eq!(concat.op2, ops[3].result);
            assert_ne!(concat.op1, concat.op2);
            assert_ne!(concat.result, concat.op1);
            assert_ne!(concat.result, concat.op2);
            assert_eq!(ops[0].result, ops[3].result);
        }
    }

    #[test]
    fn binary_inputs_and_short_circuit_results_have_bounded_storage() {
        let body = "if ($o->a === $o->b || ($o->c && $o->d + $o->e < 0)) return 1;";
        let compile = |n| {
            compile_generated(format!(
                "<?php function f($o) {{ {} return 0; }}",
                body.repeat(n)
            ))
        };
        let small = compile(2);
        let large = compile(128);
        let oa = large.functions[0].op_array().unwrap();
        assert_eq!(
            oa.num_slots,
            small.functions[0].op_array().unwrap().num_slots
        );
        for op in oa.ops.iter() {
            if matches!(op.code, Opcode::Add | Opcode::IsIdentical) {
                assert_ne!(op.op1, op.op2);
                assert_ne!(op.result, op.op1);
                assert_ne!(op.result, op.op2);
            }
        }
    }

    #[test]
    fn scalar_temporaries_reuse_slots_across_blocks() {
        let mut oa = OpArray {
            num_slots: 41,
            vars: vec![crate::zval::ZStr::from("value")],
            ..OpArray::default()
        };
        let ignored = Operand::Unused;
        let value = Operand::Cv(0);
        for slot in 1..41 {
            oa.ops
                .push(op(Opcode::Strlen, value, ignored, Operand::Tmp(slot)));
            if slot == 20 {
                let mut jump = op(Opcode::Jmp, ignored, ignored, ignored);
                jump.jmp = oa.ops.len() as u32 + 1;
                oa.ops.push(jump);
            }
            oa.ops
                .push(op(Opcode::Assign, value, Operand::Tmp(slot), ignored));
        }
        oa.ops.push(op(Opcode::Echo, value, ignored, ignored));
        reuse_temporaries(&mut oa);
        assert_eq!(oa.num_slots, 3);
        let mut reads = oa.ops.iter().filter(|op| op.code == Opcode::Assign);
        for (index, assign) in reads.by_ref().enumerate() {
            let expected = if index == 19 { 2 } else { 1 };
            assert_eq!(assign.op2, Operand::Tmp(expected));
        }
    }

    #[test]
    fn protected_blocks_reuse_private_slots_and_keep_handlers_separate() {
        let assignments = "$v = $v + 1;".repeat(1024);
        let file = compile_generated(format!(
            "<?php function f($v) {{ try {{ {assignments} }} catch (Throwable) {{ {assignments} }} finally {{ {assignments} }} return $v; }}"
        ));
        let oa = file.functions[0].op_array().unwrap();
        let slots: Vec<_> = oa
            .ops
            .iter()
            .filter(|op| op.code == Opcode::Add)
            .map(|op| op.result)
            .collect();
        assert_eq!(slots.len(), 3072);
        for group in slots.as_chunks::<1024>().0 {
            assert!(group.iter().all(|slot| *slot == group[0]));
        }
        assert_ne!(slots[0], slots[1024]);
        assert_ne!(slots[0], slots[2048]);
        assert_ne!(slots[1024], slots[2048]);
        assert!(oa.num_slots < 16);
    }

    #[test]
    fn call_arguments_keep_distinct_slots_until_do_fcall() {
        let file = compile_generated(
            r#"<?php
            function f($fn, $a, $b, $k) {
                $r1 = $fn($a[$k] ?? null, $b[$k] ?? null, $a[$k] === 1, $b[$k] === 2);
                $r2 = $fn($a[$k] ?? null, $b[$k] ?? null, $a[$k] === 1, $b[$k] === 2);
                return [$r1, $r2];
            }
            function g($x) {
                return substr($x->get(), 4);
            }"#
            .to_owned(),
        );
        let oa = file.functions[0].op_array().unwrap();
        let mut current = Vec::new();
        let mut calls = 0;
        for op in &oa.ops {
            match op.code {
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    if let Operand::Tmp(slot) = op.op1 {
                        assert!(
                            !current.contains(&slot),
                            "duplicate temporary slot {slot} within one call"
                        );
                        current.push(slot);
                    }
                }
                Opcode::DoFcall => {
                    assert_eq!(current.len(), 4);
                    current.clear();
                    calls += 1;
                }
                _ => {}
            }
        }
        assert_eq!(calls, 2);
        // Sequential calls still reuse argument slots once the first DoFcall finishes.
        assert!(
            oa.num_slots <= 16,
            "unexpected slot growth: {}",
            oa.num_slots
        );

        // Single-argument nested builtin still allows DoFcall to reuse the sent slot.
        let g = file.functions[1].op_array().unwrap();
        let send_tmp = g
            .ops
            .iter()
            .find_map(|op| {
                (matches!(
                    op.code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                ) && matches!(op.op1, Operand::Tmp(_)))
                .then_some(op.op1)
            })
            .unwrap();
        let outer_do = g
            .ops
            .iter()
            .rev()
            .find(|op| op.code == Opcode::DoFcall)
            .unwrap();
        assert_eq!(outer_do.result, send_tmp);
    }

    #[test]
    fn interpolation_and_fallback_slots_are_bounded() {
        let body = r#"$x = $a[0] ?? $a[1]; $y = $x ?: $a[2]; $v = "[$x:{$a[3]}:$y]";"#;
        let file = compile_generated(format!(
            "<?php function f($a) {{ {} return $v; }}",
            body.repeat(64)
        ));
        let oa = file.functions[0].op_array().unwrap();
        // Four locals plus at most two live operands and one result.
        assert!(oa.num_slots <= 7, "{} slots", oa.num_slots);
        for op in &oa.ops {
            match op.code {
                Opcode::RopeAdd => {
                    assert_eq!(op.op1, op.result);
                    assert_ne!(op.op2, op.result);
                }
                Opcode::Coalesce | Opcode::JmpSet => {
                    assert_ne!(op.op1, op.result);
                    assert_eq!(oa.ops[op.jmp as usize - 1].result, op.result);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn exact_returns_skip_checks_only_when_all_paths_fit() {
        let file = compile_generated(
            r#"<?php
            function yes($a): bool { return $a && $a[0] === 1; }
            function row($a): array { return [$a, ...$a]; }
            function text($a): string { return "value=$a"; }
            function compare($a): int { return $a <=> 1; }
            function narrow($a): true { return $a === 1; }
            function widen($a): float { return (int)$a; }
            function fallback($a): string { return $a ?? 'x'; }
            function &alias($a): bool { return $a !== null; }
            function dynamic($a): int { return $a + 1; }"#
                .to_owned(),
        );
        for (index, function) in file.functions.iter().enumerate() {
            let oa = function.op_array().unwrap();
            let checked = oa
                .ops
                .iter()
                .any(|op| op.code == Opcode::VerifyReturnType && !op.op1.is_unused());
            assert_eq!(checked, index >= 4, "function {index}");
        }
    }

    #[test]
    fn literal_return_proof_does_not_erase_missing_return_or_coercion() {
        let file = compile_generated(
            "<?php function exact(): int { return 7; }
            function widen(): float { return 7; }
            function missing(): int {}
            function &byref(): int { return 7; }"
                .to_owned(),
        );
        let body = |i: usize| file.functions[i].op_array().unwrap();
        assert_eq!(body(0).num_slots, 0);
        assert_eq!(body(2).num_slots, 0);
        assert!(matches!(
            body(0).constant_return(),
            Some(crate::zval::Zval::Long(7))
        ));
        assert!(
            body(0)
                .ops
                .iter()
                .any(|op| op.code == Opcode::VerifyReturnType && op.op1 == Operand::Unused)
        );
        for i in 1..4 {
            assert!(body(i).constant_return().is_none());
        }
    }

    #[test]
    fn boolean_switch_branches_on_labels_without_comparison_slots() {
        let file = compile_generated(
            "<?php function yes($x) { switch (true) { case $x: return 1; } }
            function no($x) { switch (false) { case $x: return 2; } }
            function dynamic($v, $x) { switch ($v) { case $x: return 3; } }"
                .to_owned(),
        );
        for (i, branch) in [Opcode::JmpNz, Opcode::JmpZ].into_iter().enumerate() {
            let body = file.functions[i].op_array().unwrap();
            assert!(!body.ops.iter().any(|op| op.code == Opcode::Case));
            assert!(
                body.ops
                    .iter()
                    .any(|op| op.code == branch && op.op1 == Operand::Cv(0))
            );
        }
        let body = file.functions[2].op_array().unwrap();
        assert!(body.ops.iter().any(|op| op.code == Opcode::Case));
    }

    #[test]
    fn generated_match_and_switch_do_not_grow_slots_per_case() {
        let arms = (0..512)
            .map(|i| format!("{i} => {i}"))
            .collect::<Vec<_>>()
            .join(",");
        let match_file = compile_generated(format!(
            "<?php function generated_match() {{ $x = 17; $y = match ($x) {{{arms}}}; }}"
        ));
        let switch_cases = (0..512)
            .map(|i| format!("case {i}: $y = {i}; break;"))
            .collect::<Vec<_>>()
            .join("");
        let switch_file = compile_generated(format!(
            "<?php function generated_switch() {{ $x = 17; switch ($x) {{{switch_cases} default: $y = -1;}} }}"
        ));

        // The top-level op array only binds the declarations. Inspect the
        // generated function bodies, where compiler slot reuse runs.
        let match_oa = match_file.functions[0].op_array().expect("match body");
        let switch_oa = switch_file.functions[0].op_array().expect("switch body");
        for (oa, case_code) in [(match_oa, Opcode::CaseStrict), (switch_oa, Opcode::Case)] {
            assert_eq!(oa.ops.iter().filter(|op| op.code == case_code).count(), 512);
            assert!(
                oa.num_slots < 64,
                "case count leaked into slots: {}",
                oa.num_slots
            );
            for (index, op) in oa.ops.iter().enumerate() {
                if op.code == case_code {
                    let Operand::Tmp(value) = op.result else {
                        panic!("case comparison did not produce a temporary")
                    };
                    assert_eq!(oa.ops[index + 1].code, Opcode::JmpNz);
                    assert_eq!(oa.ops[index + 1].op1, Operand::Tmp(value));
                }
            }
        }
    }
}
