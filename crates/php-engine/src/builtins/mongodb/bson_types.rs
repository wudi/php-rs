//! MongoDB\BSON\* value types, Document, PackedArray, Iterator, and object comparison.

use std::cell::RefCell;
use std::rc::Rc;

use base64::Engine as _;

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

use super::exceptions::{throw_invalid_arg, throw_logic, throw_unexpected_value};
use super::ffi::{
    BsonDoc, decimal128_from_str, decimal128_to_string as ffi_decimal128_to_string, oid_from_hex,
    oid_generate, oid_timestamp, oid_to_hex, utf8_is_valid,
};
use super::{arg, has_arg, new_native_obj};

/* ---------- Native Payloads ---------- */

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ObjectIdData {
    pub(super) bytes: [u8; 12],
}
impl NativeData for ObjectIdData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct UtcDateTimeData {
    pub(super) ms: i64,
}
impl NativeData for UtcDateTimeData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Decimal128Data {
    pub(super) high: u64,
    pub(super) low: u64,
}
impl NativeData for Decimal128Data {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Int64Data {
    pub(super) value: i64,
}
impl NativeData for Int64Data {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BinaryData {
    pub(super) data: Vec<u8>,
    pub(super) subtype: u8,
}
impl NativeData for BinaryData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RegexData {
    pub(super) pattern: String,
    pub(super) flags: String,
}
impl NativeData for RegexData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TimestampData {
    pub(super) timestamp: u32,
    pub(super) increment: u32,
}
impl NativeData for TimestampData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug)]
pub(super) struct JavascriptData {
    pub(super) code: String,
    pub(super) scope: Option<Vec<u8>>, // raw BSON of scope document
}
impl NativeData for JavascriptData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, Default)]
pub(super) struct MinKeyData;
impl NativeData for MinKeyData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug, Default)]
pub(super) struct MaxKeyData;
impl NativeData for MaxKeyData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

#[derive(Clone, Debug)]
pub(super) struct DocumentData {
    pub(super) raw: Vec<u8>,
    pub(super) is_array: bool,
}
impl NativeData for DocumentData {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

pub(super) struct BsonIteratorData {
    pub(super) raw: Vec<u8>,
    pub(super) is_array: bool,
    pub(super) pos: RefCell<usize>,
    pub(super) items: RefCell<Option<Vec<(String, Zval)>>>,
}
impl NativeData for BsonIteratorData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(items) = self.items.borrow().as_ref() {
            for (_, v) in items {
                visit(v);
            }
        }
    }
}

/* ---------- Allocators & Clone Hooks ---------- */

fn native_extra<T: NativeData + 'static>(data: T) -> Extra {
    Extra::Native(Box::new(data))
}

pub(super) fn create_oid(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(ObjectIdData { bytes: [0; 12] })
}
pub(super) fn clone_oid(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<ObjectIdData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_utcdatetime(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(UtcDateTimeData { ms: 0 })
}
pub(super) fn clone_utcdatetime(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<UtcDateTimeData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_decimal128(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(Decimal128Data { high: 0, low: 0 })
}
pub(super) fn clone_decimal128(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<Decimal128Data, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_int64(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(Int64Data { value: 0 })
}
pub(super) fn clone_int64(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<Int64Data, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_binary(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(BinaryData {
        data: Vec::new(),
        subtype: 0,
    })
}
pub(super) fn clone_binary(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<BinaryData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_regex(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(RegexData {
        pattern: String::new(),
        flags: String::new(),
    })
}
pub(super) fn clone_regex(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<RegexData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_timestamp(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(TimestampData {
        timestamp: 0,
        increment: 0,
    })
}
pub(super) fn clone_timestamp(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<TimestampData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_javascript(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(JavascriptData {
        code: String::new(),
        scope: None,
    })
}
pub(super) fn clone_javascript(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<JavascriptData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_minkey(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(MinKeyData)
}
pub(super) fn clone_minkey(_vm: &mut Vm, _obj: &ZObj) -> Option<Extra> {
    Some(native_extra(MinKeyData))
}

pub(super) fn create_maxkey(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(MaxKeyData)
}
pub(super) fn clone_maxkey(_vm: &mut Vm, _obj: &ZObj) -> Option<Extra> {
    Some(native_extra(MaxKeyData))
}

pub(super) fn create_document(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(DocumentData {
        raw: BsonDoc::new().as_bytes().to_vec(),
        is_array: false,
    })
}
pub(super) fn clone_document(_vm: &mut Vm, obj: &ZObj) -> Option<Extra> {
    obj.native::<DocumentData, _>(|d| native_extra(d.clone()))
}

pub(super) fn create_packed_array(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(DocumentData {
        raw: BsonDoc::new().as_bytes().to_vec(),
        is_array: true,
    })
}

pub(super) fn create_iterator(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    native_extra(BsonIteratorData {
        raw: Vec::new(),
        is_array: false,
        pos: RefCell::new(0),
        items: RefCell::new(None),
    })
}

/* ---------- Object Construction Helpers ---------- */

pub(super) fn make_oid(vm: &mut Vm, bytes: [u8; 12]) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\ObjectId", ObjectIdData { bytes })
}

pub(super) fn make_utcdatetime(vm: &mut Vm, ms: i64) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\UTCDateTime", UtcDateTimeData { ms })
}

pub(super) fn make_decimal128(vm: &mut Vm, high: u64, low: u64) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\BSON\\Decimal128",
        Decimal128Data { high, low },
    )
}

pub(super) fn make_int64(vm: &mut Vm, value: i64) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\Int64", Int64Data { value })
}

pub(super) fn make_binary(vm: &mut Vm, data: Vec<u8>, subtype: u8) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\Binary", BinaryData { data, subtype })
}

pub(super) fn make_regex(vm: &mut Vm, pattern: String, flags: String) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\Regex", RegexData { pattern, flags })
}

pub(super) fn make_timestamp(vm: &mut Vm, timestamp: u32, increment: u32) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\BSON\\Timestamp",
        TimestampData {
            timestamp,
            increment,
        },
    )
}

pub(super) fn make_javascript(vm: &mut Vm, code: String, scope: Option<Vec<u8>>) -> Zval {
    new_native_obj(
        vm,
        "MongoDB\\BSON\\Javascript",
        JavascriptData { code, scope },
    )
}

pub(super) fn make_minkey(vm: &mut Vm) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\MinKey", MinKeyData)
}

pub(super) fn make_maxkey(vm: &mut Vm) -> Zval {
    new_native_obj(vm, "MongoDB\\BSON\\MaxKey", MaxKeyData)
}

pub(super) fn make_document(vm: &mut Vm, raw: Vec<u8>, is_array: bool) -> Zval {
    let class = if is_array {
        "MongoDB\\BSON\\PackedArray"
    } else {
        "MongoDB\\BSON\\Document"
    };
    new_native_obj(vm, class, DocumentData { raw, is_array })
}

/* ---------- Object Comparison Hook for vm/ops.rs ---------- */

pub(crate) fn compare_objects(a: &ZObj, b: &ZObj) -> Option<i32> {
    if !Rc::ptr_eq(a.ce(), b.ce()) {
        return None;
    }
    if let (Some(x), Some(y)) = (
        a.native::<ObjectIdData, _>(|d| d.bytes),
        b.native::<ObjectIdData, _>(|d| d.bytes),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<UtcDateTimeData, _>(|d| d.ms),
        b.native::<UtcDateTimeData, _>(|d| d.ms),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some((hx, lx)), Some((hy, ly))) = (
        a.native::<Decimal128Data, _>(|d| (d.high, d.low)),
        b.native::<Decimal128Data, _>(|d| (d.high, d.low)),
    ) {
        let sx = ffi_decimal128_to_string(hx, lx);
        let sy = ffi_decimal128_to_string(hy, ly);
        return Some(sx.cmp(&sy) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<Int64Data, _>(|d| d.value),
        b.native::<Int64Data, _>(|d| d.value),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<BinaryData, _>(|d| (d.subtype, d.data.clone())),
        b.native::<BinaryData, _>(|d| (d.subtype, d.data.clone())),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<RegexData, _>(|d| (d.pattern.clone(), d.flags.clone())),
        b.native::<RegexData, _>(|d| (d.pattern.clone(), d.flags.clone())),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<TimestampData, _>(|d| (d.timestamp, d.increment)),
        b.native::<TimestampData, _>(|d| (d.timestamp, d.increment)),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if let (Some(x), Some(y)) = (
        a.native::<JavascriptData, _>(|d| (d.code.clone(), d.scope.clone())),
        b.native::<JavascriptData, _>(|d| (d.code.clone(), d.scope.clone())),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    if a.native::<MinKeyData, _>(|_| ()).is_some() && b.native::<MinKeyData, _>(|_| ()).is_some() {
        return Some(0);
    }
    if a.native::<MaxKeyData, _>(|_| ()).is_some() && b.native::<MaxKeyData, _>(|_| ()).is_some() {
        return Some(0);
    }
    if let (Some(x), Some(y)) = (
        a.native::<DocumentData, _>(|d| d.raw.clone()),
        b.native::<DocumentData, _>(|d| d.raw.clone()),
    ) {
        return Some(x.cmp(&y) as i32);
    }
    super::options::compare_option_objects(a, b)
}

/* ---------- ObjectId Methods ---------- */

pub(super) fn oid_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let bytes = if !has_arg(args, 0) || matches!(arg(args, 0), Zval::Null) {
        oid_generate()
    } else {
        let s = super::zstr_arg(vm, &arg(args, 0));
        match oid_from_hex(s.as_bytes()) {
            Some(b) => b,
            None => {
                throw_invalid_arg(
                    vm,
                    format!(
                        "Error parsing ObjectId string: {}",
                        String::from_utf8_lossy(s.as_bytes())
                    ),
                );
                return Zval::Null;
            }
        }
    };
    this.native::<ObjectIdData, _>(|d| {
        d.bytes = bytes;
    });
    Zval::Null
}

pub(super) fn oid_get_timestamp(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Long(0);
    };
    let ts = this
        .native::<ObjectIdData, _>(|d| oid_timestamp(&d.bytes))
        .unwrap_or(0);
    Zval::Long(ts)
}

pub(super) fn oid_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return super::zstr_val("");
    };
    let hex = this
        .native::<ObjectIdData, _>(|d| oid_to_hex(&d.bytes))
        .unwrap_or_default();
    super::zstr_val(hex)
}

pub(super) fn oid_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let hex = vm
        .this_object()
        .and_then(|o| o.native::<ObjectIdData, _>(|d| oid_to_hex(&d.bytes)))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"oid".as_slice().into()), super::zstr_val(hex));
    arr.into()
}

pub(super) fn oid_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let hex = vm
        .this_object()
        .and_then(|o| o.native::<ObjectIdData, _>(|d| oid_to_hex(&d.bytes)))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"$oid".as_slice().into()), super::zstr_val(hex));
    arr.into()
}

pub(super) fn oid_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    oid_debug_info(vm, args)
}

pub(super) fn oid_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(Zval::Str(s)) = arr
            .get(&Key::Str(b"oid".as_slice().into()))
            .map(|v| (*v).clone())
        && let Some(bytes) = oid_from_hex(s.as_bytes())
    {
        this.native::<ObjectIdData, _>(|d| {
            d.bytes = bytes;
        });
        return Zval::Null;
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\ObjectId initialization requires \"oid\" string field",
    );
    Zval::Null
}

/* ---------- UTCDateTime Methods ---------- */

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn utcdatetime_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let ms = if !has_arg(args, 0) || matches!(arg(args, 0), Zval::Null) {
        now_millis()
    } else {
        match arg(args, 0) {
            Zval::Long(i) => i,
            Zval::Double(f) => f as i64,
            Zval::Str(s) => match std::str::from_utf8(s.as_bytes())
                .ok()
                .and_then(|t| t.parse::<i64>().ok())
            {
                Some(v) => v,
                None => {
                    throw_invalid_arg(
                        vm,
                        format!(
                            "Error parsing \"{}\" as 64-bit integer for MongoDB\\BSON\\UTCDateTime initialization",
                            String::from_utf8_lossy(s.as_bytes())
                        ),
                    );
                    return Zval::Null;
                }
            },
            Zval::Obj(o) => {
                if let Some(val) = o.native::<Int64Data, _>(|d| d.value) {
                    val
                } else if vm
                    .find_class(b"DateTimeInterface")
                    .is_some_and(|iface| o.ce().instance_of(&iface))
                {
                    let Some(ts_val) =
                        vm.call_method_by_name(&Zval::Obj(o.clone()), b"gettimestamp", vec![])
                    else {
                        return Zval::Null;
                    };
                    let Some(ms_val) = vm.call_method_by_name(
                        &Zval::Obj(o),
                        b"format",
                        vec![super::zstr_val("v")],
                    ) else {
                        return Zval::Null;
                    };
                    let secs = crate::vm::ops::to_long(&ts_val);
                    let rem_ms = crate::vm::ops::to_long(&ms_val);
                    secs.saturating_mul(1000).saturating_add(rem_ms)
                } else {
                    throw_invalid_arg(
                        vm,
                        "Expected milliseconds to be an int, string, Int64, or DateTimeInterface",
                    );
                    return Zval::Null;
                }
            }
            _ => {
                throw_invalid_arg(
                    vm,
                    "Expected milliseconds to be an int, string, Int64, or DateTimeInterface",
                );
                return Zval::Null;
            }
        }
    };
    this.native::<UtcDateTimeData, _>(|d| {
        d.ms = ms;
    });
    Zval::Null
}

fn ms_to_php_datetime(vm: &mut Vm, ms: i64, immutable: bool) -> Zval {
    let secs = ms.div_euclid(1000);
    let rem_ms = ms.rem_euclid(1000);
    let spec = format!("@{secs}.{:06}", rem_ms * 1000);
    let class_name = if immutable {
        b"DateTimeImmutable".as_slice()
    } else {
        b"DateTime".as_slice()
    };
    let Some(ce) = vm.find_class(class_name) else {
        return Zval::Null;
    };
    let Some(obj) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    let _ = vm.call_method_by_name(
        &Zval::Obj(obj.clone()),
        b"__construct",
        vec![super::zstr_val(spec)],
    );
    Zval::Obj(obj)
}

pub(super) fn utcdatetime_to_datetime(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ms = vm
        .this_object()
        .and_then(|o| o.native::<UtcDateTimeData, _>(|d| d.ms))
        .unwrap_or(0);
    ms_to_php_datetime(vm, ms, false)
}

pub(super) fn utcdatetime_to_datetime_immutable(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ms = vm
        .this_object()
        .and_then(|o| o.native::<UtcDateTimeData, _>(|d| d.ms))
        .unwrap_or(0);
    ms_to_php_datetime(vm, ms, true)
}

pub(super) fn utcdatetime_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ms = vm
        .this_object()
        .and_then(|o| o.native::<UtcDateTimeData, _>(|d| d.ms))
        .unwrap_or(0);
    super::zstr_val(ms.to_string())
}

pub(super) fn utcdatetime_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ms = vm
        .this_object()
        .and_then(|o| o.native::<UtcDateTimeData, _>(|d| d.ms))
        .unwrap_or(0);
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"milliseconds".as_slice().into()),
        super::zstr_val(ms.to_string()),
    );
    arr.into()
}

pub(super) fn utcdatetime_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let ms = vm
        .this_object()
        .and_then(|o| o.native::<UtcDateTimeData, _>(|d| d.ms))
        .unwrap_or(0);
    let mut inner = ZArray::new();
    inner.set(
        Key::Str(b"$numberLong".as_slice().into()),
        super::zstr_val(ms.to_string()),
    );
    let mut outer = ZArray::new();
    outer.set(Key::Str(b"$date".as_slice().into()), inner.into());
    outer.into()
}

pub(super) fn utcdatetime_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    utcdatetime_debug_info(vm, args)
}

pub(super) fn utcdatetime_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(val) = arr
            .get(&Key::Str(b"milliseconds".as_slice().into()))
            .map(|v| (*v).clone())
    {
        let parsed = match &val {
            Zval::Long(i) => Some(*i),
            Zval::Str(s) => std::str::from_utf8(s.as_bytes())
                .ok()
                .and_then(|t| t.parse::<i64>().ok()),
            _ => None,
        };
        if let Some(ms) = parsed {
            this.native::<UtcDateTimeData, _>(|d| {
                d.ms = ms;
            });
            return Zval::Null;
        }
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\UTCDateTime initialization requires \"milliseconds\" integer or numeric string field",
    );
    Zval::Null
}

/* ---------- Decimal128 Methods ---------- */

pub(super) fn decimal128_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let s = super::zstr_arg(vm, &arg(args, 0));
    match decimal128_from_str(s.as_bytes()) {
        Some((high, low)) => {
            this.native::<Decimal128Data, _>(|d| {
                d.high = high;
                d.low = low;
            });
        }
        None => {
            throw_invalid_arg(
                vm,
                format!(
                    "Error parsing Decimal128 string: {}",
                    String::from_utf8_lossy(s.as_bytes())
                ),
            );
        }
    }
    Zval::Null
}

pub(super) fn decimal128_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<Decimal128Data, _>(|d| ffi_decimal128_to_string(d.high, d.low)))
        .unwrap_or_default();
    super::zstr_val(s)
}

pub(super) fn decimal128_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<Decimal128Data, _>(|d| ffi_decimal128_to_string(d.high, d.low)))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"dec".as_slice().into()), super::zstr_val(s));
    arr.into()
}

pub(super) fn decimal128_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<Decimal128Data, _>(|d| ffi_decimal128_to_string(d.high, d.low)))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"$numberDecimal".as_slice().into()),
        super::zstr_val(s),
    );
    arr.into()
}

pub(super) fn decimal128_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    decimal128_debug_info(vm, args)
}

pub(super) fn decimal128_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(Zval::Str(s)) = arr
            .get(&Key::Str(b"dec".as_slice().into()))
            .map(|v| (*v).clone())
        && let Some((high, low)) = decimal128_from_str(s.as_bytes())
    {
        this.native::<Decimal128Data, _>(|d| {
            d.high = high;
            d.low = low;
        });
        return Zval::Null;
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\Decimal128 initialization requires \"dec\" string field",
    );
    Zval::Null
}

/* ---------- Int64 Methods ---------- */

pub(super) fn int64_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let val = match arg(args, 0) {
        Zval::Long(i) => i,
        Zval::Str(s) => match std::str::from_utf8(s.as_bytes())
            .ok()
            .and_then(|t| t.parse::<i64>().ok())
        {
            Some(v) => v,
            None => {
                throw_invalid_arg(
                    vm,
                    format!(
                        "Error parsing \"{}\" as 64-bit integer for MongoDB\\BSON\\Int64 initialization",
                        String::from_utf8_lossy(s.as_bytes())
                    ),
                );
                return Zval::Null;
            }
        },
        _ => {
            throw_invalid_arg(
                vm,
                "Expected value to be an int or numeric string for MongoDB\\BSON\\Int64",
            );
            return Zval::Null;
        }
    };
    this.native::<Int64Data, _>(|d| {
        d.value = val;
    });
    Zval::Null
}

pub(super) fn int64_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<Int64Data, _>(|d| d.value))
        .unwrap_or(0);
    super::zstr_val(v.to_string())
}

pub(super) fn int64_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<Int64Data, _>(|d| d.value))
        .unwrap_or(0);
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"integer".as_slice().into()),
        super::zstr_val(v.to_string()),
    );
    arr.into()
}

pub(super) fn int64_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<Int64Data, _>(|d| d.value))
        .unwrap_or(0);
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"$numberLong".as_slice().into()),
        super::zstr_val(v.to_string()),
    );
    arr.into()
}

pub(super) fn int64_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    int64_debug_info(vm, args)
}

pub(super) fn int64_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(val) = arr
            .get(&Key::Str(b"integer".as_slice().into()))
            .map(|v| (*v).clone())
    {
        let parsed = match &val {
            Zval::Long(i) => Some(*i),
            Zval::Str(s) => std::str::from_utf8(s.as_bytes())
                .ok()
                .and_then(|t| t.parse::<i64>().ok()),
            _ => None,
        };
        if let Some(v) = parsed {
            this.native::<Int64Data, _>(|d| {
                d.value = v;
            });
            return Zval::Null;
        }
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\Int64 initialization requires \"integer\" numeric string field",
    );
    Zval::Null
}

/* ---------- Binary Methods ---------- */

pub(super) fn binary_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let data = super::zstr_arg(vm, &arg(args, 0)).as_bytes().to_vec();
    let subtype = if has_arg(args, 1) {
        let t = crate::vm::ops::to_long(&arg(args, 1));
        if !(0..=255).contains(&t) {
            throw_invalid_arg(
                vm,
                format!("Expected type to be an unsigned 8-bit integer, {t} given"),
            );
            return Zval::Null;
        }
        t as u8
    } else {
        0u8
    };
    if (subtype == 3 || subtype == 4) && data.len() != 16 {
        throw_invalid_arg(
            vm,
            format!("Expected UUID length to be 16 bytes, {} given", data.len()),
        );
        return Zval::Null;
    }
    this.native::<BinaryData, _>(|d| {
        d.data = data;
        d.subtype = subtype;
    });
    Zval::Null
}

pub(super) fn binary_get_data(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let data = vm
        .this_object()
        .and_then(|o| o.native::<BinaryData, _>(|d| d.data.clone()))
        .unwrap_or_default();
    super::zstr_val(data)
}

pub(super) fn binary_get_type(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let st = vm
        .this_object()
        .and_then(|o| o.native::<BinaryData, _>(|d| i64::from(d.subtype)))
        .unwrap_or(0);
    Zval::Long(st)
}

pub(super) fn binary_to_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    binary_get_data(vm, args)
}

pub(super) fn binary_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (data, subtype) = vm
        .this_object()
        .and_then(|o| o.native::<BinaryData, _>(|d| (d.data.clone(), d.subtype)))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"data".as_slice().into()), super::zstr_val(data));
    arr.set(
        Key::Str(b"type".as_slice().into()),
        Zval::Long(i64::from(subtype)),
    );
    arr.into()
}

pub(super) fn binary_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (data, subtype) = vm
        .this_object()
        .and_then(|o| o.native::<BinaryData, _>(|d| (d.data.clone(), d.subtype)))
        .unwrap_or_default();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
    let mut inner = ZArray::new();
    inner.set(Key::Str(b"base64".as_slice().into()), super::zstr_val(b64));
    inner.set(
        Key::Str(b"subType".as_slice().into()),
        super::zstr_val(format!("{subtype:02x}")),
    );
    let mut outer = ZArray::new();
    outer.set(Key::Str(b"$binary".as_slice().into()), inner.into());
    outer.into()
}

pub(super) fn binary_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    binary_debug_info(vm, args)
}

pub(super) fn binary_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let (Some(Zval::Str(data)), Some(Zval::Long(st))) = (
            arr.get(&Key::Str(b"data".as_slice().into()))
                .map(|v| (*v).clone()),
            arr.get(&Key::Str(b"type".as_slice().into()))
                .map(|v| (*v).clone()),
        )
        && (0..=255).contains(&st)
    {
        this.native::<BinaryData, _>(|d| {
            d.data = data.as_bytes().to_vec();
            d.subtype = st as u8;
        });
        return Zval::Null;
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\Binary initialization requires \"data\" string and \"type\" integer fields",
    );
    Zval::Null
}

/* ---------- Regex Methods ---------- */

pub(super) fn regex_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let pat = super::zstr_arg(vm, &arg(args, 0));
    if pat.as_bytes().contains(&0) {
        throw_invalid_arg(vm, "Pattern cannot contain null bytes");
        return Zval::Null;
    }
    let flags_raw = if has_arg(args, 1) {
        super::zstr_arg(vm, &arg(args, 1)).as_bytes().to_vec()
    } else {
        Vec::new()
    };
    if flags_raw.contains(&0) {
        throw_invalid_arg(vm, "Flags cannot contain null bytes");
        return Zval::Null;
    }
    let mut flags_sorted = flags_raw;
    flags_sorted.sort_unstable();
    this.native::<RegexData, _>(|d| {
        d.pattern = String::from_utf8_lossy(pat.as_bytes()).into_owned();
        d.flags = String::from_utf8_lossy(&flags_sorted).into_owned();
    });
    Zval::Null
}

pub(super) fn regex_get_pattern(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<RegexData, _>(|d| d.pattern.clone()))
        .unwrap_or_default();
    super::zstr_val(s)
}

pub(super) fn regex_get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<RegexData, _>(|d| d.flags.clone()))
        .unwrap_or_default();
    super::zstr_val(s)
}

pub(super) fn regex_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<RegexData, _>(|d| format!("/{}/{}", d.pattern, d.flags)))
        .unwrap_or_else(|| "//".into());
    super::zstr_val(s)
}

pub(super) fn regex_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (p, f) = vm
        .this_object()
        .and_then(|o| o.native::<RegexData, _>(|d| (d.pattern.clone(), d.flags.clone())))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"pattern".as_slice().into()), super::zstr_val(p));
    arr.set(Key::Str(b"flags".as_slice().into()), super::zstr_val(f));
    arr.into()
}

pub(super) fn regex_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (p, f) = vm
        .this_object()
        .and_then(|o| o.native::<RegexData, _>(|d| (d.pattern.clone(), d.flags.clone())))
        .unwrap_or_default();
    let mut inner = ZArray::new();
    inner.set(Key::Str(b"pattern".as_slice().into()), super::zstr_val(p));
    inner.set(Key::Str(b"options".as_slice().into()), super::zstr_val(f));
    let mut outer = ZArray::new();
    outer.set(
        Key::Str(b"$regularExpression".as_slice().into()),
        inner.into(),
    );
    outer.into()
}

pub(super) fn regex_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    regex_debug_info(vm, args)
}

pub(super) fn regex_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let (Some(Zval::Str(p)), Some(Zval::Str(f))) = (
            arr.get(&Key::Str(b"pattern".as_slice().into()))
                .map(|v| (*v).clone()),
            arr.get(&Key::Str(b"flags".as_slice().into()))
                .map(|v| (*v).clone()),
        )
    {
        let mut flags_sorted = f.as_bytes().to_vec();
        flags_sorted.sort_unstable();
        this.native::<RegexData, _>(|d| {
            d.pattern = String::from_utf8_lossy(p.as_bytes()).into_owned();
            d.flags = String::from_utf8_lossy(&flags_sorted).into_owned();
        });
        return Zval::Null;
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\Regex initialization requires \"pattern\" and \"flags\" string fields",
    );
    Zval::Null
}

/* ---------- Timestamp Methods ---------- */

fn parse_u32_arg(vm: &mut Vm, val: &Zval, name: &str) -> Option<u32> {
    let n = match val {
        Zval::Long(i) => *i,
        Zval::Str(s) => std::str::from_utf8(s.as_bytes())
            .ok()
            .and_then(|t| t.parse::<i64>().ok())
            .unwrap_or(-1),
        _ => -1,
    };
    if n < 0 || n > i64::from(u32::MAX) {
        throw_invalid_arg(
            vm,
            format!("Expected {name} to be an unsigned 32-bit integer, {n} given"),
        );
        None
    } else {
        Some(n as u32)
    }
}

pub(super) fn timestamp_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some(inc) = parse_u32_arg(vm, &arg(args, 0), "increment") else {
        return Zval::Null;
    };
    let Some(ts) = parse_u32_arg(vm, &arg(args, 1), "timestamp") else {
        return Zval::Null;
    };
    this.native::<TimestampData, _>(|d| {
        d.increment = inc;
        d.timestamp = ts;
    });
    Zval::Null
}

pub(super) fn timestamp_get_increment(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<TimestampData, _>(|d| i64::from(d.increment)))
        .unwrap_or(0);
    Zval::Long(v)
}

pub(super) fn timestamp_get_timestamp(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let v = vm
        .this_object()
        .and_then(|o| o.native::<TimestampData, _>(|d| i64::from(d.timestamp)))
        .unwrap_or(0);
    Zval::Long(v)
}

pub(super) fn timestamp_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| {
            o.native::<TimestampData, _>(|d| format!("[{}:{}]", d.increment, d.timestamp))
        })
        .unwrap_or_else(|| "[0:0]".into());
    super::zstr_val(s)
}

pub(super) fn timestamp_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (inc, ts) = vm
        .this_object()
        .and_then(|o| o.native::<TimestampData, _>(|d| (d.increment, d.timestamp)))
        .unwrap_or((0, 0));
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"increment".as_slice().into()),
        super::zstr_val(inc.to_string()),
    );
    arr.set(
        Key::Str(b"timestamp".as_slice().into()),
        super::zstr_val(ts.to_string()),
    );
    arr.into()
}

pub(super) fn timestamp_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (inc, ts) = vm
        .this_object()
        .and_then(|o| o.native::<TimestampData, _>(|d| (d.increment, d.timestamp)))
        .unwrap_or((0, 0));
    let mut inner = ZArray::new();
    inner.set(Key::Str(b"t".as_slice().into()), Zval::Long(i64::from(ts)));
    inner.set(Key::Str(b"i".as_slice().into()), Zval::Long(i64::from(inc)));
    let mut outer = ZArray::new();
    outer.set(Key::Str(b"$timestamp".as_slice().into()), inner.into());
    outer.into()
}

pub(super) fn timestamp_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    timestamp_debug_info(vm, args)
}

pub(super) fn timestamp_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0) {
        let inc = arr
            .get(&Key::Str(b"increment".as_slice().into()))
            .map(|v| (*v).clone());
        let ts = arr
            .get(&Key::Str(b"timestamp".as_slice().into()))
            .map(|v| (*v).clone());
        if let (Some(i_val), Some(t_val)) = (inc, ts)
            && let (Some(i), Some(t)) = (
                parse_u32_arg(vm, &i_val, "increment"),
                parse_u32_arg(vm, &t_val, "timestamp"),
            )
        {
            this.native::<TimestampData, _>(|d| {
                d.increment = i;
                d.timestamp = t;
            });
            return Zval::Null;
        }
    }
    if vm.exception.is_none() {
        throw_invalid_arg(
            vm,
            "MongoDB\\BSON\\Timestamp initialization requires \"increment\" and \"timestamp\" fields",
        );
    }
    Zval::Null
}

/* ---------- Javascript Methods ---------- */

pub(super) fn javascript_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let code = super::zstr_arg(vm, &arg(args, 0));
    if code.as_bytes().contains(&0) {
        throw_invalid_arg(vm, "Code cannot contain null bytes");
        return Zval::Null;
    }
    let scope = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let sv = arg(args, 1);
        if !matches!(sv, Zval::Arr(_) | Zval::Obj(_)) {
            throw_invalid_arg(vm, "Expected scope to be an array or object");
            return Zval::Null;
        }
        match super::bson_codec::php_to_bson(vm, &sv) {
            Ok(doc) => Some(doc.as_bytes().to_vec()),
            Err(_) => return Zval::Null,
        }
    } else {
        None
    };
    this.native::<JavascriptData, _>(|d| {
        d.code = String::from_utf8_lossy(code.as_bytes()).into_owned();
        d.scope = scope;
    });
    Zval::Null
}

pub(super) fn javascript_get_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let s = vm
        .this_object()
        .and_then(|o| o.native::<JavascriptData, _>(|d| d.code.clone()))
        .unwrap_or_default();
    super::zstr_val(s)
}

pub(super) fn javascript_get_scope(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let scope_bytes = vm
        .this_object()
        .and_then(|o| o.native::<JavascriptData, _>(|d| d.scope.clone()).flatten());
    match scope_bytes {
        Some(bytes) => super::bson_codec::bson_to_php(vm, &bytes, None).unwrap_or(Zval::Null),
        None => Zval::Null,
    }
}

pub(super) fn javascript_to_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    javascript_get_code(vm, args)
}

pub(super) fn javascript_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (code, scope_bytes) = vm
        .this_object()
        .and_then(|o| o.native::<JavascriptData, _>(|d| (d.code.clone(), d.scope.clone())))
        .unwrap_or_default();
    let scope_val = match scope_bytes {
        Some(bytes) => super::bson_codec::bson_to_php(vm, &bytes, None).unwrap_or(Zval::Null),
        None => Zval::Null,
    };
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"code".as_slice().into()), super::zstr_val(code));
    arr.set(Key::Str(b"scope".as_slice().into()), scope_val);
    arr.into()
}

pub(super) fn javascript_json_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let (code, scope_bytes) = vm
        .this_object()
        .and_then(|o| o.native::<JavascriptData, _>(|d| (d.code.clone(), d.scope.clone())))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"$code".as_slice().into()), super::zstr_val(code));
    if let Some(bytes) = scope_bytes
        && let Ok(scope_val) = super::bson_codec::bson_to_php(vm, &bytes, None)
    {
        arr.set(Key::Str(b"$scope".as_slice().into()), scope_val);
    }
    arr.into()
}

pub(super) fn javascript_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    javascript_debug_info(vm, args)
}

pub(super) fn javascript_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0) {
        let code = arr
            .get(&Key::Str(b"code".as_slice().into()))
            .map(|v| (*v).clone());
        let scope = arr
            .get(&Key::Str(b"scope".as_slice().into()))
            .map(|v| (*v).clone());
        if let Some(Zval::Str(code_s)) = code {
            let scope_raw = match scope {
                Some(Zval::Null) | None => None,
                Some(sv) => match super::bson_codec::php_to_bson(vm, &sv) {
                    Ok(doc) => Some(doc.as_bytes().to_vec()),
                    Err(_) => return Zval::Null,
                },
            };
            this.native::<JavascriptData, _>(|d| {
                d.code = String::from_utf8_lossy(code_s.as_bytes()).into_owned();
                d.scope = scope_raw;
            });
            return Zval::Null;
        }
    }
    throw_invalid_arg(
        vm,
        "MongoDB\\BSON\\Javascript initialization requires \"code\" string field",
    );
    Zval::Null
}

/* ---------- MinKey / MaxKey Methods ---------- */

pub(super) fn empty_array(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    ZArray::new().into()
}

pub(super) fn noop_unserialize(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

pub(super) fn minkey_json_serialize(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"$minKey".as_slice().into()), Zval::Long(1));
    arr.into()
}

pub(super) fn maxkey_json_serialize(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut arr = ZArray::new();
    arr.set(Key::Str(b"$maxKey".as_slice().into()), Zval::Long(1));
    arr.into()
}

/* ---------- Document & PackedArray Methods ---------- */

fn doc_from_php_impl(vm: &mut Vm, args: &mut CallArgs, is_array: bool) -> Zval {
    let val = arg(args, 0);
    let doc = if is_array {
        match super::bson_codec::php_array_to_bson(vm, &val) {
            Ok(d) => d,
            Err(_) => return Zval::Null,
        }
    } else {
        match super::bson_codec::php_to_bson(vm, &val) {
            Ok(d) => d,
            Err(_) => return Zval::Null,
        }
    };
    make_document(vm, doc.as_bytes().to_vec(), is_array)
}

fn doc_from_bson_impl(vm: &mut Vm, args: &mut CallArgs, is_array: bool) -> Zval {
    let raw = super::zstr_arg(vm, &arg(args, 0)).as_bytes().to_vec();
    if BsonDoc::from_bytes(&raw).is_none() {
        throw_unexpected_value(vm, "Could not convert BSON string to document");
        return Zval::Null;
    }
    make_document(vm, raw, is_array)
}

fn doc_from_json_impl(vm: &mut Vm, args: &mut CallArgs, is_array: bool) -> Zval {
    let json = super::zstr_arg(vm, &arg(args, 0));
    if !utf8_is_valid(json.as_bytes(), false) {
        throw_unexpected_value(vm, "JSON string is not valid UTF-8");
        return Zval::Null;
    }
    match BsonDoc::from_json(json.as_bytes()) {
        Ok(doc) => make_document(vm, doc.as_bytes().to_vec(), is_array),
        Err(e) => {
            throw_unexpected_value(vm, e.message_str());
            Zval::Null
        }
    }
}

pub(super) fn document_from_php(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    doc_from_php_impl(vm, args, false)
}
pub(super) fn document_from_bson(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    doc_from_bson_impl(vm, args, false)
}
pub(super) fn document_from_json(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    doc_from_json_impl(vm, args, false)
}

pub(super) fn packed_array_from_php(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    doc_from_php_impl(vm, args, true)
}
pub(super) fn packed_array_from_bson(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    doc_from_bson_impl(vm, args, true)
}
pub(super) fn packed_array_from_json(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    doc_from_json_impl(vm, args, true)
}

pub(super) fn doc_to_php(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((raw, is_array)) = this.native::<DocumentData, _>(|d| (d.raw.clone(), d.is_array))
    else {
        return Zval::Null;
    };
    let type_map = if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        Some(arg(args, 0))
    } else {
        None
    };
    let res = if is_array {
        super::bson_codec::bson_array_to_php(vm, &raw, type_map.as_ref())
    } else {
        super::bson_codec::bson_to_php(vm, &raw, type_map.as_ref())
    };
    res.unwrap_or(Zval::Null)
}

pub(super) fn doc_to_canonical_extjson(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<DocumentData, _>(|d| d.raw.clone()))
        .unwrap_or_default();
    match BsonDoc::from_bytes(&raw).and_then(|d| d.to_canonical_extjson()) {
        Some(s) => super::zstr_val(s),
        None => {
            throw_unexpected_value(
                vm,
                "Could not convert BSON document to Canonical Extended JSON",
            );
            Zval::Null
        }
    }
}

pub(super) fn doc_to_relaxed_extjson(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<DocumentData, _>(|d| d.raw.clone()))
        .unwrap_or_default();
    match BsonDoc::from_bytes(&raw).and_then(|d| d.to_relaxed_extjson()) {
        Some(s) => super::zstr_val(s),
        None => {
            throw_unexpected_value(
                vm,
                "Could not convert BSON document to Relaxed Extended JSON",
            );
            Zval::Null
        }
    }
}

pub(super) fn doc_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<DocumentData, _>(|d| d.raw.clone()))
        .unwrap_or_default();
    super::zstr_val(raw)
}

pub(super) fn doc_has(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Bool(false);
    };
    let Some(raw) = this.native::<DocumentData, _>(|d| d.raw.clone()) else {
        return Zval::Bool(false);
    };
    let key = super::zstr_arg(vm, &arg(args, 0));
    let Ok(cs) = super::ffi::cstr(key.as_bytes()) else {
        return Zval::Bool(false);
    };
    let found = BsonDoc::from_bytes(&raw)
        .and_then(|d| d.iter().map(|mut it| it.find(&cs)))
        .unwrap_or(false);
    Zval::Bool(found)
}

pub(super) fn doc_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some(raw) = this.native::<DocumentData, _>(|d| d.raw.clone()) else {
        return Zval::Null;
    };
    let key = super::zstr_arg(vm, &arg(args, 0));
    let Ok(cs) = super::ffi::cstr(key.as_bytes()) else {
        throw_invalid_arg(vm, "Key cannot contain null bytes");
        return Zval::Null;
    };
    let Some(doc) = BsonDoc::from_bytes(&raw) else {
        return Zval::Null;
    };
    let Some(mut iter) = doc.iter() else {
        return Zval::Null;
    };
    if !iter.find(&cs) {
        throw_unexpected_value(
            vm,
            format!(
                "Could not find key \"{}\" in BSON document",
                String::from_utf8_lossy(key.as_bytes())
            ),
        );
        return Zval::Null;
    }
    super::bson_codec::iter_value_to_php_bson(vm, &iter).unwrap_or(Zval::Null)
}

pub(super) fn doc_get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    let Some((raw, is_array)) = this.native::<DocumentData, _>(|d| (d.raw.clone(), d.is_array))
    else {
        return Zval::Null;
    };
    new_native_obj(
        vm,
        "MongoDB\\BSON\\Iterator",
        BsonIteratorData {
            raw,
            is_array,
            pos: RefCell::new(0),
            items: RefCell::new(None),
        },
    )
}

pub(super) fn doc_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<DocumentData, _>(|d| d.raw.clone()))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"data".as_slice().into()),
        super::zstr_val(base64::engine::general_purpose::STANDARD.encode(&raw)),
    );
    if let Some(val) = BsonDoc::from_bytes(&raw)
        .and_then(|d| super::bson_codec::bson_to_php(vm, d.as_bytes(), None).ok())
    {
        arr.set(Key::Str(b"value".as_slice().into()), val);
    }
    arr.into()
}

pub(super) fn doc_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let raw = vm
        .this_object()
        .and_then(|o| o.native::<DocumentData, _>(|d| d.raw.clone()))
        .unwrap_or_default();
    let mut arr = ZArray::new();
    arr.set(
        Key::Str(b"data".as_slice().into()),
        super::zstr_val(base64::engine::general_purpose::STANDARD.encode(&raw)),
    );
    arr.into()
}

pub(super) fn doc_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    if let Zval::Arr(arr) = arg(args, 0)
        && let Some(Zval::Str(b64)) = arr
            .get(&Key::Str(b"data".as_slice().into()))
            .map(|v| (*v).clone())
        && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes())
        && BsonDoc::from_bytes(&raw).is_some()
    {
        this.native::<DocumentData, _>(|d| {
            d.raw = raw;
        });
        return Zval::Null;
    }
    throw_invalid_arg(vm, "Could not unserialize BSON document");
    Zval::Null
}

pub(super) fn doc_offset_set(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    throw_logic(vm, "MongoDB\\BSON\\Document is immutable");
    Zval::Null
}

pub(super) fn doc_offset_unset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    throw_logic(vm, "MongoDB\\BSON\\Document is immutable");
    Zval::Null
}

/* ---------- BSON Iterator Methods ---------- */

fn ensure_iter_items(vm: &mut Vm, obj: &ZObj) {
    let needs = obj
        .native::<BsonIteratorData, _>(|d| d.items.borrow().is_none())
        .unwrap_or(false);
    if !needs {
        return;
    }
    let raw = obj
        .native::<BsonIteratorData, _>(|d| d.raw.clone())
        .unwrap_or_default();
    let mut items = Vec::new();
    if let Some(doc) = BsonDoc::from_bytes(&raw)
        && let Some(mut it) = doc.iter()
    {
        while it.advance() {
            let k = String::from_utf8_lossy(it.key()).into_owned();
            if let Ok(v) = super::bson_codec::iter_value_to_php_bson(vm, &it) {
                items.push((k, v));
            }
        }
    }
    obj.native::<BsonIteratorData, _>(|d| {
        *d.items.borrow_mut() = Some(items);
    });
}

pub(super) fn iter_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    ensure_iter_items(vm, &this);
    this.native::<BsonIteratorData, _>(|d| {
        *d.pos.borrow_mut() = 0;
    });
    Zval::Null
}

pub(super) fn iter_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Bool(false);
    };
    ensure_iter_items(vm, &this);
    let ok = this
        .native::<BsonIteratorData, _>(|d| {
            let pos = *d.pos.borrow();
            d.items.borrow().as_ref().is_some_and(|v| pos < v.len())
        })
        .unwrap_or(false);
    Zval::Bool(ok)
}

pub(super) fn iter_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    ensure_iter_items(vm, &this);
    this.native::<BsonIteratorData, _>(|d| {
        let pos = *d.pos.borrow();
        d.items
            .borrow()
            .as_ref()
            .and_then(|v| v.get(pos).map(|(_, val)| val.clone()))
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

pub(super) fn iter_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    ensure_iter_items(vm, &this);
    this.native::<BsonIteratorData, _>(|d| {
        let pos = *d.pos.borrow();
        if d.is_array {
            d.items
                .borrow()
                .as_ref()
                .and_then(|v| (pos < v.len()).then_some(Zval::Long(pos as i64)))
        } else {
            d.items
                .borrow()
                .as_ref()
                .and_then(|v| v.get(pos).map(|(k, _)| super::zstr_val(k.as_str())))
        }
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

pub(super) fn iter_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    ensure_iter_items(vm, &this);
    this.native::<BsonIteratorData, _>(|d| {
        *d.pos.borrow_mut() += 1;
    });
    Zval::Null
}
