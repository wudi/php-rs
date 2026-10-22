//! Enums (`zend_enum.c`): case objects, cases()/from()/tryFrom().

use std::rc::Rc;

use indexmap::IndexMap;

use super::{BuiltinClass, arg};
use crate::class::{ClassEntry, ClassId, class_by_id};
use crate::func::{Func, FuncBody, ParamInfo, acc};
use crate::object::{Extra, ZObj, oflags};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub static UNIT_ENUM: BuiltinClass = BuiltinClass::new("unitenum", &[]);
pub static BACKED_ENUM: BuiltinClass = BuiltinClass::new("backedenum", &[]);

/// Case name of an enum case object (slot 0 = name).
pub fn case_name(o: &ZObj) -> ZStr {
    match o.props.borrow().first() {
        Some(Zval::Str(s)) => s.clone(),
        _ => ZStr::empty(),
    }
}

pub fn case_value(o: &ZObj) -> Zval {
    o.props.borrow().get(1).cloned().unwrap_or(Zval::Null)
}

/// RoundingMode enum case → PHP_ROUND_* value.
pub fn rounding_mode_value(o: &ZObj) -> i64 {
    match case_name(o).as_bytes() {
        b"HalfAwayFromZero" => 1,
        b"HalfTowardsZero" => 2,
        b"HalfEven" => 3,
        b"HalfOdd" => 4,
        b"PositiveInfinity" => 5,
        b"NegativeInfinity" => 6,
        b"TowardsZero" => 7,
        b"AwayFromZero" => 8,
        _ => 1,
    }
}

/// The singleton object for `Enum::Case`.
pub fn enum_case(vm: &mut Vm, ce: &Rc<ClassEntry>, name: &ZStr) -> Option<Zval> {
    if let Some(v) = ce.enum_cases.borrow().get(name) {
        return Some(v.clone());
    }
    let c = ce.consts.get(name.as_bytes())?.clone();
    let mut props = vec![Zval::Str(name.clone())];
    if ce.enum_backing != 0 {
        let v = match &c.expr {
            Some(e) => vm.eval_const_expr(e, Some(ce), Some(ce))?,
            None => Zval::Null,
        };
        let ok = match (&v, ce.enum_backing) {
            (Zval::Long(_), mask::LONG) => true,
            (Zval::Str(_), mask::STRING) => true,
            _ => false,
        };
        if !ok {
            vm.type_error(format!(
                "Enum case value must be {}, {} given",
                if ce.enum_backing == mask::LONG {
                    "int"
                } else {
                    "string"
                },
                v.value_name()
            ));
            return None;
        }
        props.push(v);
    }
    let n = ce.slots.len();
    props.resize(n.max(props.len()), Zval::Undef);
    let o = ZObj::new(ce.clone(), props, Extra::None);
    o.set_flag(oflags::ENUM_CASE);
    for f in o.slot_flags.borrow_mut().iter_mut() {
        *f |= crate::object::SLOT_RO_INIT;
    }
    let z = Zval::Obj(o);
    // the case may have been created while evaluating (recursion)
    if let Some(v) = ce.enum_cases.borrow().get(name) {
        return Some(v.clone());
    }
    ce.enum_cases.borrow_mut().insert(name.clone(), z.clone());
    Some(z)
}

fn called_enum(vm: &Vm) -> Option<Rc<ClassEntry>> {
    vm.frames.last().and_then(|f| {
        f.called_scope
            .clone()
            .or_else(|| f.func.scope.map(class_by_id))
    })
}

fn cases(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(ce) = called_enum(vm) else {
        return Zval::Null;
    };
    let names: Vec<ZStr> = ce
        .consts
        .values()
        .filter(|c| c.flags & acc::CASE != 0)
        .map(|c| c.name.clone())
        .collect();
    let mut out = Vec::new();
    for n in names {
        match enum_case(vm, &ce, &n) {
            Some(v) => out.push(v),
            None => return Zval::Null,
        }
    }
    Zval::arr(crate::array::ZArray::from_list(out))
}

fn from_impl(vm: &mut Vm, args: &[Zval], try_: bool) -> Zval {
    let Some(ce) = called_enum(vm) else {
        return Zval::Null;
    };
    let mut v = arg(args, 0);
    // coerce to the backing type
    if ce.enum_backing == mask::LONG {
        if let Zval::Str(s) = &v {
            match crate::vm::ops::is_numeric_str(s, false) {
                Some(crate::vm::ops::NumInfo {
                    num: crate::vm::ops::Num::Long(l),
                    ..
                }) => v = Zval::Long(l),
                _ => {
                    vm.type_error(format!(
                        "{}::{}(): Argument #1 ($value) must be of type int, string given",
                        ce.name.to_string_lossy(),
                        if try_ { "tryFrom" } else { "from" }
                    ));
                    return Zval::Null;
                }
            }
        }
    } else if let Zval::Long(l) = &v {
        v = Zval::Str(ZStr::from(l.to_string()));
    }
    let names: Vec<ZStr> = ce
        .consts
        .values()
        .filter(|c| c.flags & acc::CASE != 0)
        .map(|c| c.name.clone())
        .collect();
    for n in names {
        let Some(case) = enum_case(vm, &ce, &n) else {
            return Zval::Null;
        };
        if let Zval::Obj(o) = &case {
            if crate::vm::ops::is_identical(vm, &case_value(o), &v) {
                return case;
            }
        }
    }
    if try_ {
        return Zval::Null;
    }
    let shown = match &v {
        Zval::Str(s) => format!("\"{}\"", s.to_string_lossy()),
        other => String::from_utf8_lossy(&vm.zval_to_bytes_silent(other)).into_owned(),
    };
    vm.value_error(format!(
        "{} is not a valid backing value for enum {}",
        shown,
        ce.name.to_string_lossy()
    ));
    Zval::Null
}

fn from(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    from_impl(vm, args, false)
}
fn try_from(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    from_impl(vm, args, true)
}

fn mk(
    name: &str,
    id: ClassId,
    h: crate::func::BuiltinFn,
    params: Vec<ParamInfo>,
    ret: TypeDecl,
) -> Rc<Func> {
    let required = params.len() as u32;
    Rc::new(Func {
        name: ZStr::from(name),
        scope: Some(id),
        flags: acc::PUBLIC | acc::STATIC | acc::HAS_RETURN_TYPE,
        params,
        required,
        ret_type: Some(ret),
        body: FuncBody::Builtin(h),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

pub fn add_enum_methods(
    _vm: &mut Vm,
    methods: &mut IndexMap<ZStr, Rc<Func>>,
    id: ClassId,
    backed: bool,
) {
    methods.insert(
        ZStr::from("cases"),
        mk("cases", id, cases, vec![], TypeDecl::simple(mask::ARRAY)),
    );
    if backed {
        let mut p = ParamInfo::new("value");
        p.ty = Some(TypeDecl::simple(mask::LONG | mask::STRING));
        methods.insert(
            ZStr::from("from"),
            mk(
                "from",
                id,
                from,
                vec![p.clone()],
                TypeDecl::simple(mask::STATIC),
            ),
        );
        methods.insert(
            ZStr::from("tryfrom"),
            mk(
                "tryFrom",
                id,
                try_from,
                vec![p],
                TypeDecl::simple(mask::STATIC | mask::NULL),
            ),
        );
    }
}
