//! Native reflection support (`ext/reflection/php_reflection.c`).

use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::{ClassConst, ClassEntry, PropInfo};
use crate::func::{AttrDecl, Func, FuncBody, acc};
use crate::object::{Extra, ZObj};
use crate::types::{TypeClass, TypeDecl, mask};
use crate::vm::{Call, Vm};
use crate::zval::{ZStr, Zval};

/// `ZEND_ACC_PPP_SET_MASK`
const PPP_SET_MASK: u32 = acc::PUBLIC_SET | acc::PROTECTED_SET | acc::PRIVATE_SET;

#[derive(Default)]
struct Data {
    class: Option<Rc<ClassEntry>>,
    func: Option<Rc<Func>>,
    param: Option<usize>,
    prop: Option<Rc<PropInfo>>,
    /// class constant reflection target
    k: Option<(Rc<ClassEntry>, Rc<ClassConst>)>,
    attr: Option<(ZStr, Rc<ZArray>)>,
    /// `intern->obj`: the closure instance being reflected
    obj: Option<ZObj>,
    /// `intern->ce`: the class a reflected method was looked up on
    lookup: Option<Rc<ClassEntry>>,
    /// `ReflectionType` target
    ty: Option<TypeDecl>,
    /// `legacy_behavior` of `reflection_type_factory`
    legacy: bool,
    /// `ReflectionExtension` target module name
    ext: Option<&'static str>,
    /// `ReflectionConstant` target: declared name
    gconst: Option<ZStr>,
}

fn create(_: &mut Vm, _: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(Data::default()))
}
fn this(vm: &Vm) -> ZObj {
    vm.this().expect("reflection method without $this")
}
fn data<T>(o: &ZObj, f: impl FnOnce(&mut Data) -> T) -> T {
    o.native(f).expect("reflection object missing native data")
}
fn get_class(o: &ZObj) -> Option<Rc<ClassEntry>> {
    data(o, |d| d.class.clone())
}
fn get_func(o: &ZObj) -> Option<Rc<Func>> {
    data(o, |d| d.func.clone())
}
fn get_param(o: &ZObj) -> Option<usize> {
    data(o, |d| d.param)
}
fn get_prop(o: &ZObj) -> Option<Rc<PropInfo>> {
    data(o, |d| d.prop.clone())
}
fn empty() -> Zval {
    Zval::arr(ZArray::new())
}
fn str_arg(v: Zval) -> Option<ZStr> {
    if let Zval::Str(s) = v { Some(s) } else { None }
}
/// `reflection_prop_name()` / `reflection_prop_class()`: the first two
/// declared slots of every reflection object.
fn set_slot(o: &ZObj, i: usize, v: Zval) {
    let mut p = o.props.borrow_mut();
    if i < p.len() {
        p[i] = v;
    }
}
fn set_ident(o: &ZObj, name: ZStr, class: Option<ZStr>) {
    set_slot(o, 0, Zval::Str(name));
    if let Some(c) = class {
        set_slot(o, 1, Zval::Str(c));
    }
}
fn method(ce: &ClassEntry, name: &[u8]) -> Option<Rc<Func>> {
    ce.methods
        .get(&ZStr::from_slice(name).to_ascii_lowercase())
        .cloned()
}
/// `zend_get_closure_invoke_method`: an internal `__invoke` carrying the
/// closure's own signatures. Not an entry in `Closure`'s method table.
fn closure_invoke_func(o: &ZObj) -> Option<Rc<Func>> {
    let f = Vm::closure_data(o, |d| d.func.clone())?;
    let ce = o.ce().clone();
    let mut inv = (*f).clone();
    inv.name = ZStr::from_slice(b"__invoke");
    inv.scope = Some(ce.id);
    inv.flags =
        acc::PUBLIC | (f.flags & (acc::RETURN_REFERENCE | acc::VARIADIC | acc::HAS_RETURN_TYPE));
    inv.body = FuncBody::Builtin(super::funcs::closure_invoke);
    Some(Rc::new(inv))
}
/// `ce->get_method()`, including the closure `__invoke` trampoline.
fn lookup_method(ce: &Rc<ClassEntry>, name: &[u8], obj: Option<&ZObj>) -> Option<Rc<Func>> {
    if let Some(f) = method(ce, name) {
        return Some(f);
    }
    if ce.lcname.as_bytes() == b"closure" && name.eq_ignore_ascii_case(b"__invoke") {
        return obj.and_then(closure_invoke_func);
    }
    None
}
fn reflection_object(vm: &mut Vm, name: &[u8]) -> Option<ZObj> {
    vm.find_class(name).and_then(|ce| vm.instantiate(&ce))
}
/// `zend_reflection_class_factory`: enum classes get `ReflectionEnum`.
fn class_object(vm: &mut Vm, ce: Rc<ClassEntry>) -> Zval {
    let rname = if ce.is_enum() {
        b"reflectionenum".as_slice()
    } else {
        b"reflectionclass".as_slice()
    };
    let Some(o) = reflection_object(vm, rname) else {
        return Zval::Null;
    };
    set_slot(&o, 0, Zval::Str(ce.name.clone()));
    data(&o, |d| {
        d.class = Some(ce.clone());
        d.lookup = Some(ce);
    });
    Zval::Obj(o)
}
/// `reflection_method_factory`.
fn method_object(vm: &mut Vm, ce: Rc<ClassEntry>, f: Rc<Func>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionmethod") else {
        return Zval::Null;
    };
    let class = f.scope.map(|s| crate::class::class_by_id(s).name.clone());
    set_ident(&o, f.name.clone(), class);
    data(&o, |d| {
        d.class = Some(ce.clone());
        d.lookup = Some(ce);
        d.func = Some(f);
    });
    Zval::Obj(o)
}
/// `reflection_property_factory`.
fn property_object(vm: &mut Vm, ce: Rc<ClassEntry>, key: ZStr, p: Option<Rc<PropInfo>>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionproperty") else {
        return Zval::Null;
    };
    let class = match &p {
        Some(p) => crate::class::class_by_id(p.ce).name.clone(),
        None => ce.name.clone(),
    };
    set_ident(&o, key, Some(class));
    data(&o, |d| {
        d.class = Some(ce);
        d.prop = p;
    });
    Zval::Obj(o)
}
/// `reflection_parameter_factory`.
fn parameter_object(vm: &mut Vm, f: Rc<Func>, i: usize, object: Option<&ZObj>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionparameter") else {
        return Zval::Null;
    };
    if let Some(p) = f.params.get(i) {
        set_slot(&o, 0, Zval::Str(p.name.clone()));
    }
    data(&o, |d| {
        d.func = Some(f.clone());
        d.param = Some(i);
        d.class = f.scope.map(crate::class::class_by_id);
        d.obj = object.cloned();
    });
    Zval::Obj(o)
}
/// `reflection_type_factory`.
fn type_object(vm: &mut Vm, ty: &TypeDecl, legacy: bool) -> Zval {
    let kind = type_kind(ty);
    let Some(o) = reflection_object(vm, kind) else {
        return Zval::Null;
    };
    let is_mixed = ty.mask & mask::MIXED != 0;
    let only_null = ty.mask == mask::NULL && ty.classes.is_empty();
    data(&o, |d| {
        d.ty = Some(ty.clone());
        d.legacy = legacy && kind == b"reflectionnamedtype" && !is_mixed && !only_null;
    });
    Zval::Obj(o)
}
/// `get_type_kind()`: a single name/mask is a named type, several are a union.
fn type_kind(ty: &TypeDecl) -> &'static [u8] {
    let mut n = 0;
    for c in &ty.classes {
        n += match c {
            TypeClass::Name(_) => 1,
            TypeClass::Inter(_) => 1,
        };
    }
    let m = ty.mask;
    let complex = n > 1
        || (n == 1 && (m & !(mask::NULL | mask::MIXED)) != 0)
        || (m & mask::MIXED == 0 && scalar_parts(m) > 1);
    if ty.classes.iter().any(|c| matches!(c, TypeClass::Inter(_))) && n == 1 && m & !mask::NULL == 0
    {
        return b"reflectionintersectiontype";
    }
    if complex {
        b"reflectionuniontype"
    } else {
        b"reflectionnamedtype"
    }
}
/// Number of distinct builtin type parts in a mask (`MAY_BE_ANY` counts once).
fn scalar_parts(m: u32) -> u32 {
    if m & mask::MIXED != 0 {
        return 1;
    }
    let mut n = 0;
    if m & mask::ITERABLE != 0 {
        n += 1;
    }
    if m & mask::STATIC != 0 {
        n += 1;
    }
    if m & mask::CALLABLE != 0 {
        n += 1;
    }
    if m & mask::RESOURCE != 0 {
        n += 1;
    }
    if m & mask::OBJECT != 0 {
        n += 1;
    }
    if m & mask::ARRAY != 0 {
        n += 1;
    }
    if m & mask::STRING != 0 {
        n += 1;
    }
    if m & mask::LONG != 0 {
        n += 1;
    }
    if m & mask::DOUBLE != 0 {
        n += 1;
    }
    if m & mask::BOOL == mask::BOOL {
        n += 1;
    } else if m & mask::FALSE != 0 {
        n += 1;
    } else if m & mask::TRUE != 0 {
        n += 1;
    }
    if m & mask::VOID != 0 {
        n += 1;
    }
    if m & mask::NEVER != 0 {
        n += 1;
    }
    n
}
fn named_type(vm: &mut Vm, ty: &TypeDecl) -> Zval {
    type_object(vm, ty, false)
}
fn attrs(vm: &mut Vm, xs: &[AttrDecl]) -> Zval {
    let mut out = ZArray::new();
    for a in xs {
        let Some(o) = reflection_object(vm, b"reflectionattribute") else {
            continue;
        };
        let mut args = ZArray::new();
        for (i, (name, expr)) in a.args.iter().enumerate() {
            let Some(value) = vm.eval_const_expr(expr, None, None) else {
                return Zval::Null;
            };
            args.set(
                name.as_ref()
                    .map(|n| Key::Str(n.clone()))
                    .unwrap_or(Key::Int(i as i64)),
                value,
            );
        }
        data(&o, |d| d.attr = Some((a.name.clone(), Rc::new(args))));
        out.push(Zval::Obj(o));
    }
    Zval::arr(out)
}

fn rc_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => o.class_name().clone(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type object|string");
            return Zval::Null;
        }
    };
    match vm.find_class(&name) {
        Some(ce) => {
            set_slot(&this(vm), 0, Zval::Str(ce.name.clone()));
            data(&this(vm), |d| {
                d.class = Some(ce.clone());
                d.lookup = Some(ce);
            });
        }
        None => vm.throw_error(
            "ReflectionException",
            format!("Class \"{}\" does not exist", name.to_string_lossy()),
        ),
    }
    Zval::Null
}
fn rc_get_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_class(&this(vm))
        .map(|ce| Zval::Str(ce.name.clone()))
        .unwrap_or(Zval::Null)
}
fn rc_has_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    Zval::Bool(lookup_method(&ce, &name, obj.as_ref()).is_some())
}
fn rc_has_property(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let found = get_class(&this(vm)).is_some_and(|ce| {
        str_arg(arg(args, 0)).is_some_and(|n| visible_prop(&ce, n.as_bytes()).is_some())
    });
    Zval::Bool(found)
}
fn visible_prop(ce: &Rc<ClassEntry>, name: &[u8]) -> Option<Rc<PropInfo>> {
    ce.props
        .get(name)
        .filter(|p| p.flags & acc::PRIVATE == 0 || p.ce == ce.id)
        .cloned()
}
fn rc_has_constant(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let found = get_class(&this(vm)).is_some_and(|ce| {
        str_arg(arg(args, 0)).is_some_and(|n| ce.consts.contains_key(n.as_bytes()))
    });
    Zval::Bool(found)
}
fn rc_get_method(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    match lookup_method(&ce, &name, obj.as_ref()) {
        Some(f) => method_object(vm, ce, f),
        None => {
            vm.throw_error(
                "ReflectionException",
                format!(
                    "Method {}::{}() does not exist",
                    ce.name.to_string_lossy(),
                    name.to_string_lossy()
                ),
            );
            Zval::Null
        }
    }
}
/// `_addmethod` filter test.
fn method_matches(f: &Func, filter: u32) -> bool {
    f.flags & filter != 0
}
fn rc_get_methods(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let filter = match arg(args, 0) {
        Zval::Null => acc::PPP_MASK | acc::ABSTRACT | acc::FINAL | acc::STATIC,
        Zval::Long(l) => l as u32,
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ?int");
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    for f in ce.methods.values() {
        if f.flags & acc::PRIVATE != 0 && f.scope != Some(ce.id) {
            continue;
        }
        if method_matches(f, filter) {
            out.push(method_object(vm, ce.clone(), f.clone()));
        }
    }
    let obj = data(&this(vm), |d| d.obj.clone());
    if ce.lcname.as_bytes() == b"closure"
        && let Some(c) = obj.as_ref()
        && let Some(inv) = closure_invoke_func(c)
        && method_matches(&inv, filter)
    {
        out.push(method_object(vm, ce, inv));
    }
    Zval::arr(out)
}
fn rc_new_instance(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if let Some(f) = ce.magic.ctor.clone() {
        let _ = vm.call_method_func(o.clone(), f, args.to_vec());
    }
    Zval::Obj(o)
}
fn rc_new_instance_args(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let rest: Vec<Zval> = match arg(args, 0) {
        Zval::Arr(a) => a.values().map(|v| v.deref()).collect(),
        Zval::Null => Vec::new(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type array");
            return Zval::Null;
        }
    };
    let mut a = args.to_vec();
    a[0] = Zval::Null;
    let _ = &mut a;
    rc_new_instance(vm, &mut rest.into_iter().collect::<Vec<_>>())
}
fn rc_new_instance_without_constructor(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    if ce.is_abstract() || ce.is_interface() || ce.is_trait() || ce.is_enum() {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Cannot instantiate {} {}",
                if ce.is_interface() {
                    "interface"
                } else if ce.is_trait() {
                    "trait"
                } else {
                    "abstract class"
                },
                ce.name.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
    Zval::Obj(vm.instantiate_raw(&ce))
}
fn rc_get_constants(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for (name, _) in constants_of(&ce) {
        if let Some(value) = vm.class_constant_scoped(&ce, &name, None, true) {
            out.set(Key::Str(name), value);
        }
    }
    Zval::arr(out)
}
/// Class constants in child-first declaration order (`getReflectionConstants`).
fn constants_of(ce: &Rc<ClassEntry>) -> Vec<(ZStr, Rc<ClassConst>)> {
    let mut out = Vec::new();
    let mut current = Some(ce.clone());
    while let Some(c) = current {
        for (name, k) in &c.consts {
            if k.ce == c.id && !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), k.clone()));
            }
        }
        current = c.parent.clone();
    }
    out
}
fn constant_object(vm: &mut Vm, ce: Rc<ClassEntry>, name: ZStr, k: Rc<ClassConst>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionclassconstant") else {
        return Zval::Null;
    };
    set_ident(&o, name, Some(ce.name.clone()));
    data(&o, |d| d.k = Some((ce, k)));
    Zval::Obj(o)
}
fn rc_get_reflection_constants(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for (name, k) in constants_of(&ce) {
        out.push(constant_object(vm, ce.clone(), name, k));
    }
    Zval::arr(out)
}
fn rc_get_reflection_constant(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Bool(false);
    };
    match ce.consts.get(name.as_bytes()).cloned() {
        Some(k) => constant_object(vm, ce, name, k),
        None => Zval::Bool(false),
    }
}
/// `_addconstant`: skips private constants of ancestors; honours `$filter`.
fn const_matches(ce: &Rc<ClassEntry>, k: &ClassConst, filter: u32) -> bool {
    if k.flags & acc::PRIVATE != 0 && k.ce != ce.id {
        return false;
    }
    k.flags & filter != 0
}
fn rc_get_constant(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    match vm.class_constant_scoped(&ce, &name, None, true) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn k_with<T>(vm: &Vm, f: impl FnOnce(&Rc<ClassEntry>, &Rc<ClassConst>) -> T) -> Option<T> {
    let o = this(vm);
    data(&o, |d| d.k.as_ref().map(|(ce, k)| f(ce, k)))
}
fn rcc_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let cname = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => o.class_name().clone(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type object|string");
            return Zval::Null;
        }
    };
    let Some(name) = str_arg(arg(args, 1)) else {
        vm.arg_error("TypeError", 2, "must be of type string");
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(&cname) else {
        vm.throw_error(
            "ReflectionException",
            format!("Class \"{}\" does not exist", cname.to_string_lossy()),
        );
        return Zval::Null;
    };
    match ce.consts.get(name.as_bytes()).cloned() {
        Some(k) => {
            let o = this(vm);
            set_ident(&o, name, Some(ce.name.clone()));
            data(&o, |d| d.k = Some((ce, k)));
        }
        None => vm.throw_error(
            "ReflectionException",
            format!(
                "Constant {}::{} does not exist",
                cname.to_string_lossy(),
                name.to_string_lossy()
            ),
        ),
    }
    Zval::Null
}
fn rcc_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    k_with(vm, |_, k| Zval::Str(k.name.clone())).unwrap_or(Zval::Null)
}
fn rcc_class(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    k_with(vm, |ce, _| Zval::Str(ce.name.clone())).unwrap_or(Zval::Null)
}
fn rcc_declaring_class(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match k_with(vm, |_, k| k.ce) {
        Some(id) => class_object(vm, crate::class::class_by_id(id)),
        None => Zval::Null,
    }
}
fn rcc_doc(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    k_with(vm, |_, k| {
        k.doc.clone().map(Zval::Str).unwrap_or(Zval::Bool(false))
    })
    .unwrap_or(Zval::Bool(false))
}
fn rcc_vis(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::PPP_MASK == bit).unwrap_or(false))
}
fn rcc_public(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rcc_vis(vm, acc::PUBLIC)
}
fn rcc_private(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rcc_vis(vm, acc::PRIVATE)
}
fn rcc_protected(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rcc_vis(vm, acc::PROTECTED)
}
fn rcc_final(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::FINAL != 0).unwrap_or(false))
}
fn rcc_modifiers(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Long(k_with(vm, |_, k| (k.flags & acc::PPP_MASK) as i64).unwrap_or(0))
}
fn rcc_is_enum_case(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::CASE != 0).unwrap_or(false))
}
fn rcc_get_value(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let (ce, k) = match k_with(vm, |ce, k| (ce.clone(), k.clone())) {
        Some(x) => x,
        None => return Zval::Null,
    };
    if k.flags & acc::PRIVATE != 0 {
        let fi = vm.caller_frame_idx();
        if vm.scope_of(fi).map(|s| s.id) != Some(k.ce) {
            return Zval::Null;
        }
    }
    vm.const_value(&ce, &k).unwrap_or(Zval::Null)
}
fn rcc_get_attributes(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(xs) = k_with(vm, |_, k| k.attrs.clone()) else {
        return empty();
    };
    attrs(vm, &xs)
}

fn rc_get_property(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(mut ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    // `Class::$prop` names the class too (zend_lookup_class → autoload)
    if let Some(p) = crate::vm::calls::find_double_colon(&name) {
        let cname = &name[..p];
        match vm.find_class(cname) {
            Some(c) => ce = c,
            None => {
                vm.throw_error(
                    "ReflectionException",
                    format!(
                        "Class \"{}\" does not exist",
                        String::from_utf8_lossy(cname)
                    ),
                );
                return Zval::Null;
            }
        }
    }
    match visible_prop(&ce, name.as_bytes()) {
        Some(p) => property_object(vm, ce, name, Some(p)),
        None => {
            vm.throw_error(
                "ReflectionException",
                format!(
                    "Property {}::${} does not exist",
                    ce.name.to_string_lossy(),
                    name.to_string_lossy()
                ),
            );
            Zval::Null
        }
    }
}
fn rc_get_properties(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for (name, p) in &ce.props {
        if p.flags & acc::PRIVATE != 0 && p.ce != ce.id {
            continue;
        }
        out.push(property_object(
            vm,
            ce.clone(),
            name.clone(),
            Some(p.clone()),
        ));
    }
    Zval::arr(out)
}
fn rc_is_instantiable(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    Zval::Bool(
        !ce.is_abstract()
            && !ce.is_interface()
            && !ce.is_trait()
            && !ce.is_enum()
            && !ce
                .magic
                .ctor
                .as_ref()
                .is_some_and(|f| f.flags & acc::PRIVATE != 0),
    )
}
fn rc_is_cloneable(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    match &ce.magic.clone {
        Some(c) => Zval::Bool(c.flags & acc::PUBLIC != 0),
        None => Zval::Bool(!ce.builtin.is_some_and(|b| b.no_clone)),
    }
}
fn rc_implements_interface(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => o.class_name().clone(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ReflectionClass|string");
            return Zval::Bool(false);
        }
    };
    match vm.find_class(&name) {
        Some(i) if i.is_interface() => Zval::Bool(ce.instance_of(&i)),
        Some(i) => {
            vm.throw_error(
                "ReflectionException",
                format!("{} is not an interface", i.name.to_string_lossy()),
            );
            Zval::Bool(false)
        }
        None => {
            vm.throw_error(
                "ReflectionException",
                format!("Interface \"{}\" does not exist", name.to_string_lossy()),
            );
            Zval::Bool(false)
        }
    }
}
fn rc_is_subclass_of(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => o.class_name().clone(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ReflectionClass|string");
            return Zval::Bool(false);
        }
    };
    match vm.find_class(&name) {
        Some(p) => Zval::Bool(ce.instance_of(&p)),
        None => {
            vm.throw_error(
                "ReflectionException",
                format!("Class \"{}\" does not exist", name.to_string_lossy()),
            );
            Zval::Bool(false)
        }
    }
}
fn rc_is_instance(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    match arg(args, 0) {
        Zval::Obj(o) => Zval::Bool(o.ce().instance_of(&ce)),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type object");
            Zval::Bool(false)
        }
    }
}
fn rc_get_attributes(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_class(&this(vm)).map_or_else(empty, |ce| attrs(vm, &ce.attrs))
}

fn ro_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        vm.arg_error("TypeError", 1, "must be of type object");
        return Zval::Null;
    };
    let ce = o.ce().clone();
    let me = this(vm);
    set_slot(&me, 0, Zval::Str(ce.name.clone()));
    data(&me, |d| {
        d.class = Some(ce.clone());
        d.lookup = Some(ce);
        d.obj = Some(o);
    });
    Zval::Null
}

/// `instantiate_reflection_method`.
fn rm_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if args.len() == 1 {
        vm.deprecated(
            "Calling ReflectionMethod::__construct() with 1 argument is deprecated, use ReflectionMethod::createFromMethodName() instead",
        );
    }
    let arg1 = arg(args, 0);
    let arg2 = arg(args, 1);
    let (mut cname, mut method_name, orig_obj) = match (&arg1, &arg2) {
        (Zval::Obj(o), _) => {
            let Some(m) = str_arg(arg2) else {
                vm.arg_value_error(
                    2,
                    "cannot be null when argument #1 ($objectOrMethod) is an object",
                );
                return Zval::Null;
            };
            (o.class_name().clone(), m, Some(o.clone()))
        }
        (Zval::Str(s), Zval::Str(m)) => (s.clone(), m.clone(), None),
        (Zval::Str(s), Zval::Null) => {
            let Some(p) = crate::vm::calls::find_double_colon(s) else {
                vm.arg_error("ReflectionException", 1, "must be a valid method name");
                return Zval::Null;
            };
            (
                ZStr::from_slice(&s[..p]),
                ZStr::from_slice(&s[p + 2..]),
                None,
            )
        }
        (Zval::Str(_), _) => {
            vm.arg_error("TypeError", 2, "must be of type ?string");
            return Zval::Null;
        }
        _ => {
            vm.arg_error("TypeError", 1, "must be of type object|string");
            return Zval::Null;
        }
    };
    rm_construct_with(vm, &mut cname, &method_name, orig_obj)
}
fn rm_construct_with(
    vm: &mut Vm,
    cname: &ZStr,
    method_name: &ZStr,
    orig_obj: Option<ZObj>,
) -> Zval {
    let Some(ce) = vm.find_class(cname) else {
        vm.throw_error(
            "ReflectionException",
            format!("Class \"{}\" does not exist", cname.to_string_lossy()),
        );
        return Zval::Null;
    };
    let found = lookup_method(&ce, method_name, orig_obj.as_ref());
    let Some(f) = found else {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Method {}::{}() does not exist",
                ce.name.to_string_lossy(),
                method_name.to_string_lossy()
            ),
        );
        return Zval::Null;
    };
    let o = this(vm);
    let class = f
        .scope
        .map(|s| crate::class::class_by_id(s).name.clone())
        .unwrap_or_else(|| ce.name.clone());
    set_ident(&o, f.name.clone(), Some(class));
    data(&o, |d| {
        d.class = Some(ce.clone());
        d.lookup = Some(ce);
        d.func = Some(f);
        d.obj = orig_obj;
    });
    Zval::Null
}
fn rm_create_from_method_name(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(s) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let Some(p) = crate::vm::calls::find_double_colon(&s) else {
        vm.arg_error("ReflectionException", 1, "must be a valid method name");
        return Zval::Null;
    };
    let cname = ZStr::from_slice(&s[..p]);
    let mname = ZStr::from_slice(&s[p + 2..]);
    rm_construct_with(vm, &cname, &mname, None)
}
fn rm_get_declaring_class(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match get_func(&this(vm)).and_then(|f| f.scope) {
        Some(id) => class_object(vm, crate::class::class_by_id(id)),
        None => Zval::Null,
    }
}
fn fa_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_func(&this(vm))
        .map(|f| Zval::Str(f.name.clone()))
        .unwrap_or(Zval::Null)
}
fn fa_nparams(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Long(get_func(&this(vm)).map_or(0, |f| f.params.len() as i64))
}
fn fa_required(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Long(get_func(&this(vm)).map_or(0, |f| f.required as i64))
}
fn fa_parameters(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return empty();
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    let mut out = ZArray::new();
    for i in 0..f.params.len() {
        out.push(parameter_object(vm, f.clone(), i, obj.as_ref()));
    }
    Zval::arr(out)
}
fn fa_return_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_func(&this(vm))
        .filter(|f| !f.is_tentative_return())
        .and_then(|f| f.ret_type.as_ref().map(|t| named_type(vm, t)))
        .unwrap_or(Zval::Null)
}
fn fa_has_return_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(
        get_func(&this(vm)).is_some_and(|f| f.ret_type.is_some() && !f.is_tentative_return()),
    )
}
fn fa_tentative_return_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_func(&this(vm))
        .filter(|f| f.is_tentative_return())
        .and_then(|f| f.ret_type.as_ref().map(|t| named_type(vm, t)))
        .unwrap_or(Zval::Null)
}
fn fa_has_tentative_return_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.is_tentative_return() && f.ret_type.is_some()))
}
fn rm_invoke(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    reflection_method_invoke(vm, args, true)
}
fn rm_invoke_args(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    reflection_method_invoke(vm, args, false)
}
/// `reflection_method_invoke`.
fn reflection_method_invoke(vm: &mut Vm, args: &mut [Zval], variadic: bool) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let Some(scope) = f.scope else {
        return Zval::Null;
    };
    let scope_ce = crate::class::class_by_id(scope);
    if f.flags & acc::ABSTRACT != 0 {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Trying to invoke abstract method {}::{}()",
                scope_ce.name.to_string_lossy(),
                f.name.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
    let obj = arg(args, 0);
    let call_args: Vec<Zval> = if variadic {
        args[1..].to_vec()
    } else {
        match &obj {
            Zval::Arr(a) => a.values().cloned().map(|v| v.deref()).collect(),
            _ => {
                vm.arg_error("TypeError", 2, "must be of type array");
                return Zval::Null;
            }
        }
    };
    if f.is_static() {
        let mut call = Call::new(f);
        call.called_scope = data(&this(vm), |d| d.lookup.clone());
        return vm.invoke_call(call, call_args).unwrap_or(Zval::Null);
    }
    let Zval::Obj(o) = obj else {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Trying to invoke non static method {}::{}() without an object",
                scope_ce.name.to_string_lossy(),
                f.name.to_string_lossy()
            ),
        );
        return Zval::Null;
    };
    if !o.ce().instance_of(&scope_ce) {
        vm.throw_error(
            "ReflectionException",
            "Given object is not an instance of the class this method was declared in",
        );
        return Zval::Null;
    }
    // a closure's `__invoke` trampoline runs the closure bound as `$this`
    vm.call_method_func(o, f, call_args).unwrap_or(Zval::Null)
}
fn rm_get_closure(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let obj = match arg(args, 0) {
        Zval::Obj(o) => Some(o),
        Zval::Null => None,
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ?object");
            return Zval::Null;
        }
    };
    if f.is_static() {
        let scope = f.scope.map(crate::class::class_by_id);
        return vm.make_fake_closure(f, scope.clone(), scope, None);
    }
    let Some(o) = obj else {
        vm.arg_value_error(1, "cannot be null for non-static methods");
        return Zval::Null;
    };
    let scope = f.scope.map(crate::class::class_by_id);
    if !scope.as_ref().is_some_and(|s| o.ce().instance_of(s)) {
        vm.throw_error(
            "ReflectionException",
            "Given object is not an instance of the class this method was declared in",
        );
        return Zval::Null;
    }
    // an original closure object: `getClosure` returns it unchanged
    if o.ce().lcname.as_bytes() == b"closure"
        && Vm::closure_data(&o, |d| d.fake).unwrap_or(false) == false
    {
        return Zval::Obj(o);
    }
    let called = Some(o.ce().clone());
    vm.make_fake_closure(f, scope, called, Some(o))
}
fn doc_of(o: &ZObj) -> Option<ZStr> {
    data(o, |d| {
        if let Some(p) = d.prop.as_ref() {
            return p.doc.clone();
        }
        if let Some(f) = d.func.as_ref() {
            return f.doc.clone();
        }
        if let Some((_, k)) = d.k.as_ref() {
            return k.doc.clone();
        }
        d.class.as_ref().and_then(|c| c.doc.clone())
    })
}
fn doc_comment(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    doc_of(&this(vm))
        .map(Zval::Str)
        .unwrap_or(Zval::Bool(false))
}
fn fa_attrs(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_func(&this(vm)).map_or_else(empty, |f| attrs(vm, &f.attrs))
}
fn rm_vis(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.flags & acc::PPP_MASK == bit))
}
fn rm_public(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rm_vis(vm, acc::PUBLIC)
}
fn rm_private(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rm_vis(vm, acc::PRIVATE)
}
fn rm_protected(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rm_vis(vm, acc::PROTECTED)
}
fn rm_static(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.is_static()))
}
fn flag_method(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.flags & bit != 0))
}
fn rm_final(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    flag_method(vm, acc::FINAL)
}
fn rm_abstract(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    flag_method(vm, acc::ABSTRACT | acc::IMPLICIT_ABSTRACT)
}
fn rm_is_constructor(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    flag_method(vm, acc::CTOR)
}
fn rm_modifiers(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Long(
        get_func(&this(vm))
            .map(|f| (f.flags & (acc::PPP_MASK | acc::STATIC | acc::ABSTRACT | acc::FINAL)) as i64)
            .unwrap_or(0),
    )
}

fn rf_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let (name, obj) = match arg(args, 0) {
        Zval::Str(s) => (s, None),
        Zval::Obj(o) if o.ce().lcname.as_bytes() == b"closure" => (o.class_name().clone(), Some(o)),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type Closure|string");
            return Zval::Null;
        }
    };
    let f = match &obj {
        Some(o) => Vm::closure_data(o, |d| d.func.clone()),
        None => vm.find_function(name.strip_prefix(b"\\").unwrap_or(&name)),
    };
    match f {
        Some(f) => {
            let me = this(vm);
            set_slot(&me, 0, Zval::Str(f.name.clone()));
            data(&me, |d| {
                d.func = Some(f);
                d.obj = obj;
            });
        }
        None => vm.throw_error(
            "ReflectionException",
            format!("Function {}() does not exist", name.to_string_lossy()),
        ),
    }
    Zval::Null
}
fn rf_invoke(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    match obj {
        Some(c) => vm
            .call_method_func(c, f, args.to_vec())
            .unwrap_or(Zval::Null),
        None => vm
            .invoke_call(Call::new(f), args.to_vec())
            .unwrap_or(Zval::Null),
    }
}
fn rf_invoke_args(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let rest: Vec<Zval> = match arg(args, 0) {
        Zval::Arr(a) => a.values().cloned().map(|v| v.deref()).collect(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type array");
            return Zval::Null;
        }
    };
    rf_invoke(vm, &mut rest.into_iter().collect::<Vec<_>>())
}
fn rf_get_closure(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    if let Some(c) = data(&this(vm), |d| d.obj.clone()) {
        return Zval::Obj(c);
    }
    vm.make_fake_closure(f, None, None, None)
}

fn with_param<T>(vm: &Vm, f: impl FnOnce(&crate::func::ParamInfo) -> T) -> Option<T> {
    let o = this(vm);
    get_func(&o).and_then(|fun| get_param(&o).and_then(|i| fun.params.get(i).map(f)))
}
fn rp_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    with_param(vm, |p| Zval::Str(p.name.clone())).unwrap_or(Zval::Null)
}
fn rp_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let ty = with_param(vm, |p| p.ty.clone()).flatten();
    ty.as_ref().map(|t| named_type(vm, t)).unwrap_or(Zval::Null)
}
fn rp_has_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| p.ty.is_some()).unwrap_or(false))
}
fn rp_by_ref(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| p.by_ref).unwrap_or(false))
}
fn rp_can_pass_by_value(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| !p.by_ref || p.prefer_ref).unwrap_or(false))
}
fn rp_variadic(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| p.variadic).unwrap_or(false))
}
fn rp_promoted(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| p.promoted != 0).unwrap_or(false))
}
fn rp_position(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Long(get_param(&this(vm)).unwrap_or(0) as i64)
}
fn rp_optional(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let required = get_func(&this(vm)).map_or(0, |f| f.required as usize);
    Zval::Bool(get_param(&this(vm)).is_some_and(|i| i >= required))
}
fn rp_attrs(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    with_param(vm, |p| p.attrs.clone()).map_or_else(empty, |a| attrs(vm, &a))
}
fn rp_declaring_function(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    if let Some(scope) = f.scope {
        let ce = crate::class::class_by_id(scope);
        let Some(o) = reflection_object(vm, b"reflectionmethod") else {
            return Zval::Null;
        };
        set_ident(&o, f.name.clone(), Some(ce.name.clone()));
        data(&o, |d| {
            d.class = Some(ce.clone());
            d.lookup = Some(ce);
            d.func = Some(f);
            d.obj = obj;
        });
        return Zval::Obj(o);
    }
    let Some(o) = reflection_object(vm, b"reflectionfunction") else {
        return Zval::Null;
    };
    set_slot(&o, 0, Zval::Str(f.name.clone()));
    data(&o, |d| {
        d.func = Some(f);
        d.obj = obj;
    });
    Zval::Obj(o)
}
fn rp_declaring_class(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match get_func(&this(vm)).and_then(|f| f.scope) {
        Some(id) => class_object(vm, crate::class::class_by_id(id)),
        None => Zval::Null,
    }
}
fn rp_default_available(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| p.default.is_some()).unwrap_or(false))
}
fn rp_default(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match with_param(vm, |p| p.default.clone()).flatten() {
        Some(e) => vm.eval_const_expr(&e, None, None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}
/// `isDefaultValueConstant`: the default is a `const`/`Class::CONST` fetch.
fn rp_default_is_constant(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    use crate::constexpr::CExpr;
    let is_const = with_param(vm, |p| {
        matches!(
            p.default,
            Some(CExpr::Const { .. }) | Some(CExpr::ClassConst { .. })
        )
    })
    .unwrap_or(false);
    Zval::Bool(is_const)
}
fn rp_default_constant_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    use crate::constexpr::CExpr;
    let name = with_param(vm, |p| match &p.default {
        Some(CExpr::Const { name, .. }) => Some(name.clone()),
        Some(CExpr::ClassConst { class, name }) => {
            let cname = match class {
                crate::constexpr::CClass::SelfRef => b"self".to_vec(),
                crate::constexpr::CClass::Parent => b"parent".to_vec(),
                crate::constexpr::CClass::Static => b"static".to_vec(),
                crate::constexpr::CClass::Named(n) => n.to_vec(),
            };
            let mut v = cname;
            v.extend_from_slice(b"::");
            match &**name {
                CExpr::Lit(Zval::Str(s)) => v.extend_from_slice(s),
                _ => return None,
            }
            Some(ZStr::new(v))
        }
        _ => None,
    })
    .flatten();
    name.map(Zval::Str).unwrap_or(Zval::Null)
}

fn rprop_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let cname = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => o.class_name().clone(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type object|string");
            return Zval::Null;
        }
    };
    let Some(name) = str_arg(arg(args, 1)) else {
        vm.arg_error("TypeError", 2, "must be of type string");
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(&cname) else {
        vm.throw_error(
            "ReflectionException",
            format!("Class \"{}\" does not exist", cname.to_string_lossy()),
        );
        return Zval::Null;
    };
    match ce.props.get(name.as_bytes()).cloned() {
        Some(p) => {
            let o = this(vm);
            let decl = crate::class::class_by_id(p.ce).name.clone();
            set_ident(&o, name, Some(decl));
            data(&o, |d| {
                d.class = Some(ce);
                d.prop = Some(p);
            });
        }
        None => vm.throw_error(
            "ReflectionException",
            format!(
                "Property {}::${} does not exist",
                cname.to_string_lossy(),
                name.to_string_lossy()
            ),
        ),
    }
    Zval::Null
}
fn rprop_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_prop(&this(vm))
        .map(|p| Zval::Str(p.name.clone()))
        .unwrap_or(Zval::Null)
}
fn rprop_mangled_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_prop(&this(vm))
        .map(|p| Zval::Str(p.name.clone()))
        .unwrap_or(Zval::Null)
}
fn rprop_declaring_class(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let ce = match get_prop(&this(vm)) {
        Some(p) => crate::class::class_by_id(p.ce),
        None => match get_class(&this(vm)) {
            Some(c) => c,
            None => return Zval::Null,
        },
    };
    class_object(vm, ce)
}
fn rprop_get_value(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return Zval::Null;
    };
    if p.is_static() {
        return static_value(vm, p.ce, &p);
    }
    match arg(args, 0) {
        Zval::Obj(o) => {
            let decl = crate::class::class_by_id(p.ce);
            if !o.ce().instance_of(&decl) {
                vm.throw_error(
                    "ReflectionException",
                    "Given object is not an instance of the class this property was declared in",
                );
                return Zval::Null;
            }
            o.props
                .borrow()
                .get(p.slot as usize)
                .map(Zval::deref)
                .unwrap_or(Zval::Null)
        }
        _ => Zval::Null,
    }
}
fn static_value(vm: &mut Vm, id: crate::class::ClassId, p: &PropInfo) -> Zval {
    let ce = crate::class::class_by_id(id);
    if !vm.init_statics(&ce) {
        return Zval::Null;
    }
    ce.statics
        .get(p.slot as usize)
        .map(|c| c.borrow().deref())
        .unwrap_or(Zval::Null)
}
fn rprop_set_value(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return Zval::Null;
    };
    let (target, value) = match (arg(args, 0), arg(args, 1)) {
        (_, Zval::Undef) if !p.is_static() => {
            vm.arg_value_error(1, "cannot be null when argument #2 ($value) is not passed");
            return Zval::Null;
        }
        (_, Zval::Undef) => (None, arg(args, 0)),
        (Zval::Obj(o), v) => (Some(o), v),
        (Zval::Null, v) if p.is_static() => (None, v),
        (v, _) => {
            vm.arg_error("TypeError", 1, "must be of type ?object");
            let _ = v;
            return Zval::Null;
        }
    };
    match target {
        Some(o) => {
            let decl = crate::class::class_by_id(p.ce);
            if !o.ce().instance_of(&decl) {
                vm.throw_error(
                    "ReflectionException",
                    "Given object is not an instance of the class this property was declared in",
                );
                return Zval::Null;
            }
            let i = p.slot as usize;
            let mut props = o.props.borrow_mut();
            if i < props.len() {
                props[i] = value;
            }
        }
        None if p.is_static() => {
            let ce = crate::class::class_by_id(p.ce);
            vm.init_statics(&ce);
            if let Some(c) = ce.statics.get(p.slot as usize) {
                *c.borrow_mut() = value;
            }
        }
        None => {
            vm.arg_error("TypeError", 1, "must be of type object");
        }
    }
    Zval::Null
}
fn rprop_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match get_prop(&this(vm)).and_then(|p| p.ty.clone()) {
        Some(t) => named_type(vm, &t),
        None => Zval::Null,
    }
}
fn rprop_has_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.ty.is_some()))
}
fn rprop_is_static(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.is_static()))
}
fn rprop_vis(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::PPP_MASK == bit))
}
fn rprop_public(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rprop_vis(vm, acc::PUBLIC)
}
fn rprop_private(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rprop_vis(vm, acc::PRIVATE)
}
fn rprop_protected(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    rprop_vis(vm, acc::PROTECTED)
}
fn rprop_is_default(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some())
}
fn rprop_is_promoted(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::PROMOTED != 0))
}
fn rprop_is_readonly(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.is_readonly()))
}
fn rprop_is_virtual(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.is_virtual()))
}
fn rprop_private_set(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & PPP_SET_MASK == acc::PRIVATE_SET))
}
fn rprop_protected_set(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & PPP_SET_MASK == acc::PROTECTED_SET))
}
fn rprop_is_final(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::FINAL != 0))
}
fn rprop_is_abstract(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::ABSTRACT != 0))
}
fn rprop_modifiers(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Long(
        get_prop(&this(vm))
            .map(|p| {
                (p.flags & (acc::PPP_MASK | acc::STATIC | acc::READONLY | PPP_SET_MASK)) as i64
            })
            .unwrap_or(0),
    )
}
fn rprop_has_default(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.has_default))
}
fn rprop_default_value(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return Zval::Null;
    };
    match &p.default {
        Some(e) => vm
            .eval_const_expr(e, Some(&crate::class::class_by_id(p.ce)), None)
            .unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}
fn rprop_attrs(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_prop(&this(vm)).map_or_else(empty, |p| attrs(vm, &p.attrs))
}
fn attr_value(vm: &Vm) -> Option<(ZStr, Rc<ZArray>)> {
    data(&this(vm), |d| d.attr.clone())
}
fn rnt_string(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match data(&this(vm), |d| d.ty.clone()) {
        Some(t) => Zval::Str(ZStr::new(
            t.to_string_resolved(None, None, None, true).into_bytes(),
        )),
        None => Zval::Null,
    }
}
fn rt_allows_null(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(data(&this(vm), |d| {
        d.ty.as_ref().is_some_and(|t| t.allows_null())
    }))
}
fn rnt_get_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match data(&this(vm), |d| (d.ty.clone(), d.legacy)) {
        (Some(t), legacy) => {
            let s = t.to_string_resolved(None, None, None, !legacy);
            Zval::Str(ZStr::new(s.into_bytes()))
        }
        (None, _) => Zval::Null,
    }
}
fn rnt_is_builtin(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(data(&this(vm), |d| {
        d.ty.as_ref()
            .is_some_and(|t| t.classes.is_empty() && t.mask & mask::STATIC == 0)
    }))
}
/// `ReflectionUnionType::getTypes` / `ReflectionIntersectionType::getTypes`.
fn rty_get_types(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(t) = data(&this(vm), |d| d.ty.clone()) else {
        return empty();
    };
    let mut out = ZArray::new();
    for c in &t.classes {
        let part = match c {
            TypeClass::Name(n) => TypeDecl::with_class(n.clone()),
            TypeClass::Inter(ns) => ns.iter().fold(TypeDecl::default(), |acc, n| {
                let mut a = acc;
                a.classes.push(TypeClass::Inter(vec![n.clone()]));
                a
            }),
        };
        out.push(type_object(vm, &part, false));
    }
    let mut rest = t.clone();
    rest.classes.clear();
    for (bit, name) in [
        (mask::STATIC, "static"),
        (mask::CALLABLE, "callable"),
        (mask::OBJECT, "object"),
        (mask::ARRAY, "array"),
        (mask::STRING, "string"),
        (mask::LONG, "int"),
        (mask::DOUBLE, "float"),
    ] {
        if rest.mask & bit != 0 {
            let _ = name;
            out.push(type_object(vm, &TypeDecl::simple(bit), false));
            rest.mask &= !bit;
        }
    }
    if rest.mask & mask::BOOL == mask::BOOL {
        out.push(type_object(vm, &TypeDecl::simple(mask::BOOL), false));
    } else if rest.mask & mask::FALSE != 0 {
        out.push(type_object(vm, &TypeDecl::simple(mask::FALSE), false));
    } else if rest.mask & mask::TRUE != 0 {
        out.push(type_object(vm, &TypeDecl::simple(mask::TRUE), false));
    }
    if rest.mask & mask::NULL != 0 {
        out.push(type_object(vm, &TypeDecl::simple(mask::NULL), false));
    }
    Zval::arr(out)
}
fn ra_name(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    attr_value(vm).map(|x| Zval::Str(x.0)).unwrap_or(Zval::Null)
}
fn ra_args(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    attr_value(vm).map(|x| Zval::Arr(x.1)).unwrap_or_else(empty)
}
fn rex_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if has_arg(args, 0) {
        crate::vm::errors::set_ex_prop(&this(vm), crate::vm::errors::EX_MESSAGE, arg(args, 0));
    }
    Zval::Null
}

pub static REFLECTION_CLASS: BuiltinClass = BuiltinClass {
    name: "reflectionclass",
    methods: &[
        ("__construct", rc_construct),
        ("getname", rc_get_name),
        ("hasmethod", rc_has_method),
        ("hasproperty", rc_has_property),
        ("hasconstant", rc_has_constant),
        ("getmethod", rc_get_method),
        ("getmethods", rc_get_methods),
        ("newinstance", rc_new_instance),
        ("newinstanceargs", rc_new_instance_args),
        (
            "newinstancewithoutconstructor",
            rc_new_instance_without_constructor,
        ),
        ("getconstants", rc_get_constants),
        ("getconstant", rc_get_constant),
        ("getproperty", rc_get_property),
        ("getproperties", rc_get_properties),
        ("getreflectionconstants", rc_get_reflection_constants),
        ("getreflectionconstant", rc_get_reflection_constant),
        ("isinstantiable", rc_is_instantiable),
        ("iscloneable", rc_is_cloneable),
        ("isinstance", rc_is_instance),
        ("getattributes", rc_get_attributes),
        ("getdoccomment", doc_comment),
        ("implementsinterface", rc_implements_interface),
        ("issubclassof", rc_is_subclass_of),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_OBJECT: BuiltinClass = BuiltinClass {
    name: "reflectionobject",
    methods: &[("__construct", ro_construct)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_FUNCTION_ABSTRACT: BuiltinClass = BuiltinClass {
    name: "reflectionfunctionabstract",
    methods: &[
        ("getname", fa_name),
        ("getnumberofparameters", fa_nparams),
        ("getnumberofrequiredparameters", fa_required),
        ("getparameters", fa_parameters),
        ("getreturntype", fa_return_type),
        ("hasreturntype", fa_has_return_type),
        ("gettentativereturntype", fa_tentative_return_type),
        ("hastentativereturntype", fa_has_tentative_return_type),
        ("isstatic", rm_static),
        ("getattributes", fa_attrs),
        ("getdoccomment", doc_comment),
        ("isdeprecated", |vm, _| flag_method(vm, acc::DEPRECATED)),
        ("isgenerator", |vm, _| flag_method(vm, acc::GENERATOR)),
        ("isvariadic", |vm, _| flag_method(vm, acc::VARIADIC)),
        ("returnsreference", |vm, _| {
            flag_method(vm, acc::RETURN_REFERENCE)
        }),
        ("isclosure", |vm, _| flag_method(vm, acc::CLOSURE)),
        ("isinternal", fa_is_internal),
        ("isuserdefined", fa_is_user_defined),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
fn fa_is_internal(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| !f.is_user()))
}
fn fa_is_user_defined(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.is_user()))
}
pub static REFLECTION_METHOD: BuiltinClass = BuiltinClass {
    name: "reflectionmethod",
    methods: &[
        ("__construct", rm_construct),
        ("createfrommethodname", rm_create_from_method_name),
        ("getname", fa_name),
        ("getnumberofparameters", fa_nparams),
        ("getnumberofrequiredparameters", fa_required),
        ("getparameters", fa_parameters),
        ("getreturntype", fa_return_type),
        ("hasreturntype", fa_has_return_type),
        ("gettentativereturntype", fa_tentative_return_type),
        ("hastentativereturntype", fa_has_tentative_return_type),
        ("invoke", rm_invoke),
        ("invokeargs", rm_invoke_args),
        ("getclosure", rm_get_closure),
        ("getdeclaringclass", rm_get_declaring_class),
        ("ispublic", rm_public),
        ("isprivate", rm_private),
        ("isprotected", rm_protected),
        ("isstatic", rm_static),
        ("isfinal", rm_final),
        ("isabstract", rm_abstract),
        ("isconstructor", rm_is_constructor),
        ("getmodifiers", rm_modifiers),
        ("getattributes", fa_attrs),
        ("getdoccomment", doc_comment),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_FUNCTION: BuiltinClass = BuiltinClass {
    name: "reflectionfunction",
    methods: &[
        ("__construct", rf_construct),
        ("getname", fa_name),
        ("getnumberofparameters", fa_nparams),
        ("getnumberofrequiredparameters", fa_required),
        ("getparameters", fa_parameters),
        ("invoke", rf_invoke),
        ("invokeargs", rf_invoke_args),
        ("getclosure", rf_get_closure),
        ("getdoccomment", doc_comment),
        ("getattributes", fa_attrs),
        ("getreturntype", fa_return_type),
        ("hasreturntype", fa_has_return_type),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_PARAMETER: BuiltinClass = BuiltinClass {
    name: "reflectionparameter",
    methods: &[
        ("getname", rp_name),
        ("gettype", rp_type),
        ("hastype", rp_has_type),
        ("ispassedbyreference", rp_by_ref),
        ("canbepassedbyvalue", rp_can_pass_by_value),
        ("isvariadic", rp_variadic),
        ("ispromoted", rp_promoted),
        ("getposition", rp_position),
        ("isoptional", rp_optional),
        ("getattributes", rp_attrs),
        ("getdeclaringfunction", rp_declaring_function),
        ("getdeclaringclass", rp_declaring_class),
        ("isdefaultvalueavailable", rp_default_available),
        ("getdefaultvalue", rp_default),
        ("isdefaultvalueconstant", rp_default_is_constant),
        ("getdefaultvalueconstantname", rp_default_constant_name),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_PROPERTY: BuiltinClass = BuiltinClass {
    name: "reflectionproperty",
    methods: &[
        ("__construct", rprop_construct),
        ("getname", rprop_name),
        ("getmangledname", rprop_mangled_name),
        ("getdeclaringclass", rprop_declaring_class),
        ("getvalue", rprop_get_value),
        ("setvalue", rprop_set_value),
        ("gettype", rprop_type),
        ("hastype", rprop_has_type),
        ("isstatic", rprop_is_static),
        ("ispublic", rprop_public),
        ("isprivate", rprop_private),
        ("isprotected", rprop_protected),
        ("isdefault", rprop_is_default),
        ("ispromoted", rprop_is_promoted),
        ("isreadonly", rprop_is_readonly),
        ("isvirtual", rprop_is_virtual),
        ("isprivateset", rprop_private_set),
        ("isprotectedset", rprop_protected_set),
        ("isfinal", rprop_is_final),
        ("isabstract", rprop_is_abstract),
        ("getmodifiers", rprop_modifiers),
        ("hasdefaultvalue", rprop_has_default),
        ("getdefaultvalue", rprop_default_value),
        ("getattributes", rprop_attrs),
        ("getdoccomment", doc_comment),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectiontype",
    methods: &[("__tostring", rnt_string), ("allowsnull", rt_allows_null)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_NAMED_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectionnamedtype",
    methods: &[
        ("__tostring", rnt_string),
        ("allowsnull", rt_allows_null),
        ("getname", rnt_get_name),
        ("isbuiltin", rnt_is_builtin),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_UNION_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectionuniontype",
    methods: &[
        ("__tostring", rnt_string),
        ("allowsnull", rt_allows_null),
        ("gettypes", rty_get_types),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_INTERSECTION_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectionintersectiontype",
    methods: &[
        ("__tostring", rnt_string),
        ("allowsnull", rt_allows_null),
        ("gettypes", rty_get_types),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_ATTRIBUTE: BuiltinClass = BuiltinClass {
    name: "reflectionattribute",
    methods: &[("getname", ra_name), ("getarguments", ra_args)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_CLASS_CONSTANT: BuiltinClass = BuiltinClass {
    name: "reflectionclassconstant",
    methods: &[
        ("__construct", rcc_construct),
        ("getname", rcc_name),
        ("getvalue", rcc_get_value),
        ("getclass", rcc_class),
        ("getdeclaringclass", rcc_declaring_class),
        ("getdoccomment", rcc_doc),
        ("ispublic", rcc_public),
        ("isprivate", rcc_private),
        ("isprotected", rcc_protected),
        ("isfinal", rcc_final),
        ("getmodifiers", rcc_modifiers),
        ("isenumcase", rcc_is_enum_case),
        ("getattributes", rcc_get_attributes),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_EXCEPTION: BuiltinClass = BuiltinClass {
    name: "reflectionexception",
    methods: &[("__construct", rex_construct)],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
