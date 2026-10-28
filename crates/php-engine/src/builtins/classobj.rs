//! Class/object functions (Zend builtins, SPL helpers).

use std::rc::{Rc, Weak};

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::func::{BuiltinFn, acc};
use crate::object::{Extra, ZObj};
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

// ---- Zend/zend_weakrefs.c -------------------------------------------------------------------

/// A `Weak<ZObject>` in the object's native slot; `get()` upgrades it.
struct WeakRefData(Weak<crate::object::ZObject>);

fn weakref_create(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(args, 0).deref() else {
        return Zval::Null;
    };
    let weak = o.downgrade();
    let Some(ce) = vm.find_class(b"WeakReference") else {
        return Zval::Null;
    };
    let r = vm.instantiate_raw(&ce);
    let _ = r.native::<WeakRefData, ()>(|d| d.0 = weak);
    Zval::Obj(r)
}

fn weakref_get(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let Some(w) =
        o.native::<WeakRefData, Option<Weak<crate::object::ZObject>>>(|d| Some(d.0.clone()))
    else {
        return Zval::Null;
    };
    let Some(w) = w else { return Zval::Null };
    match w.upgrade() {
        Some(rc) => Zval::Obj(crate::object::ZObj::from_rc(rc)),
        None => Zval::Null,
    }
}

pub static WEAK_REFERENCE: BuiltinClass = BuiltinClass {
    name: "weakreference",
    methods: &[
        ("create", weakref_create),
        ("get", weakref_get),
        ("__construct", weakref_ctor),
    ],
    create: Some(|_, _| Extra::Native(Box::new(WeakRefData(Weak::new())))),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

fn weakref_ctor(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    // zend_weakrefs.c: weakref_constructor
    vm.plain_error(
        "Direct instantiation of WeakReference is not allowed, use WeakReference::create instead",
    );
    Zval::Null
}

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
    // DateInterval/DatePeriod install a `get_properties` handler that appends
    // their native fields to the standard table
    if let Some(a) = crate::builtins::datetime::object_vars_props(vm, &o) {
        for (k, v) in a.iter() {
            if out.get(k).is_none() {
                out.set(k.clone(), v.clone());
            }
        }
    }
    Zval::arr(out)
}

fn get_mangled_object_vars(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    // `zend_get_properties_no_lazy_init` uses the std properties table, not
    // `get_properties_for` (which is what an array cast goes through), and
    // `zend_proptable_to_symtable` turns a numeric name into an int key.
    let props = vm.object_std_props(&o, false);
    let mut out = ZArray::with_capacity(props.len());
    for (k, v) in props.iter() {
        let k = match k {
            Key::Str(s) => Key::from_zstr(s),
            k => k.clone(),
        };
        out.set(k, v.clone());
    }
    Zval::arr(out)
}

fn get_class_vars(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let ce = match arg(args, 0).deref() {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => match vm.find_class(&s) {
            Some(c) => c,
            None => {
                // Z_PARAM_CLASS
                vm.type_error(format!(
                    "get_class_vars(): Argument #1 ($class) must be a valid class name, {} given",
                    s.to_string_lossy()
                ));
                return Zval::Null;
            }
        },
        other => {
            vm.type_error(format!(
                "get_class_vars(): Argument #1 ($class) must be a valid class name, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    vm.init_class_defaults(&ce);
    vm.init_statics(&ce);
    let scope = caller_scope(vm);
    let mut out = ZArray::new();
    let defaults = ce.defaults.borrow().clone();
    // `add_class_vars` runs twice: non-static properties, then statics. Within
    // each pass `properties_info` order is the class's own properties first,
    // then inherited ones.
    for statics in [false, true] {
        for info in ce.props.values() {
            if info.is_static() != statics
                || info.is_virtual()
                || !vm.prop_visible(info, &ce, scope.as_ref())
            {
                continue;
            }
            // uninitialized typed properties come back as NULL
            let v = if statics {
                ce.statics[info.slot as usize].borrow().deref()
            } else {
                defaults[info.slot as usize].clone()
            };
            out.set(
                Key::Str(info.name.clone()),
                if v.is_undef() { Zval::Null } else { v },
            );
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
    // an ancestor's private property is not visible (`properties_info` lookup)
    if ce
        .props
        .get(p.as_slice())
        .is_some_and(|i| i.flags & crate::func::acc::PRIVATE == 0 || i.ce == ce.id)
    {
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

/// One entry of `spl_autoload_functions` (`autoload_func_info`): the handler
/// is resolved when it is registered, at the scope of the registering user
/// code, so a later autoload calls the same function even if that scope is
/// gone (`zend_is_callable_ex` uses the first parent user frame).
#[derive(Clone)]
pub struct Autoloader {
    pub func: Rc<crate::func::Func>,
    pub this: Option<ZObj>,
    pub called_scope: Option<Rc<ClassEntry>>,
    pub closure: Option<ZObj>,
    /// the `__call` trampoline's original method name
    pub magic_name: Option<ZStr>,
    /// what `spl_autoload_functions` reports
    pub display: Zval,
}

impl Autoloader {
    /// `autoload_func_info_equals`: two trampolines compare by name.
    fn equals(&self, other: &Autoloader) -> bool {
        let obj = match (&self.this, &other.this) {
            (Some(a), Some(b)) => a.handle() == b.handle(),
            (None, None) => true,
            _ => false,
        };
        let closure = match (&self.closure, &other.closure) {
            (Some(a), Some(b)) => a.handle() == b.handle(),
            (None, None) => true,
            _ => false,
        };
        if !obj
            || !closure
            || self.called_scope.as_ref().map(|c| c.id) != other.called_scope.as_ref().map(|c| c.id)
        {
            return false;
        }
        match (&self.magic_name, &other.magic_name) {
            (Some(a), Some(b)) => a == b,
            (None, None) => Rc::ptr_eq(&self.func, &other.func),
            _ => false,
        }
    }
}

/// Resolve a callable into the handler to register. The `?callable` ZPP check
/// already ran at the registering scope, so this only picks the same target.
fn resolve_autoloader(vm: &mut Vm, cb: &Zval) -> Option<Autoloader> {
    let fi = vm.user_frame_idx()?;
    // "self"/"parent"/"static" resolve at the registering scope; the ZPP
    // check suppresses the deprecation, so this conversion reports it
    let call = match cb.deref() {
        Zval::Arr(a) => match (
            a.get_int(0).map(|v| v.deref()),
            a.get_int(1).map(|v| v.deref()),
        ) {
            (Some(Zval::Str(c)), Some(Zval::Str(m))) => {
                let ce = vm.callable_class_ex(&c, false)?;
                vm.static_call_for(fi, &ce, &m, None)?
            }
            _ => vm.callable_to_call(fi, cb, false)?,
        },
        _ => vm.callable_to_call(fi, cb, false)?,
    };
    let display = match cb.deref() {
        Zval::Obj(o) => Zval::Obj(o.clone()),
        _ => {
            let name = call
                .magic_name
                .clone()
                .unwrap_or_else(|| call.func.name.clone());
            match call.func.scope {
                Some(_) => {
                    let first = match (&call.this, &call.called_scope) {
                        (Some(o), _) => Zval::Obj(o.clone()),
                        (None, Some(c)) => Zval::Str(c.name.clone()),
                        _ => Zval::Str(
                            crate::class::class_by_id(call.func.scope.unwrap())
                                .name
                                .clone(),
                        ),
                    };
                    Zval::arr(ZArray::from_list(vec![first, Zval::Str(name)]))
                }
                None => Zval::Str(name),
            }
        }
    };
    Some(Autoloader {
        func: call.func,
        this: call.this,
        called_scope: call.called_scope,
        closure: call.closure,
        magic_name: call.magic_name,
        display,
    })
}

fn spl_autoload_register(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if !has_arg(a, 0) || arg(a, 0).is_null() {
        // the default `spl_autoload` loader
        let Some(func) = vm.find_function(b"spl_autoload") else {
            return Zval::Bool(true);
        };
        let l = Autoloader {
            display: Zval::Str(func.name.clone()),
            func,
            this: None,
            called_scope: None,
            closure: None,
            magic_name: None,
        };
        if !vm.autoloaders.iter().any(|x| x.equals(&l)) {
            vm.autoloaders.push(l);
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
    let Some(l) = resolve_autoloader(vm, &cb) else {
        return Zval::Null;
    };
    // duplicates are ignored
    if !vm.autoloaders.iter().any(|x| x.equals(&l)) {
        if prepend {
            vm.autoloaders.insert(0, l);
        } else {
            vm.autoloaders.push(l);
        }
    }
    Zval::Bool(true)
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
    let Some(want) = resolve_autoloader(vm, &cb) else {
        return Zval::Bool(false);
    };
    vm.autoloaders.retain(|x| !x.equals(&want));
    Zval::Bool(vm.autoloaders.len() != before)
}

fn spl_autoload_functions(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::arr(ZArray::from_list(
        vm.autoloaders.iter().map(|l| l.display.clone()).collect(),
    ))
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
