//! Exception / Error / ErrorException (`zend_exceptions.c`).

use super::{BuiltinClass, arg, has_arg};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::errors::*;
use crate::zval::{ZStr, Zval};

fn this(vm: &Vm) -> ZObj {
    vm.this().expect("exception method without $this")
}

fn exc_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let o = this(vm);
    if has_arg(args, 0) {
        set_ex_prop(&o, EX_MESSAGE, arg(args, 0));
    }
    if has_arg(args, 1) {
        set_ex_prop(&o, EX_CODE, arg(args, 1));
    }
    if has_arg(args, 2) && !arg(args, 2).is_null() {
        set_ex_prop(&o, EX_PREVIOUS, arg(args, 2));
    }
    Zval::Null
}

fn error_exception_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let o = this(vm);
    if has_arg(args, 0) {
        set_ex_prop(&o, EX_MESSAGE, arg(args, 0));
    }
    if has_arg(args, 1) {
        set_ex_prop(&o, EX_CODE, arg(args, 1));
    }
    if has_arg(args, 2) {
        set_ex_prop(&o, 7, arg(args, 2));
    }
    if has_arg(args, 3) && !arg(args, 3).is_null() {
        set_ex_prop(&o, EX_FILE, arg(args, 3));
    }
    if has_arg(args, 4) && !arg(args, 4).is_null() {
        set_ex_prop(&o, EX_LINE, arg(args, 4));
    }
    if has_arg(args, 5) && !arg(args, 5).is_null() {
        set_ex_prop(&o, EX_PREVIOUS, arg(args, 5));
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
                o.class_name().to_string_lossy()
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
