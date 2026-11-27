//! PHP subclass callbacks for converters still using ICU.

use super::{icu, throw_failure};
use crate::array::ZArray;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};
use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::ptr;
use std::slice;

struct Context {
    vm: *mut c_void,
    object: ZObj,
}

thread_local! {
    static ACTIVE: Cell<*const Context> = const { Cell::new(ptr::null()) };
}

use crate::builtins::native_callback_context::Restore;

pub(in crate::builtins) fn park_callback() -> impl Drop {
    Restore::replace(&ACTIVE, ptr::null())
}

pub(super) fn scoped<R>(vm: &mut Vm, object: &ZObj, run: impl FnOnce() -> R) -> R {
    let context = Context {
        vm: std::ptr::from_mut(vm).cast(),
        object: object.clone(),
    };
    let _restore = Restore::replace(&ACTIVE, &context as *const Context);
    run()
}

pub(super) fn silent<R>(run: impl FnOnce() -> R) -> R {
    let _restore = park_callback();
    run()
}

#[repr(C)]
struct Args<S, T> {
    size: u16,
    flush: icu::UBool,
    converter: *mut icu::UConverter,
    source: *const S,
    source_limit: *const S,
    target: *mut T,
    target_limit: *const T,
    offsets: *mut i32,
}

pub(super) fn install(converter: *mut icu::UConverter) -> Result<(), i32> {
    let mut status = icu::U_ZERO_ERROR;
    unsafe {
        icu::ucnv_setToUCallBack(
            converter,
            to_unicode as *const () as usize,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut status,
        );
        icu::ucnv_setFromUCallBack(
            converter,
            from_unicode as *const () as usize,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut status,
        );
    }
    if icu::u_failure(status) {
        Err(status)
    } else {
        Ok(())
    }
}

unsafe fn input<'a, T>(source: *const T, len: usize) -> &'a [T] {
    if source.is_null() || len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(source, len) }
    }
}

fn invoke<T>(
    method: &[u8],
    reason: i32,
    source: Zval,
    units: Zval,
    status: &mut i32,
    append: impl FnOnce(&mut Vm, &ZObj, Zval) -> T,
) {
    let context = ACTIVE.get();
    if context.is_null() {
        return;
    }
    // The stack-owned context stays live for the synchronous ICU call.
    let context = unsafe { &*context };
    let vm = unsafe { &mut *context.vm.cast::<Vm<'_>>() };
    if vm.exception.is_some() || vm.bailout {
        return;
    }
    let error = ZRef::new(Zval::Long(i64::from(*status)));
    let args = vec![
        Zval::Long(reason.into()),
        source,
        units,
        Zval::Ref(error.clone()),
    ];
    if let Some(ret) = vm.call_method_by_name(&Zval::Obj(context.object.clone()), method, args) {
        append(vm, &context.object, ret);
    }
    if let Zval::Long(value) = error.get() {
        *status = value as i32;
    }
}

unsafe extern "C" fn to_unicode(
    _: *const c_void,
    args: *mut Args<c_char, u16>,
    units: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    if ACTIVE.get().is_null() {
        return;
    }
    let args = unsafe { &mut *args };
    let source_len = if args.source.is_null() || args.source_limit.is_null() {
        0
    } else {
        unsafe { args.source_limit.offset_from(args.source) }.max(0) as usize
    };
    let source = unsafe { input(args.source.cast::<u8>(), source_len) };
    let units = unsafe { input(units.cast::<u8>(), length.max(0) as usize) };
    invoke(
        b"toucallback",
        reason,
        Zval::Str(ZStr::from_slice(source)),
        Zval::Str(ZStr::from_slice(units)),
        unsafe { &mut *status },
        |vm, object, value| append_utf16(vm, object, args, &value, 0),
    );
}

unsafe extern "C" fn from_unicode(
    _: *const c_void,
    args: *mut Args<u16, c_char>,
    units: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    if ACTIVE.get().is_null() {
        return;
    }
    let args = unsafe { &mut *args };
    let units = unsafe { input(units, length.max(0) as usize) };
    let mut points = ZArray::with_capacity(units.len());
    for point in char::decode_utf16(units.iter().copied()) {
        points.push(Zval::Long(i64::from(
            point
                .map(u32::from)
                .unwrap_or_else(|error| u32::from(error.unpaired_surrogate())),
        )));
    }
    invoke(
        b"fromucallback",
        reason,
        Zval::arr(points),
        Zval::Long(point.into()),
        unsafe { &mut *status },
        |vm, object, value| append_bytes(vm, object, args, &value, 0),
    );
}

fn write<S, T: Copy>(vm: &mut Vm, object: &ZObj, args: &mut Args<S, T>, values: &[T]) -> bool {
    if values.is_empty() {
        return true;
    }
    let available = if args.target.is_null() || args.target_limit.is_null() {
        0
    } else {
        unsafe { args.target_limit.offset_from(args.target) }.max(0) as usize
    };
    if values.len() > available {
        throw_failure(
            vm,
            object,
            icu::U_BUFFER_OVERFLOW_ERROR,
            &format!(
                "Buffer overrun {} bytes needed, {available} available",
                values.len()
            ),
        );
        return false;
    }
    unsafe {
        ptr::copy_nonoverlapping(values.as_ptr(), args.target, values.len());
        args.target = args.target.add(values.len());
    }
    true
}

fn append_utf16(
    vm: &mut Vm,
    object: &ZObj,
    args: &mut Args<c_char, u16>,
    value: &Zval,
    depth: usize,
) {
    append_utf16_value(vm, object, args, value.deref(), depth);
}

fn append_utf16_value(
    vm: &mut Vm,
    object: &ZObj,
    args: &mut Args<c_char, u16>,
    value: Zval,
    depth: usize,
) {
    match value {
        Zval::Null => {}
        Zval::Long(point @ 0..=0xFFFF) => {
            write(vm, object, args, &[point as u16]);
        }
        Zval::Long(point @ 0x10000..=0x10FFFF) => {
            let point = point - 0x10000;
            write(
                vm,
                object,
                args,
                &[
                    (0xD800 | (point >> 10)) as u16,
                    (0xDC00 | (point & 0x3FF)) as u16,
                ],
            );
        }
        Zval::Long(point) => throw_failure(
            vm,
            object,
            icu::U_ILLEGAL_ARGUMENT_ERROR,
            &format!("Invalid codepoint U+{point:04x}"),
        ),
        Zval::Str(bytes) => {
            for chunk in bytes.as_bytes().utf8_chunks() {
                for ch in chunk.valid().chars() {
                    if !write(vm, object, args, &[ch as u16]) {
                        return;
                    }
                }
                if !chunk.invalid().is_empty() && !write(vm, object, args, &[0xFFFF]) {
                    return;
                }
            }
        }
        Zval::Arr(array) if depth < 128 => {
            for entry in array.entry_cursors() {
                let Some(value) = entry.query(|_, value| value.deref()) else {
                    continue;
                };
                append_utf16_value(vm, object, args, value, depth + 1);
            }
        }
        _ => throw_failure(
            vm,
            object,
            icu::U_ILLEGAL_ARGUMENT_ERROR,
            "toUCallback() specified illegal type for substitution character",
        ),
    }
}

fn append_bytes(
    vm: &mut Vm,
    object: &ZObj,
    args: &mut Args<u16, c_char>,
    value: &Zval,
    depth: usize,
) {
    append_bytes_value(vm, object, args, value.deref(), depth);
}

fn append_bytes_value(
    vm: &mut Vm,
    object: &ZObj,
    args: &mut Args<u16, c_char>,
    value: Zval,
    depth: usize,
) {
    match value {
        Zval::Null => {}
        Zval::Long(byte) => {
            write(vm, object, args, &[byte as c_char]);
        }
        Zval::Str(bytes) => {
            let bytes = unsafe { input(bytes.as_bytes().as_ptr().cast(), bytes.as_bytes().len()) };
            write(vm, object, args, bytes);
        }
        Zval::Arr(array) if depth < 128 => {
            for entry in array.entry_cursors() {
                let Some(value) = entry.query(|_, value| value.deref()) else {
                    continue;
                };
                append_bytes_value(vm, object, args, value, depth + 1);
            }
        }
        _ => throw_failure(
            vm,
            object,
            icu::U_ILLEGAL_ARGUMENT_ERROR,
            "fromUCallback() specified illegal type for substitution character",
        ),
    }
}
