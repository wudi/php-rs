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
    // The else-if label is reached by the taken edge over the first arm.
    assert_eq!(
        g.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|id| matches!(g.values[id.0].kind, Kind::Fetch { .. }))
            .count(),
        1
    );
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
            slots: vec![(Slot::Local(1), copy)],
        }),
    );
    g.blocks.push(Block {
        params: vec![x, y],
        body: vec![a, copy, redundant, dead, checked],
        next: Some(Edge::Exit(Snapshot {
            ip: 9,
            slots: vec![(Slot::Local(2), redundant)],
        })),
        ..Default::default()
    });
    opt::optimize(&mut g);
    assert_eq!(g.blocks[0].body, [a, checked]);
    assert_eq!(g.values[checked.0].kind, Kind::Binary(Opcode::Add, a, a));
    assert_eq!(
        g.values[checked.0].exit.as_ref().unwrap().slots,
        [(Slot::Local(1), a)]
    );
    let Some(Edge::Exit(exit)) = &g.blocks[0].next else {
        panic!()
    };
    assert_eq!(exit.slots, [(Slot::Local(2), a)]);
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
            jit.get_or_compile_frameless(&vm, vm.frames[fi].func.as_func_ref(), &oa, None, None)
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

#[test]
fn folds_scalars_without_hiding_checked_failures_or_float_signs() {
    use Opcode::*;
    let mut g = Graph::default();
    let x = g.value(Kind::Param, Type::Int, None);
    let b = g.value(Kind::Param, Type::Bool, None);
    let mut block = Block {
        params: vec![x, b],
        ..Default::default()
    };
    let mut push = |kind, ty, checked: bool| {
        let id = g.value(kind, ty, checked.then(Snapshot::default));
        block.body.push(id);
        id
    };
    let zero = push(Kind::Const(0), Type::Int, false);
    let one = push(Kind::Const(1), Type::Int, false);
    let max = push(Kind::Const(i64::MAX as u64), Type::Int, false);
    let sum = push(Kind::Binary(Add, x, zero), Type::Int, true);
    let product = push(Kind::Binary(Mul, one, sum), Type::Int, true);
    let two = push(Kind::Binary(Add, one, one), Type::Int, true);
    let equal = push(Kind::Binary(IsIdentical, two, one), Type::Bool, false);
    let yes = push(Kind::Unary(BoolNot, equal), Type::Bool, false);
    let not = push(Kind::Unary(BoolNot, b), Type::Bool, false);
    let twice = push(Kind::Unary(BoolNot, not), Type::Bool, false);
    let overflow = push(Kind::Binary(Add, max, one), Type::Int, true);
    let modulo = push(Kind::Binary(Mod, x, zero), Type::Int, true);
    let f = push(Kind::Const((-0.0f64).to_bits()), Type::Float, false);
    let pos = push(Kind::Const(0), Type::Float, false);
    let float = push(Kind::Binary(Add, f, pos), Type::Float, false);
    block.next = Some(Edge::Exit(Snapshot {
        ip: 1,
        slots: [product, twice, two, yes, float]
            .into_iter()
            .enumerate()
            .map(|(i, v)| (Slot::Local(i as u32), v))
            .collect(),
    }));
    g.blocks.push(block);
    opt::optimize(&mut g);
    let Some(Edge::Exit(exit)) = &g.blocks[0].next else {
        panic!()
    };
    assert_eq!(exit.slots[0].1, x);
    assert_eq!(exit.slots[1].1, b);
    assert_eq!(g.values[two.0].kind, Kind::Const(2));
    assert!(g.values[two.0].exit.is_none());
    assert_eq!(g.values[yes.0].kind, Kind::Const(1));
    assert_eq!(g.blocks[0].body, [overflow, modulo]);
    assert!(g.entry.body.contains(&float));
    assert_eq!(g.values[float.0].kind, Kind::Binary(Add, f, pos));
}

#[test]
fn entry_scalar_guard_dominates_scratch_guards_in_both_arms() {
    let mut g = Graph::default();
    for ty in [Type::Any, Type::Int, Type::Any, Type::Int] {
        let guard = g.value(Kind::GuardTag(2, ty), Type::Any, Some(Snapshot::default()));
        g.blocks.push(Block {
            body: vec![guard],
            ..Default::default()
        });
    }
    opt::optimize(&mut g);
    assert_eq!(g.entry.body.len(), 1);
    assert_eq!(
        g.values[g.entry.body[0].0].kind,
        Kind::GuardTag(2, Type::Int)
    );
    assert!(g.blocks.iter().all(|b| b.body.is_empty()));
}

#[test]
fn promoted_this_properties_commit_at_poll_overflow_and_break() {
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Cursor {
            public int $index = 0;
            public bool $odd = false;
            public int $sum = 0;
            public bool $enabled = true;
            function walk($limit) {
                while ($this->index < $limit) {
                    ++$this->index;
                    $this->odd = !$this->odd;
                    if ($this->enabled) $this->sum += $this->index;
                    if ($this->index === 31) break;
                }
            }
        }
        $c = new Cursor;
        $c->walk(100);
        echo $c->index, ',', (int)$c->odd, ',', $c->sum;
    "#,
        b"31,1,496",
    );
    let class = vm.classes[b"cursor".as_slice()].clone();
    let func = class.methods[b"walk".as_slice()].clone();
    let oa = func.op_array().unwrap().clone();
    assert_ir(&oa);
    let header = oa.jit().loops.borrow()[0].header_ip as usize;
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let obj = ZObj::new(
        class.clone(),
        vec![
            Zval::Long(0),
            Zval::Bool(false),
            Zval::Long(0),
            Zval::Bool(true),
        ],
        Extra::None,
    );
    let mut frame = Frame::new(func, Some(oa.clone()));
    frame.set_scope(Some(class.id));
    frame.this = Some(obj.clone());
    frame.slots[0] = Zval::Long(100);
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let exit = enter(&mut vm, fi, &oa, entry, 3);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 0));
    assert!(matches!(
        &obj.props.borrow()[..],
        [Zval::Long(3), Zval::Bool(true), Zval::Long(6), _]
    ));
    obj.props.borrow_mut()[2] = Zval::Long(i64::MAX);
    let exit = enter(&mut vm, fi, &oa, entry, 5);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::AssignObjOp);
    assert!(matches!(
        &obj.props.borrow()[..],
        [Zval::Long(4), Zval::Bool(false), Zval::Long(i64::MAX), _]
    ));
    let Operand::Tmp(t) = oa.ops[exit.next_ip + 1].op1 else {
        panic!()
    };
    assert!(matches!(vm.frames[fi].slots[t as usize], Zval::Long(4)));
    obj.props.borrow_mut()[1] = Zval::Undef;
    let exit = enter(&mut vm, fi, &oa, entry, 8);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 8));
    assert!(matches!(
        &obj.props.borrow()[..],
        [Zval::Long(4), Zval::Undef, ..]
    ));
}

#[test]
fn substring_identity_and_ord_scan_binary_bytes() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function probe($s, $prefix) {
            $i = $sum = 0;
            while ($i < strlen($s)) {
                if (substr($s, $i, 2) !== $prefix) break;
                if ($s[$i] === 'long') break;
                if ("\xFF" === $s[$i]) $sum += ord($s[$i]);
                if ($s[$i] !== $s[0]) break;
                $i += 2;
            }
            return "$i/$sum";
        }
        echo probe(str_repeat("\xFF\0", 40) . '!', "\xFF\0");
    "#,
        b"80/10200",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn search_arities_and_negative_span_limits() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function probe($s) {
            $i = $n = 0;
            while ($i < 30) {
                $n += strpos($s, 'b');
                $n += strpos($s, 'b', -2);
                $n += strspn($s, 'a');
                $n += strspn($s, 'ab', 1);
                $n += strspn($s, 'ab', 1, -2);
                $n += strcspn($s, 'b');
                $n += strcspn($s, 'a', -2);
                $n += strcspn($s, 'z', 1, 2);
                ++$i;
            }
            return $n;
        }
        echo probe('aabb');
    "#,
        b"480",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn mixed_numeric_comparisons_division_and_zero_bailout() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($i,$x,$n,$d) { while ($x < $n) { ++$i; $x += $i / $d; } }",
        vec![
            Zval::Long(0),
            Zval::Double(0.0),
            Zval::Long(5),
            Zval::Double(2.0),
        ],
    );
    assert!(probe_candidate(&oa.ops[header..=end]));
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(exit.next_ip, end + 1);
    assert!(matches!(
        &vm.frames[fi].slots[..2],
        [Zval::Long(4), Zval::Double(5.0)]
    ));
    vm.frames[fi].slots[1] = Zval::Double(f64::NAN);
    assert_eq!(enter(&mut vm, fi, &oa, entry, 5).timeout_remaining, 4);
    // The backedge targets the first body instruction, before the test.
    assert!(matches!(vm.frames[fi].slots[0], Zval::Long(5)));
    vm.frames[fi].slots[1] = Zval::Double(0.0);
    vm.frames[fi].slots[3] = Zval::Double(-0.0);
    let exit = enter(&mut vm, fi, &oa, entry, 5);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::Div);
    assert!(matches!(vm.frames[fi].slots[0], Zval::Long(6)));
}

#[test]
fn early_division_assignment_replays_before_writing_the_dividend() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($i,$x,$d) { while ($i < 3) { ++$i; $x /= $d; } }",
        vec![Zval::Long(0), Zval::Double(12.0), Zval::Double(2.0)],
    );
    assert!(probe_candidate(&oa.ops[header..=end]));
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
    assert!(matches!(
        &vm.frames[fi].slots[..2],
        [Zval::Long(3), Zval::Double(1.5)]
    ));
    vm.frames[fi].slots[0] = Zval::Long(0);
    vm.frames[fi].slots[2] = Zval::Double(-0.0);
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::AssignOp);
    assert!(matches!(
        &vm.frames[fi].slots[..2],
        [Zval::Long(1), Zval::Double(1.5)]
    ));
}

#[test]
fn ssa_osr_keeps_hot_framed_and_frameless_entries_available() {
    use crate::jit::{
        FramelessCallOutcome, LOOP_HOT_THRESHOLD, MethodRunOutcome, method_hot_threshold,
    };
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($i) { while ($i < 12) ++$i; return $i; }",
        vec![Zval::Long(0)],
    );
    let jit = oa.jit();
    let func = vm.frames[fi].func_ref();
    vm.frames[fi].num_args = 1;
    assert!(jit.ir_loop_entry(header).is_none());
    for _ in 0..LOOP_HOT_THRESHOLD {
        if jit.should_osr_at_backedge(header, true) {
            break;
        }
    }
    assert_eq!(
        jit.try_osr(&mut vm, fi, &oa, header, &mut 100),
        Some(end + 1)
    );
    let entry = jit.ir_loop_entry(header).unwrap();
    assert!(jit.ir_loop_entry(header + 1).is_none());
    assert!(!jit.method_unsupported.get());
    for _ in 0..method_hot_threshold(&vm) {
        vm.frames[fi].slots[0] = Zval::Long(10);
        jit.try_method_jit(&mut vm, fi, &oa, 1, true, &mut 100);
    }
    assert!(jit.method_entry.get() != 0 && jit.frameless_entry.get() != 0);
    assert!(std::ptr::fn_addr_eq(
        entry,
        jit.ir_loop_entry(header).unwrap()
    ));
    {
        let _methods = jit.method_state.borrow_mut();
        let _frameless = jit.frameless_state.borrow_mut();
        let _loops = jit.loops.borrow_mut();
        vm.frames[fi].slots[0] = Zval::Long(11);
        assert!(jit.fast_method_entry(None).is_some());
        assert!(matches!(
            jit.try_method_jit(&mut vm, fi, &oa, 1, true, &mut 100),
            Some(MethodRunOutcome::Returned(ret)) if matches!(ret.value, Zval::Long(12))
        ));
        assert!(matches!(
            jit.try_call_frameless_args(&mut vm, &func, &oa, None, None, 0, [Zval::Long(11)]),
            FramelessCallOutcome::Returned(Zval::Long(12))
        ));
    }
    jit.clear();
    assert!(jit.ir_loop_entry(header).is_none());
}

#[test]
fn ord_diagnostic_replays_init_and_restores_live_substring() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let text = |s: &[u8]| Zval::Str(ZStr::new(s.to_vec()));
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $ch, $i) {
            while ($i < 25) {
                ++$i;
                if (substr($s, -4, -1) === ord($ch)) break;
            }
        }
        probe("abcde", "x", 0);
        "#,
        vec![text(b"abcde"), text(b""), Zval::Long(0)],
    );
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    for (i, input) in [b"".as_slice(), b"ab"].into_iter().enumerate() {
        vm.frames[fi].slots[1] = text(input);
        let exit = enter(&mut vm, fi, &oa, entry, 10);
        assert_eq!(oa.ops[exit.next_ip].code, Opcode::InitFcallByName);
        assert!(matches!(vm.frames[fi].slots[2], Zval::Long(n) if n == i as i64 + 1));
        let Operand::Tmp(t) = oa.ops[exit.next_ip - 1].result else {
            panic!()
        };
        assert!(matches!(&vm.frames[fi].slots[t as usize], Zval::Str(s) if s.as_bytes() == b"bcd"));
        vm.frames[fi].slots[t as usize] = Zval::Undef;
    }
    vm.frames[fi].slots[1] = text(b"x");
    assert_eq!(enter(&mut vm, fi, &oa, entry, 30).next_ip, end + 1);
}

#[test]
fn strict_search_false_stays_native_and_invalid_offset_replays_call() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $i, $n, $off) {
            while ($i < 25) {
                if (strpos($s, 'a', $off) !== false) ++$n;
                if (false === strpos($s, 'missing')) ++$n;
                ++$i;
            }
        }
        probe('abc', 0, 0, 0);
    "#,
        vec![
            Zval::Str(ZStr::new(b"abc".to_vec())),
            Zval::Long(0),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 30);
    assert_eq!(exit.next_ip, end + 1);
    assert!(matches!(vm.frames[fi].slots[2], Zval::Long(50)));
    vm.frames[fi].slots[1] = Zval::Long(0);
    vm.frames[fi].slots[3] = Zval::Long(-4);
    let exit = enter(&mut vm, fi, &oa, entry, 30);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::InitFcallByName);
    assert!(matches!(vm.frames[fi].slots[2], Zval::Long(50)));
}

#[test]
fn scanner_updates_offset_once_and_compares_partial_words() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, _) = fixture(
        &mut vm,
        r#"
        function probe($s, $i, $sum, $limit) {
            while ($i < $limit) {
                if (substr($s, $i, 2) === 'ab') $sum += 2;
                if (substr($s, $i, 4) === 'abab') $sum += 4;
                if (substr($s, $i, 8) === 'abababab') $sum += 8;
                if (substr($s, $i) === '') ++$sum;
                $sum += ord($s[$i++]);
            }
        }
        probe(str_repeat('ab', 20), 0, 0, 40);
    "#,
        vec![
            Zval::Str(ZStr::new(b"abababab".to_vec())),
            Zval::Long(0),
            Zval::Long(0),
            Zval::Long(9),
        ],
    );
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 20);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::InitFcallByName);
    assert!(matches!(
        &vm.frames[fi].slots[1..3],
        [Zval::Long(8), Zval::Long(809)]
    ));
}

#[test]
fn property_byte_path_and_boolean_comparisons() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Reader {
            public string $text;
            public bool $enabled = true;
            function read() {
                $i = $sum = 0;
                while ($i < strlen($this->text)) {
                    $code = ord($this->text[$i]);
                    if ($code == $this->enabled && $code !== true) $sum += $code;
                    ++$i;
                }
                return $sum;
            }
        }
        $r = new Reader;
        $r->text = str_repeat("\0A", 50);
        echo $r->read();
    "#,
        b"3250",
    );
    let func = &vm.classes[b"reader".as_slice()].methods[b"read".as_slice()];
    assert_ir(func.op_array().unwrap());
}

fn text(bytes: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(bytes))
}

#[test]
fn ascii_case_and_byte_casts_cover_all_inputs() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $i) {
            while ($i < strlen($s)) {
                $ch = $s[$i++];
                $up = strtoupper($ch);
                $lo = strtolower($ch);
                $int = (int)$ch;
                $real = (float)$ch;
                $truth = (bool)$ch;
            }
        }
        probe('a', 0);
        "#,
        vec![text(&(0..=255).collect::<Vec<u8>>()), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for byte in 0..=255u8 {
        let exit = enter(&mut vm, fi, &oa, entry, 1);
        assert_eq!(exit.next_ip, if byte == 255 { end + 1 } else { header });
        let slots = &vm.frames[fi].slots;
        for (slot, expected) in
            slots[2..5]
                .iter()
                .zip([byte, byte.to_ascii_uppercase(), byte.to_ascii_lowercase()])
        {
            assert!(matches!(slot, Zval::Str(s) if s.as_bytes() == [expected]));
        }
        let number = if byte.is_ascii_digit() {
            byte - b'0'
        } else {
            0
        };
        assert!(matches!(slots[5], Zval::Long(n) if n == i64::from(number)));
        assert!(matches!(slots[6], Zval::Double(n) if n == f64::from(number)));
        assert!(matches!(slots[7], Zval::Bool(b) if b == (byte != b'0')));
    }
}

#[test]
fn overwritten_cvs_preserve_owners_and_previous_values_on_exits() {
    use crate::zval::ZRef;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $i, $ch, $piece, $copy) {
            while ($i < 10) {
                $ch = strtoupper($s[$i++]);
                $piece = substr(substr($s, $i - 1, 4), 0, -1);
                $copy = $s;
            }
        }
        probe('abcdefghiJ', 0, '', '', '');
        "#,
        vec![
            text(b"abcdef"),
            Zval::Long(6),
            text(b"old"),
            Zval::Undef,
            Zval::Null,
        ],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    assert!(g.previous.iter().all(|id| g.blocks[0].params.contains(id)));
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    let poll = enter(&mut vm, fi, &oa, entry, 0);
    assert_eq!((poll.next_ip, poll.timeout_remaining), (header, 0));
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::InitFcallByName);
    assert!(
        matches!(&vm.frames[fi].slots[1..5], [Zval::Long(6), Zval::Str(c), Zval::Undef, Zval::Null] if c.as_bytes() == b"old")
    );
    vm.frames[fi].slots[1] = Zval::Long(0);
    let poll = enter(&mut vm, fi, &oa, entry, 2);
    assert_eq!((poll.next_ip, poll.timeout_remaining), (header, 0));
    assert!(
        matches!(&vm.frames[fi].slots[1..5], [Zval::Long(2), Zval::Str(c), Zval::Str(p), Zval::Str(copy)] if c.as_bytes() == b"B" && p.as_bytes() == b"bcd" && copy.as_bytes() == b"abcdef")
    );
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(miss.next_ip, exit.next_ip);
    assert!(
        matches!(&vm.frames[fi].slots[1..4], [Zval::Long(6), Zval::Str(c), Zval::Str(p)] if c.as_bytes() == b"F" && p.is_empty())
    );
    let obj = crate::object::ZObj::new_empty(
        vm.find_class_noload(b"stdclass").unwrap(),
        crate::object::Extra::None,
    );
    for (i, owner) in [
        Zval::new_arr(),
        Zval::Ref(ZRef::new(Zval::Long(42))),
        Zval::Obj(obj),
    ]
    .into_iter()
    .enumerate()
    {
        vm.frames[fi].slots[2 + i] = owner;
        let miss = enter(&mut vm, fi, &oa, entry, 10);
        assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 10));
        assert!(matches!(
            vm.frames[fi].slots[2 + i],
            Zval::Arr(_) | Zval::Ref(_) | Zval::Obj(_)
        ));
        vm.frames[fi].slots[2 + i] = Zval::Null;
    }
}

#[test]
fn string_swaps_stage_borrowed_slots_before_commit() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($a, $b, $i) { while ($i < 4) { $t = $a; $a = $b; $b = $t; ++$i; } }",
        vec![text(b"first"), text(b"second"), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 3);
    assert_eq!(exit.next_ip, header);
    assert!(
        matches!(&vm.frames[fi].slots[..4], [Zval::Str(a), Zval::Str(b), Zval::Long(3), Zval::Str(t)] if a.as_bytes() == b"second" && b.as_bytes() == b"first" && ZStr::ptr_eq(t, b))
    );
}

#[test]
fn assigned_search_folds_strict_false_but_replays_miss() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $at, $n) {
            while (false !== $at && $at < strlen($s)) {
                $at = strpos($s, '<', $at);
                if (false === $at || $at === true) break;
                $pair = substr($s, $at, 2);
                ++$n;
                ++$at;
            }
        }
        probe('<a<b', 0, 0);
        "#,
        vec![text(b"<a<b"), Zval::Long(0), Zval::Long(0)],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    assert_eq!(g.blocks.iter().filter(|b| b.branch.is_some()).count(), 1);
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[miss.next_ip].code, Opcode::InitFcallByName);
    assert!(matches!(
        &vm.frames[fi].slots[1..4],
        [Zval::Long(3), Zval::Long(2), Zval::Str(pair)] if pair.as_bytes() == b"<b"
    ));
}

#[test]
fn typed_casts_and_float_bailouts() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($i, $x) {
            while ($i < 3) {
                ++$i;
                $b = (bool)$x;
                $v = (int)$x;
                $real = (float)$v;
                $bit = (int)$b;
                if (!is_bool($b) || !is_int($v) || is_string($real) || !is_float($real)) break;
            }
        }
        "#,
        vec![Zval::Long(0), Zval::Double(-1.75)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for x in [-1.75, -0.0, f64::NAN, f64::INFINITY, 1e100] {
        vm.frames[fi].slots[0] = Zval::Long(0);
        vm.frames[fi].slots[1] = Zval::Double(x);
        let exit = enter(&mut vm, fi, &oa, entry, 5);
        if x.is_nan() {
            assert_eq!(oa.ops[exit.next_ip].code, Opcode::Bool);
            assert!(matches!(vm.frames[fi].slots[0], Zval::Long(1)));
            continue;
        }
        assert!(matches!(vm.frames[fi].slots[2], Zval::Bool(b) if b == (x != 0.0)));
        if x.abs() <= 2.0 {
            assert_eq!(exit.next_ip, end + 1);
            assert!(
                matches!(vm.frames[fi].slots[3..6], [Zval::Long(n), Zval::Double(d), Zval::Long(bit)] if n == x as i64 && d == n as f64 && bit == i64::from(x != 0.0))
            );
        } else {
            assert_eq!(oa.ops[exit.next_ip].code, Opcode::Cast);
            assert_eq!(oa.ops[exit.next_ip].ext, crate::compile::expr::CAST_LONG);
            assert!(matches!(vm.frames[fi].slots[0], Zval::Long(1)));
        }
    }
}

#[test]
fn property_scanner_folds_bytes_and_short_circuits_string_tests() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Reader {
            public string $s;
            function walk() {
                $i = $n = 0;
                while ($i < strlen($this->s)) {
                    $c = $this->s[$i];
                    $pair = substr($this->s, $i, 2);
                    if (is_string($c) && is_string($pair) && is_string($this->s)
                        && str_starts_with($pair, $c) && str_contains("aA", $c)
                        && substr_compare($this->s, 'ab', $i, 2, true) === 0
                        && strtoupper($this->s[$i + 1]) === 'B') ++$n;
                    $i += 2;
                }
                return "$n:$c:$pair";
            }
        }
        $r = new Reader;
        $r->s = str_repeat('Ababxz', 25);
        echo $r->walk();
    "#,
        b"50:x:xz",
    );
    let class = vm.classes[b"reader".as_slice()].clone();
    let func = class.methods[b"walk".as_slice()].clone();
    let oa = func.op_array().unwrap().clone();
    assert_ir(&oa);
    let (header, end) = {
        let loops = oa.jit().loops.borrow();
        (loops[0].header_ip as usize, loops[0].backedge_ip as usize)
    };
    let mut frame = Frame::new(func, Some(oa.clone()));
    frame.this = Some(crate::object::ZObj::new(
        class.clone(),
        vec![text(b"Ababxz")],
        crate::object::Extra::None,
    ));
    frame.set_scope(Some(class.id));
    frame.slots[0] = Zval::Long(0);
    frame.slots[1] = Zval::Long(0);
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let mut graph = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut graph);
    // The literal used by str_contains has its own invariant view.
    let properties: Vec<_> = graph
        .entry
        .body
        .iter()
        .copied()
        .filter(|id| matches!(graph.values[id.0].kind, Kind::Property(..)))
        .collect();
    assert_eq!(properties.len(), 1);
    for kind in [Kind::Len(properties[0]), Kind::Data(properties[0])] {
        assert_eq!(
            graph
                .entry
                .body
                .iter()
                .filter(|id| graph.values[id.0].kind == kind)
                .count(),
            1
        );
    }
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(exit.next_ip, end + 1, "{:?}", oa.ops[exit.next_ip]);
    assert!(
        matches!(&vm.frames[fi].slots[2..4], [Zval::Str(c), Zval::Str(pair)] if c.as_bytes() == b"x" && pair.as_bytes() == b"xz")
    );
}

#[test]
fn substring_compare_invalid_arguments_replay_before_increment() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $i, $length, $ignore, $n) {
            while ($i < 5) {
                $n += substr_compare($s, 'a', $i++, $length, $ignore);
            }
        }
        probe('Aaaaa', 0, 1, true, 0);
        "#,
        vec![
            text(b"Aa"),
            Zval::Long(0),
            Zval::Long(1),
            Zval::Bool(false),
            Zval::Long(0),
        ],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[miss.next_ip].code, Opcode::InitFcallByName);
    assert!(matches!(
        vm.frames[fi].slots[1..5],
        [Zval::Long(3), _, _, Zval::Long(-33)]
    ));
    vm.frames[fi].slots[1] = Zval::Long(0);
    vm.frames[fi].slots[2] = Zval::Long(-1);
    let bad_length = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(bad_length.next_ip, miss.next_ip);
    assert!(matches!(vm.frames[fi].slots[1], Zval::Long(0)));
}

#[test]
fn isset_string_and_byte_cover_signed_offsets() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $j, $hit, $one) {
            do {
                $hit = isset($s[$i]);
                $byte = $s[0];
                $one = isset($byte[$i]);
                ++$j;
            } while ($j < 1);
        }"#,
        vec![text(b"0\0x"), Zval::Long(0), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for i in [i64::MIN, -4, -3, -2, -1, 0, 1, 2, 3, i64::MAX] {
        vm.frames[fi].slots[1] = Zval::Long(i);
        vm.frames[fi].slots[2] = Zval::Long(0);
        assert_eq!(enter(&mut vm, fi, &oa, entry, 2).next_ip, end + 1);
        let slots = &vm.frames[fi].slots;
        assert!(matches!(slots[3], Zval::Bool(hit) if hit == (-3..3).contains(&i)));
        assert!(matches!(slots[4], Zval::Bool(hit) if hit == (-1..1).contains(&i)));
    }
    vm.frames[fi].slots[1] = text(b"1");
    let miss = enter(&mut vm, fi, &oa, entry, 2);
    assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 2));
}

#[test]
fn isset_scan_forwards_only_the_same_checked_byte() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $count) {
            while (isset($s[$i])) {
                if ($s[$i] == ' ' || "\t" == $s[$i] || $s[$i] === "\n") ++$count;
                ++$i;
            }
        }"#,
        vec![text(b"0 \t!0\0\xff\n"), Zval::Long(0), Zval::Long(0)],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    let fetches = g
        .blocks
        .iter()
        .flat_map(|b| &b.body)
        .filter(|v| matches!(g.values[v.0].kind, Kind::Fetch { .. }))
        .count();
    assert_eq!(fetches, 1);
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 20).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(8), Zval::Long(3)]
    ));
}

#[test]
fn byte_scan_join_rechecks_the_offset_after_a_conditional_increment() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $count) {
            while ($i < strlen($s)) {
                if ('a' === $s[$i]) ++$i;
                if ('b' === $s[$i]) ++$count;
                ++$i;
            }
        }"#,
        vec![text(b"abba"), Zval::Long(0), Zval::Long(0)],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    let mut comparisons = 0;
    for id in g.blocks.iter().flat_map(|b| &b.body) {
        if let Kind::Binary(Opcode::IsIdentical, x, y) = g.values[id.0].kind {
            assert!(matches!(g.values[x.0].kind, Kind::Fetch { .. }));
            assert!(matches!(g.values[y.0].kind, Kind::Const(_)));
            comparisons += 1;
        }
    }
    assert_eq!(comparisons, 2);
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::FetchDimR);
    assert!(matches!(
        &vm.frames[fi].slots[1..3],
        [Zval::Long(4), Zval::Long(2)]
    ));
}

#[test]
fn loose_literal_tests_preserve_numeric_comparison_and_empty_zero() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $space, $nul, $other) {
            do {
                $space = $s == ' ';
                $nul = "\0" == $s;
                $other = $s != "\xff";
                ++$i;
            } while ($i < 1);
        }"#,
        vec![text(b"0"), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for s in [
        b"".as_slice(),
        b"0",
        b"0e2",
        b" ",
        b"  ",
        b"\0",
        b"\0a",
        b"\xff",
    ] {
        vm.frames[fi].slots[0] = text(s);
        vm.frames[fi].slots[1] = Zval::Long(0);
        assert_eq!(enter(&mut vm, fi, &oa, entry, 2).next_ip, end + 1);
        assert!(matches!(vm.frames[fi].slots[2..5],
            [Zval::Bool(a), Zval::Bool(b), Zval::Bool(c)]
            if (a,b,c) == (s == b" ", s == b"\0", s != b"\xff")));
    }
    for expr in ["$s == '0'", "'0' != $s", "$s == ' 0 '", "$s[0] == '0'"] {
        let mut vm = Vm::new();
        let src =
            format!("function probe($s, $i) {{ do {{ $b = {expr}; ++$i; }} while ($i < 1); }}");
        let (oa, fi, header, end) = fixture(&mut vm, &src, vec![text(b"0e2"), Zval::Long(0)]);
        let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
        assert_eq!(enter(&mut vm, fi, &oa, entry, 2).next_ip, end + 1);
        assert!(
            matches!(vm.frames[fi].slots[2], Zval::Bool(v) if v == !expr.contains("!=")),
            "{expr}"
        );
    }
}

#[test]
fn literal_match_and_switch_borrow_temporary_subjects() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $n, $m) {
            while (isset($s[$i])) {
                $n += match ($s[$i]) {
                    " ", "\t" => 1, "!" => 2, "0" => 5, default => 10
                };
                switch ($s[$i]) {
                    case " ": case "\t": $m += 1; break;
                    case "!": $m += 2; break;
                    default: $m += 10;
                }
                ++$i;
            }
        }"#,
        vec![
            text(b"0 \t!0\0\xff\n"),
            Zval::Long(0),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 20).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[1..4],
        [Zval::Long(8), Zval::Long(44), Zval::Long(54)]
    ));
}

#[test]
fn short_scan_publishes_before_the_first_framed_compile() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"function probe($s) {
            static $calls = 0;
            ++$calls;
            $i = 0;
            while (isset($s[$i])) ++$i;
            return $i;
        }
        for ($n = 0; $n < 6; ++$n) echo probe('x');
        echo probe(''), probe('abcdef');"#,
        b"11111106",
    );
    let func = vm.find_function(b"probe").unwrap();
    let jit = func.op_array().unwrap().jit();
    let loops = jit.loops.borrow();
    assert!(matches!(loops[0].state, LoopState::Ir(_)));
    assert!(loops[0].hits < crate::jit::LOOP_HOT_THRESHOLD);
    assert_ne!(jit.method_entry.get(), 0);
    assert!(!jit.method_unsupported.get());
}

#[test]
fn failed_early_probe_preserves_normal_osr_threshold() {
    use crate::jit::{LOOP_HOT_THRESHOLD, method_hot_threshold};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, _) = fixture(
        &mut vm,
        "function probe($s, $i) { while (isset($s[$i])) ++$i; }",
        vec![text(b"00001"), text(b"0")],
    );
    let jit = oa.jit();
    for _ in 0..method_hot_threshold(&vm) - 2 {
        assert!(
            jit.try_method_jit(&mut vm, fi, &oa, 2, true, &mut 100)
                .is_none()
        );
    }
    for _ in 0..LOOP_HOT_THRESHOLD / 2 {
        assert!(!jit.should_osr_at_backedge(header, true));
    }
    assert!(
        jit.try_method_jit(&mut vm, fi, &oa, 2, true, &mut 100)
            .is_none()
    );
    assert!(jit.should_osr_at_backedge(header, true));
    assert_eq!(jit.try_osr(&mut vm, fi, &oa, header, &mut 100), None);
    assert!(matches!(jit.loops.borrow()[0].state, LoopState::Cold));
    for hits in LOOP_HOT_THRESHOLD / 2 + 2..=LOOP_HOT_THRESHOLD {
        assert_eq!(
            jit.should_osr_at_backedge(header, true),
            hits == LOOP_HOT_THRESHOLD
        );
    }
}

#[test]
fn changed_index_needs_its_own_bounds_check() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i) {
            do {
                if ($s[$i++] === '!' || $s[$i] != 'x') break;
            } while ($i < 5);
        }"#,
        vec![text(b"ax"), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::FetchDimR);
    assert!(matches!(vm.frames[fi].slots[1], Zval::Long(2)));
}

#[test]
fn nan_bool_and_negation_keep_warning_snapshots() {
    for op in [Opcode::Bool, Opcode::BoolNot] {
        let mut g = Graph::default();
        let nan = g.value(Kind::Const(f64::NAN.to_bits()), Type::Float, None);
        let checked = g.value(
            Kind::Unary(op, nan),
            Type::Bool,
            Some(Snapshot {
                ip: 12,
                slots: vec![(Slot::Local(0), nan)],
            }),
        );
        g.blocks.push(Block {
            body: vec![nan, checked],
            ..Default::default()
        });
        opt::optimize(&mut g);
        assert_eq!(g.blocks[0].body, [checked]);
        assert_eq!(g.values[checked.0].kind, Kind::Unary(op, nan));
        assert_eq!(g.values[checked.0].exit.as_ref().unwrap().ip, 12);
    }
}

#[test]
fn nan_negation_replays_one_warning_per_iteration() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"function probe($x) {
        $i = 0;
        while ($i < 12) { ++$i; $b = !$x; }
        return $i + (int)$b;
    }
    set_error_handler(function($level, $message) {
        if ($level === E_WARNING && $message === "unexpected NAN value was coerced to bool") echo "w";
    });
    echo probe(NAN);"#,
        b"wwwwwwwwwwww12",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn signed_isset_carries_checked_offset_and_ord_reuses_byte() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $sum) {
            while (isset($s[$i])) {
                $c = $s[$i];
                $n = ord($c);
                $sum += $n + strcspn($s, "\xff", $i);
                ++$i;
            }
        }
        probe(str_repeat("a", 16), 0, 0);"#,
        vec![text(b"\0\xff"), Zval::Long(-2), Zval::Long(0)],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    let plan = regalloc::allocate(&g).unwrap();
    let body = &g.blocks[0].body;
    assert!(body.iter().any(|id| {
        let v = &g.values[id.0];
        matches!(v.kind, Kind::Fetch { .. }) && v.exit.is_none()
    }));
    assert!(body.iter().any(|id| {
        matches!(g.values[id.0].kind, Kind::Ord(Bytes::Byte(src)) if plan.loc[id.0] == plan.loc[src.0])
    }));
    let entry = emit::emit(&g, &plan).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 1);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 0));
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(-1), Zval::Long(1)]
    ));
    assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(2), Zval::Long(512)]
    ));
    for bad in [i64::MIN, -3, 2, i64::MAX] {
        vm.frames[fi].slots[1] = Zval::Long(bad);
        let miss = enter(&mut vm, fi, &oa, entry, 10);
        assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 10));
    }
}

#[test]
fn ord_replays_empty_and_long_deprecations_once() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"function probe($ch, $i, $total) {
        while ($i < 12) { $total += ord($ch); ++$i; }
        return $total;
    }
    set_error_handler(function($level, $message) {
        if ($level === E_DEPRECATED) echo "d";
    });
    echo probe("\xff", 0, 0), "/", probe("", 10, 0), "/", probe("ab", 10, 0);"#,
        b"3060/dd0/dd194",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn short_stop_sets_and_computed_search_offsets() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $off, $n) {
            do {
                $n += strcspn($s, "<&<", $off);
                $n += strcspn($s, "\x00\xff<", $off, -1);
                $n += strcspn($s, "x", $off);
                $n += strcspn($s, "", $off);
                $n += strspn($s, "abcd", $off);
                $n += strpos($s, "<", ((~$off & 3) << 1) % 4 >> 1);
                ++$off;
            } while ($off < 4);
        }
        probe("abcd<\x00\xff&", -10, 0);"#,
        vec![text(b"abcd<\0\xff&"), Zval::Long(-10), Zval::Long(0)],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    assert_eq!(
        g.blocks[0]
            .body
            .iter()
            .filter(|id| matches!(g.values[id.0].kind, Kind::Scan(Search::StopBytes, ..)))
            .count(),
        3
    );
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 30).next_ip, end + 1);
    assert!(matches!(vm.frames[fi].slots[2], Zval::Long(299)));
}

#[test]
fn packed_count_and_string_reads_rebind_and_guard_elements() {
    use crate::array::{ArrayHandle, Key, ZArray};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let array = |items| Zval::Arr(ArrayHandle::new(ZArray::from_list(items)));
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($a, $i, $n) {
            for (; $i < count($a); ++$i) {
                $s = $a[$i];
                $n += strlen($s) + ord($a[$i]);
            }
        }
        probe(array_fill(0, 16, "a"), 0, 0);"#,
        vec![
            array(vec![text(b"a"), text(b"\xff")]),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    for kind in [
        Kind::ArrayCount(ArraySource::Local(0)),
        Kind::PackedData(ArraySource::Local(0)),
    ] {
        assert_eq!(
            g.entry
                .body
                .iter()
                .filter(|id| g.values[id.0].kind == kind)
                .count(),
            1
        );
    }
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(2), Zval::Long(354)]
    ));
    assert!(matches!(&vm.frames[fi].slots[3], Zval::Str(s) if s.as_bytes()==b"\xff"));
    vm.frames[fi].slots[0] = array(vec![text(b"x"), Zval::Long(2)]);
    vm.frames[fi].slots[1] = Zval::Long(0);
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[miss.next_ip].code, Opcode::FetchDimR);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(1), Zval::Long(475)]
    ));
    let mut hole = ZArray::from_list(vec![text(b"x"), text(b"y"), text(b"z")]);
    hole.remove(&Key::Int(0));
    vm.frames[fi].slots[0] = Zval::Arr(ArrayHandle::new(hole));
    assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(2), Zval::Long(597)]
    ));
    vm.frames[fi].slots[0] = Zval::Null;
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 10));
}

#[test]
fn packed_int_for_loop_combines_count_shifts_and_compound_bitwise_ops() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"function probe($s) {
        $x = 0;
        for ($i = 0; $i < count($s); ++$i) {
            $x ^= $s[$i] << ($i % 5);
            $x |= $s[$i] >> 3;
        }
        return $x;
    }
    echo probe(range(1, 12));"#,
        b"171",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn early_probe_ignores_first_burst_and_effectful_arms() {
    use crate::jit::{LOOP_HOT_THRESHOLD, method_hot_threshold};
    let _request = crate::RequestGuard::begin();
    for (source, warm) in [
        ("function probe($i) { while ($i < 10) ++$i; }", false),
        (
            "function probe($i) { while ($i < 10) { if ($i) echo $i; ++$i; } }",
            true,
        ),
        (
            "function probe($i) { while ($i < 10) { if ($i) unknown(); ++$i; } }",
            true,
        ),
    ] {
        let mut vm = Vm::new();
        let (oa, fi, header, _) = fixture(&mut vm, source, vec![Zval::Long(0)]);
        let jit = oa.jit();
        let hits = if warm { LOOP_HOT_THRESHOLD / 2 } else { 0 };
        for _ in 0..hits {
            assert!(!jit.should_osr_at_backedge(header, true));
        }
        for _ in 0..method_hot_threshold(&vm) - 1 {
            assert!(
                jit.try_method_jit(&mut vm, fi, &oa, 1, true, &mut 100)
                    .is_none()
            );
        }
        assert_eq!(jit.probe_ir.get(), None);
        for n in hits + 1..=LOOP_HOT_THRESHOLD {
            assert_eq!(
                jit.should_osr_at_backedge(header, true),
                n == LOOP_HOT_THRESHOLD
            );
        }
    }
}

#[test]
fn shifts_saturate_at_word_width_and_negative_counts_replay() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($x,$y,$i,$a,$b,$c,$d,$e) {
            do {
                $a = $x << $y;
                $b = $x >> $y;
                $c = $x << 64;
                $d = $x >> 100;
                $e = ($x << 0) & 255;
                ++$i;
            } while ($i < 1);
        }"#,
        vec![Zval::Long(-7), Zval::Long(0), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for x in [-7i64, 17] {
        for y in [0, 1, 63, 64, 65, i64::MAX] {
            vm.frames[fi].slots[0] = Zval::Long(x);
            vm.frames[fi].slots[1] = Zval::Long(y);
            assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
            let left = if y >= 64 { 0 } else { x << y };
            let right = x >> y.min(63);
            assert!(matches!(vm.frames[fi].slots[3..8],
                [Zval::Long(a), Zval::Long(b), Zval::Long(0), Zval::Long(d), Zval::Long(e)]
                if (a,b,d,e) == (left,right,x >> 63,x & 255)));
        }
    }
    vm.frames[fi].slots[1] = Zval::Long(-1);
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[miss.next_ip].code, Opcode::Sl);
    assert_eq!(miss.timeout_remaining, 9);
}

#[test]
fn single_byte_substring_hoists_owner_guard_and_replays_argument_effects() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $n, $sum) {
            do {
                $c = substr($s, $i++, 1);
                $sum += ord($c);
            } while ($i < $n);
        }
        probe(str_repeat("x", 20), 0, 20, 0);"#,
        vec![text(b"\0\xff"), Zval::Long(0), Zval::Long(2), Zval::Long(0)],
    );
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    assert!(
        g.entry
            .body
            .iter()
            .any(|v| matches!(g.values[v.0].kind, Kind::GuardSubstring(_)))
    );
    assert!(
        g.blocks[0]
            .body
            .iter()
            .any(|v| matches!(g.values[v.0].kind, Kind::Ord(Bytes::Byte(_))))
    );
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
    assert!(matches!(&vm.frames[fi].slots[1..5],
        [Zval::Long(2), _, Zval::Long(255), Zval::Str(s)] if s.as_bytes() == b"\xff"));
    for offset in [-1, i64::MIN, 2, 100] {
        vm.frames[fi].slots[1] = Zval::Long(offset);
        let miss = enter(&mut vm, fi, &oa, entry, 10);
        assert_eq!(oa.ops[miss.next_ip].code, Opcode::InitFcallByName);
        assert_eq!(miss.timeout_remaining, 9);
        assert!(matches!(vm.frames[fi].slots[1], Zval::Long(i) if i == offset));
    }
    vm.frames[fi].slots[0] = text(b"x");
    vm.frames[fi].slots[1] = Zval::Long(0);
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 10));
}

#[test]
fn local_property_reads_distinguish_receivers_and_rebind_string_paths() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Buffer {
            public string $text;
            public int $weight;
            public float $scale = 0.5;
            public bool $enabled = true;
        }
        function probe($a, $b) {
            $sum = 0.0; $i = 0;
            while ($i < strlen($a->text)) {
                if ($b->enabled && $a->text[$i] !== $b->text[$i])
                    $sum += (ord($a->text[$i]) + $b->weight) * $a->scale;
                ++$i;
            }
            return $sum;
        }
        $a = new Buffer; $b = new Buffer;
        $a->text = str_repeat('A', 32); $b->text = str_repeat('B', 32);
        $a->weight = 2; $b->weight = 1;
        echo probe($a, $b), '/', probe($b, $a), '/', probe($a, $a);
        $a->text = str_repeat('C', 24);
        echo '/', probe($a, $b);
        "#,
        b"1056/1088/0/816",
    );
    assert_ir(vm.find_function(b"probe").unwrap().op_array().unwrap());
}

#[test]
fn packed_property_read_rebinds_and_replays_fetch_on_element_miss() {
    use crate::array::ZArray;
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        class Data { public $values; }
        function probe($obj, $i, $sum) {
            while ($i < count($obj->values)) {
                $sum += $obj->values[$i];
                ++$i;
            }
            return $sum;
        }
        $d = new Data;
        $d->values = range(1, 32);
        probe($d, 0, 0);
        "#,
        vec![Zval::Null, Zval::Long(0), Zval::Long(0)],
    );
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let class = vm.classes[b"data".as_slice()].clone();
    let obj = ZObj::new(
        class,
        vec![Zval::arr(ZArray::from_list(vec![
            Zval::Long(3),
            Zval::Long(9),
        ]))],
        Extra::None,
    );
    vm.frames[fi].slots[0] = Zval::Obj(obj.clone());
    assert_eq!(enter(&mut vm, fi, &oa, entry, 10).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(2), Zval::Long(12)]
    ));
    obj.props.borrow_mut()[0] = Zval::arr(ZArray::from_list(vec![Zval::Long(5), text(b"z")]));
    vm.frames[fi].slots[1] = Zval::Long(0);
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[miss.next_ip].code, Opcode::FetchObjR);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(1), Zval::Long(17)]
    ));
    obj.props.borrow_mut()[0] = Zval::Null;
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 10));
}

#[test]
fn local_receiver_may_alias_a_promoted_write() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Counter {
            public int $n = 0;
            function read($other) {
                $sum = 0;
                while ($this->n < 32) {
                    ++$this->n;
                    $sum += $other->n;
                }
                return $sum;
            }
        }
        $a = new Counter; $b = new Counter;
        echo $a->read($b), '/', $b->read($b);
        "#,
        b"0/528",
    );
}

#[test]
fn early_probe_accepts_integer_remainder_and_shifts() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, _, header, end) = fixture(
        &mut vm,
        "function probe($i, $n) { while ($i < 50) { $n <<= 1; $n >>= 1; $n %= 7; $n += ($i << 2) >> ($i % 4); ++$i; } }",
        vec![Zval::Long(0), Zval::Long(1)],
    );
    assert!(probe_candidate(&oa.ops[header..=end]));
}

#[test]
fn packed_spans_clamp_signed_ranges_and_hoist_invariants() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let bytes = b"aaaaaaaaaaaaaaaaa\0\xffab";
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $off, $len, $n) {
            do {
                $n += strspn($s, "aa", $off, $len);
                $n += strspn($s, "a\0a", $off, $len);
                $n += strspn($s, "\xff\0aa", $off, $len);
                $n += strcspn($s, "\xff", $off, $len);
                $n += strcspn($s, "\0\xff", $off, $len);
                $n += strcspn($s, "ba\xff", $off, $len);
                $n += strspn($s, "a\0\xffb", $off, $len);
                $n += strspn($s, "", $off, $len);
            } while ($n < 0);
        }
        probe("abc", 0, 3, 0);"#,
        vec![text(bytes), Zval::Long(0), Zval::Long(0), Zval::Long(0)],
    );
    let mut graph = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut graph);
    let mut scans = [0; 3];
    for &id in &graph.entry.body {
        let v = &graph.values[id.0];
        match v.kind {
            Kind::Scan(Search::AcceptBytes, ..) => scans[0] += 1,
            Kind::Scan(Search::StopBytes, ..) => scans[1] += 1,
            Kind::Scan(Search::Span { .. }, ..) => {
                scans[2] += 1;
                continue;
            }
            _ => continue,
        }
        assert!(v.exit.is_none());
    }
    assert_eq!(scans, [3, 3, 2]);
    let entry = emit::emit(&graph, &regalloc::allocate(&graph).unwrap()).unwrap();
    for off in [i64::MIN, -22, -4, -1, 0, 1, 9, 17, 18, 21, i64::MAX] {
        for len in [i64::MIN, -4, -1, 0, 1, 7, 8, 16, i64::MAX] {
            let mut expected = 0;
            for (mask, accept) in [
                (&b"aa"[..], true),
                (b"a\0a", true),
                (b"\xff\0aa", true),
                (b"\xff", false),
                (b"\0\xff", false),
                (b"ba\xff", false),
                (b"a\0\xffb", true),
                (b"", true),
            ] {
                expected += crate::builtins::string::byte_span(bytes, mask, off, Some(len), accept);
            }
            vm.frames[fi].slots[1] = Zval::Long(off);
            vm.frames[fi].slots[2] = Zval::Long(len);
            vm.frames[fi].slots[3] = Zval::Long(0);
            assert_eq!(enter(&mut vm, fi, &oa, entry, 2).next_ip, end + 1);
            assert!(
                matches!(vm.frames[fi].slots[3], Zval::Long(n) if n == expected as i64),
                "offset {off}, length {len}"
            );
        }
    }
    vm.frames[fi].slots[2] = Zval::Null;
    let miss = enter(&mut vm, fi, &oa, entry, 2);
    assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 2));
}

#[test]
fn byte_needle_replays_invalid_offset_and_false_before_increment() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $bytes, $off, $n) {
            do {
                $n += strpos($s, $bytes[0], $off++);
                if (strpos($s, "\0", $off) === false) ++$n;
            } while ($n < 0);
        }
        probe("abc", "a", 0, 0);"#,
        vec![
            text(b"\xff\0\xff"),
            text(b"\xff"),
            Zval::Long(-1),
            Zval::Long(0),
        ],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for (off, expected) in [(-3, 0), (-1, 2), (0, 0), (1, 3), (2, 3)] {
        vm.frames[fi].slots[2] = Zval::Long(off);
        vm.frames[fi].slots[3] = Zval::Long(0);
        assert_eq!(enter(&mut vm, fi, &oa, entry, 2).next_ip, end + 1);
        assert!(matches!(vm.frames[fi].slots[2], Zval::Long(n) if n == off + 1));
        assert!(matches!(vm.frames[fi].slots[3], Zval::Long(n) if n == expected));
    }
    for off in [i64::MIN, -4, 3, 4] {
        vm.frames[fi].slots[2] = Zval::Long(off);
        let miss = enter(&mut vm, fi, &oa, entry, 2);
        assert_eq!(oa.ops[miss.next_ip].code, Opcode::InitFcallByName);
        assert!(matches!(vm.frames[fi].slots[2], Zval::Long(n) if n == off));
        assert!(matches!(vm.frames[fi].slots[3], Zval::Long(3)));
    }
}

#[test]
fn early_probe_publishes_property_and_literal_scans_alongside_methods() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"class Input { public string $s = "a"; }
        function probe($o) {
            static $calls = 0;
            ++$calls;
            $i = $n = 0;
            while ($i < strlen($o->s)) {
                $n += strspn($o->s, "ab", $i);
                $n += ord($o->s[$i]);
                ++$i;
            }
            return $n;
        }
        $o = new Input;
        for ($i = 0; $i < 6; ++$i) echo probe($o), "/";
        $o->s = "bc";
        echo probe($o);"#,
        b"98/98/98/98/98/98/198",
    );
    let f = vm.find_function(b"probe").unwrap();
    let oa = f.op_array().unwrap();
    let jit = oa.jit();
    let loops = jit.loops.borrow();
    let slot = &loops[0];
    let ops = &oa.ops[slot.header_ip as usize..=slot.backedge_ip as usize];
    assert!(probe_candidate(ops), "{ops:#?}");
    assert!(matches!(slot.state, LoopState::Ir(_)));
    assert!(slot.hits < crate::jit::LOOP_HOT_THRESHOLD);
    assert_ne!(jit.method_entry.get(), 0);
    assert!(!jit.method_unsupported.get());
}

#[test]
fn early_probe_requires_simple_positional_scans_and_rechecks_callees() {
    let _request = crate::RequestGuard::begin();
    for (body, candidate) in [
        ("$n += strpos($s, 'b', $i);", true),
        ("$n += substr_compare($s, 'a', $i, 1);", true),
        ("$n += (int)substr($s, $i, 1);", true),
        ("$n += ord($s[$i]);", true),
        ("$n += strpos($s, needle: 'a');", false),
        ("$n += $s->$i;", false),
        ("other($s, 'a');", false),
    ] {
        let mut vm = Vm::new();
        let src = format!("function probe($s, $i, $n) {{ do {{ {body} ++$i; }} while ($i < 2); }}");
        let (oa, _, header, end) = fixture(&mut vm, &src, vec![]);
        let ops = &oa.ops[header..=end];
        assert_eq!(probe_candidate(ops), candidate, "{body}: {ops:#?}");
    }

    // The prefilter has only opcodes. A lookalike user call must fail
    // during lowering, before publishing any code for this loop.
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function other($s, $v) { return 1; }
        function probe($s, $i) {
            do { $i += other($s, 'a'); } while ($i < 2);
        }
        probe('ab', 0);"#,
        vec![text(b"ab"), Zval::Long(0)],
    );
    assert!(probe_candidate(&oa.ops[header..=end]));
    assert!(build::build(&vm, fi, &oa, header, end).is_none());
}

#[test]
fn nested_switch_polls_restore_the_inner_header_and_outer_values() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert_eq!(
        vm.run_direct(
            r#"
        function probe($i, $j, $sum, $limit) {
            while ($i < 3) {
                $j = 0;
                while ($j < $limit) {
                    switch ($j & 3) {
                        case 1: $sum += 7; break;
                        case 2: $sum -= 4; break;
                        default: $sum += $i;
                    }
                    ++$j;
                }
                ++$i;
            }
        }
    "#
        ),
        0
    );
    let func = vm.find_function(b"probe").unwrap();
    let oa = func.op_array().unwrap().clone();
    let mut frame = Frame::new(func, Some(oa.clone()));
    frame.slots[..4].clone_from_slice(&[
        Zval::Long(0),
        Zval::Long(9),
        Zval::Long(0),
        Zval::Long(4),
    ]);
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let mut loops: Vec<_> = oa
        .jit()
        .loops
        .borrow()
        .iter()
        .map(|s| (s.header_ip as usize, s.backedge_ip as usize))
        .collect();
    loops.sort();
    assert_eq!(loops.len(), 2);
    let (header, end) = loops[0];
    assert!(probe_candidate(&oa.ops[header..=end]));
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    let cfg = cfg::Cfg::new(&g);
    assert_eq!(cfg.depth.iter().max(), Some(&2));
    let entry = emit::emit(&g, &regalloc::allocate(&g).unwrap()).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 3);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (loops[1].0, 0));
    assert!(matches!(
        vm.frames[fi].slots[..3],
        [Zval::Long(0), Zval::Long(2), Zval::Long(7)]
    ));
    vm.frames[fi].slots[2] = Zval::Long(0);
    let exit = enter(&mut vm, fi, &oa, entry, 50);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (end + 1, 35));
    assert!(matches!(
        vm.frames[fi].slots[..3],
        [Zval::Long(3), Zval::Long(4), Zval::Long(15)]
    ));
}

#[test]
fn live_through_nested_latches_spills_and_preserves_call_inputs() {
    use crate::jit::arch::{LOOP_CV_FPRS, LOOP_FPRS_PRESERVED};
    let mut g = Graph::default();
    let mut carried = vec![];
    for slot in 0..32 {
        let id = g.value(Kind::LoadSlot(slot), Type::Float, None);
        carried.push(id);
        g.entry.body.push(id);
    }
    let test = g.value(Kind::Const(1), Type::Bool, None);
    g.entry.body.push(test);
    let call = g.value(Kind::VerifyCall(1, 1), Type::Any, Some(Snapshot::default()));
    let jump = |i| Edge::Jump(BlockId(i), vec![]);
    g.entry.next = Some(jump(0));
    g.blocks = vec![
        Block {
            next: Some(jump(1)),
            ..Default::default()
        },
        Block {
            next: Some(jump(2)),
            ..Default::default()
        },
        Block {
            body: vec![call],
            branch: Some((test, true, jump(1))),
            next: Some(jump(3)),
            ..Default::default()
        },
        Block {
            branch: Some((test, true, jump(0))),
            next: Some(Edge::Exit(Snapshot {
                ip: 10,
                slots: carried
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| (Slot::Local(i as u32), v))
                    .collect(),
            })),
            ..Default::default()
        },
    ];
    let cfg = cfg::Cfg::new(&g);
    assert_eq!(cfg.depth, [1, 2, 2, 1]);
    let live = liveness::Liveness::compute(&g, &cfg);
    for set in live.live_in.iter().chain(&live.live_out) {
        assert!(carried.iter().all(|x| set.contains(x)));
    }
    let plan = regalloc::allocate(&g).unwrap();
    assert!(plan.frame < 4080);
    for (i, &id) in carried.iter().enumerate() {
        let place = plan.loc[id.0];
        assert!(!carried[..i].iter().any(|x| plan.loc[x.0] == place));
        match place {
            Loc::Stack(_) => {}
            Loc::Fpr(r) => assert!(LOOP_FPRS_PRESERVED && LOOP_CV_FPRS.contains(&r)),
            _ => panic!("unexpected float location {place:?}"),
        }
    }
    for _ in 0..128 {
        let id = g.value(Kind::Mask([0; 4]), Type::Any, None);
        g.entry.body.push(id);
    }
    assert!(regalloc::allocate(&g).is_none());
}

#[test]
fn dominance_eliminates_repeated_guards_and_expressions_but_keeps_siblings_distinct() {
    let mut g = Graph::default();
    let x = g.value(Kind::Param, Type::Int, None);
    let mut add = |kind, ty, exit: bool| g.value(kind, ty, exit.then(Snapshot::default));
    let guard = add(Kind::GuardTag(0, Type::StrPtr), Type::Any, true);
    let s = add(Kind::LoadSlot(0), Type::StrPtr, false);
    let len = add(Kind::Len(s), Type::Int, false);
    let checked = add(Kind::CheckedOffset { len, index: x }, Type::Int, true);
    let cmp = add(Kind::Binary(Opcode::IsSmaller, x, len), Type::Bool, false);
    let guard2 = add(Kind::GuardTag(0, Type::StrPtr), Type::Any, true);
    let guard3 = add(Kind::GuardWritable(1), Type::Any, true);
    let guard4 = add(Kind::GuardWritable(1), Type::Any, true);
    let len2 = add(Kind::Len(s), Type::Int, false);
    let checked2 = add(
        Kind::CheckedOffset {
            len: len2,
            index: x,
        },
        Type::Int,
        true,
    );
    let a = add(Kind::Unary(Opcode::BwNot, checked2), Type::Int, false);
    let b = add(Kind::Unary(Opcode::BwNot, checked), Type::Int, false);
    let exit = |v| {
        Some(Edge::Exit(Snapshot {
            ip: 5,
            slots: vec![(Slot::Local(2), v)],
        }))
    };
    g.blocks = vec![
        Block {
            params: vec![x],
            body: vec![guard, s, len, checked, cmp, guard3],
            branch: Some((cmp, true, Edge::Jump(BlockId(1), vec![]))),
            next: Some(Edge::Jump(BlockId(2), vec![])),
        },
        Block {
            body: vec![guard2, guard4, len2, checked2, a],
            next: exit(a),
            ..Default::default()
        },
        Block {
            body: vec![b],
            next: exit(b),
            ..Default::default()
        },
    ];
    let before: usize = g.blocks.iter().map(|b| b.body.len()).sum();
    opt::optimize(&mut g);
    assert_eq!(g.entry.body.len(), 4);
    assert_eq!(g.blocks[0].body, [checked, cmp]);
    assert_eq!(g.blocks[1].body, [a]);
    assert_eq!(g.blocks[2].body, [b]);
    assert_eq!(g.values[a.0].kind, g.values[b.0].kind);
    assert_eq!(
        before - g.entry.body.len() - g.blocks.iter().map(|b| b.body.len()).sum::<usize>(),
        4
    );
}

#[test]
fn packed_store_reloads_elements_and_exits_before_cow_or_overflow() {
    use crate::array::ZArray;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let array = |items| Zval::arr(ZArray::from_list(items));
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($a, $i, $sum) {
            do {
                $sum += $a[$i];
                $a[$i] = $a[$i] + 2;
                $sum += $a[$i];
                ++$i;
            } while ($i < 3);
        }
    "#,
        vec![
            array(vec![Zval::Long(3), Zval::Long(4), Zval::Long(5)]),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    assert!(probe_candidate(&oa.ops[header..=end]));
    let mut graph = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut graph);
    assert_eq!(
        graph
            .entry
            .body
            .iter()
            .filter(|id| matches!(graph.values[id.0].kind, Kind::WritableData(_)))
            .count(),
        1
    );
    let entry = emit::emit(&graph, &regalloc::allocate(&graph).unwrap()).unwrap();
    let alias = vm.frames[fi].slots[0].clone();
    let miss = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!((miss.next_ip, miss.timeout_remaining), (header, 10));
    assert!(
        matches!(&alias, Zval::Arr(a) if a.query_int(0, |v| matches!(v, Zval::Long(3))) == Some(true))
    );
    drop(alias);
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(exit.next_ip, end + 1);
    assert!(
        matches!(&vm.frames[fi].slots[..3], [Zval::Arr(a), Zval::Long(3), Zval::Long(30)]
        if a.query_int(2, |v| matches!(v, Zval::Long(7))) == Some(true))
    );
    vm.frames[fi].slots[..3].clone_from_slice(&[
        array(vec![Zval::Long(i64::MAX)]),
        Zval::Long(0),
        Zval::Long(0),
    ]);
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::Add);
    assert!(matches!(vm.frames[fi].slots[2], Zval::Long(i64::MAX)));
}

#[test]
fn packed_property_mutation_guards_cow_and_replays_the_entire_path() {
    use crate::array::ZArray;
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        class Row { public array $items = [1,2,3]; }
        function probe($obj, $i, $sum) {
            do {
                $obj->items[$i] = $i + 10;
                $sum += $obj->items[$i];
                ++$i;
            } while ($i < 3);
        }
        probe(new Row, 0, 0);
    "#,
        vec![Zval::Null, Zval::Long(0), Zval::Long(0)],
    );
    let obj = ZObj::new(
        vm.classes[b"row".as_slice()].clone(),
        vec![Zval::arr(ZArray::from_list(vec![
            Zval::Long(5),
            text(b"owner"),
            Zval::Long(6),
        ]))],
        Extra::None,
    );
    vm.frames[fi].slots[0] = Zval::Obj(obj.clone());
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let alias = obj.props.borrow()[0].clone();
    let exit = enter(&mut vm, fi, &oa, entry, 8);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 8));
    drop(alias);
    let exit = enter(&mut vm, fi, &oa, entry, 8);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::PathBegin);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(1), Zval::Long(10)]
    ));
    let Operand::Tmp(t) = oa.ops[exit.next_ip + 3].op1 else {
        panic!()
    };
    assert!(matches!(vm.frames[fi].slots[t as usize], Zval::Long(11)));
    let props = obj.props.borrow();
    let Zval::Arr(a) = &props[0] else { panic!() };
    assert_eq!(a.query_int(0, |v| matches!(v, Zval::Long(10))), Some(true));
    assert_eq!(
        a.query_int(1, |v| matches!(v, Zval::Str(s) if s.as_bytes() == b"owner")),
        Some(true)
    );
}

#[test]
fn guarded_receiver_commits_strings_floats_and_bools_and_rejects_incompatible_slots() {
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        class State { public string $s = ""; public float $x = 0.5; public bool $b = false; }
        class Frozen { public readonly string $s; }
        class Hook { public string $s { set { throw new Exception; } } }
        class Wrong { public int $s = 0; }
        function probe($o, $i, $src) {
            do {
                $o->s = $src;
                $o->x += 1.25;
                $o->b = !$o->b;
                ++$i;
            } while ($i < 3);
        }
        probe(new State, 0, "warm");
    "#,
        vec![Zval::Null, Zval::Long(0), text(b"fresh")],
    );
    let obj = ZObj::new(
        vm.classes[b"state".as_slice()].clone(),
        vec![text(b"old"), Zval::Double(0.5), Zval::Bool(false)],
        Extra::None,
    );
    vm.frames[fi].slots[0] = Zval::Obj(obj.clone());
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 1);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 0));
    assert!(
        matches!(&obj.props.borrow()[..], [Zval::Str(s), Zval::Double(1.75), Zval::Bool(true)] if s.as_bytes() == b"fresh")
    );
    vm.frames[fi].slots[2] = text(b"other");
    assert_eq!(enter(&mut vm, fi, &oa, entry, 8).next_ip, end + 1);
    assert!(
        matches!(&obj.props.borrow()[..], [Zval::Str(s), Zval::Double(4.25), Zval::Bool(true)] if s.as_bytes() == b"other")
    );
    for (key, old) in [
        (b"frozen".as_slice(), text(b"old")),
        (b"hook", text(b"old")),
        (b"wrong", Zval::Long(0)),
    ] {
        let other = ZObj::new(vm.classes[key].clone(), vec![old], Extra::None);
        vm.frames[fi].slots[0] = Zval::Obj(other.clone());
        let exit = enter(&mut vm, fi, &oa, entry, 8);
        assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 8));
        assert!(
            matches!(&other.props.borrow()[0], Zval::Long(0))
                || matches!(&other.props.borrow()[0], Zval::Str(s) if s.as_bytes() == b"old")
        );
    }
}

#[test]
fn isset_and_empty_distinguish_zero_bytes_nulls_and_nan() {
    use crate::array::ZArray;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($s, $a, $i, $sum) {
            do {
                if (isset($s) && empty($s[$i])) $sum += 1;
                if (isset($a[$i])) $sum += 2;
                if (empty($a[$i])) $sum += 4;
                ++$i;
            } while ($i < 3);
        }
    "#,
        vec![
            text(b"0\0a"),
            Zval::arr(ZArray::from_list(vec![
                Zval::Null,
                Zval::Long(0),
                Zval::Double(f64::NAN),
            ])),
            Zval::Long(0),
            Zval::Long(0),
        ],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::IssetIsEmptyDimObj);
    assert_eq!(oa.ops[exit.next_ip].ext & 1, 1);
    assert!(matches!(
        vm.frames[fi].slots[2..4],
        [Zval::Long(2), Zval::Long(13)]
    ));
}

#[test]
fn promoted_string_views_survive_swaps_byte_writes_and_zero_tests() {
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        class Pair { public string $first = ""; public string $second = "0"; }
        function probe($obj, $s, $i, $n) {
            do {
                $obj->first = $obj->second;
                $obj->second = $s[$i];
                if ($obj->first) $n += 10;
                if (empty($obj->second)) ++$n;
                ++$i;
            } while ($i < 3);
        }
        probe(new Pair, "abc", 0, 0);
    "#,
        vec![Zval::Null, text(b"0a\0"), Zval::Long(0), Zval::Long(0)],
    );
    let obj = ZObj::new(
        vm.classes[b"pair".as_slice()].clone(),
        vec![text(b"old"), text(b"00")],
        Extra::None,
    );
    vm.frames[fi].slots[0] = Zval::Obj(obj.clone());
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 1);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header, 0));
    assert!(
        matches!(&obj.props.borrow()[..], [Zval::Str(a), Zval::Str(b)] if a.as_bytes() == b"00" && b.as_bytes() == b"0")
    );
    assert!(matches!(vm.frames[fi].slots[3], Zval::Long(11)));
    assert_eq!(enter(&mut vm, fi, &oa, entry, 8).next_ip, end + 1);
    assert!(
        matches!(&obj.props.borrow()[..], [Zval::Str(a), Zval::Str(b)] if a.as_bytes() == b"a" && b.as_bytes() == b"\0")
    );
    assert!(matches!(vm.frames[fi].slots[3], Zval::Long(21)));
}

#[test]
fn packed_scalar_stores_preserve_tags_and_replay_bounds_before_the_write() {
    use crate::array::ZArray;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    for (value, expected) in [("true", Zval::Bool(true)), ("2.5", Zval::Double(2.5))] {
        let mut vm = Vm::new();
        let source = format!(
            "function probe($a, $i) {{ do {{ $a[$i] = {value}; ++$i; }} while ($i < 3); }}"
        );
        let (oa, fi, header, end) = fixture(
            &mut vm,
            &source,
            vec![
                Zval::arr(ZArray::from_list(vec![Zval::Long(0), Zval::Null])),
                Zval::Long(0),
            ],
        );
        let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
        let exit = enter(&mut vm, fi, &oa, entry, 10);
        assert_eq!(oa.ops[exit.next_ip].code, Opcode::AssignDim);
        assert!(matches!(vm.frames[fi].slots[1], Zval::Long(2)));
        let Zval::Arr(a) = &vm.frames[fi].slots[0] else {
            panic!()
        };
        assert_eq!(a.len(), 2);
        for i in 0..2 {
            assert_eq!(
                a.query_int(i, |v| matches!(
                    (v, &expected),
                    (Zval::Bool(true), Zval::Bool(true)) | (Zval::Double(2.5), Zval::Double(2.5))
                )),
                Some(true)
            );
        }
    }
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($a, $i) { do { $a[$i] += 1; ++$i; } while ($i < 2); }",
        vec![
            Zval::arr(ZArray::from_list(vec![Zval::Long(3), Zval::Long(i64::MAX)])),
            Zval::Long(0),
        ],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::AssignDimOp);
    let Zval::Arr(a) = &vm.frames[fi].slots[0] else {
        panic!()
    };
    assert_eq!(a.query_int(0, |v| matches!(v, Zval::Long(4))), Some(true));
    assert_eq!(
        a.query_int(1, |v| matches!(v, Zval::Long(i64::MAX))),
        Some(true)
    );
}

#[test]
fn exact_integer_division_and_boolean_arithmetic_preserve_failed_operands() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"
        function probe($i, $x, $d, $flag) {
            do {
                $i += ($flag xor false);
                $x /= $d;
            } while ($i < 3);
        }
    "#,
        vec![
            Zval::Long(0),
            Zval::Long(24),
            Zval::Long(2),
            Zval::Bool(true),
        ],
    );
    assert!(probe_candidate(&oa.ops[header..=end]));
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    assert_eq!(enter(&mut vm, fi, &oa, entry, 5).next_ip, end + 1);
    assert!(matches!(
        vm.frames[fi].slots[..2],
        [Zval::Long(3), Zval::Long(3)]
    ));
    for (x, d) in [(7, 2), (i64::MIN, -1), (4, 0)] {
        vm.frames[fi].slots[1] = Zval::Long(x);
        vm.frames[fi].slots[2] = Zval::Long(d);
        let exit = enter(&mut vm, fi, &oa, entry, 5);
        assert_eq!(oa.ops[exit.next_ip].code, Opcode::AssignOp);
        assert!(matches!(vm.frames[fi].slots[1], Zval::Long(v) if v == x));
    }
}

fn standalone(vm: &mut Vm<'_>, name: &[u8]) -> CompiledFunc {
    let f = vm.find_function(name).unwrap();
    let oa = f.op_array().unwrap();
    compile_func(&f, oa, None).unwrap_or_else(|| panic!("failed to compile {:?}", &oa.ops[..]))
}

#[test]
fn recursive_integer_entries_capture_nested_sends_and_check_budgets() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function fib($n) { return $n < 2 ? $n : fib($n-1) + fib($n-2); }
        function ack($m, $n) {
            if ($m === 0) return $n+1;
            if ($n === 0) return ack($m-1, 1);
            return ack($m-1, ack($m, $n-1));
        }
        function tak($x, $y, $z) {
            if ($x <= $y) return $z;
            return tak(tak($x-1,$y,$z), tak($y-1,$z,$x), tak($z-1,$x,$y));
        }
        function total($n) {
            $v = 0;
            while ($n > 0) { $v += $n; --$n; }
            return $v;
        }
        function add_one($x) { return $x+1; }
        for ($i=0;$i<8;++$i) add_one($i);
        echo is_float(add_one(PHP_INT_MAX)) ? 'float' : 'int';
    "#,
        b"float",
    );
    for (name, args, expected) in [
        ("fib", [12, 0, 0], 144),
        ("ack", [3, 4, 0], 125),
        ("tak", [3, 2, 1], 2),
        ("total", [12, 0, 0], 78),
    ] {
        let CompiledFunc::IntFunc { entry, .. } = standalone(&mut vm, name.as_bytes()) else {
            panic!()
        };
        let [x, y, z] = args;
        // SAFETY: the request owns the entry and all arguments are integers.
        let call = |depth, budget| unsafe { entry(depth, budget, x, y, z, 0) };
        let ret = call(512, 1024);
        assert_eq!((ret.status, ret.value), (0, expected), "{name}");
        assert_eq!(call(512, 2).status, 1, "{name}");
        if name != "total" {
            assert_eq!(call(2, 1024).status, 1, "{name}");
        }
    }
    let CompiledFunc::IntFunc { entry, .. } = standalone(&mut vm, b"add_one") else {
        panic!()
    };
    assert_eq!(unsafe { entry(10, 10, i64::MAX, 0, 0, 0) }.status, 1);
}

#[test]
fn packed_swap_restores_speculative_writes_on_late_miss() {
    use crate::array::ZArray;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function exchange(array &$a, int $n) {
            $first = $a[0]; $a[0] = $a[1]; $a[1] = $first;
            return $a[$n] + 1;
        }
        $v = [2, 5];
        for ($i=0;$i<8;++$i) exchange($v,0);
        $v = [PHP_INT_MAX, 9];
        echo is_float(exchange($v, 1)) && $v === [9, PHP_INT_MAX] ? 'once' : 'wrong';
    "#,
        b"once",
    );
    let CompiledFunc::RefArrayIntFunc { entry, .. } = standalone(&mut vm, b"exchange") else {
        panic!()
    };
    let mut arr = Zval::arr(ZArray::from_list(vec![Zval::Long(2), Zval::Long(5)]));
    let saved = arr.clone();
    assert!(call_packed(entry, &mut arr, 10, 10, [0, 0]).is_none());
    drop(saved);
    assert_eq!(
        call_packed(entry, &mut arr, 10, 10, [-1, 0])
            .unwrap()
            .status,
        1
    );
    let ret = call_packed(entry, &mut arr, 10, 10, [0, 0]).unwrap();
    assert_eq!((ret.status, ret.value), (0, 6));
}

#[test]
fn polymorphic_method_pic_and_packed_row_class_guards() {
    use crate::array::ZArray;
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Digit { public function __construct(public int $v) {} function eval(): int { return $this->v; } }
        class Unit { function eval(): int { return 1; } }
        class Twice {
            function __construct(public int $v) {}
            function eval(): int { return 2 * $this->v; }
        }
        class Sum {
            public function __construct(public $a, public $b) {}
            function eval(): int { return $this->a->eval() + $this->b->eval(); }
            function rows(array $items): int {
                $s = 0;
                foreach ($items as $k => $row) $s += $row->v + $k;
                return $s;
            }
        }
        $d = new Digit(4); $u = new Unit;
        $s = new Sum($d, $u);
        echo $s->eval(), '/', $s->rows([$d,$d]);
        $s->a = new Twice(5);
        $s->eval();
    "#,
        b"5/9",
    );
    let sum = vm.classes[b"sum".as_slice()].clone();
    let unit = ZObj::new(vm.classes[b"unit".as_slice()].clone(), vec![], Extra::None);
    let digit = ZObj::new(
        vm.classes[b"digit".as_slice()].clone(),
        vec![Zval::Long(6)],
        Extra::None,
    );
    let obj = ZObj::new(
        sum.clone(),
        vec![Zval::Obj(unit.clone()), Zval::Obj(digit.clone())],
        Extra::None,
    );
    let twice = ZObj::new(
        vm.classes[b"twice".as_slice()].clone(),
        vec![Zval::Long(5)],
        Extra::None,
    );
    let f = &twice.ce().methods[b"eval".as_slice()];
    let oa = f.op_array().unwrap();
    for _ in 0..crate::jit::FUNC_HOT_THRESHOLD {
        oa.jit().try_call_func(&vm, f, oa, Some(&twice), &mut []);
    }
    assert!(
        oa.jit()
            .compiled_obj_method_zero_arg(twice.ce().id)
            .is_some()
    );
    let method = |name: &[u8]| {
        let f = &sum.methods[name];
        let oa = f.op_array().unwrap();
        compile_func(f, oa, Some(&obj)).unwrap_or_else(|| panic!("{:?}", &oa.ops[..]))
    };
    let CompiledFunc::ObjMethodInt { entry, .. } = method(b"eval") else {
        panic!()
    };
    // SAFETY: all borrowed receivers and the class table outlive the entries.
    let eval = |o: &ZObj| unsafe { entry(32, 32, o.as_ptr(), 0, 0) };
    let ret = eval(&obj);
    assert_eq!((ret.status, ret.value), (0, 7));
    assert_eq!(eval(&unit).status, 1);
    let nested = ZObj::new(
        sum.clone(),
        vec![Zval::Obj(obj.clone()), Zval::Obj(digit.clone())],
        Extra::None,
    );
    assert_eq!(eval(&nested).value, 13);
    nested.props.borrow_mut()[1] = Zval::Obj(twice);
    assert_eq!(eval(&nested).value, 17);
    nested.props.borrow_mut()[1] = Zval::Obj(ZObj::new_empty(
        vm.find_class_noload(b"stdclass").unwrap(),
        Extra::None,
    ));
    assert_eq!(eval(&nested).status, 1);
    let CompiledFunc::ObjMethodArrayInt { entry, .. } = method(b"rows") else {
        panic!()
    };
    let rows = |second| {
        let array = ZArray::from_list(vec![Zval::Obj(digit.clone()), Zval::Obj(second)]);
        let (ptr, len) = array.jit_packed_slice_ptr().unwrap();
        unsafe { entry(20, 20, obj.as_ptr(), ptr, len) }
    };
    let ret = rows(digit.clone());
    assert_eq!((ret.status, ret.value), (0, 13));
    assert_eq!(rows(unit).status, 1);
    digit.props.borrow_mut()[0] = Zval::Null;
    assert_eq!(eval(&obj).status, 1);
}

#[test]
fn recursive_factory_transfers_distinct_owned_children() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Pair {
            public ?Pair $one;
            public ?Pair $two;
            function __construct(?Pair $a = null, ?Pair $b = null) {
                $this->one = $a; $this->two = $b;
            }
        }
        function grow(int $d): Pair {
            if ($d <= 0) return new Pair(null, null);
            return new Pair(grow($d-1), grow($d-1));
        }
        $p = grow(4);
        echo $p->one !== $p->two ? 'distinct' : 'aliased';
    "#,
        b"distinct",
    );
    let CompiledFunc::ObjFactoryInt { entry } = standalone(&mut vm, b"grow") else {
        panic!()
    };
    // SAFETY: only a successful result transfers one owned handle.
    assert_eq!(unsafe { entry(2, 10, 3) }.status, 1);
    let ret = unsafe { entry(10, 10, 1) };
    assert_eq!(ret.status, 0);
    let root = unsafe { std::mem::transmute::<usize, crate::object::ZObj>(ret.value as usize) };
    let props = root.props.borrow();
    let [Zval::Obj(left), Zval::Obj(right)] = &props[..] else {
        panic!()
    };
    assert!(!crate::object::ZObj::ptr_eq(left, right));
    assert!(root.handle() < left.handle() && left.handle() < right.handle());
    assert!(matches!(&left.props.borrow()[..], [Zval::Null, Zval::Null]));
}

#[test]
fn quicksort_keeps_shared_packed_view_across_recursive_partitions() {
    use crate::array::ZArray;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function qsort(array &$a, int $lo, int $hi): void {
            if ($lo >= $hi) return;
            $pivot = $a[$hi];
            $i = $lo;
            for ($j = $lo; $j < $hi; ++$j) {
                if ($a[$j] < $pivot) {
                    $t = $a[$i]; $a[$i] = $a[$j]; $a[$j] = $t;
                    ++$i;
                }
            }
            $a[$hi] = $a[$i]; $a[$i] = $pivot;
            qsort($a, $lo, $i-1);
            qsort($a, $i+1, $hi);
        }
    "#,
        b"",
    );
    let CompiledFunc::RefArrayIntFunc {
        entry,
        returns_void: true,
        ..
    } = standalone(&mut vm, b"qsort")
    else {
        panic!()
    };
    let values = [7, 3, -1, 8, 3, 1, 5];
    let mut arr = Zval::arr(ZArray::from_list(values.map(Zval::Long).to_vec()));
    let check = |array: &Zval, expected: &[i64]| {
        let Zval::Arr(a) = array else { panic!() };
        for (i, x) in expected.iter().enumerate() {
            assert!(matches!(a.get_int(i as i64).as_deref(), Some(Zval::Long(n)) if n == x));
        }
    };
    assert_eq!(
        call_packed(entry, &mut arr, 2, 100, [0, 6]).unwrap().status,
        1
    );
    check(&arr, &values);
    assert_eq!(
        call_packed(entry, &mut arr, 100, 100, [0, 6])
            .unwrap()
            .status,
        0
    );
    check(&arr, &[-1, 1, 3, 3, 5, 7, 8]);
}

#[test]
fn calls_preserve_four_arguments_and_live_temporaries_across_spills() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function rotate($n, $a, $b, $c) {
            if ($n === 0) return 100*$a + 10*$b + $c;
            return $a + rotate($n-1, $c, $a, $b) + $b + $c;
        }
        function inside($x): bool { return $x >= 0 && $x < 10; }
    "#,
        b"",
    );
    let CompiledFunc::IntFunc { entry, .. } = standalone(&mut vm, b"rotate") else {
        panic!()
    };
    let ret = unsafe { entry(100, 100, 10, 1, 2, 3) };
    assert_eq!((ret.status, ret.value), (0, 372));
    let CompiledFunc::IntFunc {
        entry,
        returns_bool: true,
        ..
    } = standalone(&mut vm, b"inside")
    else {
        panic!()
    };
    for (n, expected) in [(-1, 0), (0, 1), (9, 1), (10, 0)] {
        let ret = unsafe { entry(100, 100, n, 0, 0, 0) };
        assert_eq!((ret.status, ret.value), (0, expected));
    }
}

#[test]
fn packed_foreach_poll_and_type_miss_commit_only_consumed_elements() {
    use crate::array::ZArray;
    use crate::vm::iter::FeIter;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($a,$k,$v,$sum) { foreach ($a as $k => $v) { $sum += $v; } }",
        vec![
            Zval::arr(ZArray::from_list(vec![
                Zval::Long(3),
                Zval::Long(5),
                text(b"7"),
            ])),
            Zval::Long(9),
            Zval::Long(8),
            Zval::Long(0),
        ],
    );
    vm.op_fe_reset(fi, &oa.ops[header - 1]);
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for (budget, pos, key, value, sum) in [(1, 1, 0, 3, 3), (10, 2, 1, 5, 8)] {
        let exit = enter(&mut vm, fi, &oa, entry, budget);
        assert_eq!(exit.next_ip, header);
        assert!(
            matches!(vm.frames[fi].slots[1..4],[Zval::Long(k),Zval::Long(v),Zval::Long(s)] if (k,v,s)==(key,value,sum))
        );
        assert!(
            matches!(vm.frames[fi].cold.as_ref().unwrap().iters.last(),Some((_,FeIter::Arr{pos:p,..})) if *p==pos)
        );
    }
}

#[test]
fn nested_foreach_poll_restores_the_elided_iterator() {
    use crate::array::ZArray;
    use crate::vm::iter::FeIter;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert_eq!(vm.run_direct("function probe($a,$v,$sum,$i) { do { foreach ($a as $v) { $sum = $sum + $v; } } while (++$i < 2); }"),0);
    let func = vm.find_function(b"probe").unwrap();
    let oa = func.op_array().unwrap().clone();
    let mut frame = Frame::new(func, Some(oa.clone()));
    frame.slots[..4].clone_from_slice(&[
        Zval::arr(ZArray::from_list(vec![Zval::Long(4), Zval::Long(5)])),
        Zval::Long(0),
        Zval::Long(0),
        Zval::Long(0),
    ]);
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let (header, end) = oa
        .jit()
        .loops
        .borrow()
        .iter()
        .map(|s| (s.header_ip as usize, s.backedge_ip as usize))
        .min()
        .unwrap();
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap_or_else(|| panic!("{:#?}", oa.ops));
    let exit = enter(&mut vm, fi, &oa, entry, 2);
    assert_eq!((exit.next_ip, exit.timeout_remaining), (header + 1, 0));
    assert!(matches!(
        vm.frames[fi].slots[1..4],
        [Zval::Long(4), Zval::Long(4), Zval::Long(0)]
    ));
    assert!(matches!(
        vm.frames[fi].cold.as_ref().unwrap().iters.last(),
        Some((_, FeIter::Arr { pos: 1, .. }))
    ));
}

#[test]
fn prefix_counter_poll_preserves_the_previous_key_and_committed_table() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        "function probe($map,$k,$i){ do { $k='p'.$i; $map[$k]=($map[$k] ?? 2)+3; } while (++$i<4); }",
        vec![Zval::new_arr(), text(b"original"), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for (budget, key, count) in [(0, "original", 0), (2, "p1", 2), (6, "p3", 4)] {
        let exit = enter(&mut vm, fi, &oa, entry, budget);
        assert_eq!(exit.next_ip, if count == 4 { end + 1 } else { header });
        assert!(
            matches!(&vm.frames[fi].slots[..3],[Zval::Arr(a),Zval::Str(k),Zval::Long(i)] if a.len()==count && k.as_bytes()==key.as_bytes() && *i==count as i64)
        );
    }
}

#[test]
fn capture_guards_and_nested_calls_rebind_without_replaying_updates() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        function add_value(int $v,int $k):int {return $v+$k;}
        function probe($action) {
            $s=0;
            for($i=0;$i<100;++$i) $s += $action($i);
            echo $s, ',';
        }
        function make_value($k) { return static fn(int $x):int => add_value($x,$k); }
        probe(make_value(7)); probe(make_value(11));
    "#,
        b"5650,6050,",
    );
    let func = vm.find_function(b"probe").unwrap();
    assert_ir(func.op_array().unwrap());
}

#[test]
fn loop_promotes_distinct_static_cells_and_plain_dynamic_buckets() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class Values { public static int $a = 0, $b = 0; }
        #[AllowDynamicProperties] class Box {}
        function probe($box) {
            for ($i = 0; $i < 80; ++$i) {
                Values::$a = $i;
                Values::$b = Values::$a + 3;
                $box->result = Values::$b;
            }
        }
        $box = new Box;
        $box->result = -1;
        probe($box);
        echo Values::$a, ',', Values::$b, ',', $box->result;
        "#,
        b"79,82,82",
    );
    let func = vm.find_function(b"probe").unwrap();
    assert_ir(func.op_array().unwrap());
}

#[test]
fn object_foreach_class_miss_restores_value_and_replays_fetch_once() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"
        class First { public int $n = 2; }
        class Last { public int $pad = 0, $n = 9; }
        function probe($list) {
            $sum = 0;
            foreach ($list as $row) $sum += $row->n;
            echo $sum, ',', $row->n;
        }
        $list = array_fill(0, 60, new First);
        $list[] = new Last;
        probe($list);
        "#,
        b"129,9",
    );
    let func = vm.find_function(b"probe").unwrap();
    assert_ir(func.op_array().unwrap());
}

#[test]
fn dynamic_span_masks_rebind_across_calls_and_preserve_live_values() {
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"class Stops { public string $mask = "z"; }
        function probe($s, $mask, $o, $i, $a, $b, $c, $d) {
            do {
                $a += strspn($s, $mask, $i);
                $b += strcspn($s, $o->mask, $i);
                $c += strcspn($s, $mask, $i, 2);
                $d += (int)(strpos($s, "ab", $i) !== false);
                ++$i;
            } while ($i < strlen($s));
        }
        probe("abc", "a", new Stops, 0, 0, 0, 0, 0);"#,
        vec![text(b"ab\0a"), text(b"a"), Zval::Null],
    );
    let obj = ZObj::new(
        vm.classes[b"stops".as_slice()].clone(),
        vec![text(b"b")],
        Extra::None,
    );
    vm.frames[fi].slots[2] = Zval::Obj(obj.clone());
    vm.frames[fi].slots[3..8].fill(Zval::Long(0));
    let mut g = build::build(&vm, fi, &oa, header, end).unwrap();
    opt::optimize(&mut g);
    let plan = regalloc::allocate(&g).unwrap();
    let mut masks = std::collections::BTreeSet::new();
    for id in g.blocks.iter().flat_map(|b| &b.body) {
        if let Kind::Scan(Search::Span { .. }, _, mask, ..) = g.values[id.0].kind {
            assert!(g.entry.body.contains(&mask));
            masks.insert(plan.area[mask.0]);
        }
    }
    assert_eq!(masks.len(), 2);
    let entry = emit::emit(&g, &plan).unwrap();
    for (mask, stops) in [
        (b"aa".as_slice(), b"b".as_slice()),
        (b"\0ba", b""),
        (b"", b"a"),
    ] {
        vm.frames[fi].slots[1] = text(mask);
        obj.props.borrow_mut()[0] = text(stops);
        vm.frames[fi].slots[3..8].fill(Zval::Long(0));
        let exit = enter(&mut vm, fi, &oa, entry, 10);
        assert_eq!(exit.next_ip, end + 1, "{:?}", oa.ops[exit.next_ip]);
        let sum = |set: &[u8], len, accept| {
            (0..4)
                .map(|i| crate::builtins::string::byte_span(b"ab\0a", set, i, len, accept) as i64)
                .sum::<i64>()
        };
        let expected = [
            4,
            sum(mask, None, true),
            sum(stops, None, false),
            sum(mask, Some(2), false),
            1,
        ];
        for (z, n) in vm.frames[fi].slots[3..8].iter().zip(expected) {
            assert!(matches!(z, Zval::Long(v) if *v == n), "{z:?} != {n}");
        }
    }
}

#[test]
fn cold_property_switch_exits_with_live_cursor_byte_and_scalars() {
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"class Reader {
            public string $s = "aaaaaaaaaaaaaaaa";
            public int $i = 0;
            public bool $odd = false;
            public int $cold = 7;
            function scan($n) {
                while ($this->i < strlen($this->s)) {
                    $ch = $this->s[$this->i];
                    ++$this->i;
                    $this->odd = !$this->odd;
                    $n += ord($ch);
                    switch ($ch) {
                        case '0': ++$n; break;
                        case '<': $n += 2; return $this->cold + $n;
                        case '!': return $n;
                        case '?': break 2;
                    }
                }
                return -1;
            }
        }
        echo (new Reader)->scan(0);"#,
        b"-1",
    );
    let class = vm.classes[b"reader".as_slice()].clone();
    let func = class.methods[b"scan".as_slice()].clone();
    let oa = func.op_array().unwrap().clone();
    let (header, end) = {
        let loops = oa.jit().loops.borrow();
        (loops[0].header_ip as usize, loops[0].backedge_ip as usize)
    };
    assert!(probe_candidate(&oa.ops[header..=end]));
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let obj = ZObj::new(
        class.clone(),
        vec![text(b""), Zval::Long(0), Zval::Bool(false), Zval::Long(7)],
        Extra::None,
    );
    let mut frame = Frame::new(func, Some(oa.clone()));
    frame.this = Some(obj.clone());
    frame.set_scope(Some(class.id));
    let fi = vm.frames.len();
    vm.frames.push(frame);
    for (byte, target) in [
        (b'<', Opcode::FetchObjR),
        (b'!', Opcode::Return),
        (b'?', oa.ops[end + 1].code),
    ] {
        obj.props.borrow_mut()[0] = text(&[b'a', b'0', byte, b'b']);
        obj.props.borrow_mut()[1] = Zval::Long(0);
        obj.props.borrow_mut()[2] = Zval::Bool(false);
        vm.frames[fi].slots[0] = Zval::Long(0);
        let exit = enter(&mut vm, fi, &oa, entry, 20);
        assert_eq!(
            oa.ops[exit.next_ip].code, target,
            "{:?}",
            oa.ops[exit.next_ip]
        );
        assert_eq!(exit.timeout_remaining, 17);
        assert!(matches!(
            &obj.props.borrow()[1..],
            [Zval::Long(3), Zval::Bool(true), Zval::Long(7)]
        ));
        let expected = 97 + 49 + i64::from(byte) + if byte == b'<' { 2 } else { 0 };
        assert!(
            matches!(&vm.frames[fi].slots[..2], [Zval::Long(n), Zval::Str(s)] if *n == expected && s.as_bytes() == [byte])
        );
    }
}

#[test]
fn scan_deopts_before_negative_or_past_end_fetch_and_empty_needle() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $n, $needle) {
            do {
                ++$n;
                if ($s[$i] !== ' ') $n += ord($s[$i]);
                if (strpos($s, $needle, $i++) === false) ++$n;
            } while ($i < strlen($s));
        }
        probe("abc", 0, 0, "a");"#,
        vec![text(b"abc"), Zval::Long(0), Zval::Long(0), text(b"a")],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    for i in [-1, 3, i64::MIN, i64::MAX] {
        vm.frames[fi].slots[1] = Zval::Long(i);
        vm.frames[fi].slots[2] = Zval::Long(0);
        let exit = enter(&mut vm, fi, &oa, entry, 5);
        assert_eq!(oa.ops[exit.next_ip].code, Opcode::FetchDimR);
        assert!(matches!(vm.frames[fi].slots[1..3], [Zval::Long(v), Zval::Long(1)] if v == i));
    }
    vm.frames[fi].slots[1..3].fill(Zval::Long(0));
    vm.frames[fi].slots[3] = text(b"");
    let exit = enter(&mut vm, fi, &oa, entry, 5);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::InitFcallByName);
    assert!(matches!(
        vm.frames[fi].slots[1..3],
        [Zval::Long(0), Zval::Long(98)]
    ));
}

#[test]
fn cold_concat_and_conditional_assignment_do_not_block_scan() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let (oa, fi, header, end) = fixture(
        &mut vm,
        r#"function probe($s, $i, $n) {
            while ($i < strlen($s)) {
                ++$n;
                if ($s[$i++] === '<') {
                    $message = $n . '!';
                    return $message;
                }
            }
        }"#,
        vec![text(b"aa<a"), Zval::Long(0), Zval::Long(0)],
    );
    let entry = compile_loop(&vm, fi, &oa, header, end).unwrap();
    let exit = enter(&mut vm, fi, &oa, entry, 9);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::Concat);
    assert!(matches!(
        vm.frames[fi].slots[1..4],
        [Zval::Long(3), Zval::Long(3), Zval::Undef]
    ));
}

#[test]
fn framed_method_picks_up_a_scan_after_cold_calls() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"function probe($s) {
            static $calls = 0;
            ++$calls;
            $i = 0;
            while ($i < strlen($s)) {
                if ($s[$i] === '<') return $i;
                ++$i;
            }
            return $i;
        }
        for ($k = 0; $k < 12; ++$k) probe('');
        echo probe(str_repeat('a', 128) . '<');"#,
        b"128",
    );
    let f = vm.find_function(b"probe").unwrap();
    let oa = f.op_array().unwrap();
    assert_ne!(oa.jit().method_entry.get(), 0);
    assert_ir(oa);
}

#[test]
fn scan_argument_property_increment_replays_from_init_only_on_failure() {
    use crate::object::{Extra, ZObj};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    run(
        &mut vm,
        r#"class Scanner {
            public int $i = 0;
            public string $s = "abcdefghijklmnop";
            function probe($n, $limit) {
                do {
                    if (strpos($this->s, 'a', $this->i++) !== false) ++$n;
                } while ($this->i < $limit);
                return $n;
            }
        }
        $o = new Scanner;
        echo $o->probe(0, 16), '/', $o->i;"#,
        b"1/16",
    );
    let class = vm.classes[b"scanner".as_slice()].clone();
    let func = class.methods[b"probe".as_slice()].clone();
    let oa = func.op_array().unwrap().clone();
    let header = oa.jit().loops.borrow()[0].header_ip as usize;
    let entry = oa.jit().ir_loop_entry(header).unwrap();
    let obj = ZObj::new(class.clone(), vec![Zval::Long(0), text(b"ab")], Extra::None);
    let mut frame = Frame::new(func, Some(oa.clone()));
    frame.set_scope(Some(class.id));
    frame.this = Some(obj.clone());
    frame.slots[0] = Zval::Long(0);
    frame.slots[1] = Zval::Long(10);
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let exit = enter(&mut vm, fi, &oa, entry, 10);
    assert_eq!(oa.ops[exit.next_ip].code, Opcode::InitFcallByName);
    assert_eq!(exit.timeout_remaining, 6);
    assert!(matches!(obj.props.borrow()[0], Zval::Long(3)));
    assert!(matches!(vm.frames[fi].slots[0], Zval::Long(1)));
}
