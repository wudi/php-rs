//! PHP <-> BSON conversion, typeMap hydration, Serializable/Persistable, and Extended JSON.

use std::collections::{HashMap, HashSet};

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, Key, ZArray};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::arg;
use super::bson_types::{
    BinaryData, Decimal128Data, DocumentData, Int64Data, JavascriptData, MaxKeyData, MinKeyData,
    ObjectIdData, RegexData, TimestampData, UtcDateTimeData, make_binary, make_decimal128,
    make_document, make_javascript, make_maxkey, make_minkey, make_oid, make_regex, make_timestamp,
    make_utcdatetime,
};
use super::exceptions::{throw_invalid_arg, throw_unexpected_value};
use super::ffi::{
    BSON_TYPE_ARRAY, BSON_TYPE_BINARY, BSON_TYPE_BOOL, BSON_TYPE_CODE, BSON_TYPE_CODEWSCOPE,
    BSON_TYPE_DATE_TIME, BSON_TYPE_DECIMAL128, BSON_TYPE_DOCUMENT, BSON_TYPE_DOUBLE,
    BSON_TYPE_INT32, BSON_TYPE_INT64, BSON_TYPE_MAXKEY, BSON_TYPE_MINKEY, BSON_TYPE_NULL,
    BSON_TYPE_OID, BSON_TYPE_REGEX, BSON_TYPE_SYMBOL, BSON_TYPE_TIMESTAMP, BSON_TYPE_UNDEFINED,
    BSON_TYPE_UTF8, BsonDoc, BsonIter, cstr, utf8_is_valid,
};

/* ---------- TypeMap ---------- */

#[derive(Clone, Debug)]
pub(super) enum TargetType {
    Array,
    StdClass,
    Bson,
    Class(String),
}

#[derive(Clone, Debug)]
pub(super) struct TypeMap {
    pub(super) root: TargetType,
    pub(super) document: TargetType,
    pub(super) array: TargetType,
    pub(super) field_paths: HashMap<String, TargetType>,
}

impl Default for TypeMap {
    fn default() -> Self {
        Self {
            root: TargetType::StdClass,
            document: TargetType::StdClass,
            array: TargetType::Array,
            field_paths: HashMap::new(),
        }
    }
}

fn parse_target_type(vm: &mut Vm, name: &[u8]) -> Result<TargetType, ()> {
    if name.eq_ignore_ascii_case(b"array") {
        Ok(TargetType::Array)
    } else if name.eq_ignore_ascii_case(b"stdClass") || name.eq_ignore_ascii_case(b"object") {
        Ok(TargetType::StdClass)
    } else if name.eq_ignore_ascii_case(b"bson") {
        Ok(TargetType::Bson)
    } else {
        let Some(ce) = vm.find_class(name) else {
            throw_invalid_arg(
                vm,
                format!("Class {} does not exist", String::from_utf8_lossy(name)),
            );
            return Err(());
        };
        if !implements_interface(vm, &ce, b"mongodb\\bson\\unserializable") {
            throw_invalid_arg(
                vm,
                format!(
                    "Class {} does not implement MongoDB\\BSON\\Unserializable",
                    String::from_utf8_lossy(name)
                ),
            );
            return Err(());
        }
        Ok(TargetType::Class(
            String::from_utf8_lossy(ce.name.as_bytes()).into_owned(),
        ))
    }
}

pub(super) fn parse_type_map(vm: &mut Vm, val: Option<&Zval>) -> Result<TypeMap, ()> {
    let Some(val) = val else {
        return Ok(TypeMap::default());
    };
    if matches!(val, Zval::Null) {
        return Ok(TypeMap::default());
    }
    let Zval::Arr(arr) = val else {
        throw_invalid_arg(vm, "Expected typeMap to be an array");
        return Err(());
    };
    let mut tm = TypeMap::default();
    let entries: Vec<(Key, Zval)> = arr
        .iter()
        .map(|(k, v)| ((*k).clone(), (*v).clone()))
        .collect();
    for (k, v) in entries {
        let Key::Str(ks) = k else {
            continue;
        };
        match ks.as_bytes() {
            b"root" => {
                let s = super::zstr_arg(vm, &v);
                tm.root = parse_target_type(vm, s.as_bytes())?;
            }
            b"document" => {
                let s = super::zstr_arg(vm, &v);
                tm.document = parse_target_type(vm, s.as_bytes())?;
            }
            b"array" => {
                let s = super::zstr_arg(vm, &v);
                tm.array = parse_target_type(vm, s.as_bytes())?;
            }
            b"fieldPaths" => {
                let Zval::Arr(fpa) = v else {
                    throw_invalid_arg(vm, "Expected fieldPaths to be an array");
                    return Err(());
                };
                let fp_entries: Vec<(Key, Zval)> = fpa
                    .iter()
                    .map(|(fk, fv)| ((*fk).clone(), (*fv).clone()))
                    .collect();
                for (fk, fv) in fp_entries {
                    let path = match fk {
                        Key::Str(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
                        Key::Int(i) => i.to_string(),
                    };
                    let s = super::zstr_arg(vm, &fv);
                    let target = parse_target_type(vm, s.as_bytes())?;
                    tm.field_paths.insert(path, target);
                }
            }
            _ => {}
        }
    }
    Ok(tm)
}

fn implements_interface(
    vm: &mut Vm,
    ce: &std::rc::Rc<crate::class::ClassEntry>,
    iface_lc: &[u8],
) -> bool {
    let Some(iface) = vm.find_class(iface_lc) else {
        return false;
    };
    ce.instance_of(&iface)
}

/* ---------- PHP -> BSON ---------- */

fn is_packed_list(arr: &ZArray) -> bool {
    let mut expected: i64 = 0;
    for (k, _) in arr.iter() {
        match &*k {
            Key::Int(i) if *i == expected => expected += 1,
            _ => return false,
        }
    }
    true
}

pub(super) fn php_to_bson(vm: &mut Vm, val: &Zval) -> Result<BsonDoc, ()> {
    let mut seen = HashSet::new();
    encode_document(vm, val, &mut seen)
}

pub(super) fn php_array_to_bson(vm: &mut Vm, val: &Zval) -> Result<BsonDoc, ()> {
    let Zval::Arr(arr) = val else {
        throw_invalid_arg(vm, "Expected value to be a packed array");
        return Err(());
    };
    if !is_packed_list(arr) {
        throw_invalid_arg(vm, "Expected value to be a packed array");
        return Err(());
    }
    let mut seen = HashSet::new();
    encode_array(vm, val, &mut seen)
}

fn encode_document(vm: &mut Vm, val: &Zval, seen: &mut HashSet<usize>) -> Result<BsonDoc, ()> {
    match val {
        Zval::Arr(arr) => {
            let ptr_id = ArrayHandle::as_ptr(arr) as usize;
            if !seen.insert(ptr_id) {
                throw_unexpected_value(vm, "Detected recursion for array");
                return Err(());
            }
            let entries: Vec<(Key, Zval)> = arr
                .iter()
                .map(|(k, v)| ((*k).clone(), v.deref().clone()))
                .collect();
            let mut doc = BsonDoc::new();
            for (k, v) in entries {
                let key_bytes: Vec<u8> = match k {
                    Key::Int(i) => i.to_string().into_bytes(),
                    Key::Str(s) => s.as_bytes().to_vec(),
                };
                append_field(vm, &mut doc, &key_bytes, &v, seen)?;
            }
            seen.remove(&ptr_id);
            Ok(doc)
        }
        Zval::Obj(obj) => {
            if let Some((is_array, raw)) =
                obj.native::<DocumentData, _>(|d| (d.is_array, d.raw.clone()))
            {
                if is_array {
                    throw_unexpected_value(
                        vm,
                        "MongoDB\\BSON\\PackedArray cannot be serialized as a root document",
                    );
                    return Err(());
                }
                return BsonDoc::from_bytes(&raw).ok_or_else(|| {
                    throw_unexpected_value(vm, "Invalid BSON document data");
                });
            }
            let obj_id = obj.handle as usize;
            if !seen.insert(obj_id) {
                throw_unexpected_value(vm, "Detected recursion for object");
                return Err(());
            }
            let ce = obj.ce().clone();
            let is_persistable = implements_interface(vm, &ce, b"mongodb\\bson\\persistable");
            let is_serializable =
                is_persistable || implements_interface(vm, &ce, b"mongodb\\bson\\serializable");

            let result = if is_serializable {
                let Some(serialized) =
                    vm.call_method_by_name(&Zval::Obj(obj.clone()), b"bsonserialize", vec![])
                else {
                    seen.remove(&obj_id);
                    return Err(());
                };
                if !matches!(serialized, Zval::Arr(_) | Zval::Obj(_)) {
                    throw_unexpected_value(
                        vm,
                        format!(
                            "Expected {}::bsonSerialize() to return an array or stdClass",
                            String::from_utf8_lossy(ce.name.as_bytes())
                        ),
                    );
                    seen.remove(&obj_id);
                    return Err(());
                }
                let mut doc = encode_document(vm, &serialized, seen)?;
                if is_persistable {
                    doc.append_binary(b"__pclass", 0x80, ce.name.as_bytes());
                }
                Ok(doc)
            } else {
                encode_object_properties(vm, obj, seen)
            };
            seen.remove(&obj_id);
            result
        }
        _ => {
            throw_unexpected_value(vm, "Expected value to be an array or object");
            Err(())
        }
    }
}

fn encode_object_properties(
    vm: &mut Vm,
    obj: &ZObj,
    seen: &mut HashSet<usize>,
) -> Result<BsonDoc, ()> {
    let mut doc = BsonDoc::new();
    let ce = obj.ce().clone();
    // Declared public properties
    let prop_vals: Vec<(Vec<u8>, Zval)> = {
        let props = obj.props.borrow();
        let mut out = Vec::new();
        for decl in ce.props.values() {
            if decl.flags & crate::func::acc::PUBLIC == 0 {
                continue;
            }
            if let Some(val) = props.get(decl.slot as usize)
                && !val.is_undef()
            {
                out.push((decl.name.as_bytes().to_vec(), val.deref().clone()));
            }
        }
        out
    };
    for (k, v) in prop_vals {
        append_field(vm, &mut doc, &k, &v, seen)?;
    }
    // Dynamic properties
    let dyn_vals: Vec<(Vec<u8>, Zval)> = {
        let dyn_p = obj.dyn_props.borrow();
        let mut out = Vec::new();
        if let Some(arr) = dyn_p.as_ref() {
            for (k, v) in arr.iter() {
                let kb = match &*k {
                    Key::Int(i) => i.to_string().into_bytes(),
                    Key::Str(s) => s.as_bytes().to_vec(),
                };
                out.push((kb, v.deref().clone()));
            }
        }
        out
    };
    for (k, v) in dyn_vals {
        append_field(vm, &mut doc, &k, &v, seen)?;
    }
    Ok(doc)
}

fn encode_array(vm: &mut Vm, val: &Zval, seen: &mut HashSet<usize>) -> Result<BsonDoc, ()> {
    let Zval::Arr(arr) = val else {
        throw_unexpected_value(vm, "Expected array");
        return Err(());
    };
    let ptr_id = ArrayHandle::as_ptr(arr) as usize;
    if !seen.insert(ptr_id) {
        throw_unexpected_value(vm, "Detected recursion for array");
        return Err(());
    }
    let items: Vec<Zval> = arr.iter().map(|(_, v)| v.deref().clone()).collect();
    let mut doc = BsonDoc::new();
    for (idx, item) in items.iter().enumerate() {
        let key = idx.to_string();
        append_field(vm, &mut doc, key.as_bytes(), item, seen)?;
    }
    seen.remove(&ptr_id);
    Ok(doc)
}

fn append_field(
    vm: &mut Vm,
    doc: &mut BsonDoc,
    key: &[u8],
    val: &Zval,
    seen: &mut HashSet<usize>,
) -> Result<(), ()> {
    if key.contains(&0) {
        throw_unexpected_value(vm, "BSON keys cannot contain null bytes");
        return Err(());
    }
    if !utf8_is_valid(key, false) {
        throw_unexpected_value(vm, "BSON keys must be valid UTF-8");
        return Err(());
    }
    let val = val.deref();
    match &val {
        Zval::Null | Zval::Undef => {
            doc.append_null(key);
        }
        Zval::Bool(b) => {
            doc.append_bool(key, *b);
        }
        Zval::Long(i) => {
            if let Ok(i32v) = i32::try_from(*i) {
                doc.append_int32(key, i32v);
            } else {
                doc.append_int64(key, *i);
            }
        }
        Zval::Double(f) => {
            doc.append_double(key, *f);
        }
        Zval::Str(s) => {
            if !utf8_is_valid(s.as_bytes(), true) {
                throw_unexpected_value(vm, "Detected corrupt BSON data: invalid UTF-8 string");
                return Err(());
            }
            doc.append_utf8(key, s.as_bytes());
        }
        Zval::Arr(arr) => {
            if is_packed_list(arr) {
                let sub = encode_array(vm, &val, seen)?;
                doc.append_array(key, &sub);
            } else {
                let sub = encode_document(vm, &val, seen)?;
                doc.append_document(key, &sub);
            }
        }
        Zval::Obj(obj) => {
            if let Some(bytes) = obj.native::<ObjectIdData, _>(|d| d.bytes) {
                doc.append_oid(key, &bytes);
            } else if let Some(ms) = obj.native::<UtcDateTimeData, _>(|d| d.ms) {
                doc.append_date_time(key, ms);
            } else if let Some((h, l)) = obj.native::<Decimal128Data, _>(|d| (d.high, d.low)) {
                doc.append_decimal128(key, h, l);
            } else if let Some(v) = obj.native::<Int64Data, _>(|d| d.value) {
                doc.append_int64(key, v);
            } else if let Some((st, data)) =
                obj.native::<BinaryData, _>(|d| (d.subtype, d.data.clone()))
            {
                doc.append_binary(key, st, &data);
            } else if let Some((pat, flg)) =
                obj.native::<RegexData, _>(|d| (d.pattern.clone(), d.flags.clone()))
            {
                let pat = cstr(pat.as_bytes()).map_err(|e| throw_unexpected_value(vm, e))?;
                let flg = cstr(flg.as_bytes()).map_err(|e| throw_unexpected_value(vm, e))?;
                doc.append_regex(key, &pat, &flg);
            } else if let Some((ts, inc)) =
                obj.native::<TimestampData, _>(|d| (d.timestamp, d.increment))
            {
                doc.append_timestamp(key, ts, inc);
            } else if let Some((code_s, scope_opt)) =
                obj.native::<JavascriptData, _>(|d| (d.code.clone(), d.scope.clone()))
            {
                let code = cstr(code_s.as_bytes()).map_err(|e| throw_unexpected_value(vm, e))?;
                if let Some(scope_raw) = scope_opt {
                    let scope = BsonDoc::from_bytes(&scope_raw).ok_or_else(|| {
                        throw_unexpected_value(vm, "Invalid Javascript scope BSON");
                    })?;
                    doc.append_code_with_scope(key, &code, &scope);
                } else {
                    doc.append_code(key, &code);
                }
            } else if obj.native::<MinKeyData, _>(|_| ()).is_some() {
                doc.append_minkey(key);
            } else if obj.native::<MaxKeyData, _>(|_| ()).is_some() {
                doc.append_maxkey(key);
            } else if let Some((is_array, raw)) =
                obj.native::<DocumentData, _>(|d| (d.is_array, d.raw.clone()))
            {
                let sub = BsonDoc::from_bytes(&raw).ok_or_else(|| {
                    throw_unexpected_value(vm, "Invalid BSON document data");
                })?;
                if is_array {
                    doc.append_array(key, &sub);
                } else {
                    doc.append_document(key, &sub);
                }
            } else if obj.ce().is_enum() {
                // BackedEnum support in ext-mongodb 2.x
                if let Some(info) = obj.ce().props.get(&ZStr::from_slice(b"value")) {
                    let backing = obj.props.borrow()[info.slot as usize].clone();
                    append_field(vm, doc, key, &backing, seen)?;
                } else {
                    throw_unexpected_value(vm, "Pure enums cannot be serialized to BSON");
                    return Err(());
                }
            } else {
                let sub = encode_document(vm, &val, seen)?;
                doc.append_document(key, &sub);
            }
        }
        _ => {
            throw_unexpected_value(vm, "Cannot serialize unsupported PHP type to BSON");
            return Err(());
        }
    }
    Ok(())
}

/* ---------- BSON -> PHP ---------- */

pub(super) fn bson_to_php(
    vm: &mut Vm,
    raw: &[u8],
    type_map_val: Option<&Zval>,
) -> Result<Zval, ()> {
    let tm = parse_type_map(vm, type_map_val)?;
    decode_document(vm, raw, &tm, "", true)
}

pub(super) fn bson_array_to_php(
    vm: &mut Vm,
    raw: &[u8],
    type_map_val: Option<&Zval>,
) -> Result<Zval, ()> {
    let tm = parse_type_map(vm, type_map_val)?;
    decode_array(vm, raw, &tm, "")
}

pub(super) fn bson_to_php_with_tm(vm: &mut Vm, raw: &[u8], tm: &TypeMap) -> Result<Zval, ()> {
    decode_document(vm, raw, tm, "", true)
}

fn resolve_field_target<'a>(
    tm: &'a TypeMap,
    path: &str,
    default: &'a TargetType,
) -> &'a TargetType {
    if let Some(t) = tm.field_paths.get(path) {
        return t;
    }
    // Check wildcard `$` matching for array indices in path
    if !tm.field_paths.is_empty() && !path.is_empty() {
        let parts: Vec<&str> = path.split('.').collect();
        for (pattern, target) in &tm.field_paths {
            let pparts: Vec<&str> = pattern.split('.').collect();
            if pparts.len() == parts.len()
                && pparts
                    .iter()
                    .zip(parts.iter())
                    .all(|(p, a)| *p == "$" || *p == *a)
            {
                return target;
            }
        }
    }
    default
}

fn decode_document(
    vm: &mut Vm,
    raw: &[u8],
    tm: &TypeMap,
    path: &str,
    is_root: bool,
) -> Result<Zval, ()> {
    let default = if is_root { &tm.root } else { &tm.document };
    let target = if is_root {
        &tm.root
    } else {
        resolve_field_target(tm, path, default)
    };
    if matches!(target, TargetType::Bson) {
        return Ok(make_document(vm, raw.to_vec(), false));
    }
    let Some(doc) = BsonDoc::from_bytes(raw) else {
        throw_unexpected_value(vm, "Could not decode BSON document");
        return Err(());
    };
    let Some(mut iter) = doc.iter() else {
        throw_unexpected_value(vm, "Could not iterate BSON document");
        return Err(());
    };

    let mut pairs: Vec<(String, Zval)> = Vec::new();
    let mut pclass: Option<String> = None;

    while iter.advance() {
        let key_str = String::from_utf8_lossy(iter.key()).into_owned();
        if key_str == "__pclass" && iter.bson_type() == BSON_TYPE_BINARY {
            let (st, data) = iter.as_binary();
            if st == 0x80 {
                pclass = Some(String::from_utf8_lossy(data).into_owned());
            }
        }
        let child_path = if path.is_empty() {
            key_str.clone()
        } else {
            format!("{path}.{key_str}")
        };
        let val = decode_iter_value(vm, &iter, tm, &child_path)?;
        pairs.push((key_str, val));
    }

    // Check Persistable __pclass first if valid
    if let Some(cls_name) = pclass
        && let Some(ce) = vm.find_class(cls_name.as_bytes())
        && implements_interface(vm, &ce, b"mongodb\\bson\\persistable")
        && let Some(obj) = vm.instantiate(&ce)
    {
        let mut arr = ZArray::new();
        for (k, v) in pairs {
            arr.set(Key::Str(k.as_bytes().into()), v);
        }
        let _ = vm.call_method_by_name(
            &Zval::Obj(obj.clone()),
            b"bsonunserialize",
            vec![arr.into()],
        );
        if vm.exception.is_some() {
            return Err(());
        }
        return Ok(Zval::Obj(obj));
    }

    match target {
        TargetType::Array => {
            let mut arr = ZArray::new();
            for (k, v) in pairs {
                arr.set(Key::Str(k.as_bytes().into()), v);
            }
            Ok(arr.into())
        }
        TargetType::StdClass => {
            let obj = vm.new_stdclass();
            let mut dyn_arr = ZArray::new();
            for (k, v) in pairs {
                dyn_arr.set(Key::Str(k.as_bytes().into()), v);
            }
            *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(dyn_arr));
            Ok(Zval::Obj(obj))
        }
        TargetType::Class(cls_name) => {
            let Some(ce) = vm.find_class(cls_name.as_bytes()) else {
                throw_unexpected_value(vm, format!("Class {cls_name} does not exist"));
                return Err(());
            };
            let Some(obj) = vm.instantiate(&ce) else {
                return Err(());
            };
            let mut arr = ZArray::new();
            for (k, v) in pairs {
                arr.set(Key::Str(k.as_bytes().into()), v);
            }
            let _ = vm.call_method_by_name(
                &Zval::Obj(obj.clone()),
                b"bsonunserialize",
                vec![arr.into()],
            );
            if vm.exception.is_some() {
                return Err(());
            }
            Ok(Zval::Obj(obj))
        }
        TargetType::Bson => Ok(make_document(vm, raw.to_vec(), false)),
    }
}

pub(super) fn decode_array(vm: &mut Vm, raw: &[u8], tm: &TypeMap, path: &str) -> Result<Zval, ()> {
    let target = resolve_field_target(tm, path, &tm.array);
    if matches!(target, TargetType::Bson) {
        return Ok(make_document(vm, raw.to_vec(), true));
    }
    let Some(doc) = BsonDoc::from_bytes(raw) else {
        throw_unexpected_value(vm, "Could not decode BSON array");
        return Err(());
    };
    let Some(mut iter) = doc.iter() else {
        throw_unexpected_value(vm, "Could not iterate BSON array");
        return Err(());
    };
    let mut items = Vec::new();
    let mut idx = 0usize;
    while iter.advance() {
        let child_path = if path.is_empty() {
            idx.to_string()
        } else {
            format!("{path}.{idx}")
        };
        let val = decode_iter_value(vm, &iter, tm, &child_path)?;
        items.push(val);
        idx += 1;
    }
    match target {
        TargetType::Array => Ok(ZArray::from_list(items).into()),
        TargetType::StdClass => {
            let obj = vm.new_stdclass();
            let mut dyn_arr = ZArray::new();
            for (i, v) in items.into_iter().enumerate() {
                dyn_arr.set(Key::Str(i.to_string().as_bytes().into()), v);
            }
            *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(dyn_arr));
            Ok(Zval::Obj(obj))
        }
        TargetType::Class(cls_name) => {
            let Some(ce) = vm.find_class(cls_name.as_bytes()) else {
                throw_unexpected_value(vm, format!("Class {cls_name} does not exist"));
                return Err(());
            };
            let Some(obj) = vm.instantiate(&ce) else {
                return Err(());
            };
            let arr = ZArray::from_list(items);
            let _ = vm.call_method_by_name(
                &Zval::Obj(obj.clone()),
                b"bsonunserialize",
                vec![arr.into()],
            );
            if vm.exception.is_some() {
                return Err(());
            }
            Ok(Zval::Obj(obj))
        }
        TargetType::Bson => Ok(make_document(vm, raw.to_vec(), true)),
    }
}

fn decode_iter_value(
    vm: &mut Vm,
    iter: &BsonIter<'_>,
    tm: &TypeMap,
    path: &str,
) -> Result<Zval, ()> {
    match iter.bson_type() {
        BSON_TYPE_NULL | BSON_TYPE_UNDEFINED => Ok(Zval::Null),
        BSON_TYPE_BOOL => Ok(Zval::Bool(iter.as_bool())),
        BSON_TYPE_INT32 => Ok(Zval::Long(i64::from(iter.as_int32()))),
        BSON_TYPE_INT64 => Ok(Zval::Long(iter.as_int64())),
        BSON_TYPE_DOUBLE => Ok(Zval::Double(iter.as_double())),
        BSON_TYPE_UTF8 => Ok(super::zstr_val(iter.as_utf8())),
        BSON_TYPE_SYMBOL => Ok(super::zstr_val(iter.as_symbol())),
        BSON_TYPE_DOCUMENT => decode_document(vm, iter.as_document_bytes(), tm, path, false),
        BSON_TYPE_ARRAY => decode_array(vm, iter.as_array_bytes(), tm, path),
        BSON_TYPE_BINARY => {
            let (st, data) = iter.as_binary();
            Ok(make_binary(vm, data.to_vec(), st))
        }
        BSON_TYPE_OID => Ok(make_oid(vm, iter.as_oid())),
        BSON_TYPE_DATE_TIME => Ok(make_utcdatetime(vm, iter.as_date_time())),
        BSON_TYPE_DECIMAL128 => {
            let (h, l) = iter.as_decimal128().unwrap_or((0, 0));
            Ok(make_decimal128(vm, h, l))
        }
        BSON_TYPE_REGEX => {
            let (pat, opts) = iter.as_regex();
            Ok(make_regex(
                vm,
                String::from_utf8_lossy(pat).into_owned(),
                String::from_utf8_lossy(opts).into_owned(),
            ))
        }
        BSON_TYPE_TIMESTAMP => {
            let (ts, inc) = iter.as_timestamp();
            Ok(make_timestamp(vm, ts, inc))
        }
        BSON_TYPE_CODE => {
            let code = String::from_utf8_lossy(iter.as_code()).into_owned();
            Ok(make_javascript(vm, code, None))
        }
        BSON_TYPE_CODEWSCOPE => {
            let (code, scope) = iter.as_codewscope();
            Ok(make_javascript(
                vm,
                String::from_utf8_lossy(code).into_owned(),
                Some(scope.to_vec()),
            ))
        }
        BSON_TYPE_MINKEY => Ok(make_minkey(vm)),
        BSON_TYPE_MAXKEY => Ok(make_maxkey(vm)),
        _ => Ok(Zval::Null),
    }
}

/// Used by `MongoDB\BSON\Document::get()` / `MongoDB\BSON\Iterator::current()`:
/// nested documents/arrays are returned as `Document` / `PackedArray`.
pub(super) fn iter_value_to_php_bson(vm: &mut Vm, iter: &BsonIter<'_>) -> Result<Zval, ()> {
    let tm = TypeMap {
        root: TargetType::Bson,
        document: TargetType::Bson,
        array: TargetType::Bson,
        field_paths: HashMap::new(),
    };
    decode_iter_value(vm, iter, &tm, "")
}

/* ---------- Procedural Functions in MongoDB\BSON\* ---------- */

pub(super) fn fn_from_php(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let val = arg(args, 0);
    match php_to_bson(vm, &val) {
        Ok(doc) => super::zstr_val(doc.as_bytes()),
        Err(_) => Zval::Null,
    }
}

pub(super) fn fn_to_php(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let raw = super::zstr_arg(vm, &arg(args, 0));
    let tm = if super::has_arg(args, 1) {
        Some(arg(args, 1))
    } else {
        None
    };
    bson_to_php(vm, raw.as_bytes(), tm.as_ref()).unwrap_or(Zval::Null)
}

pub(super) fn fn_from_json(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let json = super::zstr_arg(vm, &arg(args, 0));
    if !utf8_is_valid(json.as_bytes(), false) {
        throw_unexpected_value(vm, "JSON string is not valid UTF-8");
        return Zval::Null;
    }
    match BsonDoc::from_json(json.as_bytes()) {
        Ok(doc) => super::zstr_val(doc.as_bytes()),
        Err(e) => {
            throw_unexpected_value(vm, e.message_str());
            Zval::Null
        }
    }
}

pub(super) fn fn_to_canonical_extjson(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let raw = super::zstr_arg(vm, &arg(args, 0));
    match BsonDoc::from_bytes(raw.as_bytes()).and_then(|d| d.to_canonical_extjson()) {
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

pub(super) fn fn_to_relaxed_extjson(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let raw = super::zstr_arg(vm, &arg(args, 0));
    match BsonDoc::from_bytes(raw.as_bytes()).and_then(|d| d.to_relaxed_extjson()) {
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
