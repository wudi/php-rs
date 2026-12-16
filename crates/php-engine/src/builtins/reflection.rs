//! Native reflection support (`ext/reflection/php_reflection.c`).

use crate::args::{ArgumentValues, Arguments as CallArgs};
use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::{ClassConst, ClassEntry, PropInfo, PropInfoRef, cflags};
use crate::func::{AttrDecl, Func, FuncBody, FuncRef, acc};
use crate::object::{Extra, ZObj};
use crate::types::{TypeClass, TypeDecl, mask};
use crate::vm::{Call, Vm};
use crate::zval::{ZRef, ZStr, Zval};

/// `ACC_PPP_SET_MASK`
const PPP_SET_MASK: u32 = acc::PUBLIC_SET | acc::PROTECTED_SET | acc::PRIVATE_SET;

/// Internal final classes whose php-src `create_object` refuses
/// `newInstanceWithoutConstructor` (php_reflection.c 5201).
const NO_CTORLESS: &[&[u8]] = &[
    b"addressinfo",
    b"closure",
    b"curlhandle",
    b"curlmultihandle",
    b"dom\\htmldocument",
    b"dom\\xmldocument",
    b"ev",
    b"evloop",
    b"fiber",
    b"fibererror",
    b"generator",
    b"hashcontext",
    b"internaliterator",
    b"reflectionfiber",
    b"reflectiongenerator",
    b"reflectionreference",
    b"socket",
    b"uri\\rfc3986\\uri",
    b"uri\\whatwg\\url",
    b"weakmap",
    b"weakreference",
];

/// `ACC_*` values as reflection exposes them.
mod zf {
    pub const PUBLIC: u32 = 1 << 0;
    pub const PROTECTED: u32 = 1 << 1;
    pub const PRIVATE: u32 = 1 << 2;
    pub const PPP_MASK: u32 = PUBLIC | PROTECTED | PRIVATE;
    pub const STATIC: u32 = 1 << 4;
    pub const FINAL: u32 = 1 << 5;
    pub const ABSTRACT: u32 = 1 << 6;
    pub const READONLY: u32 = 1 << 7;
    pub const VIRTUAL: u32 = 1 << 9;
    pub const PUBLIC_SET: u32 = 1 << 10;
    pub const PROTECTED_SET: u32 = 1 << 11;
    pub const PRIVATE_SET: u32 = 1 << 12;
    pub const PPP_SET_MASK: u32 = PUBLIC_SET | PROTECTED_SET | PRIVATE_SET;
}

/// Translate internal `acc` bits to the `ACC_*` values reflection exposes
/// (they differ: e.g. `STATIC` is 1<<3 here but 1<<4 in PHP).
fn reflection_flags(f: u32) -> u32 {
    let mut m = 0;
    for (ours, external) in [
        (acc::PUBLIC, zf::PUBLIC),
        (acc::PROTECTED, zf::PROTECTED),
        (acc::PRIVATE, zf::PRIVATE),
        (acc::STATIC, zf::STATIC),
        (acc::FINAL, zf::FINAL),
        (acc::ABSTRACT, zf::ABSTRACT),
        (acc::IMPLICIT_ABSTRACT, zf::ABSTRACT),
        (acc::READONLY, zf::READONLY),
        (acc::VIRTUAL, zf::VIRTUAL),
        (acc::PUBLIC_SET, zf::PUBLIC_SET),
        (acc::PROTECTED_SET, zf::PROTECTED_SET),
        (acc::PRIVATE_SET, zf::PRIVATE_SET),
    ] {
        if f & ours != 0 {
            m |= external;
        }
    }
    m
}

type ReflectedAttribute = (ZStr, Rc<Vec<(Option<ZStr>, crate::constexpr::CExpr)>>);

#[derive(Default)]
struct Data {
    class: Option<Rc<ClassEntry>>,
    func: Option<FuncRef>,
    param: Option<usize>,
    prop: Option<PropInfoRef>,
    /// class constant reflection target
    k: Option<(Rc<ClassEntry>, Rc<ClassConst>)>,
    /// `attribute.args`: the unevaluated argument expressions. They are
    /// evaluated on demand (`getArguments`, `newInstance`), so a `new` in an
    /// attribute does not allocate an object until it is asked for.
    attr: Option<ReflectedAttribute>,
    /// `attribute_reference`: line and file the attribute is declared at
    attr_line: u32,
    attr_file: Option<ZStr>,
    /// `attribute_reference.target`: `ATTRIBUTE_TARGET_*`
    attr_target: u32,
    /// `attribute_reference.attributes`: the declaration's whole list, for
    /// the repetition check
    attr_list: Option<Rc<Vec<AttrDecl>>>,
    /// `attribute_reference.scope`: the declaring class an attribute
    /// argument's `self::`/`parent::` resolves against
    attr_scope: Option<Rc<ClassEntry>>,
    /// `attribute.flags & ATTRIBUTE_STRICT_TYPES`
    attr_strict: bool,
    /// `attribute.validation_error`: an internal validator's error held
    /// back by `#[\DelayedTargetValidation]`, thrown by `newInstance()`
    attr_validation_error: Option<ZStr>,
    /// `intern->obj`: the closure instance being reflected
    obj: Option<ZObj>,
    /// `intern->ce`: the class a reflected method was looked up on
    lookup: Option<Rc<ClassEntry>>,
    /// `ReflectionType` target
    ty: Option<TypeDecl>,
    /// `legacy_behavior` of `reflection_type_factory`
    legacy: bool,
    /// `ReflectionReference` target
    ref_: Option<ZRef>,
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
fn get_func(o: &ZObj) -> Option<FuncRef> {
    data(o, |d| d.func.clone())
}
fn get_param(o: &ZObj) -> Option<usize> {
    data(o, |d| d.param)
}
fn get_prop(o: &ZObj) -> Option<PropInfoRef> {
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
fn method(ce: &ClassEntry, name: &[u8]) -> Option<FuncRef> {
    ce.methods
        .get(&ZStr::from_slice(name).to_ascii_lowercase())
        .cloned()
}
/// `get_closure_invoke_method`: an internal `__invoke` carrying the
/// closure's own signatures. Not an entry in `Closure`'s method table.
pub(crate) fn closure_invoke_func(o: &ZObj) -> Option<FuncRef> {
    let f = Vm::closure_data(o, |d| d.func.clone())?;
    let ce = o.ce().clone();
    let mut inv = (*f).clone();
    inv.name = ZStr::from_slice(b"__invoke");
    inv.scope = Some(ce.id);
    // `keep_flags` in get_closure_invoke_method
    inv.flags = acc::PUBLIC
        | (f.flags
            & (acc::RETURN_REFERENCE | acc::VARIADIC | acc::HAS_RETURN_TYPE | acc::DEPRECATED));
    // `get_closure_invoke_method` sets it for every user closure body
    if f.is_user() {
        inv.flags |= acc::USER_ARG_INFO;
    }
    inv.body = FuncBody::Builtin(super::funcs::closure_invoke);
    // the real signature lives on the closure object; the wrapper only stays
    // `__call`-trampoline variadic when its body is an internal handler that
    // PHP's `get_closure_invoke_method` would take over
    Some(FuncRef::new(inv))
}
/// `get_closure_invoke_method` on an uninitialized closure: an internal
/// `__invoke` with no parameters and no module.
fn empty_closure_invoke(ce: &Rc<ClassEntry>) -> FuncRef {
    FuncRef::new(Func {
        name: ZStr::from_slice(b"__invoke"),
        scope: Some(ce.id),
        flags: acc::PUBLIC | acc::USER_ARG_INFO,
        params: Vec::new(),
        required: 0,
        ret_type: None,
        body: FuncBody::Builtin(super::funcs::closure_invoke),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}
/// `ce->get_method()`, including the closure `__invoke` trampoline.
fn lookup_method(ce: &Rc<ClassEntry>, name: &[u8], obj: Option<&ZObj>) -> Option<FuncRef> {
    if let Some(f) = method(ce, name) {
        return Some(f);
    }
    if ce.lcname.as_bytes() == b"closure" && name.eq_ignore_ascii_case(b"__invoke") {
        // `getMethod` on the bare class reflects a fresh (empty) closure's
        // invoke handler
        return Some(match obj {
            Some(o) => closure_invoke_func(o)?,
            None => empty_closure_invoke(ce),
        });
    }
    None
}
fn reflection_object(vm: &mut Vm, name: &[u8]) -> Option<ZObj> {
    vm.find_class(name).and_then(|ce| vm.instantiate(&ce))
}
/// `reflection_class_factory`: enum classes get `ReflectionEnum`.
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
fn method_object(vm: &mut Vm, ce: Rc<ClassEntry>, f: FuncRef) -> Zval {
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
fn property_object(vm: &mut Vm, ce: Rc<ClassEntry>, key: ZStr, p: Option<PropInfoRef>) -> Zval {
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
fn parameter_object(vm: &mut Vm, f: FuncRef, i: usize, object: Option<&ZObj>) -> Zval {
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
    // the `iterable` BC alias is reported as a named type
    if ty.classes.is_empty() && ty.mask & mask::ITERABLE != 0 {
        return b"reflectionnamedtype";
    }
    let m = ty.mask;
    let pure = m & !mask::NULL; // TYPE_PURE_MASK_WITHOUT_NULL
    if ty.classes.iter().any(|c| matches!(c, TypeClass::Inter(_))) {
        // `A&B|null` is a union list, a bare `A&B` is not
        return if pure != 0 || m & mask::NULL != 0 || ty.classes.len() > 1 {
            b"reflectionuniontype"
        } else {
            b"reflectionintersectiontype"
        };
    }
    if ty.classes.len() > 1 || (ty.classes.len() == 1 && pure != 0) {
        return b"reflectionuniontype";
    }
    if ty.classes.len() == 1 || pure == mask::BOOL || m & mask::MIXED != 0 {
        return b"reflectionnamedtype";
    }
    if pure & (pure.wrapping_sub(1)) != 0 {
        return b"reflectionuniontype";
    }
    b"reflectionnamedtype"
}
/// `reflection_type_factory(type, rv, 1)` — parameter/property/return types.
fn named_type(vm: &mut Vm, ty: &TypeDecl) -> Zval {
    type_object(vm, ty, true)
}
/// `ATTRIBUTE_TARGET_*`
pub(crate) mod target {
    pub const CLASS: u32 = 1 << 0;
    pub const FUNCTION: u32 = 1 << 1;
    pub const METHOD: u32 = 1 << 2;
    pub const PROPERTY: u32 = 1 << 3;
    pub const CLASS_CONST: u32 = 1 << 4;
    pub const PARAMETER: u32 = 1 << 5;
    pub const CONST: u32 = 1 << 6;
}

/// `get_attribute_target_names`.
pub(crate) fn target_names(flags: u32) -> String {
    [
        "class",
        "function",
        "method",
        "property",
        "class constant",
        "parameter",
        "constant",
    ]
    .iter()
    .enumerate()
    .filter(|(i, _)| flags & (1 << i) != 0)
    .map(|(_, n)| *n)
    .collect::<Vec<_>>()
    .join(", ")
}

/// `reflect_attributes`: the `?string $name` / `int $flags` filter of every
/// `getAttributes()` method, then `reflection_attribute_factory`.
fn attrs(
    vm: &mut Vm,
    args: &CallArgs,
    xs: &[AttrDecl],
    file: Option<&ZStr>,
    tgt: u32,
    scope: Option<&Rc<ClassEntry>>,
) -> Zval {
    let mut name = match arg(args, 0) {
        // the filter compares lowercased, but the lookup and the error message
        // keep the spelling the caller passed
        Zval::Str(s) => Some(s),
        Zval::Null => None,
        v => {
            vm.arg_error(
                "TypeError",
                1,
                &format!("must be of type ?string, {} given", v.value_name()),
            );
            return Zval::Null;
        }
    };
    let flags = match arg(args, 1) {
        Zval::Long(l) => l,
        Zval::Null => 0,
        v => {
            vm.arg_error(
                "TypeError",
                2,
                &format!("must be of type int, {} given", v.value_name()),
            );
            return Zval::Null;
        }
    };
    const IS_INSTANCEOF: i64 = 1 << 1;
    if flags & !IS_INSTANCEOF != 0 {
        vm.arg_value_error(2, "must be a valid attribute filter flag");
        return Zval::Null;
    }
    let mut base = None;
    if let Some(n) = &name
        && flags & IS_INSTANCEOF != 0
    {
        let Some(ce) = vm.find_class(n.as_bytes()) else {
            if vm.exception.is_none() {
                vm.plain_error(format!("Class \"{}\" not found", n.to_string_lossy()));
            }
            return Zval::Null;
        };
        base = Some(ce);
        name = None;
    }
    let mut out = ZArray::new();
    for a in xs {
        if let Some(n) = &name
            && a.name.to_ascii_lowercase().as_bytes() != n.to_ascii_lowercase().as_bytes()
        {
            continue;
        }
        if let Some(base) = &base {
            let Some(ce) = vm.find_class(a.name.as_bytes()) else {
                if vm.exception.is_some() {
                    return Zval::Null;
                }
                continue;
            };
            if !ce.instance_of(base) {
                continue;
            }
        }
        let Some(o) = reflection_object(vm, b"reflectionattribute") else {
            continue;
        };
        // `reflection_attribute_factory` sets the `name` property
        set_slot(&o, 0, Zval::Str(a.name.clone()));
        let list = Rc::new(xs.to_vec());
        data(&o, |d| {
            d.attr = Some((a.name.clone(), Rc::new(a.args.clone())));
            d.attr_line = a.line;
            d.attr_file = file.cloned();
            d.attr_target = tgt;
            d.attr_list = Some(list.clone());
            d.attr_scope = scope.cloned();
            d.attr_strict = a.strict_types;
            d.attr_validation_error = a.validation_error.clone();
        });
        out.push(Zval::Obj(o));
    }
    Zval::arr(out)
}

fn rc_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        // `reflection_class_object_ctor` keeps the instance only for
        // ReflectionObject (is_object); ReflectionClass does not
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
        // an autoloader that threw (e.g. a ParseError in the included file)
        // keeps its exception: `reflection_class_object_ctor` RETURN_THROWS
        None if vm.exception.is_some() => {}
        None => vm.throw_error(
            "ReflectionException",
            format!("Class \"{}\" does not exist", name.to_string_lossy()),
        ),
    }
    Zval::Null
}
fn rc_get_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    get_class(&this(vm))
        .map(|ce| Zval::Str(ce.name.clone()))
        .unwrap_or(Zval::Null)
}
fn rc_has_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn rc_has_property(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let Some(n) = str_arg(arg(args, 0)) else {
        return Zval::Bool(false);
    };
    if visible_prop(&ce, n.as_bytes()).is_some() {
        return Zval::Bool(true);
    }
    // a dynamic property of the instance the class was reflected from
    let dyn_prop = data(&this(vm), |d| d.obj.clone()).is_some_and(|o| {
        o.dyn_props
            .borrow()
            .as_ref()
            .is_some_and(|d| d.get_str(&n).is_some())
    });
    Zval::Bool(dyn_prop)
}
fn visible_prop(ce: &Rc<ClassEntry>, name: &[u8]) -> Option<PropInfoRef> {
    ce.props
        .get(name)
        .filter(|p| p.flags & acc::PRIVATE == 0 || p.ce == ce.id)
        .cloned()
}
fn rc_has_constant(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let found = get_class(&this(vm)).is_some_and(|ce| {
        str_arg(arg(args, 0)).is_some_and(|n| ce.consts.contains_key(n.as_bytes()))
    });
    Zval::Bool(found)
}
fn rc_get_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    // `object_init_ex` on the bare Closure class: the temporary takes an object
    // handle that is released only once the ReflectionMethod exists
    let tmp = if obj.is_none()
        && ce.lcname.as_bytes() == b"closure"
        && name.eq_ignore_ascii_case(b"__invoke")
    {
        Some(vm.instantiate_raw(&ce))
    } else {
        None
    };
    let out = match lookup_method(&ce, &name, obj.as_ref()) {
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
    };
    drop(tmp);
    out
}
/// `_addmethod` filter test.
/// Inverse of [`reflection_flags`]: a user-supplied `ACC_*` filter.
fn from_reflection_flags(m: u32) -> u32 {
    let mut f = 0;
    for (external, ours) in [
        (zf::PUBLIC, acc::PUBLIC),
        (zf::PROTECTED, acc::PROTECTED),
        (zf::PRIVATE, acc::PRIVATE),
        (zf::STATIC, acc::STATIC),
        (zf::FINAL, acc::FINAL),
        (zf::ABSTRACT, acc::ABSTRACT),
        (zf::READONLY, acc::READONLY),
        (zf::VIRTUAL, acc::VIRTUAL),
        (zf::PUBLIC_SET, acc::PUBLIC_SET),
        (zf::PROTECTED_SET, acc::PROTECTED_SET),
        (zf::PRIVATE_SET, acc::PRIVATE_SET),
    ] {
        if m & external != 0 {
            f |= ours;
        }
    }
    f
}

fn method_matches(f: &Func, filter: u32) -> bool {
    f.flags & filter != 0
}
fn rc_get_methods(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let filter = match arg(args, 0) {
        Zval::Null => acc::PPP_MASK | acc::ABSTRACT | acc::FINAL | acc::STATIC,
        Zval::Long(l) => from_reflection_flags(l as u32),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ?int");
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    // `_addmethod`: internal functions come from the hash in insertion order,
    // user functions are listed own-first, then each ancestor's
    let internal = ce.flags & cflags::INTERNAL != 0;
    let mut methods: Vec<FuncRef> = ce.methods.values().cloned().collect();
    if !internal {
        methods.sort_by_key(|f| f.scope != Some(ce.id));
    }
    for f in methods {
        if f.flags & acc::PRIVATE != 0 && f.scope != Some(ce.id) {
            continue;
        }
        if method_matches(&f, filter) {
            out.push(method_object(vm, ce.clone(), f));
        }
    }
    let obj = data(&this(vm), |d| d.obj.clone());
    // the bare class reflects a fresh empty closure's `__invoke`
    if ce.lcname.as_bytes() == b"closure" {
        // `object_init_ex(&obj_tmp, ce)` before the ReflectionMethod is built;
        // obj_tmp lives until after `_addmethod`, keeping the handle
        let mut tmp: Option<ZObj> = None;
        let inv = match obj.as_ref() {
            Some(c) => closure_invoke_func(c),
            None => {
                tmp = Some(vm.instantiate_raw(&ce));
                Some(empty_closure_invoke(&ce))
            }
        };
        if let Some(inv) = inv
            && method_matches(&inv, filter)
        {
            out.push(method_object(vm, ce, inv));
        }
        drop(tmp);
    }
    Zval::arr(out)
}
fn rc_new_instance(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_new_instance_impl(vm, args.to_vec())
}
/// Shared by `newInstance` and `newInstanceArgs`: a non-public constructor
/// is a ReflectionException, and passing arguments to a class without a
/// constructor too.
fn rc_new_instance_impl(vm: &mut Vm, params: Vec<Zval>) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    match ce.magic.ctor.clone() {
        Some(f) => {
            if f.flags & acc::PUBLIC == 0 {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                vm.throw_error(
                    "ReflectionException",
                    format!(
                        "Access to non-public constructor of class {}",
                        ce.name.to_string_lossy()
                    ),
                );
                return Zval::Null;
            }
            if vm
                .frames
                .last()
                .and_then(|fr| fr.named_extra())
                .is_some_and(|n| !n.is_empty())
            {
                let packed = vm.with_extra_named(&params);
                let _ = vm.call_method_func_named(o.clone(), f, &packed);
            } else {
                let _ = vm.call_method_func(o.clone(), f, params);
            }
            if vm.exception.is_some() {
                // `object_store_ctor_failed`: the destructor is skipped
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            }
        }
        None if !params.is_empty() => {
            o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            vm.throw_error(
                "ReflectionException",
                format!(
                    "Class {} does not have a constructor, so you cannot pass any constructor arguments",
                    ce.name.to_string_lossy()
                ),
            );
            return Zval::Null;
        }
        None => {}
    }
    Zval::Obj(o)
}
fn rc_new_instance_args(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let params = match arg(args, 0) {
        Zval::Arr(a) => a,
        Zval::Null => return rc_new_instance_impl(vm, Vec::new()),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type array");
            return Zval::Null;
        }
    };
    // string keys are named constructor arguments
    if params
        .iter()
        .any(|(k, _)| matches!(&*k, crate::array::Key::Str(_)))
    {
        let Some(o) = vm.instantiate(&ce) else {
            return Zval::Null;
        };
        if let Some(f) = ce.magic.ctor.clone() {
            if f.flags & acc::PUBLIC == 0 {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                vm.throw_error(
                    "ReflectionException",
                    format!(
                        "Access to non-public constructor of class {}",
                        ce.name.to_string_lossy()
                    ),
                );
                return Zval::Null;
            }
            let _ = vm.call_method_func_named(o.clone(), f, &params);
            if vm.exception.is_some() {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            }
        } else if !params.is_empty() {
            o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            vm.throw_error(
                "ReflectionException",
                format!(
                    "Class {} does not have a constructor, so you cannot pass any constructor arguments",
                    ce.name.to_string_lossy()
                ),
            );
            return Zval::Null;
        }
        return Zval::Obj(o);
    }
    rc_new_instance_impl(vm, params.values().map(|v| v.deref()).collect())
}
fn rc_new_instance_without_constructor(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    // object_init_ex, except for internal final classes with create_object
    // (the classes we support that register one in php-src)
    if ce.is_internal() && ce.is_final() && NO_CTORLESS.contains(&ce.lcname.as_bytes()) {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Class {} is an internal class marked as final that cannot be instantiated without invoking its constructor",
                ce.name.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
    // object_init_ex: the class's create_object runs, but its constructor
    // does not, so a builtin whose ctor_error is "Cannot directly construct"
    // still yields an uninitialized object here
    if ce.builtin.is_some_and(|b| b.ctor_error.is_some()) {
        return Zval::Obj(vm.instantiate_raw(&ce));
    }
    match vm.instantiate(&ce) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}
fn rc_get_constants(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let filter = match arg(args, 0) {
        Zval::Null => acc::PPP_MASK,
        Zval::Long(l) => l as u32,
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ?int");
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    for (name, k) in constants_of(&ce) {
        if k.flags & filter == 0 {
            continue;
        }
        if let Some(value) = vm.const_value(&ce, &k) {
            out.set(Key::Str(name), value);
        }
    }
    Zval::arr(out)
}
/// Class constants in table order (`CE_CONSTANTS_TABLE` already holds them in
/// that order and has dropped ancestor-private entries).
fn constants_of(ce: &Rc<ClassEntry>) -> Vec<(ZStr, Rc<ClassConst>)> {
    ce.consts
        .iter()
        .map(|(n, k)| (n.clone(), k.clone()))
        .collect()
}
fn constant_object(vm: &mut Vm, ce: Rc<ClassEntry>, name: ZStr, k: Rc<ClassConst>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionclassconstant") else {
        return Zval::Null;
    };
    // `intern->ce = constant->ce`: the declaring class, not the reflected one
    set_ident(&o, name, Some(crate::class::class_by_id(k.ce).name.clone()));
    data(&o, |d| d.k = Some((ce, k)));
    Zval::Obj(o)
}
fn rc_get_reflection_constants(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let filter = match arg(args, 0) {
        Zval::Null => acc::PPP_MASK,
        Zval::Long(l) => l as u32,
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ?int");
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    for (name, k) in constants_of(&ce) {
        if k.flags & filter == 0 {
            continue;
        }
        out.push(constant_object(vm, ce.clone(), name, k));
    }
    Zval::arr(out)
}
fn rc_get_reflection_constant(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn rc_get_constant(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    if ce.consts.get(name.as_bytes()).is_none() {
        vm.deprecated(
            "ReflectionClass::getConstant() for a non-existent constant is deprecated, use ReflectionClass::hasConstant() to check if the constant exists",
        );
        return Zval::Bool(false);
    }
    match vm.class_constant_scoped(&ce, &name, None, true) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn k_with<T>(vm: &Vm, f: impl FnOnce(&Rc<ClassEntry>, &Rc<ClassConst>) -> T) -> Option<T> {
    let o = this(vm);
    data(&o, |d| d.k.as_ref().map(|(ce, k)| f(ce, k)))
}
fn rcc_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
            set_ident(&o, name, Some(crate::class::class_by_id(k.ce).name.clone()));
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
/// ReflectionEnumUnitCase::__construct: the class-constant constructor, then
/// the "is a case" check.
fn ren_unit_case_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rcc_construct(vm, args);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some((ce, k)) = k_with(vm, |ce, k| (ce.clone(), k.clone())) else {
        return Zval::Null;
    };
    if k.flags & acc::CASE == 0 {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Constant {}::{} is not a case",
                ce.name.to_string_lossy(),
                k.name.to_string_lossy()
            ),
        );
    }
    Zval::Null
}
fn ren_backed_case_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ren_unit_case_construct(vm, args);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some((ce, k)) = k_with(vm, |ce, k| (ce.clone(), k.clone())) else {
        return Zval::Null;
    };
    if ce.enum_backing == 0 {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Enum case {}::{} is not a backed case",
                ce.name.to_string_lossy(),
                k.name.to_string_lossy()
            ),
        );
    }
    Zval::Null
}
/// `reflection_prop_name`, checked for `unset()` as PHP does in
/// `getName`/`__toString`.
fn rcc_prop_name(vm: &mut Vm) -> Option<ZStr> {
    let o = this(vm);
    let n = data(&o, |d| d.k.as_ref().map(|(_, k)| k.name.clone()))?;
    match o.props.borrow().first() {
        Some(Zval::Undef) | None => {
            vm.plain_error(
                "Typed property ReflectionClassConstant::$name must not be accessed before initialization",
            );
            None
        }
        Some(_) => Some(n),
    }
}
fn rcc_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rcc_prop_name(vm) {
        Some(n) => Zval::Str(n),
        None => Zval::Null,
    }
}
fn rcc_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    k_with(vm, |ce, _| Zval::Str(ce.name.clone())).unwrap_or(Zval::Null)
}
fn rcc_declaring_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match k_with(vm, |_, k| k.ce) {
        Some(id) => class_object(vm, crate::class::class_by_id(id)),
        None => Zval::Null,
    }
}
fn rcc_doc(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    k_with(vm, |_, k| {
        k.doc.clone().map(Zval::Str).unwrap_or(Zval::Bool(false))
    })
    .unwrap_or(Zval::Bool(false))
}
fn rcc_vis(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::PPP_MASK == bit).unwrap_or(false))
}
fn rcc_public(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rcc_vis(vm, acc::PUBLIC)
}
fn rcc_private(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rcc_vis(vm, acc::PRIVATE)
}
fn rcc_protected(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rcc_vis(vm, acc::PROTECTED)
}
fn rcc_final(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::FINAL != 0).unwrap_or(false))
}
fn rcc_modifiers(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Long(
        k_with(vm, |_, k| {
            (reflection_flags(k.flags) & (zf::FINAL | zf::PPP_MASK)) as i64
        })
        .unwrap_or(0),
    )
}
fn rcc_is_enum_case(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::CASE != 0).unwrap_or(false))
}
fn rcc_has_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.ty.is_some()).unwrap_or(false))
}
fn rcc_get_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match k_with(vm, |_, k| k.ty.clone()).flatten() {
        Some(t) => named_type(vm, &t),
        None => Zval::Null,
    }
}
fn rcc_is_deprecated(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(k_with(vm, |_, k| k.flags & acc::DEPRECATED != 0).unwrap_or(false))
}
fn rcc_get_value(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let (ce, k) = match k_with(vm, |ce, k| (ce.clone(), k.clone())) {
        Some(x) => x,
        None => return Zval::Null,
    };
    vm.const_value(&ce, &k).unwrap_or(Zval::Null)
}
fn rcc_get_attributes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(xs) = k_with(vm, |_, k| k.attrs.clone()) else {
        return empty();
    };
    // a class constant's attributes use the declaring class's file
    let file = k_with(vm, |ce, _| ce.filename.clone()).flatten();
    let scope = k_with(vm, |ce, _| ce.clone());
    attrs(
        vm,
        args,
        &xs,
        file.as_ref(),
        target::CLASS_CONST,
        scope.as_ref(),
    )
}

fn rc_get_property(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(mut ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    if let Some(p) = visible_prop(&ce, name.as_bytes()) {
        return property_object(vm, ce, name, Some(p));
    }
    // a dynamic property of the instance the class was reflected from
    if data(&this(vm), |d| d.obj.is_some()) {
        let obj = data(&this(vm), |d| d.obj.clone()).unwrap();
        let is_dyn = obj
            .dyn_props
            .borrow()
            .as_ref()
            .is_some_and(|d| d.get_str(&name).is_some());
        if is_dyn {
            return property_object(vm, ce, name, None);
        }
    }
    // `Class::$prop` names the class too (lookup_class → autoload)
    let mut short = name.clone();
    if let Some(p) = crate::vm::calls::find_double_colon(&name) {
        let cname = &name[..p];
        match vm.find_class(cname) {
            Some(c) => {
                if !ce.instance_of(&c) {
                    vm.throw_error(
                        "ReflectionException",
                        format!(
                            "Fully qualified property name {}::${} does not specify a base class of {}",
                            c.name.to_string_lossy(),
                            String::from_utf8_lossy(&name[p + 2..]),
                            ce.name.to_string_lossy()
                        ),
                    );
                    return Zval::Null;
                }
                ce = c;
                short = ZStr::from_slice(&name[p + 2..]);
            }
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
        if let Some(p) = visible_prop(&ce, short.as_bytes()) {
            return property_object(vm, ce, short, Some(p));
        }
    }
    vm.throw_error(
        "ReflectionException",
        format!(
            "Property {}::${} does not exist",
            ce.name.to_string_lossy(),
            short.to_string_lossy()
        ),
    );
    Zval::Null
}
fn rc_get_properties(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let filter = match arg(args, 0) {
        Zval::Null => acc::PPP_MASK | acc::STATIC,
        Zval::Long(l) => from_reflection_flags(l as u32),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ?int");
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    for (name, p) in &ce.props {
        if p.flags & acc::PRIVATE != 0 && p.ce != ce.id {
            continue;
        }
        if p.flags & filter == 0 {
            continue;
        }
        out.push(property_object(
            vm,
            ce.clone(),
            name.clone(),
            Some(p.clone()),
        ));
    }
    // `_adddynproperty`: dynamic properties of the reflected instance
    if filter & acc::PUBLIC != 0
        && let Some(o) = data(&this(vm), |d| d.obj.clone())
        && let Some(dyns) = o.dyn_props.borrow().as_ref()
    {
        for k in dyns.iter().filter_map(|(k, _)| match &*k {
            Key::Str(s) => Some(s.clone()),
            Key::Int(_) => None,
        }) {
            out.push(property_object(vm, ce.clone(), k, None));
        }
    }
    Zval::arr(out)
}
/// `is_ignorable_reference`: rc=1 non-array refs are just future placements.
fn rref_from_array_element(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Arr(a) = arg(args, 0) else {
        vm.arg_error(
            "TypeError",
            1,
            &format!(
                "must be of type array, {} given",
                zval_type_name(&arg(args, 0))
            ),
        );
        return Zval::Null;
    };
    let key = match arg(args, 1) {
        Zval::Str(s) => Key::Str(s),
        Zval::Long(i) => Key::Int(i),
        v => {
            vm.arg_error(
                "TypeError",
                2,
                &format!("must be of type string|int, {} given", zval_type_name(&v)),
            );
            return Zval::Null;
        }
    };
    let Some(item) = a.get(&key) else {
        vm.throw_error("ReflectionException", "Array key not found");
        return Zval::Null;
    };
    let Zval::Ref(r) = &*item else {
        return Zval::Null;
    };
    // a directly self-referential array keeps rc=1 after duplication
    if r.refcount() == 1 {
        let inner = r.get();
        if !matches!(inner, Zval::Arr(x) if ArrayHandle::ptr_eq(&x, &a)) {
            return Zval::Null;
        }
    }
    let Some(o) = reflection_object(vm, b"reflectionreference") else {
        return Zval::Null;
    };
    data(&o, |d| d.ref_ = Some(r.clone()));
    Zval::Obj(o)
}
fn rref_get_id(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(r) = data(&this(vm), |d| d.ref_.clone()) else {
        return Zval::Null;
    };
    // shortcut: SHA1 of the pointer is enough for uniqueness within a run; a
    // per-process random salt is only needed when ids cross processes
    let bytes = r.id().to_ne_bytes();
    let digest = super::hash::sha1_digest(&bytes);
    Zval::Str(ZStr::new(
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            .into_bytes(),
    ))
}
fn rc_is_instantiable(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    Zval::Bool(
        !ce.is_abstract()
            && !ce.is_interface()
            && !ce.is_trait()
            && !ce.is_enum()
            && ce
                .magic
                .ctor
                .as_ref()
                .is_none_or(|f| f.flags & acc::PUBLIC != 0),
    )
}
pub fn is_reflection(o: &ZObj) -> bool {
    o.native::<Data, ()>(|_| ()).is_some()
}

/// Zero-frame fast path for hot, side-effect-free `Reflection*` methods called
/// from fused method call sites. Returns `None` to fall back to regular dispatch.
pub(crate) fn fast_method(
    vm: &mut Vm,
    obj: &ZObj,
    ce_lcname: &[u8],
    method_lcname: &[u8],
    args: &[&Zval],
) -> Option<Zval> {
    match (ce_lcname, method_lcname, args) {
        (b"reflectionclass", b"isinstantiable", []) => {
            let Some(ce) = get_class(obj) else {
                return Some(Zval::Bool(false));
            };
            Some(Zval::Bool(
                !ce.is_abstract()
                    && !ce.is_interface()
                    && !ce.is_trait()
                    && !ce.is_enum()
                    && ce
                        .magic
                        .ctor
                        .as_ref()
                        .is_none_or(|f| f.flags & acc::PUBLIC != 0),
            ))
        }
        (b"reflectionclass", b"getconstructor", []) => {
            let ce = get_class(obj)?;
            if ce.magic.ctor.is_none() {
                return Some(Zval::Null);
            }
            None
        }
        (b"reflectionclass", b"getattributes", _) if args.len() <= 2 => {
            let ce = get_class(obj)?;
            if !ce.attrs.is_empty() {
                return None;
            }
            // Validate optional ($name = null, $flags = 0) types before short-circuiting.
            if let Some(a0) = args.first()
                && !matches!(a0, Zval::Null | Zval::Str(_))
            {
                return None;
            }
            if let Some(a1) = args.get(1) {
                match a1 {
                    Zval::Long(f) if *f == 0 || *f == 2 => {}
                    _ => return None,
                }
            }
            Some(empty())
        }
        (b"reflectionparameter", b"isvariadic", []) => {
            let func = get_func(obj)?;
            let idx = get_param(obj)?;
            Some(Zval::Bool(func.params.get(idx).is_some_and(|p| p.variadic)))
        }
        (b"reflectionparameter", b"isdefaultvalueavailable", []) => {
            let func = get_func(obj)?;
            if !func.is_user() {
                return None;
            }
            let idx = get_param(obj)?;
            Some(Zval::Bool(func.params.get(idx).is_some_and(|p| {
                p.default.is_some() && !crate::builtins::zpp_unknown_default(p)
            })))
        }
        (b"reflectionparameter", b"getattributes", _) if args.len() <= 2 => {
            let func = get_func(obj)?;
            let idx = get_param(obj)?;
            let p = func.params.get(idx)?;
            if !p.attrs.is_empty() {
                return None;
            }
            if let Some(a0) = args.first()
                && !matches!(a0, Zval::Null | Zval::Str(_))
            {
                return None;
            }
            if let Some(a1) = args.get(1) {
                match a1 {
                    Zval::Long(f) if *f == 0 || *f == 2 => {}
                    _ => return None,
                }
            }
            Some(empty())
        }
        (b"reflectionparameter", b"gettype", []) => {
            let func = get_func(obj)?;
            let idx = get_param(obj)?;
            match func.params.get(idx).and_then(|p| p.ty.as_ref()) {
                None => Some(Zval::Null),
                Some(ty) => Some(callable_type(vm, &func, ty)),
            }
        }
        (b"reflectionnamedtype", b"isbuiltin", []) => Some(Zval::Bool(data(obj, |d| {
            d.ty.as_ref()
                .is_some_and(|t| t.classes.is_empty() && t.mask & mask::STATIC == 0)
        }))),
        (b"reflectionnamedtype", b"getname", []) => match data(obj, |d| (d.ty.clone(), d.legacy)) {
            (Some(mut t), legacy) => {
                if legacy {
                    t.mask &= !mask::NULL;
                }
                if t.classes.len() == 1
                    && (t.mask & !mask::NULL) == 0
                    && let crate::types::TypeClass::Name(name) = &t.classes[0]
                {
                    return Some(Zval::Str(name.clone()));
                }
                let s = t.to_string_resolved(None, None, None, true);
                Some(Zval::Str(ZStr::new(s.into_bytes())))
            }
            (None, _) => Some(Zval::Null),
        },
        _ => None,
    }
}

/// `reflection_object_get_debug_info`: the Reflected* dump is a single
/// "name" member (plus "class" for class constants).
pub fn debug_info(o: &ZObj) -> Option<ZArray> {
    // Reflection declares real `name` and `class` slots. Parameter reflection
    // takes its `name` from the function's parameter metadata.
    if let Some((f, i)) = data(o, |d| match (&d.func, d.param) {
        (Some(f), Some(i)) => Some((f.clone(), i)),
        _ => None,
    }) {
        set_slot(o, 0, Zval::Str(f.params[i].name.clone()));
    }
    let ce = o.ce().clone();
    let props = o.props.borrow();
    let mut a = ZArray::new();
    for info in &ce.slots {
        let v = &props[info.slot as usize];
        if v.is_undef() {
            continue;
        }
        a.set(Key::Str(info.name.clone()), v.clone());
    }
    // `get_properties` also returns the dynamic ones (`std_get_properties`)
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            a.set(k.clone(), v.clone());
        }
    }
    Some(a)
}

fn rc_is_cloneable(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    if ce.is_interface() || ce.is_trait() || ce.is_abstract() || ce.is_enum() {
        return Zval::Bool(false);
    }
    match &ce.magic.clone {
        Some(c) => Zval::Bool(c.flags & acc::PUBLIC != 0),
        // SplFileObject/GlobIterator install a handler set whose clone_obj is
        // NULL (spl_directory.c)
        None => Zval::Bool(
            !ce.builtin.is_some_and(|b| b.no_clone) && !super::spl_directory::uncloneable(&ce),
        ),
    }
}
fn rc_implements_interface(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        // a ReflectionClass argument names the class it reflects
        Zval::Obj(o) => match get_class(&o) {
            Some(c) => c.name.clone(),
            None => o.class_name().clone(),
        },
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
fn rc_is_subclass_of(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => match get_class(&o) {
            Some(c) => c.name.clone(),
            None => o.class_name().clone(),
        },
        _ => {
            vm.arg_error("TypeError", 1, "must be of type ReflectionClass|string");
            return Zval::Bool(false);
        }
    };
    match vm.find_class(&name) {
        // `isSubclassOf` excludes the class itself
        Some(p) => Zval::Bool(ce.id != p.id && ce.instance_of(&p)),
        None => {
            vm.throw_error(
                "ReflectionException",
                format!("Class \"{}\" does not exist", name.to_string_lossy()),
            );
            Zval::Bool(false)
        }
    }
}
/// `reflection_class_new_lazy` (php_reflection.c 5269).
fn rc_new_lazy(vm: &mut Vm, args: &mut CallArgs, strategy: u8, is_reset: bool) -> Zval {
    use crate::builtins::lazy;
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let (obj, fi, oi) = if is_reset {
        // Z_PARAM_OBJ_OF_CLASS(obj, ce)
        let Zval::Obj(o) = arg(args, 0) else {
            vm.arg_error(
                "TypeError",
                1,
                &format!(
                    "must be of type {}, {} given",
                    ce.name.to_string_lossy(),
                    zval_type_name(&arg(args, 0))
                ),
            );
            return Zval::Null;
        };
        if !o.ce().instance_of(&ce) {
            vm.arg_error(
                "TypeError",
                1,
                &format!(
                    "must be of type {}, {} given",
                    ce.name.to_string_lossy(),
                    o.ce().name.to_string_lossy()
                ),
            );
            return Zval::Null;
        }
        (Some(o), 1, 2)
    } else {
        (None, 0, 1)
    };
    let init = arg(args, fi);
    let initializer = if init.is_null() {
        vm.arg_error(
            "TypeError",
            fi + 1,
            &format!("must be a valid callback, {} given", zval_type_name(&init)),
        );
        return Zval::Null;
    } else {
        init
    };
    // Z_PARAM_LONG: weak coercion, null deprecated to 0
    let options = match arg(args, oi) {
        Zval::Long(l) => l,
        ref other => {
            if other.is_null() {
                vm.deprecated(format!(
                    "{}(): Passing null to parameter #{} ($options) of type int is deprecated",
                    vm.current_function_name(),
                    oi + 1
                ));
                0
            } else {
                crate::vm::ops::to_long(other)
            }
        }
    };
    if options & !lazy::options::USER_MASK != 0 {
        vm.arg_error("ReflectionException", oi + 1, "contains invalid flags");
        return Zval::Null;
    }
    if !is_reset && options & lazy::options::SKIP_DESTRUCTOR != 0 {
        vm.arg_error(
            "ReflectionException",
            2,
            "does not accept ReflectionClass::SKIP_DESTRUCTOR",
        );
        return Zval::Null;
    }
    if is_reset {
        let o = obj.as_ref().unwrap();
        if lazy::is_lazy(o) && !lazy::initialized(o) {
            vm.throw_error("ReflectionException", "Object is already lazy");
            return Zval::Null;
        }
    }
    let flags = strategy | options as u8;
    let Some(o) = lazy::make_lazy(vm, &ce, obj.as_ref(), initializer, flags) else {
        return Zval::Null;
    };
    if is_reset { Zval::Null } else { Zval::Obj(o) }
}
fn rc_new_lazy_ghost(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_new_lazy(vm, args, crate::builtins::lazy::STRATEGY_GHOST, false)
}
fn rc_new_lazy_proxy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_new_lazy(vm, args, crate::builtins::lazy::STRATEGY_PROXY, false)
}
fn rc_reset_lazy_ghost(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_new_lazy(vm, args, crate::builtins::lazy::STRATEGY_GHOST, true)
}
fn rc_reset_lazy_proxy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_new_lazy(vm, args, crate::builtins::lazy::STRATEGY_PROXY, true)
}
/// The `Z_PARAM_OBJ_OF_CLASS(object, ce)` argument of the lazy methods.
fn rc_lazy_arg(vm: &mut Vm, args: &CallArgs, ce: &Rc<ClassEntry>) -> Option<ZObj> {
    let Zval::Obj(o) = arg(args, 0) else {
        vm.arg_error(
            "TypeError",
            1,
            &format!(
                "must be of type {}, {} given",
                ce.name.to_string_lossy(),
                zval_type_name(&arg(args, 0))
            ),
        );
        return None;
    };
    if !o.ce().instance_of(ce) {
        vm.arg_error(
            "TypeError",
            1,
            &format!(
                "must be of type {}, {} given",
                ce.name.to_string_lossy(),
                o.ce().name.to_string_lossy()
            ),
        );
        return None;
    }
    Some(o)
}
fn rc_is_uninitialized_lazy_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Bool(false);
    };
    let Some(o) = rc_lazy_arg(vm, args, &ce) else {
        return Zval::Bool(false);
    };
    Zval::Bool(crate::builtins::lazy::is_lazy_uninit(&o))
}
fn rc_initialize_lazy_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(o) = rc_lazy_arg(vm, args, &ce) else {
        return Zval::Null;
    };
    if crate::builtins::lazy::is_lazy_uninit(&o) {
        crate::builtins::lazy::init_lazy(vm, &o);
    }
    if crate::builtins::lazy::initialized(&o) {
        Zval::Obj(crate::builtins::lazy::get_instance(&o))
    } else {
        // RETURN_THROWS
        Zval::Null
    }
}
fn rc_mark_lazy_object_as_initialized(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(o) = rc_lazy_arg(vm, args, &ce) else {
        return Zval::Null;
    };
    if crate::builtins::lazy::is_lazy_uninit(&o) {
        crate::builtins::lazy::mark_as_initialized(vm, &o);
    }
    if crate::builtins::lazy::initialized(&o) {
        Zval::Obj(crate::builtins::lazy::get_instance(&o))
    } else {
        Zval::Null
    }
}
fn rc_get_lazy_initializer(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(o) = rc_lazy_arg(vm, args, &ce) else {
        return Zval::Null;
    };
    if !crate::builtins::lazy::is_lazy(&o) || crate::builtins::lazy::initialized(&o) {
        return Zval::Null;
    }
    crate::builtins::lazy::info(&o)
        .map(|i| i.borrow().initializer.clone())
        .unwrap_or(Zval::Null)
}

fn rc_is_instance(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn rc_get_attributes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_class(&this(vm)).map_or_else(empty, |ce| {
        let file = ce.filename.clone();
        attrs(vm, args, &ce.attrs, file.as_ref(), target::CLASS, Some(&ce))
    })
}

fn ro_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn rm_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let target = match vm.this() {
        Some(t) => t,
        None => {
            let Some(ce) = vm.find_class_noload(b"reflectionmethod") else {
                return Zval::Null;
            };
            let Some(o) = vm.instantiate(&ce) else {
                return Zval::Null;
            };
            o
        }
    };
    // NUM_ARGS(), before the VM fills `$method = null`
    if vm.frames.last().map(|f| f.num_args) == Some(1) {
        vm.deprecated(
            "Calling ReflectionMethod::__construct() with 1 argument is deprecated, use ReflectionMethod::createFromMethodName() instead",
        );
    }
    let arg1 = arg(args, 0);
    let arg2 = arg(args, 1);
    let (cname, method_name, orig_obj) = match (&arg1, &arg2) {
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
    // a constructor's value is ignored; only the object state matters
    rm_construct_with(vm, &target, &cname, &method_name, orig_obj);
    Zval::Null
}
fn rm_construct_with(
    vm: &mut Vm,
    target: &ZObj,
    cname: &ZStr,
    method_name: &ZStr,
    mut orig_obj: Option<ZObj>,
) -> Zval {
    let Some(ce) = vm.find_class(cname) else {
        // an autoloader that threw keeps its exception (`RETURN_THROWS`)
        if vm.exception.is_none() {
            vm.throw_error(
                "ReflectionException",
                format!("Class \"{}\" does not exist", cname.to_string_lossy()),
            );
        }
        return Zval::Null;
    };
    // `instantiate_reflection_method` uses `get_closure_invoke_method`
    // only for an object argument; otherwise the function table decides
    let found = match orig_obj {
        Some(_) => lookup_method(&ce, method_name, orig_obj.as_ref()),
        None => method(&ce, &method_name.to_ascii_lowercase()),
    };
    // `Z_PARAM_OBJ_OR_STR` copies only the object handle; the variable keeping
    // it alive is released before the lookup, so the temporary whose only
    // holder is the argument is destroyed now (its destructor may throw)
    let arg_obj = orig_obj.take();
    drop(arg_obj);
    if vm.exception.is_some() {
        return Zval::Null;
    }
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
    let o = target.clone();
    let class = f
        .scope
        .map(|s| crate::class::class_by_id(s).name.clone())
        .unwrap_or_else(|| ce.name.clone());
    set_ident(&o, f.name.clone(), Some(class));
    data(&o, |d| {
        d.class = Some(ce.clone());
        d.lookup = Some(ce);
        d.func = Some(f);
        // `intern->obj` stays UNDEF here: the argument object is a borrowing
        // temporary, not the closure a ReflectionFunction is built from
        d.obj = None;
    });
    Zval::Obj(o)
}
fn rm_create_from_method_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    // the instance is of the called class, so a subclass's own behaviour is kept
    let ce = vm
        .frames
        .last()
        .and_then(|f| f.called_scope.clone())
        .or_else(|| vm.find_class_noload(b"reflectionmethod"));
    let Some(ce) = ce else {
        return Zval::Null;
    };
    let Some(target) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    rm_construct_with(vm, &target, &cname, &mname, None)
}
fn rm_get_declaring_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)).and_then(|f| f.scope) {
        Some(id) => class_object(vm, crate::class::class_by_id(id)),
        None => Zval::Null,
    }
}
fn fa_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    get_func(&this(vm))
        .map(|f| Zval::Str(f.name.clone()))
        .unwrap_or(Zval::Null)
}
fn fa_nparams(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Long(get_func(&this(vm)).map_or(0, |f| f.params.len() as i64))
}
fn fa_required(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Long(get_func(&this(vm)).map_or(0, |f| f.required as i64))
}
fn fa_parameters(vm: &mut Vm, _: &mut CallArgs) -> Zval {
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
fn callable_type(vm: &mut Vm, _function: &Func, ty: &TypeDecl) -> Zval {
    #[cfg(feature = "ext-parallel")]
    if !_function.is_user()
        && _function.scope.map_or_else(
            || _function.name.as_bytes().starts_with(b"parallel\\"),
            |id| {
                crate::class::class_by_id(id)
                    .name
                    .as_bytes()
                    .starts_with(b"parallel\\")
            },
        )
    {
        let mut ty = ty.clone();
        for class in &mut ty.classes {
            if let TypeClass::Name(name) = class
                && name.as_bytes().starts_with(b"parallel\\")
            {
                *name = ZStr::new([b"\\".as_slice(), name.as_bytes()].concat());
            }
        }
        return named_type(vm, &ty);
    }
    named_type(vm, ty)
}

fn fa_return_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    get_func(&this(vm))
        .filter(|f| !f.is_tentative_return())
        .and_then(|f| f.ret_type.as_ref().map(|t| callable_type(vm, &f, t)))
        .unwrap_or(Zval::Null)
}
fn fa_has_return_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(
        get_func(&this(vm)).is_some_and(|f| f.ret_type.is_some() && !f.is_tentative_return()),
    )
}
fn fa_tentative_return_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    get_func(&this(vm))
        .filter(|f| f.is_tentative_return())
        .and_then(|f| f.ret_type.as_ref().map(|t| callable_type(vm, &f, t)))
        .unwrap_or(Zval::Null)
}
fn fa_has_tentative_return_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.is_tentative_return() && f.ret_type.is_some()))
}
fn rm_invoke(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    reflection_method_invoke(vm, args, true)
}
fn rm_invoke_args(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    reflection_method_invoke(vm, args, false)
}
/// `reflection_method_invoke`.
fn reflection_method_invoke(vm: &mut Vm, args: &mut CallArgs, variadic: bool) -> Zval {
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
    // ZPP: `(1, -1) Z_PARAM_OBJECT_OR_NULL` for invoke, `"o!h"` for invokeArgs
    let n = args.len();
    if variadic {
        if n == 0 {
            vm.throw_error(
                "ArgumentCountError",
                format!(
                    "{}() expects at least 1 argument, 0 given",
                    vm.current_function_name()
                ),
            );
            return Zval::Null;
        }
    } else if n != 2 {
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "{}() expects exactly 2 arguments, {n} given",
                vm.current_function_name()
            ),
        );
        return Zval::Null;
    }
    let obj = match obj {
        Zval::Obj(o) => Some(o),
        Zval::Null => None,
        v => {
            vm.arg_error(
                "TypeError",
                1,
                &format!("must be of type ?object, {} given", v.value_name()),
            );
            return Zval::Null;
        }
    };
    let mut named_params = None;
    let call_args = if variadic {
        args.slice(1..).to_values()
    } else {
        match arg(args, 1) {
            // `call_function` receives the array as named_params and
            // copies each element as-is, so references survive
            Zval::Arr(a) => {
                if a.iter()
                    .any(|(k, _)| matches!(&*k, crate::array::Key::Str(_)))
                {
                    named_params = Some(a.clone());
                }
                a.map_entries_owned(|_, value| value.clone())
            }
            v => {
                vm.arg_error(
                    "TypeError",
                    2,
                    &format!("must be of type array, {} given", v.value_name()),
                );
                return Zval::Null;
            }
        }
    };
    if let Some(a) = named_params.as_ref() {
        if f.is_static() {
            let mut call = Call::new(f);
            call.called_scope = data(&this(vm), |d| d.lookup.clone());
            return vm.invoke_call_named(call, a).unwrap_or(Zval::Null);
        }
        let Some(o) = obj else {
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
        return vm.call_method_func_named(o, f, a).unwrap_or(Zval::Null);
    }
    if f.is_static() {
        let mut call = Call::new(f);
        call.called_scope = data(&this(vm), |d| d.lookup.clone());
        if variadic
            && vm
                .frames
                .last()
                .and_then(|fr| fr.named_extra())
                .is_some_and(|n| !n.is_empty())
        {
            let packed = vm.with_extra_named(call_args.iter());
            return vm.invoke_call_named(call, &packed).unwrap_or(Zval::Null);
        }
        return vm.invoke_call_values(call, call_args).unwrap_or(Zval::Null);
    }
    let Some(o) = obj else {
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
    if variadic
        && vm
            .frames
            .last()
            .and_then(|fr| fr.named_extra())
            .is_some_and(|n| !n.is_empty())
    {
        let packed = vm.with_extra_named(call_args.iter());
        return vm
            .call_method_func_named(o, f, &packed)
            .unwrap_or(Zval::Null);
    }
    vm.call_method_func_values(o, f, call_args)
        .unwrap_or(Zval::Null)
}
fn rm_get_closure(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    if f.flags & acc::ABSTRACT != 0 {
        let cname = f
            .scope
            .map(|id| crate::class::class_by_id(id).name.to_string_lossy())
            .unwrap_or_default();
        vm.throw_error(
            "ReflectionException",
            format!(
                "Trying to create a closure from abstract method {}::{}()",
                cname,
                f.name.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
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
    if o.ce().lcname.as_bytes() == b"closure" && !Vm::closure_data(&o, |d| d.fake).unwrap_or(false)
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
fn doc_comment(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    doc_of(&this(vm))
        .map(Zval::Str)
        .unwrap_or(Zval::Bool(false))
}
fn fa_attrs(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_func(&this(vm)).map_or_else(empty, |f| {
        // internal functions have no filename: the trace keeps `[internal function]`
        let file = f.op_array().map(|oa| oa.filename.clone());
        // a scoped non-closure is a method, everything else a function
        let tgt = match f.scope {
            Some(_) if f.flags & (acc::CLOSURE | acc::FAKE_CLOSURE) != acc::CLOSURE => {
                target::METHOD
            }
            _ => target::FUNCTION,
        };
        // a closure's scope is its bound one (`bindTo`), not the compiling scope
        let scope = match data(&this(vm), |d| d.obj.clone()) {
            Some(o) => Vm::closure_data(&o, |c| c.scope.clone()).flatten(),
            None => f.scope.map(crate::class::class_by_id),
        };
        attrs(vm, args, &f.attrs, file.as_ref(), tgt, scope.as_ref())
    })
}
fn rm_vis(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.flags & acc::PPP_MASK == bit))
}
fn rm_public(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rm_vis(vm, acc::PUBLIC)
}
fn rm_private(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rm_vis(vm, acc::PRIVATE)
}
fn rm_protected(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rm_vis(vm, acc::PROTECTED)
}
fn rm_static(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.is_static()))
}
fn flag_method(vm: &mut Vm, bit: u32) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.flags & bit != 0))
}
fn rm_final(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    flag_method(vm, acc::FINAL)
}
fn rm_abstract(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    flag_method(vm, acc::ABSTRACT | acc::IMPLICIT_ABSTRACT)
}
fn rm_is_constructor(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    flag_method(vm, acc::CTOR)
}
fn rm_modifiers(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Long(
        get_func(&this(vm))
            .map(|f| {
                (reflection_flags(f.flags) & (zf::PPP_MASK | zf::STATIC | zf::ABSTRACT | zf::FINAL))
                    as i64
            })
            .unwrap_or(0),
    )
}

fn rf_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn rf_invoke(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    match obj {
        // `get_closure` supplies the bound `$this`/scope, not the Closure object
        Some(c) => match vm.closure_call(&c) {
            Some(call) => {
                if vm
                    .frames
                    .last()
                    .and_then(|fr| fr.named_extra())
                    .is_some_and(|n| !n.is_empty())
                {
                    let packed = vm.with_extra_named(args);
                    vm.invoke_call_named(call, &packed).unwrap_or(Zval::Null)
                } else {
                    vm.invoke_call_values(call, args.to_values())
                        .unwrap_or(Zval::Null)
                }
            }
            None => Zval::Null,
        },
        None => {
            if vm
                .frames
                .last()
                .and_then(|fr| fr.named_extra())
                .is_some_and(|n| !n.is_empty())
            {
                let packed = vm.with_extra_named(args);
                vm.invoke_call_named(Call::new(f), &packed)
                    .unwrap_or(Zval::Null)
            } else {
                vm.invoke_call_values(Call::new(f), args.to_values())
                    .unwrap_or(Zval::Null)
            }
        }
    }
}
fn rf_invoke_args(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = match arg(args, 0) {
        // `call_function` copies each element as-is, so references survive
        Zval::Arr(a) => a,
        _ => {
            vm.arg_error("TypeError", 1, "must be of type array");
            return Zval::Null;
        }
    };
    if a.iter()
        .any(|(k, _)| matches!(&*k, crate::array::Key::Str(_)))
    {
        let Some(f) = get_func(&this(vm)) else {
            return Zval::Null;
        };
        let obj = data(&this(vm), |d| d.obj.clone());
        return match obj {
            Some(c) => match vm.closure_call(&c) {
                Some(call) => vm.invoke_call_named(call, &a).unwrap_or(Zval::Null),
                None => Zval::Null,
            },
            None => vm.invoke_call_named(Call::new(f), &a).unwrap_or(Zval::Null),
        };
    }
    let rest: ArgumentValues = a.map_entries_owned(|_, value| value.clone());
    rf_invoke(vm, &mut CallArgs::from(rest))
}
fn rf_get_closure(vm: &mut Vm, _: &mut CallArgs) -> Zval {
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
fn rp_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    with_param(vm, |p| Zval::Str(p.name.clone())).unwrap_or(Zval::Null)
}
fn rp_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = this(vm);
    let Some(function) = get_func(&object) else {
        return Zval::Null;
    };
    get_param(&object)
        .and_then(|i| function.params.get(i))
        .and_then(|parameter| parameter.ty.as_ref())
        .map_or(Zval::Null, |ty| callable_type(vm, &function, ty))
}

fn rp_has_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(with_param(vm, |p| p.ty.is_some()).unwrap_or(false))
}
fn rp_by_ref(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(with_param(vm, |p| p.by_ref).unwrap_or(false))
}
fn rp_can_pass_by_value(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(with_param(vm, |p| !p.by_ref || p.prefer_ref).unwrap_or(false))
}
fn rp_variadic(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(with_param(vm, |p| p.variadic).unwrap_or(false))
}
fn rp_promoted(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(with_param(vm, |p| p.promoted != 0).unwrap_or(false))
}
fn rp_position(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Long(get_param(&this(vm)).unwrap_or(0) as i64)
}
fn rp_optional(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let required = get_func(&this(vm)).map_or(0, |f| f.required as usize);
    Zval::Bool(get_param(&this(vm)).is_some_and(|i| i >= required))
}
fn rp_attrs(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let file = get_func(&this(vm)).and_then(|f| f.op_array().map(|oa| oa.filename.clone()));
    with_param(vm, |p| p.attrs.clone()).map_or_else(empty, |a| {
        let scope = get_func(&this(vm)).and_then(|f| f.scope.map(crate::class::class_by_id));
        attrs(
            vm,
            args,
            &a,
            file.as_ref(),
            target::PARAMETER,
            scope.as_ref(),
        )
    })
}
fn rp_declaring_function(vm: &mut Vm, _: &mut CallArgs) -> Zval {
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
fn rp_declaring_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)).and_then(|f| f.scope) {
        Some(id) => class_object(vm, crate::class::class_by_id(id)),
        None => Zval::Null,
    }
}
fn rp_default_available(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(!no_parameter_default(vm))
}
/// `get_parameter_default` returning FAILURE: no default at all, or an
/// internal function whose arginfo has no `default_value`.
fn no_parameter_default(vm: &mut Vm) -> bool {
    let f = get_func(&this(vm));
    let Some(f) = f else { return true };
    let has = with_param(vm, |p| {
        p.default.is_some() && !crate::builtins::zpp_unknown_default(p)
    })
    .unwrap_or(false);
    if f.is_user() {
        return !has;
    }
    // userland arginfo on an internal function has no fetchable default
    !has || f.flags & acc::USER_ARG_INFO != 0
}
fn rp_default(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    if no_parameter_default(vm) {
        vm.throw_error(
            "ReflectionException",
            "Internal error: Failed to retrieve the default value",
        );
        return Zval::Null;
    }
    // `zval_update_constant_ex(..., fptr->common.scope)`: `self::X` resolves
    // against the declaring function's class
    let scope = get_func(&this(vm)).and_then(|f| f.scope.map(crate::class::class_by_id));
    match with_param(vm, |p| p.default.clone()).flatten() {
        Some(e) => vm
            .eval_const_expr(&e, scope.as_ref(), None)
            .unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}
/// `isDefaultValueConstant`: the default is a `const`/`Class::CONST` fetch.
fn rp_default_is_constant(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    use crate::constexpr::CExpr;
    if no_parameter_default(vm) {
        vm.throw_error(
            "ReflectionException",
            "Internal error: Failed to retrieve the default value",
        );
        return Zval::Null;
    }
    let is_const = with_param(vm, |p| {
        matches!(
            p.default,
            Some(CExpr::Const { .. }) | Some(CExpr::ClassConst { .. })
        )
    })
    .unwrap_or(false);
    Zval::Bool(is_const)
}
fn rp_default_constant_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    use crate::constexpr::CExpr;
    if no_parameter_default(vm) {
        vm.throw_error(
            "ReflectionException",
            "Internal error: Failed to retrieve the default value",
        );
        return Zval::Null;
    }
    let name = with_param(vm, |p| match &p.default {
        Some(CExpr::Const { name, .. }) => Some(name.clone()),
        Some(CExpr::ClassConst { class, name, .. }) => {
            let cname = match class {
                crate::constexpr::CClass::SelfRef => b"self".to_vec(),
                crate::constexpr::CClass::Parent => b"parent".to_vec(),
                crate::constexpr::CClass::Static => b"static".to_vec(),
                crate::constexpr::CClass::Named { name, .. } => name.to_vec(),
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

fn rprop_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut obj = None;
    let cname = match arg(args, 0) {
        Zval::Str(s) => s,
        Zval::Obj(o) => {
            obj = Some(o.clone());
            o.class_name().clone()
        }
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
    // a private property of a parent class is not visible through the child
    let found = ce
        .props
        .get(name.as_bytes())
        .filter(|p| p.flags & acc::PRIVATE == 0 || p.ce == ce.id)
        .cloned();
    // `hash_exists(classname_obj->handlers->get_properties(...), name)`:
    // an object whose class keeps its own property table (an internal class
    // such as DateInterval) always has a table, so the constructor accepts the
    // name and isLazy()/isInitialized() answer for the instance
    let dynamic = found.is_none()
        && obj.as_ref().is_some_and(|o| {
            o.ce().flags & crate::class::cflags::INTERNAL != 0
                || o.dyn_props
                    .borrow()
                    .as_ref()
                    .is_some_and(|d| d.get_str(&name).is_some())
        });
    match found {
        Some(p) => {
            let o = this(vm);
            let decl = crate::class::class_by_id(p.ce).name.clone();
            set_ident(&o, name, Some(decl));
            data(&o, |d| {
                d.class = Some(ce);
                d.prop = Some(p);
            });
        }
        None if dynamic => {
            let o = this(vm);
            set_ident(&o, name, Some(ce.name.clone()));
            data(&o, |d| {
                d.class = Some(ce);
                d.prop = None;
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
/// `ref->unmangled_name`: the name slot always holds the declared name.
fn prop_ref_name(o: &ZObj) -> Option<ZStr> {
    match o.props.borrow().first() {
        Some(Zval::Str(s)) => Some(s.clone()),
        _ => None,
    }
}
fn rprop_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    prop_ref_name(&this(vm))
        .map(Zval::Str)
        .unwrap_or(Zval::Null)
}
fn rprop_mangled_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let o = this(vm);
    match get_prop(&o) {
        Some(p) => Zval::Str(crate::vm::objects::mangle_prop_name(&p)),
        None => prop_ref_name(&o).map(Zval::Str).unwrap_or(Zval::Null),
    }
}
fn rprop_declaring_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let ce = match get_prop(&this(vm)) {
        Some(p) => crate::class::class_by_id(p.ce),
        None => match get_class(&this(vm)) {
            Some(c) => c,
            None => return Zval::Null,
        },
    };
    class_object(vm, ce)
}
fn rprop_get_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        // a dynamic property (`ref->prop == NULL`): read it by name
        let (Zval::Obj(o), Some(ce)) = (arg(args, 0), get_class(&this(vm))) else {
            vm.arg_type_error(1, "must be provided for instance properties");
            return Zval::Null;
        };
        if !o.ce().instance_of(&ce) {
            vm.throw_error(
                "ReflectionException",
                "Given object is not an instance of the class this property was declared in",
            );
            return Zval::Null;
        }
        let name = prop_ref_name(&this(vm)).unwrap_or_default();
        return vm.read_property(&o, &name, Some(&ce), false);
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
            // `read_property` from the reflected scope, so hooks and magic
            // methods run
            let name = prop_ref_name(&this(vm)).unwrap_or_default();
            let scope = get_class(&this(vm));
            vm.read_property(&o, &name, scope.as_ref(), false)
        }
        _ => {
            // ZPP "O!" leaves object NULL when the arg is omitted (its filled
            // `= null` default must count as omitted), and the body then
            // raises "must be provided" for instance properties
            vm.arg_type_error(1, "must be provided for instance properties");
            Zval::Null
        }
    }
}
fn static_value(vm: &mut Vm, id: crate::class::ClassId, p: &PropInfo) -> Zval {
    let ce = crate::class::class_by_id(id);
    if !vm.init_statics(&ce) {
        return Zval::Null;
    }
    let v = ce
        .statics
        .get(p.slot as usize)
        .map(|c| c.borrow().deref())
        .unwrap_or(Zval::Null);
    if v.is_undef() && p.ty.is_some() {
        // `read_static_property_ex` reports the uninitialized type
        vm.plain_error(format!(
            "Typed static property {}::${} must not be accessed before initialization",
            ce.name.to_string_lossy(),
            p.name.to_string_lossy()
        ));
    }
    v
}
fn rprop_set_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let reflected = this(vm);
    let prop = get_prop(&reflected);
    if let Some(p) = prop.as_ref().filter(|p| p.is_static()) {
        // `z`, else `zz` with a deprecation for the single-argument form
        let value = if has_arg(args, 1) {
            if !matches!(arg(args, 0), Zval::Null | Zval::Obj(_)) {
                vm.deprecated(
                    "Calling ReflectionProperty::setValue() with a 1st argument which is not null or an object is deprecated",
                );
                // `if (UNEXPECTED(EG(exception))) RETURN_THROWS();`
                if vm.exception.is_some() {
                    return Zval::Null;
                }
            }
            arg(args, 1)
        } else {
            vm.deprecated(
                "Calling ReflectionProperty::setValue() with a single argument is deprecated",
            );
            if vm.exception.is_some() {
                return Zval::Null;
            }
            arg(args, 0)
        };
        let value = match &p.ty {
            Some(t) => match vm.coerce_prop_value_strict(p, t, value, false) {
                Some(v) => v,
                None => return Zval::Null,
            },
            None => value,
        };
        let ce = crate::class::class_by_id(p.ce);
        vm.init_statics(&ce);
        if let Some(c) = ce.statics.get(p.slot as usize) {
            // `update_static_property_ex` writes through a bound reference
            let target = c.borrow().clone();
            match target {
                Zval::Ref(r) => {
                    vm.assign_to_typed_ref(&r, value);
                }
                _ => *c.borrow_mut() = value,
            }
        }
        return Zval::Null;
    }
    let (target, value) = match (arg(args, 0), args.get(1).map(|v| v.deref())) {
        (_, None) => {
            vm.arg_value_error(1, "cannot be null when argument #2 ($value) is not passed");
            return Zval::Null;
        }
        (Zval::Obj(o), Some(v)) => (o, v),
        (_, Some(_)) => {
            vm.arg_error("TypeError", 1, "must be of type ?object");
            return Zval::Null;
        }
    };
    // `EG(fake_scope) = intern->ce` + `write_property`: an unrelated object
    // gets a dynamic property rather than an error
    if let Some(name) = prop_ref_name(&reflected) {
        let decl = prop
            .map(|p| crate::class::class_by_id(p.ce))
            .or_else(|| get_class(&reflected));
        vm.write_property_scoped(&target, &name, value, decl.as_ref(), false);
    }
    Zval::Null
}
fn rprop_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_prop(&this(vm)).and_then(|p| p.ty.clone()) {
        Some(t) => named_type(vm, &t),
        None => Zval::Null,
    }
}
fn rprop_has_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.ty.is_some()))
}
fn rprop_is_static(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.is_static()))
}
fn rprop_vis(vm: &mut Vm, bit: u32) -> Zval {
    // `prop_get_flags`: a dynamic property has no property_info, flags are PUBLIC
    Zval::Bool(match get_prop(&this(vm)) {
        Some(p) => p.flags & bit != 0,
        None => bit == acc::PUBLIC,
    })
}
fn rprop_public(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rprop_vis(vm, acc::PUBLIC)
}
fn rprop_private(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rprop_vis(vm, acc::PRIVATE)
}
fn rprop_protected(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    rprop_vis(vm, acc::PROTECTED)
}
fn rprop_is_default(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some())
}
fn rprop_is_dynamic(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_none())
}
fn rprop_is_promoted(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::PROMOTED != 0))
}
fn rprop_is_readonly(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.is_readonly()))
}
fn rprop_is_virtual(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.is_virtual()))
}
fn rprop_private_set(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & PPP_SET_MASK == acc::PRIVATE_SET))
}
fn rprop_protected_set(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & PPP_SET_MASK == acc::PROTECTED_SET))
}
fn rprop_is_final(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::FINAL != 0))
}
fn rprop_is_abstract(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.flags & acc::ABSTRACT != 0))
}
fn rprop_modifiers(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    const KEEP: u32 = zf::PPP_MASK
        | zf::PPP_SET_MASK
        | zf::STATIC
        | zf::READONLY
        | zf::ABSTRACT
        | zf::VIRTUAL
        | zf::FINAL;
    // a dynamic property has no property_info: flags are PUBLIC
    Zval::Long(
        get_prop(&this(vm))
            .map(|p| (reflection_flags(p.flags) & KEEP) as i64)
            .unwrap_or(zf::PUBLIC as i64),
    )
}
fn rprop_has_default(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return Zval::Bool(false);
    };
    // a virtual property has no backing slot (`property_get_default`)
    if p.is_virtual() {
        return Zval::Bool(false);
    }
    if p.is_static() {
        // property_get_default inspects the declaration without evaluating it.
        // A later assignment to a typed static does not supply a default.
        return Zval::Bool(p.has_default);
    }
    let ce = crate::class::class_by_id(p.ce);
    vm.init_class_defaults(&ce);
    Zval::Bool(
        ce.defaults
            .borrow()
            .get(p.slot as usize)
            .is_some_and(|v| !v.is_undef()),
    )
}
fn rprop_default_value(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    const MSG: &str = "ReflectionProperty::getDefaultValue() for a property without a default value is deprecated, use ReflectionProperty::hasDefaultValue() to check if the default value exists";
    let Some(p) = get_prop(&this(vm)) else {
        // dynamic property: no property_info at all
        vm.deprecated(MSG);
        return Zval::Null;
    };
    if p.has_default && !p.is_static() {
        // the default table is the only holder once it is materialized
        let ce = crate::class::class_by_id(p.ce);
        vm.init_class_defaults(&ce);
        if let Some(v) = ce.defaults.borrow().get(p.slot as usize) {
            return v.deref().clone();
        }
    }
    match &*p.default.borrow() {
        Some(e) => vm
            .eval_const_expr(e, Some(&crate::class::class_by_id(p.ce)), None)
            .unwrap_or(Zval::Null),
        None if p.has_default => Zval::Null,
        None => {
            vm.deprecated(MSG);
            Zval::Null
        }
    }
}
fn rprop_attrs(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_prop(&this(vm)).map_or_else(empty, |p| {
        let ce = crate::class::class_by_id(p.ce);
        let file = ce.filename.clone();
        attrs(
            vm,
            args,
            &p.attrs,
            file.as_ref(),
            target::PROPERTY,
            Some(&ce),
        )
    })
}
/// `reflection_property_get_effective_prop`: an object of a subclass sees its
/// own overriding property, unless this one is private. A dynamic property
/// reference (`ref->prop == NULL`) resolves against the object's class.
fn effective_prop(vm: &Vm, name: &ZStr, o: &ZObj) -> Option<PropInfoRef> {
    let scope = get_class(&this(vm))?;
    let ce = o.ce().clone();
    match get_prop(&this(vm)) {
        Some(p) if Rc::ptr_eq(&scope, &ce) || p.flags & acc::PRIVATE != 0 => Some(p),
        Some(p) => ce.props.get(p.name.as_bytes()).cloned(),
        None => ce.props.get(name.as_bytes()).cloned(),
    }
}
/// The object argument of a reflection property method, checked against
/// `intern->ce`.
fn prop_object(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
    let Zval::Obj(o) = arg(args, i) else {
        let ce = get_class(&this(vm))?;
        vm.arg_error(
            "TypeError",
            1,
            &format!(
                "must be of type {}, {} given",
                ce.name.to_string_lossy(),
                zval_type_name(&arg(args, i))
            ),
        );
        return None;
    };
    let ce = get_class(&this(vm))?;
    if !o.ce().instance_of(&ce) {
        vm.arg_error(
            "TypeError",
            1,
            &format!(
                "must be of type {}, {} given",
                ce.name.to_string_lossy(),
                o.class_name().c_str()
            ),
        );
        return None;
    }
    Some(o)
}
fn rprop_get_raw_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = prop_ref_name(&this(vm)).unwrap_or_default();
    let Some(o) = prop_object(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(p) = effective_prop(vm, &name, &o) else {
        // a dynamic property: `read_property` from the reflected scope
        let scope = get_class(&this(vm));
        return vm.read_property(&o, &name, scope.as_ref(), false);
    };
    if p.is_static() {
        vm.throw_error(
            "ReflectionException",
            "May not use getRawValue on static properties",
        );
        return Zval::Null;
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if super::ev::has_native_property(&o, name.as_bytes()) {
        return vm.read_property(&o, &name, None, false);
    }
    if p.is_virtual() {
        // with a get hook the raw read goes through the hook trampoline, which
        // cannot touch a virtual backing slot; without one it is write-only
        if p.hooks[0].is_some() {
            vm.plain_error(format!(
                "Must not read from virtual property {}::${}",
                o.class_name().c_str(),
                p.name.to_string_lossy()
            ));
            return Zval::Null;
        }
        let scope = get_class(&this(vm));
        return vm.read_property(&o, &name, scope.as_ref(), false);
    }
    // the backing slot, without invoking the get hook
    let Some(v) = o.props.borrow().get(p.slot as usize).map(Zval::deref) else {
        return Zval::Null;
    };
    if !v.is_undef() {
        return v;
    }
    if p.ty.is_some() {
        vm.plain_error(format!(
            "Typed property {}::${} must not be accessed before initialization",
            o.class_name().c_str(),
            p.name.to_string_lossy()
        ));
    }
    Zval::Null
}
fn rprop_set_raw_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = prop_ref_name(&this(vm)).unwrap_or_default();
    let Some(o) = prop_object(vm, args, 0) else {
        return Zval::Null;
    };
    // an initialized proxy writes through to its real instance (only
    // setRawValueWithoutLazyInitialization does this; setRawValue does not)
    let o = o;
    let Some(p) = effective_prop(vm, &name, &o) else {
        // a dynamic property: `write_property` from the reflected scope
        let scope = get_class(&this(vm));
        vm.write_property_scoped(&o, &name, arg(args, 1), scope.as_ref(), false);
        return Zval::Null;
    };
    if p.is_static() {
        vm.throw_error(
            "ReflectionException",
            "May not use setRawValue on static properties",
        );
        return Zval::Null;
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if super::ev::has_native_property(&o, name.as_bytes()) {
        vm.write_property_scoped(&o, &name, arg(args, 1), None, false);
        return Zval::Null;
    }
    if p.is_virtual() {
        // with a set hook the raw write goes through the hook trampoline, which
        // cannot touch a virtual backing slot; without one it is read-only
        if p.hooks[1].is_some() {
            vm.plain_error(format!(
                "Must not write to virtual property {}::${}",
                o.class_name().c_str(),
                p.name.to_string_lossy()
            ));
            return Zval::Null;
        }
        let scope = get_class(&this(vm));
        vm.write_property_scoped(&o, &name, arg(args, 1), scope.as_ref(), false);
        return Zval::Null;
    }
    let v = arg(args, 1).unref();
    let i = p.slot as usize;
    let v = match &p.ty {
        Some(t) => match vm.coerce_prop_value_strict(&p, t, v, false) {
            Some(v) => v,
            None => return Zval::Null,
        },
        None => v,
    };
    if i < o.props.borrow().len() {
        o.slot_flags.borrow_mut()[i] &= !crate::object::SLOT_UNSET;
        vm.assign_to_declared_slot(&o, i, v);
    }
    Zval::Null
}

/// `reflection_property_check_lazy_compatible`.
fn lazy_compatible(
    vm: &mut Vm,
    p: Option<PropInfoRef>,
    name: &ZStr,
    method: &str,
    _object: &ZObj,
) -> bool {
    let ce = get_class(&this(vm));
    let Some(p) = p else {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Can not use {} on dynamic property {}::${}",
                method,
                ce.map(|c| c.name.to_string_lossy()).unwrap_or_default(),
                name.to_string_lossy()
            ),
        );
        return false;
    };
    let decl = crate::class::class_by_id(p.ce).name.to_string_lossy();
    if p.is_static() {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Can not use {} on static property {}::${}",
                method,
                decl,
                name.to_string_lossy()
            ),
        );
        return false;
    }
    if p.is_virtual() {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Can not use {} on virtual property {}::${}",
                method,
                decl,
                name.to_string_lossy()
            ),
        );
        return false;
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if super::ev::has_object_properties(_object) {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Can not use {} on internal class {}",
                method,
                _object.class_name().c_str()
            ),
        );
        return false;
    }
    true
}
fn rprop_set_raw_value_no_lazy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use crate::builtins::lazy;
    const M: &str = "setRawValueWithoutLazyInitialization";
    let name = prop_ref_name(&this(vm)).unwrap_or_default();
    let Some(o) = prop_object(vm, args, 0) else {
        return Zval::Null;
    };
    let o = lazy::unwrap_instance(o);
    let eff = effective_prop(vm, &name, &o);
    if !lazy_compatible(vm, eff.clone(), &name, M, &o) {
        return Zval::Null;
    }
    let Some(p) = eff else { return Zval::Null };
    let i = p.slot as usize;
    let was_lazy = o
        .slot_flags
        .borrow()
        .get(i)
        .is_some_and(|f| f & crate::object::SLOT_LAZY != 0);
    // reflection_property_set_raw_value -> std_write_property: a readonly
    // slot that already holds a value refuses the second write
    if p.is_readonly() && !o.props.borrow()[i].is_undef() {
        vm.plain_error(format!(
            "Cannot modify readonly property {}::${}",
            crate::class::class_by_id(p.ce).name.c_str(),
            p.name.to_string_lossy()
        ));
        return Zval::Null;
    }
    // do not trigger initialization, but do skip hooks: write the slot itself
    o.slot_flags.borrow_mut()[i] &= !crate::object::SLOT_LAZY;
    let v = arg(args, 1).unref();
    let v = match &p.ty {
        Some(t) => match vm.coerce_prop_value_strict(&p, t, v, false) {
            Some(v) => v,
            None => {
                // the failed coercion leaves the property uninitialized again
                if was_lazy && o.props.borrow()[i].is_undef() && lazy::must_init(&o) {
                    o.slot_flags.borrow_mut()[i] |= crate::object::SLOT_LAZY;
                }
                return Zval::Null;
            }
        },
        None => v,
    };
    o.slot_flags.borrow_mut()[i] &= !crate::object::SLOT_UNSET;
    vm.assign_to_declared_slot(&o, i, v);
    if was_lazy
        && o.slot_flags.borrow()[i] & crate::object::SLOT_LAZY == 0
        && lazy::must_init(&o)
        && lazy::decr_lazy_props(&o)
    {
        lazy::realize(&o);
    }
    Zval::Null
}
fn rprop_skip_lazy_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use crate::builtins::lazy;
    const M: &str = "skipLazyInitialization";
    let name = prop_ref_name(&this(vm)).unwrap_or_default();
    let Some(o) = prop_object(vm, args, 0) else {
        return Zval::Null;
    };
    let o = lazy::unwrap_instance(o);
    let eff = effective_prop(vm, &name, &o);
    if !lazy_compatible(vm, eff.clone(), &name, M, &o) {
        return Zval::Null;
    }
    let Some(p) = eff else { return Zval::Null };
    let i = p.slot as usize;
    if !o
        .slot_flags
        .borrow()
        .get(i)
        .is_some_and(|f| f & crate::object::SLOT_LAZY != 0)
    {
        // no effect on non-lazy properties
        return Zval::Null;
    }
    // initialize to the declared default without calling the initializer
    let ce = o.ce().clone();
    if !vm.ensure_class_constants(&ce) {
        return Zval::Null;
    }
    let default = ce.defaults.borrow().get(i).cloned().unwrap_or(Zval::Undef);
    o.props.borrow_mut()[i] = default;
    o.slot_flags.borrow_mut()[i] &= !(crate::object::SLOT_LAZY | crate::object::SLOT_UNSET);
    if lazy::must_init(&o) && lazy::decr_lazy_props(&o) {
        lazy::realize(&o);
    }
    Zval::Null
}
fn rprop_is_lazy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = prop_object(vm, args, 0) else {
        return Zval::Null;
    };
    let o = crate::builtins::lazy::unwrap_instance(o);
    let name = prop_ref_name(&this(vm)).unwrap_or_default();
    let Some(p) = effective_prop(vm, &name, &o) else {
        return Zval::Bool(false);
    };
    if p.is_static() || p.is_virtual() {
        return Zval::Bool(false);
    }
    Zval::Bool(
        o.slot_flags
            .borrow()
            .get(p.slot as usize)
            .is_some_and(|f| f & crate::object::SLOT_LAZY != 0),
    )
}
fn rprop_is_initialized(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let p = get_prop(&this(vm));
    if let Some(p) = &p
        && p.is_static()
    {
        let ce = crate::class::class_by_id(p.ce);
        if !vm.init_statics(&ce) {
            return Zval::Null;
        }
        return Zval::Bool(
            ce.statics
                .get(p.slot as usize)
                .is_some_and(|c| !c.borrow().is_undef()),
        );
    }
    // ZPP "O!": omitted or null leaves object NULL, and the body then
    // raises "must be provided" for instance properties
    if arg(args, 0).is_null() {
        vm.arg_type_error(1, "must be provided for instance properties");
        return Zval::Null;
    }
    let Zval::Obj(o) = arg(args, 0) else {
        vm.arg_error(
            "TypeError",
            1,
            &format!(
                "must be of type object, {} given",
                zval_type_name(&arg(args, 0))
            ),
        );
        return Zval::Null;
    };
    let name = prop_ref_name(&this(vm)).unwrap_or_default();
    // `instanceof_function(Z_OBJCE_P(object), ref->prop ? ref->prop->ce : intern->ce)`
    let decl = p
        .as_ref()
        .map(|p| p.ce)
        .or_else(|| get_class(&this(vm)).map(|c| c.id));
    if decl.is_some_and(|id| !o.ce().instance_of(&crate::class::class_by_id(id))) {
        vm.throw_error(
            "ReflectionException",
            "Given object is not an instance of the class this property was declared in",
        );
        return Zval::Null;
    }
    let mut o = o;
    loop {
        let needs_initializer = match effective_prop(vm, &name, &o) {
            Some(property) if property.is_virtual() => return Zval::Bool(true),
            Some(property) if !property.is_static() => {
                let slot = property.slot as usize;
                if o.props.borrow().get(slot).is_some_and(|v| !v.is_undef()) {
                    return Zval::Bool(true);
                }
                o.slot_flags
                    .borrow()
                    .get(slot)
                    .is_some_and(|flags| flags & crate::object::SLOT_LAZY != 0)
            }
            _ => {
                if o.dyn_props
                    .borrow()
                    .as_ref()
                    .is_some_and(|d| d.get_str(&name).is_some())
                {
                    return Zval::Bool(true);
                }
                true
            }
        };
        if !needs_initializer || !crate::builtins::lazy::must_init(&o) {
            return Zval::Bool(false);
        }
        let Some(instance) = crate::builtins::lazy::init_lazy(vm, &o) else {
            return Zval::Null;
        };
        o = instance;
    }
}
fn rprop_get_settable_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return Zval::Null;
    };
    if p.is_virtual() && p.hooks[1].is_none() {
        return type_object(
            vm,
            &crate::types::TypeDecl::simple(crate::types::mask::NEVER),
            true,
        );
    }
    if let Some(s) = &p.hooks[1] {
        return match s.params.first().and_then(|a| a.ty.clone()) {
            Some(t) => named_type(vm, &t),
            None => Zval::Null,
        };
    }
    match &p.ty {
        Some(t) => named_type(vm, t),
        None => Zval::Null,
    }
}
/// `PropertyHookType::Get` / `::Set`.
fn hook_kind(vm: &mut Vm, v: &Zval) -> Option<usize> {
    let Zval::Obj(o) = v else {
        vm.arg_error("TypeError", 1, "must be of type PropertyHookType");
        return None;
    };
    let case = crate::builtins::enums::case_name(o);
    if case.as_bytes().eq_ignore_ascii_case(b"get") {
        Some(0)
    } else {
        Some(1)
    }
}
fn hook_method(vm: &mut Vm, p: &PropInfo, kind: usize) -> Zval {
    let Some(h) = &p.hooks[kind] else {
        return Zval::Null;
    };
    let ce = crate::class::class_by_id(h.scope.unwrap_or(p.ce));
    method_object(vm, ce, h.clone())
}
fn rprop_has_hooks(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.has_hooks()))
}
fn rprop_get_hooks(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for (i, key) in [(0usize, "get"), (1, "set")] {
        if p.hooks[i].is_some() {
            let m = hook_method(vm, &p, i);
            out.set(Key::from(key), m);
        }
    }
    Zval::arr(out)
}
fn rprop_has_hook(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(kind) = hook_kind(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    Zval::Bool(get_prop(&this(vm)).is_some_and(|p| p.hooks[kind].is_some()))
}
fn rprop_get_hook(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(kind) = hook_kind(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    match get_prop(&this(vm)) {
        Some(p) => hook_method(vm, &p, kind),
        None => Zval::Null,
    }
}
fn attr_value(vm: &Vm) -> Option<ReflectedAttribute> {
    data(&this(vm), |d| d.attr.clone())
}
fn rnt_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match data(&this(vm), |d| d.ty.clone()) {
        Some(t) => Zval::Str(ZStr::new(
            t.to_string_resolved(None, None, None, true).into_bytes(),
        )),
        None => Zval::Null,
    }
}
fn rt_allows_null(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(data(&this(vm), |d| {
        d.ty.as_ref().is_some_and(|t| t.allows_null())
    }))
}
fn rnt_get_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match data(&this(vm), |d| (d.ty.clone(), d.legacy)) {
        (Some(t), legacy) => {
            let mut t = t;
            if legacy {
                // `type_to_string_without_null`
                t.mask &= !mask::NULL;
            }
            let s = t.to_string_resolved(None, None, None, true);
            Zval::Str(ZStr::new(s.into_bytes()))
        }
        (None, _) => Zval::Null,
    }
}
fn rnt_is_builtin(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(data(&this(vm), |d| {
        d.ty.as_ref()
            .is_some_and(|t| t.classes.is_empty() && t.mask & mask::STATIC == 0)
    }))
}
/// `ReflectionUnionType::getTypes` / `ReflectionIntersectionType::getTypes`.
fn rty_get_types(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(t) = data(&this(vm), |d| d.ty.clone()) else {
        return empty();
    };
    let mut out = ZArray::new();
    // an intersection object lists its plain names; a union keeps each `(A&B)`
    // part whole, so that part is itself an intersection object
    let is_inter = type_kind(&t) == b"reflectionintersectiontype";
    for c in &t.classes {
        let mut parts: Vec<TypeDecl> = Vec::new();
        match c {
            TypeClass::Name(n) => parts.push(TypeDecl::with_class(n.clone())),
            TypeClass::Inter(ns) if is_inter => {
                parts.extend(ns.iter().map(|n| TypeDecl::with_class(n.clone())));
            }
            TypeClass::Inter(ns) => parts.push(TypeDecl {
                mask: 0,
                classes: vec![TypeClass::Inter(ns.clone())],
            }),
        }
        for part in &parts {
            out.push(type_object(vm, part, false));
        }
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
fn ra_construct(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // The private constructor's native handler throws before argument validation.
    vm.throw_error(
        "ReflectionException",
        "Cannot directly instantiate ReflectionAttribute",
    );
    Zval::Null
}
fn ra_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    attr_value(vm).map(|x| Zval::Str(x.0)).unwrap_or(Zval::Null)
}
fn ra_target(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Long(data(&this(vm), |d| d.attr_target) as i64)
}
fn ra_is_repeated(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(attr_repeated(&this(vm)).unwrap_or(false))
}
/// `is_attribute_repeated` over the declaration's list.
fn attr_repeated(o: &ZObj) -> Option<bool> {
    data(o, |d| {
        let (name, _) = d.attr.as_ref()?;
        let list = d.attr_list.as_ref()?;
        Some(
            list.iter()
                .filter(|a| a.name.eq_ignore_ascii_case(name))
                .count()
                > 1,
        )
    })
}
fn ra_args(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some((_, exprs)) = attr_value(vm) else {
        return empty();
    };
    let mut out = ZArray::new();
    let scope = data(&this(vm), |d| d.attr_scope.clone());
    for (i, (name, e)) in exprs.iter().enumerate() {
        let Some(v) = vm.eval_const_expr(e, scope.as_ref(), None) else {
            return Zval::Null;
        };
        out.set(
            name.as_ref()
                .map(|n| Key::Str(n.clone()))
                .unwrap_or(Key::Int(i as i64)),
            v,
        );
    }
    Zval::arr(out)
}
fn rex_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
        ("newlazyghost", rc_new_lazy_ghost),
        ("newlazyproxy", rc_new_lazy_proxy),
        ("resetaslazyghost", rc_reset_lazy_ghost),
        ("resetaslazyproxy", rc_reset_lazy_proxy),
        ("initializelazyobject", rc_initialize_lazy_object),
        ("isuninitializedlazyobject", rc_is_uninitialized_lazy_object),
        (
            "marklazyobjectasinitialized",
            rc_mark_lazy_object_as_initialized,
        ),
        ("getlazyinitializer", rc_get_lazy_initializer),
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
        ("__tostring", rc_to_string),
        ("isinternal", rc_is_internal),
        ("isuserdefined", rc_is_user_defined),
        ("isanonymous", rc_is_anonymous),
        ("isinterface", rc_is_interface),
        ("istrait", rc_is_trait),
        ("isenum", rc_is_enum),
        ("isabstract", rc_is_abstract),
        ("isfinal", rc_is_final),
        ("isreadonly", rc_is_readonly),
        ("getmodifiers", rc_modifiers),
        ("isiterable", rc_is_iterable),
        ("isiterateable", rc_is_iterable),
        ("getfilename", rc_get_file_name),
        ("getstartline", rc_get_start_line),
        ("getendline", rc_get_end_line),
        ("getconstructor", rc_get_constructor),
        ("getparentclass", rc_get_parent_class),
        ("getinterfaces", rc_get_interfaces),
        ("getinterfacenames", rc_get_interface_names),
        ("gettraits", rc_get_traits),
        ("gettraitnames", rc_get_trait_names),
        ("gettraitaliases", rc_get_trait_aliases),
        ("getstaticproperties", rc_get_static_properties),
        ("getdefaultproperties", rc_get_default_properties),
        ("getstaticpropertyvalue", rc_get_static_property_value),
        ("setstaticpropertyvalue", rc_set_static_property_value),
        ("getextensionname", rc_get_extension_name),
        ("getextension", rc_get_extension),
        ("innamespace", rc_in_namespace),
        ("getnamespacename", rc_get_namespace_name),
        ("getshortname", rc_get_short_name),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_OBJECT: BuiltinClass = BuiltinClass {
    name: "reflectionobject",
    methods: &[("__construct", ro_construct)],
    create: Some(create),
    no_new: false,
    no_clone: true,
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
        ("getfilename", fa_get_file_name),
        ("getstartline", fa_get_start_line),
        ("getendline", fa_get_end_line),
        ("getextensionname", fa_get_extension_name),
        ("getextension", fa_get_extension),
        ("innamespace", fa_in_namespace),
        ("getnamespacename", fa_get_namespace_name),
        ("getshortname", fa_get_short_name),
        ("getstaticvariables", fa_get_static_variables),
        ("getclosurethis", fa_get_closure_this),
        ("getclosurescopeclass", fa_get_closure_scope_class),
        ("getclosurecalledclass", fa_get_closure_called_class),
        ("getclosureusedvariables", fa_get_closure_used_variables),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
fn fa_is_internal(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| !f.is_user()))
}
fn fa_is_user_defined(vm: &mut Vm, _: &mut CallArgs) -> Zval {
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
        ("__tostring", rm_to_string),
        ("hasprototype", rm_has_prototype),
        ("getprototype", rm_get_prototype),
        ("isdestructor", rm_is_destructor),
        ("setaccessible", set_accessible),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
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
        // `(fn_flags & (CLOSURE|FAKE_CLOSURE)) == CLOSURE`: a first-class
        // callable of a named function is a fake closure
        ("isanonymous", |vm, _| {
            Zval::Bool(
                get_func(&this(vm))
                    .is_some_and(|f| f.flags & (acc::CLOSURE | acc::FAKE_CLOSURE) == acc::CLOSURE),
            )
        }),
        // a disabled function cannot be reflected at all
        ("isdisabled", |_, _| Zval::Bool(false)),
        ("getdoccomment", doc_comment),
        ("getattributes", fa_attrs),
        ("getreturntype", fa_return_type),
        ("hasreturntype", fa_has_return_type),
        ("__tostring", rf_to_string),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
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
        ("isoptional", rp_optional),
        ("getdefaultvalue", rp_default),
        ("isdefaultvalueconstant", rp_default_is_constant),
        ("getdefaultvalueconstantname", rp_default_constant_name),
        ("__construct", rp_construct),
        ("__tostring", rp_to_string),
        ("getclass", rp_get_class),
        ("allowsnull", rp_allows_null),
        ("isarray", rp_is_array),
        ("iscallable", rp_is_callable),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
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
        ("getrawvalue", rprop_get_raw_value),
        ("setrawvalue", rprop_set_raw_value),
        (
            "setrawvaluewithoutlazyinitialization",
            rprop_set_raw_value_no_lazy,
        ),
        ("skiplazyinitialization", rprop_skip_lazy_init),
        ("islazy", rprop_is_lazy),
        ("isinitialized", rprop_is_initialized),
        ("getsettabletype", rprop_get_settable_type),
        ("hashooks", rprop_has_hooks),
        ("gethooks", rprop_get_hooks),
        ("hashook", rprop_has_hook),
        ("gethook", rprop_get_hook),
        ("setvalue", rprop_set_value),
        ("gettype", rprop_type),
        ("hastype", rprop_has_type),
        ("isstatic", rprop_is_static),
        ("ispublic", rprop_public),
        ("isprivate", rprop_private),
        ("isprotected", rprop_protected),
        ("isdefault", rprop_is_default),
        ("isdynamic", rprop_is_dynamic),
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
        ("__tostring", rprop_to_string),
        ("setaccessible", set_accessible),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectiontype",
    methods: &[("__tostring", rnt_string), ("allowsnull", rt_allows_null)],
    create: Some(create),
    no_new: false,
    no_clone: true,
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
    no_clone: true,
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
    no_clone: true,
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
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_ATTRIBUTE: BuiltinClass = BuiltinClass {
    name: "reflectionattribute",
    methods: &[
        ("__construct", ra_construct),
        ("getname", ra_name),
        ("getarguments", ra_args),
        ("newinstance", ra_new_instance),
        ("gettarget", ra_target),
        ("isrepeated", ra_is_repeated),
        ("__tostring", ra_to_string),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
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
        ("hastype", rcc_has_type),
        ("gettype", rcc_get_type),
        ("isdeprecated", rcc_is_deprecated),
        ("getattributes", rcc_get_attributes),
        ("__tostring", rcc_to_string),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_EXCEPTION: BuiltinClass = BuiltinClass {
    name: "reflectionexception",
    methods: &[("__construct", rex_construct)],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- string rendering (`_class_string`, `_function_string`, ...) -----------------------------

/// `zval_get_tmp_string` for the reflection dumps (constants, defaults).
fn zval_text(v: &Zval) -> String {
    match v {
        Zval::Str(s) => s.to_string_lossy(),
        Zval::Bool(true) => "1".into(),
        Zval::Bool(false) => String::new(),
        Zval::Null | Zval::Undef => String::new(),
        Zval::Long(l) => l.to_string(),
        // `_const_string` / `_class_const_string` pass `zero_frac=false`
        Zval::Double(d) => crate::vm::fmt::gcvt(*d, 14, 'E'),
        Zval::Arr(_) => "Array".into(),
        Zval::Obj(_o) => "Object".to_string(), // resolved by the caller
        _ => "Object".into(),
    }
}
/// `zval_type_name`.
fn zval_type_name(v: &Zval) -> &'static str {
    match v {
        Zval::Null | Zval::Undef => "null",
        Zval::Bool(_) => "bool",
        Zval::Long(_) => "int",
        Zval::Double(_) => "float",
        Zval::Str(_) => "string",
        Zval::Arr(_) => "array",
        Zval::Obj(_) => "object",
        Zval::Resource(_) => "resource",
        Zval::Ref(_) => "reference",
        Zval::Indirect(_) => "callable",
    }
}
/// `format_default_value`: `smart_str_append_zval` first, then the
/// array/object/AST fallbacks.
fn default_text(vm: &mut Vm, e: &crate::constexpr::CExpr) -> String {
    use crate::constexpr::CExpr;
    match e {
        // `format_default_value` renders a literal zval itself (`null` → `NULL`)
        CExpr::Lit(v) => format_value(v),
        // parameter defaults keep constants unsubstituted (for
        // `getDefaultValueConstantName`) but still fold arithmetic
        _ => cexpr_text_consts(e, 0, Some(vm), false),
    }
}
/// `ast_export` over a constant expression: `\`-prefixed class names,
/// `new X()`, parenthesised by the same priorities.
///
/// `eval_const_expr` folds the AST before it is stored, so a foldable
/// subtree prints its value (`1 + 2` → `3`, `PHP_INT_MAX` → its number).
/// `vm: None` skips folding (the fallback for a bare `CExpr`).
fn cexpr_text(e: &crate::constexpr::CExpr, prio: i32, vm: Option<&mut Vm>) -> String {
    cexpr_text_consts(e, prio, vm, true)
}
/// `consts`: substitute constants (attribute arguments do, parameter
/// defaults keep them so `getDefaultValueConstantName` still works).
fn cexpr_text_consts(
    e: &crate::constexpr::CExpr,
    prio: i32,
    vm: Option<&mut Vm>,
    consts: bool,
) -> String {
    use crate::constexpr::CExpr;
    let mut vm = vm;
    if let Some(v) = vm.as_deref_mut().and_then(|vm| fold_cexpr(vm, e, consts)) {
        // `format_default_value` on the folded zval: lists drop their keys
        return format_value(&v);
    }
    let bin = |op: &str, p: i32, pl: i32, pr: i32, a: &CExpr, b: &CExpr, vm: Option<&mut Vm>| {
        let s = match vm {
            Some(vm) => format!(
                "{}{}{}",
                cexpr_text(a, pl, Some(vm)),
                op,
                cexpr_text(b, pr, Some(vm))
            ),
            None => format!(
                "{}{}{}",
                cexpr_text(a, pl, None),
                op,
                cexpr_text(b, pr, None)
            ),
        };
        if prio > p { format!("({s})") } else { s }
    };
    let pre = |op: &str, p: i32, pl: i32, a: &CExpr, vm: Option<&mut Vm>| {
        let s = format!("{op}{}", cexpr_text(a, pl, vm));
        if prio > p { format!("({s})") } else { s }
    };
    match e {
        CExpr::Lit(v) => ast_zval_text(v),
        CExpr::Const { name, .. } => name.to_string_lossy(),
        CExpr::ClassConst { class, name, .. } => {
            format!("{}::{}", cexpr_class(class, false), cexpr_name(name, vm))
        }
        CExpr::ClassName(c) => format!("{}::class", cexpr_class(c, false)),
        CExpr::Binary(op, a, b, _) => {
            let (o, p, pl, pr) = super::super::compile::export::binop_info(*op);
            bin(o, p, pl, pr, a, b, vm)
        }
        CExpr::And(a, b) => bin(" && ", 130, 130, 131, a, b, vm),
        CExpr::Or(a, b) => bin(" || ", 120, 120, 121, a, b, vm),
        CExpr::Not(a) => pre("!", 220, 221, a, vm),
        CExpr::BitNot(a) => pre("~", 240, 241, a, vm),
        CExpr::Neg(a) => pre("-", 240, 241, a, vm),
        CExpr::Plus(a) => pre("+", 240, 241, a, vm),
        CExpr::Ternary(c, t, f) => {
            let s = match vm {
                Some(vm) => match t {
                    Some(t) => format!(
                        "{} ? {} : {}",
                        cexpr_text(c, 100, Some(vm)),
                        cexpr_text(t, 101, Some(vm)),
                        cexpr_text(f, 101, Some(vm))
                    ),
                    None => format!(
                        "{} ?: {}",
                        cexpr_text(c, 100, Some(vm)),
                        cexpr_text(f, 101, Some(vm))
                    ),
                },
                None => match t {
                    Some(t) => format!(
                        "{} ? {} : {}",
                        cexpr_text(c, 100, None),
                        cexpr_text(t, 101, None),
                        cexpr_text(f, 101, None)
                    ),
                    None => format!(
                        "{} ?: {}",
                        cexpr_text(c, 100, None),
                        cexpr_text(f, 101, None)
                    ),
                },
            };
            if prio > 100 { format!("({s})") } else { s }
        }
        CExpr::Coalesce(a, b) => bin(" ?? ", 110, 111, 110, a, b, vm),
        CExpr::Array(items, _) => {
            let mut parts = Vec::new();
            for it in items {
                if it.unpack {
                    parts.push(format!("...{}", cexpr_text(&it.val, 20, vm.as_deref_mut())));
                    continue;
                }
                match &it.key {
                    Some(k) => {
                        let ks = match vm.as_deref_mut() {
                            Some(vm) => cexpr_text(k, 20, Some(vm)),
                            None => cexpr_text(k, 20, None),
                        };
                        let vs = cexpr_text(&it.val, 20, vm.as_deref_mut());
                        parts.push(format!("{ks} => {vs}"));
                    }
                    None => parts.push(cexpr_text(&it.val, 20, vm.as_deref_mut())),
                }
            }
            format!("[{}]", parts.join(", "))
        }
        CExpr::Dim(a, i, _) => match vm {
            Some(vm) => {
                let a = cexpr_text(a, 260, Some(vm));
                format!("{a}[{}]", cexpr_text(i, 0, Some(vm)))
            }
            None => format!("{}[{}]", cexpr_text(a, 260, None), cexpr_text(i, 0, None)),
        },
        CExpr::New { class, args } => {
            let mut parts = Vec::new();
            for (n, a) in args {
                let v = cexpr_text(a, 0, vm.as_deref_mut());
                parts.push(match n {
                    Some(n) => format!("{}: {v}", n.to_string_lossy()),
                    None => v,
                });
            }
            format!("new {}({})", cexpr_class(class, true), parts.join(", "))
        }
        CExpr::Prop {
            obj,
            name,
            nullsafe,
            ..
        } => match vm {
            Some(vm) => {
                let o = cexpr_text(obj, 0, Some(vm));
                format!(
                    "{o}{}{}",
                    if *nullsafe { "?->" } else { "->" },
                    cexpr_name(name, Some(vm))
                )
            }
            None => format!(
                "{}{}{}",
                cexpr_text(obj, 0, None),
                if *nullsafe { "?->" } else { "->" },
                cexpr_name(name, None)
            ),
        },
        CExpr::Cast(k, a) => {
            let op = match k {
                php_ast::CastKind::Int => "(int)",
                php_ast::CastKind::Float => "(float)",
                php_ast::CastKind::String => "(string)",
                php_ast::CastKind::Array => "(array)",
                php_ast::CastKind::Object => "(object)",
                php_ast::CastKind::Bool => "(bool)",
                php_ast::CastKind::Null => "(unset)",
                php_ast::CastKind::NonCanonical(_) => {
                    // the AST printer shows the canonical spelling
                    match k {
                        php_ast::CastKind::NonCanonical(php_ast::CanonCast::Int) => "(int)",
                        php_ast::CastKind::NonCanonical(php_ast::CanonCast::Float) => "(float)",
                        php_ast::CastKind::NonCanonical(php_ast::CanonCast::String) => "(string)",
                        _ => "(bool)",
                    }
                }
            };
            pre(op, 240, 241, a, vm)
        }
        CExpr::Closure(f) => format!("Closure({})", f.name.to_string_lossy()),
        // `AST_CALL`/`AST_STATIC_CALL` whose argument list is the
        // `...` of `AST_CALLABLE_CONVERT`
        CExpr::FuncRef { name, attr, .. } => {
            let bs = match attr {
                crate::constexpr::NameAttr::Fq => "\\",
                _ => "",
            };
            format!("{bs}{}(...)", name.to_string_lossy())
        }
        CExpr::StaticMethodRef { class, method, .. } => {
            format!(
                "{}::{}(...)",
                cexpr_class(class, false),
                method.to_string_lossy()
            )
        }
        CExpr::TraitClass => String::new(),
        CExpr::Error(_) => String::new(),
    }
}
/// The `eval_const_expr` / `try_ct_eval_*` subset that produces a
/// plain zval without side effects. Anything dynamic (class constants,
/// `new`, dims on non-literals) keeps its AST spelling.
fn fold_cexpr(vm: &mut Vm, e: &crate::constexpr::CExpr, consts: bool) -> Option<Zval> {
    fold_cexpr_scoped(vm, e, consts, None)
}
/// `scope`: resolves `self::X` while folding a static initializer.
pub(crate) fn fold_cexpr_scoped(
    vm: &mut Vm,
    e: &crate::constexpr::CExpr,
    consts: bool,
    scope: Option<&Rc<ClassEntry>>,
) -> Option<Zval> {
    use crate::constexpr::CExpr;
    let num = |v: &Zval| matches!(v, Zval::Long(_) | Zval::Double(_));
    match e {
        CExpr::Lit(v) => Some(v.clone()),
        CExpr::Binary(op, a, b, _) => {
            let x = fold_cexpr_scoped(vm, a, consts, scope)?;
            let y = fold_cexpr_scoped(vm, b, consts, scope)?;
            let code = crate::compile::expr::binop_code(*op);
            // `binary_op_produces_error`: only the numeric operators
            // throw at compile time; anything else may still fold
            let numeric = matches!(
                op,
                php_ast::BinOp::Add
                    | php_ast::BinOp::Sub
                    | php_ast::BinOp::Mul
                    | php_ast::BinOp::Div
                    | php_ast::BinOp::Pow
                    | php_ast::BinOp::Mod
                    | php_ast::BinOp::Sl
                    | php_ast::BinOp::Sr
                    | php_ast::BinOp::BitOr
                    | php_ast::BinOp::BitAnd
                    | php_ast::BinOp::BitXor
            );
            if numeric && (matches!(x, Zval::Arr(_)) || matches!(y, Zval::Arr(_))) {
                return None;
            }
            if matches!(op, php_ast::BinOp::Concat) {
                if matches!(x, Zval::Arr(_)) || matches!(y, Zval::Arr(_)) {
                    return None;
                }
                return Some(vm.concat(&x, &y));
            }
            if numeric && !(num(&x) || num(&y)) {
                return None;
            }
            if matches!(op, php_ast::BinOp::Div) && crate::vm::ops::to_double(&y) == 0.0 {
                return None;
            }
            let saved = vm.exception.take();
            let r = match op {
                php_ast::BinOp::Greater | php_ast::BinOp::GreaterOrEqual => {
                    vm.binary_op(code, &y, &x)
                }
                _ => vm.binary_op(code, &x, &y),
            };
            let threw = vm.exception.is_some();
            vm.exception = saved;
            if threw { None } else { Some(r) }
        }
        CExpr::Not(a) => {
            let x = fold_cexpr_scoped(vm, a, consts, scope)?;
            Some(Zval::Bool(!vm.is_true(&x)))
        }
        CExpr::BitNot(a) => {
            let x = fold_cexpr_scoped(vm, a, consts, scope)?;
            if matches!(x, Zval::Str(_)) {
                return None;
            }
            let saved = vm.exception.take();
            let r = vm.bw_not(&x);
            let threw = vm.exception.is_some();
            vm.exception = saved;
            if threw { None } else { Some(r) }
        }
        CExpr::Neg(a) | CExpr::Plus(a) => {
            let x = fold_cexpr_scoped(vm, a, consts, scope)?;
            let m = Zval::Long(if matches!(e, CExpr::Neg(_)) { -1 } else { 1 });
            let saved = vm.exception.take();
            let r = vm.binary_op(crate::opcode::Opcode::Mul, &x, &m);
            let threw = vm.exception.is_some();
            vm.exception = saved;
            if threw { None } else { Some(r) }
        }
        CExpr::Ternary(c, t, f) => {
            let cv = fold_cexpr_scoped(vm, c, consts, scope)?;
            if vm.is_true(&cv) {
                match t {
                    Some(t) => fold_cexpr_scoped(vm, t, consts, scope),
                    None => Some(cv),
                }
            } else {
                fold_cexpr_scoped(vm, f, consts, scope)
            }
        }
        CExpr::Coalesce(a, b) => {
            let x = fold_cexpr_scoped(vm, a, consts, scope)?;
            if x.is_null() {
                fold_cexpr_scoped(vm, b, consts, scope)
            } else {
                Some(x)
            }
        }
        CExpr::Array(items, _) => {
            let mut arr = ZArray::new();
            for it in items {
                if it.unpack {
                    return None;
                }
                let v = fold_cexpr_scoped(vm, &it.val, consts, scope)?;
                match &it.key {
                    Some(k) => {
                        let kv = fold_cexpr_scoped(vm, k, consts, scope)?;
                        arr.set(
                            vm.dim_to_key(&kv, crate::vm::execute::DimCtx::ArrayLiteral)?,
                            v,
                        );
                    }
                    None => {
                        arr.push(v)?;
                    }
                }
            }
            Some(Zval::arr(arr))
        }
        // `COMPILE_NO_CONSTANT_SUBSTITUTION` is set for parameter
        // defaults (so `getDefaultValueConstantName` still works); attribute
        // arguments do substitute constants
        // `try_ct_eval_const` looks up the resolved name only: an
        // unqualified name inside a namespace stays unfolded
        CExpr::Const { name, .. } if consts => {
            let saved = vm.exception.take();
            let v = vm.lookup_constant(name.as_bytes(), true);
            let _threw = vm.exception.is_some();
            vm.exception = saved;
            // only a scalar or constant array substitutes; an array holding
            // objects keeps its AST spelling
            match v {
                Some(Zval::Arr(a)) if a.iter().all(|(_, v)| !matches!(&*v, Zval::Obj(_))) => {
                    Some(Zval::Arr(a))
                }
                Some(v) if !matches!(v, Zval::Arr(_)) => Some(v),
                _ => None,
            }
        }
        CExpr::ClassConst { .. } if consts => {
            let saved = vm.exception.take();
            let v = vm.eval_const_expr(e, scope, scope);
            let _threw = vm.exception.is_some();
            vm.exception = saved;
            // `try_ct_eval_class_const` only substitutes a scalar or a
            // constant array; an array of enum cases keeps its AST
            match v {
                Some(v) if !matches!(v, Zval::Arr(_)) => Some(v),
                _ => None,
            }
        }
        CExpr::Const { .. } | CExpr::ClassConst { .. } => None,
        CExpr::Dim(a, i, _) => {
            let c = fold_cexpr_scoped(vm, a, consts, scope)?;
            let k = fold_cexpr_scoped(vm, i, consts, scope)?;
            let Zval::Arr(arr) = &c else { return None };
            let key = vm.dim_to_key(&k, crate::vm::execute::DimCtx::ArrayLiteral)?;
            arr.get(&key).map(|v| v.deref())
        }
        CExpr::Cast(k, a) => {
            let x = fold_cexpr_scoped(vm, a, consts, scope)?;
            if matches!(x, Zval::Arr(_)) {
                return None;
            }
            // `try_ct_eval_cast`: a double→string cast depends on the
            // run-time `precision` setting
            if matches!(k, php_ast::CastKind::String) && matches!(x, Zval::Double(_)) {
                return None;
            }
            let ext = match k {
                php_ast::CastKind::Int => crate::compile::expr::CAST_LONG,
                php_ast::CastKind::Float => crate::compile::expr::CAST_DOUBLE,
                php_ast::CastKind::String => crate::compile::expr::CAST_STRING,
                php_ast::CastKind::Array => crate::compile::expr::CAST_ARRAY,
                php_ast::CastKind::Object => return None,
                php_ast::CastKind::Bool => crate::compile::expr::CAST_BOOL,
                php_ast::CastKind::NonCanonical(c) => match c {
                    php_ast::CanonCast::Int => crate::compile::expr::CAST_LONG,
                    php_ast::CanonCast::Float => crate::compile::expr::CAST_DOUBLE,
                    php_ast::CanonCast::String => crate::compile::expr::CAST_STRING,
                    php_ast::CanonCast::Bool => crate::compile::expr::CAST_BOOL,
                },
                php_ast::CastKind::Null => return None,
            };
            Some(vm.cast(ext, &x))
        }
        _ => None,
    }
}
/// `ast_export_name`: a string node prints without quotes.
fn cexpr_name(e: &crate::constexpr::CExpr, vm: Option<&mut Vm>) -> String {
    match e {
        crate::constexpr::CExpr::Lit(Zval::Str(s)) => s.to_string_lossy(),
        _ => cexpr_text(e, 0, vm),
    }
}
/// `ast_export_ns_name` on a class reference: the const-expr form stores
/// the resolved name with `NAME_FQ`, so every resolved name prints `\`.
/// `new` always takes the resolved form, `Foo::BAR` keeps the bare spelling of
/// an unqualified name at global scope.
fn cexpr_class(c: &crate::constexpr::CClass, is_new: bool) -> String {
    use crate::constexpr::{CClass, NameAttr};
    match c {
        CClass::Named { name, attr } => match (is_new, attr) {
            (true, NameAttr::NotFq) | (_, NameAttr::Fq) => {
                format!("\\{}", name.to_string_lossy())
            }
            (_, NameAttr::Relative) => format!("namespace\\{}", name.to_string_lossy()),
            (false, NameAttr::NotFq) => name.to_string_lossy(),
        },
        CClass::SelfRef => "self".into(),
        CClass::Parent => "parent".into(),
        CClass::Static => "static".into(),
    }
}
/// `ast_export_zval`: nested literals print every array key.
fn ast_zval_text(v: &Zval) -> String {
    match v {
        Zval::Arr(a) => {
            let parts: Vec<String> = a
                .iter()
                .map(|(k, v)| {
                    let ks = match &*k {
                        Key::Int(n) => n.to_string(),
                        Key::Str(s) => ast_str_text(s),
                    };
                    format!("{ks} => {}", ast_zval_text(&v.deref()))
                })
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Zval::Str(s) => ast_str_text(s),
        Zval::Double(d) => crate::vm::fmt::format_double_zero_frac(*d, 14),
        _ => scalar_text(v),
    }
}
/// `ast_export_quoted_str`.
fn ast_str_text(s: &ZStr) -> String {
    if s.as_bytes().iter().any(|&c| c < b' ') {
        format!("\"{}\"", ast_qstr(s.as_bytes(), b'"'))
    } else {
        format!("'{}'", ast_qstr(s.as_bytes(), b'\''))
    }
}
fn ast_qstr(b: &[u8], quote: u8) -> String {
    let mut o = String::new();
    for &c in b {
        if c < b' ' {
            match c {
                b'\n' => o.push_str("\\n"),
                b'\r' => o.push_str("\\r"),
                b'\t' => o.push_str("\\t"),
                0x0c => o.push_str("\\f"),
                0x0b => o.push_str("\\v"),
                0x1b => o.push_str("\\e"),
                _ => o.push_str(&format!(
                    "\\0{}{}",
                    (b'0' + c / 8) as char,
                    (b'0' + c % 8) as char
                )),
            }
        } else {
            if c == quote || c == b'$' || c == b'\\' {
                o.push('\\');
            }
            o.push(c as char);
        }
    }
    o
}
/// `format_default_value`: scalars, enum cases, arrays (recursive), objects.
fn format_value(v: &Zval) -> String {
    match v {
        Zval::Arr(a) => array_text(a),
        // `smart_str_append_zval`: an enum case renders `Class::Case` (slot 0
        // holds the case name)
        Zval::Obj(o) if o.ce().is_enum() => match o.props.borrow().first() {
            Some(Zval::Str(n)) => format!("{}::{}", o.class_name().c_str(), n.to_string_lossy()),
            _ => o.class_name().c_str().to_string(),
        },
        Zval::Obj(o) => format!("object({})", o.class_name().c_str()),
        _ => scalar_text(v),
    }
}
fn array_text(a: &ZArray) -> String {
    let list = a
        .iter()
        .enumerate()
        .all(|(i, (k, _))| matches!(&*k, Key::Int(n) if *n == i as i64));
    let mut parts = Vec::new();
    for (k, v) in a.iter() {
        let vs = format_value(&v.deref());
        if list {
            parts.push(vs);
        } else {
            let ks = match &*k {
                Key::Int(n) => n.to_string(),
                Key::Str(s) => format!("'{}'", escape_str(s)),
            };
            parts.push(format!("{ks} => {vs}"));
        }
    }
    format!("[{}]", parts.join(", "))
}
/// `smart_str_append_scalar`.
fn scalar_text(v: &Zval) -> String {
    match v {
        Zval::Null | Zval::Undef => "NULL".into(),
        Zval::Bool(true) => "true".into(),
        Zval::Bool(false) => "false".into(),
        Zval::Double(d) => crate::vm::fmt::format_double_zero_frac(*d, 14),
        Zval::Long(l) => l.to_string(),
        Zval::Str(s) => format!("'{}'", escape_str(s)),
        _ => zval_text(v),
    }
}
/// `smart_str_append_escaped`: control chars, `\\` and >126 escape; `'` does not.
fn escape_str(s: &[u8]) -> String {
    let mut o = String::new();
    for &c in s {
        match c {
            b'\n' => o.push_str("\\n"),
            b'\r' => o.push_str("\\r"),
            b'\t' => o.push_str("\\t"),
            0x0c => o.push_str("\\f"),
            0x0b => o.push_str("\\v"),
            b'\\' => o.push_str("\\\\"),
            0x1b => o.push_str("\\e"),
            c if !(0x20..=0x7e).contains(&c) => o.push_str(&format!("\\x{c:02X}")),
            c => o.push(c as char),
        }
    }
    o
}
/// Escaping gen_stub's pretty printer produces for a double-quoted literal.
fn arginfo_escape(v: &[u8]) -> String {
    let mut o = String::new();
    for &c in v {
        match c {
            b'\n' => o.push_str("\\n"),
            b'\r' => o.push_str("\\r"),
            b'\t' => o.push_str("\\t"),
            0x0c => o.push_str("\\f"),
            0x0b => o.push_str("\\v"),
            b'\\' => o.push_str("\\\\"),
            b'"' => o.push_str("\\\""),
            c if !(0x20..=0x7e).contains(&c) => o.push_str(&format!("\\x{c:02X}")),
            c => o.push(c as char),
        }
    }
    o
}
fn visibility(f: u32) -> &'static str {
    match f & acc::PPP_MASK {
        acc::PUBLIC => "public",
        acc::PRIVATE => "private",
        acc::PROTECTED => "protected",
        _ => "<visibility error>",
    }
}
/// `_parameter_string`.
fn param_string(vm: &mut Vm, f: &Func, i: usize) -> String {
    let Some(p) = f.params.get(i) else {
        return String::new();
    };
    let required = (i as u32) < f.required;
    let mut s = format!("Parameter #{i} [ ");
    s.push_str(if required {
        "<required> "
    } else {
        "<optional> "
    });
    if let Some(t) = &p.ty {
        s.push_str(&t.to_string_resolved(None, None, None, true));
        s.push(' ');
    }
    if p.by_ref {
        s.push('&');
    }
    if p.variadic {
        s.push_str("...");
    }
    s.push('$');
    s.push_str(&p.name.to_string_lossy());
    if !required && !p.variadic {
        s.push_str(" = ");
        if f.is_user() {
            match &p.default {
                Some(e) => s.push_str(&default_text(vm, e)),
                _ => s.push_str("NULL"),
            }
        } else if let Some(Zval::Str(v)) = p.default.as_ref().and_then(|e| match e {
            crate::constexpr::CExpr::Lit(v) => Some(v),
            _ => None,
        }) {
            // arginfo `default_value` is a double-quoted PHP literal
            s.push('"');
            s.push_str(&arginfo_escape(v));
            s.push('"');
        } else if f.flags & acc::USER_ARG_INFO != 0 {
            // `has_internal_arg_info` is false: there is no fetchable default
            s.push_str("<default>");
        } else {
            // `UNKNOWN` has no arginfo `default_value` (gen_stub's
            // `hasProperDefaultValue`)
            match p.default_text.as_deref() {
                Some(t) if t != "UNKNOWN" => s.push_str(t),
                _ => s.push_str("<default>"),
            }
        }
    }
    s.push_str(" ]");
    s
}
/// `_function_string`.
fn function_string(vm: &mut Vm, f: &Func, scope: Option<&Rc<ClassEntry>>, indent: &str) -> String {
    let mut s = String::new();
    if let Some(d) = &f.doc {
        s.push_str(indent);
        s.push_str(&d.to_string_lossy());
        s.push('\n');
    }
    s.push_str(indent);
    s.push_str(if f.is_closure() {
        "Closure [ "
    } else if f.scope.is_some() {
        "Method [ "
    } else {
        "Function [ "
    });
    s.push_str(if f.is_user() { "<user" } else { "<internal" });
    if f.flags & acc::DEPRECATED != 0 {
        s.push_str(", deprecated");
    }
    if !f.is_user()
        && let Some(m) = func_module(vm, f)
    {
        s.push(':');
        s.push_str(m);
    }
    if let Some(sc) = scope
        && let Some(id) = f.scope
    {
        let own = crate::class::class_by_id(id);
        if own.id != sc.id {
            s.push_str(&format!(", inherits {}", own.name.to_string_lossy()));
        } else if let Some(p) = &own.parent
            && let Some(o) = method(p, &f.name.to_ascii_lowercase())
            && o.scope != Some(own.id)
            && o.flags & acc::PRIVATE == 0
        {
            let os = o.scope.map(crate::class::class_by_id);
            s.push_str(&format!(
                ", overwrites {}",
                os.map(|c| c.name.to_string_lossy()).unwrap_or_default()
            ));
        }
    }
    if let Some(proto) = prototype_of(f, scope) {
        s.push_str(&format!(", prototype {}", proto.name.to_string_lossy()));
    }
    if f.flags & acc::CTOR != 0 {
        s.push_str(", ctor");
    }
    s.push_str("> ");
    if f.flags & acc::ABSTRACT != 0 {
        s.push_str("abstract ");
    }
    if f.flags & acc::FINAL != 0 {
        s.push_str("final ");
    }
    if f.is_static() {
        s.push_str("static ");
    }
    if f.scope.is_some() {
        s.push_str(visibility(f.flags));
        s.push_str(" method ");
    } else {
        s.push_str("function ");
    }
    if f.returns_ref() {
        s.push('&');
    }
    s.push_str(&f.name.to_string_lossy());
    s.push_str(" ] {\n");
    if f.is_user()
        && let Some(oa) = f.op_array()
    {
        // the declaration's end line, not the last statement's
        s.push_str(&format!(
            "{indent}  @@ {} {} - {}\n",
            oa.filename.to_string_lossy(),
            oa.line_start,
            f.line_end
        ));
    }
    // `_function_parameter_string`: internal arginfo is always allocated
    // (gen_stub emits an empty block); user functions have `arg_info == NULL`
    // when they declare neither parameters nor a return type, and the
    // synthesized closure `__invoke` is USER_ARG_INFO
    let has_arg_info = !f.params.is_empty()
        || f.ret_type.is_some()
        || (!f.is_user() && f.flags & acc::USER_ARG_INFO == 0);
    if has_arg_info {
        s.push_str(&format!(
            "\n{indent}  - Parameters [{}] {{\n",
            f.params.len()
        ));
        for i in 0..f.params.len() {
            s.push_str(indent);
            s.push_str("    ");
            s.push_str(&param_string(vm, f, i));
            s.push('\n');
        }
        s.push_str(indent);
        s.push_str("  }\n");
    }
    if let Some(t) = &f.ret_type {
        s.push_str(indent);
        s.push_str(if f.is_tentative_return() {
            "  - Tentative return [ "
        } else {
            "  - Return [ "
        });
        s.push_str(&t.to_string_resolved(None, None, None, true));
        s.push_str(" ]\n");
    }
    s.push_str(indent);
    s.push_str("}\n");
    s
}
/// `fptr->common.prototype` (`do_inheritance_check_on_method`): the parent
/// entry's own prototype, else the parent itself; each interface that declares
/// the method overrides it (`duplicate_function`).
fn prototype_of(f: &Func, lookup: Option<&Rc<ClassEntry>>) -> Option<Rc<ClassEntry>> {
    // `intern->ce` is the class the method was looked up on. An inherited
    // method's own scope misses interfaces implemented only by the subclass
    // (`duplicate_function` copies the prototype from that class).
    let start = match lookup {
        Some(c) => c.clone(),
        None => crate::class::class_by_id(f.scope?),
    };
    let p = prototype_in(&start, &f.name.to_ascii_lowercase(), 0);
    // constructors only have a prototype when it is abstract
    if f.flags & acc::CTOR != 0 && p.as_ref().is_some_and(|c| !c.is_abstract()) {
        return None;
    }
    p
}
/// The class entry governing `f`'s prototype (`fptr->common.prototype`).
pub(crate) fn prototype_class(f: &Func) -> Option<Rc<ClassEntry>> {
    let ce = crate::class::class_by_id(f.scope?);
    prototype_in(&ce, &f.name.to_ascii_lowercase(), 0)
}
/// `do_inheritance_check_on_method`'s `proto`, resolved to the method itself.
/// PHP tests `proto->common.fn_flags & ACC_ABSTRACT`, i.e. the *method*,
/// not whether its declaring class is abstract: an abstract class may declare
/// a concrete constructor, which is still skipped by the constructor checks.
pub(crate) fn prototype_method(f: &Func) -> Option<FuncRef> {
    let ce = prototype_class(f)?;
    method(&ce, f.name.to_ascii_lowercase().as_bytes())
}
fn prototype_in(ce: &Rc<ClassEntry>, lc: &ZStr, depth: u32) -> Option<Rc<ClassEntry>> {
    if depth > 32 {
        return None;
    }
    let m = method(ce, lc.as_bytes())?;
    let mut proto = if m.scope == Some(ce.id) {
        // declared here: the nearest ancestor entry decides
        let mut cur = ce.parent.clone();
        let mut found = None;
        while let Some(c) = cur {
            if let Some(pm) = method(&c, lc.as_bytes()) {
                if pm.flags & acc::PRIVATE == 0 || pm.is_abstract() {
                    found = prototype_in(&c, lc, depth + 1)
                        .or_else(|| pm.scope.map(crate::class::class_by_id));
                }
                break;
            }
            cur = c.parent.clone();
        }
        found
    } else {
        // inherited: the copy keeps the declaring entry's prototype, which
        // stays NULL when nothing above it declares the method
        ce.parent
            .as_ref()
            .and_then(|p| prototype_in(p, lc, depth + 1))
    };
    // interface-to-interface inheritance only duplicates the entry; it never
    // sets a prototype (do_inherit_method's is_interface path). A method that
    // entered the class from an interface keeps its NULL prototype too.
    let from_interface = m
        .scope
        .is_some_and(|id| crate::class::class_by_id(id).is_interface());
    for ic in &ce.interfaces {
        if !ce.is_interface() && !from_interface && ic.methods.contains_key(lc) {
            proto = prototype_in(ic, lc, depth + 1)
                .or_else(|| ic.methods[lc].scope.map(crate::class::class_by_id));
        }
    }
    proto
}
fn func_module(vm: &mut Vm, f: &Func) -> Option<&'static str> {
    if let FuncBody::Native(binding) = f.body {
        return Some(binding.module);
    }
    if f.trait_scope.is_some()
        && matches!(f.body, FuncBody::Builtin(_))
        && let Some((origin, _)) = f.declaration_origin()
    {
        let declaring = crate::class::class_by_id(origin);
        if declaring.is_internal() {
            return vm
                .extension_registry()
                .class_owner(declaring.lcname.as_bytes());
        }
    }

    // an internal method belongs to its declaring class's module; one added to
    // a user class by the engine (enum `cases`) has none
    match f.scope {
        Some(id) => {
            let ce = crate::class::class_by_id(id);
            // the synthesized closure `__invoke` has `module = 0`
            if ce.lcname.as_bytes() == b"closure"
                && f.name.as_bytes().eq_ignore_ascii_case(b"__invoke")
            {
                return None;
            }
            ce.is_internal()
                .then(|| vm.extension_registry().class_owner(ce.lcname.as_bytes()))
                .flatten()
        }
        None if matches!(f.body, FuncBody::Builtin(_)) => {
            let name = f.name.to_ascii_lowercase();
            vm.extension_registry()
                .function_owner(&name)
                .or_else(|| super::declarations::module_name(&name))
        }
        None => None,
    }
}
/// `_class_const_string`.
fn class_const_string(vm: &mut Vm, name: &ZStr, c: &Rc<ClassConst>, indent: &str) -> String {
    let Some(v) = vm.const_value(&crate::class::class_by_id(c.ce), c) else {
        return String::new();
    };
    let final_ = if c.flags & acc::FINAL != 0 {
        "final "
    } else {
        ""
    };
    let ty = match &c.ty {
        Some(t) => t.to_string_resolved(None, None, None, true),
        None => zval_type_name(&v).to_string(),
    };
    let mut s = String::new();
    if let Some(d) = &c.doc {
        s.push_str(indent);
        s.push_str(&d.to_string_lossy());
        s.push('\n');
    }
    s.push_str(&format!(
        "{indent}Constant [ {}{} {} {} ] {{ ",
        final_,
        visibility(c.flags),
        ty,
        name.to_string_lossy()
    ));
    s.push_str(&zval_text(&v));
    s.push_str(" }\n");
    s
}
/// `_enum_case_string`.
fn enum_case_string(vm: &mut Vm, name: &ZStr, c: &Rc<ClassConst>, indent: &str) -> String {
    let owner = crate::class::class_by_id(c.ce);
    let mut s = String::new();
    if let Some(d) = &c.doc {
        s.push_str(indent);
        s.push_str(&d.to_string_lossy());
        s.push('\n');
    }
    s.push_str(&format!("{indent}Case {}", name.to_string_lossy()));
    if owner.enum_backing == 0 {
        s.push('\n');
        return s;
    }
    if let Some(o) = vm.const_value(&owner, c)
        && let Zval::Obj(e) = &o
    {
        let v = crate::builtins::enums::case_value(e);
        s.push_str(" = ");
        s.push_str(&zval_text(&v));
        s.push('\n');
    }
    s
}
/// `_property_string`.
fn property_string(vm: &mut Vm, p: &PropInfoRef, name: Option<&ZStr>, indent: &str) -> String {
    let mut s = String::new();
    if let Some(d) = &p.doc {
        s.push_str(indent);
        s.push_str(&d.to_string_lossy());
        s.push('\n');
    }
    s.push_str(&format!("{indent}Property [ "));
    if p.flags & acc::ABSTRACT != 0 {
        s.push_str("abstract ");
    }
    if p.flags & acc::FINAL != 0 {
        s.push_str("final ");
    }
    s.push_str(visibility(p.flags));
    s.push(' ');
    match p.flags & PPP_SET_MASK {
        acc::PRIVATE_SET => s.push_str("private(set) "),
        acc::PROTECTED_SET => s.push_str("protected(set) "),
        _ => {}
    }
    if p.is_static() {
        s.push_str("static ");
    }
    if p.is_readonly() {
        s.push_str("readonly ");
    }
    if p.is_virtual() {
        s.push_str("virtual ");
    }
    if let Some(t) = &p.ty {
        s.push_str(&t.to_string_resolved(None, None, None, true));
        s.push(' ');
    }
    s.push('$');
    s.push_str(&name.unwrap_or(&p.name).to_string_lossy());
    // an untyped backed hooked property has no default expression but still
    // reports NULL (`verify_hooked_property`); a typed one reports none
    let hooked_untyped = p.has_hooks() && !p.is_virtual() && p.ty.is_none();
    if (p.has_default || hooked_untyped) && !p.is_virtual() {
        let ce = crate::class::class_by_id(p.ce);
        // clone out of the RefCell: materializing defaults borrows it mutably
        let dflt = p.default.borrow().clone();
        let v = match (&dflt, p.is_static()) {
            (Some(e), _) => vm.eval_const_expr(e, Some(&ce), None),
            (None, true) => vm
                .init_statics(&ce)
                .then(|| ce.statics.get(p.slot as usize).map(|c| c.borrow().deref()))
                .flatten(),
            (None, false) => {
                vm.init_class_defaults(&ce);
                ce.defaults.borrow().get(p.slot as usize).map(|v| v.deref())
            }
        };
        s.push_str(" = ");
        s.push_str(
            &v.as_ref()
                .map(format_value)
                .unwrap_or_else(|| "NULL".into()),
        );
    }
    if p.has_hooks() {
        s.push_str(" {");
        for (i, label) in [(0usize, " get;"), (1, " set;")] {
            if let Some(h) = &p.hooks[i] {
                if h.flags & acc::FINAL != 0 {
                    s.push_str(" final");
                }
                s.push_str(label);
            }
        }
        s.push_str(" }");
    }
    s.push_str(" ]\n");
    s
}
/// `_class_string`.
fn class_string(vm: &mut Vm, ce: &Rc<ClassEntry>, obj: Option<&ZObj>, indent: &str) -> String {
    let sub = format!("{indent}    ");
    let mut s = String::new();
    if let Some(d) = &ce.doc {
        s.push_str(indent);
        s.push_str(&d.to_string_lossy());
        s.push('\n');
    }
    if obj.is_some() {
        s.push_str(&format!("{indent}Object of class [ "));
    } else {
        let kind = if ce.is_interface() {
            "Interface"
        } else if ce.is_trait() {
            "Trait"
        } else if ce.is_enum() {
            "Enum"
        } else {
            "Class"
        };
        s.push_str(&format!("{indent}{kind} [ "));
    }
    if ce.is_internal() {
        s.push_str("<internal");
        if let Some(m) = vm.extension_registry().class_owner(ce.lcname.as_bytes()) {
            s.push(':');
            s.push_str(m);
        }
    } else {
        s.push_str("<user");
    }
    s.push_str("> ");
    if is_iterateable(ce) {
        s.push_str("<iterateable> ");
    }
    if ce.is_interface() {
        s.push_str("interface ");
    } else if ce.is_trait() {
        s.push_str("trait ");
    } else if ce.is_enum() {
        s.push_str("enum ");
    } else {
        if ce.is_abstract() {
            s.push_str("abstract ");
        }
        if ce.is_final() {
            s.push_str("final ");
        }
        if ce.flags & cflags::READONLY != 0 {
            s.push_str("readonly ");
        }
        s.push_str("class ");
    }
    s.push_str(&ce.name.to_string_lossy());
    if let Some(p) = &ce.parent {
        s.push_str(&format!(" extends {}", p.name.to_string_lossy()));
    }
    if ce.is_enum() && ce.enum_backing != 0 {
        s.push_str(if ce.enum_backing & mask::STRING != 0 {
            ": string"
        } else {
            ": int"
        });
    }
    if !ce.interfaces.is_empty() {
        let word = if ce.is_interface() {
            " extends "
        } else {
            " implements "
        };
        let names: Vec<String> = ce
            .interfaces
            .iter()
            .map(|i| i.name.to_string_lossy())
            .collect();
        s.push_str(word);
        s.push_str(&names.join(", "));
    }
    s.push_str(" ] {\n");
    if !ce.is_internal() {
        s.push_str(&format!(
            "{indent}  @@ {} {}-{}\n",
            ce.filename
                .as_ref()
                .map(|f| f.to_string_lossy())
                .unwrap_or_default(),
            ce.line_start,
            ce.line_end
        ));
    }

    let consts = constants_of(ce);
    let (cases, plain): (Vec<_>, Vec<_>) =
        consts.iter().partition(|(_, k)| k.flags & acc::CASE != 0);
    if !cases.is_empty() {
        s.push('\n');
        s.push_str(&format!("{indent}  - Enum cases [{}] {{\n", cases.len()));
        for (n, k) in &cases {
            s.push_str(&enum_case_string(vm, n, k, &sub));
        }
        s.push_str(&format!("{indent}  }}\n"));
    }
    s.push('\n');
    s.push_str(&format!("{indent}  - Constants [{}] {{\n", plain.len()));
    for (n, k) in &plain {
        s.push_str(&class_const_string(vm, n, k, &sub));
    }
    s.push_str(&format!("{indent}  }}\n"));

    let visible = |p: &PropInfo| p.flags & acc::PRIVATE == 0 || p.ce == ce.id;
    let statics: Vec<_> = ce
        .props
        .iter()
        .filter(|(_, p)| p.is_static() && visible(p))
        .collect();
    s.push_str(&format!(
        "\n{indent}  - Static properties [{}] {{\n",
        statics.len()
    ));
    for (_, p) in &statics {
        s.push_str(&property_string(vm, p, None, &sub));
    }
    s.push_str(&format!("{indent}  }}\n"));

    let static_methods: Vec<_> = ce
        .methods
        .values()
        .filter(|f| f.is_static() && (f.flags & acc::PRIVATE == 0 || f.scope == Some(ce.id)))
        .collect();
    s.push_str(&format!(
        "\n{indent}  - Static methods [{}] {{",
        static_methods.len()
    ));
    if static_methods.is_empty() {
        s.push('\n');
    } else {
        for f in &static_methods {
            s.push('\n');
            s.push_str(&function_string(vm, f, Some(ce), &sub));
        }
    }
    s.push_str(&format!("{indent}  }}\n"));

    let shadows = ce
        .props
        .values()
        .filter(|p| p.flags & acc::PRIVATE != 0 && p.ce != ce.id)
        .count();
    let statics_n = statics.len();
    let props: Vec<_> = ce
        .props
        .iter()
        .filter(|(_, p)| !p.is_static() && visible(p))
        .collect();
    let _ = shadows;
    let _ = statics_n;
    s.push_str(&format!("\n{indent}  - Properties [{}] {{\n", props.len()));
    for (_, p) in &props {
        s.push_str(&property_string(vm, p, None, &sub));
    }
    s.push_str(&format!("{indent}  }}\n"));

    if let Some(o) = obj {
        let mut dyn_str = String::new();
        let mut n = 0;
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, _) in d.iter() {
                let Key::Str(name) = &*k else { continue };
                if name.is_empty() || name[0] == 0 {
                    continue;
                }
                if !ce.props.contains_key(name.as_bytes()) {
                    n += 1;
                    dyn_str.push_str(&format!(
                        "{sub}Property [ <dynamic> public ${} ]\n",
                        name.to_string_lossy()
                    ));
                }
            }
        }
        s.push_str(&format!("\n{indent}  - Dynamic properties [{}] {{\n", n));
        s.push_str(&dyn_str);
        s.push_str(&format!("{indent}  }}\n"));
    }

    let methods: Vec<_> = ce
        .methods
        .values()
        .filter(|f| !f.is_static() && (f.flags & acc::PRIVATE == 0 || f.scope == Some(ce.id)))
        .collect();
    let mut body = String::new();
    let mut count = 0;
    for f in &methods {
        body.push('\n');
        body.push_str(&function_string(vm, f, Some(ce), &sub));
        count += 1;
    }
    s.push_str(&format!("\n{indent}  - Methods [{}] {{", count));
    s.push_str(&body);
    if count == 0 {
        s.push('\n');
    }
    s.push_str(&format!("{indent}  }}\n"));

    s.push_str(&format!("{indent}}}\n"));
    s
}
/// `ce->get_iterator != NULL`: Iterator/IteratorAggregate implementors, plus
/// any class with a hooked property.
fn is_iterateable(ce: &Rc<ClassEntry>) -> bool {
    is_iterator_like(ce) || ce.props.values().any(|p| p.has_hooks())
}
/// The `user_it_get_*` half of `get_iterator`: only classes get one, and
/// the hooked-object iterator is not counted.
fn is_iterator_like(ce: &Rc<ClassEntry>) -> bool {
    !ce.is_interface()
        && !ce.is_trait()
        && ["iterator", "iteratoraggregate"]
            .iter()
            .any(|n| ce.is_subclass_of_name(n.as_bytes()))
}

fn print_string(vm: &mut Vm, text: String) -> Zval {
    let _ = vm;
    Zval::Str(ZStr::new(text.into_bytes()))
}
fn rc_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let obj = data(&this(vm), |d| d.obj.clone());
    let s = class_string(vm, &ce, obj.as_ref(), "");
    print_string(vm, s)
}
fn rm_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let ce = get_class(&this(vm));
    let s = function_string(vm, &f, ce.as_ref(), "");
    print_string(vm, s)
}
fn rf_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let s = function_string(vm, &f, None, "");
    print_string(vm, s)
}
fn rprop_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let o = this(vm);
    let Some(name) = prop_ref_name(&o) else {
        return Zval::Null;
    };
    let s = match get_prop(&this(vm)) {
        // a dynamic property has no property_info
        None => format!(
            "Property [ <dynamic> public ${} ]\n",
            name.to_string_lossy()
        ),
        Some(p) => property_string(vm, &p, Some(&name), ""),
    };
    print_string(vm, s)
}
fn rcc_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let pair = data(&this(vm), |d| d.k.clone());
    let Some((ce, k)) = pair else {
        return Zval::Null;
    };
    let _ = ce;
    let Some(name) = rcc_prop_name(vm) else {
        return Zval::Null;
    };
    let s = class_const_string(vm, &name, &k, "");
    print_string(vm, s)
}
fn rp_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    let i = get_param(&this(vm)).unwrap_or(0);
    let s = param_string(vm, &f, i);
    print_string(vm, s)
}

// ---- class metadata --------------------------------------------------------------------------

fn rc_is_internal(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.is_internal()))
}
fn rc_is_user_defined(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| !c.is_internal()))
}
fn rc_is_interface(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.is_interface()))
}
fn rc_is_trait(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.is_trait()))
}
fn rc_is_enum(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.is_enum()))
}
fn rc_is_abstract(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.is_abstract()))
}
fn rc_is_final(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.is_final()))
}
fn rc_is_readonly(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.flags & cflags::READONLY != 0))
}
fn rc_is_anonymous(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.flags & cflags::ANON != 0))
}
fn rc_modifiers(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // ACC_FINAL 32, ACC_EXPLICIT_ABSTRACT_CLASS 64, ACC_READONLY_CLASS 65536
    Zval::Long(get_class(&this(vm)).map_or(0, |c| {
        let mut m = 0;
        if c.is_final() {
            m |= 32;
        }
        if c.flags & cflags::ABSTRACT != 0 {
            m |= 64;
        }
        if c.flags & cflags::READONLY != 0 {
            m |= 65536;
        }
        m
    }))
}
fn rc_is_iterable(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // interfaces, traits and abstract classes are never "iterable"
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| {
        !c.is_interface()
            && !c.is_trait()
            && !c.is_abstract()
            && (is_iterator_like(&c) || c.is_subclass_of_name(b"traversable"))
    }))
}
fn rc_get_file_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_class(&this(vm)) {
        Some(c) if !c.is_internal() => c
            .filename
            .clone()
            .map(Zval::Str)
            .unwrap_or(Zval::Bool(false)),
        _ => Zval::Bool(false),
    }
}
fn rc_get_start_line(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_class(&this(vm)) {
        Some(c) if !c.is_internal() => Zval::Long(c.line_start as i64),
        _ => Zval::Bool(false),
    }
}
fn rc_get_end_line(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_class(&this(vm)) {
        Some(c) if !c.is_internal() => Zval::Long(c.line_end as i64),
        _ => Zval::Bool(false),
    }
}
fn rc_get_constructor(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(f) = ce.magic.ctor.clone() else {
        return Zval::Null;
    };
    if f.flags & acc::PRIVATE != 0 && f.scope != Some(ce.id) {
        return Zval::Null;
    }
    method_object(vm, ce, f)
}
fn rc_get_parent_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_class(&this(vm)).and_then(|c| c.parent.clone()) {
        Some(p) => class_object(vm, p),
        None => Zval::Bool(false),
    }
}
fn rc_get_interfaces(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for i in &ce.interfaces {
        out.set(Key::Str(i.name.clone()), class_object(vm, i.clone()));
    }
    Zval::arr(out)
}
fn rc_get_interface_names(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    Zval::arr(
        ce.interfaces
            .iter()
            .map(|i| Zval::Str(i.name.clone()))
            .collect(),
    )
}
fn rc_get_traits(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for t in &ce.traits {
        out.set(Key::Str(t.name.clone()), class_object(vm, t.clone()));
    }
    Zval::arr(out)
}
fn rc_get_trait_names(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    Zval::arr(
        ce.traits
            .iter()
            .map(|t| Zval::Str(t.name.clone()))
            .collect(),
    )
}
fn rc_get_trait_aliases(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for (alias, target) in &ce.trait_aliases {
        out.set(Key::Str(alias.clone()), Zval::Str(target.clone()));
    }
    Zval::arr(out)
}
fn rc_get_static_properties(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    // `update_class_constants(ce)`: a typed constant's value is checked
    // before any static property is read
    if !vm.update_class_constants(&ce) {
        return Zval::Null;
    }
    if !vm.init_statics(&ce) {
        return Zval::Null;
    }
    let mut out = ZArray::new();
    for (name, p) in &ce.props {
        if !p.is_static() {
            continue;
        }
        if p.flags & acc::PRIVATE != 0 && p.ce != ce.id {
            continue;
        }
        let v = ce
            .statics
            .get(p.slot as usize)
            .map(|c| c.borrow().deref())
            .unwrap_or(Zval::Null);
        if v.is_undef() {
            continue;
        }
        out.set(Key::Str(name.clone()), v);
    }
    Zval::arr(out)
}
fn rc_get_default_properties(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    if !vm.ensure_class_constants(&ce) || !vm.init_statics(&ce) {
        return Zval::Null;
    }
    let mut out = ZArray::new();
    // `add_class_vars(ce, 1)` then `(ce, 0)`: statics first
    for (name, p) in ce
        .props
        .iter()
        .filter(|(_, p)| p.is_static())
        .chain(ce.props.iter().filter(|(_, p)| !p.is_static()))
    {
        if p.flags & acc::PRIVATE != 0 && p.ce != ce.id {
            continue;
        }
        if !p.has_default || p.is_virtual() {
            continue;
        }
        let v = if p.is_static() {
            // add_class_vars resolves a copy of the declared expression in
            // the reflected class, independent of the writable static cell.
            let default = p.default.borrow().clone();
            match default {
                Some(crate::constexpr::CExpr::Lit(v)) => Some(v),
                Some(e) => {
                    let Some(v) = vm.eval_const_expr(&e, Some(&ce), None) else {
                        return Zval::Null;
                    };
                    Some(v)
                }
                None => Some(Zval::Null),
            }
        } else {
            ce.defaults.borrow().get(p.slot as usize).cloned()
        };
        if let Some(v) = v
            && !v.is_undef()
        {
            out.set(Key::Str(name.clone()), v.deref());
        }
    }
    Zval::arr(out)
}
fn rc_get_static_property_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let has_default = has_arg(args, 1);
    // `std_get_static_property(..., BP_VAR_IS)` never throws for the
    // uninitialized case; the method reports it itself (without "static")
    match ce
        .props
        .get(name.as_bytes())
        .filter(|p| p.is_static())
        .cloned()
    {
        Some(p) => {
            let decl = crate::class::class_by_id(p.ce);
            vm.init_statics(&decl);
            let v = decl
                .statics
                .get(p.slot as usize)
                .map(|c| c.borrow().deref())
                .unwrap_or(Zval::Null);
            if v.is_undef() {
                if has_default {
                    return arg(args, 1);
                }
                vm.throw_error(
                    "Error",
                    format!(
                        "Typed property {}::${} must not be accessed before initialization",
                        ce.name.to_string_lossy(),
                        name.to_string_lossy()
                    ),
                );
                return Zval::Null;
            }
            v
        }
        None => {
            if has_default {
                return arg(args, 1);
            }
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
fn rc_set_static_property_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let value = arg(args, 1);
    match ce
        .props
        .get(name.as_bytes())
        .filter(|p| p.is_static())
        .cloned()
    {
        Some(p) => {
            let owner = crate::class::class_by_id(p.ce);
            vm.init_statics(&owner);
            let Some(c) = owner.statics.get(p.slot as usize) else {
                return Zval::Null;
            };
            // Coerce typed property values before reading the static slot so
            // side effects in __toString() (such as rebinding the static
            // property to a new reference) are observed by the write (GH-24729).
            let value = match &p.ty {
                Some(t) => match vm.coerce_prop_value_strict(&p, t, value, false) {
                    Some(v) => v,
                    None => return Zval::Null,
                },
                None => value,
            };
            let target = c.borrow().clone();
            match target {
                Zval::Ref(r) => {
                    vm.assign_to_typed_ref(&r, value);
                }
                _ => {
                    *c.borrow_mut() = value;
                }
            }
        }
        None => vm.throw_error(
            "ReflectionException",
            format!(
                "Class {} does not have a property named {}",
                ce.name.to_string_lossy(),
                name.to_string_lossy()
            ),
        ),
    }
    Zval::Null
}
fn rc_get_extension_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_class(&this(vm)) {
        Some(c) if c.is_internal() => vm
            .extension_registry()
            .class_owner(c.lcname.as_bytes())
            .map(|m| Zval::Str(ZStr::from_slice(m.as_bytes())))
            .unwrap_or(Zval::Bool(false)),
        _ => Zval::Bool(false),
    }
}
fn rc_get_extension(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_class(&this(vm)) {
        Some(c) if c.is_internal() => {
            match vm.extension_registry().class_owner(c.lcname.as_bytes()) {
                Some(m) => extension_object(vm, m),
                None => Zval::Null,
            }
        }
        _ => Zval::Null,
    }
}
fn rc_in_namespace(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.name.contains(&b'\\')))
}
fn rc_get_namespace_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(c) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    match c.name.iter().rposition(|&b| b == b'\\') {
        Some(p) => Zval::Str(ZStr::from_slice(&c.name[..p])),
        None => Zval::Str(ZStr::new(Vec::new())),
    }
}
fn rc_get_short_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(c) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let after = c
        .name
        .iter()
        .rposition(|&b| b == b'\\')
        .map(|p| p + 1)
        .unwrap_or(0);
    // anonymous classes report everything after the NUL byte
    match c.name.iter().position(|&b| b == 0) {
        Some(z) => Zval::Str(ZStr::from_slice(&c.name[z + 1..])),
        None => Zval::Str(ZStr::from_slice(&c.name[after..])),
    }
}
fn fa_get_file_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)).and_then(|f| f.op_array().map(|o| o.filename.clone())) {
        Some(f) => Zval::Str(f),
        None => Zval::Bool(false),
    }
}
fn fa_get_start_line(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)).filter(|f| f.is_user()) {
        Some(f) => Zval::Long(f.line_start as i64),
        None => Zval::Bool(false),
    }
}
fn fa_get_end_line(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)).filter(|f| f.is_user()) {
        Some(f) => Zval::Long(f.line_end as i64),
        None => Zval::Bool(false),
    }
}
fn fa_get_extension_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)) {
        Some(f) if !f.is_user() => func_module(vm, &f)
            .map(|m| Zval::Str(ZStr::from_slice(m.as_bytes())))
            .unwrap_or(Zval::Bool(false)),
        _ => Zval::Bool(false),
    }
}
fn fa_get_extension(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match get_func(&this(vm)) {
        Some(f) if !f.is_user() => match func_module(vm, &f) {
            Some(m) => extension_object(vm, m),
            None => Zval::Null,
        },
        _ => Zval::Null,
    }
}
fn fa_in_namespace(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // a closure is not inside a namespace
    Zval::Bool(
        get_func(&this(vm)).is_some_and(|f| {
            !f.name.as_bytes().starts_with(b"{closure:") && f.name.contains(&b'\\')
        }),
    )
}
fn fa_get_namespace_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    // a closure is not inside a namespace
    if f.name.as_bytes().starts_with(b"{closure:") {
        return Zval::Str(ZStr::new(Vec::new()));
    }
    match f.name.iter().rposition(|&b| b == b'\\') {
        Some(p) => Zval::Str(ZStr::from_slice(&f.name[..p])),
        None => Zval::Str(ZStr::new(Vec::new())),
    }
}
fn fa_get_short_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    // a closure is not inside a namespace, so its short name is the whole
    // `{closure:Ns\Class::method():line}` string
    if f.name.as_bytes().starts_with(b"{closure:") {
        return Zval::Str(f.name.clone());
    }
    let after = f
        .name
        .iter()
        .rposition(|&b| b == b'\\')
        .map(|p| p + 1)
        .unwrap_or(0);
    Zval::Str(ZStr::from_slice(&f.name[after..]))
}
fn fa_get_static_variables(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return empty();
    };
    let storage = match data(&this(vm), |d| d.obj.clone()) {
        Some(c) => match Vm::closure_data(&c, |d| d.statics.clone()) {
            Some(v) => v,
            None => f.statics.clone(),
        },
        None => f.statics.clone(),
    };
    let mut out = ZArray::new();
    if let Some(oa) = f.op_array() {
        for (i, s) in oa.statics.iter().enumerate() {
            // An unrun static holds the folded initializer, or an unevaluated
            // constant AST (which dumps as NULL) when it needs run time.
            // `hash_copy(…, zval_add_ref)`: the copy is one more holder,
            // so a reference only the table held is no longer shared and
            // `var_dump` shows it by value, as PHP does.
            let v = match storage.borrow().get(i) {
                Some(v) if !v.is_undef() => match v {
                    Zval::Ref(r) if r.refcount() == 1 => r.get(),
                    v => v.clone(),
                },
                _ => match &s.init {
                    Some(e) => {
                        let scope = f.scope.map(crate::class::class_by_id);
                        fold_cexpr_scoped(vm, e, true, scope.as_ref()).unwrap_or(Zval::Null)
                    }
                    None => Zval::Null,
                },
            };
            out.set(Key::Str(s.name.clone()), v);
        }
    }
    Zval::arr(out)
}
fn fa_get_closure_this(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match data(&this(vm), |d| d.obj.clone()) {
        Some(c) => match Vm::closure_data(&c, |d| d.this.clone()) {
            Some(Some(t)) => Zval::Obj(t),
            _ => Zval::Null,
        },
        None => Zval::Null,
    }
}
fn fa_get_closure_scope_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let scope = match data(&this(vm), |d| d.obj.clone()) {
        Some(c) => Vm::closure_data(&c, |d| d.scope.clone()).flatten(),
        None => None,
    }
    .or_else(|| {
        get_func(&this(vm))
            .and_then(|f| f.scope)
            .map(crate::class::class_by_id)
    });
    match scope {
        Some(c) => class_object(vm, c),
        None => Zval::Null,
    }
}
fn fa_get_closure_called_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let c = match data(&this(vm), |d| d.obj.clone()) {
        Some(c) => c,
        None => return Zval::Null,
    };
    let called = Vm::closure_data(&c, |d| d.called_scope.clone()).flatten();
    let scope = Vm::closure_data(&c, |d| d.scope.clone()).flatten();
    match called.or(scope) {
        Some(c) => class_object(vm, c),
        None => Zval::Null,
    }
}
fn fa_get_closure_used_variables(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return empty();
    };
    let Some(c) = data(&this(vm), |d| d.obj.clone()) else {
        return empty();
    };
    let statics = Vm::closure_data(&c, |d| d.statics.borrow().clone()).unwrap_or_default();
    let mut out = ZArray::new();
    if let Some(oa) = f.op_array() {
        // only the `use()`/arrow-fn captures, not `static $x` declarations
        for (i, s) in oa.statics.iter().enumerate() {
            if !s.bound {
                continue;
            }
            let v = statics.get(i).cloned().unwrap_or(Zval::Null);
            if v.is_undef() {
                continue;
            }
            out.set(Key::Str(s.name.clone()), v);
        }
    }
    Zval::arr(out)
}
fn rm_has_prototype(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let o = this(vm);
    let lookup = data(&o, |d| d.lookup.clone());
    Zval::Bool(get_func(&o).is_some_and(|f| prototype_of(&f, lookup.as_ref()).is_some()))
}
fn rm_get_prototype(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let o = this(vm);
    let Some(f) = get_func(&o) else {
        return Zval::Null;
    };
    let lookup = data(&o, |d| d.lookup.clone());
    let id = f.scope;
    if let Some(proto) = prototype_of(&f, lookup.as_ref())
        && let Some(m) = method(&proto, &f.name.to_ascii_lowercase())
    {
        return method_object(vm, proto, m);
    }
    vm.throw_error(
        "ReflectionException",
        format!(
            "Method {}::{} does not have a prototype",
            id.map(|i| crate::class::class_by_id(i).name.to_string_lossy())
                .unwrap_or_default(),
            f.name.to_string_lossy()
        ),
    );
    Zval::Null
}
/// `setAccessible()` has had no effect since PHP 8.1. The `#[\Deprecated]`
/// attribute on the method declaration produces the notice.
fn set_accessible(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !matches!(arg(args, 0), Zval::Bool(_)) {
        vm.arg_error("TypeError", 1, "must be of type bool");
    }
    Zval::Null
}
fn rm_is_destructor(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_func(&this(vm)).is_some_and(|f| f.name.eq_ignore_ascii_case(b"__destruct")))
}
fn rp_get_class(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // The declaration carries `#[\Deprecated]`.
    let ty = with_param(vm, |p| p.ty.clone()).flatten();
    let name = match &ty {
        Some(t) if t.classes.len() == 1 => match &t.classes[0] {
            TypeClass::Name(n) => Some(n.clone()),
            _ => None,
        },
        _ => None,
    };
    let Some(name) = name else {
        return Zval::Null;
    };
    // `self`/`parent` resolve against the function's scope
    let scope = get_func(&this(vm)).and_then(|f| f.scope.map(crate::class::class_by_id));
    let lc = name.to_ascii_lowercase();
    let ce = if lc.as_bytes() == b"self" {
        match scope {
            Some(s) => s,
            None => {
                vm.throw_error(
                    "ReflectionException",
                    "Parameter uses \"self\" as type but function is not a class member",
                );
                return Zval::Null;
            }
        }
    } else if lc.as_bytes() == b"parent" {
        let Some(s) = scope else {
            vm.throw_error(
                "ReflectionException",
                "Parameter uses \"parent\" as type but function is not a class member",
            );
            return Zval::Null;
        };
        match s.parent.clone() {
            Some(p) => p,
            None => {
                vm.throw_error(
                    "ReflectionException",
                    "Parameter uses \"parent\" as type although class does not have a parent",
                );
                return Zval::Null;
            }
        }
    } else {
        match vm.find_class(&name) {
            Some(c) => c,
            None => {
                vm.throw_error(
                    "ReflectionException",
                    format!("Class \"{}\" does not exist", name.to_string_lossy()),
                );
                return Zval::Null;
            }
        }
    };
    class_object(vm, ce)
}
fn rp_allows_null(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // `!TYPE_IS_SET(type) || TYPE_ALLOW_NULL(type)`
    Zval::Bool(with_param(vm, |p| p.ty.as_ref().is_none_or(|t| t.allows_null())).unwrap_or(false))
}
/// `TYPE_PURE_MASK_WITHOUT_NULL`.
fn pure_mask_without_null(t: &TypeDecl) -> u32 {
    t.mask & !mask::NULL
}
fn rp_is_array(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // The declaration carries `#[\Deprecated]`.
    Zval::Bool(
        with_param(vm, |p| {
            p.ty.as_ref().is_some_and(|t| {
                // BC for iterable: TYPE_IS_ITERABLE_FALLBACK
                t.mask & mask::ITERABLE == 0 && pure_mask_without_null(t) == mask::ARRAY
            })
        })
        .unwrap_or(false),
    )
}
fn rp_is_callable(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    // The declaration carries `#[\Deprecated]`.
    Zval::Bool(
        with_param(vm, |p| {
            p.ty.as_ref()
                .is_some_and(|t| pure_mask_without_null(t) == mask::CALLABLE)
        })
        .unwrap_or(false),
    )
}
fn rp_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // $function: function name | [class|object, method] | closure/invokable object
    let (f, obj, ce) = match arg(args, 0) {
        Zval::Str(s) => match vm.find_function(s.strip_prefix(b"\\").unwrap_or(&s)) {
            Some(f) => {
                let ce = f.scope.map(crate::class::class_by_id);
                (f, None, ce)
            }
            None => {
                vm.throw_error(
                    "ReflectionException",
                    format!("Function {}() does not exist", s.to_string_lossy()),
                );
                return Zval::Null;
            }
        },
        Zval::Arr(a) => {
            let (Some(t), Some(m)) = (a.get_int(0), a.get_int(1)) else {
                vm.throw_error(
                    "ReflectionException",
                    "Expected array($object, $method) or array($classname, $method)",
                );
                return Zval::Null;
            };
            let target = t.deref();
            // `Z_PARAM_STR` casts, so an object with `__toString` names the method
            let mv = m.deref();
            let Some(mname) = vm.to_zstr(&mv) else {
                return Zval::Null;
            };
            let (ce, obj) = match &target {
                Zval::Obj(o) => (o.ce().clone(), Some(o.clone())),
                Zval::Str(s) => match vm.find_class(s) {
                    Some(c) => (c, None),
                    None => {
                        vm.throw_error(
                            "ReflectionException",
                            format!("Class \"{}\" does not exist", s.to_string_lossy()),
                        );
                        return Zval::Null;
                    }
                },
                _ => return Zval::Null,
            };
            let found = if obj.is_some()
                && ce.lcname.as_bytes() == b"closure"
                && mname.eq_ignore_ascii_case(b"__invoke")
            {
                obj.as_ref().and_then(closure_invoke_func)
            } else {
                method(&ce, &mname)
            };
            match found {
                Some(f) => (f, obj, Some(ce)),
                None => {
                    vm.throw_error(
                        "ReflectionException",
                        format!(
                            "Method {}::{}() does not exist",
                            ce.name.to_string_lossy(),
                            mname.to_string_lossy()
                        ),
                    );
                    return Zval::Null;
                }
            }
        }
        Zval::Obj(o) => {
            let ce = o.ce().clone();
            if ce.lcname.as_bytes() == b"closure" {
                let f = Vm::closure_data(&o, |d| d.func.clone());
                match f {
                    Some(f) => {
                        let ce = f.scope.map(crate::class::class_by_id);
                        (f, Some(o.clone()), ce)
                    }
                    None => return Zval::Null,
                }
            } else {
                match method(&ce, b"__invoke") {
                    Some(f) => (f, Some(o.clone()), Some(ce)),
                    None => {
                        vm.throw_error(
                            "ReflectionException",
                            format!(
                                "Method {}::__invoke() does not exist",
                                ce.name.to_string_lossy()
                            ),
                        );
                        return Zval::Null;
                    }
                }
            }
        }
        other => {
            vm.arg_error(
                "ReflectionException",
                1,
                &format!(
                    "must be a string, an array(class, method), or a callable object, {} given",
                    other.value_name()
                ),
            );
            return Zval::Null;
        }
    };
    let nparams = f.params.len();
    let pos = match arg(args, 1) {
        Zval::Long(l) => {
            if l < 0 {
                vm.arg_value_error(2, "must be greater than or equal to 0");
                return Zval::Null;
            }
            if l as usize >= nparams {
                vm.throw_error(
                    "ReflectionException",
                    "The parameter specified by its offset could not be found",
                );
                return Zval::Null;
            }
            l as usize
        }
        Zval::Str(s) => match f.params.iter().position(|p| p.name == s) {
            Some(i) => i,
            None => {
                vm.throw_error(
                    "ReflectionException",
                    "The parameter specified by its name could not be found",
                );
                return Zval::Null;
            }
        },
        _ => {
            vm.arg_error("TypeError", 2, "must be of type string|int");
            return Zval::Null;
        }
    };
    let me = this(vm);
    if let Some(p) = f.params.get(pos) {
        set_slot(&me, 0, Zval::Str(p.name.clone()));
    }
    data(&me, |d| {
        d.class = ce;
        d.func = Some(f);
        d.param = Some(pos);
        d.obj = obj;
    });
    Zval::Null
}

// ---- Reflection::getModifierNames / ReflectionExtension --------------------------------------

fn reflection_get_modifier_names(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(m) = (match arg(args, 0) {
        Zval::Long(l) => Some(l as u32),
        _ => None,
    }) else {
        vm.arg_error("TypeError", 1, "must be of type int");
        return Zval::Null;
    };
    let mut out = ZArray::new();
    let push = |out: &mut ZArray, s: &str| {
        out.push(Zval::Str(ZStr::from_slice(s.as_bytes())));
    };
    // the argument is a ACC_* bitfield (see `reflection_flags`)
    if m & zf::ABSTRACT != 0 {
        push(&mut out, "abstract");
    }
    if m & zf::FINAL != 0 {
        push(&mut out, "final");
    }
    if m & zf::VIRTUAL != 0 {
        push(&mut out, "virtual");
    }
    match m & zf::PPP_MASK {
        zf::PUBLIC => push(&mut out, "public"),
        zf::PRIVATE => push(&mut out, "private"),
        zf::PROTECTED => push(&mut out, "protected"),
        _ => {}
    }
    match m & zf::PPP_SET_MASK {
        zf::PROTECTED_SET => push(&mut out, "protected(set)"),
        zf::PRIVATE_SET => push(&mut out, "private(set)"),
        _ => {}
    }
    if m & zf::STATIC != 0 {
        push(&mut out, "static");
    }
    if m & (zf::READONLY | 65536) != 0 {
        push(&mut out, "readonly");
    }
    Zval::arr(out)
}

fn rex_construct_module(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    match vm.extension_registry().find(&name) {
        Some(module) => {
            let m = module.name;
            let o = this(vm);
            set_slot(&o, 0, Zval::Str(ZStr::from_slice(m.as_bytes())));
            data(&o, |d| d.ext = Some(m));
        }
        None => vm.throw_error(
            "ReflectionException",
            format!("Extension \"{}\" does not exist", name.to_string_lossy()),
        ),
    }
    Zval::Null
}
fn rex_get_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match data(&this(vm), |d| d.ext) {
        Some(m) => Zval::Str(ZStr::from_slice(m.as_bytes())),
        None => Zval::Null,
    }
}
fn rex_is_persistent(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let _ = vm;
    Zval::Bool(true)
}
fn rex_in_php(_vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(true)
}
fn rex_get_version(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return Zval::Null;
    };
    // Report the same module version as phpversion().
    match vm
        .extension_registry()
        .find(m.as_bytes())
        .map(|module| module.version())
    {
        Some(v) => Zval::from(v),
        None => Zval::Null,
    }
}
/// Classes php-src's MINIT registers in a different order than its stub file
/// (`EG(class_table)` order is what `getClassNames` reports): `(module, name,
/// before)` — an empty `before` appends.
static CLASS_MOVE: &[(&str, &str, &str)] = &[
    ("Reflection", "ReflectionParameter", "ReflectionMethod"),
    ("Reflection", "ReflectionType", "ReflectionMethod"),
    ("Reflection", "ReflectionNamedType", "ReflectionMethod"),
    ("Reflection", "ReflectionUnionType", "ReflectionMethod"),
    (
        "Reflection",
        "ReflectionIntersectionType",
        "ReflectionMethod",
    ),
    ("Reflection", "PropertyHookType", ""),
    ("standard", "Directory", ""),
];
/// Builtin classes of `m` in registration order.
fn module_classes(vm: &mut Vm, m: &str) -> Vec<Rc<ClassEntry>> {
    if let Some(module) = vm
        .extension_registry()
        .find(m.as_bytes())
        .filter(|module| !module.is_builtin())
    {
        let definitions = module.classes;
        return definitions
            .iter()
            .filter_map(|definition| vm.find_class_noload(definition.name.as_bytes()))
            .collect();
    }
    let mut names: Vec<&str> = super::declarations::class_order()
        .iter()
        .copied()
        .filter(|n| {
            super::declarations::module_name(&n.to_ascii_lowercase().into_bytes()) == Some(m)
        })
        .collect();
    for (_, name, before) in CLASS_MOVE.iter().filter(|(module, _, _)| *module == m) {
        let Some(pos) = names.iter().position(|n| n == name) else {
            continue;
        };
        let n = names.remove(pos);
        match names.iter().position(|x| x == before) {
            Some(p) => names.insert(p, n),
            None => names.push(n),
        }
    }
    names
        .into_iter()
        .filter_map(|n| vm.find_class_noload(n.to_ascii_lowercase().as_bytes()))
        .collect()
}
fn rex_get_class_names(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return empty();
    };
    let mut out = ZArray::new();
    for c in module_classes(vm, m) {
        out.push(Zval::Str(c.name.clone()));
    }
    Zval::arr(out)
}
fn rex_get_classes(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return empty();
    };
    let mut out = ZArray::new();
    for c in module_classes(vm, m) {
        let obj = class_object(vm, c.clone());
        out.set(Key::Str(c.name.clone()), obj);
    }
    Zval::arr(out)
}
fn rex_get_functions(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return empty();
    };
    let mut out = ZArray::new();
    for n in vm.extension_registry().function_names(m) {
        let Some(f) = vm.find_function(n.as_bytes()) else {
            continue;
        };
        let name = f.name.clone();
        let Some(o) = reflection_object(vm, b"reflectionfunction") else {
            continue;
        };
        set_slot(&o, 0, Zval::Str(name.clone()));
        data(&o, |d| d.func = Some(f));
        out.set(Key::Str(name), Zval::Obj(o));
    }
    Zval::arr(out)
}
fn rex_get_constants(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return empty();
    };
    let mut out = ZArray::new();
    for name in vm.extension_registry().constant_names(m) {
        if let Some(v) = vm.lookup_constant(name.as_bytes(), true) {
            out.set(Key::Str(ZStr::from(name)), v);
        }
    }
    Zval::arr(out)
}
fn rex_get_ini_entries(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return empty();
    };
    let mut out = ZArray::new();
    if let Some(module) = vm
        .extension_registry()
        .find(m.as_bytes())
        .filter(|module| !module.is_builtin())
    {
        let entries = module.ini;
        for entry in entries {
            out.set(
                Key::Str(ZStr::from(entry.name)),
                vm.ini
                    .get(entry.name.as_bytes())
                    .cloned()
                    .map(Zval::Str)
                    .unwrap_or(Zval::Null),
            );
        }
        return Zval::arr(out);
    }
    for (name, module) in INI_MODULES {
        if *module != m {
            continue;
        }
        // a directive declared with a NULL default has no value at all
        // (`ini_entry->value == NULL`); `ini_get` still reports ""
        let v = match vm.ini.get(name.as_bytes()) {
            Some(v) => Zval::Str(v.clone()),
            None if NULL_INI_DEFAULTS.contains(name) => Zval::Null,
            None => match super::errfuncs::ini_default(name.as_bytes()) {
                Some(d) => Zval::from(d),
                None => Zval::Null,
            },
        };
        out.set(Key::Str(ZStr::from(*name)), v);
    }
    Zval::arr(out)
}
/// INI directives whose `STD_PHP_INI_ENTRY` default is NULL.
static NULL_INI_DEFAULTS: &[&str] = &[
    "error_reporting",
    "unserialize_callback_func",
    "sys_temp_dir",
    "error_log",
    "user_agent",
    "from",
    "open_basedir",
    "error_prepend_string",
    "error_append_string",
    "auto_prepend_file",
    "auto_append_file",
    "mbstring.detect_order",
    "mbstring.http_input",
    "mbstring.http_output",
    "mbstring.internal_encoding",
    "internal_encoding",
    "input_encoding",
    "output_encoding",
    "assert.callback",
    "output_handler",
    "doc_root",
    "upload_tmp_dir",
    "user_dir",
    "request_order",
    "browscap",
    "sendmail_from",
    "mail.force_extra_parameters",
    "mail.log",
    "zend.script_encoding",
    "fiber.stack_size",
    "mbstring.substitute_character",
    "filter.default_flags",
    "sqlite3.extension_dir",
];
fn rex_get_dependencies(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return empty();
    };
    let mut out = ZArray::new();
    if let Some(module) = vm.extension_registry().find(m.as_bytes()) {
        for dependency in module.dependencies {
            out.set(
                Key::Str(ZStr::from(dependency.name)),
                Zval::from(dependency.kind.label()),
            );
        }
    }
    Zval::arr(out)
}
fn rex_info(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return Zval::Null;
    };
    if vm
        .extension_registry()
        .find(m.as_bytes())
        .is_some_and(|module| !module.is_builtin())
    {
        super::phpinfo::print_custom_extension(vm, m.as_bytes());
        return Zval::Null;
    }
    // `php_info_print_module`: the module name, then its MINFO table
    let text = match m {
        #[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
        "mysqlnd" => {
            let mut text = String::from("\nmysqlnd\n\n");
            for cells in super::phpinfo::mysqlnd_rows(vm) {
                text.push_str(&cells.join(" => "));
                text.push('\n');
            }
            text
        }
        "Reflection" => format!("\n{m}\n\nReflection => enabled\n"),
        "gettext" => format!("\n{m}\n\nGetText Support => enabled\n"),
        #[cfg(feature = "ext-ldap")]
        "ldap" => format!(
            "\n{m}\n\nLDAP Support => enabled\nTotal Links => {}/unlimited\n\
             API Version => 3001\nVendor Name => OpenLDAP\nVendor Version => 20702\n\
             SASL Support => Enabled\n\nDirective => Local Value => Master Value\n\
             ldap.max_links => Unlimited => Unlimited\n",
            vm.ext.ldap_num_links()
        ),
        "date" => {
            let mut t = format!("\n{m}\n\n");
            for row in super::phpinfo::date_rows(vm) {
                t.push_str(&row.join(" => "));
                t.push('\n');
            }
            t.push_str("\nDirective => Local Value => Master Value\n");
            for d in [
                "date.timezone",
                "date.default_latitude",
                "date.default_longitude",
                "date.sunset_zenith",
                "date.sunrise_zenith",
            ] {
                let v = vm
                    .ini
                    .get(d.as_bytes())
                    .map(|v| v.to_string_lossy().to_string())
                    .or_else(|| super::errfuncs::ini_default(d.as_bytes()).map(String::from))
                    .unwrap_or_default();
                t.push_str(&format!("{d} => {v} => {v}\n"));
            }
            t
        }
        // ext/pgsql's PHP_MINFO_FUNCTION, live counters included
        #[cfg(feature = "ext-pgsql")]
        "pgsql" => {
            let mut t = format!(
                "\n{m}\n\nPostgreSQL Support => enabled\n\
                 PostgreSQL (libpq) Version => {}\n\
                 Multibyte character support => enabled\n\
                 Active Persistent Links => {}\nActive Links => {}\n\
                 \nDirective => Local Value => Master Value\n",
                super::libpq::libpq_version_string(),
                vm.ext.pgsql_counts().0,
                vm.ext.pgsql_counts().1
            );
            for d in [
                "pgsql.allow_persistent",
                "pgsql.max_persistent",
                "pgsql.max_links",
                "pgsql.auto_reset_persistent",
                "pgsql.ignore_notice",
                "pgsql.log_notice",
            ] {
                let raw = vm
                    .ini
                    .get(d.as_bytes())
                    .map(|v| v.to_string_lossy().to_string())
                    .or_else(|| super::errfuncs::ini_default(d.as_bytes()).map(String::from))
                    .unwrap_or_default();
                // the On/Off and Unlimited displayers, as phpinfo renders them
                let shown = if d.ends_with("max_links") || d.ends_with("max_persistent") {
                    if raw == "-1" {
                        "Unlimited".to_string()
                    } else {
                        raw.clone()
                    }
                } else if super::phpinfo::ini_parse_bool(&raw) {
                    "On".to_string()
                } else {
                    "Off".to_string()
                };
                t.push_str(&format!("{d} => {shown} => {shown}\n"));
            }
            t
        }
        _ => {
            super::phpinfo::print_named_module(vm, m);
            return Zval::Null;
        }
    };
    vm.output_write(text.as_bytes());
    Zval::Null
}
fn rex_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(m) = data(&this(vm), |d| d.ext) else {
        return Zval::Null;
    };
    let s = extension_string(vm, m, "");
    print_string(vm, s)
}
/// `_extension_string`.
fn extension_string(vm: &mut Vm, m: &'static str, indent: &str) -> String {
    let mut s = format!(
        "{indent}Extension [ <persistent> extension #{} {m} ",
        vm.extension_registry()
            .find(m.as_bytes())
            .map_or(0, |module| module.module_number)
    );
    match vm
        .extension_registry()
        .find(m.as_bytes())
        .map(|module| module.version())
    {
        Some(v) => s.push_str(&format!("version {v} ] {{\n")),
        None => s.push_str("version <no_version> ] {\n"),
    }
    let deps = vm
        .extension_registry()
        .find(m.as_bytes())
        .map_or(&[][..], |module| module.dependencies);
    if !deps.is_empty() {
        s.push_str("\n  - Dependencies {\n");
        for dependency in deps {
            s.push_str(&format!(
                "{indent}    Dependency [ {} ({}) ]\n",
                dependency.name,
                dependency.kind.label()
            ));
        }
        s.push_str(&format!("{indent}  }}\n"));
    }
    let mut ini = String::new();
    if let Some(module) = vm
        .extension_registry()
        .find(m.as_bytes())
        .filter(|module| !module.is_builtin())
    {
        for entry in module.ini {
            let value = vm
                .ini
                .get(entry.name.as_bytes())
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            let modifier = match entry.access.bits() {
                1 => "USER",
                2 => "PERDIR",
                4 => "SYSTEM",
                3 => "USER,PERDIR",
                5 => "USER,SYSTEM",
                6 => "PERDIR,SYSTEM",
                7 => "ALL",
                _ => "",
            };
            ini.push_str(&format!("    {indent}Entry [ {} <{modifier}> ]\n    {indent}  Current = '{value}'\n    {indent}}}\n", entry.name));
        }
    }
    for (name, module) in INI_MODULES {
        if *module != m
            || vm
                .extension_registry()
                .find(m.as_bytes())
                .is_some_and(|module| !module.is_builtin())
        {
            continue;
        }
        let set = vm.ini.get(name.as_bytes()).cloned();
        let cur = match &set {
            Some(v) => Some(v.clone()),
            None => super::errfuncs::ini_default(name.as_bytes()).map(ZStr::from),
        };
        ini.push_str(&format!(
            "    {indent}Entry [ {name} <{}> ]\n",
            ini_modifier(name)
        ));
        match &cur {
            Some(v) => {
                ini.push_str(&format!("    {indent}  Current = '"));
                ini.push_str(&v.to_string_lossy());
                ini.push_str("'\n");
            }
            None => ini.push_str(&format!("    {indent}  Current = ''\n")),
        }
        // a directive set at runtime also reports its registered default
        if set.is_some()
            && let Some(d) = super::errfuncs::ini_default(name.as_bytes())
        {
            ini.push_str(&format!("    {indent}  Default = '{d}'\n"));
        }
        ini.push_str(&format!("    {indent}}}\n"));
    }
    if !ini.is_empty() {
        s.push_str("\n  - INI {\n");
        s.push_str(&ini);
        s.push_str(&format!("{indent}  }}\n"));
    }
    let consts = vm.extension_registry().constant_names(m);
    let mut cs = String::new();
    let mut n = 0;
    for name in &consts {
        let Some(v) = vm.lookup_constant(name.as_bytes(), true) else {
            continue;
        };
        cs.push_str(&const_string(
            name,
            &v,
            "    ",
            super::declarations::deprecated_const(name.as_bytes()).is_some(),
        ));
        n += 1;
    }
    if n > 0 {
        s.push_str(&format!("\n  - Constants [{n}] {{\n"));
        s.push_str(&cs);
        s.push_str(&format!("{indent}  }}\n"));
    }
    let mut funcs = String::new();
    for name in vm.extension_registry().function_names(m) {
        let Some(f) = vm.find_function(name.as_bytes()) else {
            continue;
        };
        if funcs.is_empty() {
            funcs.push_str("\n  - Functions {\n");
        }
        funcs.push_str(&function_string(vm, &f, None, "    "));
    }
    if !funcs.is_empty() {
        s.push_str(&funcs);
        s.push_str(&format!("{indent}  }}\n"));
    }
    let classes = module_classes(vm, m);
    if !classes.is_empty() {
        let mut cs = String::new();
        for c in &classes {
            cs.push('\n');
            cs.push_str(&class_string(vm, c, None, "    "));
        }
        s.push_str(&format!("\n  - Classes [{}] {{", classes.len()));
        s.push_str(&cs);
        s.push_str(&format!("{indent}  }}\n"));
    }
    s.push_str(&format!("{indent}}}\n"));
    s
}
/// `ini_entry->modifiable` as `_extension_string` spells it: the
/// `PHP_INI_*` access level, not the display name.
fn ini_modifier(name: &str) -> &'static str {
    match name {
        // ext/pgsql's first four are PHP_INI_SYSTEM; the notice pair is ALL
        "pgsql.allow_persistent"
        | "pgsql.max_persistent"
        | "pgsql.max_links"
        | "pgsql.auto_reset_persistent" => "SYSTEM",
        _ => "ALL",
    }
}
/// `_const_string`.
fn const_string(name: &str, v: &Zval, indent: &str, deprecated: bool) -> String {
    let ty = zval_type_name(v);
    let text = match v {
        Zval::Arr(_) => "Array".to_string(),
        _ => zval_text(v),
    };
    // `_const_string`: `CONSTANT_DEPRECATED` adds ", deprecated" to the
    // flags when the constant has `#[\Deprecated]`.
    let flags = if deprecated {
        "<persistent, deprecated>"
    } else {
        "<persistent>"
    };
    format!("{indent}Constant [ {flags} {ty} {name} ] {{ {text} }}\n")
}
/// `(ini directive, module)` in `EG(ini_directives)` order.
static INI_MODULES: &[(&str, &str)] = &[
    ("highlight.comment", "Core"),
    ("highlight.default", "Core"),
    ("highlight.html", "Core"),
    ("highlight.keyword", "Core"),
    ("highlight.string", "Core"),
    ("display_errors", "Core"),
    ("log_errors", "Core"),
    ("html_errors", "Core"),
    ("implicit_flush", "Core"),
    ("arg_separator.output", "Core"),
    ("output_buffering", "Core"),
    ("default_charset", "Core"),
    ("internal_encoding", "Core"),
    ("input_encoding", "Core"),
    ("output_encoding", "Core"),
    ("error_log", "Core"),
    ("sys_temp_dir", "Core"),
    ("include_path", "Core"),
    ("max_execution_time", "Core"),
    ("open_basedir", "Core"),
    ("variables_order", "Core"),
    ("error_append_string", "Core"),
    ("error_prepend_string", "Core"),
    ("max_memory_limit", "Core"),
    ("memory_limit", "Core"),
    ("precision", "Core"),
    ("disable_functions", "Core"),
    ("allow_url_fopen", "Core"),
    ("syslog.facility", "Core"),
    ("syslog.ident", "Core"),
    ("syslog.filter", "Core"),
    ("error_reporting", "Core"),
    ("fatal_error_backtraces", "Core"),
    ("zend.assertions", "Core"),
    ("zend.enable_gc", "Core"),
    ("zend.exception_ignore_args", "Core"),
    ("zend.exception_string_param_max_len", "Core"),
    ("zend.max_allowed_stack_size", "Core"),
    ("zend.reserved_stack_size", "Core"),
    ("unserialize_max_depth", "standard"),
    ("user_agent", "standard"),
    ("from", "standard"),
    ("default_socket_timeout", "standard"),
    ("auto_detect_line_endings", "standard"),
    ("assert.active", "standard"),
    ("assert.exception", "standard"),
    ("date.timezone", "date"),
    ("pcre.backtrack_limit", "pcre"),
    ("pcre.recursion_limit", "pcre"),
    ("pcre.jit", "pcre"),
    ("mbstring.language", "mbstring"),
    ("mbstring.detect_order", "mbstring"),
    ("mbstring.http_input", "mbstring"),
    ("mbstring.http_output", "mbstring"),
    ("mbstring.internal_encoding", "mbstring"),
    ("mbstring.substitute_character", "mbstring"),
    ("mbstring.encoding_translation", "mbstring"),
    ("mbstring.http_output_conv_mimetypes", "mbstring"),
    ("mbstring.strict_detection", "mbstring"),
    ("mbstring.regex_stack_limit", "mbstring"),
    ("mbstring.regex_retry_limit", "mbstring"),
    ("session.save_path", "session"),
    ("session.name", "session"),
    ("session.save_handler", "session"),
    ("session.auto_start", "session"),
    ("session.gc_probability", "session"),
    ("session.gc_divisor", "session"),
    ("session.gc_maxlifetime", "session"),
    ("session.serialize_handler", "session"),
    ("session.cookie_lifetime", "session"),
    ("session.cookie_path", "session"),
    ("session.cookie_domain", "session"),
    ("session.cookie_secure", "session"),
    ("session.cookie_partitioned", "session"),
    ("session.cookie_httponly", "session"),
    ("session.cookie_samesite", "session"),
    ("session.use_cookies", "session"),
    ("session.use_only_cookies", "session"),
    ("session.use_strict_mode", "session"),
    ("session.referer_check", "session"),
    ("session.cache_limiter", "session"),
    ("session.cache_expire", "session"),
    ("session.use_trans_sid", "session"),
    ("session.sid_length", "session"),
    ("session.sid_bits_per_character", "session"),
    ("session.lazy_write", "session"),
    ("session.upload_progress.enabled", "session"),
    ("session.upload_progress.cleanup", "session"),
    ("session.upload_progress.prefix", "session"),
    ("session.upload_progress.name", "session"),
    ("session.upload_progress.freq", "session"),
    ("session.upload_progress.min_freq", "session"),
    ("curl.cainfo", "curl"),
    ("iconv.input_encoding", "iconv"),
    ("iconv.output_encoding", "iconv"),
    ("iconv.internal_encoding", "iconv"),
    ("bcmath.scale", "bcmath"),
    ("sqlite3.defensive", "sqlite3"),
    ("sqlite3.extension_dir", "sqlite3"),
    // ext/pgsql registers in PHP_INI_BEGIN order, which is what
    // `getIniEntries` reports (phpinfo sorts its own copy)
    ("pgsql.allow_persistent", "pgsql"),
    ("pgsql.max_persistent", "pgsql"),
    ("pgsql.max_links", "pgsql"),
    ("pgsql.auto_reset_persistent", "pgsql"),
    ("pgsql.ignore_notice", "pgsql"),
    ("pgsql.log_notice", "pgsql"),
    ("ldap.max_links", "ldap"),
];

// ---- ReflectionGenerator / ReflectionFiber / ReflectionConstant -------------------------------

fn rgen_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match arg(args, 0) {
        Zval::Obj(o) if o.ce().lcname.as_bytes() == b"generator" => {
            let me = this(vm);
            data(&me, |d| d.obj = Some(o));
        }
        _ => {
            vm.arg_error("TypeError", 1, "must be of type Generator");
        }
    }
    Zval::Null
}
fn rgen_get_function(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(g) = data(&this(vm), |d| d.obj.clone()) else {
        return Zval::Null;
    };
    let Some(f) = Vm::gen_func(&g) else {
        return Zval::Null;
    };
    // a method's generator reflects as ReflectionMethod, a closure as
    // ReflectionFunction carrying the closure object
    if let Some(id) = f.scope
        && f.flags & acc::CLOSURE == 0
    {
        return method_object(vm, crate::class::class_by_id(id), f);
    }
    let name = f.name.clone();
    let scope = f.scope;
    let Some(o) = reflection_object(vm, b"reflectionfunction") else {
        return Zval::Null;
    };
    set_slot(&o, 0, Zval::Str(name));
    data(&o, |d| {
        d.func = Some(f);
        d.class = scope.map(crate::class::class_by_id);
    });
    Zval::Obj(o)
}
fn rgen_is_closed(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(g) = data(&this(vm), |d| d.obj.clone()) else {
        return Zval::Bool(false);
    };
    Zval::Bool(Vm::gen_state(&g) == crate::vm::generator::GenState::Finished)
}
fn rgen_get_this(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(g) = data(&this(vm), |d| d.obj.clone()) else {
        return Zval::Null;
    };
    match Vm::gen_this(&g) {
        Some(t) => Zval::Obj(t),
        None => Zval::Null,
    }
}
/// `REFLECTION_CHECK_VALID_GENERATOR`: a closed generator has no execute_data.
fn rgen_open(vm: &mut Vm) -> Option<ZObj> {
    let g = data(&this(vm), |d| d.obj.clone())?;
    if Vm::gen_state(&g) == crate::vm::generator::GenState::Finished {
        vm.throw_error(
            "ReflectionException",
            "Cannot fetch information from a closed Generator",
        );
        return None;
    }
    Some(g)
}
fn rgen_get_executing_generator(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rgen_open(vm) {
        Some(g) => Zval::Obj(Vm::gen_innermost(&g)),
        None => Zval::Null,
    }
}
fn rgen_get_executing_line(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rgen_open(vm) {
        // `generator->execute_data->opline->lineno`
        Some(g) => match Vm::gen_frame(vm, &g) {
            Some(f) => Zval::Long(f.line() as i64),
            None => Zval::Null,
        },
        None => Zval::Null,
    }
}
fn rgen_get_executing_file(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rgen_open(vm) {
        Some(g) => match Vm::gen_frame(vm, &g).and_then(|f| f.oa.clone()) {
            Some(oa) => Zval::Str(oa.filename.clone()),
            None => Zval::Null,
        },
        None => Zval::Null,
    }
}
fn rgen_get_trace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let opts = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        1
    };
    let Some(g) = rgen_open(vm) else {
        return Zval::Null;
    };
    // the current generator's frame, then each `yield from` parent's caller
    let stack = Vm::gen_stack(vm, &g);
    Zval::arr(vm.debug_backtrace_from(&stack, opts & 1 != 0, opts & 2 != 0))
}

fn rconst_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    // `register_constant`'s key: a leading `\` is dropped and the
    // namespace part is lowercased
    let src = name.strip_prefix(b"\\").unwrap_or(&name);
    let key = match src.iter().rposition(|&c| c == b'\\') {
        Some(p) => {
            let mut k = src[..p].to_ascii_lowercase();
            k.extend_from_slice(&src[p..]);
            ZStr::new(k)
        }
        None => ZStr::from_slice(src),
    };
    let Some(c) = vm.get_constant_entry(&key).cloned() else {
        if super::constants::lazy_constant(vm, &name).is_none() {
            vm.throw_error(
                "ReflectionException",
                format!("Constant \"{}\" does not exist", name.to_string_lossy()),
            );
        }
        return Zval::Null;
    };
    let o = this(vm);
    // the `name` property keeps the argument; `getName` reports the
    // registered spelling (`const_->name`)
    set_slot(&o, 0, Zval::Str(name.clone()));
    data(&o, |d| d.gconst = Some(c.name.clone()));
    Zval::Null
}
/// The registered constant behind this reflection object.
fn rconst_entry(vm: &Vm) -> Option<crate::vm::Constant> {
    let name = data(&this(vm), |d| d.gconst.clone())?;
    match name.iter().rposition(|&c| c == b'\\') {
        Some(p) => {
            let mut k = name[..p].to_ascii_lowercase();
            k.extend_from_slice(&name[p..]);
            vm.get_constant_entry(k.as_slice()).cloned()
        }
        None => vm.get_constant_entry(&name).cloned(),
    }
}
fn rconst_get_value(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(c) = rconst_entry(vm) else {
        return Zval::Null;
    };
    c.value
}
fn rconst_get_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    data(&this(vm), |d| d.gconst.clone())
        .map(Zval::Str)
        .unwrap_or(Zval::Null)
}
fn rconst_is_deprecated(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(c) = rconst_entry(vm) else {
        return Zval::Bool(false);
    };
    let name = c.name.as_bytes().to_vec();
    Zval::Bool(!c.attrs.is_empty() || super::declarations::deprecated_const(&name).is_some())
}

// ---- ReflectionEnum / ReflectionEnumUnitCase / ReflectionFiber ---------------------------------

fn ren_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    rc_construct(vm, args);
    let ce = get_class(&this(vm));
    match ce {
        Some(c) if c.is_enum() => Zval::Null,
        Some(c) => {
            vm.throw_error(
                "ReflectionException",
                format!("Class \"{}\" is not an enum", c.name.to_string_lossy()),
            );
            Zval::Null
        }
        None => Zval::Null,
    }
}
fn ren_has_case(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (Some(ce), Some(name)) = (get_class(&this(vm)), str_arg(arg(args, 0))) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    Zval::Bool(matches!(ce.consts.get(name.as_bytes()), Some(k) if k.flags & acc::CASE != 0))
}
fn ren_get_case(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    let Some(k) = ce.consts.get(name.as_bytes()).cloned() else {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Case {}::{} does not exist",
                ce.name.to_string_lossy(),
                name.to_string_lossy()
            ),
        );
        return Zval::Null;
    };
    if k.flags & acc::CASE == 0 {
        vm.throw_error(
            "ReflectionException",
            format!(
                "{}::{} is not a case",
                ce.name.to_string_lossy(),
                name.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
    enum_case_object(vm, ce, name, k, true)
}
/// `reflection_enum_unit_case_factory` (`backed` selects the subclass).
fn enum_case_object(
    vm: &mut Vm,
    ce: Rc<ClassEntry>,
    name: ZStr,
    k: Rc<ClassConst>,
    any: bool,
) -> Zval {
    let rname = if any && ce.enum_backing != 0 {
        b"reflectionenumbackedcase".as_slice()
    } else {
        b"reflectionenumunitcase".as_slice()
    };
    let Some(o) = reflection_object(vm, rname) else {
        return Zval::Null;
    };
    set_ident(&o, name, Some(ce.name.clone()));
    data(&o, |d| d.k = Some((ce, k)));
    Zval::Obj(o)
}
fn ren_get_cases(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    for (name, k) in constants_of(&ce) {
        if k.flags & acc::CASE != 0 {
            // appended, not keyed by name
            out.push(enum_case_object(vm, ce.clone(), name, k, true));
        }
    }
    Zval::arr(out)
}
fn ren_is_backed(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(get_class(&this(vm)).is_some_and(|c| c.enum_backing != 0))
}
fn ren_get_backing_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    if ce.enum_backing == 0 {
        return Zval::Null;
    }
    let t = TypeDecl::simple(ce.enum_backing);
    type_object(vm, &t, false)
}
fn ren_get_enum(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match k_with(vm, |ce, _| ce.clone()) {
        Some(ce) => class_object(vm, ce),
        None => Zval::Null,
    }
}
fn ren_get_backing_value(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some((ce, k)) = k_with(vm, |ce, k| (ce.clone(), k.clone())) else {
        return Zval::Null;
    };
    match vm.const_value(&ce, &k) {
        Some(Zval::Obj(o)) => crate::builtins::enums::case_value(&o),
        _ => Zval::Null,
    }
}

#[cfg(not(target_os = "wasi"))]
fn rfib_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match arg(args, 0) {
        Zval::Obj(o) if o.ce().lcname.as_bytes() == b"fiber" => {
            let me = this(vm);
            data(&me, |d| d.obj = Some(o));
        }
        _ => vm.arg_error("TypeError", 1, "must be of type Fiber"),
    }
    Zval::Null
}
#[cfg(not(target_os = "wasi"))]
fn rfib_get_fiber(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    data(&this(vm), |d| d.obj.clone())
        .map(Zval::Obj)
        .unwrap_or(Zval::Null)
}
/// `REFLECTION_CHECK_VALID_FIBER`.
#[cfg(not(target_os = "wasi"))]
fn rfib_open(vm: &mut Vm) -> Option<ZObj> {
    use crate::builtins::fiber::Status;
    let f = data(&this(vm), |d| d.obj.clone())?;
    if matches!(
        crate::builtins::fiber::fiber_status(&f),
        Status::Init | Status::Dead
    ) {
        vm.throw_error(
            "Error",
            "Cannot fetch information from a fiber that has not been started or is terminated",
        );
        return None;
    }
    Some(f)
}
#[cfg(not(target_os = "wasi"))]
fn rfib_get_trace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let opts = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        1
    };
    let Some(f) = rfib_open(vm) else {
        return Zval::Null;
    };
    let stack = crate::builtins::fiber::fiber_frames(vm, &f);
    Zval::arr(vm.debug_backtrace_from(&stack, opts & 1 != 0, opts & 2 != 0))
}
/// `fiber->execute_data->prev_execute_data`, skipping non-user frames: the
/// frame below the innermost one that runs user code.
#[cfg(not(target_os = "wasi"))]
fn rfib_prev_user(vm: &Vm, f: &ZObj) -> Option<crate::vm::Frame> {
    let stack = crate::builtins::fiber::fiber_frames(vm, f);
    stack.iter().rev().skip(1).find(|fr| fr.is_user()).cloned()
}
#[cfg(not(target_os = "wasi"))]
fn rfib_get_executing_line(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = rfib_open(vm) else {
        return Zval::Null;
    };
    match rfib_prev_user(vm, &f) {
        Some(fr) => Zval::Long(fr.line() as i64),
        None => Zval::Null,
    }
}
#[cfg(not(target_os = "wasi"))]
fn rfib_get_executing_file(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(f) = rfib_open(vm) else {
        return Zval::Null;
    };
    match rfib_prev_user(vm, &f).and_then(|fr| fr.oa.clone()) {
        Some(oa) => Zval::Str(oa.filename.clone()),
        None => Zval::Null,
    }
}
#[cfg(not(target_os = "wasi"))]
fn rfib_get_callable(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    use crate::builtins::fiber::Status;
    let Some(f) = data(&this(vm), |d| d.obj.clone()) else {
        return Zval::Null;
    };
    if crate::builtins::fiber::fiber_status(&f) == Status::Dead {
        vm.throw_error(
            "Error",
            "Cannot fetch the callable from a fiber that has terminated",
        );
        return Zval::Null;
    }
    crate::builtins::fiber::fiber_callable(&f)
}

fn rconst_get_short_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(name) = data(&this(vm), |d| d.gconst.clone()) else {
        return Zval::Null;
    };
    let after = name
        .iter()
        .rposition(|&b| b == b'\\')
        .map(|p| p + 1)
        .unwrap_or(0);
    Zval::Str(ZStr::from_slice(&name[after..]))
}
fn rconst_get_namespace_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(name) = data(&this(vm), |d| d.gconst.clone()) else {
        return Zval::Null;
    };
    match name.iter().rposition(|&b| b == b'\\') {
        Some(p) => Zval::Str(ZStr::from_slice(&name[..p])),
        None => Zval::Str(ZStr::new(Vec::new())),
    }
}
fn rconst_get_file_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rconst_entry(vm).and_then(|c| c.filename) {
        Some(f) => Zval::Str(f),
        None => Zval::Bool(false),
    }
}
/// `reflection_constant_find_ext`: user constants have no module.
fn rconst_module(vm: &Vm) -> Option<Option<&'static str>> {
    let c = rconst_entry(vm)?;
    if !c.internal {
        return Some(None);
    }
    // STDIN/STDOUT/STDERR are registered by the CLI SAPI (module 0)
    if matches!(c.name.as_bytes(), b"STDIN" | b"STDOUT" | b"STDERR") {
        return Some(Some("Core"));
    }
    Some(vm.extension_registry().constant_owner(c.name.as_bytes()))
}
fn rconst_get_extension_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rconst_module(vm) {
        Some(Some(m)) => Zval::Str(ZStr::from_slice(m.as_bytes())),
        _ => Zval::Bool(false),
    }
}
/// `reflection_extension_factory` for a module name.
fn extension_object(vm: &mut Vm, m: &'static str) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionextension") else {
        return Zval::Null;
    };
    set_slot(&o, 0, Zval::Str(ZStr::from_slice(m.as_bytes())));
    data(&o, |d| d.ext = Some(m));
    Zval::Obj(o)
}
fn rconst_get_extension(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match rconst_module(vm) {
        Some(Some(m)) => extension_object(vm, m),
        _ => Zval::Null,
    }
}
fn rconst_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(name) = data(&this(vm), |d| d.gconst.clone()) else {
        return Zval::Null;
    };
    let c = rconst_entry(vm);
    let v = vm.lookup_constant(&name, true).unwrap_or(Zval::Null);
    let ty = zval_type_name(&v);
    let text = if let Zval::Arr(a) = &v {
        let _ = a;
        "Array".to_string()
    } else {
        zval_text(&v)
    };
    // engine constants carry `CONST_PERSISTENT`
    let p = match &c {
        Some(c) if c.internal => "<persistent> ",
        _ => "",
    };
    print_string(
        vm,
        format!(
            "Constant [ {p}{ty} {} ] {{ {text} }}\n",
            name.to_string_lossy()
        ),
    )
}
fn rconst_get_attributes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = rconst_entry(vm) else {
        return empty();
    };
    let mut list = c.attrs.clone();
    // The registration table supplies attributes for internal constants.
    if list.is_empty()
        && c.internal
        && super::declarations::deprecated_const(c.name.as_bytes()).is_some()
    {
        list.push(AttrDecl {
            name: ZStr::from("Deprecated"),
            args: Vec::new(),
            line: 0,
            strict_types: false,
            validation_error: None,
        });
    }
    attrs(vm, args, &list, c.filename.as_ref(), target::CONST, None)
}

fn ra_new_instance(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some((name, exprs)) = attr_value(vm) else {
        return Zval::Null;
    };
    let (line, file) = data(&this(vm), |d| (d.attr_line, d.attr_file.clone()));
    let scope = data(&this(vm), |d| d.attr_scope.clone());
    let decl = AttrDecl {
        name: name.clone(),
        args: (*exprs).clone(),
        line,
        strict_types: data(&this(vm), |d| d.attr_strict),
        validation_error: data(&this(vm), |d| d.attr_validation_error.clone()),
    };
    match build_attribute_object(
        vm,
        &name,
        &decl,
        scope.as_ref(),
        file,
        line,
        data(&this(vm), |d| d.attr_target),
    ) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

/// `get_attribute_object`: construct the attribute's class, evaluating
/// its arguments with `scope` as the declaring class.
pub(crate) fn build_attribute_object(
    vm: &mut Vm,
    name: &ZStr,
    decl: &AttrDecl,
    scope: Option<&Rc<ClassEntry>>,
    file: Option<ZStr>,
    line: u32,
    tgt: u32,
) -> Option<ZObj> {
    let mut a = ZArray::new();
    // PHP's attribute construction runs before `get_attribute_object`
    // pushes its declaration-site frame, so a const-expression error here has
    // no `[constant expression]` frame of its own
    let saved_flag = std::mem::replace(&mut vm.const_expr_no_frame, true);
    let mut failed = false;
    for (i, (n, e)) in decl.args.iter().enumerate() {
        let Some(v) = vm.eval_const_expr(e, scope, None) else {
            failed = true;
            break;
        };
        a.set(
            n.as_ref()
                .map(|n| Key::Str(n.clone()))
                .unwrap_or(Key::Int(i as i64)),
            v,
        );
    }
    vm.const_expr_no_frame = saved_flag;
    if failed {
        return None;
    }
    attribute_object(vm, name, Zval::arr(a), file, line, tgt, decl, scope)
}

/// `get_attribute_object` for a `#[\Deprecated]` already validated at
/// compile time: no repetition/target checks, and no declaration file.
pub(crate) fn nodiscard_object(
    vm: &mut Vm,
    decl: &AttrDecl,
    scope: Option<&Rc<ClassEntry>>,
) -> Option<ZObj> {
    let mut a = ZArray::new();
    for (i, (n, e)) in decl.args.iter().enumerate() {
        let v = vm.eval_const_expr(e, scope, None)?;
        a.set(
            n.as_ref()
                .map(|n| Key::Str(n.clone()))
                .unwrap_or(Key::Int(i as i64)),
            v,
        );
    }
    attribute_object_ex(
        vm,
        &ZStr::from("NoDiscard"),
        Zval::arr(a),
        None,
        0,
        target::METHOD | target::FUNCTION,
        decl,
        scope,
        false,
    )
}

pub(crate) fn deprecated_object(
    vm: &mut Vm,
    decl: &AttrDecl,
    scope: Option<&Rc<ClassEntry>>,
) -> Option<ZObj> {
    let mut a = ZArray::new();
    for (i, (n, e)) in decl.args.iter().enumerate() {
        let v = vm.eval_const_expr(e, scope, None)?;
        a.set(
            n.as_ref()
                .map(|n| Key::Str(n.clone()))
                .unwrap_or(Key::Int(i as i64)),
            v,
        );
    }
    attribute_object_ex(
        vm,
        &ZStr::from("Deprecated"),
        Zval::arr(a),
        None,
        0,
        127,
        decl,
        scope,
        false,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "The constructor collects the existing reflection attribute metadata"
)]
fn attribute_object(
    vm: &mut Vm,
    name: &ZStr,
    args: Zval,
    file: Option<ZStr>,
    line: u32,
    tgt: u32,
    decl: &AttrDecl,
    scope: Option<&Rc<ClassEntry>>,
) -> Option<ZObj> {
    attribute_object_ex(vm, name, args, file, line, tgt, decl, scope, true)
}

/// `check_decl`: validation_error and repetition apply only to a real
/// declaration; a `#[\Deprecated]` suffix reads an already-validated one.
#[allow(clippy::too_many_arguments)]
fn attribute_object_ex(
    vm: &mut Vm,
    name: &ZStr,
    args: Zval,
    file: Option<ZStr>,
    line: u32,
    tgt: u32,
    decl: &AttrDecl,
    scope: Option<&Rc<ClassEntry>>,
    check_decl: bool,
) -> Option<ZObj> {
    let Zval::Arr(args) = args else {
        return None;
    };
    let Some(ce) = vm.find_class(name) else {
        if vm.exception.is_none() {
            vm.plain_error(format!(
                "Attribute class \"{}\" not found",
                name.to_string_lossy()
            ));
        }
        return None;
    };
    // `attribute_attribute_get_flags`: `#[Attribute]`'s own `$flags`
    let Some(marker) = ce
        .attrs
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(b"Attribute"))
    else {
        vm.plain_error(format!(
            "Attempting to use non-attribute class \"{}\" as attribute",
            name.to_string_lossy()
        ));
        return None;
    };
    let flags = match marker.args.first().map(|(_, e)| e) {
        None => 127,
        Some(e) => match vm.eval_const_expr(e, Some(&ce), None) {
            Some(Zval::Long(l)) => {
                // ATTRIBUTE_FLAGS is (1<<8)-1: the repeatable bit counts
                if l & !255 != 0 {
                    vm.plain_error("Invalid attribute flags specified");
                    return None;
                }
                l as u32
            }
            Some(v) => {
                vm.plain_error(format!(
                    "Attribute::__construct(): Argument #1 ($flags) must be of type int, {} given",
                    v.value_name()
                ));
                return None;
            }
            None => return None,
        },
    };
    if tgt & flags == 0 {
        vm.plain_error(format!(
            "Attribute \"{}\" cannot target {} (allowed targets: {})",
            name.to_string_lossy(),
            target_names(tgt),
            target_names(flags)
        ));
        return None;
    }
    // `attribute.validation_error` is set only by
    // #[\DelayedTargetValidation] on an internal attribute
    if check_decl && let Some(e) = &decl.validation_error {
        vm.throw_error("Error", e.to_string_lossy());
        return None;
    }
    // repetition is checked here only for userland attributes (an internal
    // one was checked when it was compiled), and not when repeatable
    const IS_REPEATABLE: u32 = 128;
    if check_decl
        && flags & IS_REPEATABLE == 0
        && !crate::builtins::classes::is_builtin_class(vm, &name.to_ascii_lowercase())
        && attr_repeated(&this(vm)) == Some(true)
    {
        vm.plain_error(format!(
            "Attribute \"{}\" must not be repeated",
            name.to_string_lossy()
        ));
        return None;
    }
    let o = vm.instantiate(&ce)?;
    // `std_get_constructor`: a non-public constructor is not callable
    // from the attribute's declaration site, so it throws here and the object
    // is discarded
    if let Some(f) = ce.magic.ctor.clone()
        && f.flags & crate::func::acc::PUBLIC == 0
    {
        vm.plain_error(format!(
            "Call to {} {}::__construct() from {}",
            crate::vm::objects::visibility_str(f.flags),
            ce.name.to_string_lossy(),
            match scope {
                Some(s) => format!("scope {}", s.name.to_string_lossy()),
                None => "global scope".to_string(),
            }
        ));
        return None;
    }
    if let Some(f) = ce.magic.ctor.clone() {
        let mut call = Call::new(f);
        call.called_scope = Some(ce.clone());
        if !call.func.is_static() {
            call.this = Some(o.clone());
        }
        // `get_attribute_object` pushes a dummy user frame for the
        // declaration site, so traces show where the attribute occurs; its
        // fn_flags carry ATTRIBUTE_STRICT_TYPES
        let strict = decl.strict_types;
        let pushed = match file {
            Some(f) => vm.push_trampoline_frame_strict(f, line, strict),
            None => false,
        };
        let result = vm.invoke_call_named(call, &args);
        if pushed {
            vm.pop_frame_silent();
        }
        if result.is_none() || vm.exception.is_some() {
            o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            return None;
        }
    } else {
        // `object_init_with_constructor`: no constructor, but a named argument
        // is still an unknown-parameter Error
        if let Some(Key::Str(s)) = args
            .keys()
            .find(|key| matches!(&**key, Key::Str(_)))
            .as_deref()
        {
            o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
            vm.throw_error(
                "Error",
                format!("Unknown named parameter ${}", s.to_string_lossy()),
            );
            return None;
        }
    }
    Some(o)
}
fn attr_arg_text(vm: &mut Vm, e: &crate::constexpr::CExpr) -> String {
    use crate::constexpr::CExpr;
    match e {
        CExpr::Lit(Zval::Obj(o)) => format!("object({})", o.class_name().to_string_lossy()),
        _ => cexpr_text(e, 0, Some(vm)),
    }
}
fn ra_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some((name, _)) = attr_value(vm) else {
        return Zval::Null;
    };
    let exprs = data(&this(vm), |d| d.attr.clone()).map(|x| x.1);
    let mut s = format!("Attribute [ {} ]", name.to_string_lossy());
    match &exprs {
        Some(e) if !e.is_empty() => {
            s.push_str(&format!(" {{\n  - Arguments [{}] {{\n", e.len()));
            for (i, (n, a)) in e.iter().enumerate() {
                s.push_str(&format!("    Argument #{i} [ "));
                if let Some(n) = n {
                    s.push_str(&n.to_string_lossy());
                    s.push_str(" = ");
                }
                s.push_str(&attr_arg_text(vm, a));
                s.push_str(" ]\n");
            }
            s.push_str("  }\n}\n");
        }
        _ => s.push('\n'),
    }
    print_string(vm, s)
}

pub static REFLECTION: BuiltinClass = BuiltinClass {
    name: "reflection",
    methods: &[("getmodifiernames", reflection_get_modifier_names)],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_EXTENSION: BuiltinClass = BuiltinClass {
    name: "reflectionextension",
    methods: &[
        ("__construct", rex_construct_module),
        ("getname", rex_get_name),
        ("ispersistent", rex_is_persistent),
        ("istemporary", |_, _| Zval::Bool(false)),
        ("inphp", rex_in_php),
        ("getversion", rex_get_version),
        ("getclassnames", rex_get_class_names),
        ("getclasses", rex_get_classes),
        ("getfunctions", rex_get_functions),
        ("getconstants", rex_get_constants),
        ("getinientries", rex_get_ini_entries),
        ("getdependencies", rex_get_dependencies),
        ("info", rex_info),
        ("__tostring", rex_to_string),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_GENERATOR: BuiltinClass = BuiltinClass {
    name: "reflectiongenerator",
    methods: &[
        ("__construct", rgen_construct),
        ("getfunction", rgen_get_function),
        ("getexecutinggenerator", rgen_get_executing_generator),
        ("getexecutingline", rgen_get_executing_line),
        ("getexecutingfile", rgen_get_executing_file),
        ("getthis", rgen_get_this),
        ("gettrace", rgen_get_trace),
        ("isclosed", rgen_is_closed),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
#[cfg(not(target_os = "wasi"))]
pub static REFLECTION_FIBER: BuiltinClass = BuiltinClass {
    name: "reflectionfiber",
    methods: &[
        ("__construct", rfib_construct),
        ("getfiber", rfib_get_fiber),
        ("gettrace", rfib_get_trace),
        ("getexecutingline", rfib_get_executing_line),
        ("getexecutingfile", rfib_get_executing_file),
        ("getcallable", rfib_get_callable),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_CONSTANT: BuiltinClass = BuiltinClass {
    name: "reflectionconstant",
    methods: &[
        ("__construct", rconst_construct),
        ("getname", rconst_get_name),
        ("getshortname", rconst_get_short_name),
        ("getnamespacename", rconst_get_namespace_name),
        ("getvalue", rconst_get_value),
        ("isdeprecated", rconst_is_deprecated),
        ("getfilename", rconst_get_file_name),
        ("getextensionname", rconst_get_extension_name),
        ("getextension", rconst_get_extension),
        ("__tostring", rconst_to_string),
        ("getattributes", rconst_get_attributes),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_ENUM: BuiltinClass = BuiltinClass {
    name: "reflectionenum",
    methods: &[
        ("__construct", ren_construct),
        ("hascase", ren_has_case),
        ("getcase", ren_get_case),
        ("getcases", ren_get_cases),
        ("isbacked", ren_is_backed),
        ("getbackingtype", ren_get_backing_type),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_ENUM_UNIT_CASE: BuiltinClass = BuiltinClass {
    name: "reflectionenumunitcase",
    methods: &[
        ("__construct", ren_unit_case_construct),
        ("getenum", ren_get_enum),
        // `@implementation-alias ReflectionClassConstant::getValue`
        ("getvalue", rcc_get_value),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
/// The engine extension constructor finds no loaded extension, so
/// every name (NUL bytes included) is reported as missing.
fn reflection_engine_extension_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        v => {
            vm.arg_error(
                "TypeError",
                1,
                &format!("must be of type string, {} given", v.value_name()),
            );
            return Zval::Null;
        }
    };
    vm.throw_error_bytes(
        "ReflectionException",
        &[b"Zend Extension \"", name.as_bytes(), b"\" does not exist"].concat(),
    );
    Zval::Null
}
pub static REFLECTION_ZEND_EXTENSION: BuiltinClass = BuiltinClass {
    name: "reflectionzendextension",
    methods: &[("__construct", reflection_engine_extension_construct)],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_REFERENCE: BuiltinClass = BuiltinClass {
    name: "reflectionreference",
    methods: &[
        ("fromarrayelement", rref_from_array_element),
        ("getid", rref_get_id),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
pub static REFLECTION_ENUM_BACKED_CASE: BuiltinClass = BuiltinClass {
    name: "reflectionenumbackedcase",
    methods: &[
        ("__construct", ren_backed_case_construct),
        ("getbackingvalue", ren_get_backing_value),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for Data {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(o) = &self.obj {
            visit(&Zval::Obj(o.clone()));
        }
        if let Some(r) = &self.ref_ {
            visit(&Zval::Ref(r.clone()));
        }
        // Declaration metadata is shared with the class/function registry;
        // literals there are immutable, not owned instance GC edges.
    }
}
