//! MongoDB\Driver\Exception\* hierarchy and libmongoc error mapping.

use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::ffi::{BsonDoc, BsonError, phprs_classify_error};
use super::{arg, zstr_arg, zstr_val};

pub(super) const EX_RUNTIME: &str = "MongoDB\\Driver\\Exception\\RuntimeException";
pub(super) const EX_INVALID_ARGUMENT: &str = "MongoDB\\Driver\\Exception\\InvalidArgumentException";
pub(super) const EX_UNEXPECTED_VALUE: &str = "MongoDB\\Driver\\Exception\\UnexpectedValueException";
pub(super) const EX_LOGIC: &str = "MongoDB\\Driver\\Exception\\LogicException";
pub(super) const EX_CONNECTION: &str = "MongoDB\\Driver\\Exception\\ConnectionException";
pub(super) const EX_CONNECTION_TIMEOUT: &str =
    "MongoDB\\Driver\\Exception\\ConnectionTimeoutException";
pub(super) const EX_AUTHENTICATION: &str = "MongoDB\\Driver\\Exception\\AuthenticationException";
pub(super) const EX_SERVER: &str = "MongoDB\\Driver\\Exception\\ServerException";
pub(super) const EX_COMMAND: &str = "MongoDB\\Driver\\Exception\\CommandException";
pub(super) const EX_WRITE: &str = "MongoDB\\Driver\\Exception\\WriteException";
pub(super) const EX_BULK_WRITE: &str = "MongoDB\\Driver\\Exception\\BulkWriteException";
pub(super) const EX_EXECUTION_TIMEOUT: &str =
    "MongoDB\\Driver\\Exception\\ExecutionTimeoutException";

pub(super) fn throw_invalid_arg(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error(EX_INVALID_ARGUMENT, msg);
}

pub(super) fn throw_unexpected_value(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error(EX_UNEXPECTED_VALUE, msg);
}

pub(super) fn throw_runtime(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error(EX_RUNTIME, msg);
}

pub(super) fn throw_logic(vm: &mut Vm, msg: impl AsRef<str>) {
    vm.throw_error(EX_LOGIC, msg);
}

fn classify_error(err: &BsonError, has_reply: bool) -> &'static str {
    match unsafe { phprs_classify_error(err.domain, err.code, i32::from(has_reply)) } {
        1 => EX_EXECUTION_TIMEOUT,
        2 => EX_AUTHENTICATION,
        3 => EX_CONNECTION_TIMEOUT,
        4 => EX_CONNECTION,
        5 => EX_COMMAND,
        6 => EX_SERVER,
        7 => EX_WRITE,
        _ => EX_RUNTIME,
    }
}

fn extract_error_labels(reply: Option<&BsonDoc>) -> Option<Zval> {
    let reply = reply?;
    let mut iter = reply.iter()?;
    if !iter.find(c"errorLabels") {
        return None;
    }
    let arr_bytes = iter.as_array_bytes();
    let arr_doc = BsonDoc::from_bytes(arr_bytes)?;
    let mut aiter = arr_doc.iter()?;
    let mut labels = Vec::new();
    while aiter.advance() {
        if aiter.bson_type() == super::ffi::BSON_TYPE_UTF8 {
            labels.push(zstr_val(aiter.as_utf8()));
        }
    }
    Some(ZArray::from_list(labels).into())
}

pub(super) fn throw_mongoc_error(vm: &mut Vm, err: &BsonError, reply: Option<&BsonDoc>) {
    let class = classify_error(err, reply.is_some());
    let msg = err.message_str();
    let obj = vm.new_exception(class.as_bytes(), msg.as_bytes(), i64::from(err.code));
    if let Some(labels) = extract_error_labels(reply) {
        let _ = set_protected_prop(vm, &obj, b"errorLabels", labels);
    }
    if class == EX_COMMAND
        && let Some(rep) = reply
        && let Ok(doc_zval) = super::bson_codec::bson_to_php(vm, rep.as_bytes(), None)
    {
        let _ = set_protected_prop(vm, &obj, b"resultDocument", doc_zval);
    }
    vm.throw(obj);
}

pub(super) fn throw_bulk_write_error(
    vm: &mut Vm,
    err: &BsonError,
    write_result: Zval,
    reply: Option<&BsonDoc>,
) {
    let msg = err.message_str();
    let obj = vm.new_exception(
        EX_BULK_WRITE.as_bytes(),
        msg.as_bytes(),
        i64::from(err.code),
    );
    if let Some(labels) = extract_error_labels(reply) {
        let _ = set_protected_prop(vm, &obj, b"errorLabels", labels);
    }
    let _ = set_protected_prop(vm, &obj, b"writeResult", write_result);
    vm.throw(obj);
}

pub(super) fn set_protected_prop(
    vm: &mut Vm,
    obj: &crate::object::ZObj,
    name: &[u8],
    val: Zval,
) -> bool {
    let key = ZStr::from_slice(name);
    if let Some(info) = obj.ce().props.get(&key) {
        obj.props.borrow_mut()[info.slot as usize] = val;
        return true;
    }
    let _ = vm;
    false
}

pub(super) fn get_protected_prop(obj: &crate::object::ZObj, name: &[u8]) -> Option<Zval> {
    let key = ZStr::from_slice(name);
    let info = obj.ce().props.get(&key)?;
    let v = obj.props.borrow()[info.slot as usize].clone();
    if v.is_undef() { None } else { Some(v) }
}

pub(super) fn runtime_has_error_label(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Bool(false);
    };
    let label = zstr_arg(vm, &arg(args, 0));
    if let Some(Zval::Arr(arr)) = get_protected_prop(&this, b"errorLabels") {
        for (_, v) in arr.iter() {
            if let Zval::Str(s) = &*v
                && s.as_bytes() == label.as_bytes()
            {
                return Zval::Bool(true);
            }
        }
    }
    Zval::Bool(false)
}

pub(super) fn command_get_result_document(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    get_protected_prop(&this, b"resultDocument").unwrap_or_else(|| {
        let obj = vm.new_stdclass();
        Zval::Obj(obj)
    })
}

pub(super) fn write_get_write_result(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this_object() else {
        return Zval::Null;
    };
    get_protected_prop(&this, b"writeResult").unwrap_or(Zval::Null)
}
