//! System V AMD64. Each eightbyte of a supported record consumes either
//! an integer or an SSE register. If either bank is short, the entire
//! record is passed on the stack and later arguments can still use registers.
use super::{Cursor, Layout, Place, Registers, dispatch};
use crate::jit::{
    asm_x86_64::{Assembler, Reg},
    memory,
};
use std::{arch::naked_asm, ffi::c_void, ptr::NonNull};

pub(super) const DEFAULT_ABI: i64 = 2;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Bank {
    Empty,
    Sse,
    Integer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Void,
    Words([Bank; 2]),
    Memory,
}

pub(super) fn scalar(kind: u8) -> Class {
    match kind {
        0 => Class::Void,
        1 | 2 => Class::Words([Bank::Sse, Bank::Empty]),
        _ => Class::Words([Bank::Integer, Bank::Empty]),
    }
}

pub(super) fn record() -> Class {
    Class::Words([Bank::Empty; 2])
}

pub(super) fn field(class: &mut Class, offset: usize, child: Layout) {
    if !offset.is_multiple_of(child.align) || offset.saturating_add(child.size) > 16 {
        *class = Class::Memory;
        return;
    }
    let Class::Words([bank, _]) = child.class else {
        *class = Class::Memory;
        return;
    };
    if let Class::Words(words) = class {
        let slot = &mut words[offset / 8];
        *slot = (*slot).max(bank);
    }
}

fn registers(ty: Layout, cursor: &mut Cursor) -> Option<Place> {
    if ty.size > 16 || ty.class == Class::Memory {
        return None;
    }
    let mut indices = [0; 4];
    if let Class::Words(words) = ty.class {
        let (mut gp, mut fp) = (cursor.gp, cursor.fp);
        for (i, bank) in words.into_iter().take(ty.size.div_ceil(8)).enumerate() {
            if bank == Bank::Sse {
                indices[i] = 8 + fp;
                fp += 1;
            } else {
                indices[i] = gp;
                gp += 1;
            }
        }
        if gp > 6 || fp > 8 {
            return None;
        }
        cursor.gp = gp;
        cursor.fp = fp;
    }
    Some(Place::Registers(indices, 8))
}

pub(super) fn result(
    ty: Layout,
    cursor: &mut Cursor,
    frame: &mut Registers,
    out: *mut u8,
) -> Option<Place> {
    let place = registers(ty, &mut Cursor::default());
    if place.is_none() {
        // The hidden result pointer is the first integer argument. A callback
        // must also return that same address in rax (slot zero).
        cursor.gp = 1;
        if !out.is_null() {
            frame.slots[0] = out as u64;
        }
        frame.indirect = frame.slots[0] as *mut u8;
    }
    place
}

pub(super) fn argument(ty: Layout, cursor: &mut Cursor, _: bool) -> (Place, bool) {
    let place = registers(ty, cursor)
        .unwrap_or_else(|| cursor.spill(ty.size.next_multiple_of(8), ty.align.max(8)));
    (place, false)
}

// SAFETY: preserve rbp and r12 and align rsp to 16 before call. AL is the
// number of vector arguments required by SysV for variadic functions.
#[unsafe(naked)]
pub(super) unsafe extern "C" fn call(_: *mut c_void, _: &mut Registers, _: *const u8, _: usize) {
    naked_asm!(
        "push rbp",
        "mov rbp, rsp",
        "push r12",
        "sub rsp, 8",
        "mov r11, rdi",
        "mov r12, rsi",
        "test rcx, rcx",
        "jz 3f",
        "2:",
        "push qword ptr [rdx + rcx - 8]",
        "push qword ptr [rdx + rcx - 16]",
        "sub rcx, 16",
        "jnz 2b",
        "3:",
        "mov rdi, [r12]",
        "mov rsi, [r12 + 8]",
        "mov rdx, [r12 + 16]",
        "mov rcx, [r12 + 24]",
        "mov r8,  [r12 + 32]",
        "mov r9,  [r12 + 40]",
        "movq xmm0, [r12 + 64]",
        "movq xmm1, [r12 + 72]",
        "movq xmm2, [r12 + 80]",
        "movq xmm3, [r12 + 88]",
        "movq xmm4, [r12 + 96]",
        "movq xmm5, [r12 + 104]",
        "movq xmm6, [r12 + 112]",
        "movq xmm7, [r12 + 120]",
        "mov rax, [r12 + 136]",
        "call r11",
        "mov [r12], rax",
        "mov [r12 + 8], rdx",
        "movq [r12 + 64], xmm0",
        "movq [r12 + 72], xmm1",
        "lea rsp, [rbp - 8]",
        "pop r12",
        "pop rbp",
        "ret",
    );
}

// SAFETY: R10 carries the request's callback index. The first spilled
// argument follows the saved frame pointer and return address.
#[unsafe(naked)]
unsafe extern "C" fn entry() {
    naked_asm!(
        "endbr64",
        "push rbp",
        "mov rbp, rsp",
        "sub rsp, 144",
        "mov [rsp], rdi",
        "mov [rsp + 8], rsi",
        "mov [rsp + 16], rdx",
        "mov [rsp + 24], rcx",
        "mov [rsp + 32], r8",
        "mov [rsp + 40], r9",
        "mov qword ptr [rsp + 48], 0",
        "mov qword ptr [rsp + 56], 0",
        "movq [rsp + 64], xmm0",
        "movq [rsp + 72], xmm1",
        "movq [rsp + 80], xmm2",
        "movq [rsp + 88], xmm3",
        "movq [rsp + 96], xmm4",
        "movq [rsp + 104], xmm5",
        "movq [rsp + 112], xmm6",
        "movq [rsp + 120], xmm7",
        "mov qword ptr [rsp + 128], 0",
        "mov qword ptr [rsp + 136], 0",
        "mov rdi, r10",
        "mov rsi, rsp",
        "lea rdx, [rbp + 16]",
        "call {dispatch}",
        "mov rax, [rsp]",
        "mov rdx, [rsp + 8]",
        "movq xmm0, [rsp + 64]",
        "movq xmm1, [rsp + 72]",
        "leave",
        "ret",
        dispatch = sym dispatch,
    );
}

pub(super) fn thunk(index: usize) -> Option<NonNull<c_void>> {
    let mut asm = Assembler::new();
    asm.mov_imm64(Reg::R10, index as u64);
    asm.mov_imm64(Reg::R11, entry as *const () as u64);
    asm.br(Reg::R11);
    let mut code = vec![0xf3, 0x0f, 0x1e, 0xfa]; // endbr64
    code.extend(asm.finish()?);
    NonNull::new(memory::emit_code(&code)?.cast_mut().cast())
}
