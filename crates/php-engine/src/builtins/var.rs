//! ext/standard/var.c: var_dump, print_r, var_export, type functions.

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::{Key, ZArray};

type DumpEntry = (Key, Zval, Option<String>);
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::fmt;
use crate::vm::objects::{mangle_prop_name, unmangle};
use crate::zval::{ZRef, ZStr, Zval};

/// `zobj->ce->name` as `%s` prints it: an anonymous class name carries the
/// declaration site after a NUL byte, which ends the string.
pub(crate) fn display_class_name(o: &ZObj) -> &[u8] {
    let n = o.class_name();
    match n.iter().position(|&c| c == 0) {
        Some(p) => &n[..p],
        None => n,
    }
}

/// Debug view of an object's properties: (key, value, typed-uninit type string)
/// plus the element count of a handler-provided debug array, which var.c prints
/// as the header count even when no property table was ever built.
pub(crate) fn debug_props(vm: &mut Vm, o: &ZObj) -> (Vec<DumpEntry>, Option<usize>) {
    #[cfg(feature = "ext-parallel")]
    if let Some(props) = super::parallel::debug(vm, o) {
        let count = props.len();
        return (props, Some(count));
    }
    #[cfg(not(target_os = "wasi"))]
    if let Some(props) = super::ffi::debug_props(vm, o) {
        let count = props.len();
        return (props, Some(count));
    }
    if let Some(f) = o.ce().magic.debug_info.clone() {
        let r = vm.call_method_func(o.clone(), f, vec![]);
        // `std_get_debug_info` unwraps a returned reference before the
        // array check (`&__debugInfo()` is legal)
        let r = r.map(|v| v.deref());
        return match r {
            Some(Zval::Arr(a)) => (
                a.map_entries(|k, v| (k.clone(), v.clone(), None)),
                Some(a.len()),
            ),
            Some(Zval::Null) => {
                // std_get_debug_info: null is an empty property list, and
                // returning it is deprecated
                let name = String::from_utf8_lossy(display_class_name(o));
                vm.deprecated(format!(
                    "Returning null from {name}::__debugInfo() is deprecated, return an empty array instead"
                ));
                (Vec::new(), Some(0))
            }
            Some(_) => {
                if vm.exception.is_none() {
                    vm.error(crate::vm::E::ERROR, "__debuginfo() must return an array");
                }
                (Vec::new(), Some(0))
            }
            None => (Vec::new(), Some(0)),
        };
    }
    // `std_get_properties_for(DEBUG)` never builds the hooked table: it
    // falls through to `get_debug_info`, which returns `get_properties` —
    // the backing slots with references intact (std_get_properties_for)
    if let Some(a) = super::classes::object_properties_hook(vm, o, true, false) {
        return (
            a.map_entries(|k, v| (k.clone(), v.clone(), None)),
            Some(a.len()),
        );
    }
    (debug_props_std(vm, o), None)
}

pub(crate) fn debug_props_std(_vm: &mut Vm, o: &ZObj) -> Vec<DumpEntry> {
    let ce = o.ce().clone();
    let mut out = Vec::new();
    let props = o.props.borrow();
    // the first debug view builds `zobj->properties`. An undef slot at that
    // moment sets HASH_FLAG_HAS_EMPTY_IND, so it is not part of the count
    if o.flags() & crate::object::oflags::PROPS_REBUILT == 0 {
        o.set_flag(crate::object::oflags::PROPS_REBUILT);
        if ce
            .slots
            .iter()
            .any(|info| !info.is_virtual() && props[info.slot as usize].is_undef())
        {
            o.set_flag(crate::object::oflags::PROPS_EMPTY_IND);
        }
    }
    for info in &ce.slots {
        // a virtual (hook-only) property has no backing store to dump
        if info.is_virtual() {
            continue;
        }
        let key = Key::Str(mangle_prop_name(info));
        // a frozen copy of this declared value is already in `dyn_props`
        if o.frozen_prop(&key) {
            continue;
        }
        let v = &props[info.slot as usize];
        if v.is_undef() {
            // a lazy slot is only listed with a type: the debug table keeps
            // the indirect entry, and var.c prints it only for a prop_info
            // (get_typed_property_info_for_slot)
            if let Some(t) = &info.ty {
                out.push((key, Zval::Undef, Some(t.to_string_plain())));
            }
            continue;
        }
        out.push((key, v.clone(), None));
    }
    drop(props);
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            out.push((k.clone(), v.clone(), None));
        }
    }
    let mut keyed: Vec<(Key, DumpEntry)> = out.into_iter().map(|e| (e.0.clone(), e)).collect();
    o.order_props(&mut keyed);
    keyed.into_iter().map(|(_, e)| e).collect()
}

/// `array_count` of the rebuilt property table. Until
/// `HASH_FLAG_HAS_EMPTY_IND` is set, `nNumOfElements` still counts a declared
/// slot whose value was unset while its destructor runs.
fn prop_table_count(o: &ZObj, props: &[DumpEntry]) -> usize {
    let f = o.flags();
    if f & crate::object::oflags::PROPS_REBUILT != 0
        && f & crate::object::oflags::PROPS_EMPTY_IND == 0
        && f & crate::object::oflags::PROPS_FROZEN == 0
    {
        o.ce().slots.iter().filter(|i| !i.is_virtual()).count()
            + o.dyn_props.borrow().as_ref().map_or(0, |d| d.len())
    } else {
        props.iter().filter(|(_, v, _)| !v.is_undef()).count()
    }
}

struct Dumper {
    arrays: Vec<*const ZArray>,
    objects: Vec<*const crate::object::ZObject>,
}

fn pad(out: &mut Vec<u8>, n: usize) {
    for _ in 0..n {
        out.push(b' ');
    }
}

fn var_dump_into(
    vm: &mut Vm,
    d: &mut Dumper,
    out: &mut Vec<u8>,
    v: &Zval,
    level: usize,
    amp: bool,
) {
    if level > 1 {
        pad(out, level - 1);
    }
    // `COMMON`: references shared by more than one holder print a '&'
    // (not in front of *RECURSION*)
    if amp && !matches!(v, Zval::Ref(_)) {
        let recursive = match v {
            Zval::Arr(a) => d.arrays.contains(&ArrayHandle::as_ptr(a)),
            Zval::Obj(o) => !o.ce().is_enum() && vm.ext.dump_objects.contains(&o.as_ptr()),
            _ => false,
        };
        if !recursive {
            out.push(b'&');
        }
    }
    match v {
        Zval::Undef | Zval::Null => out.extend_from_slice(b"NULL\n"),
        Zval::Indirect(_) => out.extend_from_slice(b"UNKNOWN:0\n"),
        Zval::Bool(b) => out.extend_from_slice(if *b {
            b"bool(true)\n"
        } else {
            b"bool(false)\n"
        }),
        Zval::Long(l) => out.extend_from_slice(format!("int({l})\n").as_bytes()),
        Zval::Double(f) => out.extend_from_slice(
            format!(
                "float({})\n",
                fmt::format_double_repr(*f, vm.serialize_precision)
            )
            .as_bytes(),
        ),
        Zval::Str(s) => {
            out.extend_from_slice(format!("string({}) \"", s.len()).as_bytes());
            out.extend_from_slice(s);
            out.extend_from_slice(b"\"\n");
        }
        Zval::Arr(a) => {
            let p = ArrayHandle::as_ptr(a);
            if d.arrays.contains(&p) {
                out.extend_from_slice(b"*RECURSION*\n");
                return;
            }
            d.arrays.push(p);
            out.extend_from_slice(format!("array({}) {{\n", a.len()).as_bytes());
            for entry in a.entry_cursors() {
                let Some(k) = entry.key_read() else { continue };
                // var.c:265 `zval_array_element_dump`: the element is replaced
                // by the guard text, key and all
                if vm.stack_overflowed() {
                    pad(out, level + 1);
                    out.extend_from_slice(b"nesting level too deep");
                    continue;
                }
                match &*k {
                    Key::Int(i) => {
                        pad(out, level + 1);
                        out.extend_from_slice(format!("[{i}]=>\n").as_bytes());
                    }
                    Key::Str(s) => {
                        pad(out, level + 1);
                        out.extend_from_slice(b"[\"");
                        out.extend_from_slice(s);
                        out.extend_from_slice(b"\"]=>\n");
                    }
                }
                let Some((amp, val)) = entry.query(|_, v| (is_shared_ref(v), v.clone())) else {
                    continue;
                };
                var_dump_into(vm, d, out, &val, level + 2, amp);
            }
            if level > 1 {
                pad(out, level - 1);
            }
            out.extend_from_slice(b"}\n");
            d.arrays.pop();
        }
        Zval::Obj(o) => {
            let ce = o.ce().clone();
            if ce.is_enum() {
                out.extend_from_slice(b"enum(");
                out.extend_from_slice(&ce.name);
                out.extend_from_slice(b"::");
                out.extend_from_slice(&super::enums::case_name(o));
                out.extend_from_slice(b")\n");
                return;
            }
            let p = o.as_ptr();
            if vm.ext.dump_objects.contains(&p) {
                out.extend_from_slice(b"*RECURSION*\n");
                return;
            }
            vm.ext.dump_objects.push(p);
            // PHP leaves SimpleXML's views in `sxe->properties`, which dies
            // when this object's dump ends (see simplexml::dump_mark)
            #[cfg(feature = "ext-libxml")]
            let views = crate::builtins::simplexml::dump_mark();
            let (props, handler_count) = debug_props(vm, o);
            let count = if let Some(n) = handler_count {
                n
            } else if super::lazy::is_lazy_uninit(o) && o.dyn_props.borrow().is_some() {
                // A materialized properties table keeps its declared slots even
                // once unset; `array_count` does not re-subtract them
                // unless HASH_FLAG_HAS_EMPTY_IND was set when they were built.
                o.ce().slots.iter().filter(|i| !i.is_virtual()).count()
                    + o.dyn_props.borrow().as_ref().map_or(0, |d| d.len())
            } else {
                prop_table_count(o, &props)
            };
            let prefix = super::lazy::var_dump_prefix(o);
            out.extend_from_slice(prefix.as_bytes());
            out.extend_from_slice(b"object(");
            #[cfg(not(target_os = "wasi"))]
            if let Some(name) = super::ffi::debug_name(o) {
                out.extend_from_slice(name.as_bytes());
            } else {
                out.extend_from_slice(display_class_name(o));
            }
            out.extend_from_slice(format!(")#{} ({}) {{\n", o.handle(), count).as_bytes());
            for (k, val, uninit) in props {
                // var.c:66 `php_object_property_dump`, same shape as the array
                if vm.stack_overflowed() {
                    pad(out, level + 1);
                    out.extend_from_slice(b"nesting level too deep");
                    continue;
                }
                pad(out, level + 1);
                match &k {
                    Key::Int(i) => out.extend_from_slice(format!("[{i}]=>\n").as_bytes()),
                    Key::Str(s) => {
                        out.push(b'[');
                        match unmangle(s) {
                            (Some(c), name) => {
                                out.push(b'"');
                                out.extend_from_slice(name);
                                if c == b"*" {
                                    out.extend_from_slice(b"\":protected");
                                } else {
                                    out.extend_from_slice(b"\":\"");
                                    out.extend_from_slice(c);
                                    out.extend_from_slice(b"\":private");
                                }
                            }
                            (None, name) => {
                                out.push(b'"');
                                out.extend_from_slice(name);
                                out.push(b'"');
                            }
                        }
                        out.extend_from_slice(b"]=>\n");
                    }
                }
                match uninit {
                    Some(t) => {
                        pad(out, level + 1);
                        out.extend_from_slice(format!("uninitialized({t})\n").as_bytes());
                    }
                    None => {
                        // `props` holds one extra clone of each property value
                        let amp = matches!(&val, Zval::Ref(r) if r.refcount() > 2);
                        var_dump_into(vm, d, out, &val, level + 2, amp)
                    }
                }
            }
            if level > 1 {
                pad(out, level - 1);
            }
            out.extend_from_slice(b"}\n");
            #[cfg(feature = "ext-libxml")]
            crate::builtins::simplexml::dump_release_to(views);
            vm.ext.dump_objects.pop();
        }
        Zval::Resource(r) => out.extend_from_slice(
            format!("resource({}) of type ({})\n", r.id, r.type_name()).as_bytes(),
        ),
        Zval::Ref(r) => {
            let x = r.get();
            // undo the indentation we already wrote
            if level > 1 {
                out.truncate(out.len() - (level - 1));
            }
            var_dump_into(vm, d, out, &x, level, amp);
        }
    }
}

/// `Z_REFCOUNT_P(struc) > 1` for an `IS_REFERENCE` element.
fn is_shared_ref(v: &Zval) -> bool {
    matches!(v, Zval::Ref(r) if r.refcount() > 1)
}

pub fn var_dump_bytes(vm: &mut Vm, v: &Zval) -> Vec<u8> {
    let mut d = Dumper {
        arrays: Vec::new(),
        objects: Vec::new(),
    };
    let mut out = Vec::new();
    var_dump_into(vm, &mut d, &mut out, v, 1, false);
    out
}

fn var_dump(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // SimpleXML keeps the views a dump materialises alive until it finishes
    // (see simplexml::dump_begin)
    #[cfg(feature = "ext-libxml")]
    crate::builtins::simplexml::dump_begin();
    for a in args.iter() {
        let v = a.clone();
        let out = var_dump_bytes(vm, &v);
        // error_noreturn in std_get_debug_info bails out before the
        // dump is written
        if vm.bailout {
            break;
        }
        vm.echo_bytes(&out);
        if vm.exception.is_some() {
            break;
        }
    }
    #[cfg(feature = "ext-libxml")]
    crate::builtins::simplexml::dump_end();
    Zval::Null
}

// ---- print_r ------------------------------------------------------------------------------------

fn print_r_into(vm: &mut Vm, d: &mut Dumper, buf: &mut Vec<u8>, v: &Zval, indent: usize) -> bool {
    match v {
        Zval::Arr(a) => {
            buf.extend_from_slice(b"Array\n");
            let p = ArrayHandle::as_ptr(a);
            if d.arrays.contains(&p) {
                buf.extend_from_slice(b" *RECURSION*");
                return true;
            }
            d.arrays.push(p);
            let entries: Vec<(Key, Zval)> = a.map_entries(|k, v| (k.clone(), v.clone()));
            print_hash(vm, d, buf, &entries, indent, false);
            d.arrays.pop();
        }
        Zval::Obj(o) => {
            buf.extend_from_slice(crate::zval::prefix_nul(o.class_name().as_bytes()));
            let ce = o.ce().clone();
            if !ce.is_enum() {
                buf.extend_from_slice(b" Object\n");
            } else {
                buf.extend_from_slice(b" Enum");
                if ce.enum_backing != 0 {
                    buf.push(b':');
                    buf.extend_from_slice(if ce.enum_backing == crate::types::mask::LONG {
                        b"int"
                    } else {
                        b"string"
                    });
                }
                buf.push(b'\n');
            }
            let p = o.as_ptr();
            if d.objects.contains(&p) {
                buf.extend_from_slice(b" *RECURSION*");
                return true;
            }
            let props: Vec<(Key, Zval)> = if ce.is_enum() {
                let mut v = vec![(Key::from("name"), Zval::Str(super::enums::case_name(o)))];
                if ce.enum_backing != 0 {
                    v.push((Key::from("value"), super::enums::case_value(o)));
                }
                v
            } else {
                debug_props(vm, o)
                    .0
                    .into_iter()
                    .filter(|(_, v, t)| t.is_none() && !v.is_undef())
                    .map(|(k, v, _)| (k, v))
                    .collect()
            };
            d.objects.push(p);
            print_hash(vm, d, buf, &props, indent, true);
            d.objects.pop();
        }
        Zval::Ref(r) => {
            let x = r.get();
            return print_r_into(vm, d, buf, &x, indent);
        }
        Zval::Str(s) => buf.extend_from_slice(s),
        Zval::Long(l) => buf.extend_from_slice(l.to_string().as_bytes()),
        // PHP prints doubles straight into the buffer (smart_str_append_double
        // with precision), skipping zval->string conversion, so NAN never warns.
        Zval::Double(d) => {
            buf.extend_from_slice(fmt::format_double_prec(*d, vm.precision).as_bytes())
        }
        other => {
            let s = match vm.to_zstr(other) {
                Some(s) => s,
                None => return false,
            };
            buf.extend_from_slice(&s);
        }
    }
    true
}

fn print_hash(
    vm: &mut Vm,
    d: &mut Dumper,
    buf: &mut Vec<u8>,
    entries: &[(Key, Zval)],
    indent: usize,
    is_object: bool,
) {
    pad(buf, indent);
    buf.extend_from_slice(b"(\n");
    let inner = indent + 4;
    for (k, v) in entries {
        pad(buf, inner);
        buf.push(b'[');
        match k {
            Key::Int(i) => buf.extend_from_slice(i.to_string().as_bytes()),
            Key::Str(s) => {
                if is_object {
                    match unmangle(s) {
                        (Some(c), name) => {
                            buf.extend_from_slice(name);
                            if c == b"*" {
                                buf.extend_from_slice(b":protected");
                            } else {
                                buf.push(b':');
                                buf.extend_from_slice(c);
                                buf.extend_from_slice(b":private");
                            }
                        }
                        (None, name) => buf.extend_from_slice(name),
                    }
                } else {
                    buf.extend_from_slice(s);
                }
            }
        }
        buf.extend_from_slice(b"] => ");
        print_r_into(vm, d, buf, v, inner + 4);
        buf.push(b'\n');
    }
    pad(buf, indent);
    buf.extend_from_slice(b")\n");
}

pub fn print_r_bytes(vm: &mut Vm, v: &Zval) -> Vec<u8> {
    let mut d = Dumper {
        arrays: Vec::new(),
        objects: Vec::new(),
    };
    let mut buf = Vec::new();
    print_r_into(vm, &mut d, &mut buf, v, 0);
    buf
}

fn print_r(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let ret = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let out = print_r_bytes(vm, &v);
    if vm.exception.is_some() || vm.bailout {
        return Zval::Null;
    }
    if ret {
        Zval::Str(ZStr::new(out))
    } else {
        vm.echo_bytes(&out);
        Zval::Bool(true)
    }
}

// ---- var_export ------------------------------------------------------------------------------------

fn export_str(buf: &mut Vec<u8>, s: &[u8]) {
    // '...' with \\ and \' escaped, NUL bytes as '' . "\0" . ''
    buf.push(b'\'');
    for &c in s {
        match c {
            b'\'' => buf.extend_from_slice(b"\\'"),
            b'\\' => buf.extend_from_slice(b"\\\\"),
            0 => buf.extend_from_slice(b"' . \"\\0\" . '"),
            c => buf.push(c),
        }
    }
    buf.push(b'\'');
}

fn var_export_into(vm: &mut Vm, d: &mut Dumper, buf: &mut Vec<u8>, v: &Zval, level: usize) -> bool {
    if vm.stack_overflow() {
        return false;
    }
    match v {
        Zval::Undef | Zval::Null | Zval::Indirect(_) => buf.extend_from_slice(b"NULL"),
        Zval::Bool(b) => buf.extend_from_slice(if *b { b"true" } else { b"false" }),
        Zval::Long(l) => {
            if *l == i64::MIN {
                buf.extend_from_slice(b"-9223372036854775807-1");
            } else {
                buf.extend_from_slice(l.to_string().as_bytes());
            }
        }
        Zval::Double(f) => buf
            .extend_from_slice(fmt::format_double_zero_frac(*f, vm.serialize_precision).as_bytes()),
        Zval::Str(s) => export_str(buf, s),
        Zval::Arr(a) => {
            let p = ArrayHandle::as_ptr(a);
            if d.arrays.contains(&p) {
                vm.warn("var_export does not handle circular references");
                buf.extend_from_slice(b"NULL");
                return true;
            }
            d.arrays.push(p);
            if level > 1 {
                buf.push(b'\n');
                pad(buf, level - 1);
            }
            buf.extend_from_slice(b"array (\n");
            for entry in a.entry_cursors() {
                let Some(k) = entry.key_read() else { continue };
                pad(buf, level + 1);
                match &*k {
                    Key::Int(i) => buf.extend_from_slice(i.to_string().as_bytes()),
                    Key::Str(s) => export_str(buf, s),
                }
                buf.extend_from_slice(b" => ");
                let Some(val) = entry.query(|_, v| v.clone()) else {
                    continue;
                };
                if !var_export_into(vm, d, buf, &val, level + 2) {
                    return false;
                }
                buf.extend_from_slice(b",\n");
            }
            if level > 1 {
                pad(buf, level - 1);
            }
            buf.push(b')');
            d.arrays.pop();
        }
        Zval::Obj(o) => {
            let ce = o.ce().clone();
            let p = o.as_ptr();
            if d.objects.contains(&p) {
                vm.warn("var_export does not handle circular references");
                buf.extend_from_slice(b"NULL");
                return true;
            }
            if level > 1 {
                buf.push(b'\n');
                pad(buf, level - 1);
            }
            if ce.is_enum() {
                buf.push(b'\\');
                buf.extend_from_slice(&ce.name);
                buf.extend_from_slice(b"::");
                buf.extend_from_slice(&super::enums::case_name(o));
                return true;
            }
            d.objects.push(p);
            let is_std = ce.lcname.as_bytes() == b"stdclass";
            if is_std {
                buf.extend_from_slice(b"(object) array(\n");
            } else {
                buf.push(b'\\');
                buf.extend_from_slice(&ce.name);
                buf.extend_from_slice(b"::__set_state(array(\n");
            }
            // PROP_PURPOSE_VAR_EXPORT: the hooked table, whose entries
            // name private/protected members unmangled
            let arr = if super::classes::hooked_props(o) {
                vm.hooked_object_props(o, crate::vm::objects::HookedProps::VarExport)
            } else {
                vm.object_raw_props(o, false)
            };
            for entry in arr.entry_cursors() {
                let Some(k) = entry.key_read() else { continue };
                pad(buf, level + 2);
                // php_object_element_export: only a named property is
                // quoted; an integer key is a slot, printed bare
                match &*k {
                    Key::Int(i) => buf.extend_from_slice(i.to_string().as_bytes()),
                    Key::Str(s) => {
                        let (_, name) = unmangle(s);
                        export_str(buf, name);
                    }
                }
                buf.extend_from_slice(b" => ");
                let Some(val) = entry.query(|_, v| v.clone()) else {
                    continue;
                };
                if !var_export_into(vm, d, buf, &val, level + 2) {
                    return false;
                }
                buf.extend_from_slice(b",\n");
            }
            if level > 1 {
                pad(buf, level - 1);
            }
            if is_std {
                buf.push(b')');
            } else {
                buf.extend_from_slice(b"))");
            }
            d.objects.pop();
        }
        Zval::Resource(_) => buf.extend_from_slice(b"NULL"),
        Zval::Ref(r) => {
            let x = r.get();
            return var_export_into(vm, d, buf, &x, level);
        }
    }
    true
}

pub fn var_export_bytes(vm: &mut Vm, v: &Zval) -> Vec<u8> {
    let mut d = Dumper {
        arrays: Vec::new(),
        objects: Vec::new(),
    };
    let mut buf = Vec::new();
    var_export_into(vm, &mut d, &mut buf, v, 1);
    buf
}

fn var_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let ret = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let out = var_export_bytes(vm, &v);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    if ret {
        Zval::Str(ZStr::new(out))
    } else {
        vm.echo_bytes(&out);
        Zval::Null
    }
}

// ---- debug_zval_dump ----------------------------------------------------------------------------------

/// `php_debug_zval_dump`. `literal` = the value came from an op array literal,
/// so its interned strings are PHP's interned strings. `borrowed` is how many
/// extra references this dumper itself holds (PHP passes zval pointers), which
/// must not show up in the printed refcount.
/// Whether two zvals hold the same refcounted value (so both count as holders).
fn same_referent(a: &Zval, b: &Zval) -> bool {
    match (a, b) {
        (Zval::Str(x), Zval::Str(y)) => ZStr::ptr_eq(x, y),
        (Zval::Arr(x), Zval::Arr(y)) => ArrayHandle::ptr_eq(x, y),
        (Zval::Obj(x), Zval::Obj(y)) => ZObj::ptr_eq(x, y),
        (Zval::Ref(x), Zval::Ref(y)) => ZRef::ptr_eq(x, y),
        (Zval::Resource(x), Zval::Resource(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

fn debug_zval_dump_into(
    vm: &mut Vm,
    out: &mut Vec<u8>,
    v: &Zval,
    level: usize,
    literal: bool,
    borrowed: usize,
) {
    if level > 1 {
        pad(out, level - 1);
    }
    match v {
        Zval::Undef | Zval::Null => out.extend_from_slice(b"NULL\n"),
        Zval::Indirect(_) => out.extend_from_slice(b"UNKNOWN:0\n"),
        Zval::Bool(b) => out.extend_from_slice(if *b {
            b"bool(true)\n"
        } else {
            b"bool(false)\n"
        }),
        Zval::Long(l) => out.extend_from_slice(format!("int({l})\n").as_bytes()),
        Zval::Double(f) => out.extend_from_slice(
            format!(
                "float({})\n",
                fmt::format_double_repr(*f, vm.serialize_precision)
            )
            .as_bytes(),
        ),
        Zval::Str(s) => {
            out.extend_from_slice(format!("string({}) \"", s.len()).as_bytes());
            out.extend_from_slice(s);
            // var.c:348: Z_REFCOUNTED_P decides; interned strings (including
            // enum case names) print "interned" even when reached via a
            // property slot rather than an op-array literal
            if s.is_interned() {
                out.extend_from_slice(b"\" interned\n");
            } else {
                out.extend_from_slice(
                    format!("\" refcount({})\n", s.rc_count().saturating_sub(borrowed)).as_bytes(),
                );
            }
        }
        Zval::Arr(a) => {
            // var.c:367: `empty_array` is immutable and never refcounted;
            // any other literal is separated on first write, so it is a plain
            // array here
            let interned = a.is_empty() && literal;
            let packed = if !interned && a.is_packed() {
                "packed "
            } else {
                ""
            };
            let rc = if interned {
                "interned ".to_string()
            } else {
                format!(
                    "refcount({})",
                    ArrayHandle::strong_count(a).saturating_sub(borrowed)
                )
            };
            out.extend_from_slice(format!("array({}) {packed}{rc}{{\n", a.len()).as_bytes());
            for entry in a.entry_cursors() {
                let Some(k) = entry.key_read() else { continue };
                // var.c:45 `php_array_element_dump`
                if vm.stack_overflowed() {
                    pad(out, level + 1);
                    out.extend_from_slice(b"nesting level too deep");
                    continue;
                }
                pad(out, level + 1);
                match &*k {
                    Key::Int(i) => out.extend_from_slice(format!("[{i}]=>\n").as_bytes()),
                    Key::Str(s) => {
                        out.extend_from_slice(b"[\"");
                        out.extend_from_slice(s);
                        out.extend_from_slice(b"\"]=>\n");
                    }
                }
                let Some(val) = entry.query(|_, v| v.clone()) else {
                    continue;
                };
                debug_zval_dump_into(vm, out, &val, level + 2, literal, 1);
            }
            if level > 1 {
                pad(out, level - 1);
            }
            out.extend_from_slice(b"}\n");
        }
        Zval::Obj(o) => {
            let p = o.as_ptr();
            if vm.ext.dump_objects.contains(&p) {
                out.extend_from_slice(b"*RECURSION*\n");
                return;
            }
            vm.ext.dump_objects.push(p);
            // the dump's own property clones inflate the count; PHP reads the
            // slot itself, so take it before `debug_props` copies them
            let handles = vm
                .frames
                .iter()
                .map(|f| f.borrowed_receivers(o))
                .sum::<usize>();
            let mut own_rc = o.refcount().saturating_sub(handles);
            // `spl_fixedarray_object_get_properties_for` copies the elements
            // into a temporary table with Z_TRY_ADDREF_P, so an element that is
            // the object itself is an extra holder PHP counts
            if super::spl_fixed::is_fixed(o) {
                own_rc += super::spl_fixed::self_element_count(o);
            }
            let (props, handler_count) = debug_props(vm, o);
            let count = handler_count.unwrap_or_else(|| prop_table_count(o, &props));
            // php_var_dump_object_prefix: debug_zval_dump shows it too
            out.extend_from_slice(super::lazy::var_dump_prefix(o).as_bytes());
            out.extend_from_slice(b"object(");
            #[cfg(not(target_os = "wasi"))]
            if let Some(name) = super::ffi::debug_name(o) {
                out.extend_from_slice(name.as_bytes());
            } else {
                out.extend_from_slice(display_class_name(o));
            }
            out.extend_from_slice(
                format!(
                    ")#{} ({}) refcount({}){{\n",
                    o.handle(),
                    count,
                    own_rc.saturating_sub(borrowed)
                )
                .as_bytes(),
            );
            // PHP iterates the property slots in place; a clone of the same
            // value still sitting in `props` is an extra holder it never sees
            let mut props = props;
            for i in 0..props.len() {
                let k = std::mem::replace(&mut props[i].0, Key::Int(0));
                let val = std::mem::replace(&mut props[i].1, Zval::Undef);
                let uninit = props[i].2.take();
                // var.c:286 `zval_object_property_dump`
                if vm.stack_overflowed() {
                    pad(out, level + 1);
                    out.extend_from_slice(b"nesting level too deep");
                    continue;
                }
                pad(out, level + 1);
                match &k {
                    Key::Int(i) => out.extend_from_slice(format!("[{i}]=>\n").as_bytes()),
                    Key::Str(s) => {
                        out.push(b'[');
                        match unmangle(s) {
                            (Some(c), name) => {
                                out.push(b'"');
                                out.extend_from_slice(name);
                                if c == b"*" {
                                    out.extend_from_slice(b"\":protected");
                                } else {
                                    out.extend_from_slice(b"\":\"");
                                    out.extend_from_slice(c);
                                    out.extend_from_slice(b"\":private");
                                }
                            }
                            (None, name) => {
                                out.push(b'"');
                                out.extend_from_slice(name);
                                out.push(b'"');
                            }
                        }
                        out.extend_from_slice(b"]=>\n");
                    }
                }
                // var.c:310: an uninitialized typed property prints its type
                if let Some(t) = uninit {
                    pad(out, level + 1);
                    out.extend_from_slice(format!("uninitialized({t})\n").as_bytes());
                    continue;
                }
                // PHP dumps the property slot itself (no ref); `props` holds
                // one clone. A handler's temporary array instead owns its
                // entries, so PHP counts that reference. An initialized
                // proxy's entries are its debug table's values
                // (`["instance"]`), so that clone *is* PHP's table entry.
                // shortcut: refcounts inside one shared object graph can be off
                // by one, upgrade when a test needs them exact
                let borrowed = if handler_count.is_some()
                    || o.flags() & crate::object::oflags::LAZY_PROXY != 0
                {
                    0
                } else {
                    1 + props[i + 1..]
                        .iter()
                        .filter(|(_, v, _)| same_referent(v, &val))
                        .count()
                };
                debug_zval_dump_into(vm, out, &val, level + 2, false, borrowed);
            }
            if level > 1 {
                pad(out, level - 1);
            }
            out.extend_from_slice(b"}\n");
            vm.ext.dump_objects.pop();
        }
        Zval::Resource(r) => out.extend_from_slice(
            format!(
                "resource({}) of type ({}) refcount({})\n",
                r.id,
                r.type_name(),
                Rc::strong_count(r)
            )
            .as_bytes(),
        ),
        Zval::Ref(r) => {
            out.extend_from_slice(b"reference refcount(");
            // the caller's `&val` borrow is not a PHP reference holder
            out.extend_from_slice((r.refcount() - 1).to_string().as_bytes());
            out.extend_from_slice(b") {\n");
            let x = r.get();
            debug_zval_dump_into(vm, out, &x, level + 2, literal, 1);
            pad(out, level.saturating_sub(1));
            out.extend_from_slice(b"}\n");
        }
    }
}

fn debug_zval_dump(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    for a in args.iter() {
        let mut out = Vec::new();
        debug_zval_dump_into(vm, &mut out, &a, 1, true, 0);
        if vm.bailout {
            break;
        }
        vm.echo_bytes(&out);
    }
    Zval::Null
}

// ---- type inspection / conversion -------------------------------------------------------------------

fn gettype(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::from(arg(args, 0).gettype())
}

fn get_debug_type(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    match &v {
        Zval::Obj(o) => {
            let n = o.class_name();
            if n.contains(&0) {
                // anonymous class: "class@anonymous" or "Parent@anonymous"
                let p = n.iter().position(|&c| c == 0).unwrap();
                Zval::Str(ZStr::from_slice(&n[..p]))
            } else {
                Zval::Str(n.clone())
            }
        }
        v => Zval::from(match v {
            Zval::Null | Zval::Undef => "null",
            Zval::Bool(_) => "bool",
            Zval::Long(_) => "int",
            Zval::Double(_) => "float",
            Zval::Str(_) => "string",
            Zval::Arr(_) => "array",
            Zval::Resource(r) => {
                // a filter callback can name the stream whose read holds the
                // borrow: it is a plain stream (resource.rs:1218)
                let Ok(k) = r.kind.try_borrow() else {
                    return Zval::from("resource (stream)");
                };
                return Zval::from(match &*k {
                    crate::resource::ResourceKind::Stream(s) => {
                        if s.persistent {
                            "resource (persistent stream)"
                        } else {
                            "resource (stream)"
                        }
                    }
                    crate::resource::ResourceKind::Process(_) => "resource (process)",
                    crate::resource::ResourceKind::Context(_) => "resource (stream-context)",
                    crate::resource::ResourceKind::Bucket(_) => "resource (userfilter.bucket)",
                    crate::resource::ResourceKind::Brigade(_) => {
                        "resource (userfilter.bucket brigade)"
                    }
                    crate::resource::ResourceKind::Filter(_) => "resource (stream filter)",
                    #[cfg(feature = "ext-zip")]
                    crate::resource::ResourceKind::ZipDir(_) => "resource (Zip Directory)",
                    #[cfg(feature = "ext-zip")]
                    crate::resource::ResourceKind::ZipEntry(_) => "resource (Zip Entry)",
                    #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
                    crate::resource::ResourceKind::SqlsrvConnection(_) => {
                        "resource (SQLSRV Connection)"
                    }
                    #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
                    crate::resource::ResourceKind::SqlsrvStatement(_) => {
                        "resource (SQLSRV Statement)"
                    }
                    crate::resource::ResourceKind::Closed => "resource (closed)",
                });
            }
            _ => "unknown",
        }),
    }
}

fn is_type(args: &CallArgs, f: fn(&Zval) -> bool) -> Zval {
    Zval::Bool(f(&arg(args, 0)))
}

fn is_null(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| v.is_null())
}
fn is_bool(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Bool(_)))
}
fn is_int(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Long(_)))
}
fn is_float(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Double(_)))
}
fn is_string(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Str(_)))
}
fn is_array(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Arr(_)))
}
fn is_object(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Obj(_)))
}
fn is_scalar(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| {
        matches!(
            v,
            Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
        )
    })
}
fn is_resource(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| matches!(v, Zval::Resource(r) if !r.is_closed()))
}

fn resource_arg(vm: &mut Vm, args: &CallArgs) -> Option<std::rc::Rc<crate::resource::Resource>> {
    match arg(args, 0) {
        Zval::Resource(r) => Some(r),
        v => {
            vm.arg_type_error(
                1,
                &format!("must be of type resource, {} given", v.value_name()),
            );
            None
        }
    }
}

fn get_resource_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match resource_arg(vm, a) {
        Some(r) => Zval::from(r.type_name()),
        None => Zval::Null,
    }
}

/// `get_resources()` (builtin_functions.c:1578): every live resource, by
/// id; the optional type filters on the resource type name.
fn get_resources(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let want = if has_arg(a, 0) {
        let v = arg(a, 0);
        if !matches!(v, Zval::Null) {
            let name = vm.zval_to_bytes_silent(&v);
            let known: &[&str] = &[
                "stream",
                "persistent stream",
                "stream-context",
                "process",
                "userfilter.bucket",
                "userfilter.bucket brigade",
                "stream filter",
                "Unknown",
            ];
            if !known.iter().any(|k| k.as_bytes() == name) {
                vm.arg_value_error(1, "must be a valid resource type");
                return Zval::Null;
            }
            Some(name)
        } else {
            None
        }
    } else {
        None
    };
    let mut out = crate::array::ZArray::new();
    for w in &vm.resources {
        let Some(r) = w.upgrade() else { continue };
        if r.is_closed() {
            continue;
        }
        let ty = r.type_name();
        if want.as_ref().is_some_and(|n| n != ty.as_bytes()) {
            continue;
        }
        out.set(crate::array::Key::Int(r.id), Zval::Resource(r));
    }
    Zval::from(out)
}

fn get_resource_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match resource_arg(vm, a) {
        Some(r) => Zval::Long(r.id),
        None => Zval::Null,
    }
}
fn is_numeric(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| match v {
        Zval::Long(_) | Zval::Double(_) => true,
        Zval::Str(s) => crate::vm::ops::is_numeric_string(s),
        _ => false,
    })
}
fn is_iterable(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| match v {
        Zval::Arr(_) => true,
        Zval::Obj(o) => o.ce().is_subclass_of_name(b"traversable"),
        _ => false,
    })
}
fn is_countable(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_type(a, |v| match v {
        Zval::Arr(_) => true,
        Zval::Obj(o) => {
            #[cfg(not(target_os = "wasi"))]
            if super::ffi::is_countable(o) {
                return true;
            }
            o.ce().is_subclass_of_name(b"countable")
        }
        _ => false,
    })
}

fn intval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let base = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        10
    };
    if base != 10
        && let Zval::Str(s) = &v
    {
        return Zval::Long(super::math::strtol_base(s, base));
    }
    Zval::Long(vm.to_long_cast(&v))
}

fn floatval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Double(vm.to_double_cast(&arg(args, 0)))
}

fn boolval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(vm.is_true(&arg(args, 0)))
}

fn strval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match vm.to_zstr(&arg(args, 0)) {
        Some(s) => Zval::Str(s),
        None => Zval::Null,
    }
}

fn settype(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let t = vm.zval_to_bytes_silent(&arg(args, 1)).to_ascii_lowercase();
    let Zval::Ref(r) = &(*args.at(0)) else {
        return Zval::Bool(false);
    };
    let v = r.get();
    use crate::compile::expr::*;
    let nv = match t.as_slice() {
        b"int" | b"integer" => vm.cast(CAST_LONG, &v),
        b"float" | b"double" => vm.cast(CAST_DOUBLE, &v),
        b"string" => vm.cast(CAST_STRING, &v),
        b"bool" | b"boolean" => vm.cast(CAST_BOOL, &v),
        b"array" => {
            if let Zval::Double(d) = &v {
                if d.is_nan() {
                    vm.warn("unexpected NAN value was coerced to array");
                    let cur = r.get();
                    Zval::arr(ZArray::from_list(vec![cur]))
                } else {
                    vm.cast(CAST_ARRAY, &v)
                }
            } else {
                vm.cast(CAST_ARRAY, &v)
            }
        }
        b"object" => {
            if let Zval::Double(d) = &v {
                if d.is_nan() {
                    vm.warn("unexpected NAN value was coerced to object");
                    let cur = r.get();
                    let o = vm.new_stdclass();
                    let mut d = ZArray::new();
                    d.set(Key::from("scalar"), cur);
                    *o.dyn_props.borrow_mut() = Some(BoxArray::new(d));
                    Zval::Obj(o)
                } else {
                    vm.cast(CAST_OBJECT, &v)
                }
            } else {
                vm.cast(CAST_OBJECT, &v)
            }
        }
        b"null" => vm.cast(CAST_NULL, &v),
        _ => {
            if t == b"resource" {
                vm.value_error("Cannot convert to resource type");
            } else {
                vm.value_error("settype(): Argument #2 ($type) must be a valid type");
            }
            return Zval::Bool(false);
        }
    };
    // a failed object-to-string cast leaves an empty string behind, as
    // convert_to_string does before it throws
    if t == b"string" && vm.exception.is_some() {
        r.set(Zval::Str(ZStr::empty()));
        return Zval::Bool(false);
    }
    if vm.exception.is_some() {
        return Zval::Bool(false);
    }
    // `REF_HAS_TYPE_SOURCES`: the conversion happens on a copy and the
    // result goes through the typed-property check (type.c:96)
    if r.has_sources() {
        let r = r.clone();
        vm.assign_to_typed_ref(&r, nv);
    } else {
        r.set(nv);
    }
    Zval::Bool(true)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", var_dump(
        php_param!(value: mixed),
        php_param!(...values: mixed)
    ) -> void),
    php_function!("standard", print_r(
        php_param!(value: mixed),
        php_param!("return": bool = php_default!(false))
    ) -> (true|string)),
    php_function!("standard", var_export(
        php_param!(value: mixed),
        php_param!("return": bool = php_default!(false))
    ) -> (null|string)),
    php_function!("standard", debug_zval_dump(
        php_param!(value: mixed),
        php_param!(...values: mixed)
    ) -> void),
    php_function!("standard", gettype(php_param!(value: mixed)) -> string),
    php_function!("standard", get_debug_type(
        php_param!(value: mixed)
    ) -> string),
    php_function!("standard", is_null(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_bool(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_int(php_param!(value: mixed)) -> bool),
    php_function!("standard", "is_integer" => is_int(
        php_param!(value: mixed)
    ) -> bool),
    php_function!("standard", "is_long" => is_int(
        php_param!(value: mixed)
    ) -> bool),
    php_function!("standard", is_float(php_param!(value: mixed)) -> bool),
    php_function!("standard", "is_double" => is_float(
        php_param!(value: mixed)
    ) -> bool),
    php_function!("standard", is_string(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_array(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_object(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_scalar(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_resource(php_param!(value: mixed)) -> bool),
    php_function!("Core", get_resource_type(php_param!(resource: none)) -> string),
    php_function!("Core", get_resource_id(php_param!(resource: none)) -> int),
    php_function!("Core", get_resources(php_param!("type": (null|string) = php_default!(null))) -> array),
    php_function!("standard", is_numeric(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_iterable(php_param!(value: mixed)) -> bool),
    php_function!("standard", is_countable(php_param!(value: mixed)) -> bool),
    php_function!("standard", intval(
        php_param!(value: mixed),
        php_param!(base: int = php_default!(10))
    ) -> int),
    php_function!("standard", floatval(php_param!(value: mixed)) -> float),
    php_function!("standard", "doubleval" => floatval(
        php_param!(value: mixed)
    ) -> float),
    php_function!("standard", boolval(php_param!(value: mixed)) -> bool),
    php_function!("standard", strval(php_param!(value: mixed)) -> string),
    php_function!("standard", settype(
        php_param!(&var: mixed),
        php_param!("type": string)
    ) -> bool),
];
