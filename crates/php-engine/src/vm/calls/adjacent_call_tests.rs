use crate::args::{ArgumentValues, Arguments};
use crate::func::FuncRef;
use crate::object::ZObj;
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::execute::DispatchCursor;
use crate::vm::{Call, Frame, Vm, fflags};
use crate::zval::{ZRef, ZStr, Zval};

#[test]
fn repeated_string_callbacks_handle_binary_inputs_and_resume_at_coercions() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            $map = static fn($s) => strtoupper($s);
            $change = static fn($match) => strtoupper($match[0]);
            foreach ([['x', 'y'], ['a', "b\0c", 'd'], ['z', 12]] as $input) {
                echo implode('-', array_map($map, $input)), '/';
                echo preg_replace_callback('/[a-z]+/', $change, 'a1bc', -1, $n), $n, '/';
            }
            echo preg_replace_callback('/[a-z]+/', $change, str_repeat('a', 65), 1, $n), $n;
            "#,
    );
    assert_eq!(status, 0);
    let mut expected = b"X-Y/A1BC2/A-B\0C-D/A1BC2/Z-12/A1BC2/".to_vec();
    expected.extend_from_slice(&[b'A'; 65]);
    expected.push(b'1');
    assert_eq!(vm.take_output(), expected);
}

#[test]
fn retirement_reuses_the_shell_and_releases_every_php_owner() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let func = vm.dummy_func();
    let ce = vm.find_class(b"stdClass").unwrap();
    let receiver = ZObj::from_defaults(&ce);
    let weak = receiver.downgrade();
    let mut frame = Frame::with_slots_and_scope(
        func.clone(),
        crate::value_buffer::ValueBuffer::undef(1),
        Some(ce.id),
    );
    frame.slots[0] = Zval::Obj(receiver.clone());
    frame.this = Some(receiver.clone());
    frame.closure = Some(receiver.clone());
    frame.set_called_scope(Some(ce.id));
    frame.cold_mut().args.push(Zval::Obj(receiver.clone()));
    frame.cold_mut().path.base = super::super::PathBase::Value(Zval::Obj(receiver));
    frame.calls.push(Call::new(func.clone()));
    frame.calls.drop_last();
    let capacity = frame.calls.capacity();
    vm.frames.push(frame);
    let address = vm.frames.as_ptr();
    vm.pop_or_recycle_frame();
    assert!(vm.frames.is_empty());
    assert_eq!(weak.strong_count(), 0);
    assert_eq!(vm.frame_pool.cold.len(), 1);
    assert_eq!(vm.frame_pool.calls.len(), 1);
    assert_eq!(vm.frame_pool.calls[0].capacity(), capacity);

    vm.frames.push(Frame::with_slots_and_scope(
        func.clone(),
        Default::default(),
        None,
    ));
    assert_eq!(vm.frames.as_ptr(), address);
    assert!(vm.frame().calls.is_empty());
    assert!(vm.frame().args().is_none());
    assert!(vm.frame().slots.is_empty());
    assert!(vm.frame().this.is_none() && vm.frame().closure.is_none());
    assert!(matches!(
        vm.frame_cold_mut(0).path.base,
        super::super::PathBase::None
    ));
    vm.pop_or_recycle_frame();

    // An ordinary frame with only a pending call also releases all its owners.
    vm.frames.push(Frame::new(func.clone(), None));
    let object = ZObj::from_defaults(&vm.find_class(b"stdClass").unwrap());
    let weak = object.downgrade();
    let mut pending = Call::new(func);
    pending.this = Some(object);
    vm.push_call(0, pending);
    vm.pop_or_recycle_frame();
    assert_eq!(weak.strong_count(), 0);
    assert!(vm.frames.is_empty());
}

#[test]
fn plain_retirement_with_a_full_call_pool_releases_pending_owners() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let func = vm.dummy_func();
    let receiver = ZObj::from_defaults(&vm.find_class(b"stdClass").unwrap());
    // Fill the pool without borrowing a buffer back on the next push.
    for _ in 0..32 {
        let mut frame = Frame::new(func.clone(), None);
        frame.calls.push(Call::new(func.clone()));
        frame.calls.drop_last();
        vm.frames.push(frame);
        vm.pop_or_recycle_frame();
    }
    assert_eq!(vm.frame_pool.calls.len(), 32);
    let mut frame = Frame::new(func.clone(), None);
    frame.flags = fflags::BORROWED_THIS | fflags::EXTRA_SCALAR;
    frame.this = Some(receiver.clone());
    frame.slots = crate::value_buffer::ValueBuffer::undef(1);
    frame.slots[0] = Zval::Long(5);
    let mut pending = Call::new(func);
    pending.this = Some(receiver.clone());
    frame.calls.push(pending);
    vm.frames.push(frame);
    vm.pop_or_recycle_frame_used(0, 0);
    assert_eq!(receiver.refcount(), 1);
    assert_eq!(vm.frame_pool.calls.len(), 32);
    assert!(vm.frames.is_empty());
    assert!(crate::value_buffer::ValueBuffer::undef(1)[0].is_undef());
}

#[test]
fn plain_retirement_releases_extras_and_resets_the_stack_tail() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let func = vm.dummy_func();
    let text = ZStr::from_slice(b"live");
    let mut frame = Frame::with_slots_and_scope(
        func.clone(),
        crate::value_buffer::ValueBuffer::undef(3),
        None,
    );
    frame.slots[0] = Zval::Str(text.clone());
    frame.slots[2] = Zval::Long(17);
    frame.flags |= fflags::EXTRA_SCALAR;
    vm.frames.push(frame);
    vm.pop_or_recycle_frame_used(0, 1);
    assert_eq!(text.rc_count(), 1);

    let slots = crate::value_buffer::ValueBuffer::undef(3);
    assert!(slots.iter().all(Zval::is_undef));
    let mut frame = Frame::with_slots_and_scope(func, slots, None);
    frame.cold_mut().args.push(Zval::Str(text.clone()));
    vm.frames.push(frame);
    vm.pop_or_recycle_frame_used(0, 0);
    assert_eq!(text.rc_count(), 1);
    assert!(vm.frames.is_empty());
}

#[test]
fn empty_argument_views_and_closures_retain_owners_until_retirement() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let class = vm.find_class(b"stdClass").unwrap();
    let object = ZObj::from_defaults(&class);
    let text = ZStr::from_slice(b"hidden");
    for with_closure in [false, true] {
        let mut frame = Frame::new(vm.dummy_func(), None);
        if with_closure {
            frame.closure = Some(object.clone());
            frame.this = Some(object.clone());
            assert_eq!(object.refcount(), 3);
        } else {
            frame.cold_mut().args = Arguments::from([Zval::Str(text.clone())]).slice(1..);
            assert!(frame.args().unwrap().is_empty());
            assert_eq!(text.rc_count(), 2);
        }
        vm.frames.push(frame);
        vm.pop_or_recycle_frame_used(0, 0);
        assert_eq!(text.rc_count(), 1);
        assert_eq!(object.refcount(), 1);
        assert!(vm.frames.is_empty());
    }
}

#[test]
fn recycled_frames_stay_out_of_the_live_stack_during_transfers() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let func = vm.dummy_func();
    for i in 0..6 {
        let mut frame = Frame::new(func.clone(), None);
        frame.ip = i;
        vm.frames.push(frame);
    }
    vm.pop_or_recycle_frame();
    vm.pop_or_recycle_frame();
    assert_eq!(
        vm.frames.iter().map(|f| f.ip).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(vm.frames.pop().unwrap().ip, 3);
    assert_eq!(vm.frames.len(), 3);
    vm.frames.push(Frame::new(func, None));
    assert_eq!(vm.frame().ip, 0);
}

#[test]
fn retiring_promoted_builtin_arguments_keeps_reads_and_clears_the_tail() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let text = ZStr::from_slice(b"read");
    let alias = ZRef::new(Zval::Long(5));
    for promoted in 1..=3 {
        let mut values = ArgumentValues::try_stack_capacity(3).unwrap();
        values.push(Zval::Str(text.clone()));
        values.push(Zval::Long(7));
        values.push(Zval::Ref(alias.clone()));
        let args = Arguments::from(values);
        let read = args.at(0);
        let handle = args.slot_handle(promoted - 1).unwrap();
        args.retire_builtin(&mut vm.args_pool);
        assert!(handle.replace(Zval::Null).is_err());
        assert!(matches!(&*read, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
        assert_eq!(alias.refcount(), 1);
        assert_eq!(alias.0.gc_idx.get(), 0);
        assert!(vm.args_pool.last().unwrap().is_empty());
        assert!(
            crate::value_buffer::ValueBuffer::undef(3)
                .iter()
                .all(Zval::is_undef)
        );
        drop(read);
        assert_eq!(text.rc_count(), 1);
    }
}

#[test]
fn constructors_preserve_references_and_evaluate_unused_arguments() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            "class Holder {
                public $value;
                function __construct($v) { $this->value = $v; }
            }
            class Linked {
                function __construct(&$v) { ++$v; }
            }
            class EmptyObject {}
            function exercise($n) {
                $a = new Holder($n);
                $alias =& $n;
                $b = new Holder($alias);
                new Linked($n);
                new EmptyObject(++$n);
                echo $a->value, $b->value, $n;
            }
            exercise(1); exercise(2);"
        ),
        0
    );
    assert_eq!(vm.take_output(), b"113224");
}

#[test]
fn direct_positional_builtin_preserves_pending_calls_and_frame_checks() {
    use crate::value_buffer::ValueBuffer;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let strlen = vm.find_function(b"strlen").unwrap();
    let map = vm.find_function(b"array_map").unwrap();
    let mut caller = Frame::with_slots_and_scope(strlen.clone(), ValueBuffer::undef(1), None);
    caller.calls.push(Call::new(map.clone()));
    vm.frames.push(caller);
    let op = Op::new(
        Opcode::DoFcall,
        Operand::Unused,
        Operand::Unused,
        Operand::Tmp(0),
        1,
    );

    let mut args = ValueBuffer::with_capacity(1);
    args.push(Zval::from("abc"));
    vm.dispatch_direct_positional_builtin(0, &op, strlen.clone(), args);
    assert!(matches!(vm.frames[0].slots[0], Zval::Long(3)));

    vm.frames[0].slots[0] = Zval::from("old");
    let mut args = ValueBuffer::with_capacity(2);
    args.push(Zval::Null);
    args.push(Zval::new_arr());
    vm.dispatch_direct_positional_builtin(0, &op, map.clone(), args);
    assert!(matches!(vm.frames[0].slots[0], Zval::Arr(_)));
    // Neither the prepared query nor the null callback needed a frame.
    assert!(vm.args_pool.is_empty());

    let mut args = ValueBuffer::with_capacity(1);
    args.push(Zval::Ref(ZRef::new(Zval::from("text"))));
    vm.dispatch_direct_positional_builtin(0, &op, strlen.clone(), args);
    assert!(matches!(vm.frames[0].slots[0], Zval::Long(4)));
    let store = vm.args_pool.last().unwrap().identity();
    let cold = std::ptr::from_ref(&**vm.frame_pool.cold.last().unwrap());
    for _ in 0..8 {
        let mut args = ValueBuffer::with_capacity(1);
        args.push(Zval::Ref(ZRef::new(Zval::from("again"))));
        vm.dispatch_direct_positional_builtin(0, &op, strlen.clone(), args);
        assert!(matches!(vm.frames[0].slots[0], Zval::Long(5)));
        assert_eq!(vm.args_pool.last().unwrap().identity(), store);
        let recycled = vm.frame_pool.cold.last().unwrap();
        assert!(std::ptr::eq(&**recycled, cold));
        assert!(!recycled.args.has_storage());
    }

    vm.error_handler_call = true;
    vm.dispatch_direct_positional_builtin(0, &op, strlen, ValueBuffer::new());
    assert!(!vm.error_handler_call);
    assert_eq!(
        vm.exception.as_ref().unwrap().ce().name.as_bytes(),
        b"ArgumentCountError"
    );
    assert_eq!(vm.frames.len(), 1);
    assert_eq!(vm.frames[0].calls.len(), 1);
    assert!(FuncRef::ptr_eq(&vm.frames[0].calls[0].func, &map));
}

#[test]
fn integer_defaults_follow_the_declaration_and_live_constant_table() {
    use crate::constexpr::CExpr;
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let mut func = vm.find_function(b"htmlspecialchars").unwrap();
    let key = ZStr::from("ENT_QUOTES");
    let mut entry = vm.builtin_constants.map[&key].clone();
    let read = |vm: &mut Vm, f: &FuncRef| match vm.builtin_default(f, 1) {
        Some(Zval::Long(n)) => n,
        _ => panic!("expected an integer default"),
    };
    let original = read(&mut vm, &func);
    assert_eq!(read(&mut vm, &func), original);
    entry.value = Zval::Long(1024);
    vm.constants.insert(key.clone(), entry);
    assert_eq!(read(&mut vm, &func), 1024 | (original & !3));
    vm.constants.get_mut(&key).unwrap().value = Zval::Long(2048);
    assert_eq!(read(&mut vm, &func), 2048 | (original & !3));
    vm.constants.remove(&key);
    assert_eq!(read(&mut vm, &func), original);
    FuncRef::make_mut(&mut func).params[1].default = Some(CExpr::Const {
        name: key,
        fallback: None,
        line: 1,
    });
    assert_eq!(read(&mut vm, &func), 3);
}

#[test]
fn only_a_completed_call_advances_the_cursor_and_timer() {
    let op = |code| Op::new(code, Operand::Unused, Operand::Unused, Operand::Unused, 1);
    let ops = [
        op(Opcode::Nop),
        op(Opcode::InitFcallByName),
        op(Opcode::SendVal),
        op(Opcode::DoFcall),
        op(Opcode::Return),
    ];
    let mut cursor = DispatchCursor {
        ops: &ops,
        op: &ops[1],
        ip: 1,
        timeout_countdown: 2,
        can_fuse: true,
        fast_pure: false,
        direct_fuse_tried: false,
    };
    assert!(!cursor.try_adjacent_call(2, |_, _| panic!("timer due")));
    cursor.timeout_countdown = 3;
    cursor.can_fuse = false;
    assert!(!cursor.try_adjacent_call(2, |_, _| panic!("stepping")));
    cursor.can_fuse = true;
    assert!(!cursor.try_adjacent_call(0, |_, _| panic!("no span")));
    assert!(!cursor.try_adjacent_call(2, |_, _| false));
    assert_eq!((cursor.ip, cursor.timeout_countdown), (1, 3));
    assert!(std::ptr::eq(cursor.op, &ops[1]));
    assert!(cursor.try_adjacent_call(2, |ip, site| {
        assert_eq!(ip, 1);
        assert!(std::ptr::eq(site, &ops[1..=3]));
        true
    }));
    assert_eq!((cursor.ip, cursor.timeout_countdown), (3, 1));
    assert!(std::ptr::eq(cursor.op, &ops[3]));
}
