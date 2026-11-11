//! Exception / Error / ErrorException (`zend_exceptions.c`).

use super::{BuiltinClass, arg, has_arg};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::errors::*;
use crate::zval::{ZStr, Zval};

fn this(vm: &Vm) -> ZObj {
    vm.this().expect("exception method without $this")
}

/// `zend_update_property_num_checked` (zend_exceptions.c:271): write the slot
/// directly, unless the property carries a hook, in which case the normal
/// write path runs it (and a throwing hook aborts the constructor).
fn update_prop_checked(vm: &mut Vm, o: &ZObj, slot: usize, name: &[u8], v: Zval) -> bool {
    let hooked = o.ce().props.get(name).is_some_and(|i| i.hooks[1].is_some());
    if !hooked {
        set_ex_prop(o, slot, v);
        return true;
    }
    let base = o.ce().clone();
    let scope = Some(&base);
    vm.write_property_scoped(o, &ZStr::from_slice(name), v, scope, true)
        .is_some()
}

/// `zend_update_exception_properties` (zend_exceptions.c:335): message, code
/// and previous, in that order; a throwing hook stops the chain.
fn exc_construct_base(vm: &mut Vm, args: &mut [Zval], previous: Option<Zval>) -> bool {
    let o = this(vm);
    if has_arg(args, 0) && !update_prop_checked(vm, &o, EX_MESSAGE, b"message", arg(args, 0)) {
        return false;
    }
    // zend_update_exception_properties leaves a subclass's default code
    // intact when the optional argument is omitted or explicitly zero.
    if has_arg(args, 1)
        && !matches!(arg(args, 1), Zval::Long(0))
        && !update_prop_checked(vm, &o, EX_CODE, b"code", arg(args, 1))
    {
        return false;
    }
    // Exception's 3rd arg is previous; ErrorException's is severity, and its
    // previous is the 6th. The caller passes the right one.
    if let Some(prev) = previous
        && !prev.is_null()
    {
        // `previous` is declared private on Exception itself, so the write is
        // scoped to the exception base class
        let base = o.ce().clone();
        let hooked = base
            .props
            .get(b"previous".as_slice())
            .is_some_and(|i| i.hooks[1].is_some());
        if !hooked {
            set_ex_prop(&o, EX_PREVIOUS, prev);
        } else if vm
            .write_property_scoped(&o, &ZStr::from("previous"), prev, Some(&base), true)
            .is_none()
        {
            return false;
        }
    }
    true
}

fn exc_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let prev = has_arg(args, 2).then(|| arg(args, 2));
    exc_construct_base(vm, args, prev);
    Zval::Null
}

fn error_exception_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    // ErrorException::__construct (zend_exceptions.c:403): the shared
    // update first (previous is argument 6), then severity/file/line
    let prev = has_arg(args, 5).then(|| arg(args, 5));
    if !exc_construct_base(vm, args, prev) {
        return Zval::Null;
    }
    let o = this(vm);
    // zend_parse_parameters default: omitted severity is E_ERROR
    let severity = if has_arg(args, 2) {
        arg(args, 2)
    } else {
        Zval::Long(crate::vm::E::ERROR)
    };
    set_ex_prop(&o, 7, severity);
    let has_file = has_arg(args, 3) && !arg(args, 3).is_null();
    if has_file && !update_prop_checked(vm, &o, EX_FILE, b"file", arg(args, 3)) {
        return Zval::Null;
    }
    if has_arg(args, 4) && !arg(args, 4).is_null() {
        if !update_prop_checked(vm, &o, EX_LINE, b"line", arg(args, 4)) {
            return Zval::Null;
        }
    } else if has_file && !update_prop_checked(vm, &o, EX_LINE, b"line", Zval::Long(0)) {
        return Zval::Null;
    }
    Zval::Null
}

fn get_severity(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), 7)
}

fn get_message(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), EX_MESSAGE)
}
fn get_code(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), EX_CODE)
}
fn get_file(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), EX_FILE)
}
fn get_line(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), EX_LINE)
}
fn get_trace(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), EX_TRACE)
}
fn get_previous(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    ex_prop(&this(vm), EX_PREVIOUS)
}

fn get_trace_as_string(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let o = this(vm);
    match ex_prop(&o, EX_TRACE) {
        Zval::Arr(a) => Zval::Str(ZStr::new(trace_to_bytes(vm, &a))),
        _ => {
            vm.type_error(format!(
                "{}::getTraceAsString(): Return value must be of type string, null returned",
                o.class_name().c_str()
            ));
            Zval::Null
        }
    }
}

fn wakeup(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Null
}

/// Exception::__toString: the chain from the innermost previous outwards.
fn to_string(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let start = this(vm);
    let mut s: Vec<u8> = Vec::new();
    let mut cur = Some(start.clone());
    let mut guard = 0;
    while let Some(ex) = cur {
        guard += 1;
        if guard > 10000 || !ex.ce().is_subclass_of_name(b"throwable") {
            break;
        }
        let prev_str = std::mem::take(&mut s);
        let message = match vm.to_zstr(&ex_prop(&ex, EX_MESSAGE)) {
            Some(m) => m.to_vec(),
            None => return Zval::Null,
        };
        let file = vm.zval_to_bytes_silent(&ex_prop(&ex, EX_FILE));
        let line = crate::vm::ops::to_long(&ex_prop(&ex, EX_LINE));
        let trace = vm.call_method_by_name(&Zval::Obj(ex.clone()), b"gettraceasstring", vec![]);
        if vm.exception.is_some() {
            return Zval::Null;
        }
        let mut message = message;
        let lc = ex.ce().lcname.clone();
        if (lc.as_bytes() == b"typeerror" || lc.as_bytes() == b"argumentcounterror")
            && message.windows(12).any(|w| w == b", called in ")
        {
            message.extend_from_slice(b" and defined");
        }
        let tmp_trace = match trace {
            Some(Zval::Str(t)) if !t.is_empty() => t.to_vec(),
            _ => b"#0 {main}\n".to_vec(),
        };
        let name = ex.class_name().clone();
        s.extend_from_slice(&name);
        if !message.is_empty() {
            s.extend_from_slice(b": ");
            s.extend_from_slice(&message);
        }
        s.extend_from_slice(b" in ");
        s.extend_from_slice(&file);
        s.extend_from_slice(format!(":{line}\nStack trace:\n").as_bytes());
        s.extend_from_slice(&tmp_trace);
        if !prev_str.is_empty() {
            s.extend_from_slice(b"\n\nNext ");
            s.extend_from_slice(&prev_str);
        }
        cur = match ex_prop(&ex, EX_PREVIOUS) {
            Zval::Obj(p) => Some(p),
            _ => None,
        };
    }
    let z = ZStr::new(s);
    set_ex_prop(&start, EX_STRING, Zval::Str(z.clone()));
    Zval::Str(z)
}

const METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", exc_construct),
    ("__wakeup", wakeup),
    ("getmessage", get_message),
    ("getcode", get_code),
    ("getfile", get_file),
    ("getline", get_line),
    ("gettrace", get_trace),
    ("getprevious", get_previous),
    ("gettraceasstring", get_trace_as_string),
    ("__tostring", to_string),
];

pub static EXCEPTION: BuiltinClass = BuiltinClass::new("exception", METHODS);
pub static ERROR: BuiltinClass = BuiltinClass::new("error", METHODS);
pub static ERROR_EXCEPTION: BuiltinClass = BuiltinClass::new(
    "errorexception",
    &[
        ("__construct", error_exception_construct),
        ("getseverity", get_severity),
    ],
);
