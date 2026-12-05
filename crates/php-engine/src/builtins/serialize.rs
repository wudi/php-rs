//! ext/standard/var.c (`serialize`) and var_unserializer.re (`unserialize`).
//!
//! The unserializer mirrors Zend's `var_hash`, whose entries are pointers to
//! the zval slots being filled so that `R:` can turn an already written slot
//! into a reference after the fact. Here every slot that gets a var_hash
//! entry is backed by an internal `ZRef` cell while parsing; slots that an
//! `R:` targets are marked "real" and stay references, all others are
//! unwrapped by a fixup pass before the result (or any `__wakeup` /
//! `__unserialize` call) becomes visible.

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use crate::byte_buffer::{ByteBuffer, ByteOutput};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::arg;
use crate::array::{Key, ZArray};
use crate::class::{ClassEntry, PropInfoRef, cflags};
use crate::identity_set::IdentitySet;
use crate::object::{SLOT_RO_INIT, ZObj, oflags};
use crate::vm::Vm;
use crate::vm::call_buffer::FrameControlBuffer;
use crate::vm::fmt;
use crate::vm::objects::{mangle_prop_name, unmangle};
use crate::zval::{ZRef, ZStr, Zval};

const INCOMPLETE_CLASS: &[u8] = b"__PHP_Incomplete_Class";
const MAGIC_MEMBER: &[u8] = b"__PHP_Incomplete_Class_Name";

/// Name up to the first NUL (anonymous class names), as `%s` prints it.
fn cname(n: &[u8]) -> String {
    let end = n.iter().position(|&c| c == 0).unwrap_or(n.len());
    String::from_utf8_lossy(&n[..end]).into_owned()
}

fn is_incomplete(ce: &ClassEntry) -> bool {
    ce.lcname.as_bytes() == b"__php_incomplete_class"
}

/// `php_lookup_class_name`.
pub fn incomplete_class_name(o: &ZObj) -> Option<ZStr> {
    let d = o.dyn_props.borrow();
    match &*d.as_ref()?.get_str(MAGIC_MEMBER)? {
        Zval::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// `zend_is_valid_class_name`.
fn valid_class_name(n: &[u8]) -> bool {
    n.iter()
        .all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'\\' || c >= 0x80)
}

/// Name of the running function as `php_error_docref` prints it ("main"
/// at file scope).
pub fn active_function_name(vm: &Vm) -> String {
    let f = vm.frames.last().unwrap();
    if f.flags & (crate::vm::fflags::MAIN | crate::vm::fflags::INCLUDE | crate::vm::fflags::EVAL)
        != 0
    {
        "main".into()
    } else {
        crate::vm::errors::func_display_name(&f.func)
    }
}

/// `INCOMPLETE_CLASS_MSG`.
fn incomplete_msg(o: &ZObj, what: &str) -> String {
    let name = incomplete_class_name(o)
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| "unknown".into());
    format!(
        "The script tried to {what} on an incomplete object. Please ensure that the class definition \"{name}\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition"
    )
}

pub fn is_incomplete_obj(o: &ZObj) -> bool {
    is_incomplete(o.ce())
}

/// `incomplete_class_message`: property reads/isset warn.
pub fn incomplete_access_warning(vm: &mut Vm, o: &ZObj) {
    let f = active_function_name(vm);
    let m = incomplete_msg(o, "access a property");
    vm.warn(format!("{f}(): {m}"));
}

/// `throw_incomplete_class_error`.
pub fn incomplete_throw(vm: &mut Vm, o: &ZObj, what: &str) {
    let m = incomplete_msg(o, what);
    vm.plain_error(m);
}

pub fn is_serializable_impl(ce: &ClassEntry) -> bool {
    ce.is_subclass_of_name(b"serializable")
}

/// `C:<len>:"<name>":<datalen>:{<payload>}` for a `ce->serialize` handler.
fn ser_c_payload(buf: &mut impl ByteOutput, name: &[u8], payload: &[u8]) {
    buf.extend_from_slice(b"C:");
    buf.extend_from_slice(itoa::Buffer::new().format(name.len()).as_bytes());
    buf.extend_from_slice(b":\"");
    buf.extend_from_slice(name);
    buf.extend_from_slice(b"\":");
    buf.extend_from_slice(itoa::Buffer::new().format(payload.len()).as_bytes());
    buf.extend_from_slice(b":{");
    buf.extend_from_slice(payload);
    buf.push(b'}');
}

// =================================================================================================
// serialize
// =================================================================================================

#[derive(Default)]
pub struct SerState {
    ht: HashMap<usize, i64>,
    keep: Vec<Zval>,
    n: i64,
}

fn ser_init(vm: &mut Vm) -> Rc<RefCell<SerState>> {
    let e = &mut vm.ext;
    if e.serialize_lock > 0 || e.ser_level == 0 {
        let d = Rc::new(RefCell::new(SerState::default()));
        if e.serialize_lock == 0 {
            e.ser_data = Some(d.clone());
            e.ser_level = 1;
        }
        d
    } else {
        e.ser_level += 1;
        e.ser_data.clone().unwrap()
    }
}

fn ser_destroy(vm: &mut Vm) {
    let e = &mut vm.ext;
    if e.serialize_lock == 0 {
        e.ser_level = e.ser_level.saturating_sub(1);
        if e.ser_level == 0 {
            e.ser_data = None;
        }
    }
}

/// `php_add_var_hash`.
fn add_var_hash(st: &RefCell<SerState>, v: &Zval) -> i64 {
    let mut st = st.borrow_mut();
    st.n += 1;
    let (key, keep, is_ref) = match v {
        Zval::Ref(r) => match &*r.borrow() {
            Zval::Obj(o) => (o.as_ptr() as usize, Zval::Obj(o.clone()), true),
            _ => (Rc::as_ptr(&r.0) as usize, v.clone(), true),
        },
        Zval::Obj(o) => (o.as_ptr() as usize, v.clone(), false),
        _ => return 0,
    };
    if let Some(&x) = st.ht.get(&key) {
        if is_ref && x != -1 {
            st.n -= 1;
        }
        return x;
    }
    let n = st.n;
    st.ht.insert(key, n);
    st.keep.push(keep);
    0
}

fn ser_long(buf: &mut impl ByteOutput, l: i64) {
    buf.extend_from_slice(b"i:");
    buf.extend_from_slice(itoa::Buffer::new().format(l).as_bytes());
    buf.push(b';');
}

fn ser_string(buf: &mut impl ByteOutput, s: &[u8]) {
    buf.extend_from_slice(b"s:");
    buf.extend_from_slice(itoa::Buffer::new().format(s.len()).as_bytes());
    buf.extend_from_slice(b":\"");
    buf.extend_from_slice(s);
    buf.extend_from_slice(b"\";");
}

fn ser_key(buf: &mut impl ByteOutput, k: &Key) {
    match k {
        Key::Int(i) => ser_long(buf, *i),
        Key::Str(s) => ser_string(buf, s),
    }
}

fn object_name(o: &ZObj) -> ZStr {
    if is_incomplete(o.ce()) {
        incomplete_class_name(o).unwrap_or_else(|| ZStr::from_slice(INCOMPLETE_CLASS))
    } else {
        o.ce().name.clone()
    }
}

fn ser_class_name(buf: &mut impl ByteOutput, name: &[u8]) {
    buf.extend_from_slice(b"O:");
    buf.extend_from_slice(itoa::Buffer::new().format(name.len()).as_bytes());
    buf.extend_from_slice(b":\"");
    buf.extend_from_slice(name);
    buf.extend_from_slice(b"\":");
}

/// A value to serialize as a nested element; refs with refcount 1 are
/// serialized as plain values (`Z_ISREF_P(data) && Z_REFCOUNT_P(data) == 1`).
fn elem(v: &Zval, single_ref: bool) -> Zval {
    match v {
        Zval::Ref(r) if single_ref => r.get(),
        v => v.clone(),
    }
}

fn is_single_ref(v: &Zval) -> bool {
    matches!(v, Zval::Ref(r) if r.refcount() == 1)
}

fn ser_nested(
    vm: &mut Vm,
    buf: &mut impl ByteOutput,
    entries: &[(Key, Zval)],
    count: usize,
    st: &RefCell<SerState>,
    parent_arr: Option<&ArrayHandle>,
) {
    buf.extend_from_slice(itoa::Buffer::new().format(count).as_bytes());
    buf.extend_from_slice(b":{");
    if count > 0 {
        for (k, v) in entries {
            ser_key(buf, k);
            if let (Some(pa), Zval::Arr(a)) = (parent_arr, v)
                && ArrayHandle::ptr_eq(pa, a)
            {
                add_var_hash(st, &Zval::Arr(pa.clone()));
                buf.extend_from_slice(b"N;");
                continue;
            }
            ser_intern(vm, buf, v, st);
        }
    }
    buf.push(b'}');
}

fn ser_intern(vm: &mut Vm, buf: &mut impl ByteOutput, v: &Zval, st: &RefCell<SerState>) {
    if vm.exception.is_some() {
        return;
    }
    // var.c:1076 `php_serialize_check_stack_limit`
    if vm.stack_overflow() {
        return;
    }
    let already = add_var_hash(st, v);
    if already != 0 {
        if already == -1 {
            buf.extend_from_slice(b"N;");
            return;
        } else if v.is_ref() {
            buf.extend_from_slice(b"R:");
            buf.extend_from_slice(itoa::Buffer::new().format(already).as_bytes());
            buf.push(b';');
            return;
        } else if matches!(v, Zval::Obj(_)) {
            buf.extend_from_slice(b"r:");
            buf.extend_from_slice(itoa::Buffer::new().format(already).as_bytes());
            buf.push(b';');
            return;
        }
    }
    let v = v.deref();
    match &v {
        Zval::Bool(false) => buf.extend_from_slice(b"b:0;"),
        Zval::Bool(true) => buf.extend_from_slice(b"b:1;"),
        Zval::Null | Zval::Undef => buf.extend_from_slice(b"N;"),
        Zval::Long(l) => ser_long(buf, *l),
        Zval::Double(d) => {
            buf.extend_from_slice(b"d:");
            buf.extend_from_slice(fmt::gcvt(*d, vm.serialize_precision, 'E').as_bytes());
            buf.push(b';');
        }
        Zval::Str(s) => ser_string(buf, s),
        Zval::Arr(a) => {
            buf.extend_from_slice(b"a:");
            let entries = a.map_entries_owned(|k, v| (k.clone(), elem(v, is_single_ref(v))));
            ser_nested(vm, buf, &entries, a.len(), st, Some(a));
        }
        Zval::Obj(o) => ser_object(vm, buf, o, st),
        // php_var_serialize_intern's fallback for resources and internal tags.
        Zval::Resource(_) | Zval::Indirect(_) => buf.extend_from_slice(b"i:0;"),
        Zval::Ref(_) => {}
    }
}

fn ser_object(vm: &mut Vm, buf: &mut impl ByteOutput, o: &ZObj, st: &RefCell<SerState>) {
    match serialized_object(vm, o) {
        Some(SerializedObject::Enum(name, case)) => {
            buf.extend_from_slice(b"E:");
            buf.extend_from_slice(
                itoa::Buffer::new()
                    .format(name.len() + 1 + case.len())
                    .as_bytes(),
            );
            buf.extend_from_slice(b":\"");
            buf.extend_from_slice(&name);
            buf.push(b':');
            buf.extend_from_slice(&case);
            buf.extend_from_slice(b"\";");
        }
        Some(SerializedObject::State(name, a)) => {
            ser_class_name(buf, &name);
            let entries: Vec<(Key, Zval)> = a
                .iter()
                .map(|(k, v)| (k.clone(), elem(&v, is_single_ref(&v))))
                .collect();
            ser_nested(vm, buf, &entries, a.len(), st, None);
        }
        Some(SerializedObject::Properties(name, entries)) => {
            ser_class_name(buf, &name);
            ser_nested(vm, buf, &entries, entries.len(), st, None);
        }
        Some(SerializedObject::Custom(name, payload)) => ser_c_payload(buf, &name, &payload),
        Some(SerializedObject::Null(invalidate_identity)) => {
            if invalidate_identity
                && let Some(x) = st.borrow_mut().ht.get_mut(&(o.as_ptr() as usize))
            {
                *x = -1;
            }
            buf.extend_from_slice(b"N;");
        }
        None => {}
    }
}

pub(super) enum SerializedObject {
    Enum(ZStr, ZStr),
    State(ZStr, ArrayHandle),
    Properties(ZStr, Vec<(Key, Zval)>),
    Custom(ZStr, ZStr),
    Null(bool),
}

/// Resolve the object's serialization handlers before writing its wire format.
pub(super) fn serialized_object(vm: &mut Vm, o: &ZObj) -> Option<SerializedObject> {
    let ce = o.ce().clone();
    if ce.flags & cflags::NOT_SERIALIZABLE != 0 {
        vm.throw_error(
            "Exception",
            format!("Serialization of '{}' is not allowed", cname(&ce.name)),
        );
        return None;
    }
    if ce.is_enum() {
        return Some(SerializedObject::Enum(
            ce.name.clone(),
            super::enums::case_name(o),
        ));
    }
    if let Some(f) = ce.magic.serialize.clone() {
        vm.ext.serialize_lock += 1;
        let r = vm.call_method_func(o.clone(), f, Vec::new());
        vm.ext.serialize_lock -= 1;
        if vm.exception.is_some() {
            return None;
        }
        let a = match r {
            Some(Zval::Arr(a)) => a,
            _ => {
                vm.type_error(format!(
                    "{}::__serialize() must return an array",
                    cname(&ce.name)
                ));
                return None;
            }
        };
        return Some(SerializedObject::State(object_name(o), a));
    }
    if is_serializable_impl(&ce) {
        let f = ce.methods.get(b"serialize".as_slice()).cloned();
        let r = f.and_then(|f| vm.call_method_func(o.clone(), f, Vec::new()));
        if vm.exception.is_some() {
            return None;
        }
        return match r {
            Some(Zval::Str(s)) => Some(SerializedObject::Custom(ce.name.clone(), s)),
            Some(Zval::Null) => Some(SerializedObject::Null(true)),
            _ => {
                vm.throw_error(
                    "Exception",
                    format!(
                        "{}::serialize() must return a string or NULL",
                        cname(&ce.name)
                    ),
                );
                None
            }
        };
    }
    // A native C serializer, like ext/gmp's.
    if super::classes::has_c_serialize(&ce) {
        return match super::classes::c_serialize(vm, o) {
            Some(payload) if vm.exception.is_none() => Some(SerializedObject::Custom(
                ce.name.clone(),
                ZStr::new(payload),
            )),
            _ if vm.exception.is_none() => Some(SerializedObject::Null(true)),
            _ => None,
        };
    }
    if !is_incomplete(&ce)
        && let Some(f) = ce.methods.get(b"__sleep".as_slice()).cloned()
    {
        vm.ext.serialize_lock += 1;
        let r = vm.call_method_func(o.clone(), f, Vec::new());
        vm.ext.serialize_lock -= 1;
        if vm.exception.is_some() {
            return None;
        }
        let names = match r {
            Some(Zval::Arr(a)) => a,
            _ => {
                vm.warn(format!(
                        "serialize(): {}::__sleep() should return an array only containing the names of instance-variables to serialize",
                        cname(&ce.name)
                    ));
                return Some(SerializedObject::Null(false));
            }
        };
        // zend_get_properties_for(ZEND_PROP_PURPOSE_SERIALIZE) runs after
        // __sleep(), which may itself have initialized the object
        let resolved;
        let o = if crate::builtins::lazy::must_init(o)
            && !crate::builtins::lazy::skip_on_serialize(o)
        {
            resolved = crate::builtins::lazy::init_lazy(vm, o)?;
            &resolved
        } else {
            // `zend_get_properties_no_lazy_init`: an initialized proxy
            // still reports its real instance's table
            &crate::builtins::lazy::unwrap_instance(o.clone())
        };
        let props = sleep_props(vm, o, &names)?;
        let entries = props.into_iter().map(|(k, v)| (Key::Str(k), v)).collect();
        return Some(SerializedObject::Properties(object_name(o), entries));
    }
    // zend_std_get_properties(): an initialized proxy reports its instance's
    // table; otherwise initialize unless SKIP_INITIALIZATION_ON_SERIALIZE
    let resolved;
    let o = if crate::builtins::lazy::must_init(o) {
        if crate::builtins::lazy::skip_on_serialize(o) {
            resolved = crate::builtins::lazy::unwrap_instance(o.clone());
            &resolved
        } else {
            resolved = crate::builtins::lazy::init_lazy(vm, o)?;
            &resolved
        }
    } else {
        o
    };
    let name = object_name(o);
    #[cfg(not(all(unix, feature = "ext-ev")))]
    let entries = object_props(o);
    #[cfg(all(unix, feature = "ext-ev"))]
    let entries = {
        let computed = super::ev::computed_properties(vm, o);
        let mut entries = object_props_with(o, computed.as_deref());
        if let Some(computed) = computed {
            for (key, value) in computed.iter() {
                if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| name == &*key) {
                    *slot = value.clone();
                } else {
                    entries.push((key.clone(), value.clone()));
                }
            }
        }
        entries
    };
    let mut entries = entries;
    if is_incomplete(o.ce()) {
        entries.retain(|(key, _)| !matches!(key, Key::Str(key) if key.as_bytes() == MAGIC_MEMBER));
    }
    Some(SerializedObject::Properties(name, entries))
}

/// The serializable property table: initialized declared slots (mangled
/// names) then dynamic properties, keys as stored (strings).
pub(crate) fn object_props(o: &ZObj) -> Vec<(Key, Zval)> {
    object_props_with(o, None)
}

fn object_props_with(o: &ZObj, overlay: Option<&ZArray>) -> Vec<(Key, Zval)> {
    let ce = o.ce().clone();
    let mut out = Vec::new();
    {
        let props = o.props.borrow();
        for info in &ce.slots {
            if info.is_virtual() {
                continue;
            }
            let key = Key::Str(mangle_prop_name(info));
            let v = &props[info.slot as usize];
            let value = if v.is_undef() {
                let Some(value) =
                    overlay.and_then(|table| table.query(&key, |v| elem(v, is_single_ref(v))))
                else {
                    continue;
                };
                value
            } else {
                elem(v, is_single_ref(v))
            };
            out.push((key, value));
        }
    }
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            let k = match &*k {
                Key::Int(i) => Key::Str(ZStr::from(i.to_string())),
                k => k.clone(),
            };
            out.push((k, elem(&v, is_single_ref(&v))));
        }
    }
    o.order_props(&mut out);
    out
}

enum Found {
    No,
    /// declared but uninitialized; Some = typed
    Uninit(bool),
    Val(Zval),
}

/// `php_var_serialize_get_sleep_props`.
fn sleep_props(vm: &mut Vm, o: &ZObj, names: &ArrayHandle) -> Option<Vec<(ZStr, Zval)>> {
    let ce = o.ce().clone();
    #[cfg(all(unix, feature = "ext-ev"))]
    let computed = super::ev::computed_properties(vm, o);
    let find = |name: &[u8]| -> Found {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(value) = computed.as_ref().and_then(|props| props.get_str(name)) {
            return Found::Val(value.clone());
        }
        for info in &ce.slots {
            if info.is_virtual() {
                continue;
            }
            if mangle_prop_name(info).as_bytes() == name {
                let v = o.props.borrow()[info.slot as usize].clone();
                if v.is_undef() {
                    return Found::Uninit(info.ty.is_some());
                }
                return Found::Val(v);
            }
        }
        if let Some(d) = o.dyn_props.borrow().as_ref()
            && let Some(v) = d.get_str(name)
        {
            return Found::Val(v.clone());
        }
        Found::No
    };
    let mut out: Vec<(ZStr, Zval)> = Vec::new();
    for nv in names.values() {
        let nv = nv.deref();
        if !matches!(nv, Zval::Str(_)) {
            vm.warn(format!(
                "serialize(): {}::__sleep() should return an array only containing the names of instance-variables to serialize",
                cname(&ce.name)
            ));
        }
        let name = vm.to_zstr(&nv).unwrap_or_default();
        let mut try_add = |vm: &mut Vm, key: ZStr| -> bool {
            match find(&key) {
                Found::No => false,
                Found::Uninit(typed) => typed,
                Found::Val(v) => {
                    if out.iter().any(|(k, _)| *k == key) {
                        vm.warn(format!(
                            "serialize(): \"{}\" is returned from __sleep() multiple times",
                            name.to_string_lossy()
                        ));
                    } else {
                        out.push((key, v));
                    }
                    true
                }
            }
        };
        if try_add(vm, name.clone()) {
            continue;
        }
        if vm.exception.is_some() {
            return None;
        }
        let mut priv_name = vec![0u8];
        priv_name.extend_from_slice(&ce.name);
        priv_name.push(0);
        priv_name.extend_from_slice(&name);
        if try_add(vm, ZStr::new(priv_name)) {
            continue;
        }
        let mut prot = b"\0*\0".to_vec();
        prot.extend_from_slice(&name);
        if try_add(vm, ZStr::new(prot)) {
            continue;
        }
        vm.warn(format!(
            "serialize(): \"{}\" returned as member variable from __sleep() but does not exist",
            name.to_string_lossy()
        ));
    }
    Some(out)
}

/// Serialize several values into one buffer sharing a var_hash
/// (`PHP_VAR_SERIALIZE_INIT` .. `DESTROY`), as SPL's `serialize()` does.
pub fn serialize_seq(vm: &mut Vm, f: impl FnOnce(&mut Vm, &mut Vec<u8>)) -> ZStr {
    let _st = ser_init(vm);
    let mut buf = Vec::new();
    f(vm, &mut buf);
    ser_destroy(vm);
    ZStr::new(buf)
}

/// `php_var_serialize` of one value into an existing buffer.
pub fn ser_value(vm: &mut Vm, buf: &mut Vec<u8>, v: &Zval) {
    let st = vm.ext.ser_data.clone().unwrap_or_else(|| ser_init(vm));
    ser_intern(vm, buf, v, &st);
}

/// Unserialize several values from one buffer sharing a var_hash
/// (`PHP_VAR_UNSERIALIZE_INIT` .. `DESTROY`), as SPL's `unserialize()` does.
pub struct SeqUnser {
    st: Rc<RefCell<UnserState>>,
    buf: ByteBuffer,
    p: usize,
}

impl SeqUnser {
    pub fn new(vm: &mut Vm, data: &[u8]) -> SeqUnser {
        let st = unser_init(vm);
        SeqUnser {
            st,
            buf: ByteBuffer::from_slice(data),
            p: 0,
        }
    }

    pub fn pos(&self) -> usize {
        self.p
    }

    pub fn set_pos(&mut self, p: usize) {
        self.p = p;
    }

    pub fn peek(&self) -> u8 {
        self.byte_at(self.p)
    }

    pub fn byte_at(&self, i: usize) -> u8 {
        self.buf.get(i).copied().unwrap_or(0)
    }

    pub fn skip(&mut self) {
        self.p += 1;
    }

    /// One value, its internal cells unresolved; `None` on a parse error
    /// (cursor left where it stopped). ext/session stores this and fixes the
    /// whole `$_SESSION` once the last value is in.
    pub fn value_raw(&mut self, vm: &mut Vm) -> Option<Zval> {
        let parser = Parser {
            buf: &self.buf,
            max: self.buf.len(),
            st: self.st.clone(),
            binary: None,
        };
        let root = parser.new_cell(Zval::Null);
        let orig_len = self.st.borrow().entries.len();
        if !parser.unser(vm, &mut self.p, &root) {
            // php_var_unserialize invalidates slots from a failed nested
            // decode, including session decoders sharing this var_hash.
            self.st.borrow_mut().entries[orig_len..].fill(None);
            return None;
        }
        Some(Zval::Ref(root))
    }

    pub fn value(&mut self, vm: &mut Vm) -> Option<Zval> {
        let mut v = self.value_raw(vm)?;
        Fixup::new(&self.st).fix(&mut v);
        Some(v.unref())
    }

    /// Resolve the internal cells of a value that several `value_raw` calls
    /// filled in: a later `R:` can turn an earlier value into a real
    /// reference, so ext/session fixes `$_SESSION` once, at the end.
    pub fn fix_now(&self, v: &mut Zval) {
        Fixup::new(&self.st).fix(v);
    }

    /// Release the context: runs the delayed `__wakeup`/`__unserialize` calls.
    pub fn finish(self, vm: &mut Vm) {
        unser_destroy(vm, &self.st);
    }
}

pub fn serialize_value(vm: &mut Vm, v: &Zval) -> Option<ZStr> {
    let st = ser_init(vm);
    let mut buf = ByteBuffer::new();
    ser_intern(vm, &mut buf, v, &st);
    ser_destroy(vm);
    if vm.exception.is_some() {
        return None;
    }
    Some(ZStr::from_buffer(buf))
}

fn serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    match serialize_value(vm, &v) {
        Some(s) => Zval::Str(s),
        None => Zval::Null,
    }
}

// =================================================================================================
// unserialize
// =================================================================================================

enum Delayed {
    Wakeup(ZObj),
    Unserialize(ZObj, Zval),
}

pub struct UnserState {
    /// var_hash entries (`None` = invalidated after a failed nested call)
    entries: FrameControlBuffer<Option<ZRef>>,
    /// internal cells (pointer identity)
    cells: IdentitySet,
    /// cells that `R:` turned into real references
    real: IdentitySet,
    /// objects created here whose properties may hold internal cells
    created: IdentitySet,
    delayed: Vec<Delayed>,
    /// overwritten values, released at the end (`var_push_dtor_value`)
    garbage: Vec<Zval>,
    allowed: Option<HashSet<Vec<u8>>>,
    /// typed property each (non-reference) slot cell belongs to, so a later
    /// `R:` can add the type source (`ref_props`)
    ref_props: HashMap<usize, crate::class::PropInfoRef>,
    cur_depth: i64,
    max_depth: i64,
}

fn unser_init(vm: &mut Vm) -> Rc<RefCell<UnserState>> {
    let max_depth = match vm.ini.get(b"unserialize_max_depth".as_slice()) {
        Some(v) => crate::vm::ops::to_long(&Zval::Str(v.clone())),
        None => 4096,
    };
    let e = &mut vm.ext;
    if e.serialize_lock > 0 || e.unser_level == 0 {
        let d = Rc::new(RefCell::new(UnserState {
            entries: FrameControlBuffer::new(),
            cells: IdentitySet::new(),
            real: IdentitySet::new(),
            created: IdentitySet::new(),
            delayed: Vec::new(),
            garbage: Vec::new(),
            allowed: None,
            ref_props: HashMap::new(),
            cur_depth: 0,
            max_depth,
        }));
        if e.serialize_lock == 0 {
            e.unser_data = Some(d.clone());
            e.unser_level = 1;
        }
        d
    } else {
        e.unser_level += 1;
        e.unser_data.clone().unwrap()
    }
}

fn unser_destroy(vm: &mut Vm, st: &Rc<RefCell<UnserState>>) {
    if vm.ext.serialize_lock > 0 || vm.ext.unser_level == 1 {
        var_destroy(vm, st);
    }
    if vm.ext.serialize_lock == 0 {
        vm.ext.unser_level = vm.ext.unser_level.saturating_sub(1);
        if vm.ext.unser_level == 0 {
            vm.ext.unser_data = None;
        }
    }
}

/// `var_destroy`: run the delayed `__wakeup`/`__unserialize` calls.
fn var_destroy(vm: &mut Vm, st: &Rc<RefCell<UnserState>>) {
    let delayed = std::mem::take(&mut st.borrow_mut().delayed);
    // make every object/data array visible to user code reference-correct
    let mut fx = Fixup::new(st);
    let delayed: Vec<Delayed> = delayed
        .into_iter()
        .map(|d| match d {
            Delayed::Wakeup(o) => {
                fx.fix(&mut Zval::Obj(o.clone()));
                Delayed::Wakeup(o)
            }
            Delayed::Unserialize(o, mut data) => {
                fx.fix(&mut Zval::Obj(o.clone()));
                fx.fix(&mut data);
                Delayed::Unserialize(o, data)
            }
        })
        .collect();
    drop(fx);
    st.borrow_mut().entries.clear();
    let mut failed = false;
    for d in delayed {
        match d {
            Delayed::Wakeup(o) => {
                if failed {
                    o.set_flag(oflags::DESTRUCTOR_CALLED);
                    continue;
                }
                let f = o.ce().methods.get(b"__wakeup".as_slice()).cloned();
                if let Some(f) = f {
                    vm.ext.serialize_lock += 1;
                    let r = vm.call_method_func(o.clone(), f, Vec::new());
                    vm.ext.serialize_lock -= 1;
                    if r.is_none() || vm.exception.is_some() {
                        failed = true;
                        o.set_flag(oflags::DESTRUCTOR_CALLED);
                    }
                }
            }
            Delayed::Unserialize(o, data) => {
                if failed {
                    o.set_flag(oflags::DESTRUCTOR_CALLED);
                    continue;
                }
                if let Some(f) = o.ce().magic.unserialize.clone() {
                    vm.ext.serialize_lock += 1;
                    let _ = vm.call_method_func(o.clone(), f, vec![data]);
                    vm.ext.serialize_lock -= 1;
                    if vm.exception.is_some() {
                        failed = true;
                        o.set_flag(oflags::DESTRUCTOR_CALLED);
                    }
                }
            }
        }
    }
    let garbage = std::mem::take(&mut st.borrow_mut().garbage);
    drop(garbage);
}

fn rc_ptr(r: &ZRef) -> usize {
    Rc::as_ptr(&r.0) as usize
}

/// Unwraps the internal cells of a parsed value.
struct Fixup<'a> {
    st: &'a Rc<RefCell<UnserState>>,
    seen_cells: IdentitySet,
    seen_objs: IdentitySet,
}

impl<'a> Fixup<'a> {
    fn new(st: &'a Rc<RefCell<UnserState>>) -> Self {
        Fixup {
            st,
            seen_cells: IdentitySet::new(),
            seen_objs: IdentitySet::new(),
        }
    }

    fn fix(&mut self, v: &mut Zval) {
        match v {
            Zval::Ref(r) => {
                let p = rc_ptr(r);
                let (internal, real) = {
                    let st = self.st.borrow();
                    (st.cells.contains(&p), st.real.contains(&p))
                };
                if !internal {
                    return;
                }
                if real {
                    if self.seen_cells.insert(p) {
                        let mut inner = r.get();
                        self.fix(&mut inner);
                        r.set(inner);
                    }
                } else {
                    let mut inner = r.get();
                    self.fix(&mut inner);
                    *v = inner;
                }
            }
            Zval::Arr(a) => {
                let needs = a
                    .values()
                    .any(|x| matches!(&*x, Zval::Ref(_) | Zval::Arr(_) | Zval::Obj(_)));
                if needs {
                    let arr = ArrayHandle::make_mut(a);
                    arr.edit_private_values(|x| {
                        self.fix(x);
                        false
                    });
                }
            }
            Zval::Obj(o) => {
                let p = o.as_ptr() as usize;
                if !self.st.borrow().created.contains(&p) || !self.seen_objs.insert(p) {
                    return;
                }
                let ce = o.ce().clone();
                let n = o.props.borrow().len();
                for i in 0..n {
                    let mut x = o.props.borrow()[i].clone();
                    if x.is_undef() {
                        continue;
                    }
                    self.fix(&mut x);
                    if let Zval::Ref(r) = &x
                        && let Some(info) = ce.slots.iter().find(|s| s.slot as usize == i)
                        && info.ty.is_some()
                        && !r
                            .0
                            .sources
                            .borrow()
                            .iter()
                            .any(|s| PropInfoRef::ptr_eq(s, info))
                    {
                        r.0.sources.borrow_mut().push(info.clone());
                    }
                    o.props.borrow_mut()[i] = x;
                }
                let d = o.dyn_props.borrow_mut().take();
                if let Some(mut d) = d {
                    d.edit_private_values(|x| {
                        self.fix(x);
                        false
                    });
                    let mut slot = o.dyn_props.borrow_mut();
                    match slot.as_mut() {
                        // properties added meanwhile (cannot happen, but keep them)
                        Some(cur) => {
                            for (k, v) in cur.iter() {
                                d.set(k.clone(), v.clone());
                            }
                            *slot = Some(d);
                        }
                        None => *slot = Some(d),
                    }
                }
            }
            _ => {}
        }
    }
}

struct Parser<'a> {
    buf: &'a [u8],
    max: usize,
    st: Rc<RefCell<UnserState>>,
    binary: Option<&'a [ZStr]>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tok {
    /// R:/r: with the parsed id
    Ref(bool, u64),
    /// A binary codec's shared array. PHP writes still use copy-on-write.
    Copy(u64),
    Interned(u64),
    Null,
    Bool(bool),
    Int,
    DblSpecial(f64),
    Dbl,
    /// s:/S: with length; cursor is after the opening quote
    Str(bool, u64),
    Arr,
    /// O:/C: with name length
    Obj(bool, u64),
    Enum(u64),
    Close,
    Fail,
}

impl<'a> Parser<'a> {
    #[inline]
    fn at(&self, i: usize) -> u8 {
        if i < self.max { self.buf[i] } else { 0 }
    }

    fn digits(&self, mut i: usize) -> usize {
        while self.at(i).is_ascii_digit() {
            i += 1;
        }
        i
    }

    /// uiv after `start`; returns (end, value) if at least one digit.
    fn uiv(&self, i: usize) -> Option<(usize, u64)> {
        let e = self.digits(i);
        if e == i {
            return None;
        }
        let mut v: u64 = 0;
        for &digit in &self.buf[i..e] {
            v = v.wrapping_mul(10).wrapping_add(u64::from(digit - b'0'));
        }
        Some((e, v))
    }

    /// The re2c scanner: (token, cursor after the matched text).
    fn scan(&self, s: usize) -> (Tok, usize) {
        let c0 = self.at(s);
        let c1 = self.at(s + 1);
        match c0 {
            b'N' if c1 == b';' => return (Tok::Null, s + 2),
            b'}' => return (Tok::Close, s + 1),
            _ => {}
        }
        if c1 != b':' {
            return (Tok::Fail, s);
        }
        let i = s + 2;
        match c0 {
            b'R' | b'r' => {
                if let Some((e, v)) = self.uiv(i)
                    && self.at(e) == b';'
                {
                    return (Tok::Ref(c0 == b'R', v), e + 1);
                }
            }
            b'p' | b'F' | b'q' if self.binary.is_some() => {
                if let Some((e, value)) = self.uiv(i)
                    && self.at(e) == b';'
                {
                    let token = match c0 {
                        b'p' => Tok::Copy(value),
                        b'q' => Tok::Interned(value),
                        _ => Tok::DblSpecial(f64::from_bits(value)),
                    };
                    return (token, e + 1);
                }
            }
            b'b' => {
                let d = self.at(i);
                if (d == b'0' || d == b'1') && self.at(i + 1) == b';' {
                    return (Tok::Bool(d == b'1'), i + 2);
                }
            }
            b'i' => {
                let mut j = i;
                if matches!(self.at(j), b'+' | b'-') {
                    j += 1;
                }
                let e = self.digits(j);
                if e > j && self.at(e) == b';' {
                    return (Tok::Int, e + 1);
                }
            }
            b'd' => {
                let rest = |k: usize, lit: &[u8]| (0..lit.len()).all(|x| self.at(k + x) == lit[x]);
                if rest(i, b"NAN;") {
                    return (Tok::DblSpecial(f64::NAN), i + 4);
                }
                if rest(i, b"INF;") {
                    return (Tok::DblSpecial(f64::INFINITY), i + 4);
                }
                if rest(i, b"-INF;") {
                    return (Tok::DblSpecial(f64::NEG_INFINITY), i + 5);
                }
                let mut j = i;
                if matches!(self.at(j), b'+' | b'-') {
                    j += 1;
                }
                let a = self.digits(j);
                let mut ndig = a - j;
                let mut k = a;
                if self.at(k) == b'.' {
                    let b = self.digits(k + 1);
                    ndig += b - (k + 1);
                    k = b;
                }
                if ndig > 0 {
                    if matches!(self.at(k), b'e' | b'E') {
                        let mut m = k + 1;
                        if matches!(self.at(m), b'+' | b'-') {
                            m += 1;
                        }
                        let e = self.digits(m);
                        if e > m {
                            k = e;
                        } else {
                            return (Tok::Fail, s);
                        }
                    }
                    if self.at(k) == b';' {
                        return (Tok::Dbl, k + 1);
                    }
                }
            }
            b's' | b'S' | b'O' | b'C' | b'E' => {
                if let Some((e, v)) = self.uiv(i)
                    && self.at(e) == b':'
                    && self.at(e + 1) == b'"'
                {
                    let t = match c0 {
                        b's' => Tok::Str(false, v),
                        b'S' => Tok::Str(true, v),
                        b'O' => Tok::Obj(false, v),
                        b'C' => Tok::Obj(true, v),
                        _ => Tok::Enum(v),
                    };
                    return (t, e + 2);
                }
            }
            b'a' => {
                if let Some((e, _)) = self.uiv(i)
                    && self.at(e) == b':'
                    && self.at(e + 1) == b'{'
                {
                    return (Tok::Arr, e + 2);
                }
            }
            _ => {}
        }
        (Tok::Fail, s)
    }

    /// `parse_iv2`: returns (value, end).
    fn parse_iv2(&self, vm: &mut Vm, mut p: usize) -> (i64, usize) {
        let mut neg = false;
        if self.at(p) == b'-' {
            neg = true;
            p += 1;
        } else if self.at(p) == b'+' {
            p += 1;
        }
        while self.at(p) == b'0' {
            p += 1;
        }
        let start = p;
        let mut result: u64 = 0;
        while self.at(p).is_ascii_digit() {
            result = result
                .wrapping_mul(10)
                .wrapping_add((self.at(p) - b'0') as u64);
            p += 1;
        }
        if p - start > 19 || result > (i64::MAX as u64) + neg as u64 {
            vm.warn("unserialize(): Numerical result out of range");
            return (if neg { i64::MIN } else { i64::MAX }, p);
        }
        (
            if neg {
                (result as i64).wrapping_neg()
            } else {
                result as i64
            },
            p,
        )
    }

    fn new_cell(&self, v: Zval) -> ZRef {
        let r = ZRef::new(v);
        self.st.borrow_mut().cells.insert(rc_ptr(&r));
        r
    }

    fn is_cell(&self, r: &ZRef) -> bool {
        self.st.borrow().cells.contains(&rc_ptr(r))
    }

    /// Parse an array/object key (no var_hash).
    fn key(&self, vm: &mut Vm, p: &mut usize) -> Option<Zval> {
        let start = *p;
        if start >= self.max {
            return None;
        }
        let (t, cur) = self.scan(start);
        match t {
            Tok::Null => {
                *p = cur;
                Some(Zval::Null)
            }
            Tok::Bool(b) => {
                *p = cur;
                Some(Zval::Bool(b))
            }
            Tok::Int => {
                *p = cur;
                Some(Zval::Long(self.parse_iv2(vm, start + 2).0))
            }
            Tok::DblSpecial(d) => {
                *p = cur;
                Some(Zval::Double(d))
            }
            Tok::Dbl => {
                *p = cur;
                Some(Zval::Double(
                    crate::vm::ops::strtod_prefix(&self.buf[start + 2..cur - 1]).0,
                ))
            }
            Tok::Str(big, len) => self.string(vm, p, start, cur, big, len),
            Tok::Interned(index) => {
                *p = cur;
                self.binary?.get(index as usize).cloned().map(Zval::Str)
            }
            Tok::Ref(..) | Tok::Copy(_) | Tok::Arr | Tok::Obj(..) | Tok::Enum(_) => {
                *p = cur;
                None
            }
            Tok::Close => {
                // php_error_docref: the running function names the warning
                let f = vm.current_function_name();
                vm.warn(format!("{f}(): Unexpected end of serialized data"));
                None
            }
            Tok::Fail => None,
        }
    }

    fn string(
        &self,
        vm: &mut Vm,
        p: &mut usize,
        start: usize,
        mut cur: usize,
        big: bool,
        len: u64,
    ) -> Option<Zval> {
        let maxlen = (self.max - cur.min(self.max)) as u64;
        if maxlen < len {
            *p = start + 2;
            return None;
        }
        let len = len as usize;
        let payload_start = cur;
        let bytes = if big {
            if crate::mem::overflow_pending() || crate::mem::demand_string_bytes(len) {
                return None;
            }
            let end = cur + maxlen as usize;
            let mut out = ByteBuffer::with_capacity(len);
            if crate::mem::overflow_pending() {
                return None;
            }
            for _ in 0..len {
                if cur >= end {
                    return None;
                }
                if self.at(cur) != b'\\' {
                    out.push(self.at(cur));
                } else {
                    let mut ch: u8 = 0;
                    for _ in 0..2 {
                        cur += 1;
                        let c = self.at(cur);
                        let d = match c {
                            b'0'..=b'9' => c - b'0',
                            b'a'..=b'f' => c - b'a' + 10,
                            b'A'..=b'F' => c - b'A' + 10,
                            _ => return None,
                        };
                        ch = (ch << 4).wrapping_add(d);
                    }
                    out.push(ch);
                }
                cur += 1;
            }
            Some(out)
        } else {
            cur += len;
            None
        };
        if self.at(cur) != b'"' {
            *p = cur;
            return None;
        }
        if self.at(cur + 1) != b';' {
            *p = cur + 1;
            return None;
        }
        *p = cur + 2;
        let s = if let Some(bytes) = bytes {
            let s = ZStr::from_buffer(bytes);
            if crate::mem::overflow_pending() {
                return None;
            }
            vm.deprecated("unserialize(): Unserializing the 'S' format is deprecated");
            s
        } else {
            // zend_string_finit_fast reuses permanent empty and byte strings.
            match &self.buf[payload_start..cur] {
                [] => ZStr::interned_empty(),
                [byte] => ZStr::one_byte(*byte),
                plain => ZStr::try_from_slice(plain)?,
            }
        };
        Some(Zval::Str(s))
    }

    fn depth_enter(&self, vm: &mut Vm) -> bool {
        let (max, cur) = {
            let st = self.st.borrow();
            (st.max_depth, st.cur_depth)
        };
        if max > 0 && cur >= max {
            // php_error_docref uses the active function name (Phar::getMetadata,
            // unserialize, …), not a hard-coded "unserialize()".
            let who = active_function_name(vm);
            vm.warn(format!(
                "{who}(): Maximum depth of {max} exceeded. The depth limit can be changed using the max_depth unserialize() option or the unserialize_max_depth ini setting"
            ));
            return false;
        }
        self.st.borrow_mut().cur_depth += 1;
        true
    }

    fn depth_leave(&self) {
        self.st.borrow_mut().cur_depth -= 1;
    }

    fn sep_ok(&self, p: &mut usize, remaining: i64) -> bool {
        if remaining > 0 && *p > 0 && self.at(*p - 1) != b';' && self.at(*p - 1) != b'}' {
            *p -= 1;
            return false;
        }
        true
    }

    /// `process_nested_array_data` into `arr`.
    fn nested_array(
        &self,
        vm: &mut Vm,
        p: &mut usize,
        arr: &mut ZArray,
        mut elements: i64,
    ) -> bool {
        if !self.depth_enter(vm) {
            return false;
        }
        let ok = (|| {
            while elements > 0 {
                elements -= 1;
                let key = match self.key(vm, p) {
                    Some(k) => k,
                    None => return false,
                };
                let k = match key {
                    Zval::Long(i) => Key::Int(i),
                    Zval::Str(s) => Key::from_zstr(&s),
                    _ => return false,
                };
                let existing = arr
                    .query(&k, |value| match value {
                        Zval::Ref(r) if self.is_cell(r) => Some(r.clone()),
                        _ => None,
                    })
                    .flatten();
                let cell = match existing {
                    Some(r) => {
                        let old = r.set(Zval::Null);
                        self.st.borrow_mut().garbage.push(old);
                        r.clone()
                    }
                    _ => {
                        let c = self.new_cell(Zval::Null);
                        if let Some(old) = arr.get(&k) {
                            self.st.borrow_mut().garbage.push(old.clone());
                        }
                        arr.set(k, Zval::Ref(c.clone()));
                        c
                    }
                };
                if !self.unser(vm, p, &cell) {
                    return false;
                }
                if !self.sep_ok(p, elements) {
                    return false;
                }
            }
            true
        })();
        self.depth_leave();
        ok
    }

    fn finish_nested(&self, p: &mut usize) -> bool {
        if *p >= self.max || self.at(*p) != b'}' {
            return false;
        }
        *p += 1;
        true
    }

    /// `php_var_unserialize_internal` into `rval`.
    fn unser(&self, vm: &mut Vm, p: &mut usize, rval: &ZRef) -> bool {
        let start = *p;
        if start >= self.max {
            return false;
        }
        if self.at(start) != b'R' {
            self.st.borrow_mut().entries.push(Some(rval.clone()));
        }
        let (t, cur) = self.scan(start);
        match t {
            Tok::Copy(id) => {
                *p = cur;
                let entry = id.checked_sub(1).and_then(|index| {
                    self.st
                        .borrow()
                        .entries
                        .get(index as usize)
                        .cloned()
                        .flatten()
                });
                let Some(entry) = entry else { return false };
                let value = deref_cell(&entry.get());
                if !matches!(value, Zval::Arr(_)) || ZRef::ptr_eq(&entry, rval) {
                    return false;
                }
                rval.set(value);
                true
            }
            Tok::Interned(index) => {
                *p = cur;
                let Some(value) = self.binary.and_then(|table| table.get(index as usize)) else {
                    return false;
                };
                rval.set(Zval::Str(value.clone()));
                true
            }
            Tok::Ref(big, id) => {
                *p = cur;
                let id = id.wrapping_sub(1);
                let target = {
                    let st = self.st.borrow();
                    if id == u64::MAX {
                        None
                    } else {
                        st.entries.get(id as usize).cloned().flatten()
                    }
                };
                let Some(target) = target else { return false };
                if big {
                    if ZRef::ptr_eq(&target, rval) {
                        return false;
                    }
                    // a slot holding a reference (from an earlier R:) shares it
                    let inner = target.get();
                    match inner {
                        Zval::Ref(r) => {
                            rval.set(Zval::Ref(r));
                        }
                        _ => {
                            let info = {
                                let mut st = self.st.borrow_mut();
                                st.real.insert(rc_ptr(&target));
                                st.ref_props.get(&rc_ptr(&target)).cloned()
                            };
                            if let Some(info) = info {
                                add_source(&target, &info);
                            }
                            rval.set(Zval::Ref(target));
                        }
                    }
                    true
                } else {
                    if ZRef::ptr_eq(&target, rval) {
                        return false;
                    }
                    let v = deref_cell(&target.get());
                    match v {
                        Zval::Obj(_) => {
                            rval.set(v);
                            true
                        }
                        _ => false,
                    }
                }
            }
            Tok::Null => {
                *p = cur;
                rval.set(Zval::Null);
                true
            }
            Tok::Bool(b) => {
                *p = cur;
                rval.set(Zval::Bool(b));
                true
            }
            Tok::Int => {
                *p = cur;
                let v = self.parse_iv2(vm, start + 2).0;
                rval.set(Zval::Long(v));
                true
            }
            Tok::DblSpecial(d) => {
                *p = cur;
                rval.set(Zval::Double(d));
                true
            }
            Tok::Dbl => {
                *p = cur;
                rval.set(Zval::Double(
                    crate::vm::ops::strtod_prefix(&self.buf[start + 2..cur - 1]).0,
                ));
                true
            }
            Tok::Str(big, len) => match self.string(vm, p, start, cur, big, len) {
                Some(s) => {
                    rval.set(s);
                    true
                }
                None => false,
            },
            Tok::Arr => {
                let elements = self.parse_iv2(vm, start + 2).0;
                *p = cur;
                if elements < 0
                    || elements as u64 >= 0x8000_0000
                    || elements as u64 > ((self.max - cur) / 2) as u64
                {
                    return false;
                }
                if elements == 0 {
                    rval.set(Zval::new_arr());
                    return self.finish_nested(p);
                }
                let mut arr = ZArray::with_capacity(elements as usize);
                // var_unserializer.re: `zend_hash_real_init_mixed`
                arr.make_hash();
                let ok = self.nested_array(vm, p, &mut arr, elements);
                rval.set(Zval::arr(arr));
                if !ok {
                    return false;
                }
                self.finish_nested(p)
            }
            Tok::Obj(custom, len) => self.object(vm, p, rval, start, cur, custom, len),
            Tok::Enum(len) => self.enumeration(vm, p, rval, start, cur, len),
            Tok::Close => {
                let f = vm.current_function_name();
                vm.warn(format!("{f}(): Unexpected end of serialized data"));
                false
            }
            Tok::Fail => false,
        }
    }

    fn enumeration(
        &self,
        vm: &mut Vm,
        p: &mut usize,
        rval: &ZRef,
        start: usize,
        mut cur: usize,
        len: u64,
    ) -> bool {
        let maxlen = (self.max - cur.min(self.max)) as u64;
        if maxlen < len || len == 0 {
            *p = start + 2;
            return false;
        }
        let len = len as usize;
        let s = &self.buf[cur..cur + len];
        cur += len;
        if self.at(cur) != b'"' {
            *p = cur;
            return false;
        }
        if self.at(cur + 1) != b';' {
            *p = cur + 1;
            return false;
        }
        let Some(colon) = s.iter().position(|&c| c == b':') else {
            vm.warn(format!(
                "unserialize(): Invalid enum name '{}' (missing colon)",
                String::from_utf8_lossy(s)
            ));
            return false;
        };
        let enum_name = &s[..colon];
        let case_name = &s[colon + 1..];
        if !valid_class_name(enum_name) {
            return false;
        }
        // `var_unserializer.re`: enum class lookup and case evaluation run
        // with serialize_lock held so a nested unserialize() gets a fresh
        // context (and runs __unserialize immediately)
        vm.ext.serialize_lock += 1;
        let ce = vm.find_class(enum_name);
        vm.ext.serialize_lock -= 1;
        let Some(ce) = ce else {
            if vm.exception.is_none() {
                vm.warn(format!(
                    "unserialize(): Class '{}' not found",
                    String::from_utf8_lossy(enum_name)
                ));
            }
            return false;
        };
        if !ce.is_enum() {
            vm.warn(format!(
                "unserialize(): Class '{}' is not an enum",
                String::from_utf8_lossy(enum_name)
            ));
            return false;
        }
        cur += 2;
        *p = cur;
        let Some(c) = ce.consts.get(case_name).cloned() else {
            vm.warn(format!(
                "unserialize(): Undefined constant {}::{}",
                String::from_utf8_lossy(enum_name),
                String::from_utf8_lossy(case_name)
            ));
            return false;
        };
        if c.flags & crate::func::acc::CASE == 0 {
            vm.warn(format!(
                "unserialize(): {}::{} is not an enum case",
                String::from_utf8_lossy(enum_name),
                String::from_utf8_lossy(case_name)
            ));
            return false;
        }
        vm.ext.serialize_lock += 1;
        let got = super::enums::enum_case(vm, &ce, &ZStr::from_slice(case_name));
        vm.ext.serialize_lock -= 1;
        match got {
            Some(v) => {
                rval.set(v);
                true
            }
            None => false,
        }
    }

    /// Class lookup for O:/C: (allowed_classes, autoload, callback).
    fn lookup_class(&self, vm: &mut Vm, name: &ZStr) -> Result<(Rc<ClassEntry>, bool), ()> {
        let lc = if name.iter().any(u8::is_ascii_uppercase) {
            let mut lc = ZStr::try_from_slice(name).ok_or(())?;
            lc.make_mut().make_ascii_lowercase();
            lc
        } else {
            name.clone()
        };
        let allowed = match &self.st.borrow().allowed {
            None => true,
            Some(set) => set.contains(lc.as_bytes()),
        };
        if !allowed {
            if !valid_class_name(name) {
                return Err(());
            }
            return Ok((vm.find_class_noload(INCOMPLETE_CLASS).unwrap(), true));
        }
        if let Some(ce) = vm.classes.get(lc.as_bytes()).cloned()
            && ce.flags & cflags::ANON == 0
        {
            return Ok((ce, false));
        }
        if !valid_class_name(name) {
            return Err(());
        }
        vm.ext.serialize_lock += 1;
        let ce = vm.find_class(name);
        vm.ext.serialize_lock -= 1;
        drop(lc);
        if vm.exception.is_some() {
            return Err(());
        }
        if let Some(ce) = ce {
            return Ok((ce, false));
        }
        let cb = vm
            .ini
            .get(b"unserialize_callback_func".as_slice())
            .cloned()
            .unwrap_or_default();
        if cb.is_empty() {
            return Ok((vm.find_class_noload(INCOMPLETE_CLASS).unwrap(), true));
        }
        vm.ext.serialize_lock += 1;
        let cbv = Zval::Str(cb.clone());
        if vm.is_callable(&cbv, None) {
            let _ = vm.call_value(&cbv, vec![Zval::Str(name.clone())]);
        } else if vm.exception.is_none() {
            // the error handler or autoloader may have thrown during resolution;
            // let that pending exception win instead of chaining a second error
            vm.plain_error(format!(
                "Invalid callback {}, function \"{}\" not found or invalid function name",
                cb.to_string_lossy(),
                cb.to_string_lossy()
            ));
        }
        vm.ext.serialize_lock -= 1;
        if vm.exception.is_some() {
            return Err(());
        }
        vm.ext.serialize_lock += 1;
        let ce = vm.find_class(name);
        vm.ext.serialize_lock -= 1;
        match ce {
            Some(ce) => Ok((ce, false)),
            None => {
                vm.warn(format!(
                    "unserialize(): Function {}() hasn't defined the class it was called for",
                    cb.to_string_lossy()
                ));
                Ok((vm.find_class_noload(INCOMPLETE_CLASS).unwrap(), true))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn object(
        &self,
        vm: &mut Vm,
        p: &mut usize,
        rval: &ZRef,
        start: usize,
        mut cur: usize,
        custom: bool,
        len: u64,
    ) -> bool {
        let maxlen = (self.max - cur.min(self.max)) as u64;
        if maxlen < len || len == 0 {
            *p = start + 2;
            return false;
        }
        let len = len as usize;
        let name = &self.buf[cur..cur + len];
        cur += len;
        if self.at(cur) != b'"' {
            *p = cur;
            return false;
        }
        if self.at(cur + 1) != b':' {
            *p = cur + 1;
            return false;
        }
        if name[0] == 0 || name[0] == b'\\' {
            return false;
        }
        let Some(name) = ZStr::try_from_slice(name) else {
            return false;
        };
        let (ce, incomplete) = match self.lookup_class(vm, &name) {
            Ok(x) => x,
            Err(()) => return false,
        };
        *p = cur;
        if ce.flags & cflags::NOT_SERIALIZABLE != 0 {
            vm.throw_error(
                "Exception",
                format!("Unserialization of '{}' is not allowed", cname(&ce.name)),
            );
            return false;
        }
        if custom {
            let ret = self.object_custom(vm, p, rval, &ce);
            if ret
                && incomplete
                && let Zval::Obj(o) = rval.get()
            {
                store_class_name(&o, name);
            }
            return ret;
        }
        if *p + 2 >= self.max {
            vm.warn("Bad unserialize data");
            return false;
        }
        let (elements, np) = self.parse_iv2(vm, *p + 2);
        *p = np;
        if elements < 0 || elements as u64 > ((self.max - cur) / 2) as u64 {
            return false;
        }
        cur = *p;
        if self.at(cur) != b':' {
            return false;
        }
        if self.at(cur + 1) != b'{' {
            *p = cur + 1;
            return false;
        }
        *p += 2;
        let has_unserialize = !incomplete && ce.magic.unserialize.is_some();
        // var_unserializer.re:1332: `ce->serialize != NULL && !has_unserialize`
        let has_c_serialize =
            !incomplete && (is_serializable_impl(&ce) || super::classes::has_c_serialize(&ce));
        if has_c_serialize && !has_unserialize {
            vm.warn(format!(
                "Erroneous data format for unserializing '{}'",
                cname(&ce.name)
            ));
            return false;
        }
        let Some(o) = vm.instantiate(&ce) else {
            return false;
        };
        if crate::mem::overflow_pending() {
            return false;
        }
        rval.set(Zval::Obj(o.clone()));
        self.st.borrow_mut().created.insert(o.as_ptr() as usize);
        if incomplete {
            store_class_name(&o, name);
        } else {
            drop(name);
        }
        self.object_common(vm, p, &o, elements, has_unserialize)
    }

    fn object_custom(&self, vm: &mut Vm, p: &mut usize, rval: &ZRef, ce: &Rc<ClassEntry>) -> bool {
        let (datalen, np) = self.parse_iv2(vm, *p + 2);
        *p = np;
        if self.max < *p + 2 {
            return false;
        }
        if self.at(*p) != b':' {
            return false;
        }
        if self.at(*p + 1) != b'{' {
            *p += 1;
            return false;
        }
        *p += 2;
        let avail = (self.max - *p) as i64;
        if datalen < 0 || avail <= datalen {
            vm.warn(format!(
                "Insufficient data for unserializing - {datalen} required, {avail} present"
            ));
            return false;
        }
        let datalen = datalen as usize;
        if self.at(*p + datalen) != b'}' {
            *p += datalen;
            return false;
        }
        if !is_serializable_impl(ce) && !super::classes::has_c_serialize(ce) {
            vm.warn(format!("Class {} has no unserializer", cname(&ce.name)));
            let Some(o) = vm.instantiate(ce) else {
                return false;
            };
            rval.set(Zval::Obj(o));
        } else {
            let Some(o) = vm.instantiate(ce) else {
                return false;
            };
            rval.set(Zval::Obj(o.clone()));
            let payload = &self.buf[*p..*p + datalen];
            if let Some(f) = ce.methods.get(b"unserialize".as_slice()).cloned() {
                let data = Zval::Str(ZStr::from_slice(payload));
                let _ = vm.call_method_func(o, f, vec![data]);
            } else if let Some(r) = super::classes::c_unserialize(vm, &o, payload)
                && !r
            {
                return false;
            }
            if vm.exception.is_some() {
                return false;
            }
        }
        *p += datalen + 1;
        true
    }

    fn object_common(
        &self,
        vm: &mut Vm,
        p: &mut usize,
        o: &ZObj,
        elements: i64,
        has_unserialize: bool,
    ) -> bool {
        if has_unserialize {
            let mut arr = ZArray::new();
            if !self.nested_array(vm, p, &mut arr, elements) || !self.finish_nested(p) {
                o.set_flag(oflags::DESTRUCTOR_CALLED);
                self.st.borrow_mut().garbage.push(Zval::arr(arr));
                return false;
            }
            self.st
                .borrow_mut()
                .delayed
                .push(Delayed::Unserialize(o.clone(), Zval::arr(arr)));
            return true;
        }
        let ce = o.ce().clone();
        let has_wakeup = !is_incomplete(&ce) && ce.methods.contains_key(b"__wakeup".as_slice());
        if !self.nested_object(vm, p, o, elements) || !self.finish_nested(p) {
            if has_wakeup {
                o.set_flag(oflags::DESTRUCTOR_CALLED);
            }
            return false;
        }
        if has_wakeup {
            self.st
                .borrow_mut()
                .delayed
                .push(Delayed::Wakeup(o.clone()));
        }
        true
    }

    /// `zend_verify_prop_assignable_by_ref` (strict) for a just parsed slot.
    fn verify_typed(&self, vm: &mut Vm, info: &crate::class::PropInfoRef, cell: &ZRef) -> bool {
        let t = info.ty.clone().unwrap();
        match cell.get() {
            Zval::Ref(r) => {
                let v = r.get();
                let had_sources = r.has_sources();
                match vm.coerce_prop_value_strict(info, &t, v.clone(), true) {
                    Some(nv) if crate::vm::ops::is_identical(vm, &nv, &v) => {}
                    Some(nv) => {
                        if had_sources {
                            let first = r.0.sources.borrow()[0].clone();
                            let tn = |i: &crate::class::PropInfo| {
                                let c = crate::class::class_by_id(i.ce);
                                let sn = c.name.to_vec();
                                let pn = c.parent.as_ref().map(|p| p.name.to_vec());
                                (
                                    c.name.to_string_lossy(),
                                    i.ty.as_ref()
                                        .map(|t| {
                                            t.to_string_resolved(
                                                Some(&sn),
                                                pn.as_deref(),
                                                None,
                                                false,
                                            )
                                        })
                                        .unwrap_or_default(),
                                )
                            };
                            let (c1, t1) = tn(&first);
                            let (c2, t2) = tn(info);
                            vm.type_error(format!(
                                "Reference with value of type {} held by property {c1}::${} of type {t1} is not compatible with property {c2}::${} of type {t2}",
                                v.type_name(),
                                first.name.to_string_lossy(),
                                info.name.to_string_lossy()
                            ));
                            return false;
                        }
                        r.set(nv);
                    }
                    None => return false,
                }
                add_source(&r, info);
                true
            }
            v => match vm.coerce_prop_value_strict(info, &t, v.clone(), true) {
                Some(nv) => {
                    if !crate::vm::ops::is_identical(vm, &nv, &v) {
                        cell.set(nv);
                    }
                    self.st
                        .borrow_mut()
                        .ref_props
                        .insert(rc_ptr(cell), info.clone());
                    true
                }
                None => false,
            },
        }
    }

    /// `is_property_visibility_changed`: Some(slot info) when the key names a
    /// declared property under another mangling; Err on failure.
    fn visibility_changed(
        &self,
        vm: &mut Vm,
        ce: &Rc<ClassEntry>,
        key: &[u8],
    ) -> Result<Option<crate::class::PropInfoRef>, ()> {
        if ce.props.is_empty() {
            return Ok(None);
        }
        let (cls, prop): (Option<&[u8]>, &[u8]) = if key.first() == Some(&0) {
            if key.len() < 3 || key[1] == 0 {
                vm.notice("Illegal member variable name");
                return Err(());
            }
            match key[1..].iter().position(|&c| c == 0) {
                Some(p) if 1 + p < key.len() - 1 => (Some(&key[1..1 + p]), &key[2 + p..]),
                _ => {
                    vm.notice("Corrupt member variable name");
                    return Err(());
                }
            }
        } else {
            (None, key)
        };
        let info = match cls {
            None => ce.props.get(prop).cloned(),
            Some(c) if c == b"*" || c.eq_ignore_ascii_case(&ce.name) => ce.props.get(prop).cloned(),
            _ => None,
        };
        match info {
            Some(info) => {
                if info.is_virtual() {
                    vm.warn(format!(
                        "unserialize(): Cannot unserialize value for virtual property {}::${}",
                        cname(&crate::class::class_by_id(info.ce).name),
                        cname(key)
                    ));
                    return Err(());
                }
                Ok(Some(info))
            }
            None => Ok(None),
        }
    }

    /// `process_nested_object_data`.
    fn nested_object(&self, vm: &mut Vm, p: &mut usize, o: &ZObj, mut elements: i64) -> bool {
        if !self.depth_enter(vm) {
            return false;
        }
        let ce = o.ce().clone();
        let ok = (|| {
            while elements > 0 {
                elements -= 1;
                let key = match self.key(vm, p) {
                    Some(k) => k,
                    None => return false,
                };
                let key: ZStr = match key {
                    Zval::Str(s) => s,
                    Zval::Long(i) => ZStr::from(i.to_string()),
                    _ => return false,
                };
                // php_zip_get_properties / php_snmp_get_properties re-insert
                // the handler's value on every access, so a serialized value
                // never sticks and is not type-checked either
                // (var_unserializer.re:825). Still unserialize into a scratch
                // cell so nested `R:` refs stay alive (bug72479).
                #[cfg(feature = "ext-zip")]
                if super::zip::is_handler_prop(o, &key) {
                    let cell = self.new_cell(Zval::Null);
                    if !self.unser(vm, p, &cell) {
                        return false;
                    }
                    continue;
                }
                #[cfg(feature = "ext-snmp")]
                if super::snmp::is_handler_prop_key(o, &key) {
                    let cell = self.new_cell(Zval::Null);
                    if !self.unser(vm, p, &cell) {
                        return false;
                    }
                    continue;
                }
                // declared slot under this exact (mangled) name?
                let mut slot_info = ce
                    .slots
                    .iter()
                    .find(|s| !s.is_virtual() && mangle_prop_name(s).as_bytes() == key.as_bytes())
                    .cloned();
                let mut dyn_key: Option<ZStr> = None;
                if slot_info.is_none() {
                    let exists = o
                        .dyn_props
                        .borrow()
                        .as_ref()
                        .is_some_and(|d| d.get_str(&key).is_some());
                    match self.visibility_changed(vm, &ce, &key) {
                        Err(()) => return false,
                        Ok(Some(info)) => {
                            if info.is_static() {
                                dyn_key = Some(mangle_prop_name(&info));
                            } else {
                                slot_info = Some(info);
                            }
                        }
                        Ok(None) => {
                            if !exists {
                                let (_, uname) = unmangle(&key);
                                let uname = uname.to_vec();
                                match vm.check_dynamic_creation_unser(o, &uname) {
                                    Some(true) => {}
                                    _ => return false,
                                }
                            }
                            dyn_key = Some(key.clone());
                        }
                    }
                }
                let cell;
                let mut typed = None;
                if let Some(info) = &slot_info {
                    let i = info.slot as usize;
                    let cur = o.props.borrow()[i].clone();
                    cell = match cur {
                        Zval::Ref(r) if self.is_cell(&r) => {
                            let old = r.set(Zval::Null);
                            self.st.borrow_mut().garbage.push(old);
                            r
                        }
                        old => {
                            self.st.borrow_mut().garbage.push(old);
                            let c = self.new_cell(Zval::Null);
                            o.props.borrow_mut()[i] = Zval::Ref(c.clone());
                            c
                        }
                    };
                    if info.is_readonly() {
                        o.slot_flags.borrow_mut()[i] |= SLOT_RO_INIT;
                    }
                    o.slot_flags.borrow_mut()[i] &= !crate::object::SLOT_UNSET;
                    if info.ty.is_some() {
                        typed = Some(info.clone());
                    }
                } else {
                    let k = dyn_key.unwrap();
                    let mut d = o.dyn_props.borrow_mut();
                    let d = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
                    let existing = d.query_str(&k, Zval::clone);
                    cell = match existing {
                        Some(Zval::Ref(r)) if self.is_cell(&r) => {
                            let old = r.set(Zval::Null);
                            self.st.borrow_mut().garbage.push(old);
                            r
                        }
                        other => {
                            if let Some(old) = other {
                                self.st.borrow_mut().garbage.push(old);
                            }
                            let c = self.new_cell(Zval::Null);
                            d.set(Key::Str(k), Zval::Ref(c.clone()));
                            c
                        }
                    };
                }
                if !self.unser(vm, p, &cell) {
                    return false;
                }
                if let Some(info) = typed {
                    // SNMP handlers are re-read from native state. The payload
                    // still has to land so an `R:` inside it stays alive
                    // (bug72479); the typed-bool check would reject that array.
                    #[cfg(feature = "ext-snmp")]
                    if super::snmp::is_handler_prop_key(o, &key) {
                        if !self.sep_ok(p, elements) {
                            return false;
                        }
                        continue;
                    }
                    if !self.verify_typed(vm, &info, &cell) {
                        o.props.borrow_mut()[info.slot as usize] = Zval::Undef;
                        return false;
                    }
                }
                if !self.sep_ok(p, elements) {
                    return false;
                }
            }
            true
        })();
        self.depth_leave();
        ok
    }
}

/// `ZEND_REF_ADD_TYPE_SOURCE` (once per property).
fn add_source(r: &ZRef, info: &crate::class::PropInfoRef) {
    if !r
        .0
        .sources
        .borrow()
        .iter()
        .any(|s| PropInfoRef::ptr_eq(s, info))
    {
        r.0.sources.borrow_mut().push(info.clone());
    }
}

/// Value of a slot, looking through an `R:` reference stored in it.
fn deref_cell(v: &Zval) -> Zval {
    v.deref()
}

/// `php_store_class_name`.
fn store_class_name(o: &ZObj, name: ZStr) {
    let mut d = o.dyn_props.borrow_mut();
    let d = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
    d.set(Key::Str(ZStr::from_slice(MAGIC_MEMBER)), Zval::Str(name));
}

/// `php_unserialize_with_options`.
pub fn unserialize_with_options(
    vm: &mut Vm,
    buf: &[u8],
    options: Option<&ArrayHandle>,
    fname: &str,
) -> Zval {
    if buf.is_empty() {
        return Zval::Bool(false);
    }
    let st = unser_init(vm);
    let (prev_allowed, prev_max, prev_cur) = {
        let s = st.borrow();
        (s.allowed.clone(), s.max_depth, s.cur_depth)
    };
    let restore = |vm: &mut Vm, st: &Rc<RefCell<UnserState>>| {
        {
            let mut s = st.borrow_mut();
            s.allowed = prev_allowed.clone();
            s.max_depth = prev_max;
            s.cur_depth = prev_cur;
        }
        unser_destroy(vm, st);
    };
    if let Some(opts) = options {
        let classes = opts.query_str(b"allowed_classes", Zval::deref);
        if let Some(c) = &classes
            && !matches!(c, Zval::Arr(_) | Zval::Bool(_))
        {
            vm.type_error(format!(
                "{fname}(): Option \"allowed_classes\" must be of type array|bool, {} given",
                c.value_name()
            ));
            restore(vm, &st);
            return Zval::Null;
        }
        let mut class_hash: Option<HashSet<Vec<u8>>> = None;
        match &classes {
            Some(Zval::Arr(a)) => {
                let mut set = HashSet::new();
                for e in a.values() {
                    let e = e.deref();
                    if !matches!(e, Zval::Str(_) | Zval::Obj(_)) {
                        vm.type_error(format!("{fname}(): Option \"allowed_classes\" must be an array of class names, {} given", e.value_name()));
                        restore(vm, &st);
                        return Zval::Null;
                    }
                    let Some(name) = vm.to_zstr(&e) else {
                        restore(vm, &st);
                        return Zval::Null;
                    };
                    if !valid_class_name(&name) {
                        vm.value_error(format!(
                            "{fname}(): Option \"allowed_classes\" must be an array of class names, \"{}\" given",
                            cname(&name)
                        ));
                        restore(vm, &st);
                        return Zval::Null;
                    }
                    set.insert(name.to_ascii_lowercase().to_vec());
                }
                class_hash = Some(set);
            }
            Some(Zval::Bool(false)) => class_hash = Some(HashSet::new()),
            _ => {}
        }
        st.borrow_mut().allowed = class_hash;
        if let Some(md) = opts.query_str(b"max_depth", Zval::deref) {
            let Zval::Long(md) = md else {
                vm.type_error(format!(
                    "{fname}(): Option \"max_depth\" must be of type int, {} given",
                    md.value_name()
                ));
                restore(vm, &st);
                return Zval::Null;
            };
            if md < 0 {
                vm.value_error(format!(
                    "{fname}(): Option \"max_depth\" must be greater than or equal to 0"
                ));
                restore(vm, &st);
                return Zval::Null;
            }
            let mut s = st.borrow_mut();
            s.max_depth = md;
            s.cur_depth = 0;
        }
    }
    let parser = Parser {
        buf,
        max: buf.len(),
        st: st.clone(),
        binary: None,
    };
    let root = parser.new_cell(Zval::Null);
    let orig_len = st.borrow().entries.len();
    let mut p = 0usize;
    let ok = parser.unser(vm, &mut p, &root);
    let mut result;
    if !ok {
        // forbid later use of the entries added by this call
        for e in st.borrow_mut().entries[orig_len..].iter_mut() {
            *e = None;
        }
        if vm.exception.is_none() && !crate::mem::overflow_pending() {
            vm.warn(format!(
                "{fname}(): Error at offset {p} of {} bytes",
                buf.len()
            ));
        }
        drop(root);
        result = Zval::Bool(false);
    } else {
        if p < buf.len() && vm.exception.is_none() {
            vm.warn(format!(
                "{fname}(): Extra data starting at offset {p} of {} bytes",
                buf.len()
            ));
        }
        result = Zval::Ref(root.clone());
        Fixup::new(&st).fix(&mut result);
    }
    restore(vm, &st);
    if vm.exception.is_some() && !ok {
        return Zval::Bool(false);
    }
    result.unref()
}

/// Decode an embedded PHP value without the public unserialize() diagnostics.
#[cfg(any(
    feature = "ext-yaml",
    all(not(target_os = "wasi"), feature = "ext-redis")
))]
pub(super) fn unserialize_embedded(vm: &mut Vm, buf: &[u8]) -> Option<Zval> {
    unserialize_embedded_inner(vm, buf, None)
}

#[cfg(all(
    not(target_os = "wasi"),
    any(feature = "ext-redis-igbinary", feature = "ext-redis-msgpack")
))]
pub(super) fn unserialize_binary(vm: &mut Vm, buf: &[u8], strings: &[ZStr]) -> Option<Zval> {
    vm.ext.serialize_lock += 1;
    let result = unserialize_embedded_inner(vm, buf, Some(strings));
    vm.ext.serialize_lock -= 1;
    result
}

#[cfg(any(
    feature = "ext-yaml",
    all(not(target_os = "wasi"), feature = "ext-redis")
))]
fn unserialize_embedded_inner(vm: &mut Vm, buf: &[u8], binary: Option<&[ZStr]>) -> Option<Zval> {
    let st = unser_init(vm);
    let orig_len = st.borrow().entries.len();
    let parser = Parser {
        buf,
        max: buf.len(),
        st: st.clone(),
        binary,
    };
    let root = parser.new_cell(Zval::Null);
    let result = if parser.unser(vm, &mut 0, &root) {
        let mut result = Zval::Ref(root);
        Fixup::new(&st).fix(&mut result);
        Some(result)
    } else {
        for entry in &mut st.borrow_mut().entries[orig_len..] {
            *entry = None;
        }
        None
    };
    unser_destroy(vm, &st);
    result.map(Zval::unref)
}

fn unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = match arg(args, 0) {
        Zval::Str(s) => s,
        v => vm.to_zstr(&v).unwrap_or_default(),
    };
    let opts = match arg(args, 1) {
        Zval::Arr(a) => Some(a),
        _ => None,
    };
    unserialize_with_options(vm, &data, opts.as_ref(), "unserialize")
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", serialize(php_param!(value: mixed)) -> string),
    php_function!("standard", unserialize(
        php_param!(data: string),
        php_param!(options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> mixed),
];
