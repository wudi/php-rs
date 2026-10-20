//! Native reflection support.

use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::{ClassEntry, PropInfo};
use crate::func::{AttrDecl, Func, acc};
use crate::object::{Extra, ZObj};
use crate::types::TypeDecl;
use crate::vm::{Call, Vm};
use crate::zval::{ZStr, Zval};

#[derive(Default)]
struct Data {
    class: Option<Rc<ClassEntry>>,
    func: Option<Rc<Func>>,
    param: Option<usize>,
    prop: Option<Rc<PropInfo>>,
    attr: Option<(ZStr, Rc<ZArray>)>,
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
fn method(ce: &ClassEntry, name: &[u8]) -> Option<Rc<Func>> {
    ce.methods
        .get(&ZStr::from_slice(name).to_ascii_lowercase())
        .cloned()
}
fn reflection_object(vm: &mut Vm, name: &[u8]) -> Option<ZObj> {
    vm.find_class(name).and_then(|ce| vm.instantiate(&ce))
}
fn method_object(vm: &mut Vm, ce: Rc<ClassEntry>, f: Rc<Func>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionmethod") else {
        return Zval::Null;
    };
    data(&o, |d| {
        d.class = Some(ce);
        d.func = Some(f);
    });
    Zval::Obj(o)
}
fn property_object(vm: &mut Vm, ce: Rc<ClassEntry>, p: Rc<PropInfo>) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionproperty") else {
        return Zval::Null;
    };
    data(&o, |d| {
        d.class = Some(ce);
        d.prop = Some(p);
    });
    Zval::Obj(o)
}
fn named_type(vm: &mut Vm, ty: &TypeDecl) -> Zval {
    let Some(o) = reflection_object(vm, b"reflectionnamedtype") else {
        return Zval::Null;
    };
    data(&o, |d| {
        d.attr = Some((
            ZStr::from_slice(ty.to_string_plain().as_bytes()),
            Rc::new(ZArray::new()),
        ))
    });
    Zval::Obj(o)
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
        Some(ce) => data(&this(vm), |d| d.class = Some(ce)),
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
    let found = get_class(&this(vm))
        .is_some_and(|ce| str_arg(arg(args, 0)).is_some_and(|n| method(&ce, &n).is_some()));
    Zval::Bool(found)
}
fn rc_has_property(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let found = get_class(&this(vm)).is_some_and(|ce| {
        str_arg(arg(args, 0)).is_some_and(|n| ce.props.contains_key(n.as_bytes()))
    });
    Zval::Bool(found)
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
    match method(&ce, &name) {
        Some(f) => method_object(vm, ce, f),
        None => {
            vm.throw_error(
                "ReflectionException",
                format!(
                    "Method {}::{} does not exist",
                    ce.name.to_string_lossy(),
                    name.to_string_lossy()
                ),
            );
            Zval::Null
        }
    }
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
fn rc_get_constants(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return empty();
    };
    let mut out = ZArray::new();
    let mut chain = Vec::new();
    let mut current = Some(ce.clone());
    while let Some(c) = current {
        chain.push(c.clone());
        current = c.parent.clone();
    }
    for owner in chain {
        for (name, constant) in &ce.consts {
            if constant.ce == owner.id && out.get_str(name.as_bytes()).is_none() {
                if let Some(value) = vm.class_constant_scoped(&ce, name, None) {
                    out.set(Key::Str(name.clone()), value);
                }
            }
        }
    }
    Zval::arr(out)
}
fn rc_get_property(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(ce) = get_class(&this(vm)) else {
        return Zval::Null;
    };
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type string");
        return Zval::Null;
    };
    match ce.props.get(name.as_bytes()).cloned() {
        Some(p) => property_object(vm, ce, p),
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
    for p in ce.props.values() {
        out.push(property_object(vm, ce.clone(), p.clone()));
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
            && !ce
                .magic
                .ctor
                .as_ref()
                .is_some_and(|f| f.flags & acc::PRIVATE != 0),
    )
}
fn rc_get_attributes(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_class(&this(vm)).map_or_else(empty, |ce| attrs(vm, &ce.attrs))
}

fn ro_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if !matches!(arg(args, 0), Zval::Obj(_)) {
        vm.arg_error("TypeError", 1, "must be of type object");
        return Zval::Null;
    }
    rc_construct(vm, args)
}
fn rm_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let object_or_class = arg(args, 0);
    let Some(name) = str_arg(arg(args, 1)) else {
        vm.arg_error("TypeError", 2, "must be of type string");
        return Zval::Null;
    };
    let cname = match object_or_class {
        Zval::Str(s) => s,
        Zval::Obj(o) => o.class_name().clone(),
        _ => {
            vm.arg_error("TypeError", 1, "must be of type object|string");
            return Zval::Null;
        }
    };
    let Some(ce) = vm.find_class(&cname) else {
        vm.throw_error(
            "ReflectionException",
            format!("Class \"{}\" does not exist", cname.to_string_lossy()),
        );
        return Zval::Null;
    };
    match method(&ce, &name) {
        Some(f) => data(&this(vm), |d| {
            d.class = Some(ce);
            d.func = Some(f);
        }),
        None => vm.throw_error(
            "ReflectionException",
            format!(
                "Method {}::{} does not exist",
                cname.to_string_lossy(),
                name.to_string_lossy()
            ),
        ),
    }
    Zval::Null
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
    let mut out = ZArray::new();
    for i in 0..f.params.len() {
        let Some(o) = reflection_object(vm, b"reflectionparameter") else {
            continue;
        };
        data(&o, |d| {
            d.func = Some(f.clone());
            d.param = Some(i);
        });
        out.push(Zval::Obj(o));
    }
    Zval::arr(out)
}
fn fa_return_type(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    get_func(&this(vm))
        .and_then(|f| f.ret_type.as_ref().map(|t| named_type(vm, t)))
        .unwrap_or(Zval::Null)
}
fn rm_invoke(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(f) = get_func(&this(vm)) else {
        return Zval::Null;
    };
    if f.is_static() {
        let mut call = Call::new(f);
        call.called_scope = get_class(&this(vm));
        return vm
            .invoke_call(call, args[1..].to_vec())
            .unwrap_or(Zval::Null);
    }
    match arg(args, 0) {
        Zval::Obj(o) => vm
            .call_method_func(o, f, args[1..].to_vec())
            .unwrap_or(Zval::Null),
        _ => {
            vm.throw_error(
                "TypeError",
                "ReflectionMethod::invoke(): Argument #1 ($object) must be of type ?object",
            );
            Zval::Null
        }
    }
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

fn rf_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(name) = str_arg(arg(args, 0)) else {
        vm.arg_error("TypeError", 1, "must be of type Closure|string");
        return Zval::Null;
    };
    match vm.find_function(&name) {
        Some(f) => data(&this(vm), |d| d.func = Some(f)),
        None => vm.throw_error(
            "ReflectionException",
            format!("Function {}() does not exist", name.to_string_lossy()),
        ),
    }
    Zval::Null
}
fn rf_invoke(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    get_func(&this(vm))
        .and_then(|f| vm.invoke_call(Call::new(f), args.to_vec()))
        .unwrap_or(Zval::Null)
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
fn rp_default_available(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    Zval::Bool(with_param(vm, |p| p.default.is_some()).unwrap_or(false))
}
fn rp_default(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    match with_param(vm, |p| p.default.clone()).flatten() {
        Some(e) => vm.eval_const_expr(&e, None, None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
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
        Some(p) => data(&this(vm), |d| {
            d.class = Some(ce);
            d.prop = Some(p)
        }),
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
fn rprop_get_value(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(p) = get_prop(&this(vm)) else {
        return Zval::Null;
    };
    match arg(args, 0) {
        Zval::Obj(o) if !p.is_static() => o
            .props
            .borrow()
            .get(p.slot as usize)
            .map(Zval::deref)
            .unwrap_or(Zval::Null),
        _ => Zval::Null,
    }
}
fn attr_value(vm: &Vm) -> Option<(ZStr, Rc<ZArray>)> {
    data(&this(vm), |d| d.attr.clone())
}
fn rnt_string(vm: &mut Vm, _: &mut [Zval]) -> Zval {
    attr_value(vm).map(|x| Zval::Str(x.0)).unwrap_or(Zval::Null)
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
        ("newinstance", rc_new_instance),
        ("getconstants", rc_get_constants),
        ("getproperty", rc_get_property),
        ("getproperties", rc_get_properties),
        ("isinstantiable", rc_is_instantiable),
        ("getattributes", rc_get_attributes),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_OBJECT: BuiltinClass = BuiltinClass {
    name: "reflectionobject",
    methods: &[("__construct", ro_construct)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_FUNCTION_ABSTRACT: BuiltinClass = BuiltinClass {
    name: "reflectionfunctionabstract",
    methods: &[
        ("getname", fa_name),
        ("getnumberofparameters", fa_nparams),
        ("getnumberofrequiredparameters", fa_required),
        ("getparameters", fa_parameters),
        ("getreturntype", fa_return_type),
        ("isstatic", rm_static),
        ("getattributes", fa_attrs),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_METHOD: BuiltinClass = BuiltinClass {
    name: "reflectionmethod",
    methods: &[
        ("__construct", rm_construct),
        ("getname", fa_name),
        ("getnumberofparameters", fa_nparams),
        ("getnumberofrequiredparameters", fa_required),
        ("getparameters", fa_parameters),
        ("getreturntype", fa_return_type),
        ("invoke", rm_invoke),
        ("ispublic", rm_public),
        ("isprivate", rm_private),
        ("isprotected", rm_protected),
        ("isstatic", rm_static),
        ("getattributes", fa_attrs),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_FUNCTION: BuiltinClass = BuiltinClass {
    name: "reflectionfunction",
    methods: &[
        ("__construct", rf_construct),
        ("getname", fa_name),
        ("getnumberofparameters", fa_nparams),
        ("getparameters", fa_parameters),
        ("invoke", rf_invoke),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_PARAMETER: BuiltinClass = BuiltinClass {
    name: "reflectionparameter",
    methods: &[
        ("getname", rp_name),
        ("gettype", rp_type),
        ("isdefaultvalueavailable", rp_default_available),
        ("getdefaultvalue", rp_default),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_PROPERTY: BuiltinClass = BuiltinClass {
    name: "reflectionproperty",
    methods: &[
        ("__construct", rprop_construct),
        ("getvalue", rprop_get_value),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectiontype",
    methods: &[("__tostring", rnt_string)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_NAMED_TYPE: BuiltinClass = BuiltinClass {
    name: "reflectionnamedtype",
    methods: &[("__tostring", rnt_string)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_ATTRIBUTE: BuiltinClass = BuiltinClass {
    name: "reflectionattribute",
    methods: &[("getname", ra_name), ("getarguments", ra_args)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
pub static REFLECTION_EXCEPTION: BuiltinClass = BuiltinClass {
    name: "reflectionexception",
    methods: &[("__construct", rex_construct)],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
};
