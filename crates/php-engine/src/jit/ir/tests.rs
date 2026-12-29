use super::graph::*;
use super::regalloc::Loc;
use super::*;
use crate::jit::{LoopState, abi::LoopExit};
use crate::opcode::{OpArrayRef, Opcode, Operand};
use crate::vm::Frame;
use crate::zval::{ZStr, Zval};

fn run(vm: &mut Vm<'_>, src: &str, expected: &[u8]) {
    vm.capture_output();
    assert_eq!(vm.run_direct(src), 0);
    assert_eq!(vm.take_output(), expected);
}

fn assert_ir(oa: &OpArrayRef) {
    assert!(
        oa.jit()
            .loops
            .borrow()
            .iter()
            .any(|s| matches!(s.state, LoopState::Ir(_))),
        "expected SSA entry for {:#?}",
        &oa.ops[..]
    );
}

fn fixture(vm: &mut Vm<'_>, source: &str, args: Vec<Zval>) -> (OpArrayRef, usize, usize, usize) {
    assert_eq!(vm.run_direct(source), 0);
    let func = vm.find_function(b"probe").unwrap();
    let oa = func.op_array().unwrap().clone();
    let mut frame = Frame::new(func, Some(oa.clone()));
    for (slot, z) in frame.slots.iter_mut().zip(args) {
        *slot = z;
    }
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let (header, end) = {
        let loops = oa.jit().loops.borrow();
        assert_eq!(loops.len(), 1);
        (loops[0].header_ip as usize, loops[0].backedge_ip as usize)
    };
    (oa, fi, header, end)
}

fn enter(vm: &mut Vm<'_>, fi: usize, oa: &OpArrayRef, entry: LoopEntryFn, budget: u64) -> LoopExit {
    let slots = vm.frames[fi].slots.as_mut_ptr();
    // SAFETY: this frame and op array are the ones used to compile entry.
    unsafe { entry(vm, slots, oa.literals.as_ptr(), oa.as_ptr(), fi, budget) }
}

#[test]
fn integer_diamond_continue_break_and_request_clear() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function probe($i, $n) {
            $sum = 0;
            while ($i < $n) {
                ++$i;
                if ($i === 54) break;
                if (($i & 1) === 0) continue;
                if ($i < 25) $sum += $i; else $sum -= $i;
            }
            return "$i,$sum";
        }
        echo probe(0, 100);
    "#,
        b"54,-441",
    );
    let oa = vm
        .find_function(b"probe")
        .unwrap()
        .op_array()
        .unwrap()
        .clone();
    assert_ir(&oa);
    drop(vm);
    assert!(matches!(oa.jit().loops.borrow()[0].state, LoopState::Cold));
}

#[test]
fn byte_scanner_hoists_lengths_and_data() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($text, $i, $sum) {
            while ($i < strlen($text)) {
                if ($text[$i] === 'a') $sum += strlen($text);
                else if ($text[$i] !== 'b') break;
                ++$i;
            }
        }
    "#,
        vec![
            Zval::Str(ZStr::new(b"abbaab!".to_vec())),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    assert!(g.blocks.len() > 3);
    assert_eq!(g.blocks[0].params.len(), 2);
    for b in &g.blocks {
        for e in b.edges() {
            if let Edge::Jump(target, args) = e {
                let params = &g.blocks[target.0].params;
                assert_eq!(params.len(), args.len());
                for (&arg, &p) in args.iter().zip(params) {
                    assert_eq!(g.ty(arg), g.ty(p));
                }
            }
        }
    }
    opt::optimize(&mut g);
    let entry: Vec<_> = g.entry.body.iter().map(|v| g.values[v.0].kind).collect();
    assert_eq!(
        entry.iter().filter(|k| matches!(k, Kind::Len(_))).count(),
        1
    );
    assert_eq!(
        entry.iter().filter(|k| matches!(k, Kind::Data(_))).count(),
        1
    );
    assert_eq!(
        entry
            .iter()
            .filter(|k| matches!(k, Kind::GuardTag(0, Type::StrPtr)))
            .count(),
        1
    );
    assert_eq!(
        entry
            .iter()
            .filter(|k| matches!(k, Kind::LoadSlot(0)))
            .count(),
        1
    );
    let plan = regalloc::allocate(&g).unwrap();
    let entry = emit::emit(&g, &plan).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 100);
    assert_eq!(exit.next_ip, end + 1);
    assert!(matches!(
        &vm.frames[fi].slots[..3],
        [_, Zval::Long(6), Zval::Long(21)]
    ));
}

#[test]
fn timeout_then_type_change_and_normal_exit() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($i,$n,$x) { while ($i < $n) { $x += $i; ++$i; } }",
        vec![Zval::Long(0), Zval::Long(10), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 4);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 0));
    assert!(matches!(
        &vm.frames[fi].slots[..3],
        [Zval::Long(4), _, Zval::Long(6)]
    ));
    vm.frames[fi].slots[1] = Zval::Double(4.5);
    let exit = enter(&mut vm, fi, &oa, entry, 7);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 7));
    assert!(matches!(
        &vm.frames[fi].slots[..3],
        [Zval::Long(4), _, Zval::Long(6)]
    ));
    vm.frames[fi].slots[1] = Zval::Long(10);
    let exit = enter(&mut vm, fi, &oa, entry, 7);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (end + 1, 1));
    assert!(matches!(
        &vm.frames[fi].slots[..3],
        [Zval::Long(10), _, Zval::Long(45)]
    ));
}

#[test]
fn overflow_restores_live_operand_at_compound_assignment() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($i,$total) { while ($i < 20) { ++$i; $total += $i * 3; } }",
        vec![Zval::Long(0), Zval::Long(i64::MAX - 3)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    let op = &oa.ops[exit.next_ip];
    assert_eq!(op.code, Opcode::AssignOp);
    let Operand::Tmp(tmp) = op.op2 else { panic!() };
    assert!(matches!(vm.frames[fi].slots[tmp as usize], Zval::Long(6)));
    assert!(matches!(
        &vm.frames[fi].slots[..2],
        [Zval::Long(2), Zval::Long(i64::MAX)]
    ));
}

#[test]
fn bounds_miss_and_live_byte_resume_before_fetch() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($s,$i) { while ($i < 30) { ++$i; if ($s[0] !== $s[$i]) break; } }",
        vec![Zval::Str(ZStr::new(b"aaa".to_vec())), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::FetchDimR);
    assert!(matches!(vm.frames[fi].slots[1], Zval::Long(3)));
    let Operand::Tmp(t) = oa.ops[exit.next_ip - 1].result else {
        panic!()
    };
    assert!(matches!(&vm.frames[fi].slots[t as usize], Zval::Str(s) if s.as_bytes()==b"a"));
}

#[test]
fn scan_helpers_preserve_live_registers_and_replay_false() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function probe($text) {
            $i = $n = 0;
            $x = 1.5;
            while ($i < strlen($text)) {
                $i += strspn($text, ' ', $i);
                $n += strcspn($text, ',;', $i);
                $p = strpos($text, ',', $i);
                if ($p === false) break;
                $i = $p + 1;
                $x += 0.5;
            }
            return "$i,$n,$x";
        }
        echo probe(str_repeat('  abc,', 50) . 'last');
    "#,
        b"300,154,26.5",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn property_changes_in_cold_branch_are_seen_on_reentry() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Reader {
            public string $s;
            public int $weight = 3;
            function walk() {
                $sum = $i = 0;
                while ($i < strlen($this->s)) {
                    if ($this->s[$i] === 'x') $sum += $this->weight;
                    if (++$i === 40) $this->s = str_repeat('y', 60);
                }
                return "$sum/$i";
            }
        }
        $r = new Reader;
        $r->s = str_repeat('x', 90);
        echo $r->walk(), ',', $r->walk();
    "#,
        b"120/60,0/60",
    );
    let f = &vm.classes[b"reader".as_slice()].methods[b"walk".as_slice()];
    assert_ir(f.op_array().unwrap());
}

#[test]
fn high_pressure_spills_and_parallel_phi_cycles() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let names = (0..24).map(|i| format!("$v{i}")).collect::<Vec<_>>();
    let mut src = format!(
        "function probe($i,{}) {{ while ($i < 5) {{ ",
        names.join(",")
    );
    for name in &names {
        src.push_str(&format!("++{name};"));
    }
    src.push_str("$tmp=$v0; $v0=$v1; $v1=$tmp; ++$i; } }");
    let (oa, fi, header, end) = fixture(
        &mut vm,
        &src,
        std::iter::once(Zval::Long(0))
            .chain((0..25).map(Zval::Long))
            .collect(),
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    let plan = regalloc::allocate(&g).unwrap();
    assert!(plan.loc.iter().any(|l| matches!(l, Loc::Stack(_))));
    let entry = emit::emit(&g, &plan).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 8);
    assert_eq!(exit.next_ip, end + 1);
    for i in 0..24 {
        let expect = if i < 2 { 1 - i } else { i };
        assert!(matches!(vm.frames[fi].slots[i+1], Zval::Long(n) if n == (expect + 5) as i64));
    }
}

#[test]
fn byte_local_and_short_circuit_phi() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function probe($s) {
            $n = 0;
            $i = 0;
            while ($i < strlen($s)) {
                $ch = $s[$i++];
                $found = $ch === 'a' || $ch === 'b';
                if ($found) ++$n;
            }
            return "$n,$ch";
        }
        echo probe(str_repeat('ab0', 50));
    "#,
        b"100,0",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn property_arguments_to_spans_are_rebound() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Segments {
            public string $text;
            function countRuns() {
                $i = $count = 0;
                while ($i < strlen($this->text)) {
                    $i += strspn($this->text, 'ab', $i, 4);
                    $i += strcspn($this->text, 'ab', $i);
                    ++$count;
                }
                return $count;
            }
        }
        $r = new Segments;
        $r->text = str_repeat('ab:', 35);
        echo $r->countRuns(), ',';
        $r->text = str_repeat('aaaaab:', 35);
        echo $r->countRuns();
    "#,
        b"35,70",
    );
    let f = &vm.classes[b"segments".as_slice()].methods[b"countruns".as_slice()];
    assert_ir(f.op_array().unwrap());
}

#[test]
fn cse_propagates_copies_into_snapshots_and_discards_dead_values() {
    let mut g = Graph::default();
    let x = g.value(Kind::Param, Type::Int, None);
    let y = g.value(Kind::Param, Type::Int, None);
    let a = g.value(Kind::Binary(Opcode::BwAnd, x, y), Type::Int, None);
    let copy = g.value(Kind::Copy(a), Type::Int, None);
    let redundant = g.value(Kind::Binary(Opcode::BwAnd, x, y), Type::Int, None);
    let dead = g.value(Kind::Unary(Opcode::BwNot, x), Type::Int, None);
    let checked = g.value(
        Kind::Binary(Opcode::Add, copy, redundant),
        Type::Int,
        Some(Snapshot {
            ip: 8,
            slots: vec![(1, copy)],
        }),
    );
    g.blocks.push(Block {
        params: vec![x, y],
        body: vec![a, copy, redundant, dead, checked],
        next: Some(Edge::Exit(Snapshot {
            ip: 9,
            slots: vec![(2, redundant)],
        })),
        ..Default::default()
    });
    opt::optimize(&mut g);
    assert_eq!(g.blocks[0].body, [a, checked]);
    assert_eq!(g.values[checked.0].kind, Kind::Binary(Opcode::Add, a, a));
    assert_eq!(g.values[checked.0].exit.as_ref().unwrap().slots, [(1, a)]);
    let Some(Edge::Exit(exit)) = &g.blocks[0].next else {
        panic!()
    };
    assert_eq!(exit.slots, [(2, a)]);
}

#[test]
fn unsupported_tier_decisions_do_not_borrow_metadata_and_reset() {
    use crate::jit::{FramelessState, MethodState, OpArrayJit};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, _) = fixture(
        &mut vm,
        "function probe($i) { while ($i < 10) ++$i; }",
        vec![Zval::Long(0)],
    );
    let jit = OpArrayJit::for_ops(&oa.ops);
    assert!(jit.check_or_bind_scope(None));
    jit.replace_frameless_state(FramelessState::Unsupported);
    jit.replace_method_state(MethodState::Unsupported);
    jit.loops.borrow_mut()[0].state = LoopState::Unsupported;
    {
        let _method = jit.method_state.borrow_mut();
        let _frameless = jit.frameless_state.borrow_mut();
        assert!(!jit.should_osr_at_backedge(header, true));
        assert!(
            jit.get_or_compile_frameless(&vm, &vm.frames[fi].func, &oa, None, None)
                .is_none()
        );
        assert!(
            jit.try_method_jit_osr(&mut vm, fi, &oa, header, &mut 10)
                .is_none()
        );
    }
    jit.clear();
    assert!(!jit.frameless_unsupported.get() && !jit.method_unsupported.get());
}

#[test]
fn packed_int_guard_checks_each_element_and_reloads_bounds() {
    use crate::array::{ArrayHandle, ZArray};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let array = |items| Zval::Arr(ArrayHandle::new(ZArray::from_list(items)));
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($a, $i, $sum) { while ($i < 10) { $sum += $a[$i]; ++$i; } }",
        vec![
            array(vec![Zval::Long(2), Zval::Long(3)]),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::FetchDimR);
    assert!(matches!(
        &vm.frames[fi].slots[1..3],
        [Zval::Long(2), Zval::Long(5)]
    ));
    vm.frames[fi].slots[0] = array(vec![
        Zval::Long(2),
        Zval::Long(3),
        Zval::Long(4),
        Zval::Null,
    ]);
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(miss.next_ip, exit.next_ip);
    assert!(matches!(
        &vm.frames[fi].slots[1..3],
        [Zval::Long(3), Zval::Long(9)]
    ));
}
