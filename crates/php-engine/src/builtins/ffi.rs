//! Owned C integer data. Native calls and C declaration parsing are not yet
//! implemented; this module never exposes a raw pointer to Rust storage.
use super::{BuiltinClass, arg};
use crate::args::Arguments as CallArgs;
use crate::{
    array::Key,
    object::{Extra, ZObj},
    opcode::Opcode,
    vm::Vm,
    zval::Zval,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
struct CData {
    storage: Rc<RefCell<Vec<i32>>>,
    offset: i64,
    count: Option<usize>,
    pointer: bool,
}
crate::native_leaf!(
    CData,
    CData {
        storage: _,
        offset: _,
        count: _,
        pointer: _
    }
);

fn object(vm: &mut Vm, data: CData) -> Zval {
    let Some(ce) = vm.find_class(b"FFI\\CData") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    *o.extra.borrow_mut() = Extra::Native(Box::new(data));
    Zval::Obj(o)
}

fn cdef(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let code = vm.zval_to_bytes_silent(&arg(args, 0));
    if !code.is_empty() || matches!(arg(args, 1), Zval::Str(_)) {
        vm.throw_error(
            "FFI\\Exception",
            "C declarations and native library calls are not implemented",
        );
        return Zval::Null;
    }
    let Some(ce) = vm.find_class(b"FFI") else {
        return Zval::Null;
    };
    Zval::Obj(vm.instantiate_raw(&ce))
}

fn new_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if vm.this().is_none() {
        vm.deprecated("Calling FFI::new() statically is deprecated");
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let ty = vm.zval_to_bytes_silent(&arg(args, 0));
    let text = String::from_utf8_lossy(&ty);
    let text = text.trim();
    let (base, count) = if let Some((base, rest)) = text.split_once('[') {
        let count = rest
            .strip_suffix(']')
            .and_then(|s| s.trim().parse::<usize>().ok());
        let Some(count) = count else {
            vm.throw_error("FFI\\ParserException", "Invalid array type");
            return Zval::Null;
        };
        (base.trim(), Some(count))
    } else {
        (text, None)
    };
    if !matches!(base, "int" | "signed" | "signed int" | "int32_t") {
        vm.throw_error(
            "FFI\\ParserException",
            format!("Unsupported C type '{text}'"),
        );
        return Zval::Null;
    }
    let mut storage = Vec::new();
    let n = count.unwrap_or(1);
    if storage.try_reserve_exact(n).is_err() {
        vm.throw_error("FFI\\Exception", "Unable to allocate C data");
        return Zval::Null;
    }
    storage.resize(n, 0);
    object(
        vm,
        CData {
            storage: Rc::new(RefCell::new(storage)),
            offset: 0,
            count,
            pointer: false,
        },
    )
}

pub fn dim_read(vm: &mut Vm, o: &ZObj, d: &Zval) -> Option<Zval> {
    let data = o.native(|data: &mut CData| data.clone())?;
    let i = crate::vm::ops::to_long(d);
    if data.count.is_none() && !data.pointer {
        vm.throw_error("FFI\\Exception", "Attempt to read element of non C array");
        return Some(Zval::Null);
    }
    let at = data
        .offset
        .checked_add(i)
        .and_then(|i| usize::try_from(i).ok());
    let v = at.and_then(|i| data.storage.borrow().get(i).copied());
    Some(match v {
        Some(v) => Zval::Long(v as i64),
        None => {
            vm.throw_error("FFI\\Exception", "C array index out of bounds");
            Zval::Null
        }
    })
}

pub fn dim_write(vm: &mut Vm, o: &ZObj, d: Option<&Zval>, v: &Zval) -> bool {
    let Some(data) = o.native(|data: &mut CData| data.clone()) else {
        return false;
    };
    let at = d
        .and_then(|v| data.offset.checked_add(crate::vm::ops::to_long(v)))
        .and_then(|i| usize::try_from(i).ok());
    if (data.count.is_some() || data.pointer) && at.is_some_and(|i| i < data.storage.borrow().len())
    {
        data.storage.borrow_mut()[at.unwrap()] = crate::vm::ops::to_long(v) as i32;
    } else {
        vm.throw_error("FFI\\Exception", "C array index out of bounds");
    }
    true
}

pub fn operation(vm: &mut Vm, code: Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    let (o, shift, negative) = match (a, b, code) {
        (Zval::Obj(o), v, Opcode::Add) => (o, v, false),
        (Zval::Obj(o), v, Opcode::Sub) => (o, v, true),
        (v, Zval::Obj(o), Opcode::Add) => (o, v, false),
        _ => return None,
    };
    let mut data = o.native(|data: &mut CData| data.clone())?;
    if data.count.is_none() && !data.pointer {
        return None;
    }
    let shift = crate::vm::ops::to_long(shift);
    data.offset = if negative {
        data.offset.wrapping_sub(shift)
    } else {
        data.offset.wrapping_add(shift)
    };
    data.count = None;
    data.pointer = true;
    Some(object(vm, data))
}

pub fn debug_name(o: &ZObj) -> Option<String> {
    o.native(|d: &mut CData| {
        if d.pointer {
            "FFI\\CData:int32_t*".into()
        } else if let Some(n) = d.count {
            format!("FFI\\CData:int32_t[{n}]")
        } else {
            "FFI\\CData:int32_t".into()
        }
    })
}

pub fn debug_props(o: &ZObj) -> Option<Vec<(Key, Zval, Option<String>)>> {
    o.native(|d: &mut CData| {
        let storage = d.storage.borrow();
        if let Some(n) = d.count {
            (0..n)
                .map(|i| (Key::Int(i as i64), Zval::Long(storage[i] as i64), None))
                .collect()
        } else {
            let key = if d.pointer {
                Key::Int(0)
            } else {
                Key::from_bytes(b"cdata")
            };
            let value = usize::try_from(d.offset)
                .ok()
                .and_then(|i| storage.get(i))
                .map(|v| Zval::Long(*v as i64))
                .unwrap_or(Zval::Null);
            vec![(key, value, None)]
        }
    })
}

pub static FFI: BuiltinClass = BuiltinClass::new("ffi", &[("cdef", cdef), ("new", new_data)]);

/// FFI's custom get_method keeps the scope object for instance API calls.
pub fn wants_this(f: &crate::func::Func) -> bool {
    matches!(&f.body, crate::func::FuncBody::Builtin(b)
        if std::ptr::fn_addr_eq(*b, new_data as crate::func::BuiltinFn))
}
