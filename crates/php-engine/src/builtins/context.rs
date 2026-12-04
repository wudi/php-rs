//! Stream contexts: `stream_context_*` (ext/standard/streamsfuncs.c).
//!
//! A context is `options[wrapper][option] = value` plus a `params` table
//! (`streams.c:php_stream_context_alloc`).  `fopen` and the socket transports
//! resolve one with `php_stream_context_from_zval`: the passed resource, or
//! `FG(default_context)` when the call passes neither a context nor
//! `FILE_NO_DEFAULT_CONTEXT`.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::resource::{ContextData, ResourceKind, make_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `php_stream_notification_notify` (streams.c:2444) with
/// `user_space_stream_notifier` (streamsfuncs.c:843) as the callback. No
/// notifier means no call at all, so a context without `notification` costs
/// nothing.
#[allow(
    clippy::too_many_arguments,
    reason = "These parameters mirror the PHP stream notification callback"
)]
pub fn notify(
    vm: &mut Vm,
    ctx: &Option<Zval>,
    code: i64,
    severity: i64,
    msg: Option<&[u8]>,
    xcode: i64,
    sofar: i64,
    max: i64,
) {
    let Some(cb) = ctx.as_ref().and_then(notifier) else {
        return;
    };
    let args = vec![
        Zval::Long(code),
        Zval::Long(severity),
        match msg {
            Some(m) => Zval::Str(ZStr::from_slice(m)),
            None => Zval::Null,
        },
        Zval::Long(xcode),
        Zval::Long(sofar),
        Zval::Long(max),
    ];
    let _ = vm.call_value(&cb, args);
}

/// `php_stream_notify_progress_init` / `php_stream_notify_progress_increment`
/// (php_stream_context.h): the running counters live on the context's
/// notifier, so they are shared by every stream opened with that context.
pub fn notify_progress_init(vm: &mut Vm, ctx: &Option<Zval>, sofar: i64, max: i64) {
    let Some(cb) = ctx.as_ref().and_then(notifier) else {
        return;
    };
    if let Some(mut c) = ctx.as_ref().and_then(context_data) {
        c.progress = sofar;
        c.progress_max = max;
        c.progress_on = true;
    }
    call_notifier(vm, cb, 7, sofar, max);
}

pub fn notify_progress_increment(vm: &mut Vm, ctx: &Option<Zval>, dsofar: i64, dmax: i64) {
    let Some(cb) = ctx.as_ref().and_then(notifier) else {
        return;
    };
    let Some(mut c) = ctx.as_ref().and_then(context_data) else {
        return;
    };
    if !c.progress_on {
        return;
    }
    c.progress += dsofar;
    c.progress_max += dmax;
    let (sofar, max) = (c.progress, c.progress_max);
    drop(c);
    call_notifier(vm, cb, 7, sofar, max);
}

/// `php_stream_notify_completed`: reports the current progress counters.
pub fn notify_completed(vm: &mut Vm, ctx: &Option<Zval>) {
    let Some(cb) = ctx.as_ref().and_then(notifier) else {
        return;
    };
    let Some(c) = ctx.as_ref().and_then(context_data) else {
        return;
    };
    let (sofar, max) = (c.progress, c.progress_max);
    drop(c);
    call_notifier(vm, cb, 8, sofar, max);
}

/// `user_space_stream_notifier` for a progress/completed event.
fn call_notifier(vm: &mut Vm, cb: Zval, code: i64, sofar: i64, max: i64) {
    let args = vec![
        Zval::Long(code),
        Zval::Long(0),
        Zval::Null,
        Zval::Long(0),
        Zval::Long(sofar),
        Zval::Long(max),
    ];
    let _ = vm.call_value(&cb, args);
}

fn notifier(ctx: &Zval) -> Option<Zval> {
    context_data(ctx).and_then(|c| c.params.query_str(b"notification", Zval::deref))
}

fn context_data(ctx: &Zval) -> Option<std::cell::RefMut<'_, ContextData>> {
    let Zval::Resource(r) = ctx else {
        return None;
    };
    std::cell::RefMut::filter_map(r.kind.try_borrow_mut().ok()?, |k| match k {
        ResourceKind::Context(c) => Some(c),
        _ => None,
    })
    .ok()
}

/// `FG(default_context)`, created on first use like the C macro.
pub fn default_context(vm: &mut Vm) -> Zval {
    if let Some(c) = &vm.default_context {
        return c.clone();
    }
    let c = make_resource(
        vm,
        ResourceKind::Context(ContextData {
            options: ZArray::new(),
            params: ZArray::new(),
            progress: 0,
            progress_max: 0,
            progress_on: false,
        }),
    );
    vm.default_context = Some(c.clone());
    c
}

/// `php_stream_context_from_zval`: the context argument when it is a context
/// resource, else the default one unless `no_default`.
pub fn resolve(vm: &mut Vm, args: &CallArgs, i: usize, no_default: bool) -> Zval {
    if has_arg(args, i) {
        let v = arg(args, i);
        if v.is_null() {
            return if no_default {
                Zval::Null
            } else {
                default_context(vm)
            };
        }
        let Zval::Resource(r) = &v else {
            vm.arg_type_error(
                i + 1,
                &format!("must be of type resource or null, {} given", v.value_name()),
            );
            return Zval::Null;
        };
        if matches!(r.kind.try_borrow().as_deref(), Ok(ResourceKind::Context(_))) {
            return v;
        }
        // zend_fetch_resource_ex: a resource of the wrong type is a TypeError
        let fname = vm.current_function_name();
        vm.throw_error(
            "TypeError",
            format!("{fname}(): supplied resource is not a valid Stream-Context resource"),
        );
        return Zval::Null;
    }
    if no_default {
        Zval::Null
    } else {
        default_context(vm)
    }
}

/// Read one `options[wrapper][name]` value (`php_stream_context_get_option`).
pub fn get_option_deref(ctx: &Zval, wrapper: &str, name: &str) -> Option<Zval> {
    let Zval::Resource(r) = ctx else {
        return None;
    };
    let k = r.kind.borrow();
    let ResourceKind::Context(c) = &*k else {
        return None;
    };
    let w = c.options.query_str(wrapper.as_bytes(), Zval::deref)?;
    w.as_arr()?.query_str(name.as_bytes(), Zval::deref)
}

pub fn get_option(vm: &Vm, ctx: &Zval, wrapper: &str, name: &str) -> Option<Zval> {
    let Zval::Resource(r) = ctx else {
        return None;
    };
    let k = r.kind.borrow();
    let ResourceKind::Context(c) = &*k else {
        return None;
    };
    let _ = vm;
    let w = c.options.query_str(wrapper.as_bytes(), Zval::deref)?;
    let a = w.as_arr()?;
    a.query_str(name.as_bytes(), Zval::deref)
}

/// A `string` option, or the default.
pub fn get_string(vm: &Vm, ctx: &Zval, wrapper: &str, name: &str, def: &str) -> String {
    match get_option(vm, ctx, wrapper, name) {
        Some(v) => String::from_utf8_lossy(&vm.zval_to_bytes_silent(&v)).into_owned(),
        None => def.to_string(),
    }
}

/// A `bool` option, or the default.
pub fn get_bool(vm: &Vm, ctx: &Zval, wrapper: &str, name: &str, def: bool) -> bool {
    match get_option(vm, ctx, wrapper, name) {
        Some(v) => crate::vm::ops::truthy(&v),
        None => def,
    }
}

/// A string array key, or None for an integer key (which has no wrapper or
/// option name).
fn key_bytes(k: &Key) -> Option<Vec<u8>> {
    match k {
        Key::Str(s) => Some(s.to_vec()),
        Key::Int(_) => None,
    }
}

/// `php_stream_context_set_option` (streams.c): create the wrapper's array if
/// missing, then set the option.
pub(crate) fn set_option_in(vm: &mut Vm, ctx: &Zval, wrapper: &[u8], name: &[u8], value: &Zval) {
    let Zval::Resource(r) = ctx else {
        return;
    };
    let mut k = r.kind.borrow_mut();
    let ResourceKind::Context(c) = &mut *k else {
        return;
    };
    let v = value.deref();
    let wk = Key::from_bytes(wrapper);
    if c.options.get(&wk).is_none() {
        c.options.set(wk.clone(), Zval::arr(ZArray::new()));
    }
    let _ = vm;
    let mut pending = Some(v);
    c.options.update(&wk, |slot| {
        if let Zval::Arr(a) = slot {
            ArrayHandle::make_mut(a).set(Key::from_bytes(name), pending.take().unwrap());
        }
    });
}

/// `php_stream_context_unset_option`: drop one option, leaving the wrapper's
/// array in place.
#[cfg(feature = "ext-openssl")]
pub(crate) fn unset_option_in(ctx: &Zval, wrapper: &[u8], name: &[u8]) {
    let Zval::Resource(r) = ctx else {
        return;
    };
    let mut k = r.kind.borrow_mut();
    let ResourceKind::Context(c) = &mut *k else {
        return;
    };
    let wk = Key::from_bytes(wrapper);
    c.options.update(&wk, |slot| {
        if let Zval::Arr(a) = slot {
            ArrayHandle::make_mut(a).remove(&Key::from_bytes(name));
        }
    });
}

/// `parse_context_options`: `[wrapper => [name => value]]`.  A packed inner
/// array is skipped silently; anything else is a ValueError.
fn parse_options(vm: &mut Vm, ctx: &Zval, options: &Zval) -> bool {
    let Some(a) = options.as_arr() else {
        return true;
    };
    let entries: ArraySnapshot<(Key, Zval)> = a.map_entries_owned(|k, v| (k.clone(), v.deref()));
    for (wk, wv) in entries {
        match (key_bytes(&wk), &wv) {
            (Some(w), Zval::Arr(inner)) => {
                if inner.is_packed() {
                    continue;
                }
                let opts: ArraySnapshot<(Key, Zval)> =
                    inner.map_entries_owned(|k, v| (k.clone(), v.deref()));
                for (ok, ov) in opts {
                    if let Some(o) = key_bytes(&ok) {
                        set_option_in(vm, ctx, &w, &o, &ov);
                    }
                }
            }
            _ => {
                vm.throw_error(
                    "ValueError",
                    "Options should have the form [\"wrappername\"][\"optionname\"] = $value",
                );
                return false;
            }
        }
    }
    true
}

/// `zend_is_callable_ex`'s `error` text (zend_API.c), which the C puts into
/// the TypeError instead of the value's type name.
fn callable_error(vm: &mut Vm, v: &Zval) -> String {
    match v {
        Zval::Arr(a) => {
            if a.len() != 2 {
                return "array callback must have exactly two members".into();
            }
            let (Some(t), Some(m)) = (a.query_int(0, Zval::deref), a.query_int(1, Zval::deref))
            else {
                return "array callback must have exactly two members".into();
            };
            let Zval::Str(m) = m else {
                return "second array member is not a valid method".into();
            };
            let ce = match &t {
                Zval::Obj(o) => Some(o.ce().clone()),
                Zval::Str(c) => match vm.find_class(c) {
                    Some(ce) => Some(ce),
                    None => {
                        return format!(
                            "class \"{}\" not found",
                            String::from_utf8_lossy(c.strip_prefix(b"\\").unwrap_or(c))
                        );
                    }
                },
                _ => return "first array member is not a valid class name or object".into(),
            };
            let ce = ce.unwrap();
            let lc = m.to_ascii_lowercase();
            if !ce.methods.contains_key(&*lc) {
                return format!(
                    "class {} does not have a method \"{}\"",
                    String::from_utf8_lossy(&ce.name),
                    String::from_utf8_lossy(&m)
                );
            }
            "no array or string given".into()
        }
        Zval::Str(s) => {
            if let Some(p) = crate::vm::calls::find_double_colon(s) {
                let cn = &s[..p];
                let mn = &s[p + 2..];
                match vm.find_class(cn) {
                    None => format!(
                        "class \"{}\" not found",
                        String::from_utf8_lossy(cn.strip_prefix(b"\\").unwrap_or(cn))
                    ),
                    Some(ce) => {
                        let lc = mn.to_ascii_lowercase();
                        match ce.methods.get(lc.as_slice()) {
                            None => format!(
                                "class {} does not have a method \"{}\"",
                                String::from_utf8_lossy(&ce.name),
                                String::from_utf8_lossy(mn)
                            ),
                            Some(f) if !f.is_static() => format!(
                                "non-static method {}::{}() cannot be called statically",
                                String::from_utf8_lossy(&ce.name),
                                String::from_utf8_lossy(mn)
                            ),
                            Some(_) => "no array or string given".into(),
                        }
                    }
                }
            } else {
                format!(
                    "function \"{}\" not found or invalid function name",
                    s.to_string_lossy()
                )
            }
        }
        _ => "no array or string given".into(),
    }
}

/// `parse_context_params`: `notification` and `options` are the meaningful
/// keys; the table itself is what `stream_context_get_params` hands back.
fn parse_params(vm: &mut Vm, ctx: &Zval, params: &Zval) -> bool {
    let Some(a) = params.as_arr() else {
        return true;
    };
    if let Some(n) = a.query_str(b"notification", Zval::deref) {
        if !vm.is_callable(&n, None) {
            let why = callable_error(vm, &n);
            vm.arg_type_error(
                1,
                &format!("must be an array with valid callbacks as values, {why}"),
            );
            return false;
        }
        if let Zval::Resource(r) = ctx
            && let ResourceKind::Context(c) = &mut *r.kind.borrow_mut()
        {
            c.params.set(Key::from("notification"), n);
        }
    }
    if let Some(o) = a.query_str(b"options", Zval::deref) {
        if o.as_arr().is_none() {
            vm.throw_error("TypeError", "Invalid stream/context parameter");
            return false;
        }
        return parse_options(vm, ctx, &o);
    }
    true
}

/// The context resource for a `$stream_or_context` argument
/// (`decode_context_param`): a stream without one gets a fresh context, so
/// `stream_context_set_option($stream, ...)` works on any stream.
fn decode(vm: &mut Vm, v: &Zval) -> Option<Zval> {
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return None;
    };
    if matches!(r.kind.try_borrow().as_deref(), Ok(ResourceKind::Context(_))) {
        return Some(v.clone());
    }
    let Some(mut stream) = r.borrow_stream() else {
        vm.arg_type_error(1, "must be a valid stream/context");
        return None;
    };
    let context = stream.context.get_or_insert_with(|| {
        make_resource(
            vm,
            ResourceKind::Context(ContextData {
                options: ZArray::new(),
                params: ZArray::new(),
                progress: 0,
                progress_max: 0,
                progress_on: false,
            }),
        )
    });
    Some(context.clone())
}

fn stream_context_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let c = make_resource(
        vm,
        ResourceKind::Context(ContextData {
            options: ZArray::new(),
            params: ZArray::new(),
            progress: 0,
            progress_max: 0,
            progress_on: false,
        }),
    );
    if has_arg(args, 0) {
        let o = arg(args, 0);
        if !parse_options(vm, &c, &o) {
            return Zval::Bool(false);
        }
    }
    if has_arg(args, 1) {
        let p = arg(args, 1);
        if !parse_params(vm, &c, &p) {
            return Zval::Bool(false);
        }
    }
    c
}

fn stream_context_get_options(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(c) = decode(vm, &v) else {
        return Zval::Bool(false);
    };
    let Zval::Resource(r) = &c else {
        unreachable!()
    };
    let k = r.kind.borrow();
    let ResourceKind::Context(d) = &*k else {
        unreachable!()
    };
    Zval::arr(d.options.clone())
}

/// `stream_context_get_params` (streamsfuncs.c:1107): the params the context
/// was built with, in insertion order, plus `options`.
fn stream_context_get_params(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(c) = decode(vm, &v) else {
        return Zval::Bool(false);
    };
    let Zval::Resource(r) = &c else {
        unreachable!()
    };
    let k = r.kind.borrow();
    let ResourceKind::Context(d) = &*k else {
        unreachable!()
    };
    let mut out = ZArray::new();
    if let Some(n) = d.params.get_str(b"notification") {
        out.set(Key::from("notification"), n.clone());
    }
    out.set(Key::from("options"), Zval::arr(d.options.clone()));
    Zval::arr(out)
}

fn stream_context_set_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the C check is ZEND_NUM_ARGS() == 2; the filled default would
    // otherwise make the 2-arg call look like 3
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs == 2 {
        vm.deprecated(
            "Calling stream_context_set_option() with 2 arguments is deprecated, use stream_context_set_options() instead",
        );
    }
    let v = arg(args, 0);
    let w = arg(args, 1);
    let Some(c) = decode(vm, &v) else {
        return Zval::Bool(false);
    };
    match w.as_arr() {
        Some(_) => {
            if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
                vm.arg_value_error(
                    3,
                    "must be null when argument #2 ($wrapper_or_options) is an array",
                );
                return Zval::Bool(false);
            }
            if has_arg(args, 3) {
                vm.arg_value_error(
                    4,
                    "cannot be provided when argument #2 ($wrapper_or_options) is an array",
                );
                return Zval::Bool(false);
            }
            Zval::Bool(parse_options(vm, &c, &w))
        }
        None => {
            let wrapper = vm.zval_to_bytes_silent(&w);
            if !has_arg(args, 2) || matches!(arg(args, 2), Zval::Null) {
                vm.arg_value_error(
                    3,
                    "cannot be null when argument #2 ($wrapper_or_options) is a string",
                );
                return Zval::Bool(false);
            }
            if !has_arg(args, 3) {
                vm.arg_value_error(
                    4,
                    "must be provided when argument #2 ($wrapper_or_options) is a string",
                );
                return Zval::Bool(false);
            }
            let name = vm.zval_to_bytes_silent(&arg(args, 2));
            let val = arg(args, 3);
            set_option_in(vm, &c, &wrapper, &name, &val);
            Zval::Bool(true)
        }
    }
}

fn stream_context_set_options(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let o = arg(args, 1);
    let Some(c) = decode(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(parse_options(vm, &c, &o))
}

fn stream_context_set_params(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let p = arg(args, 1);
    let Some(c) = decode(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(parse_params(vm, &c, &p))
}

fn stream_context_get_default(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let c = default_context(vm);
    if has_arg(args, 0) {
        let o = arg(args, 0);
        if !parse_options(vm, &c, &o) {
            return Zval::Bool(false);
        }
    }
    c
}

fn stream_context_set_default(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let o = arg(args, 0);
    let c = default_context(vm);
    if !parse_options(vm, &c, &o) {
        return Zval::Bool(false);
    }
    c
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", stream_context_create(
        php_param!(options: (null|array) = php_default!(null)),
        php_param!(params: (null|array) = php_default!(null))
    ) -> none),
    php_function!("standard", stream_context_get_options(php_param!(stream_or_context: none)) -> array),
    php_function!("standard", stream_context_get_params(php_param!(context: none)) -> array),
    php_function!("standard", stream_context_set_option(
        php_param!(context: none),
        php_param!(wrapper_or_options: (string|array)),
        php_param!(option_name: (null|string) = php_default!(null)),
        php_param!(value: mixed = php_constant_default!(UNKNOWN))
    ) -> true),
    php_function!("standard", stream_context_set_options(php_param!(context: none), php_param!(options: array)) -> true),
    php_function!("standard", stream_context_set_params(php_param!(context: none), php_param!(params: array)) -> true),
    php_function!("standard", stream_context_get_default(
        php_param!(options: (null|array) = php_default!(null))
    ) -> none),
    php_function!("standard", stream_context_set_default(php_param!(options: array)) -> none),
];
