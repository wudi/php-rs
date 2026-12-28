//! System V AMD64 macro-assembler for the php-rs native JIT.
//!
//! Resolve local branches in the byte buffer and link external targets
//! once the executable arena has selected the final code address.

#![allow(dead_code)]

use super::arch::Target;

/// x86_64 64-bit general-purpose registers (hardware encoding 0..=15).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum Reg {
    Rax = 0,
    Rcx = 1,
    Rdx = 2,
    Rbx = 3,
    Rsp = 4,
    Rbp = 5,
    Rsi = 6,
    Rdi = 7,
    R8 = 8,
    R9 = 9,
    R10 = 10,
    R11 = 11,
    R12 = 12,
    R13 = 13,
    R14 = 14,
    R15 = 15,
}

impl Reg {
    #[inline(always)]
    pub(crate) const fn code(self) -> u8 {
        self as u8
    }

    #[inline(always)]
    const fn low(self) -> u8 {
        (self as u8) & 7
    }

    #[inline(always)]
    const fn ext(self) -> u8 {
        ((self as u8) >> 3) & 1
    }
}

/// x86_64 SSE2 scalar double registers (`XMM0..XMM15`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum FReg {
    Xmm0 = 0,
    Xmm1 = 1,
    Xmm2 = 2,
    Xmm3 = 3,
    Xmm4 = 4,
    Xmm5 = 5,
    Xmm6 = 6,
    Xmm7 = 7,
    Xmm8 = 8,
    Xmm9 = 9,
    Xmm10 = 10,
    Xmm11 = 11,
    Xmm12 = 12,
    Xmm13 = 13,
    Xmm14 = 14,
    Xmm15 = 15,
}

impl FReg {
    #[inline(always)]
    const fn low(self) -> u8 {
        (self as u8) & 7
    }

    #[inline(always)]
    const fn ext(self) -> u8 {
        ((self as u8) >> 3) & 1
    }
}

/// x86_64 hardware condition codes (`cc` nibble for `Jcc` / `SETcc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Cond {
    Vs = 0x0, // OF == 1 (overflow)
    Vc = 0x1, // OF == 0 (no overflow)
    Lo = 0x2, // CF == 1 (unsigned <)
    Hs = 0x3, // CF == 0 (unsigned >=)
    Eq = 0x4, // ZF == 1
    Ne = 0x5, // ZF == 0
    Ls = 0x6, // CF == 1 || ZF == 1 (unsigned <=)
    Hi = 0x7, // CF == 0 && ZF == 0 (unsigned >)
    Mi = 0x8, // SF == 1
    Pl = 0x9, // SF == 0
    Lt = 0xc, // SF != OF (signed <)
    Ge = 0xd, // SF == OF (signed >=)
    Le = 0xe, // ZF == 1 || SF != OF (signed <=)
    Gt = 0xf, // ZF == 0 && SF == OF (signed >)
}

impl Cond {
    #[inline(always)]
    pub(crate) const fn invert(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Hs => Self::Lo,
            Self::Lo => Self::Hs,
            Self::Mi => Self::Pl,
            Self::Pl => Self::Mi,
            Self::Vs => Self::Vc,
            Self::Vc => Self::Vs,
            Self::Hi => Self::Ls,
            Self::Ls => Self::Hi,
            Self::Ge => Self::Lt,
            Self::Lt => Self::Ge,
            Self::Gt => Self::Le,
            Self::Le => Self::Gt,
        }
    }
}

/// Opaque branch target label resolved during `Assembler::finish`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Label(usize);

struct Fixup {
    /// Byte offset of the 4-byte `rel32` field to patch.
    pos: usize,
    label: usize,
}

/// External calls and jumps keep their five-byte encoding at every placement.
/// An out-of-range destination uses a shared RIP-relative indirect jump.
pub(crate) struct Code {
    bytes: Vec<u8>,
    calls: Vec<(usize, usize)>,
}

impl Code {
    pub(super) fn max_len(&self) -> usize {
        self.bytes.len() + self.calls.len() * 14
    }

    pub(super) fn link(mut self, base: usize) -> Option<Vec<u8>> {
        let mut veneers = std::collections::HashMap::new();
        for (pos, target) in self.calls {
            let next = base + pos + 4;
            let displacement = match i32::try_from(target.wrapping_sub(next) as isize) {
                Ok(direct) => direct,
                Err(_) => {
                    let offset = *veneers.entry(target).or_insert_with(|| {
                        let offset = self.bytes.len();
                        // JMP [RIP + 0] preserves the original return address.
                        self.bytes.extend_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
                        self.bytes.extend_from_slice(&target.to_le_bytes());
                        offset
                    });
                    i32::try_from(offset - (pos + 4)).ok()?
                }
            };
            self.bytes[pos..pos + 4].copy_from_slice(&displacement.to_le_bytes());
        }
        Some(self.bytes)
    }
}

/// Single-pass x86_64 byte-buffer assembler with `rel32` branch patching.
pub(crate) struct Assembler {
    #[cfg(feature = "jit-profile")]
    pub(super) profile: super::profile::Map,
    code: Vec<u8>,
    labels: Vec<Target>,
    calls: Vec<(usize, usize)>,
    pub(super) truth_stubs: Option<[usize; 2]>,
    fixups: Vec<Fixup>,
    failed: bool,
}

impl Assembler {
    #[cfg(feature = "jit-profile")]
    pub(super) fn byte_offset(&self) -> usize {
        std::mem::size_of_val(self.code.as_slice())
    }

    pub(crate) fn new() -> Self {
        Self {
            #[cfg(feature = "jit-profile")]
            profile: super::profile::Map::default(),
            code: Vec::with_capacity(512),
            labels: Vec::with_capacity(32),
            calls: Vec::new(),
            truth_stubs: None,
            fixups: Vec::with_capacity(32),
            failed: false,
        }
    }

    #[inline(always)]
    fn b1(&mut self, byte: u8) {
        self.code.push(byte);
    }

    #[inline(always)]
    fn emit_u32(&mut self, v: u32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    #[inline(always)]
    fn emit_u64(&mut self, v: u64) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    /// Emit a REX prefix (`0x40 | W<<3 | R<<2 | X<<1 | B`) when non-zero or forced.
    #[inline(always)]
    fn rex(&mut self, w: bool, r: u8, x: u8, b: u8, force: bool) {
        let bits = (u8::from(w) << 3) | ((r & 1) << 2) | ((x & 1) << 1) | (b & 1);
        if bits != 0 || force {
            self.b1(0x40 | bits);
        }
    }

    #[inline(always)]
    fn modrm(&mut self, md: u8, reg: u8, rm: u8) {
        self.b1(((md & 3) << 6) | ((reg & 7) << 3) | (rm & 7));
    }

    #[inline(always)]
    fn sib(&mut self, scale: u8, index: u8, base: u8) {
        self.b1(((scale & 3) << 6) | ((index & 7) << 3) | (base & 7));
    }

    /// Emit ModR/M (+ optional SIB + disp8/disp32) for `[base + disp]`.
    fn emit_mem(&mut self, reg_low: u8, base: Reg, disp: i32) {
        let b_low = base.low();
        let needs_sib = b_low == 4; // RSP or R12
        if disp == 0 && b_low != 5 {
            self.modrm(0, reg_low, b_low);
            if needs_sib {
                self.sib(0, 4, 4);
            }
        } else if (-128..=127).contains(&disp) {
            self.modrm(1, reg_low, b_low);
            if needs_sib {
                self.sib(0, 4, 4);
            }
            self.b1(disp as i8 as u8);
        } else {
            self.modrm(2, reg_low, b_low);
            if needs_sib {
                self.sib(0, 4, 4);
            }
            self.emit_u32(disp as u32);
        }
    }

    /// Emit ModR/M + SIB for `[base + index * (1 << scale)]` (`index != Rsp`).
    fn emit_sib_mem(&mut self, reg_low: u8, base: Reg, index: Reg, scale: u8) {
        debug_assert!(index != Reg::Rsp, "RSP cannot be an x86_64 SIB index");
        let b_low = base.low();
        if b_low == 5 {
            // RBP / R13 base requires disp8=0 with mod=01.
            self.modrm(1, reg_low, 4);
            self.sib(scale, index.low(), b_low);
            self.b1(0);
        } else {
            self.modrm(0, reg_low, 4);
            self.sib(scale, index.low(), b_low);
        }
    }

    pub(crate) fn label(&mut self) -> Label {
        let id = self.labels.len();
        self.labels.push(Target::Unbound);
        Label(id)
    }

    pub(crate) fn bind(&mut self, label: Label) {
        debug_assert!(matches!(self.labels[label.0], Target::Unbound));
        self.labels[label.0] = Target::Local(self.code.len());
    }

    pub(super) fn call_label(&mut self, addr: usize) -> Label {
        let id = self.labels.len();
        self.labels.push(Target::Call(addr));
        Label(id)
    }

    /// Resolve local branches before placing the code in the arena.
    pub(crate) fn finish(self) -> Option<Code> {
        self.finish_with_labels(&[]).map(|(code, _)| code)
    }

    /// Resolve all `rel32` branch fixups and return the byte offset of each requested `Label`.
    pub(crate) fn finish_with_labels(mut self, labels: &[Label]) -> Option<(Code, Vec<u32>)> {
        if self.failed {
            return None;
        }
        let mut offsets = Vec::with_capacity(labels.len());
        for l in labels {
            let Target::Local(pos) = self.labels[l.0] else {
                return None;
            };
            offsets.push(pos as u32);
        }
        for fix in &self.fixups {
            let Target::Local(target) = self.labels[fix.label] else {
                return None;
            };
            let next_rip = fix.pos + 4;
            let diff = target as isize - next_rip as isize;
            if diff < i32::MIN as isize || diff > i32::MAX as isize {
                return None;
            }
            let bytes = (diff as i32).to_le_bytes();
            self.code[fix.pos..fix.pos + 4].copy_from_slice(&bytes);
        }
        Some((
            Code {
                bytes: self.code,
                calls: self.calls,
            },
            offsets,
        ))
    }

    fn push_rel32(&mut self, label: Label) {
        let pos = self.code.len();
        self.emit_u32(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
        });
    }

    // ---- Stack Push/Pop ----------------------------------------------------

    fn push(&mut self, reg: Reg) {
        self.rex(false, 0, 0, reg.ext(), false);
        self.b1(0x50 + reg.low());
    }

    fn pop(&mut self, reg: Reg) {
        self.rex(false, 0, 0, reg.ext(), false);
        self.b1(0x58 + reg.low());
    }

    fn xchg_64(&mut self, a: Reg, b: Reg) {
        if a != b {
            self.rex(true, a.ext(), 0, b.ext(), false);
            self.b1(0x87);
            self.modrm(3, a.low(), b.low());
        }
    }

    // ---- Branches & Calls --------------------------------------------------

    pub(crate) fn b(&mut self, label: Label) {
        self.b1(0xE9);
        self.push_rel32(label);
    }

    pub(crate) fn bl(&mut self, label: Label) {
        if let Target::Call(addr) = self.labels[label.0] {
            self.call_abs(Reg::R11, addr);
            return;
        }
        self.b1(0xE8);
        self.push_rel32(label);
    }

    pub(crate) fn b_cond(&mut self, cond: Cond, label: Label) {
        self.b1(0x0F);
        self.b1(0x80 | (cond as u8));
        self.push_rel32(label);
    }

    pub(crate) fn cbz(&mut self, reg: Reg, label: Label) {
        // `test reg, reg; jz label`
        self.rex(true, reg.ext(), 0, reg.ext(), false);
        self.b1(0x85);
        self.modrm(3, reg.low(), reg.low());
        self.b_cond(Cond::Eq, label);
    }

    pub(crate) fn cbnz(&mut self, reg: Reg, label: Label) {
        // `test reg, reg; jnz label`
        self.rex(true, reg.ext(), 0, reg.ext(), false);
        self.b1(0x85);
        self.modrm(3, reg.low(), reg.low());
        self.b_cond(Cond::Ne, label);
    }

    pub(crate) fn cbz_w(&mut self, reg: Reg, label: Label) {
        self.rex(false, reg.ext(), 0, reg.ext(), false);
        self.b1(0x85);
        self.modrm(3, reg.low(), reg.low());
        self.b_cond(Cond::Eq, label);
    }

    pub(crate) fn cbnz_w(&mut self, reg: Reg, label: Label) {
        self.rex(false, reg.ext(), 0, reg.ext(), false);
        self.b1(0x85);
        self.modrm(3, reg.low(), reg.low());
        self.b_cond(Cond::Ne, label);
    }

    pub(crate) fn tbz(&mut self, reg: Reg, bit: u8, label: Label) {
        debug_assert!(bit < 64);
        // `bt r64, imm8` sets CF = bit; `jnc` (Cond::Hs) jumps when CF == 0.
        self.rex(true, 0, 0, reg.ext(), false);
        self.b1(0x0F);
        self.b1(0xBA);
        self.modrm(3, 4, reg.low());
        self.b1(bit);
        self.b_cond(Cond::Hs, label);
    }

    pub(crate) fn tbnz(&mut self, reg: Reg, bit: u8, label: Label) {
        debug_assert!(bit < 64);
        // `bt r64, imm8` sets CF = bit; `jc` (Cond::Lo) jumps when CF == 1.
        self.rex(true, 0, 0, reg.ext(), false);
        self.b1(0x0F);
        self.b1(0xBA);
        self.modrm(3, 4, reg.low());
        self.b1(bit);
        self.b_cond(Cond::Lo, label);
    }

    pub(crate) fn blr(&mut self, reg: Reg) {
        // `call r64`
        self.rex(false, 0, 0, reg.ext(), false);
        self.b1(0xFF);
        self.modrm(3, 2, reg.low());
    }

    pub(crate) fn br(&mut self, reg: Reg) {
        // `jmp r64`
        self.rex(false, 0, 0, reg.ext(), false);
        self.b1(0xFF);
        self.modrm(3, 4, reg.low());
    }

    pub(crate) fn ret(&mut self) {
        self.b1(0xC3);
    }

    pub(crate) fn call_abs(&mut self, tmp: Reg, addr: usize) {
        if tmp == Reg::R11 {
            self.b1(0xe8);
            self.calls.push((self.code.len(), addr));
            self.emit_u32(0);
        } else {
            self.mov_imm64(tmp, addr as u64);
            self.blr(tmp);
        }
    }

    pub(super) fn tail_call_abs(&mut self, addr: usize) {
        self.b1(0xe9);
        self.calls.push((self.code.len(), addr));
        self.emit_u32(0);
    }

    /// CALL already saved RIP. Reserve another 24 bytes for the saved
    /// register and scratch at SP+16, aligning SP for nested calls.
    pub(super) fn enter_stub(&mut self, saved: Reg) {
        self.sub_imm(Reg::Rsp, Reg::Rsp, 24);
        self.str(saved, Reg::Rsp, 0);
    }

    pub(super) fn leave_stub(&mut self, saved: Reg) {
        self.ldr(saved, Reg::Rsp, 0);
        self.add_imm(Reg::Rsp, Reg::Rsp, 24);
        self.ret();
    }

    pub(super) fn call_from_stub(&mut self, addr: usize, _link_slot: u32) {
        self.sub_imm(Reg::Rsp, Reg::Rsp, 8);
        self.call_abs(Reg::R11, addr);
        self.add_imm(Reg::Rsp, Reg::Rsp, 8);
    }

    pub(super) fn store_operand(&mut self, tmp: Reg, word: u64) -> Reg {
        self.mov_imm64(tmp, word);
        tmp
    }

    // ---- Moves & Immediates ------------------------------------------------

    pub(crate) fn mov(&mut self, rd: Reg, rm: Reg) {
        if rd != rm {
            // `mov r/m64, r64`
            self.rex(true, rm.ext(), 0, rd.ext(), false);
            self.b1(0x89);
            self.modrm(3, rm.low(), rd.low());
        }
    }

    pub(crate) fn movz(&mut self, rd: Reg, imm16: u16, shift: u8) {
        self.mov_imm64(rd, (imm16 as u64) << shift);
    }

    pub(crate) fn mov_imm64(&mut self, rd: Reg, val: u64) {
        if val == 0 {
            // `xor r32, r32` (zero-extends to 64 bits, breaks dependency chain).
            self.rex(false, rd.ext(), 0, rd.ext(), false);
            self.b1(0x31);
            self.modrm(3, rd.low(), rd.low());
        } else if val <= u32::MAX as u64 {
            // `mov r32, imm32` (zero-extends to 64 bits).
            self.rex(false, 0, 0, rd.ext(), false);
            self.b1(0xB8 + rd.low());
            self.emit_u32(val as u32);
        } else if (val as i64) >= i32::MIN as i64 && (val as i64) <= i32::MAX as i64 {
            // `mov r/m64, sign_ext_imm32`
            self.rex(true, 0, 0, rd.ext(), false);
            self.b1(0xC7);
            self.modrm(3, 0, rd.low());
            self.emit_u32(val as i32 as u32);
        } else {
            // `movabs r64, imm64`
            self.rex(true, 0, 0, rd.ext(), false);
            self.b1(0xB8 + rd.low());
            self.emit_u64(val);
        }
    }

    // ---- Integer ALU -------------------------------------------------------

    fn emit_alu_rr(&mut self, opcode: u8, rd: Reg, rn: Reg, rm: Reg, commutative: bool) {
        if rd == rn {
            self.rex(true, rm.ext(), 0, rd.ext(), false);
            self.b1(opcode);
            self.modrm(3, rm.low(), rd.low());
        } else if commutative && rd == rm {
            self.rex(true, rn.ext(), 0, rd.ext(), false);
            self.b1(opcode);
            self.modrm(3, rn.low(), rd.low());
        } else {
            debug_assert!(rd != rm, "non-commutative ALU op with rd == rm && rd != rn");
            self.mov(rd, rn);
            self.rex(true, rm.ext(), 0, rd.ext(), false);
            self.b1(opcode);
            self.modrm(3, rm.low(), rd.low());
        }
    }

    fn emit_alu_imm(&mut self, ext_op: u8, rd: Reg, imm: i32) {
        self.rex(true, 0, 0, rd.ext(), false);
        if (-128..=127).contains(&imm) {
            self.b1(0x83);
            self.modrm(3, ext_op, rd.low());
            self.b1(imm as i8 as u8);
        } else {
            self.b1(0x81);
            self.modrm(3, ext_op, rd.low());
            self.emit_u32(imm as u32);
        }
    }

    pub(crate) fn add(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x01, rd, rn, rm, true);
    }

    pub(crate) fn adds(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x01, rd, rn, rm, true);
    }

    pub(crate) fn sub(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x29, rd, rn, rm, false);
    }

    pub(crate) fn subs(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x29, rd, rn, rm, false);
    }

    /// `rd = rn + (rm << shift)` without clobbering the index register.
    pub(crate) fn add_lsl(&mut self, rd: Reg, rn: Reg, rm: Reg, shift: u8) {
        debug_assert!(rm != Reg::Rsp);
        match shift {
            0..=3 => {
                // `lea rd, [rn + rm * (1 << shift)]`
                self.rex(true, rd.ext(), rm.ext(), rn.ext(), false);
                self.b1(0x8D);
                self.emit_sib_mem(rd.low(), rn, rm, shift);
            }
            4 => {
                // `lea rd, [rn + rm * 8]; lea rd, [rd + rm * 8]` == `rn + rm * 16`!
                // Note: if `rd == rm`, would clobber `rm`, which never occurs in callers.
                debug_assert!(rd != rm);
                self.rex(true, rd.ext(), rm.ext(), rn.ext(), false);
                self.b1(0x8D);
                self.emit_sib_mem(rd.low(), rn, rm, 3);
                self.rex(true, rd.ext(), rm.ext(), rd.ext(), false);
                self.b1(0x8D);
                self.emit_sib_mem(rd.low(), rd, rm, 3);
            }
            5 if rd != rn && rd != rm => {
                // The 32-byte hash bucket stride exceeds the native SIB scale.
                self.lsl_imm(rd, rm, 5);
                self.add(rd, rd, rn);
            }
            _ => {
                self.failed = true;
            }
        }
    }

    pub(crate) fn negs(&mut self, rd: Reg, rm: Reg) {
        self.mov(rd, rm);
        self.rex(true, 0, 0, rd.ext(), false);
        self.b1(0xF7);
        self.modrm(3, 3, rd.low());
    }

    pub(crate) fn add_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        if rd == rn {
            if imm12 != 0 {
                self.emit_alu_imm(0, rd, imm12 as i32);
            }
        } else {
            // `lea rd, [rn + imm12]` (does not touch flags, works with RSP).
            self.rex(true, rd.ext(), 0, rn.ext(), false);
            self.b1(0x8D);
            self.emit_mem(rd.low(), rn, imm12 as i32);
        }
    }

    pub(crate) fn adds_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        self.mov(rd, rn);
        self.emit_alu_imm(0, rd, imm12 as i32);
    }

    pub(crate) fn sub_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        if rd == rn {
            if imm12 != 0 {
                self.emit_alu_imm(5, rd, imm12 as i32);
            }
        } else {
            self.rex(true, rd.ext(), 0, rn.ext(), false);
            self.b1(0x8D);
            self.emit_mem(rd.low(), rn, -(imm12 as i32));
        }
    }

    pub(crate) fn subs_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        self.mov(rd, rn);
        self.emit_alu_imm(5, rd, imm12 as i32);
    }

    pub(crate) fn cmp(&mut self, rn: Reg, rm: Reg) {
        // `cmp r/m64, r64` computes `rn - rm`.
        self.rex(true, rm.ext(), 0, rn.ext(), false);
        self.b1(0x39);
        self.modrm(3, rm.low(), rn.low());
    }

    pub(crate) fn cmp_imm(&mut self, rn: Reg, imm12: u16) {
        self.emit_alu_imm(7, rn, imm12 as i32);
    }

    pub(crate) fn cmp_w_imm(&mut self, rn: Reg, imm12: u16) {
        self.cmp_u32(rn, imm12.into(), Reg::R11);
    }

    pub(super) fn cmp_u32(&mut self, rn: Reg, value: u32, _scratch: Reg) {
        self.rex(false, 0, 0, rn.ext(), false);
        if i8::try_from(value as i32).is_ok() {
            self.b1(0x83);
            self.modrm(3, 7, rn.low());
            self.b1(value as u8);
        } else {
            self.b1(0x81);
            self.modrm(3, 7, rn.low());
            self.emit_u32(value);
        }
    }

    pub(super) fn branch_tag_except(
        &mut self,
        tag: Reg,
        limit: u16,
        excluded: u32,
        inside: bool,
        target: Label,
    ) {
        self.cmp_w_imm(tag, excluded as u16);
        if inside {
            let skip = self.label();
            self.b_cond(Cond::Eq, skip);
            self.cmp_w_imm(tag, limit);
            self.b_cond(Cond::Lo, target);
            self.bind(skip);
        } else {
            self.b_cond(Cond::Eq, target);
            self.cmp_w_imm(tag, limit);
            self.b_cond(Cond::Hs, target);
        }
    }

    /// Compare ARG4 bytes at ARG2 and ARG3. SysV requires DF clear.
    /// REPE CMPSB preserves the initial Z flag for a zero-length span.
    pub(super) fn cmp_bytes(&mut self) {
        self.mov(Reg::Rsi, Reg::Rdx);
        self.mov(Reg::Rdi, Reg::Rcx);
        self.mov(Reg::Rcx, Reg::R8);
        self.cmp_imm(Reg::Rcx, 0);
        self.b1(0xf3);
        self.b1(0xa6);
    }

    pub(crate) fn cmp_w(&mut self, rn: Reg, rm: Reg) {
        self.rex(false, rm.ext(), 0, rn.ext(), false);
        self.b1(0x39);
        self.modrm(3, rm.low(), rn.low());
    }

    fn setcc_byte(&mut self, rd: Reg, cc: u8) {
        // Force REX for `RSP..RDI` (4..7) so we address low byte (`SPL..DIL`), not `AH..BH`!
        self.rex(false, 0, 0, rd.ext(), rd.code() >= 4);
        self.b1(0x0F);
        self.b1(0x90 | cc);
        self.modrm(3, 0, rd.low());
    }

    /// Zero-extend the low byte with MOVZX r32, r/m8.
    pub(crate) fn uxtb(&mut self, rd: Reg, rm: Reg) {
        self.rex(false, rd.ext(), 0, rm.ext(), rm.code() >= 4);
        self.b1(0x0F);
        self.b1(0xB6);
        self.modrm(3, rd.low(), rm.low());
    }

    pub(crate) fn cset(&mut self, rd: Reg, cond: Cond) {
        self.setcc_byte(rd, cond as u8);
        self.uxtb(rd, rd);
    }

    pub(super) fn and_immediate(&mut self, rd: Reg, rn: Reg, mask: u64) -> bool {
        if mask == u64::from(u32::MAX) {
            // A 32-bit MOV zero-extends even when the registers alias.
            self.rex(false, rn.ext(), 0, rd.ext(), false);
            self.b1(0x89);
            self.modrm(3, rn.low(), rd.low());
        } else if let Ok(imm) = i32::try_from(mask as i64) {
            self.mov(rd, rn);
            self.emit_alu_imm(4, rd, imm);
        } else {
            return false;
        }
        true
    }

    pub(crate) fn and(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x21, rd, rn, rm, true);
    }

    pub(crate) fn orr(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x09, rd, rn, rm, true);
    }

    pub(crate) fn eor(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_alu_rr(0x31, rd, rn, rm, true);
    }

    pub(crate) fn mvn(&mut self, rd: Reg, rm: Reg) {
        self.mov(rd, rm);
        self.rex(true, 0, 0, rd.ext(), false);
        self.b1(0xF7);
        self.modrm(3, 2, rd.low());
    }

    pub(crate) fn tst_w(&mut self, rn: Reg, rm: Reg) {
        self.rex(false, rm.ext(), 0, rn.ext(), false);
        self.b1(0x85);
        self.modrm(3, rm.low(), rn.low());
    }

    /// Emit variable shift (`ext_op`: 4=SHL, 5=SHR, 7=SAR) preserving `RCX` when `rm != RCX`.
    fn emit_shift_var(&mut self, is_64: bool, ext_op: u8, rd: Reg, rn: Reg, rm: Reg) {
        if rm == Reg::Rcx {
            debug_assert!(rd != Reg::Rcx || rn == Reg::Rcx);
            self.mov(rd, rn);
            self.rex(is_64, 0, 0, rd.ext(), false);
            self.b1(0xD3);
            self.modrm(3, ext_op, rd.low());
        } else {
            // Swap `rm` into `RCX` temporarily without touching the stack!
            let rd_eff = if rd == Reg::Rcx {
                rm
            } else if rd == rm {
                Reg::Rcx
            } else {
                rd
            };
            let rn_eff = if rn == Reg::Rcx {
                rm
            } else if rn == rm {
                Reg::Rcx
            } else {
                rn
            };
            self.xchg_64(Reg::Rcx, rm);
            self.mov(rd_eff, rn_eff);
            self.rex(is_64, 0, 0, rd_eff.ext(), false);
            self.b1(0xD3);
            self.modrm(3, ext_op, rd_eff.low());
            self.xchg_64(Reg::Rcx, rm);
        }
    }

    pub(crate) fn lslv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_shift_var(true, 4, rd, rn, rm);
    }

    pub(crate) fn lsrv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_shift_var(true, 5, rd, rn, rm);
    }

    pub(crate) fn lsrv_w(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_shift_var(false, 5, rd, rn, rm);
    }

    pub(crate) fn asrv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit_shift_var(true, 7, rd, rn, rm);
    }

    pub(crate) fn asr_imm(&mut self, rd: Reg, rn: Reg, shift: u8) {
        self.mov(rd, rn);
        self.rex(true, 0, 0, rd.ext(), false);
        self.b1(0xC1);
        self.modrm(3, 7, rd.low());
        self.b1(shift & 63);
    }

    pub(crate) fn lsr_imm(&mut self, rd: Reg, rn: Reg, shift: u8) {
        self.mov(rd, rn);
        self.rex(true, 0, 0, rd.ext(), false);
        self.b1(0xC1);
        self.modrm(3, 5, rd.low());
        self.b1(shift & 63);
    }

    pub(crate) fn lsl_imm(&mut self, rd: Reg, rn: Reg, shift: u8) {
        self.mov(rd, rn);
        self.rex(true, 0, 0, rd.ext(), false);
        self.b1(0xC1);
        self.modrm(3, 4, rd.low());
        self.b1(shift & 63);
    }

    // ---- Memory Load / Store -----------------------------------------------

    pub(crate) fn ldar(&mut self, rt: Reg, rn: Reg) {
        // An aligned word load already has acquire ordering on x86.
        self.ldr(rt, rn, 0);
    }

    pub(crate) fn ldr(&mut self, rt: Reg, rn: Reg, offset: u32) {
        self.rex(true, rt.ext(), 0, rn.ext(), false);
        self.b1(0x8B);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(crate) fn str(&mut self, rt: Reg, rn: Reg, offset: u32) {
        self.rex(true, rt.ext(), 0, rn.ext(), false);
        self.b1(0x89);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(crate) fn ldr_w(&mut self, rt: Reg, rn: Reg, offset: u32) {
        self.rex(false, rt.ext(), 0, rn.ext(), false);
        self.b1(0x8B);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(crate) fn str_w(&mut self, rt: Reg, rn: Reg, offset: u32) {
        self.rex(false, rt.ext(), 0, rn.ext(), false);
        self.b1(0x89);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(super) fn ldrh(&mut self, rt: Reg, rn: Reg, offset: u32) {
        self.rex(false, rt.ext(), 0, rn.ext(), false);
        self.b1(0x0f);
        self.b1(0xb7);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(crate) fn ldrb(&mut self, rt: Reg, rn: Reg, offset: u32) {
        // `movzx r32, byte [rn + offset]` (zero-extends to 64 bits).
        self.rex(false, rt.ext(), 0, rn.ext(), false);
        self.b1(0x0F);
        self.b1(0xB6);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(crate) fn strb(&mut self, rt: Reg, rn: Reg, offset: u32) {
        self.rex(false, rt.ext(), 0, rn.ext(), rt.code() >= 4);
        self.b1(0x88);
        self.emit_mem(rt.low(), rn, offset as i32);
    }

    pub(super) fn ldp(&mut self, lo: Reg, hi: Reg, base: Reg, offset: i32) {
        // Read the aliased destination last so the base survives both loads.
        debug_assert_ne!(lo, hi);
        if lo == base {
            self.ldr(hi, base, (offset + 8) as u32);
            self.ldr(lo, base, offset as u32);
        } else {
            self.ldr(lo, base, offset as u32);
            self.ldr(hi, base, (offset + 8) as u32);
        }
    }

    pub(crate) fn stp(&mut self, rt1: Reg, rt2: Reg, rn: Reg, offset: i32) {
        self.str(rt1, rn, offset as u32);
        self.str(rt2, rn, (offset + 8) as u32);
    }

    // ---- SSE2 Floating-Point (`f64`) ---------------------------------------

    pub(crate) fn ldr_d(&mut self, dt: FReg, rn: Reg, offset: u32) {
        self.b1(0xF2);
        self.rex(false, dt.ext(), 0, rn.ext(), false);
        self.b1(0x0F);
        self.b1(0x10);
        self.emit_mem(dt.low(), rn, offset as i32);
    }

    pub(crate) fn str_d(&mut self, dt: FReg, rn: Reg, offset: u32) {
        self.b1(0xF2);
        self.rex(false, dt.ext(), 0, rn.ext(), false);
        self.b1(0x0F);
        self.b1(0x11);
        self.emit_mem(dt.low(), rn, offset as i32);
    }

    pub(crate) fn fmov_d(&mut self, dd: FReg, dn: FReg) {
        if dd != dn {
            self.b1(0xF2);
            self.rex(false, dd.ext(), 0, dn.ext(), false);
            self.b1(0x0F);
            self.b1(0x10);
            self.modrm(3, dd.low(), dn.low());
        }
    }

    pub(crate) fn fmov_d_from_x(&mut self, dd: FReg, xn: Reg) {
        // `movq xmm, r64`
        self.b1(0x66);
        self.rex(true, dd.ext(), 0, xn.ext(), false);
        self.b1(0x0F);
        self.b1(0x6E);
        self.modrm(3, dd.low(), xn.low());
    }

    pub(crate) fn fmov_x_from_d(&mut self, xd: Reg, dn: FReg) {
        // `movq r64, xmm`
        self.b1(0x66);
        self.rex(true, dn.ext(), 0, xd.ext(), false);
        self.b1(0x0F);
        self.b1(0x7E);
        self.modrm(3, dn.low(), xd.low());
    }

    pub(crate) fn scvtf_d_x(&mut self, dd: FReg, xn: Reg) {
        // `cvtsi2sd xmm, r64`
        self.b1(0xF2);
        self.rex(true, dd.ext(), 0, xn.ext(), false);
        self.b1(0x0F);
        self.b1(0x2A);
        self.modrm(3, dd.low(), xn.low());
    }

    fn emit_sse_sd(&mut self, op: u8, dd: FReg, dn: FReg, dm: FReg, commutative: bool) {
        let rhs = if dd == dn {
            dm
        } else if commutative && dd == dm {
            dn
        } else {
            debug_assert!(dd != dm, "non-commutative SSE op with dd == dm && dd != dn");
            self.fmov_d(dd, dn);
            dm
        };
        self.b1(0xF2);
        self.rex(false, dd.ext(), 0, rhs.ext(), false);
        self.b1(0x0F);
        self.b1(op);
        self.modrm(3, dd.low(), rhs.low());
    }

    pub(crate) fn fadd_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit_sse_sd(0x58, dd, dn, dm, true);
    }

    pub(crate) fn fsub_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit_sse_sd(0x5C, dd, dn, dm, false);
    }

    pub(crate) fn fmul_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit_sse_sd(0x59, dd, dn, dm, true);
    }

    pub(crate) fn fdiv_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit_sse_sd(0x5E, dd, dn, dm, false);
    }

    fn ucomisd(&mut self, dn: FReg, dm: FReg) {
        self.b1(0x66);
        self.rex(false, dn.ext(), 0, dm.ext(), false);
        self.b1(0x0F);
        self.b1(0x2E);
        self.modrm(3, dn.low(), dm.low());
    }

    pub(crate) fn fmov_imm(&mut self, dd: FReg, tmp: Reg, val: f64) {
        if val.to_bits() == 0 {
            // `xorpd dd, dd` (2-3 bytes, zero-latency idiom).
            self.b1(0x66);
            self.rex(false, dd.ext(), 0, dd.ext(), false);
            self.b1(0x0F);
            self.b1(0x57);
            self.modrm(3, dd.low(), dd.low());
        } else {
            self.mov_imm64(tmp, val.to_bits());
            self.fmov_d_from_x(dd, tmp);
        }
    }

    // ---- Compound Slot Helpers (x86_64 supports full 32-bit displacements!) -

    pub(crate) fn slot_addr(&mut self, dst: Reg, base: Reg, slot_idx: u32) {
        let off = (slot_idx as i64) * 16;
        if off <= i32::MAX as i64 {
            self.rex(true, dst.ext(), 0, base.ext(), false);
            self.b1(0x8D);
            self.emit_mem(dst.low(), base, off as i32);
        } else {
            self.failed = true;
        }
    }

    pub(crate) fn ldrb_slot(&mut self, rt: Reg, base: Reg, slot_idx: u32, _tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        self.ldrb(rt, base, slot_idx * 16);
        #[cfg(feature = "jit-profile")]
        self.span(start, "tag");
    }

    pub(crate) fn ldr_slot_payload(&mut self, rt: Reg, base: Reg, slot_idx: u32, _tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        self.ldr(rt, base, slot_idx * 16 + 8);
        #[cfg(feature = "jit-profile")]
        self.span(start, "load");
    }

    pub(crate) fn ldr_slot_f64(&mut self, dt: FReg, base: Reg, slot_idx: u32, _tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        self.ldr_d(dt, base, slot_idx * 16 + 8);
        #[cfg(feature = "jit-profile")]
        self.span(start, "load");
    }

    pub(crate) fn ldp_slot(&mut self, lo: Reg, hi: Reg, base: Reg, slot_idx: u32, _tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        self.ldp(lo, hi, base, (slot_idx * 16) as i32);
        #[cfg(feature = "jit-profile")]
        self.span(start, "load");
    }

    pub(crate) fn stp_slot(&mut self, lo: Reg, hi: Reg, base: Reg, slot_idx: u32, _tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        let off = slot_idx * 16;
        self.str(lo, base, off);
        self.str(hi, base, off + 8);
        #[cfg(feature = "jit-profile")]
        self.span(start, "store");
    }

    // ---- Portable Macro-Ops Shared with `asm_arm64` -----------------------

    /// System V AMD64 prologue: save `rbp, rbx, r12..r15` (48 bytes + 8 ret = 56),
    /// then `sub rsp, frame_size` (where `frame_size % 16 == 8`) for 16-byte alignment.
    pub(crate) fn emit_loop_prologue(&mut self, frame_size: u32) {
        self.emit_func_prologue(frame_size);
    }

    pub(crate) fn emit_loop_epilogue(&mut self, frame_size: u32) {
        self.emit_func_epilogue(frame_size);
    }

    pub(crate) fn emit_func_prologue(&mut self, frame_size: u32) {
        debug_assert_eq!(frame_size % 16, 8, "x86_64 frame_size must be 8 mod 16");
        self.push(Reg::Rbp);
        self.mov(Reg::Rbp, Reg::Rsp);
        self.push(Reg::Rbx);
        self.push(Reg::R12);
        self.push(Reg::R13);
        self.push(Reg::R14);
        self.push(Reg::R15);
        self.emit_alu_imm(5, Reg::Rsp, frame_size as i32);
    }

    pub(crate) fn emit_func_epilogue(&mut self, frame_size: u32) {
        self.emit_alu_imm(0, Reg::Rsp, frame_size as i32);
        self.pop(Reg::R15);
        self.pop(Reg::R14);
        self.pop(Reg::R13);
        self.pop(Reg::R12);
        self.pop(Reg::Rbx);
        self.pop(Reg::Rbp);
        self.ret();
    }

    /// Compact 5-push prologue for `ObjFactoryInt` (`rbp, rbx, r12, r13, r14`):
    /// 8 (ret) + 40 (5 pushes) = 48 bytes -> already 16-byte aligned with zero `sub rsp`!
    pub(crate) fn emit_factory_prologue(&mut self) {
        self.push(Reg::Rbp);
        self.mov(Reg::Rbp, Reg::Rsp);
        self.push(Reg::Rbx);
        self.push(Reg::R12);
        self.push(Reg::R13);
        self.push(Reg::R14);
    }

    pub(crate) fn emit_factory_epilogue(&mut self) {
        self.pop(Reg::R14);
        self.pop(Reg::R13);
        self.pop(Reg::R12);
        self.pop(Reg::Rbx);
        self.pop(Reg::Rbp);
        self.ret();
    }

    /// Signed 64-bit multiply `dst = lhs * rhs` using hardware `IMUL` OF flag!
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mul_checked(
        &mut self,
        dst: Reg,
        lhs: Reg,
        rhs: Reg,
        _tmp1: Reg,
        _tmp2: Reg,
        _tmp3: Reg,
        deopt: Label,
    ) {
        let other = if dst == lhs {
            rhs
        } else if dst == rhs {
            lhs
        } else {
            self.mov(dst, lhs);
            rhs
        };
        // `imul dst, other` (`REX.W 0x0F 0xAF ModRM(3, dst, other)`), sets OF on 64-bit overflow!
        self.rex(true, dst.ext(), 0, other.ext(), false);
        self.b1(0x0F);
        self.b1(0xAF);
        self.modrm(3, dst.low(), other.low());
        self.b_cond(Cond::Vs, deopt);
    }

    /// Signed 64-bit modulo `dst = lhs % rhs`, jumping to `deopt` on `rhs == 0`
    /// or `i64::MIN % -1`. Requires `lhs == RAX`, `rhs == RCX`, `dst == RAX`, `tmp == RDX`.
    pub(crate) fn smod_checked(&mut self, dst: Reg, lhs: Reg, rhs: Reg, tmp: Reg, deopt: Label) {
        debug_assert_eq!(dst, Reg::Rax);
        debug_assert_eq!(lhs, Reg::Rax);
        debug_assert_eq!(rhs, Reg::Rcx);
        debug_assert_eq!(tmp, Reg::Rdx);
        self.cbz(rhs, deopt);
        let ok = self.label();
        // `cmp rhs, -1`
        self.emit_alu_imm(7, rhs, -1);
        self.b_cond(Cond::Ne, ok);
        self.mov_imm64(tmp, i64::MIN as u64);
        self.cmp(lhs, tmp);
        self.b_cond(Cond::Eq, deopt);
        self.bind(ok);
        self.divide_rax(rhs);
        self.mov(dst, Reg::Rdx);
    }

    /// The caller has excluded zero and signed overflow.
    pub(super) fn sdiv(&mut self, dst: Reg, lhs: Reg, rhs: Reg) {
        debug_assert_eq!(lhs, Reg::Rax);
        debug_assert_eq!(dst, Reg::Rdx);
        self.divide_rax(rhs);
        self.mov(dst, Reg::Rax);
    }

    fn divide_rax(&mut self, rhs: Reg) {
        debug_assert!(!matches!(rhs, Reg::Rax | Reg::Rdx));
        // `cqo` (sign-extend RAX -> RDX:RAX)
        self.b1(0x48);
        self.b1(0x99);
        // `idiv rhs` (quotient in RAX, remainder in RDX)
        self.rex(true, 0, 0, rhs.ext(), false);
        self.b1(0xF7);
        self.modrm(3, 7, rhs.low());
    }

    /// Test whether `dn == ±0.0`: `movq tmp, dn; add tmp, tmp` clears the sign
    /// bit so `ZF == 1` (`Cond::Eq`) iff `dn == ±0.0`, and `ZF == 0` (`Cond::Ne`)
    /// for all non-zero floats including NaN!
    pub(crate) fn fcmp_zero_test(&mut self, dn: FReg, tmp: Reg) {
        self.fmov_x_from_d(tmp, dn);
        self.adds(tmp, tmp, tmp);
    }

    /// IEEE-754 / NaN-safe PHP float comparison returning a `Cond` whose
    /// `.invert()` is also NaN-safe for both fused branches and `cset`.
    pub(crate) fn fcmp_cond(
        &mut self,
        code: crate::opcode::Opcode,
        dn: FReg,
        dm: FReg,
        tmp1: Reg,
        tmp2: Reg,
    ) -> Option<Cond> {
        match code {
            crate::opcode::Opcode::IsSmaller => {
                // `dm > dn` (`ja` = `CF==0 && ZF==0`) is true iff `dn < dm` and FALSE on NaN!
                self.ucomisd(dm, dn);
                Some(Cond::Hi)
            }
            crate::opcode::Opcode::IsSmallerOrEqual => {
                // `dm >= dn` (`jae` = `CF==0`) is true iff `dn <= dm` and FALSE on NaN!
                self.ucomisd(dm, dn);
                Some(Cond::Hs)
            }
            crate::opcode::Opcode::IsIdentical | crate::opcode::Opcode::IsEqual => {
                // True iff `ZF == 1 && PF == 0` (FALSE on NaN).
                self.ucomisd(dn, dm);
                self.setcc_byte(tmp1, 0xB); // setnp (!PF)
                self.setcc_byte(tmp2, Cond::Eq as u8); // sete (ZF)
                // `and tmp1_8, tmp2_8` -> sets ZF=0 iff both true (`Cond::Ne`)!
                self.rex(
                    false,
                    tmp2.ext(),
                    0,
                    tmp1.ext(),
                    tmp1.code() >= 4 || tmp2.code() >= 4,
                );
                self.b1(0x20);
                self.modrm(3, tmp2.low(), tmp1.low());
                Some(Cond::Ne)
            }
            crate::opcode::Opcode::IsNotIdentical | crate::opcode::Opcode::IsNotEqual => {
                // True iff `ZF == 0 || PF == 1` (TRUE on NaN).
                self.ucomisd(dn, dm);
                self.setcc_byte(tmp1, 0xA); // setp (PF)
                self.setcc_byte(tmp2, Cond::Ne as u8); // setne (!ZF)
                // `or tmp1_8, tmp2_8` -> sets ZF=0 iff either true (`Cond::Ne`)!
                self.rex(
                    false,
                    tmp2.ext(),
                    0,
                    tmp1.ext(),
                    tmp1.code() >= 4 || tmp2.code() >= 4,
                );
                self.b1(0x08);
                self.modrm(3, tmp2.low(), tmp1.low());
                Some(Cond::Ne)
            }
            _ => None,
        }
    }

    /// Truncate `dn` to `i64` in `dst`, jumping to `deopt` on NaN, Inf, or out-of-range.
    pub(crate) fn f64_to_i64_checked(
        &mut self,
        dst: Reg,
        dn: FReg,
        _ftmp: FReg,
        tmp: Reg,
        deopt: Label,
    ) {
        // `cvttsd2si dst, dn` returns `0x8000_0000_0000_0000` (`i64::MIN`) on any
        // NaN, ±Inf, or out-of-range float; deopt on `i64::MIN` to match PHP exactly!
        self.b1(0xF2);
        self.rex(true, dst.ext(), 0, dn.ext(), false);
        self.b1(0x0F);
        self.b1(0x2C);
        self.modrm(3, dst.low(), dn.low());
        self.mov_imm64(tmp, i64::MIN as u64);
        self.cmp(dst, tmp);
        self.b_cond(Cond::Eq, deopt);
    }

    /// `mov r32, dword ptr [base + idx * 4]` (zero-extending 32-bit indexed load).
    pub(crate) fn ldr_w_indexed(&mut self, rt: Reg, base: Reg, idx: Reg) {
        debug_assert!(idx != Reg::Rsp, "RSP cannot be SIB index");
        self.rex(false, rt.ext(), idx.ext(), base.ext(), false);
        self.b1(0x8B);
        self.emit_sib_mem(rt.low(), base, idx, 2);
    }

    /// The local target is within the short test-branch range.
    pub(super) fn test_bit_zero_near(&mut self, mask: Reg, bit: Reg, target: Label) {
        self.test_bit_zero(mask, bit, target);
    }

    /// Branch to `target` if bit `bit_reg` (0..31) of 32-bit `mask_reg` is 0.
    /// Uses native `BT r32, r32` (1 cycle, zero register swaps or clobbers!).
    pub(crate) fn test_bit_zero(&mut self, mask_reg: Reg, bit_reg: Reg, target: Label) {
        // `bt mask_reg_32, bit_reg_32` sets CF = bit; `jnc` (Cond::Hs) branches if 0.
        self.rex(false, bit_reg.ext(), 0, mask_reg.ext(), false);
        self.b1(0x0F);
        self.b1(0xA3);
        self.modrm(3, bit_reg.low(), mask_reg.low());
        self.b_cond(Cond::Hs, target);
    }

    /// Branch to `target` if bit `bit_reg` (0..31) of 32-bit `mask_reg` is 1.
    pub(crate) fn test_bit_nonzero(&mut self, mask_reg: Reg, bit_reg: Reg, target: Label) {
        // `bt mask_reg_32, bit_reg_32` sets CF = bit; `jc` (Cond::Lo) branches if 1.
        self.rex(false, bit_reg.ext(), 0, mask_reg.ext(), false);
        self.b1(0x0F);
        self.b1(0xA3);
        self.modrm(3, bit_reg.low(), mask_reg.low());
        self.b_cond(Cond::Lo, target);
    }

    /// Set flags so `Cond::Eq` is unconditionally true and `Cond::Ne` is false.
    pub(crate) fn cmp_always_true(&mut self) {
        self.cmp(Reg::Rax, Reg::Rax);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_and_tail_jumps_share_far_targets_without_moving_labels() {
        let mut a = Assembler::new();
        let base = 0x1_0000_0000;
        let far = 0x2_0000_0000;
        let shared = a.call_label(far);
        let resume = a.label();
        a.call_abs(Reg::R11, base - 4);
        a.bind(resume);
        a.bl(shared);
        a.tail_call_abs(far);
        let (code, offsets) = a.finish_with_labels(&[resume]).unwrap();
        let linked = code.link(base).unwrap();
        assert_eq!(offsets, [5]);
        assert_eq!(&linked[..5], &[0xe8, 0xf7, 0xff, 0xff, 0xff]);
        assert_eq!(&linked[5..10], &[0xe8, 5, 0, 0, 0]);
        assert_eq!(&linked[10..15], &[0xe9, 0, 0, 0, 0]);
        assert_eq!(&linked[15..21], &[0xff, 0x25, 0, 0, 0, 0]);
        assert_eq!(&linked[21..], &far.to_le_bytes());
    }

    #[test]
    fn external_targets_cannot_become_local_offsets_or_branches() {
        let mut a = Assembler::new();
        let external = a.call_label(1);
        assert!(a.finish_with_labels(&[external]).is_none());
        let mut a = Assembler::new();
        let external = a.call_label(1);
        a.b(external);
        assert!(a.finish().is_none());
    }
}
