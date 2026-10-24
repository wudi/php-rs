//! Class/object functions (Zend builtins, SPL helpers).

use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::func::{BuiltinFn, acc};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::objects::unmangle;
use crate::zval::{ZStr, Zval};

fn sensitive_value_ctor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    if let Some(slot) = o.props.borrow_mut().first_mut() {
        *slot = v;
    }
    Zval::Null
}

fn sensitive_value_get(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    vm.this()
        .and_then(|o| o.props.borrow().first().cloned())
        .unwrap_or(Zval::Null)
}

fn sensitive_value_debug(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::new_arr()
}

pub static SENSITIVE_PARAMETER_VALUE: BuiltinClass = BuiltinClass::new(
    "sensitiveparametervalue",
    &[
        ("__construct", sensitive_value_ctor),
        ("getvalue", sensitive_value_get),
        ("__debuginfo", sensitive_value_debug),
    ],
);

pub static STDCLASS: BuiltinClass = BuiltinClass::new("stdclass", &[]);

fn caller_scope(vm: &Vm) -> Option<Rc<ClassEntry>> {
    let fi = vm.caller_frame_idx();
    vm.frames[fi].scope.clone()
}

fn get_class(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if !has_arg(args, 0) {
        match caller_scope(vm) {
            Some(s) => return Zval::Str(s.name.clone()),
            None => {
                vm.plain_error("get_class() without arguments must be called from within a class");
                return Zval::Null;
            }
        }
    }
    match arg(args, 0) {
        Zval::Obj(o) => Zval::Str(o.class_name().clone()),
        other => {
            vm.type_error(format!(
                "get_class(): Argument #1 ($object) must be of type object, {} given",
                other.value_name()
            ));
            Zval::Null
        }
    }
}

fn get_parent_class(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let ce = if !has_arg(args, 0) {
        caller_scope(vm)
    } else {
        match arg(args, 0) {
            Zval::Obj(o) => Some(o.ce().clone()),
            Zval::Str(s) => vm.find_class(&s),
            _ => None,
        }
    };
    match ce.and_then(|c| c.parent.clone()) {
        Some(p) => Zval::Str(p.name.clone()),
        None => Zval::Bool(false),
    }
}

fn get_called_class(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let fi = vm.caller_frame_idx();
    match vm.frames[fi].called_scope.clone() {
        Some(c) => Zval::Str(c.name.clone()),
        None => {
            vm.plain_error("get_called_class() must be called from within a class");
            Zval::Null
        }
    }
}

fn get_object_vars(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let scope = caller_scope(vm);
    let mut out = ZArray::new();
    let ce = o.ce().clone();
    if crate::builtins::lazy::is_lazy_uninit(&o) {
        let _ = crate::builtins::lazy::init_lazy(vm, &o);
    }
    let props = o.props.borrow().clone();
    for info in &ce.slots {
        let v = &props[info.slot as usize];
        if v.is_undef() {
            continue;
        }
        if !vm.prop_visible(info, &ce, scope.as_ref()) {
            continue;
        }
        out.set(Key::Str(info.name.clone()), v.clone());
    }
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            let key = match k {
                Key::Str(s) => Key::from_zstr(s),
                k => k.clone(),
            };
            out.set(key, v.clone());
        }
    }
    Zval::arr(out)
}

fn get_mangled_object_vars(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    // `zend_get_properties_no_lazy_init` uses the std properties table, not
    // `get_properties_for` (which is what an array cast goes through).
    Zval::arr(vm.object_std_props(&o, false))
}

fn get_class_vars(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(ce) = vm.find_class(&n) else {
        return Zval::Bool(false);
    };
    vm.init_class_defaults(&ce);
    vm.init_statics(&ce);
    let scope = caller_scope(vm);
    let mut out = ZArray::new();
    let defaults = ce.defaults.borrow().clone();
    for info in &ce.slots {
        if !vm.prop_visible(info, &ce, scope.as_ref()) {
            continue;
        }
        let v = &defaults[info.slot as usize];
        if v.is_undef() {
            continue;
        }
        out.set(Key::Str(info.name.clone()), v.clone());
    }
    for info in ce.props.values() {
        if info.is_static() && vm.prop_visible(info, &ce, scope.as_ref()) {
            let v = ce.statics[info.slot as usize].borrow().deref();
            if !v.is_undef() {
                out.set(Key::Str(info.name.clone()), v);
            }
        }
    }
    Zval::arr(out)
}

fn get_class_methods(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let ce = match arg(args, 0) {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => match vm.find_class(&s) {
            Some(c) => c,
            None => {
                vm.type_error(format!(
                    "get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, string given"
                ));
                return Zval::Null;
            }
        },
        other => {
            vm.type_error(format!(
                "get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    let scope = caller_scope(vm);
    let mut out = ZArray::new();
    for f in ce.methods.values() {
        let visible = if f.flags & acc::PUBLIC != 0 {
            true
        } else if f.flags & acc::PRIVATE != 0 {
            scope.as_ref().map(|s| s.id) == f.scope
        } else {
            f.scope.is_some_and(|s| {
                crate::vm::objects::check_protected(&crate::class::class_by_id(s), scope.as_ref())
            })
        };
        if visible {
            out.push(Zval::Str(f.name.clone()));
        }
    }
    Zval::arr(out)
}

fn method_exists(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let m = vm.zval_to_bytes_silent(&arg(args, 1)).to_ascii_lowercase();
    let ce = match arg(args, 0) {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => match vm.find_class(&s) {
            Some(c) => c,
            None => return Zval::Bool(false),
        },
        other => {
            vm.type_error(format!(
                "method_exists(): Argument #1 ($object_or_class) must be of type object|string, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    if ce.methods.contains_key(m.as_slice()) {
        return Zval::Bool(true);
    }
    if let Zval::Obj(o) = arg(args, 0) {
        if o.ce().lcname.as_bytes() == b"closure" && m == b"__invoke" {
            return Zval::Bool(true);
        }
        // SPL delegating iterators forward to the inner iterator
        if super::spl_iterators::forward(vm, &o, &m).is_some() {
            return Zval::Bool(true);
        }
    }
    Zval::Bool(false)
}

fn property_exists(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let p = vm.zval_to_bytes_silent(&arg(args, 1));
    let (ce, obj) = match arg(args, 0) {
        Zval::Obj(o) => (o.ce().clone(), Some(o)),
        Zval::Str(s) => match vm.find_class(&s) {
            Some(c) => (c, None),
            None => return Zval::Bool(false),
        },
        other => {
            vm.type_error(format!(
                "property_exists(): Argument #1 ($object_or_class) must be of type object|string, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    if ce.props.contains_key(p.as_slice()) {
        return Zval::Bool(true);
    }
    if let Some(o) = obj {
        let name = ZStr::from_slice(&p);
        if let Some(r) = super::classes::property_exists_hook(vm, &o, &name) {
            return Zval::Bool(r);
        }
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            return Zval::Bool(d.get_str(&p).is_some());
        }
    }
    Zval::Bool(false)
}

fn class_exists_kind(vm: &mut Vm, args: &[Zval], kind: u8) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(args, 0));
    let autoload = !has_arg(args, 1) || crate::vm::ops::truthy(&arg(args, 1));
    let ce = if autoload {
        vm.find_class(&n)
    } else {
        vm.find_class_noload(&n)
    };
    Zval::Bool(match ce {
        Some(c) => match kind {
            0 => !c.is_interface() && !c.is_trait() && !c.is_enum() || (c.is_enum() && false),
            1 => c.is_interface(),
            2 => c.is_trait(),
            _ => c.is_enum(),
        },
        None => false,
    })
}

fn class_exists(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    let autoload = !has_arg(a, 1) || crate::vm::ops::truthy(&arg(a, 1));
    let ce = if autoload {
        vm.find_class(&n)
    } else {
        vm.find_class_noload(&n)
    };
    Zval::Bool(ce.is_some_and(|c| !c.is_interface() && !c.is_trait()))
}
fn interface_exists(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    class_exists_kind(vm, a, 1)
}
fn trait_exists(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    class_exists_kind(vm, a, 2)
}
fn enum_exists(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    class_exists_kind(vm, a, 3)
}

fn is_a_impl(vm: &mut Vm, args: &[Zval], subclass_only: bool) -> Zval {
    let v = arg(args, 0);
    let cname = vm.zval_to_bytes_silent(&arg(args, 1));
    let allow_string = if has_arg(args, 2) {
        crate::vm::ops::truthy(&arg(args, 2))
    } else {
        subclass_only
    };
    let ce = match &v {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) if allow_string => match vm.find_class(s) {
            Some(c) => c,
            None => return Zval::Bool(false),
        },
        _ => return Zval::Bool(false),
    };
    let Some(target) = vm.find_class_noload(&cname) else {
        return Zval::Bool(false);
    };
    if subclass_only && ce.id == target.id {
        return Zval::Bool(false);
    }
    Zval::Bool(ce.instance_of(&target))
}

fn is_a(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    is_a_impl(vm, a, false)
}
fn is_subclass_of(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    is_a_impl(vm, a, true)
}

fn get_declared_classes(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let names: Vec<Zval> = vm
        .class_order
        .iter()
        .filter_map(|n| vm.classes.get(n))
        .filter(|c| !c.is_interface() && !c.is_trait())
        .map(|c| Zval::Str(c.name.clone()))
        .collect();
    Zval::arr(ZArray::from_list(names))
}

fn get_declared_interfaces(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let names: Vec<Zval> = vm
        .class_order
        .iter()
        .filter_map(|n| vm.classes.get(n))
        .filter(|c| c.is_interface())
        .map(|c| Zval::Str(c.name.clone()))
        .collect();
    Zval::arr(ZArray::from_list(names))
}

fn get_declared_traits(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let names: Vec<Zval> = vm
        .class_order
        .iter()
        .filter_map(|n| vm.classes.get(n))
        .filter(|c| c.is_trait())
        .map(|c| Zval::Str(c.name.clone()))
        .collect();
    Zval::arr(ZArray::from_list(names))
}

fn class_rel(vm: &mut Vm, args: &[Zval], which: u8) -> Zval {
    let ce = match arg(args, 0) {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => {
            let autoload = !has_arg(args, 1) || crate::vm::ops::truthy(&arg(args, 1));
            let c = if autoload {
                vm.find_class(&s)
            } else {
                vm.find_class_noload(&s)
            };
            match c {
                Some(c) => c,
                None => {
                    let fname = match which {
                        0 => "class_implements",
                        1 => "class_parents",
                        _ => "class_uses",
                    };
                    vm.warn(format!(
                        "{fname}(): Class {} does not exist{}",
                        s.to_string_lossy(),
                        if autoload {
                            " and could not be loaded"
                        } else {
                            ""
                        }
                    ));
                    return Zval::Bool(false);
                }
            }
        }
        other => {
            let fname = match which {
                0 => "class_implements",
                1 => "class_parents",
                _ => "class_uses",
            };
            vm.type_error(format!(
                "{fname}(): Argument #1 ($object_or_class) must be of type object|string, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    match which {
        0 => {
            for i in &ce.interfaces {
                out.set(Key::Str(i.name.clone()), Zval::Str(i.name.clone()));
            }
        }
        1 => {
            let mut p = ce.parent.clone();
            while let Some(c) = p {
                out.set(Key::Str(c.name.clone()), Zval::Str(c.name.clone()));
                p = c.parent.clone();
            }
        }
        _ => {
            for t in &ce.traits {
                out.set(Key::Str(t.name.clone()), Zval::Str(t.name.clone()));
            }
        }
    }
    Zval::arr(out)
}

fn class_implements(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    class_rel(vm, a, 0)
}
fn class_parents(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    class_rel(vm, a, 1)
}
fn class_uses(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    class_rel(vm, a, 2)
}

fn spl_object_id(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    match arg(a, 0) {
        Zval::Obj(o) => Zval::Long(o.handle() as i64),
        _ => Zval::Null,
    }
}

fn spl_object_hash(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    match arg(a, 0) {
        Zval::Obj(o) => Zval::str(format!("{:032x}", o.handle())),
        _ => Zval::Null,
    }
}

fn spl_autoload_register(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if !has_arg(a, 0) || arg(a, 0).is_null() {
        // the default `spl_autoload` loader
        let cb = Zval::str("spl_autoload".to_string());
        if !vm
            .autoloaders
            .iter()
            .any(|x| matches!(x.deref(), Zval::Str(s) if s.as_bytes() == b"spl_autoload"))
        {
            vm.autoloaders.push(cb);
        }
        return Zval::Bool(true);
    }
    if has_arg(a, 1) && !crate::vm::ops::truthy(&arg(a, 1)) {
        vm.error(crate::vm::E::NOTICE,
            "spl_autoload_register(): Argument #2 ($do_throw) has been ignored, spl_autoload_register() will always throw".to_string());
    }
    // the `?callable` parameter check (ZPP) already validated it
    let cb = arg(a, 0);
    if matches!(cb.deref(), Zval::Str(s) if s.as_bytes().eq_ignore_ascii_case(b"spl_autoload_call"))
    {
        vm.arg_value_error(1, "must not be the spl_autoload_call() function");
        return Zval::Null;
    }
    let prepend = has_arg(a, 2) && crate::vm::ops::truthy(&arg(a, 2));
    // `spl_autoload_functions` reports the resolved handler: a static method
    // loses its object, so both spellings of the same static are one entry.
    let cb = canonical_autoloader(vm, &cb);
    // duplicates are ignored
    let mut dup = false;
    for x in vm.autoloaders.clone() {
        if crate::vm::ops::is_identical(vm, &x, &cb) {
            dup = true;
            break;
        }
    }
    if !dup {
        if prepend {
            vm.autoloaders.insert(0, cb);
        } else {
            vm.autoloaders.push(cb);
        }
    }
    Zval::Bool(true)
}

/// The class a registered loader's `[$class, $method]` names. The
/// "self"/"parent"/"static" deprecation was already emitted by the
/// `is_callable()` check, so this resolves silently.
fn resolve_callable_class(vm: &mut Vm, name: &ZStr) -> Option<Rc<crate::class::ClassEntry>> {
    vm.callable_class_ex(name, true)
}

/// `spl_autoload_functions`' rendering of a registered loader.
fn canonical_autoloader(vm: &mut Vm, cb: &Zval) -> Zval {
    let (ce, mname) = match cb.deref() {
        Zval::Str(s) => match crate::vm::calls::find_double_colon(&s) {
            Some(p) => match vm.find_class_noload(&s[..p]) {
                Some(ce) => (ce, ZStr::from_slice(&s[p + 2..])),
                None => return cb.clone(),
            },
            None => return cb.clone(),
        },
        Zval::Arr(a) => {
            let ce = match a.get_int(0).map(|v| v.deref()) {
                Some(Zval::Obj(o)) => o.ce().clone(),
                Some(Zval::Str(cn)) => match resolve_callable_class(vm, &cn) {
                    Some(ce) => ce,
                    None => return cb.clone(),
                },
                _ => return cb.clone(),
            };
            match a.get_int(1).map(|v| v.deref()) {
                Some(Zval::Str(m)) => (ce, m),
                _ => return cb.clone(),
            }
        }
        _ => return cb.clone(),
    };
    let f = match ce.methods.get(&mname.as_bytes().to_ascii_lowercase()[..]) {
        Some(f) => f.clone(),
        None => return cb.clone(),
    };
    let first = if f.flags & crate::func::acc::STATIC != 0 {
        Zval::Str(ce.name.clone())
    } else {
        match cb.deref() {
            Zval::Arr(a) => match a.get_int(0).map(|v| v.deref()) {
                Some(Zval::Obj(o)) => Zval::Obj(o),
                _ => Zval::Str(ce.name.clone()),
            },
            _ => Zval::Str(ce.name.clone()),
        }
    };
    Zval::arr(ZArray::from_list(vec![first, Zval::Str(f.name.clone())]))
}

fn spl_autoload_unregister(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 0);
    if matches!(cb.deref(), Zval::Str(s) if s.as_bytes().eq_ignore_ascii_case(b"spl_autoload_call"))
    {
        vm.error(crate::vm::E::DEPRECATED,
            "spl_autoload_unregister(): Using spl_autoload_call() as a callback for spl_autoload_unregister() is deprecated, to remove all registered autoloaders, call spl_autoload_unregister() for all values returned from spl_autoload_functions()".to_string());
        vm.autoloaders.clear();
        return Zval::Bool(true);
    }
    let before = vm.autoloaders.len();
    let want = canonical_autoloader(vm, &cb);
    let old = std::mem::take(&mut vm.autoloaders);
    vm.autoloaders = old
        .into_iter()
        .filter(|x| !crate::vm::ops::is_identical(vm, x, &want))
        .collect();
    Zval::Bool(vm.autoloaders.len() != before)
}

fn spl_autoload_functions(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::arr(ZArray::from_list(vm.autoloaders.clone()))
}

fn spl_autoload_call(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    vm.find_class(&n);
    Zval::Null
}

/// `spl_autoload`: try `<lc_name><ext>` for each comma-separated extension
/// through include_path, stopping once the class exists.
fn spl_autoload(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(name) = vm.to_zstr(&arg(a, 0)) else {
        return Zval::Null;
    };
    let exts = match arg(a, 1) {
        Zval::Str(s) if has_arg(a, 1) => s,
        _ => vm
            .autoload_extensions
            .clone()
            .unwrap_or_else(|| ZStr::from(".inc,.php")),
    };
    let mut lc = name.as_bytes();
    if lc.first() == Some(&b'\\') {
        lc = &lc[1..];
    }
    let lc = lc.to_ascii_lowercase();
    let fi = vm.frames.len().saturating_sub(1);
    for ext in exts.as_bytes().split(|&c| c == b',') {
        let mut file = lc.clone();
        file.extend_from_slice(ext);
        if vm.autoload_file(fi, &file, &lc) || vm.exception.is_some() {
            break;
        }
    }
    Zval::Null
}

fn spl_autoload_extensions(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = arg(a, 0) {
        if has_arg(a, 0) {
            vm.autoload_extensions = Some(s.clone());
        }
    }
    Zval::Str(
        vm.autoload_extensions
            .clone()
            .unwrap_or_else(|| ZStr::from(".inc,.php")),
    )
}

fn spl_classes(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    const NAMES: &[&str] = &[
        "AppendIterator",
        "ArrayIterator",
        "ArrayObject",
        "BadFunctionCallException",
        "BadMethodCallException",
        "CachingIterator",
        "CallbackFilterIterator",
        "DirectoryIterator",
        "DomainException",
        "EmptyIterator",
        "FilesystemIterator",
        "FilterIterator",
        "GlobIterator",
        "InfiniteIterator",
        "InvalidArgumentException",
        "IteratorIterator",
        "LengthException",
        "LimitIterator",
        "LogicException",
        "MultipleIterator",
        "NoRewindIterator",
        "OuterIterator",
        "OutOfBoundsException",
        "OutOfRangeException",
        "OverflowException",
        "ParentIterator",
        "RangeException",
        "RecursiveArrayIterator",
        "RecursiveCachingIterator",
        "RecursiveCallbackFilterIterator",
        "RecursiveDirectoryIterator",
        "RecursiveFilterIterator",
        "RecursiveIterator",
        "RecursiveIteratorIterator",
        "RecursiveRegexIterator",
        "RecursiveTreeIterator",
        "RegexIterator",
        "RuntimeException",
        "SeekableIterator",
        "SplDoublyLinkedList",
        "SplFileInfo",
        "SplFileObject",
        "SplFixedArray",
        "SplHeap",
        "SplMinHeap",
        "SplMaxHeap",
        "SplObjectStorage",
        "SplObserver",
        "SplPriorityQueue",
        "SplQueue",
        "SplStack",
        "SplSubject",
        "SplTempFileObject",
        "UnderflowException",
        "UnexpectedValueException",
    ];
    let mut out = ZArray::new();
    for n in NAMES {
        let s = ZStr::from(*n);
        out.set(Key::Str(s.clone()), Zval::Str(s));
    }
    let _ = vm;
    Zval::arr(out)
}

fn iterator_to_array(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let preserve = !has_arg(a, 1) || crate::vm::ops::truthy(&arg(a, 1));
    match arg(a, 0) {
        Zval::Arr(arr) => {
            if preserve {
                Zval::Arr(arr)
            } else {
                Zval::arr(arr.values().cloned().collect())
            }
        }
        Zval::Obj(o) => {
            let mut out = ZArray::new();
            let mut bad = false;
            vm.iterate_object(&o, &mut |vm, k, v| {
                if preserve {
                    match k {
                        Zval::Long(_)
                        | Zval::Str(_)
                        | Zval::Null
                        | Zval::Bool(_)
                        | Zval::Double(_) => {
                            // zend_symtable_update: the key goes through
                            // zval_get_long / the null-offset deprecation
                            match vm.dim_to_key(&k, crate::vm::execute::DimCtx::Write) {
                                Some(key) => {
                                    out.set(key, v);
                                }
                                None => {
                                    bad = true;
                                    return false;
                                }
                            }
                        }
                        other => {
                            vm.type_error(format!(
                                "Cannot access offset of type {} on array",
                                other.value_name()
                            ));
                            bad = true;
                            return false;
                        }
                    }
                } else {
                    out.push(v);
                }
                true
            });
            if bad || vm.exception.is_some() {
                return Zval::Null;
            }
            Zval::arr(out)
        }
        _ => Zval::Null,
    }
}

fn iterator_count(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    match arg(a, 0) {
        Zval::Arr(arr) => Zval::Long(arr.len() as i64),
        Zval::Obj(o) => {
            let mut n = 0;
            vm.iterate_object(&o, &mut |_, _, _| {
                n += 1;
                true
            });
            if vm.exception.is_some() {
                return Zval::Null;
            }
            Zval::Long(n)
        }
        _ => Zval::Null,
    }
}

fn iterator_apply(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(a, 0) else {
        return Zval::Null;
    };
    let cb = arg(a, 1);
    let cargs: Vec<Zval> = match arg(a, 2) {
        Zval::Arr(x) => x.values().cloned().collect(),
        _ => Vec::new(),
    };
    let mut n = 0;
    vm.iterate_object(&o, &mut |vm, _, _| {
        n += 1;
        match vm.call_value(&cb, cargs.clone()) {
            Some(r) => crate::vm::ops::truthy(&r),
            None => false,
        }
    });
    Zval::Long(n)
}

fn class_alias(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let orig = vm.zval_to_bytes_silent(&arg(a, 0));
    let alias = vm.zval_to_bytes_silent(&arg(a, 1));
    let autoload = !has_arg(a, 2) || crate::vm::ops::truthy(&arg(a, 2));
    let ce = if autoload {
        vm.find_class(&orig)
    } else {
        vm.find_class_noload(&orig)
    };
    let Some(ce) = ce else {
        vm.warn(format!(
            "Class \"{}\" not found",
            String::from_utf8_lossy(&orig)
        ));
        return Zval::Bool(false);
    };
    if ce.is_internal() {
        vm.arg_value_error(
            1,
            "must be a user-defined class name, internal class name given",
        );
        return Zval::Null;
    }
    let lc = ZStr::new(alias.to_ascii_lowercase());
    if vm.classes.contains_key(&lc) || crate::builtins::classes::is_builtin_class(&lc) {
        vm.warn(format!(
            "Cannot declare class {}, because the name is already in use",
            String::from_utf8_lossy(&alias)
        ));
        return Zval::Bool(false);
    }
    vm.classes.insert(lc.clone(), ce);
    vm.class_order.push(lc);
    Zval::Bool(true)
}

fn get_object_vars_dummy(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

/// Unmangle helper used by other modules.
pub fn prop_display_name(k: &[u8]) -> &[u8] {
    unmangle(k).1
}

pub fn obj_class(o: &ZObj) -> Rc<ClassEntry> {
    o.ce().clone()
}

/// `clone(object $object, array $withProperties = [])` (PHP 8.5).
fn clone_fn(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let with = match arg(args, 1) {
        Zval::Arr(a) => a,
        _ => Rc::new(ZArray::new()),
    };
    // zend_get_executed_scope: the calling user frame
    let caller = vm.frames.len().checked_sub(2);
    let scope = caller.and_then(|i| vm.frames[i].scope.clone());
    let strict = caller.is_some_and(|i| vm.frames[i].oa.as_ref().is_some_and(|o| o.strict_types));
    let Some(n) = vm.clone_object_scoped(&o, scope.as_ref()) else {
        return Zval::Null;
    };
    if with.len() > 0 {
        // readonly properties are reinitializable once more
        super::classes::enter_clone(vm, &n);
        for (k, v) in with.iter() {
            let v = match v {
                Zval::Ref(r) if r.refcount() == 1 => r.get(),
                Zval::Ref(_) => {
                    vm.plain_error(
                        "Cannot assign by reference when cloning with updated properties",
                    );
                    break;
                }
                v => v.clone(),
            };
            let name = match k {
                Key::Int(i) => ZStr::from(i.to_string()),
                Key::Str(s) => s.clone(),
            };
            vm.write_property_scoped(&n, &name, v, scope.as_ref(), strict);
            if vm.exception.is_some() {
                break;
            }
        }
        super::classes::leave_clone(vm, &n);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Obj(n)
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("clone", clone_fn),
    ("get_class", get_class),
    ("get_parent_class", get_parent_class),
    ("get_called_class", get_called_class),
    ("get_object_vars", get_object_vars),
    ("get_mangled_object_vars", get_mangled_object_vars),
    ("get_class_vars", get_class_vars),
    ("get_class_methods", get_class_methods),
    ("method_exists", method_exists),
    ("property_exists", property_exists),
    ("class_exists", class_exists),
    ("interface_exists", interface_exists),
    ("trait_exists", trait_exists),
    ("enum_exists", enum_exists),
    ("is_a", is_a),
    ("is_subclass_of", is_subclass_of),
    ("get_declared_classes", get_declared_classes),
    ("get_declared_interfaces", get_declared_interfaces),
    ("get_declared_traits", get_declared_traits),
    ("class_implements", class_implements),
    ("class_parents", class_parents),
    ("class_uses", class_uses),
    ("spl_object_id", spl_object_id),
    ("spl_object_hash", spl_object_hash),
    ("spl_autoload_register", spl_autoload_register),
    ("spl_autoload_unregister", spl_autoload_unregister),
    ("spl_autoload_functions", spl_autoload_functions),
    ("spl_autoload_call", spl_autoload_call),
    ("spl_autoload", spl_autoload),
    ("spl_autoload_extensions", spl_autoload_extensions),
    ("spl_classes", spl_classes),
    ("iterator_to_array", iterator_to_array),
    ("iterator_count", iterator_count),
    ("iterator_apply", iterator_apply),
    ("class_alias", class_alias),
];

#[allow(dead_code)]
fn _u() -> BuiltinFn {
    get_object_vars_dummy
}
