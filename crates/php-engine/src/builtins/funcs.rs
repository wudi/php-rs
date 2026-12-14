//! Function handling (`ext/standard/basic_functions.c`, Zend builtins)
//! plus the Closure and Generator classes.

use crate::args::Arguments as CallArgs;
use std::borrow::Cow;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::{FuncRef, acc};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::closure::ClosureData;
use crate::vm::generator::GenState;
use crate::zval::{ZStr, Zval};

fn func_get_args(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ex = vm.caller_frame();
    if ex.is_some_and(|fi| vm.caller_is_code_frame(fi)) {
        vm.plain_error("func_get_args() cannot be called from the global scope");
        return Zval::Null;
    }
    if vm.forbid_dynamic_call() {
        return Zval::Null;
    }
    match ex {
        Some(fi) => Zval::arr(vm.frame_args_positional(fi)),
        None => Zval::new_arr(),
    }
}

fn func_num_args(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ex = vm.caller_frame();
    if ex.is_some_and(|fi| vm.caller_is_code_frame(fi)) {
        vm.plain_error("func_num_args() must be called from a function context");
        return Zval::Null;
    }
    if vm.forbid_dynamic_call() {
        return Zval::Long(-1);
    }
    Zval::Long(ex.map_or(-1, |fi| vm.frames[fi].num_args as i64))
}

fn func_get_arg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = crate::vm::ops::to_long(&arg(args, 0));
    if n < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let ex = vm.caller_frame();
    if ex.is_some_and(|fi| vm.caller_is_code_frame(fi)) {
        vm.plain_error("func_get_arg() cannot be called from the global scope");
        return Zval::Null;
    }
    if vm.forbid_dynamic_call() {
        return Zval::Null;
    }
    let Some(fi) = ex else { return Zval::Null };
    let all = vm.frame_args_positional(fi);
    match all.get_int(n) {
        Some(v) => v.deref(),
        None => {
            vm.arg_value_error(1, "must be less than the number of the arguments passed to the currently executed function");
            Zval::Null
        }
    }
}

fn function_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(args, 0));
    Zval::Bool(vm.find_function(&n).is_some())
}

fn is_callable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let syntax_only = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let mut name = ZStr::empty();
    let r = if syntax_only {
        match &v {
            Zval::Str(_) => true,
            Zval::Arr(a) => {
                a.len() == 2
                    && matches!(a.get_int(1).map(|v| v.deref()), Some(Zval::Str(_)))
                    && matches!(
                        a.get_int(0).map(|v| v.deref()),
                        Some(Zval::Str(_) | Zval::Obj(_))
                    )
            }
            Zval::Obj(o) => o.ce().lcname.as_bytes() == b"closure" || o.ce().magic.invoke.is_some(),
            _ => false,
        }
    } else {
        vm.is_callable(&v, Some(&mut name))
    };
    if args.len() > 2
        && let Zval::Ref(r) = &(*args.at(2))
    {
        r.set(Zval::Str(crate::vm::calls::callable_name(&v)));
    }
    Zval::Bool(r)
}

/// The ZPP failure text for a `callable` argument (nullable ones say
/// "must be a valid callback or null").
pub(crate) fn callback_type_error(vm: &mut Vm, cb: &Zval, argno: usize, nullable: bool) {
    let what = if nullable {
        "must be a valid callback or null"
    } else {
        "must be a valid callback"
    };
    let reason =
        validate_reason(vm, cb, argno).unwrap_or_else(|| "no array or string given".to_string());
    vm.arg_type_error(argno, &format!("{what}, {reason}"));
}

/// The `zend_fcall_info_init` diagnostic for a non-callable value
/// (`zend_is_callable_at_frame` + `zend_is_callable_check_func`).
pub(crate) fn validate_reason(vm: &mut Vm, cb: &Zval, _argno: usize) -> Option<String> {
    match cb.deref() {
        Zval::Str(s) => {
            if let Some(p) = crate::vm::calls::find_double_colon(&s) {
                let cname = ZStr::from_slice(&s[..p]);
                // ZPP's is_callable() already ran the autoloaders, so the
                // diagnostic lookup must not run them again. self/parent/
                // static still resolve here, which raises their once-per-call
                // "Use of ... in callables" deprecation.
                let relative = matches!(
                    cname.as_bytes().to_ascii_lowercase().as_slice(),
                    b"self" | b"parent" | b"static"
                );
                let ce = match if relative {
                    vm.callable_class_ex(&cname, false)
                } else {
                    vm.find_class_noload(cname.as_bytes())
                } {
                    Some(ce) => ce,
                    None => {
                        return Some(callable_class_reason(
                            vm.scope_of(vm.caller_frame_idx()).as_ref(),
                            &cname,
                        ));
                    }
                };
                return Some(method_reason(vm, &ce, &s[p + 2..], None));
            }
            Some(format!(
                "function \"{}\" not found or invalid function name",
                s.to_string_lossy()
            ))
        }
        Zval::Arr(a) => {
            if a.len() != 2 {
                return Some("array callback must have exactly two members".into());
            }
            let (Some(t), Some(m)) = (a.get_int(0), a.get_int(1)) else {
                return Some("array callback has to contain indices 0 and 1".into());
            };
            // `zend_is_callable_at_frame` checks both members' types before it
            // resolves the class
            if !matches!(t.deref(), Zval::Obj(_) | Zval::Str(_)) {
                return Some("first array member is not a valid class name or object".into());
            }
            let Zval::Str(mname) = m.deref() else {
                return Some("second array member is not a valid method".into());
            };
            // `zend_fcall_info_init` validates the class member first
            let (obj_ce, ce) = match t.deref() {
                Zval::Obj(o) => (Some(o.ce().clone()), o.ce().clone()),
                Zval::Str(cn) => {
                    // ZPP's is_callable already autoloaded. A second lookup
                    // must not (zend_fcall_info_init reuses that error),
                    // except self/parent/static, whose deprecation is reported
                    // on this pass because the check suppressed it.
                    let relative = matches!(
                        cn.as_bytes().to_ascii_lowercase().as_slice(),
                        b"self" | b"parent" | b"static"
                    );
                    if relative {
                        match vm.callable_class_ex(&cn, false) {
                            Some(c) => (None, c),
                            None => {
                                return Some(callable_class_reason(
                                    vm.scope_of(vm.caller_frame_idx()).as_ref(),
                                    &cn,
                                ));
                            }
                        }
                    } else {
                        match vm.find_class_noload(cn.as_bytes()) {
                            Some(c) => (None, c),
                            None => {
                                return Some(callable_class_reason(
                                    vm.scope_of(vm.caller_frame_idx()).as_ref(),
                                    &cn,
                                ));
                            }
                        }
                    }
                }
                _ => unreachable!(),
            };
            // `["Class", "Parent::method"]`: the member names its own class,
            // relative to the first member, which must be a subclass of it
            // (`zend_is_callable_check_func`, zend_API.c:3919)
            let (ce, mname) = match crate::vm::calls::find_double_colon(&mname) {
                Some(p) => {
                    let cname = ZStr::from_slice(&mname[..p]);
                    let Some(c) =
                        vm.callable_class_in(&cname, true, Some(ce.clone()), vm.caller_frame_idx())
                    else {
                        return Some(callable_class_reason(Some(&ce), &cname));
                    };
                    if !ce.instance_of(&c) {
                        return Some(format!(
                            "class {} is not a subclass of {}",
                            ce.name.to_string_lossy(),
                            c.name.to_string_lossy()
                        ));
                    }
                    // `zend_is_callable_check_func` reports the array form
                    // (zend_API.c:3950); ZPP's own fcall_info_init does not
                    // suppress deprecations
                    vm.deprecated(format!(
                        "Callables of the form [\"{}\", \"{}\"] are deprecated",
                        ce.name.c_str(),
                        mname.to_string_lossy()
                    ));
                    (c, ZStr::from_slice(&mname[p + 2..]))
                }
                None => (ce, mname),
            };
            Some(method_reason(vm, &ce, &mname, obj_ce.as_ref()))
        }
        _ => None,
    }
}

/// `zend_is_callable_check_class`'s failure text for a name that did not
/// resolve. `scope` is the scope the name was resolved against: the calling
/// frame's, or the array member's own class.
fn callable_class_reason(scope: Option<&Rc<crate::class::ClassEntry>>, name: &ZStr) -> String {
    match name.as_bytes().to_ascii_lowercase().as_slice() {
        b"self" => "cannot access \"self\" when no class scope is active".into(),
        b"parent" if scope.is_none() => {
            "cannot access \"parent\" when no class scope is active".into()
        }
        b"parent" => "cannot access \"parent\" when current class scope has no parent".into(),
        b"static" => "cannot access \"static\" when no class scope is active".into(),
        _ => format!("class \"{}\" not found", name.to_string_lossy()),
    }
}

/// `zend_is_callable_check_func`'s method diagnostics: abstract, static
/// mismatch, then visibility.
fn method_reason(
    vm: &mut Vm,
    ce: &Rc<crate::class::ClassEntry>,
    mname: &[u8],
    obj_ce: Option<&Rc<crate::class::ClassEntry>>,
) -> String {
    let lc = mname.to_ascii_lowercase();
    let fi = vm.caller_frame_idx();
    let scope = vm.scope_of(fi);
    let Some(f) = ce.methods.get(lc.as_slice()).cloned() else {
        // `zend_std_get_static_method`'s `get_static_method_fallback`: a
        // `__callstatic`, or `__call` when the calling frame's `$this` is an
        // instance of the class, answers for a missing method
        // (zend_object_handlers.c:2017)
        if ce.magic.callstatic.is_some() {
            return String::new();
        }
        if ce.magic.call.is_some()
            && vm.frames[fi]
                .this
                .as_ref()
                .is_some_and(|t| t.ce().instance_of(ce))
        {
            return String::new();
        }
        return format!(
            "class {} does not have a method \"{}\"",
            ce.name.to_string_lossy(),
            String::from_utf8_lossy(mname)
        );
    };
    if f.is_abstract() {
        return format!(
            "cannot call abstract method {}::{}()",
            ce.name.to_string_lossy(),
            f.name.to_string_lossy()
        );
    }
    // an object first member makes the call an instance call
    if obj_ce.is_none() && !f.is_static() {
        return format!(
            "non-static method {}::{}() cannot be called statically",
            ce.name.to_string_lossy(),
            f.name.to_string_lossy()
        );
    }
    let accessible = if f.flags & acc::PRIVATE != 0 {
        f.scope == scope.as_ref().map(|s| s.id)
    } else if f.flags & acc::PROTECTED != 0 {
        f.scope.is_some_and(|sid| {
            crate::vm::objects::check_protected(&crate::class::class_by_id(sid), scope.as_ref())
        })
    } else {
        true
    };
    if !accessible {
        let vis = if f.flags & acc::PRIVATE != 0 {
            "private"
        } else {
            "protected"
        };
        return format!(
            "cannot access {vis} method {}::{}()",
            ce.name.to_string_lossy(),
            f.name.to_string_lossy()
        );
    }
    String::new()
}

fn resolve_callback_param(vm: &mut Vm, fi: usize, cb: &Zval) -> Option<crate::vm::Call> {
    let call = vm.callable_to_call(fi, cb, false);
    if vm.exception.is_some() {
        // ZPP still raises the callable parameter TypeError when resolving
        // self/parent/static invoked a deprecation handler that threw. The
        // handler's exception becomes the TypeError's previous exception.
        vm.arg_type_error(1, "must be a valid callback, (null)");
        vm.drop_exception_top_trace_frame();
        return None;
    }
    call
}

fn call_user_func(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cb = arg(args, 0);
    let rest = args.slice(1..).to_dereferenced_values();
    // ZPP for the `callable` parameter already resolved it; resolve again only
    // if it was not validated (e.g. forwarded from a dynamic call)
    let fi = vm.caller_frame_idx();
    let Some(call) = resolve_callback_param(vm, fi, &cb) else {
        return Zval::Null;
    };
    // ZEND_INIT_USER_CALL checks the resolved function's #\NoDiscard when the
    // caller's own opline discards the result; the builtin's result is always
    // dropped, so a caller statement that uses it is the only case excluded
    // ZEND_INIT_USER_CALL checks the resolved function's #\NoDiscard when the
    // caller discards the builtin's result; a dynamic `$f(...)` call runs the
    // builtin without that check
    vm.nodiscard_at_init_call(&call, vm.frames.last().map(|f| f.flags));
    if vm.exception.is_some() {
        return Zval::Null;
    }
    // `Z_PARAM_VARIADIC_WITH_NAMED`: unknown names are forwarded
    if vm
        .frames
        .last()
        .and_then(|f| f.named_extra())
        .is_some_and(|n| !n.is_empty())
    {
        let packed = vm.with_extra_named(&args.slice(1..));
        return vm.invoke_call_named(call, &packed).unwrap_or(Zval::Null);
    }
    // Positional preparation wraps by-ref parameters and warns.
    vm.invoke_call_values(call, rest).unwrap_or(Zval::Null)
}

fn call_user_func_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cb = arg(args, 0);
    let Zval::Arr(a) = arg(args, 1) else {
        return Zval::Null;
    };
    let fi = vm.caller_frame_idx();
    let Some(call) = resolve_callback_param(vm, fi, &cb) else {
        return Zval::Null;
    };
    vm.nodiscard_at_init_call(&call, vm.frames.last().map(|f| f.flags));
    if vm.exception.is_some() {
        return Zval::Null;
    }
    vm.invoke_call_named(call, &a).unwrap_or(Zval::Null)
}

fn forward_static_call(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // basic_functions.c:1554: the caller must be inside a class scope
    let fi = vm.caller_frame_idx();
    if vm.frames[fi].scope.is_none() {
        vm.plain_error("Cannot call forward_static_call() when no class scope is active");
        return Zval::Null;
    }
    let cb = arg(args, 0);
    let rest = args.slice(1..).to_dereferenced_values();
    let Some(mut call) = resolve_callback_param(vm, fi, &cb) else {
        return Zval::Null;
    };
    // "called_scope" of this function is the class the caller was called on:
    // when it derives from the target's calling scope, late static binding
    // keeps using it (basic_functions.c:1561)
    if let Some(cs) = vm.frames[fi].called_scope.clone()
        && call
            .func
            .scope
            .map(|s| cs.instance_of(&crate::class::class_by_id(s)))
            .unwrap_or(false)
    {
        call.called_scope = Some(cs);
    }
    vm.invoke_call_values(call, rest).unwrap_or(Zval::Null)
}

fn forward_static_call_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the array form applies the same called-scope rule as the variadic one
    let cb = arg(args, 0);
    let Zval::Arr(params) = arg(args, 1) else {
        return Zval::Null;
    };
    let fi = vm.caller_frame_idx();
    let Some(mut call) = resolve_callback_param(vm, fi, &cb) else {
        return Zval::Null;
    };
    if let Some(cs) = vm.frames[fi].called_scope.clone()
        && call
            .func
            .scope
            .map(|s| cs.instance_of(&crate::class::class_by_id(s)))
            .unwrap_or(false)
    {
        call.called_scope = Some(cs);
    }
    vm.invoke_call_named(call, &params).unwrap_or(Zval::Null)
}

fn get_defined_functions(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // `$exclude_disabled` has no effect, but passing it is still deprecated
    if vm.frames.last().map(|f| f.num_args) == Some(1) {
        vm.deprecated(
            "get_defined_functions(): The $exclude_disabled parameter has no effect since PHP 8.0",
        );
    }
    let mut internal = ZArray::new();
    let mut names: Vec<&[u8]> = vm.builtin_fns.keys().map(|name| name.as_ref()).collect();
    names.sort();
    for n in names {
        internal.push(Zval::Str(ZStr::from_slice(n)));
    }
    let user: ZArray = vm
        .user_function_order
        .iter()
        .map(|n| Zval::Str(n.clone()))
        .collect();
    let mut out = ZArray::new();
    out.set(Key::from("internal"), Zval::arr(internal));
    out.set(Key::from("user"), Zval::arr(user));
    Zval::arr(out)
}

fn get_included_files(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::arr(vm.included_order.iter().cloned().map(Zval::Str).collect())
}

fn get_defined_vars(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.forbid_dynamic_call() {
        return Zval::Null;
    }
    Zval::arr(vm.frame_symbols(vm.caller_frame_idx()))
}

// ---- Closure -------------------------------------------------------------------------------------------

/// Closure debug info: name/file/line (+ static, this, parameter).
pub fn closure_debug_info(_vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    // the statics table itself, not a copy: the unreference check below reads
    // the reference's refcount as the table holds it (zend_closures.c:649)
    let info = Vm::closure_data(o, |c| {
        (c.func.clone(), c.this.clone(), c.statics.clone(), c.fake)
    });
    let Some((f, this, statics, fake)) = info else {
        return a;
    };
    if fake {
        // ZEND_ACC_FAKE_CLOSURE: the dump says "function", and file/line are
        // omitted (zend_closures.c:614)
        let name = match f.scope {
            Some(s) => {
                let mut v = crate::class::class_by_id(s).name.to_vec();
                v.extend_from_slice(b"::");
                v.extend_from_slice(&f.name);
                ZStr::new(v)
            }
            None => f.name.clone(),
        };
        a.set(Key::from("function"), Zval::Str(name));
    } else {
        let name = match f.scope {
            Some(s) if !f.is_closure() => {
                let mut v = crate::class::class_by_id(s).name.to_vec();
                v.extend_from_slice(b"::");
                v.extend_from_slice(&f.name);
                ZStr::new(v)
            }
            _ => f.name.clone(),
        };
        a.set(Key::from("name"), Zval::Str(name));
    }
    // zend_closure_get_debug_info adds the static table for any user function
    // body, fake closures included (zend_closures.c:639)
    if let Some(oa) = f.op_array() {
        if !oa.filename.is_empty() && !fake {
            a.set(Key::from("file"), Zval::Str(oa.filename.clone()));
            a.set(Key::from("line"), Zval::Long(f.line_start as i64));
        }
        if !oa.statics.is_empty() {
            let mut st = ZArray::new();
            let statics = statics.borrow();
            for (i, d) in oa.statics.iter().enumerate() {
                // `zend_closure_get_debug_info`: a reference with no other
                // holder is dumped by value. A declared static that has not
                // run its initializer yet is an UNDEF placeholder in Zend's
                // table, which the debug view reports as NULL. An unbound
                // implicit arrow-fn capture is not in the table at all.
                let v = match statics.get(i) {
                    Some(Zval::Ref(r)) if r.refcount() == 1 => r.get(),
                    Some(v) => v.clone(),
                    None => Zval::Undef,
                };
                if v.is_undef() {
                    if d.bound {
                        continue;
                    }
                    st.set(Key::Str(d.name.clone()), Zval::Null);
                    continue;
                }
                st.set(Key::Str(d.name.clone()), v);
            }
            if !st.is_empty() {
                a.set(Key::from("static"), Zval::arr(st));
            }
        }
    }
    if let Some(t) = this {
        a.set(Key::from("this"), Zval::Obj(t));
    }
    if !f.params.is_empty() {
        let mut p = ZArray::new();
        for pi in &f.params {
            // ZEND_ARG_SEND_MODE prefixes a by-ref parameter with '&'
            let mut k = if pi.by_ref {
                b"&$".to_vec()
            } else {
                b"$".to_vec()
            };
            k.extend_from_slice(&pi.name);
            let tag = if pi.default.is_some() || pi.variadic {
                "<optional>"
            } else {
                "<required>"
            };
            let _ = acc::PUBLIC;
            p.set(Key::Str(ZStr::new(k)), Zval::from(tag));
        }
        a.set(Key::from("parameter"), Zval::arr(p));
    }
    a
}

/// A real closure duplicates the static table it was made from; a fake one
/// keeps sharing the source function's (zend_create_closure_ex).
fn clone_statics(src: &crate::vm::closure::Statics, fake: bool) -> crate::vm::closure::Statics {
    if fake {
        return src.clone();
    }
    src.duplicate()
}

fn closure_bind_impl(vm: &mut Vm, c: &ZObj, new_this: Zval, scope_arg: Option<Zval>) -> Zval {
    let Some((func, this, scope, statics, fake, magic)) = Vm::closure_data(c, |d| {
        (
            d.func.clone(),
            d.this.clone(),
            d.scope.clone(),
            d.statics.clone(),
            d.fake,
            d.magic_name.clone(),
        )
    }) else {
        return Zval::Null;
    };
    // new scope
    let new_scope = match &scope_arg {
        None => scope.clone(),
        Some(Zval::Obj(o)) => Some(o.ce().clone()),
        Some(Zval::Str(s)) if s.as_bytes() == b"static" => scope.clone(),
        Some(Zval::Null) => None,
        Some(v) => {
            let n = vm.zval_to_bytes_silent(v);
            match vm.find_class(&n) {
                Some(c) => Some(c),
                None => {
                    vm.warn(format!(
                        "Class \"{}\" not found",
                        String::from_utf8_lossy(&n)
                    ));
                    return Zval::Null;
                }
            }
        }
    };
    let is_static = func.flags & acc::STATIC != 0;
    let new_this_obj = match &new_this {
        Zval::Obj(o) => Some(o.clone()),
        _ => None,
    };
    // `zend_valid_closure_binding`
    if let Some(t) = &new_this_obj {
        if is_static {
            vm.warn("Cannot bind an instance to a static closure, this will be an error in PHP 9");
            return Zval::Null;
        }
        if fake
            && let Some(sid) = func.scope
            && !t.ce().instance_of(&crate::class::class_by_id(sid))
        {
            vm.warn(format!(
                "Cannot bind method {}() to object of class {}, this will be an error in PHP 9",
                crate::vm::errors::func_display_name(&func),
                t.class_name().c_str()
            ));
            return Zval::Null;
        }
    } else if fake && func.scope.is_some() && !is_static {
        vm.warn("Cannot unbind $this of method, this will be an error in PHP 9");
        return Zval::Null;
    } else if !fake && this.is_some() && !is_static && func.is_user() && func_uses_this(&func) {
        vm.warn("Cannot unbind $this of closure using $this, this will be an error in PHP 9");
        return Zval::Null;
    }
    if let Some(s) = &new_scope
        && s.is_internal()
        && Some(s.id) != func.scope
    {
        vm.warn(format!(
            "Cannot bind closure to scope of internal class {}, this will be an error in PHP 9",
            s.name.to_string_lossy()
        ));
        return Zval::Null;
    }
    if fake && new_scope.as_ref().map(|s| s.id) != func.scope {
        let what = if func.scope.is_some() {
            "method"
        } else {
            "function"
        };
        vm.warn(format!(
            "Cannot rebind scope of closure created from {what}, this will be an error in PHP 9"
        ));
        return Zval::Null;
    }
    let called_scope = match &new_this_obj {
        Some(t) => Some(t.ce().clone()),
        None => new_scope.clone(),
    };
    // `zend_create_closure_ex`: binding an object without a scope gives the
    // closure a dummy scope of Closure
    let new_scope = match (&new_scope, &new_this_obj) {
        (None, Some(_)) => vm.find_class(b"Closure"),
        _ => new_scope,
    };
    let mut nf = (*func).clone();
    if !fake {
        nf.scope = new_scope.as_ref().map(|s| s.id);
    }
    let o = vm.new_closure(ClosureData {
        func: FuncRef::new(nf),
        this: new_this_obj,
        scope: new_scope,
        called_scope,
        statics: clone_statics(&statics, fake),
        fake,
        magic_name: magic,
        extra_named: false,
    });
    Zval::Obj(o)
}

fn func_uses_this(f: &crate::func::Func) -> bool {
    match f.op_array() {
        Some(oa) => oa.ops.iter().any(|op| {
            matches!(
                op.code,
                crate::opcode::Opcode::FetchThis | crate::opcode::Opcode::IssetIsEmptyThis
            ) || (matches!(
                op.code,
                crate::opcode::Opcode::FetchObjR
                    | crate::opcode::Opcode::FetchObjIs
                    | crate::opcode::Opcode::InitMethodCall
                    | crate::opcode::Opcode::AssignObj
                    | crate::opcode::Opcode::AssignObjOp
                    | crate::opcode::Opcode::IssetIsEmptyPropObj
                    | crate::opcode::Opcode::UnsetObj
            ) && op.op1 == crate::opcode::Operand::Unused)
                || (op.code == crate::opcode::Opcode::PathBegin
                    && op.ext & 0xff == crate::opcode::path_base::THIS)
        }),
        None => false,
    }
}

fn closure_bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(c) = arg(args, 0) else {
        return Zval::Null;
    };
    let scope = if has_arg(args, 2) {
        Some(arg(args, 2))
    } else {
        None
    };
    closure_bind_impl(vm, &c, arg(args, 1), scope)
}

fn closure_bind_to(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = vm.this() else {
        return Zval::Null;
    };
    let scope = if has_arg(args, 1) {
        Some(arg(args, 1))
    } else {
        None
    };
    closure_bind_impl(vm, &c, arg(args, 0), scope)
}

fn closure_call(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = vm.this() else {
        return Zval::Null;
    };
    let Zval::Obj(new_this) = arg(args, 0) else {
        return Zval::Null;
    };
    let Some((func, statics, fake)) =
        Vm::closure_data(&c, |d| (d.func.clone(), d.statics.clone(), d.fake))
    else {
        return Zval::Null;
    };
    // `Closure::call` validates against the new object's class as the scope
    let new_scope = new_this.ce().clone();
    let is_static = func.flags & acc::STATIC != 0;
    if is_static {
        vm.warn("Cannot bind an instance to a static closure, this will be an error in PHP 9");
        return Zval::Null;
    }
    if fake
        && let Some(sid) = func.scope
        && !new_this.ce().instance_of(&crate::class::class_by_id(sid))
    {
        vm.warn(format!(
            "Cannot bind method {}() to object of class {}, this will be an error in PHP 9",
            crate::vm::errors::func_display_name(&func),
            new_this.class_name().c_str()
        ));
        return Zval::Null;
    }
    if new_scope.is_internal() && Some(new_scope.id) != func.scope {
        vm.warn(format!(
            "Cannot bind closure to scope of internal class {}, this will be an error in PHP 9",
            new_scope.name.to_string_lossy()
        ));
        return Zval::Null;
    }
    if fake && Some(new_scope.id) != func.scope {
        let what = if func.scope.is_some() {
            "method"
        } else {
            "function"
        };
        vm.warn(format!(
            "Cannot rebind scope of closure created from {what}, this will be an error in PHP 9"
        ));
        return Zval::Null;
    }
    let mut nf = (*func).clone();
    nf.scope = Some(new_scope.id);
    let tmp = vm.new_closure(ClosureData {
        func: FuncRef::new(nf),
        this: Some(new_this.clone()),
        scope: Some(new_scope.clone()),
        called_scope: Some(new_scope),
        statics: clone_statics(&statics, fake),
        fake,
        magic_name: None,
        extra_named: false,
    });
    let rest = args.slice(1..).to_values();
    let fi = vm.caller_frame_idx();
    let Some(call) = vm.callable_to_call(fi, &Zval::Obj(tmp), false) else {
        return Zval::Null;
    };
    if vm
        .frames
        .last()
        .and_then(|f| f.named_extra())
        .is_some_and(|n| !n.is_empty())
    {
        let packed = vm.with_extra_named(&rest);
        return vm.invoke_call_named(call, &packed).unwrap_or(Zval::Null);
    }
    vm.invoke_call_values(call, rest).unwrap_or(Zval::Null)
}

fn closure_from_callable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cb = arg(args, 0);
    if let Zval::Obj(o) = &cb {
        if o.ce().lcname.as_bytes() == b"closure" {
            return cb;
        }
        #[cfg(not(target_os = "wasi"))]
        if super::ffi::is_callable_pointer(o) {
            vm.type_error("Failed to create closure from callable");
            return Zval::Null;
        }
    }
    // `zend_create_closure_from_callable`: the resolution is done with
    // IS_CALLABLE_SUPPRESS_DEPRECATIONS and its own diagnostics
    // (zend_closures.c:340), so a failure reports "Failed to create closure
    // from callable: <reason>" rather than ZPP's callback message.
    let fi = vm.caller_frame_idx();
    if !vm.is_callable_at(&cb, None, fi, true) {
        let reason =
            validate_reason(vm, &cb, 1).unwrap_or_else(|| "no array or string given".to_string());
        // the ZPP check ran first and already raised the deprecation; a
        // resolution failure reports it once more through the shared path
        if vm.exception.is_none() {
            vm.type_error(format!("Failed to create closure from callable: {reason}"));
        }
        return Zval::Null;
    }
    let Some(call) = vm.callable_to_call(fi, &cb, false) else {
        return Zval::Null;
    };
    match vm.closure_from_call_ex(call, false) {
        Some(c) => Zval::Obj(c),
        None => Zval::Null,
    }
}

/// `Closure::__invoke`, also the handler of `zend_get_closure_invoke_method`'s
/// trampoline (reflection): the running `$this` is the closure.
pub(crate) fn closure_invoke(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(c) = vm.this() else {
        return Zval::Null;
    };
    let fi = vm.caller_frame_idx();
    let Some(call) = vm.callable_to_call(fi, &Zval::Obj(c), false) else {
        return Zval::Null;
    };
    // `Z_PARAM_VARIADIC_WITH_NAMED` on the trampoline: forward names into the
    // closure, whose own variadic collects them
    if vm
        .frames
        .last()
        .and_then(|f| f.named_extra())
        .is_some_and(|n| !n.is_empty())
    {
        let packed = vm.with_extra_named(args);
        return vm.invoke_call_named(call, &packed).unwrap_or(Zval::Null);
    }
    vm.invoke_call_values(call, args.to_values())
        .unwrap_or(Zval::Null)
}

fn closure_get_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let fi = vm.caller_frame_idx();
    // `getCurrent`: the calling function must be a closure, and a fake
    // closure (first-class callable / fromCallable) does not count
    let found = vm.frames[fi]
        .closure
        .clone()
        .filter(|_| crate::func::acc::FAKE_CLOSURE & vm.frames[fi].func.flags == 0);
    match found {
        Some(c) => Zval::Obj(c),
        None => {
            vm.plain_error("Current function is not a closure");
            Zval::Null
        }
    }
}

/// `zend_closure_call_magic`: the internal function a closure made from a
/// `__call`/`__callStatic` trampoline wraps. Its name is the requested
/// method, so it calls the scope's `__call`/`__callStatic` with that name and
/// the collected arguments (zend_closures.c:290). The engine's `__call`
/// dispatch has already folded the caller's arguments into the second
/// parameter, so the frame's arguments are exactly the two Zend passes on.
pub(crate) fn closure_call_magic(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((scope, is_static)) = vm
        .frames
        .last()
        .and_then(|f| Some((crate::class::class_by_id(f.func.scope?), f.func.is_static())))
    else {
        return Zval::Null;
    };
    let Some(f) = (if is_static {
        scope.magic.callstatic.clone()
    } else {
        scope.magic.call.clone()
    }) else {
        return Zval::Null;
    };
    let mut call = crate::vm::Call::new(f);
    call.this = vm.frames.last().and_then(|f| f.this.clone());
    call.called_scope = vm.frames.last().and_then(|f| f.called_scope.clone());
    vm.invoke_call_values(call, args.to_values())
        .unwrap_or(Zval::Null)
}

pub static CLOSURE: BuiltinClass = BuiltinClass {
    name: "closure",
    methods: &[
        ("bind", closure_bind),
        ("bindto", closure_bind_to),
        ("call", closure_call),
        ("fromcallable", closure_from_callable),
        ("__invoke", closure_invoke),
        ("getcurrent", closure_get_current),
    ],
    create: None,
    no_new: true,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- Generator -------------------------------------------------------------------------------------------

fn gen_this(vm: &Vm) -> ZObj {
    vm.this().unwrap()
}

/// `Generator::__debugInfo`: the function name, `Class::method` when scoped.
fn gen_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    let Some(f) = Vm::gen_func(&g) else {
        return Zval::arr(ZArray::new());
    };
    let name = match f.scope {
        Some(id) => format!(
            "{}::{}",
            crate::class::class_by_id(id).name.to_string_lossy(),
            f.name.to_string_lossy()
        ),
        None => f.name.to_string_lossy(),
    };
    let mut a = ZArray::new();
    a.set(
        Key::from("function"),
        Zval::Str(ZStr::new(name.into_bytes())),
    );
    Zval::arr(a)
}

fn gen_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    vm.gen_ensure_initialized(&g);
    vm.gen_refresh_current(&g);
    if Vm::gen_state(&g) == GenState::Finished || vm.exception.is_some() {
        return Zval::Null;
    }
    Vm::gen_current(&g).0.deref()
}

fn gen_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    vm.gen_ensure_initialized(&g);
    vm.gen_refresh_current(&g);
    if Vm::gen_state(&g) == GenState::Finished || vm.exception.is_some() {
        return Zval::Null;
    }
    Vm::gen_current(&g).1
}

fn gen_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    vm.gen_next(&g);
    Zval::Null
}

fn gen_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    vm.gen_ensure_initialized(&g);
    // valid() calls zend_generator_get_current, which resumes an aborted
    // yield-from before checking the generator is still suspended
    vm.gen_refresh_current(&g);
    Zval::Bool(vm.exception.is_none() && Vm::gen_state(&g) != GenState::Finished)
}

fn gen_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    vm.gen_ensure_initialized(&g);
    if Vm::gen_mark_advanced_peek(&g) {
        vm.throw_error(
            "Exception",
            "Cannot rewind a generator that was already run",
        );
    }
    Zval::Null
}

fn gen_send(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    let v = arg(args, 0);
    if Vm::gen_state(&g) == GenState::Created {
        vm.gen_resume(&g, None, None);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Vm::gen_set_advanced(&g);
    vm.gen_resume(&g, Some(v), None);
    if Vm::gen_state(&g) == GenState::Finished {
        return Zval::Null;
    }
    Vm::gen_current(&g).0.deref()
}

fn gen_throw(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    let Zval::Obj(ex) = arg(args, 0) else {
        return Zval::Null;
    };
    vm.gen_ensure_initialized(&g);
    if Vm::gen_state(&g) == GenState::Finished {
        vm.throw(ex);
        return Zval::Null;
    }
    // `Generator::throw` injects into the leaf, then resumes the generator
    // the call was made on (zend_generators.c:1058)
    let root = Vm::gen_innermost(&g);
    if Vm::gen_state(&root) == GenState::Running {
        vm.plain_error("Cannot resume an already running generator");
        return Zval::Null;
    }
    if let Extra::Generator(gd) = &mut *root.extra.borrow_mut() {
        gd.pending_throw = Some(ex);
    }
    Vm::gen_set_advanced(&g);
    vm.gen_resume(&g, None, None);
    if Vm::gen_state(&g) == GenState::Finished {
        return Zval::Null;
    }
    Vm::gen_current(&g).0.deref()
}

fn gen_get_return(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let g = gen_this(vm);
    // getReturn() starts the generator (zend_generators.c:1090)
    vm.gen_ensure_initialized(&g);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    match Vm::gen_retval(&g) {
        Some(v) => v,
        None => {
            vm.throw_error(
                "Exception",
                "Cannot get return value of a generator that hasn't returned",
            );
            Zval::Null
        }
    }
}

pub static GENERATOR: BuiltinClass = BuiltinClass {
    name: "generator",
    methods: &[
        ("current", gen_current),
        ("key", gen_key),
        ("next", gen_next),
        ("valid", gen_valid),
        ("rewind", gen_rewind),
        ("send", gen_send),
        ("throw", gen_throw),
        ("getreturn", gen_get_return),
        ("__debuginfo", gen_debug_info),
    ],
    create: None,
    no_new: true,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl Vm<'_> {
    pub fn gen_mark_advanced_peek(o: &ZObj) -> bool {
        match &*o.extra.borrow() {
            Extra::Generator(g) => g.advanced,
            _ => false,
        }
    }
    pub fn gen_set_advanced(o: &ZObj) {
        if let Extra::Generator(g) = &mut *o.extra.borrow_mut() {
            g.advanced = true;
        }
    }
}

/// `php_canonicalize_version` (versioning.c:28): `[-_+]` -> `.`, and a dot
/// between a digit and a non-digit.
fn canonicalize_version(v: &[u8]) -> Cow<'_, [u8]> {
    // Dotted numeric versions already have the separators Zend would emit.
    if v.first().is_some_and(u8::is_ascii_digit)
        && v.last().is_some_and(u8::is_ascii_digit)
        && v.iter().all(|byte| byte.is_ascii_digit() || *byte == b'.')
        && !v.windows(2).any(|pair| pair == b"..")
    {
        return Cow::Borrowed(v);
    }
    let mut out = Vec::with_capacity(v.len() * 2);
    let mut lp = v.first().copied().unwrap_or(b'.');
    out.push(lp);
    for &c in &v[1..] {
        let lq = *out.last().unwrap();
        let special = matches!(c, b'-' | b'_' | b'+');
        let isdig = |x: u8| x.is_ascii_digit() && x != b'.';
        let isndig = |x: u8| !x.is_ascii_digit() && x != b'.';
        if special {
            if lq != b'.' {
                out.push(b'.');
            }
        } else if (isndig(lp) && isdig(c)) || (isdig(lp) && isndig(c)) {
            if lq != b'.' {
                out.push(b'.');
            }
            out.push(c);
        } else if !c.is_ascii_alphanumeric() {
            if lq != b'.' {
                out.push(b'.');
            }
        } else {
            out.push(c);
        }
        lp = c;
    }
    if out.last() == Some(&b'.') {
        out.pop();
    }
    Cow::Owned(out)
}

/// `compare_special_version_forms` (versioning.c:89): dev < alpha/a < beta/b
/// < RC/rc < # (a plain number) < pl/p.
fn special_order(f: &[u8]) -> i32 {
    for (name, order) in [
        (&b"dev"[..], 0),
        (&b"alpha"[..], 1),
        (&b"a"[..], 1),
        (&b"beta"[..], 2),
        (&b"b"[..], 2),
        (&b"RC"[..], 3),
        (&b"rc"[..], 3),
        (&b"#"[..], 4),
        (&b"pl"[..], 5),
        (&b"p"[..], 5),
    ] {
        if f.starts_with(name) {
            return order;
        }
    }
    -1
}

/// `php_version_compare` (versioning.c:126).
pub fn version_cmp(orig1: &[u8], orig2: &[u8]) -> i32 {
    let norm = |a: i32| a.clamp(-1, 1);
    if orig1.is_empty() || orig2.is_empty() {
        return if orig1.is_empty() && orig2.is_empty() {
            0
        } else if !orig1.is_empty() {
            1
        } else {
            -1
        };
    }
    let ver1 = canonicalize_version(orig1);
    let ver2 = canonicalize_version(orig2);
    let mut p1 = 0usize;
    let mut p2 = 0usize;
    // n1/n2: true = there was a dot (more parts follow)
    let mut n1 = false;
    let mut n2 = false;
    let mut compare = 0i32;
    fn part(v: &[u8]) -> (bool, &[u8]) {
        match v.iter().position(|&c| c == b'.') {
            Some(end) => (true, &v[..end]),
            None => (false, v),
        }
    }
    // while (*p1 && *p2): both must have a current part
    while p1 < ver1.len() && p2 < ver2.len() {
        let c1;
        let c2;
        (n1, c1) = part(&ver1[p1..]);
        (n2, c2) = part(&ver2[p2..]);
        let d1 = c1.first().is_some_and(u8::is_ascii_digit);
        let d2 = c2.first().is_some_and(u8::is_ascii_digit);
        if d1 && d2 {
            // Compare arbitrary-length numeric components without fixed-width
            // saturation: strip leading zeros, compare digit count, then bytes.
            fn numeric_digits(digits: &[u8]) -> &[u8] {
                let end = digits
                    .iter()
                    .position(|d| !d.is_ascii_digit())
                    .unwrap_or(digits.len());
                let digits = &digits[..end];
                let start = digits
                    .iter()
                    .position(|&b| b != b'0')
                    .unwrap_or(digits.len());
                &digits[start..]
            }
            let n1 = numeric_digits(c1);
            let n2 = numeric_digits(c2);
            compare = n1.len().cmp(&n2.len()).then_with(|| n1.cmp(n2)) as i32;
        } else if !d1 && !d2 {
            compare = norm(special_order(c1) - special_order(c2));
        } else if d1 {
            compare = norm(special_order(b"#N#") - special_order(c2));
        } else {
            compare = norm(special_order(c1) - special_order(b"#N#"));
        }
        if compare != 0 {
            break;
        }
        p1 = if n1 { p1 + c1.len() + 1 } else { ver1.len() };
        p2 = if n2 { p2 + c2.len() + 1 } else { ver2.len() };
    }
    if compare == 0 && n1 && p1 < ver1.len() {
        // ver1 has a tail ver2 lacks: a number wins, otherwise
        // php_version_compare(part, "#N#") (versioning.c:212)
        if ver1[p1..].first().is_some_and(|c| c.is_ascii_digit()) {
            compare = 1;
        } else {
            compare = (special_order(&ver1[p1..]) - 4).clamp(-1, 1);
        }
    } else if compare == 0 && n2 && p2 < ver2.len() {
        if ver2[p2..].first().is_some_and(|c| c.is_ascii_digit()) {
            compare = -1;
        } else {
            compare = (4 - special_order(&ver2[p2..])).clamp(-1, 1);
        }
    }
    compare
}

fn version_compare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let inputs = [args.get(0), args.get(1), args.get(2)];
    let bytes = |i: usize| match inputs[i].as_deref() {
        Some(Zval::Str(value)) => Cow::Borrowed(value.as_bytes()),
        _ => Cow::Owned(vm.zval_to_bytes_silent(&arg(args, i))),
    };
    let v1 = bytes(0);
    let v2 = bytes(1);
    // ZPP "S!": omitted or null op means "return the comparison"
    let op = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(bytes(2))
    } else {
        None
    };
    let c = version_cmp(&v1, &v2);
    let Some(op) = op else {
        return Zval::Long(c as i64);
    };
    let b = match op.as_ref() {
        b"<" | b"lt" => c == -1,
        b"<=" | b"le" => c != 1,
        b">" | b"gt" => c == 1,
        b">=" | b"ge" => c != -1,
        b"==" | b"=" | b"eq" => c == 0,
        b"!=" | b"<>" | b"ne" => c != 0,
        _ => {
            vm.arg_value_error(3, "must be a valid comparison operator");
            return Zval::Bool(false);
        }
    };
    Zval::Bool(b)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", version_compare(
        php_param!(version1: string),
        php_param!(version2: string),
        php_param!(operator: (null|string) = php_default!(null))
    ) -> (bool|int)),
    php_function!("Core", func_get_args() -> array),
    php_function!("Core", func_num_args() -> int),
    php_function!("Core", func_get_arg(php_param!(position: int)) -> mixed),
    php_function!("Core", function_exists(php_param!(function: string)) -> bool),
    php_function!("standard", is_callable(
        php_param!(value: mixed),
        php_param!(syntax_only: bool = php_default!(false)),
        php_param!(&callable_name: none = php_default!(null))
    ) -> bool),
    php_function!("standard", call_user_func(
        php_param!(callback: callable),
        php_param!(...args: mixed)
    ) -> mixed),
    php_function!("standard", call_user_func_array(
        php_param!(callback: callable),
        php_param!(args: array)
    ) -> mixed),
    php_function!("standard", forward_static_call(
        php_param!(callback: callable),
        php_param!(...args: mixed)
    ) -> mixed),
    php_function!("standard", forward_static_call_array(
        php_param!(callback: callable),
        php_param!(args: array)
    ) -> mixed),
    php_function!("Core", get_defined_functions(php_param!(exclude_disabled: bool = php_default!(true))) -> array),
    php_function!("Core", get_defined_vars() -> array),
    php_function!("Core", get_included_files() -> array),
    php_function!("Core", "get_required_files" => get_included_files() -> array),
];
