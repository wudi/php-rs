//! `zend_get_property_hook_trampoline`: the internal function behind
//! `parent::$prop::get()/set()` when the parent property has no hook.

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use crate::func::{Func, FuncBody, ParamInfo, acc};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::arg;

/// The internal trampoline for `$prop::get`/`$prop::set`. The property name is
/// the function's own name ("$prop::get"), so no extra state is needed.
pub fn trampoline_func(scope: crate::class::ClassId, prop: &ZStr, is_set: bool) -> Rc<Func> {
    let name = ZStr::from(format!(
        "${}::{}",
        prop.to_string_lossy(),
        if is_set { "set" } else { "get" }
    ));
    let params = if is_set {
        vec![ParamInfo::new("value")]
    } else {
        Vec::new()
    };
    Rc::new(Func {
        name,
        scope: Some(scope),
        flags: acc::PUBLIC | acc::USER_ARG_INFO,
        params,
        required: is_set as u32,
        ret_type: None,
        body: FuncBody::Builtin(if is_set {
            parent_hook_set
        } else {
            parent_hook_get
        }),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

/// Property name from the trampoline's function name ("$prop::get").
fn prop_name(vm: &Vm) -> Option<ZStr> {
    let f = &vm.frames.last()?.func;
    let name = f.name.as_bytes();
    let start = name.iter().position(|&b| b == b'$')? + 1;
    let end = name.windows(2).position(|w| w == b"::")?;
    (start <= end).then(|| ZStr::from_slice(&name[start..end]))
}

/// `zend_parent_hook_get_trampoline`: `read_property` with no `__get`.
fn parent_hook_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (Some(o), Some(prop)) = (vm.this(), prop_name(vm)) else {
        return Zval::Null;
    };
    // `zend_wrong_parameters_none_error()`: the trampoline takes no argument
    if !args.is_empty() {
        vm.throw_error("ArgumentCountError", arity_error(vm, "get", 0, args.len()));
        return Zval::Null;
    }
    // `obj->handlers->read_property(obj, prop, BP_VAR_R, NULL, &rv)`
    vm.read_backing_property(&o, &prop)
}

/// `zend_parent_hook_set_trampoline`: `write_property` with no `__set`.
fn parent_hook_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (Some(o), Some(prop)) = (vm.this(), prop_name(vm)) else {
        return Zval::Null;
    };
    if args.len() != 1 {
        vm.throw_error("ArgumentCountError", arity_error(vm, "set", 1, args.len()));
        return Zval::Null;
    }
    let v = arg(args, 0);
    vm.write_backing_property(&o, &prop, v)
        .unwrap_or(Zval::Null)
}

/// "A::$prop::get() expects exactly 0 arguments, 1 given": the class is the
/// trampoline's declaring scope, the name is the property-hook form.
fn arity_error(vm: &Vm, kind: &str, want: usize, got: usize) -> String {
    let (Some(class), Some(prop)) = (
        vm.frames.last().and_then(|f| f.func.scope),
        vm.frames.last().and_then(|_| prop_name(vm)),
    ) else {
        return String::new();
    };
    format!(
        "{}::${}::{kind}() expects exactly {want} argument{}, {got} given",
        crate::class::class_by_id(class).name.to_string_lossy(),
        prop.to_string_lossy(),
        if want == 1 { "" } else { "s" }
    )
}
