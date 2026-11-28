//! Enums (`zend_enum.c`): case objects, cases()/from()/tryFrom().

use crate::args::Arguments as CallArgs;
use std::collections::HashMap;
use std::rc::Rc;

use crate::array::FastIndexMap as IndexMap;

use super::{BuiltinClass, arg};
use crate::class::{ClassEntry, ClassId, cflags, class_by_id};
use crate::func::{Func, FuncBody, FuncRef, ParamInfo, acc};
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

/// Materialize one case object without running the backed-table checks.
fn make_case(vm: &mut Vm, ce: &Rc<ClassEntry>, name: &ZStr) -> Option<Zval> {
    if let Some(v) = ce.enum_cases.borrow().get(name) {
        return Some(v.clone());
    }
    let c = ce.consts.get(name.as_bytes())?.clone();
    // Zend stores the case name as an interned string on the object
    let mut props = vec![Zval::Str(ZStr::interned(name.rc()))];
    if ce.enum_backing != 0 {
        let v = match &c.expr {
            Some(e) => vm.eval_const_expr(e, Some(ce), Some(ce))?,
            None => Zval::Null,
        };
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
    if let Some(v) = ce.enum_cases.borrow().get(name) {
        return Some(v.clone());
    }
    ce.enum_cases.borrow_mut().insert(name.clone(), z.clone());
    Some(z)
}

/// `zend_enum_build_backed_enum_table`: evaluate every case, reject type
/// mismatches and duplicate backing values. Re-run until it succeeds so a
/// failed attempt keeps throwing on later accesses.
fn ensure_backed(vm: &mut Vm, ce: &Rc<ClassEntry>) -> bool {
    if ce.enum_backing == 0 || ce.backed_ok.get() {
        return true;
    }
    // an internal enum's table is built in C from known-good values; Zend
    // evaluates a case constant's AST only when that case is first fetched,
    // so the case objects (and their handles) appear in fetch order
    if ce.flags & cflags::INTERNAL != 0 {
        ce.backed_ok.set(true);
        return true;
    }
    let names: Vec<ZStr> = ce
        .consts
        .values()
        .filter(|c| c.flags & acc::CASE != 0)
        .map(|c| c.name.clone())
        .collect();
    let mut by_long: HashMap<i64, ZStr> = HashMap::new();
    let mut by_str: HashMap<Vec<u8>, ZStr> = HashMap::new();
    let want = if ce.enum_backing == mask::LONG {
        "int"
    } else {
        "string"
    };
    for n in &names {
        let Some(case) = make_case(vm, ce, n) else {
            return false;
        };
        let Zval::Obj(o) = &case else {
            return false;
        };
        let v = case_value(o);
        let ok = match (&v, ce.enum_backing) {
            (Zval::Long(_), mask::LONG) => true,
            (Zval::Str(_), mask::STRING) => true,
            _ => false,
        };
        if !ok {
            // `zend_type_error`: catchable TypeError, same message as Zend
            vm.type_error(format!(
                "Enum case type {} does not match enum backing type {want}",
                v.value_name()
            ));
            return false;
        }
        match &v {
            Zval::Long(k) => {
                if let Some(prev) = by_long.insert(*k, n.clone()) {
                    vm.throw_error(
                        "Error",
                        format!(
                            "Duplicate value in enum {} for cases {} and {}",
                            ce.name.to_string_lossy(),
                            prev.to_string_lossy(),
                            n.to_string_lossy()
                        ),
                    );
                    return false;
                }
            }
            Zval::Str(s) => {
                if let Some(prev) = by_str.insert(s.as_bytes().to_vec(), n.clone()) {
                    vm.throw_error(
                        "Error",
                        format!(
                            "Duplicate value in enum {} for cases {} and {}",
                            ce.name.to_string_lossy(),
                            prev.to_string_lossy(),
                            n.to_string_lossy()
                        ),
                    );
                    return false;
                }
            }
            _ => {}
        }
    }
    ce.backed_ok.set(true);
    true
}

/// The singleton object for `Enum::Case`.
pub fn enum_case(vm: &mut Vm, ce: &Rc<ClassEntry>, name: &ZStr) -> Option<Zval> {
    if ce.enum_backing != 0 && !ensure_backed(vm, ce) {
        return None;
    }
    make_case(vm, ce, name)
}

fn called_enum(vm: &Vm) -> Option<Rc<ClassEntry>> {
    vm.frames.last().and_then(|f| {
        f.called_scope
            .clone()
            .or_else(|| f.func.scope.map(class_by_id))
    })
}

fn cases(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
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

fn from_impl(vm: &mut Vm, args: &CallArgs, try_: bool) -> Zval {
    let Some(ce) = called_enum(vm) else {
        return Zval::Null;
    };
    let mut v = arg(args, 0);
    // coerce / type-check the argument before building the backed table
    // (`zend_enum_from_base` runs ZEND_PARSE_PARAMETERS first)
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
    if !ensure_backed(vm, &ce) {
        return Zval::Null;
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

fn from(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    from_impl(vm, args, false)
}
fn try_from(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    from_impl(vm, args, true)
}

fn mk(
    name: &str,
    id: ClassId,
    h: crate::func::BuiltinFn,
    params: Vec<ParamInfo>,
    ret: TypeDecl,
) -> FuncRef {
    let required = params.len() as u32;
    FuncRef::new(Func {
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
    vm: &mut Vm,
    methods: &mut IndexMap<ZStr, FuncRef>,
    id: ClassId,
    backed: bool,
    decl: &crate::compile::ClassDecl,
) -> bool {
    let cn = decl.name.to_string_lossy();
    let insert = |vm: &mut Vm,
                  methods: &mut IndexMap<ZStr, FuncRef>,
                  key: &str,
                  display: &str,
                  f: FuncRef|
     -> bool {
        let k = ZStr::from(key);
        if let Some(existing) = methods.get(&k) {
            // a user method declared on the enum itself conflicts; a trait's
            // `cases()`/`from()` is silently ignored (`traits-no-cases-method`)
            // and interface abstracts are overwritten
            if existing.scope == Some(id) && existing.trait_scope.is_none() && existing.is_user() {
                vm.error_at(
                    crate::vm::E::COMPILE_ERROR,
                    &format!("Cannot redeclare {cn}::{display}()"),
                    decl.filename.clone(),
                    decl.line_start,
                );
                return false;
            }
        }
        methods.insert(k, f);
        true
    };
    if !insert(
        vm,
        methods,
        "cases",
        "cases",
        mk("cases", id, cases, vec![], TypeDecl::simple(mask::ARRAY)),
    ) {
        return false;
    }
    if backed {
        let mut p = ParamInfo::new("value");
        p.ty = Some(TypeDecl::simple(mask::LONG | mask::STRING));
        if !insert(
            vm,
            methods,
            "from",
            "from",
            mk(
                "from",
                id,
                from,
                vec![p.clone()],
                TypeDecl::simple(mask::STATIC),
            ),
        ) {
            return false;
        }
        if !insert(
            vm,
            methods,
            "tryfrom",
            "tryFrom",
            mk(
                "tryFrom",
                id,
                try_from,
                vec![p],
                TypeDecl::simple(mask::STATIC | mask::NULL),
            ),
        ) {
            return false;
        }
    }
    true
}
