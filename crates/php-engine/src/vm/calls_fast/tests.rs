use super::*;

/// Exercise the real adjacent and prepared entry points with the same CVs.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) fn probe_queries(
    vm: &Vm<'_>,
    func: &FuncRef,
    args: &[Zval],
) -> (Option<Zval>, Option<Zval>) {
    let sends: Vec<_> = (0..args.len())
        .map(|i| {
            Op::new(
                Opcode::SendVar,
                Operand::Cv(i as u32),
                Operand::Unused,
                Operand::Unused,
                1,
            )
        })
        .collect();
    (
        resolved_query(func, &sends, args, &[]),
        vm.prepared_positional_result(func, args),
    )
}

#[test]
fn constructor_assignments_use_the_source_cv_and_commit_together() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.execute_source(
        br#"<?php
        class Pair {
            public int $left = 1;
            private int $right = 2;
            function __construct($a, $b) {
                $this->left = $b;
                $this->right = $a;
            }
        }
        new Pair(3, 4);
        "#,
        b"constructor.php",
        false,
        true,
    );
    let ce = &vm.classes[b"pair".as_slice()];
    let ctor = ce.magic.ctor.as_ref().unwrap();
    let oa = ctor.op_array().unwrap();
    let receiver = ZObj::from_defaults(ce);
    let init = |args: &[Zval]| {
        vm.init_constructor_properties(0, ctor, oa, &receiver, ConstructorArgs::Prepared(args))
    };
    // The first write is valid. The second would require coercion.
    assert!(init(&[Zval::from("7"), Zval::Long(8)]).is_none());
    assert!(matches!(
        &*receiver.props.borrow(),
        [Zval::Long(1), Zval::Long(2)]
    ));
    assert!(init(&[Zval::Long(7), Zval::Long(8)]).is_some());
    assert!(matches!(
        &*receiver.props.borrow(),
        [Zval::Long(8), Zval::Long(7)]
    ));
}

#[test]
fn empty_constructor_still_checks_parameters_and_rejects_observable_bodies() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.execute_source(
        br#"<?php
        class Blank { function __construct() {} }
        class Typed { function __construct(int $n) {} }
        class Effect { function __construct() { echo "body"; } }
        class Frozen { function __construct(public readonly int $n) {} }
        new Blank; new Typed(1); new Frozen(1);
        "#,
        b"empty.php",
        false,
        true,
    );
    let accepts = |name: &[u8], args: &[Zval]| {
        let ce = &vm.classes[name];
        let ctor = ce.magic.ctor.as_ref().unwrap();
        vm.init_constructor_properties(
            0,
            ctor,
            ctor.op_array().unwrap(),
            &ZObj::from_defaults(ce),
            ConstructorArgs::Prepared(args),
        )
        .is_some()
    };
    assert!(accepts(b"blank", &[]));
    assert!(accepts(b"typed", &[Zval::Long(3)]));
    assert!(!accepts(b"typed", &[]));
    assert!(!accepts(b"typed", &[Zval::from("3")]));
    assert!(!accepts(b"effect", &[]));
    assert!(!accepts(b"frozen", &[Zval::Long(3)]));
}

#[test]
fn reflection_literal_dispatch_works_without_a_user_method_cache() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.execute_source(
        br#"<?php class Target {} $r = new ReflectionClass(Target::class); $r->isInstantiable();"#,
        b"reflection.php",
        false,
        true,
    );
    let oa = vm.frame().oa().cloned().unwrap();
    let ip = oa
        .ops
        .iter()
        .position(|op| op.code == Opcode::InitMethodCall)
        .unwrap();
    let end = ip + oa.ops[ip].jmp as usize;
    assert!(end > ip);
    assert!(vm.try_method_at(0, ip, &oa.ops[ip..=end]));
    assert_eq!(vm.frames.len(), 1);
    assert_eq!(vm.frame().ip as usize, end + 1);
}

#[test]
fn reflection_queries_keep_user_overrides_and_argument_errors() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
        class Target {}
        class Custom extends ReflectionClass {
            public function isInstantiable(): bool { return false; }
        }
        function inspectClass($r, $flags) {
            echo (int) $r->isInstantiable();
            try { echo count($r->getAttributes(null, $flags)); }
            catch (ValueError $e) { echo 'E'; }
        }
        $r = new ReflectionClass(Target::class);
        inspectClass($r, 0);
        inspectClass($r, 0);
        inspectClass($r, 1);
        inspectClass(new Custom(Target::class), 0);
        try { $r->getAttributes('MissingFilter', ReflectionAttribute::IS_INSTANCEOF); }
        catch (Error $e) { echo 'A'; }
    "#,
    );
    assert_eq!(vm.take_output(), b"10101E00A");
    assert_eq!(status, 0);
}
