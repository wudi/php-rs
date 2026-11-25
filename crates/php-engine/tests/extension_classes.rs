use php_engine::args::Arguments as CallArgs;
use php_engine::class::ClassEntry;
use php_engine::extension::{
    ClassDefinition, ExtensionDefinition, ExtensionRegistry, NativeClassHandlers, RegistryError,
};
use php_engine::object::{Extra, NativeData, NativeDestructor, ZObj};
use php_engine::zval::Zval;
use php_engine::{RequestGuard, Vm};
use std::rc::Rc;
use std::sync::Arc;

struct Counter(i64);
impl NativeData for Counter {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
    fn destructor(&self) -> Option<NativeDestructor> {
        Some(finalize)
    }
}
fn finalize(vm: &mut Vm, object: &ZObj) {
    // The callback runs outside the payload borrow and may reenter PHP.
    let value = object.native::<Counter, _>(|counter| counter.0).unwrap();
    if let Some(callback) = vm.find_function(b"on_counter_finalize") {
        let _ = callback;
        let _ = vm.call_value(&Zval::from("on_counter_finalize"), vec![Zval::Long(value)]);
    }
}
fn create(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(Counter(0)))
}
fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Long(value) = args.at(0).deref() else {
        panic!("uncoerced constructor")
    };
    vm.this()
        .unwrap()
        .native::<Counter, _>(|counter| counter.0 = value)
        .unwrap();
    Zval::Null
}
fn increment(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Long(delta) = args.at(0).deref() else {
        panic!("uncoerced reference")
    };
    let value = vm
        .this()
        .unwrap()
        .native::<Counter, _>(|counter| {
            counter.0 += delta;
            counter.0
        })
        .unwrap();
    if let Zval::Ref(reference) = &*args.at(0) {
        reference.set(Zval::Long(value));
    }
    Zval::Long(value)
}
fn kind(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::from("native")
}
fn clone_counter(_vm: &mut Vm, object: &ZObj) -> Option<Extra> {
    Some(Extra::Native(Box::new(Counter(
        object.native::<Counter, _>(|counter| counter.0).unwrap(),
    ))))
}
static HANDLERS: NativeClassHandlers = NativeClassHandlers {
    create: Some(create),
    ..NativeClassHandlers::new(
        "sdk\\counter",
        &[
            ("__construct", construct),
            ("increment", increment),
            ("kind", kind),
        ],
    )
};
static EMPTY_INTERFACE: NativeClassHandlers = NativeClassHandlers::new("sdk\\countable", &[]);
static EMPTY_TRAIT: NativeClassHandlers = NativeClassHandlers::new("sdk\\metadata", &[]);
static EMPTY_ENUM: NativeClassHandlers = NativeClassHandlers::new("sdk\\choice", &[]);
static CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "Sdk\\Counter",
        declaration: "namespace Sdk; class Counter implements Countable { public const VERSION = '1'; public string $label = 'fresh'; public function __construct(int $value = 1) {} public function increment(int &$delta): int {} public static function kind(): string {} }",
        handlers: &HANDLERS,
        clone: Some(clone_counter),
    },
    ClassDefinition {
        name: "Sdk\\Countable",
        declaration: "namespace Sdk; interface Countable { public function increment(int &$delta): int; }",
        handlers: &EMPTY_INTERFACE,
        clone: None,
    },
    ClassDefinition {
        name: "Sdk\\Metadata",
        declaration: "namespace Sdk; trait Metadata { public const TAG = 'metadata'; }",
        handlers: &EMPTY_TRAIT,
        clone: None,
    },
    ClassDefinition {
        name: "Sdk\\Choice",
        declaration: "namespace Sdk; enum Choice: string { case First = 'first'; case Second = 'second'; }",
        handlers: &EMPTY_ENUM,
        clone: None,
    },
];
fn registry(classes: &'static [ClassDefinition]) -> Arc<ExtensionRegistry> {
    let mut definitions = ExtensionRegistry::select_builtins(&["standard", "Reflection"])
        .unwrap()
        .definitions()
        .to_vec();
    definitions.push(ExtensionDefinition::new("classes-demo").with_classes(classes));
    Arc::new(ExtensionRegistry::new(definitions).unwrap())
}
fn run(vm: &mut Vm, source: &str) -> String {
    vm.capture_output();
    let status = vm.run_direct(source);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert_eq!(status, 0, "{output}");
    output
}
#[test]
fn native_classes_are_lazy_ordered_owned_and_isolated() {
    let registry = registry(CLASSES);
    for _ in 0..2 {
        let _request = RequestGuard::begin();
        let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
        assert!(!vm.classes.contains_key(b"sdk\\counter".as_slice()));
        assert_eq!(
            run(
                &mut vm,
                r#"
            echo (int) in_array('Sdk\Counter', get_declared_classes()), ':';
            echo (int) in_array('Sdk\Countable', get_declared_interfaces()), ':';
            echo (int) in_array('Sdk\Metadata', get_declared_traits()), ':';
            class Child extends Sdk\Counter { use Sdk\Metadata; }
            $counter = new Child('4'); $delta = '2';
            echo $counter->increment(delta: $delta), ':', $delta, ':', $counter->label, ':', $counter::TAG, ':';
            $copy = clone $counter; $delta = 1;
            echo $copy->increment($delta), ':', $counter::kind(), ':', Sdk\Choice::First->value, ':';
            echo implode(',', (new ReflectionExtension('classes-demo'))->getClassNames()), ':';
            $class = new ReflectionClass(Sdk\Counter::class);
            echo $class->getExtensionName(), ':', $class->getExtension()->getName(), ':', (int) $class->isInternal(), ':';
            echo $class->getMethod('increment')->getExtensionName(), ':', $class->getMethod('increment')->getDeclaringClass()->getName(), ':';
            echo (int) str_contains((string) $class, '<internal:classes-demo>'), ':';
            echo count(array_filter(get_declared_classes(), fn($name) => $name === 'Sdk\Counter'));
        "#
            ),
            "1:1:1:6:6:fresh:metadata:7:native:first:Sdk\\Counter,Sdk\\Countable,Sdk\\Metadata,Sdk\\Choice:classes-demo:classes-demo:1:classes-demo:Sdk\\Counter:1:1"
        );
        vm.shutdown();
    }
}
#[test]
fn native_payload_finalizers_reenter_and_clones_keep_payloads() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(CLASSES)).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        function on_counter_finalize($value) { echo "final:$value:"; }
        $counter = new Sdk\Counter(8); $copy = clone $counter;
        unset($counter); unset($copy); echo 'done';
    "#
        ),
        "final:8:final:8:done"
    );
}
#[test]
fn registration_rejects_ambiguous_or_executable_classes() {
    static BAD: NativeClassHandlers = NativeClassHandlers::new("bad", &[]);
    static CASES: &[&[ClassDefinition]] = &[
        &[ClassDefinition {
            name: "Bad",
            declaration: "class Bad { function missing() {} }",
            handlers: &BAD,
            clone: None,
        }],
        &[ClassDefinition {
            name: "Bad",
            declaration: "class Bad {} echo 'bad';",
            handlers: &BAD,
            clone: None,
        }],
        &[ClassDefinition {
            name: "Wrong",
            declaration: "class Bad {}",
            handlers: &BAD,
            clone: None,
        }],
        &[ClassDefinition {
            name: "Bad",
            declaration: "class Bad { function run() { echo 'bad'; } }",
            handlers: &BAD,
            clone: None,
        }],
    ];
    for classes in CASES {
        assert!(matches!(
            ExtensionRegistry::new([ExtensionDefinition::new("bad").with_classes(classes)]),
            Err(RegistryError::InvalidDeclaration { .. })
        ));
    }
    static DUPLICATES: &[ClassDefinition] = &[CLASSES[0], CLASSES[0]];
    assert!(matches!(
        ExtensionRegistry::new([ExtensionDefinition::new("bad").with_classes(DUPLICATES)]),
        Err(RegistryError::DuplicateClass(_))
    ));
}
#[test]
fn native_method_arity_and_by_reference_rules_use_declared_signature() {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(CLASSES)).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        $counter = new Sdk\Counter;
        try { $counter->increment(); } catch (ArgumentCountError $error) { echo 'arity:'; }
        try { $counter->increment(unknown: 1); } catch (Error $error) { echo 'name:'; }
        class Property { public string $value = '2'; }
        $property = new Property;
        try { $counter->increment($property->value); } catch (TypeError $error) { echo 'type:'; }
        echo $property->value;
    "#
        ),
        "arity:name:type:2"
    );
}

#[test]
fn native_subclasses_inherit_allocator_and_clone_policy() {
    static DERIVED: NativeClassHandlers = NativeClassHandlers::new("sdk\\derived", &[]);
    static DEFINITIONS: &[ClassDefinition] = &[
        CLASSES[0],
        CLASSES[1],
        ClassDefinition {
            name: "Sdk\\Derived",
            declaration: "namespace Sdk; class Derived extends Counter {}",
            handlers: &DERIVED,
            clone: None,
        },
    ];
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(DEFINITIONS)).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        $counter = new Sdk\Derived(3); $copy = clone $counter; $delta = '2';
        echo $copy->increment($delta), ':', $delta, ':';
        $delta = 1; echo $counter->increment($delta);
    "#
        ),
        "5:5:4"
    );
}

#[test]
fn native_payload_without_clone_policy_is_rejected() {
    static UNCLONEABLE: &[ClassDefinition] = &[
        ClassDefinition {
            clone: None,
            ..CLASSES[0]
        },
        CLASSES[1],
    ];
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry(UNCLONEABLE)).unwrap();
    assert_eq!(
        run(
            &mut vm,
            r#"
        $counter = new Sdk\Counter(9);
        try { $copy = clone $counter; } catch (Error $error) { echo $error->getMessage(), ':'; }
        $delta = 1; echo $counter->increment($delta);
    "#
        ),
        "Trying to clone an uncloneable object of class Sdk\\Counter:10"
    );
}

#[test]
fn class_declarations_are_independent_across_worker_threads() {
    let registry = registry(CLASSES);
    let workers: Vec<_> = (0..2)
        .map(|_| {
            let registry = registry.clone();
            std::thread::spawn(move || {
                let _request = RequestGuard::begin();
                let mut vm = Vm::with_extensions("cli", registry).unwrap();
                let output = run(
                    &mut vm,
                    r#"
                $counter = new Sdk\Counter; $delta = 2;
                echo $counter->increment($delta), ':', Sdk\Choice::Second->value;
            "#,
                );
                vm.shutdown();
                output
            })
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().unwrap(), "3:second");
    }
}

#[test]
fn reserved_engine_class_names_cannot_receive_custom_handlers() {
    static HANDLERS: NativeClassHandlers = NativeClassHandlers::new("datetime", &[]);
    static RESERVED: &[ClassDefinition] = &[ClassDefinition {
        name: "DateTime",
        declaration: "class DateTime {}",
        handlers: &HANDLERS,
        clone: None,
    }];
    assert!(matches!(
        ExtensionRegistry::new([ExtensionDefinition::new("reserved").with_classes(RESERVED)]),
        Err(RegistryError::DuplicateClass("DateTime"))
    ));
}
