//! Guarded array, object and string operations used by compiled PHP code.
//!
//! Every helper performs strict safety & semantic guards (packed flag, bounds,
//! `ClassId`, lazy/frozen/unset flags, scalar type tag, signed overflow) and
//! reports a failed guard on any mismatch so the VM seamlessly
//! falls back to the exact interpreter opcode.

#![forbid(unsafe_code)]

use crate::object::{ZObject, oflags};
use crate::zval::Zval;

const OBJ_UNSAFE_FLAGS: u32 =
    oflags::LAZY_UNINIT | oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::PROPS_FROZEN;

#[inline]
fn is_plain_overwritable(v: &Zval) -> bool {
    matches!(
        v,
        Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
    )
}

pub fn phprs_jit_interrupt_requested() -> u8 {
    u8::from(crate::builtins::pcntl::interrupt_requested() || crate::timer::jit_timeout_pending())
}

pub fn phprs_jit_lit_str_word(lit_idx: u32) -> i64 {
    super::string_owner::literal(lit_idx).unwrap_or(0)
}
pub fn phprs_jit_str_eq(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| (a == b) as u8).unwrap_or(2)
}
pub fn phprs_jit_str_cmp(a: i64, b: i64) -> i64 {
    super::string_owner::with_pair(a, b, |a, b| {
        crate::builtins::string::bin_ncmp(a, b, usize::MAX)
    })
    .unwrap_or(i64::MIN)
}
pub fn phprs_jit_str_starts_with(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| a.starts_with(b) as u8).unwrap_or(2)
}
pub fn phprs_jit_str_ends_with(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| a.ends_with(b) as u8).unwrap_or(2)
}
pub fn phprs_jit_str_contains(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| memchr::memmem::find(a, b).is_some() as u8)
        .unwrap_or(2)
}

// Arrays and keys resolve through independent execution-local safe scopes.
pub fn phprs_jit_assoc_isset(arr: i64, lit: u32, hash: u64) -> u8 {
    super::string_owner::with_literal(lit, |key| {
        super::array_owner::with(arr, |array| array.jit_assoc_isset(key, hash))
    })
    .flatten()
    .map(u8::from)
    .unwrap_or(2)
}
#[inline]
fn obj_slot_safe(obj: &ZObject, class_id: u32, slot: u32) -> bool {
    if obj.ce.id != class_id || (obj.flags.get() & OBJ_UNSAFE_FLAGS) != 0 {
        return false;
    }
    let Ok(sflags) = obj.slot_flags.try_borrow() else {
        return false;
    };
    sflags.get(slot as usize).copied().unwrap_or(0) == 0
}

pub fn phprs_jit_object_failed() -> u32 {
    super::object_owner::failed() as u32
}

fn obj_get<T: Default>(
    word: i64,
    class_id: u32,
    slot: u32,
    read: impl FnOnce(&Zval) -> Option<T>,
) -> T {
    let result = super::object_owner::with(word, |object| {
        if !obj_slot_safe(object, class_id, slot) {
            return None;
        }
        let props = object.props.try_borrow().ok()?;
        read(props.get(slot as usize)?)
    });
    if let Some(Some(value)) = result {
        return value;
    }
    super::object_owner::fail();
    T::default()
}

pub fn phprs_jit_obj_get_int(word: i64, class_id: u32, slot: u32) -> i64 {
    obj_get(word, class_id, slot, |value| match value {
        Zval::Long(n) => Some(*n),
        _ => None,
    })
}
pub fn phprs_jit_obj_get_float(word: i64, class_id: u32, slot: u32) -> f64 {
    obj_get(word, class_id, slot, |value| match value {
        Zval::Double(n) => Some(*n),
        _ => None,
    })
}
pub fn phprs_jit_obj_get_bool(word: i64, class_id: u32, slot: u32) -> u8 {
    obj_get(word, class_id, slot, |value| match value {
        Zval::Bool(n) => Some(u8::from(*n)),
        _ => None,
    })
}

fn obj_update(
    word: i64,
    class_id: u32,
    slot: u32,
    update: impl FnOnce(&mut Zval) -> Option<()>,
) -> u32 {
    let result = super::object_owner::with(word, |object| {
        if !obj_slot_safe(object, class_id, slot) {
            return None;
        }
        let mut props = object.props.try_borrow_mut().ok()?;
        update(props.get_mut(slot as usize)?)
    });
    u32::from(result.flatten().is_none())
}

fn obj_set(word: i64, class_id: u32, slot: u32, value: Zval) -> u32 {
    obj_update(word, class_id, slot, |cell| {
        if !is_plain_overwritable(cell) {
            return None;
        }
        *cell = value;
        Some(())
    })
}

pub fn phprs_jit_obj_set_int(word: i64, class_id: u32, slot: u32, val: i64) -> u32 {
    obj_set(word, class_id, slot, Zval::Long(val))
}
pub fn phprs_jit_obj_set_float(word: i64, class_id: u32, slot: u32, val: f64) -> u32 {
    obj_set(word, class_id, slot, Zval::Double(val))
}
pub fn phprs_jit_obj_set_bool(word: i64, class_id: u32, slot: u32, val: u8) -> u32 {
    obj_set(word, class_id, slot, Zval::Bool(val != 0))
}

/// Check overflow and type before changing the property so deopt can replay it.
#[cfg(test)]
pub fn phprs_jit_obj_add_int(word: i64, class_id: u32, slot: u32, delta: i64) -> u32 {
    obj_update(word, class_id, slot, |value| {
        let Zval::Long(current) = value else {
            return None;
        };
        *current = current.checked_add(delta)?;
        Some(())
    })
}

// ---- Checked execution-local mutable string words ----------------------------

pub fn phprs_jit_str_buf_word(id: u32) -> i64 {
    super::string_owner::buffer_word(id as usize).unwrap_or(0)
}
pub fn phprs_jit_str_length(word: i64) -> i64 {
    super::string_owner::with_bytes(word, |bytes| bytes.len() as i64).unwrap_or(-1)
}
pub fn phprs_jit_str_first(word: i64) -> i64 {
    super::string_owner::with_bytes(word, |bytes| {
        bytes.first().copied().map(i64::from).unwrap_or(0)
    })
    .unwrap_or(-1)
}
fn update_bytes(dst: i64, bytes: &[u8], reset: bool) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    super::string_owner::write_bytes(dst, bytes, reset).is_none() as u32
}
fn update_string(dst: i64, src: i64, reset: bool) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    super::string_owner::write_string(dst, src, reset).is_none() as u32
}
fn update_float(dst: i64, val: f64, reset: bool) -> u32 {
    if val.is_nan() || crate::mem::overflow_pending() {
        return 1;
    }
    let Some(precision) = super::string_owner::precision() else {
        return 1;
    };
    let formatted = crate::vm::fmt::format_double_prec(val, precision);
    update_bytes(dst, formatted.as_bytes(), reset)
}
pub fn phprs_jit_str_assign(dst: i64, src: i64) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    super::string_owner::assign(dst, src).is_none() as u32
}
pub fn phprs_jit_str_reset_str(dst: i64, src: i64) -> u32 {
    update_string(dst, src, true)
}
pub fn phprs_jit_str_append_str(dst: i64, src: i64) -> u32 {
    update_string(dst, src, false)
}
pub fn phprs_jit_str_reset_int(dst: i64, val: i64) -> u32 {
    update_bytes(dst, itoa::Buffer::new().format(val).as_bytes(), true)
}
pub fn phprs_jit_str_append_int(dst: i64, val: i64) -> u32 {
    update_bytes(dst, itoa::Buffer::new().format(val).as_bytes(), false)
}
pub fn phprs_jit_str_reset_float(dst: i64, val: f64) -> u32 {
    update_float(dst, val, true)
}
pub fn phprs_jit_str_append_float(dst: i64, val: f64) -> u32 {
    update_float(dst, val, false)
}
pub fn phprs_jit_str_reset_bool(dst: i64, val: u8) -> u32 {
    update_bytes(dst, if val != 0 { b"1" } else { b"" }, true)
}
pub fn phprs_jit_str_append_bool(dst: i64, val: u8) -> u32 {
    update_bytes(dst, if val != 0 { b"1" } else { b"" }, false)
}
