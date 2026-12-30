//! AAPCS64 parameter allocation, with Darwin's packed stack slots,
//! integer alignment and anonymous variadic arguments.
use super::{Cursor, Layout, Place, Registers, dispatch};
use crate::jit::{
    asm_arm64::{Assembler, Reg},
    memory,
};
use std::{arch::naked_asm, ffi::c_void, ptr::NonNull};

pub(super) const DEFAULT_ABI: i64 = 1;
const DARWIN: bool = cfg!(target_os = "macos");

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Void,
    Empty,
    General,
    Float { width: usize, lanes: usize },
}

pub(super) fn scalar(kind: u8) -> Class {
    match kind {
        0 => Class::Void,
        1 => Class::Float { width: 4, lanes: 1 },
        2 => Class::Float { width: 8, lanes: 1 },
        _ => Class::General,
    }
}

pub(super) fn record() -> Class {
    Class::Empty
}

pub(super) fn field(class: &mut Class, offset: usize, child: Layout) {
    *class = match (*class, child.class) {
        (Class::Empty, first) if offset == 0 => first,
        (Class::Float { width, lanes }, Class::Float { width: next, .. })
            if width == next && offset == width * lanes =>
        {
            Class::Float {
                width,
                lanes: lanes + 1,
            }
        }
        _ => Class::General,
    };
}

fn float_width(ty: Layout) -> Option<usize> {
    if let Class::Float { width, lanes } = ty.class
        && lanes <= 4
        && ty.size == width * lanes
    {
        return Some(width);
    }
    None
}

pub(super) fn result(
    ty: Layout,
    _: &mut Cursor,
    frame: &mut Registers,
    out: *mut u8,
) -> Option<Place> {
    if let Some(width) = float_width(ty) {
        Some(Place::consecutive(8, width))
    } else if ty.size <= 16 {
        Some(Place::consecutive(0, 8))
    } else {
        if !out.is_null() {
            frame.indirect = out;
        }
        None
    }
}

pub(super) fn argument(ty: Layout, cursor: &mut Cursor, anonymous: bool) -> (Place, bool) {
    if DARWIN && anonymous {
        // pass() has applied the C default argument promotions.
        return (cursor.spill(ty.size.next_multiple_of(8), 8), false);
    }
    if let Some(width) = float_width(ty) {
        let lanes = ty.size / width;
        if cursor.fp + lanes <= 8 {
            let first = cursor.fp;
            cursor.fp += lanes;
            return (Place::consecutive(8 + first, width), false);
        }
        cursor.fp = 8;
    } else {
        let indirect = ty.size > 16;
        let words = if indirect { 1 } else { ty.size.div_ceil(8) };
        if !DARWIN && ty.align == 16 && !indirect {
            cursor.gp = cursor.gp.next_multiple_of(2);
        }
        if cursor.gp + words <= 8 {
            let first = cursor.gp;
            cursor.gp += words;
            return (Place::consecutive(first, 8), indirect);
        }
        cursor.gp = 8;
        if indirect {
            return (cursor.spill(8, 8), true);
        }
    }
    let place = if DARWIN {
        cursor.spill(ty.size, ty.align)
    } else {
        cursor.spill(ty.size.next_multiple_of(8), ty.align.max(8))
    };
    (place, false)
}

// SAFETY: x19 holds the register image across the call. Keep a frame record
// and preserve x19, FP and LR. Push overflow arguments from high to low so
// even large argument lists touch every intervening stack page.
#[unsafe(naked)]
pub(super) unsafe extern "C" fn call(_: *mut c_void, _: &mut Registers, _: *const u8, _: usize) {
    naked_asm!(
        "stp x29, x30, [sp, #-32]!",
        "mov x29, sp",
        "str x19, [sp, #16]",
        "mov x19, x1",
        "mov x16, x0",
        "cbz x3, 3f",
        "add x2, x2, x3",
        "2:",
        "ldp x9, x10, [x2, #-16]!",
        "stp x9, x10, [sp, #-16]!",
        "subs x3, x3, #16",
        "b.ne 2b",
        "3:",
        "ldp x0, x1, [x19]",
        "ldp x2, x3, [x19, #16]",
        "ldp x4, x5, [x19, #32]",
        "ldp x6, x7, [x19, #48]",
        "ldp d0, d1, [x19, #64]",
        "ldp d2, d3, [x19, #80]",
        "ldp d4, d5, [x19, #96]",
        "ldp d6, d7, [x19, #112]",
        "ldr x8, [x19, #128]",
        "blr x16",
        "stp x0, x1, [x19]",
        "stp d0, d1, [x19, #64]",
        "stp d2, d3, [x19, #80]",
        "mov sp, x29",
        "ldr x19, [sp, #16]",
        "ldp x29, x30, [sp], #32",
        "ret",
    );
}

// SAFETY: the thunk sets x16 to the callback index and preserves all argument
// registers. x8 is the caller's indirect result buffer when required.
#[unsafe(naked)]
unsafe extern "C" fn entry() {
    naked_asm!(
        "bti c",
        "stp x29, x30, [sp, #-16]!",
        "mov x29, sp",
        "sub sp, sp, #144",
        "stp x0, x1, [sp]",
        "stp x2, x3, [sp, #16]",
        "stp x4, x5, [sp, #32]",
        "stp x6, x7, [sp, #48]",
        "stp d0, d1, [sp, #64]",
        "stp d2, d3, [sp, #80]",
        "stp d4, d5, [sp, #96]",
        "stp d6, d7, [sp, #112]",
        "stp x8, xzr, [sp, #128]",
        "mov x0, x16",
        "mov x1, sp",
        "add x2, x29, #16",
        "bl {dispatch}",
        "ldp x0, x1, [sp]",
        "ldp d0, d1, [sp, #64]",
        "ldp d2, d3, [sp, #80]",
        "add sp, sp, #144",
        "ldp x29, x30, [sp], #16",
        "ret",
        dispatch = sym dispatch,
    );
}

pub(super) fn thunk(index: usize) -> Option<NonNull<c_void>> {
    let mut asm = Assembler::new();
    asm.mov_imm64(Reg::X16, index as u64);
    asm.mov_imm64(Reg::X17, entry as *const () as u64);
    asm.br(Reg::X17);
    let mut code = 0xd503245fu32.to_le_bytes().to_vec(); // bti c
    code.extend(asm.finish()?);
    NonNull::new(memory::emit_code(&code)?.cast_mut().cast())
}
