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

// ---- zend_attributes.c ---------------------------------------------------------------------

fn set_prop(o: &ZObj, i: usize, v: Zval) {
    if let Some(slot) = o.props.borrow_mut().get_mut(i) {
        *slot = v;
    }
}

/// `Attribute::__construct`: `$flags` defaults to `Attribute::TARGET_ALL`.
fn attribute_ctor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let flags = match args.first().map(|v| v.deref()) {
        None => 127,
        Some(Zval::Long(l)) => l,
        Some(Zval::Undef) => 127,
        Some(v) => {
            vm.type_error(format!(
                "Attribute::__construct(): Argument #1 ($flags) must be of type int, {} given",
                v.value_name()
            ));
            return Zval::Null;
        }
    };
    if let Some(o) = vm.this() {
        set_prop(&o, 0, Zval::Long(flags));
    }
    Zval::Null
}

/// `Deprecated::__construct(?string $message = null, ?string $since = null)`.
fn deprecated_ctor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    for i in 0..2 {
        let v = match args.get(i).map(|v| v.deref()) {
            Some(Zval::Str(s)) => Zval::Str(s),
            _ => Zval::Null,
        };
        set_prop(&o, i, v);
    }
    Zval::Null
}

/// `NoDiscard::__construct(?string $message = null)`.
fn nodiscard_ctor(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let v = match args.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => Zval::Str(s),
        _ => Zval::Null,
    };
    set_prop(&o, 0, v);
    Zval::Null
}

/// `ReturnTypeWillChange`/`AllowDynamicProperties`/`SensitiveParameter`/`Override`
/// take no parameters and store nothing.
fn noop_attr_ctor(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Null
}

pub static ATTRIBUTE: BuiltinClass =
    BuiltinClass::new("attribute", &[("__construct", attribute_ctor)]);
pub static RETURN_TYPE_WILL_CHANGE: BuiltinClass =
    BuiltinClass::new("returntypewillchange", &[("__construct", noop_attr_ctor)]);
pub static ALLOW_DYNAMIC_PROPERTIES: BuiltinClass =
    BuiltinClass::new("allowdynamicproperties", &[("__construct", noop_attr_ctor)]);
pub static SENSITIVE_PARAMETER: BuiltinClass =
    BuiltinClass::new("sensitiveparameter", &[("__construct", noop_attr_ctor)]);
pub static OVERRIDE: BuiltinClass =
    BuiltinClass::new("override", &[("__construct", noop_attr_ctor)]);
pub static DEPRECATED: BuiltinClass =
    BuiltinClass::new("deprecated", &[("__construct", deprecated_ctor)]);
pub static NODISCARD: BuiltinClass =
    BuiltinClass::new("nodiscard", &[("__construct", nodiscard_ctor)]);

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
    Zval::arr(vm.object_to_array(&o, false))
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
    // `properties_info` order: the class's own properties first, then inherited
    for info in ce.props.values() {
        if !vm.prop_visible(info, &ce, scope.as_ref()) {
            continue;
        }
        // uninitialized typed properties come back as NULL
        let v = if info.is_static() {
            ce.statics[info.slot as usize].borrow().deref()
        } else {
            defaults[info.slot as usize].clone()
        };
        out.set(
            Key::Str(info.name.clone()),
            if v.is_undef() { Zval::Null } else { v },
        );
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
    // an ancestor's private property is not visible (`properties_info` lookup)
    if ce
        .props
        .get(p.as_slice())
        .is_some_and(|i| i.flags & crate::func::acc::PRIVATE == 0 || i.ce == ce.id)
    {
        return Zval::Bool(true);
    }
    if let Some(o) = obj {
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
            vm.type_error(format!("class_implements(): Argument #1 ($object_or_class) must be of type object|string, {} given", other.value_name()));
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
        // default spl_autoload: not supported (no include_path class loading)
        return Zval::Bool(true);
    }
    let cb = arg(a, 0);
    if !vm.is_callable(&cb, None) {
        vm.type_error(format!(
            "spl_autoload_register(): Argument #1 ($callback) must be a valid callback or null, {}",
            match &cb {
                Zval::Str(s) => format!(
                    "function \"{}\" not found or invalid function name",
                    s.to_string_lossy()
                ),
                _ => "no array or string given".to_string(),
            }
        ));
        return Zval::Null;
    }
    let prepend = has_arg(a, 2) && crate::vm::ops::truthy(&arg(a, 2));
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

fn spl_autoload_unregister(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 0);
    let before = vm.autoloaders.len();
    let old = std::mem::take(&mut vm.autoloaders);
    vm.autoloaders = old
        .into_iter()
        .filter(|x| !crate::vm::ops::is_identical(vm, x, &cb))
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
                        Zval::Long(i) => {
                            out.set(Key::Int(i), v);
                        }
                        Zval::Str(s) => {
                            out.set(Key::from_zstr(&s), v);
                        }
                        Zval::Null => {
                            out.set(Key::Str(ZStr::empty()), v);
                        }
                        Zval::Bool(b) => {
                            out.set(Key::Int(b as i64), v);
                        }
                        Zval::Double(d) => {
                            out.set(Key::Int(d as i64), v);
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
    ("iterator_to_array", iterator_to_array),
    ("iterator_count", iterator_count),
    ("iterator_apply", iterator_apply),
    ("class_alias", class_alias),
];

#[allow(dead_code)]
fn _u() -> BuiltinFn {
    get_object_vars_dummy
}
