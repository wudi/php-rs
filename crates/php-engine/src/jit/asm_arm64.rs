//! Self-contained AArch64 macro-assembler for the php-rs native JIT compiler.
//!
//! Emits standard ARMv8-A 32-bit instruction words directly into a `Vec<u32>`
//! with forward/backward label patching and compact helper emitters.

#![allow(dead_code)]

use super::arch::Target;

/// 64-bit / 32-bit general-purpose AArch64 register (`X0..X30`, `XZR`/`SP`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Reg {
    X0 = 0,
    X1 = 1,
    X2 = 2,
    X3 = 3,
    X4 = 4,
    X5 = 5,
    X6 = 6,
    X7 = 7,
    X8 = 8,
    X9 = 9,
    X10 = 10,
    X11 = 11,
    X12 = 12,
    X13 = 13,
    X14 = 14,
    X15 = 15,
    X16 = 16,
    X17 = 17,
    X18 = 18,
    X19 = 19,
    X20 = 20,
    X21 = 21,
    X22 = 22,
    X23 = 23,
    X24 = 24,
    X25 = 25,
    X26 = 26,
    X27 = 27,
    X28 = 28,
    Fp = 29,
    Lr = 30,
    /// Encodes `SP` in address/add-sub-imm instructions, `XZR` in ALU/move instructions.
    SpZr = 31,
}

impl Reg {
    #[inline(always)]
    pub(crate) const fn code(self) -> u32 {
        self as u32
    }
}

/// 64-bit floating-point (SIMD/FP) register `D0..D31`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum FReg {
    D0 = 0,
    D1 = 1,
    D2 = 2,
    D3 = 3,
    D4 = 4,
    D5 = 5,
    D6 = 6,
    D7 = 7,
    D8 = 8,
    D9 = 9,
    D10 = 10,
    D11 = 11,
    D12 = 12,
    D13 = 13,
    D14 = 14,
    D15 = 15,
    D16 = 16,
    D17 = 17,
    D18 = 18,
    D19 = 19,
    D20 = 20,
    D21 = 21,
    D22 = 22,
    D23 = 23,
}

impl FReg {
    #[inline(always)]
    pub(crate) const fn code(self) -> u32 {
        self as u32
    }
}

/// AArch64 condition codes (`b.<cond>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Cond {
    Eq = 0b0000,
    Ne = 0b0001,
    Hs = 0b0010, // unsigned >= (CS)
    Lo = 0b0011, // unsigned <  (CC)
    Mi = 0b0100, // negative / FP less than
    Pl = 0b0101, // positive or zero
    Vs = 0b0110, // signed overflow / FP unordered
    Vc = 0b0111, // no overflow
    Hi = 0b1000, // unsigned >
    Ls = 0b1001, // unsigned <=
    Ge = 0b1010, // signed >=
    Lt = 0b1011, // signed <
    Gt = 0b1100, // signed >
    Le = 0b1101, // signed <=
}

impl Cond {
    #[inline(always)]
    pub(crate) const fn invert(self) -> Self {
        match self {
            Cond::Eq => Cond::Ne,
            Cond::Ne => Cond::Eq,
            Cond::Hs => Cond::Lo,
            Cond::Lo => Cond::Hs,
            Cond::Mi => Cond::Pl,
            Cond::Pl => Cond::Mi,
            Cond::Vs => Cond::Vc,
            Cond::Vc => Cond::Vs,
            Cond::Hi => Cond::Ls,
            Cond::Ls => Cond::Hi,
            Cond::Ge => Cond::Lt,
            Cond::Lt => Cond::Ge,
            Cond::Gt => Cond::Le,
            Cond::Le => Cond::Gt,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Label(usize);

#[derive(Clone, Copy)]
enum FixupKind {
    B,
    Bl,
    BCond(Cond),
    Cbz { reg: Reg, is_nz: bool, is_64: bool },
    Tbz { reg: Reg, bit: u8, is_nz: bool },
}

struct Fixup {
    pos: usize,
    label: usize,
    kind: FixupKind,
}

/// Calls occupy one instruction even before the arena address is known.
/// This keeps resume offsets and branch targets independent of placement.
pub(crate) struct Code {
    bytes: Vec<u8>,
    calls: Vec<(usize, usize, bool)>,
}

fn encode_bl(pc: usize, target: usize) -> Option<u32> {
    let delta = target.wrapping_sub(pc) as isize;
    (delta & 3 == 0 && (-(1 << 27)..1 << 27).contains(&delta))
        .then_some(0x9400_0000 | ((delta as u32 >> 2) & 0x03ff_ffff))
}

impl Code {
    pub(super) fn max_len(&self) -> usize {
        // At most one alignment word and one 16-byte veneer per call.
        self.bytes.len() + self.calls.len() * 20
    }

    pub(super) fn link(mut self, base: usize) -> Option<Vec<u8>> {
        let mut veneers = std::collections::HashMap::new();
        for (offset, target, link) in self.calls {
            let pc = base + offset;
            let bl = if let Some(bl) = encode_bl(pc, target) {
                bl
            } else {
                // Share a tail jump for calls outside BL's signed 128 MiB
                // reach. BR preserves the return address set by the caller.
                let veneer = *veneers.entry(target).or_insert_with(|| {
                    if !self.bytes.len().is_multiple_of(8) {
                        self.bytes.extend_from_slice(&[0; 4]);
                    }
                    let address = base + self.bytes.len();
                    self.bytes.extend_from_slice(&0x5800_0050u32.to_le_bytes()); // LDR X16, PC+8
                    self.bytes.extend_from_slice(&0xd61f_0200u32.to_le_bytes()); // BR X16
                    self.bytes.extend_from_slice(&target.to_le_bytes());
                    address
                });
                encode_bl(pc, veneer)?
            };
            // B and BL have identical displacement fields. A tail branch
            // passes the original caller's LR through the same BR veneer.
            let branch = if link { bl } else { bl & !(1 << 31) };
            self.bytes[offset..offset + 4].copy_from_slice(&branch.to_le_bytes());
        }
        Some(self.bytes)
    }
}

pub(crate) struct Assembler {
    #[cfg(feature = "jit-profile")]
    pub(super) profile: super::profile::Map,
    code: Vec<u32>,
    calls: Vec<(usize, usize, bool)>,
    labels: Vec<Target>,
    fixups: Vec<Fixup>,
    byte_comparison: Option<Label>,
    pub(super) truth_stubs: Option<[usize; 2]>,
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
            code: Vec::with_capacity(256),
            calls: Vec::new(),
            labels: Vec::with_capacity(32),
            fixups: Vec::with_capacity(32),
            byte_comparison: None,
            truth_stubs: None,
            failed: false,
        }
    }

    #[inline(always)]
    pub(crate) fn pos(&self) -> usize {
        self.code.len()
    }

    #[inline(always)]
    fn emit(&mut self, insn: u32) {
        self.code.push(insn);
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

    /// A shared routine has no local offset. Only BL can reference it,
    /// using the same range checks and veneers as other external calls.
    pub(super) fn call_label(&mut self, addr: usize) -> Label {
        let id = self.labels.len();
        self.labels.push(Target::Call(addr));
        Label(id)
    }

    /// Resolve local branches, leaving external calls for arena placement.
    pub(crate) fn finish(self) -> Option<Code> {
        self.finish_with_labels(&[]).map(|(code, _)| code)
    }

    /// Resolve all branch fixups and also return the byte offset of each requested `Label`.
    pub(crate) fn finish_with_labels(mut self, labels: &[Label]) -> Option<(Code, Vec<u32>)> {
        if self.failed {
            return None;
        }
        let mut offsets = Vec::with_capacity(labels.len());
        for l in labels {
            let Target::Local(pos) = self.labels[l.0] else {
                return None;
            };
            offsets.push((pos * 4) as u32);
        }
        for fix in &self.fixups {
            let Target::Local(target) = self.labels[fix.label] else {
                return None;
            };
            let diff = target as isize - fix.pos as isize;
            let insn = match fix.kind {
                FixupKind::B => {
                    if !(-0x0200_0000..0x0200_0000).contains(&diff) {
                        return None;
                    }
                    0x1400_0000 | ((diff as u32) & 0x03ff_ffff)
                }
                FixupKind::Bl => {
                    if !(-0x0200_0000..0x0200_0000).contains(&diff) {
                        return None;
                    }
                    0x9400_0000 | ((diff as u32) & 0x03ff_ffff)
                }
                FixupKind::BCond(cond) => {
                    if !(-0x0004_0000..0x0004_0000).contains(&diff) {
                        return None;
                    }
                    0x5400_0000 | (((diff as u32) & 0x0007_ffff) << 5) | (cond as u32)
                }
                FixupKind::Cbz { reg, is_nz, is_64 } => {
                    if !(-0x0004_0000..0x0004_0000).contains(&diff) {
                        return None;
                    }
                    let sf = if is_64 { 1u32 << 31 } else { 0 };
                    let op = if is_nz { 1u32 << 24 } else { 0 };
                    sf | 0x3400_0000 | op | (((diff as u32) & 0x0007_ffff) << 5) | reg.code()
                }
                FixupKind::Tbz { reg, bit, is_nz } => {
                    if !(-0x2000..0x2000).contains(&diff) {
                        return None;
                    }
                    let b5 = ((bit as u32) >> 5) & 1;
                    let b40 = (bit as u32) & 0x1f;
                    let op = if is_nz { 1u32 << 24 } else { 0 };
                    (b5 << 31)
                        | 0x3600_0000
                        | op
                        | (b40 << 19)
                        | (((diff as u32) & 0x3fff) << 5)
                        | reg.code()
                }
            };
            self.code[fix.pos] = insn;
        }
        let mut bytes = Vec::with_capacity(self.code.len() * 4);
        for w in self.code {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        Some((
            Code {
                bytes,
                calls: self.calls,
            },
            offsets,
        ))
    }

    // ---- Branches & Calls --------------------------------------------------

    pub(crate) fn b(&mut self, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::B,
        });
    }

    pub(crate) fn bl(&mut self, label: Label) {
        if let Target::Call(addr) = self.labels[label.0] {
            self.call_abs(Reg::X16, addr);
            return;
        }
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Bl,
        });
    }

    pub(crate) fn b_cond(&mut self, cond: Cond, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::BCond(cond),
        });
    }

    pub(crate) fn cbz(&mut self, reg: Reg, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Cbz {
                reg,
                is_nz: false,
                is_64: true,
            },
        });
    }

    pub(crate) fn cbnz(&mut self, reg: Reg, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Cbz {
                reg,
                is_nz: true,
                is_64: true,
            },
        });
    }

    pub(crate) fn cbz_w(&mut self, reg: Reg, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Cbz {
                reg,
                is_nz: false,
                is_64: false,
            },
        });
    }

    pub(crate) fn cbnz_w(&mut self, reg: Reg, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Cbz {
                reg,
                is_nz: true,
                is_64: false,
            },
        });
    }

    pub(crate) fn tbz(&mut self, reg: Reg, bit: u8, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Tbz {
                reg,
                bit,
                is_nz: false,
            },
        });
    }

    pub(crate) fn tbnz(&mut self, reg: Reg, bit: u8, label: Label) {
        let pos = self.code.len();
        self.emit(0);
        self.fixups.push(Fixup {
            pos,
            label: label.0,
            kind: FixupKind::Tbz {
                reg,
                bit,
                is_nz: true,
            },
        });
    }

    pub(crate) fn blr(&mut self, reg: Reg) {
        self.emit(0xd63f_0000 | (reg.code() << 5));
    }

    pub(crate) fn br(&mut self, reg: Reg) {
        self.emit(0xd61f_0000 | (reg.code() << 5));
    }

    pub(crate) fn ret(&mut self) {
        self.emit(0xd65f_03c0);
    }

    /// Call an absolute function pointer via scratch register `tmp` (usually `X16`).
    pub(crate) fn call_abs(&mut self, tmp: Reg, addr: usize) {
        if tmp == Reg::X16 {
            self.calls.push((self.code.len() * 4, addr, true));
            self.emit(0);
        } else {
            self.mov_imm64(tmp, addr as u64);
            self.blr(tmp);
        }
    }

    /// Return directly from a helper with the caller's SP and link register.
    pub(super) fn tail_call_abs(&mut self, addr: usize) {
        self.calls.push((self.code.len() * 4, addr, false));
        self.emit(0);
    }

    /// Save the link and one callee-saved register, leaving scratch at SP+16.
    pub(super) fn enter_stub(&mut self, saved: Reg) {
        self.stp_pre(saved, Reg::Lr, Reg::SpZr, -32);
    }

    pub(super) fn leave_stub(&mut self, saved: Reg) {
        self.ldp_post(saved, Reg::Lr, Reg::SpZr, 32);
        self.ret();
    }

    pub(super) fn call_from_stub(&mut self, addr: usize, link_slot: u32) {
        self.str(Reg::Lr, Reg::SpZr, link_slot);
        self.call_abs(Reg::X16, addr);
        self.ldr(Reg::Lr, Reg::SpZr, link_slot);
    }

    pub(super) fn store_operand(&mut self, tmp: Reg, word: u64) -> Reg {
        if word == 0 {
            return Reg::SpZr;
        }
        self.mov_imm64(tmp, word);
        tmp
    }

    // ---- Moves & Immediates ------------------------------------------------

    pub(crate) fn mov(&mut self, rd: Reg, rm: Reg) {
        // ORR Xd, XZR, Xm
        self.emit(0xaa00_03e0 | (rm.code() << 16) | rd.code());
    }

    pub(crate) fn mov_sp(&mut self, rd: Reg, rn: Reg) {
        // ADD Xd, Xn, #0 (works with SP)
        self.add_imm(rd, rn, 0);
    }

    pub(crate) fn movz(&mut self, rd: Reg, imm16: u16, shift: u8) {
        let hw = ((shift / 16) as u32) & 3;
        self.emit(0xd280_0000 | (hw << 21) | ((imm16 as u32) << 5) | rd.code());
    }

    pub(crate) fn movn(&mut self, rd: Reg, imm16: u16, shift: u8) {
        let hw = ((shift / 16) as u32) & 3;
        self.emit(0x9280_0000 | (hw << 21) | ((imm16 as u32) << 5) | rd.code());
    }

    pub(crate) fn movk(&mut self, rd: Reg, imm16: u16, shift: u8) {
        let hw = ((shift / 16) as u32) & 3;
        self.emit(0xf280_0000 | (hw << 21) | ((imm16 as u32) << 5) | rd.code());
    }

    /// Materialize any 64-bit constant into `rd` in 1..4 instructions.
    pub(crate) fn mov_imm64(&mut self, rd: Reg, val: u64) {
        if val == 0 {
            self.movz(rd, 0, 0);
            return;
        }
        let inv = !val;
        if inv <= 0xffff {
            self.movn(rd, inv as u16, 0);
            return;
        }
        let mut first = true;
        for shift in (0u8..64).step_by(16) {
            let chunk = ((val >> shift) & 0xffff) as u16;
            if chunk != 0 {
                if first {
                    self.movz(rd, chunk, shift);
                    first = false;
                } else {
                    self.movk(rd, chunk, shift);
                }
            }
        }
    }

    // ---- Integer ALU (64-bit) ----------------------------------------------

    pub(crate) fn add(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x8b00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn add_lsl(&mut self, rd: Reg, rn: Reg, rm: Reg, shift: u8) {
        self.emit(
            0x8b00_0000
                | (rm.code() << 16)
                | (((shift as u32) & 0x3f) << 10)
                | (rn.code() << 5)
                | rd.code(),
        );
    }

    pub(crate) fn adds(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0xab00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn sub(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0xcb00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn subs(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0xeb00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn negs(&mut self, rd: Reg, rm: Reg) {
        self.subs(rd, Reg::SpZr, rm);
    }

    pub(crate) fn add_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        debug_assert!(imm12 < 4096);
        self.emit(0x9100_0000 | ((imm12 as u32) << 10) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn adds_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        debug_assert!(imm12 < 4096);
        self.emit(0xb100_0000 | ((imm12 as u32) << 10) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn sub_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        debug_assert!(imm12 < 4096);
        self.emit(0xd100_0000 | ((imm12 as u32) << 10) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn subs_imm(&mut self, rd: Reg, rn: Reg, imm12: u16) {
        debug_assert!(imm12 < 4096);
        self.emit(0xf100_0000 | ((imm12 as u32) << 10) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn cmp(&mut self, rn: Reg, rm: Reg) {
        self.subs(Reg::SpZr, rn, rm);
    }

    pub(crate) fn cmp_imm(&mut self, rn: Reg, imm12: u16) {
        self.subs_imm(Reg::SpZr, rn, imm12);
    }

    pub(crate) fn cmp_w_imm(&mut self, rn: Reg, imm12: u16) {
        debug_assert!(imm12 < 4096);
        self.emit(0x7100_0000 | ((imm12 as u32) << 10) | (rn.code() << 5) | Reg::SpZr.code());
    }

    pub(super) fn cmp_u32(&mut self, reg: Reg, value: u32, scratch: Reg) {
        if value < 4096 {
            self.cmp_w_imm(reg, value as u16);
        } else {
            debug_assert_ne!(reg, scratch);
            self.mov_imm64(scratch, value.into());
            self.cmp_w(reg, scratch);
        }
    }

    /// Set NE for a tag below the limit except for one excluded tag.
    /// CCMP Wn, #excluded, #4, LO sets Z on an out-of-range input.
    pub(super) fn branch_tag_except(
        &mut self,
        tag: Reg,
        limit: u16,
        excluded: u32,
        inside: bool,
        target: Label,
    ) {
        debug_assert!(excluded < 32);
        self.cmp_w_imm(tag, limit);
        self.emit(0x7a40_0804 | (excluded << 16) | ((Cond::Lo as u32) << 12) | (tag.code() << 5));
        self.b_cond(if inside { Cond::Ne } else { Cond::Eq }, target);
    }

    pub(crate) fn cmp_w(&mut self, rn: Reg, rm: Reg) {
        self.emit(0x6b00_0000 | (rm.code() << 16) | (rn.code() << 5) | Reg::SpZr.code());
    }

    /// Set Z for equal byte spans at X2 and X3 of length X4. Clobbers
    /// X2..X6 and LR. Share one leaf routine per code buffer.
    pub(super) fn cmp_bytes(&mut self) {
        use Reg::{X2, X3, X4, X5, X6};
        if let Some(entry) = self.byte_comparison {
            self.bl(entry);
            return;
        }
        let entry = self.label();
        self.byte_comparison = Some(entry);
        let call = self.label();
        let words = self.label();
        let tail = self.label();
        let short = self.label();
        let done = self.label();
        self.b(call);
        self.bind(entry);
        self.cmp_imm(X4, 0);
        self.b_cond(Cond::Eq, done);
        self.cmp_imm(X4, 8);
        self.b_cond(Cond::Lo, short);
        // At the tail branch X2/X3 still point to the word just compared.
        // Adding the remaining count starts the last load at length - 8,
        // overlapping that word without reading past the end of the span.
        self.bind(words);
        self.ldr(X5, X2, 0);
        self.ldr(X6, X3, 0);
        self.cmp(X5, X6);
        self.b_cond(Cond::Ne, done);
        self.subs_imm(X4, X4, 8);
        self.b_cond(Cond::Eq, done);
        self.cmp_imm(X4, 8);
        self.b_cond(Cond::Ls, tail);
        self.add_imm(X2, X2, 8);
        self.add_imm(X3, X3, 8);
        self.b(words);
        self.bind(tail);
        self.add(X2, X2, X4);
        self.add(X3, X3, X4);
        self.ldr(X5, X2, 0);
        self.ldr(X6, X3, 0);
        self.cmp(X5, X6);
        self.ret();
        self.bind(short);
        // Compare the first and last fitting words for sub-eight-byte
        // spans. Only a single byte remains when neither width fits.
        for width in [4, 2] {
            let smaller = self.label();
            self.cmp_imm(X4, width);
            self.b_cond(Cond::Lo, smaller);
            let load = if width == 4 { Self::ldr_w } else { Self::ldrh };
            load(self, X5, X2, 0);
            load(self, X6, X3, 0);
            self.cmp_w(X5, X6);
            self.b_cond(Cond::Ne, done);
            self.subs_imm(X4, X4, width);
            self.b_cond(Cond::Eq, done);
            self.add(X2, X2, X4);
            self.add(X3, X3, X4);
            load(self, X5, X2, 0);
            load(self, X6, X3, 0);
            self.cmp_w(X5, X6);
            self.ret();
            self.bind(smaller);
        }
        self.ldrb(X5, X2, 0);
        self.ldrb(X6, X3, 0);
        self.cmp_w(X5, X6);
        self.bind(done);
        self.ret();
        self.bind(call);
        self.bl(entry);
    }

    pub(crate) fn cset(&mut self, rd: Reg, cond: Cond) {
        let inv = cond.invert() as u32;
        self.emit(0x9a9f_07e0 | (inv << 12) | rd.code());
    }

    pub(crate) fn mul(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9b00_7c00 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    /// Signed multiply high (`SMULH Xd, Xn, Xm`) for 64-bit signed multiply overflow detection:
    /// overflow iff `smulh(a, b) != (mul(a, b) >> 63)`.
    pub(crate) fn smulh(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9b40_7c00 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn sdiv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9ac0_0c00 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn msub(&mut self, rd: Reg, rn: Reg, rm: Reg, ra: Reg) {
        self.emit(
            0x9b00_8000 | (rm.code() << 16) | (ra.code() << 10) | (rn.code() << 5) | rd.code(),
        );
    }

    /// UXTB Wd, Wn (UBFM Wd, Wn, #0, #7).
    pub(crate) fn uxtb(&mut self, rd: Reg, rn: Reg) {
        self.emit(0x5300_1c00 | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn and(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x8a00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    /// Encode a single contiguous run of ones as a 64-bit logical immediate.
    /// N=1 selects a 64-bit element. Rotate its low ones into position.
    pub(super) fn and_immediate(&mut self, rd: Reg, rn: Reg, mask: u64) -> bool {
        let width = mask.count_ones();
        let shift = mask.trailing_zeros();
        if width == 0 || width == 64 || shift + width + mask.leading_zeros() != 64 {
            return false;
        }
        let immr = (64 - shift) & 63;
        self.emit(0x9240_0000 | (immr << 16) | ((width - 1) << 10) | (rn.code() << 5) | rd.code());
        true
    }

    pub(crate) fn orr(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0xaa00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn eor(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0xca00_0000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn mvn(&mut self, rd: Reg, rm: Reg) {
        self.emit(0xaa20_03e0 | (rm.code() << 16) | rd.code());
    }

    pub(crate) fn tst_w(&mut self, rn: Reg, rm: Reg) {
        self.emit(0x6a00_0000 | (rm.code() << 16) | (rn.code() << 5) | Reg::SpZr.code());
    }

    pub(crate) fn lslv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9ac0_2000 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn lsrv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9ac0_2400 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn lsrv_w(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x1ac0_2400 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    pub(crate) fn asrv(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9ac0_2800 | (rm.code() << 16) | (rn.code() << 5) | rd.code());
    }

    /// `ASR Xd, Xn, #shift` (`SBFM Xd, Xn, #shift, #63`).
    pub(crate) fn asr_imm(&mut self, rd: Reg, rn: Reg, shift: u8) {
        debug_assert!(shift < 64);
        self.emit(0x9340_fc00 | ((shift as u32) << 16) | (rn.code() << 5) | rd.code());
    }

    /// `LSR Xd, Xn, #shift` (`UBFM Xd, Xn, #shift, #63`).
    pub(crate) fn lsr_imm(&mut self, rd: Reg, rn: Reg, shift: u8) {
        debug_assert!(shift < 64);
        self.emit(0xd340_fc00 | ((shift as u32) << 16) | (rn.code() << 5) | rd.code());
    }

    /// `LSL Xd, Xn, #shift` (`UBFM Xd, Xn, #(64 - shift), #(63 - shift)`).
    pub(crate) fn lsl_imm(&mut self, rd: Reg, rn: Reg, shift: u8) {
        debug_assert!(shift > 0 && shift < 64);
        let immr = (64 - shift) as u32;
        let imms = (63 - shift) as u32;
        self.emit(0xd340_0000 | (immr << 16) | (imms << 10) | (rn.code() << 5) | rd.code());
    }

    // ---- Loads & Stores ----------------------------------------------------

    /// `LDR Xt, [Xn, #off]` (unsigned offset, multiple of 8, up to 32760).
    pub(crate) fn ldr(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(8) && offset < 32768);
        self.emit(0xf940_0000 | ((offset / 8) << 10) | (rn.code() << 5) | rt.code());
    }

    /// `LDAR Xt, [Xn]` (acquire load of an aligned atomic word).
    pub(crate) fn ldar(&mut self, rt: Reg, rn: Reg) {
        self.emit(0xc8df_fc00 | (rn.code() << 5) | rt.code());
    }

    /// `STR Xt, [Xn, #off]` (unsigned offset, multiple of 8, up to 32760).
    pub(crate) fn str(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(8) && offset < 32768);
        self.emit(0xf900_0000 | ((offset / 8) << 10) | (rn.code() << 5) | rt.code());
    }

    /// `LDR Wt, [Xn, #off]` (unsigned offset, multiple of 4, up to 16380).
    pub(crate) fn ldr_w(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(4) && offset < 16384);
        self.emit(0xb940_0000 | ((offset / 4) << 10) | (rn.code() << 5) | rt.code());
    }

    /// `STR Wt, [Xn, #off]` (unsigned offset, multiple of 4, up to 16380).
    pub(crate) fn str_w(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(4) && offset < 16384);
        self.emit(0xb900_0000 | ((offset / 4) << 10) | (rn.code() << 5) | rt.code());
    }

    /// `LDRH Wt, [Xn, #off]` (unsigned offset in halfwords).
    pub(super) fn ldrh(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(2) && offset < 8192);
        self.emit(0x7940_0000 | ((offset / 2) << 10) | (rn.code() << 5) | rt.code());
    }

    /// `LDRB Wt, [Xn, #off]` (unsigned byte offset, up to 4095).
    pub(crate) fn ldrb(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset < 4096);
        self.emit(0x3940_0000 | (offset << 10) | (rn.code() << 5) | rt.code());
    }

    /// `STRB Wt, [Xn, #off]` (unsigned byte offset, up to 4095).
    pub(crate) fn strb(&mut self, rt: Reg, rn: Reg, offset: u32) {
        debug_assert!(offset < 4096);
        self.emit(0x3900_0000 | (offset << 10) | (rn.code() << 5) | rt.code());
    }

    /// `STP Xt1, Xt2, [Xn, #imm]` (signed offset, multiple of 8, -512..=504).
    pub(crate) fn stp(&mut self, rt1: Reg, rt2: Reg, rn: Reg, offset: i32) {
        debug_assert!(offset % 8 == 0 && (-512..=504).contains(&offset));
        let imm7 = ((offset / 8) as u32) & 0x7f;
        self.emit(0xa900_0000 | (imm7 << 15) | (rt2.code() << 10) | (rn.code() << 5) | rt1.code());
    }

    /// `LDP Xt1, Xt2, [Xn, #imm]` (signed offset, multiple of 8, -512..=504).
    pub(crate) fn ldp(&mut self, rt1: Reg, rt2: Reg, rn: Reg, offset: i32) {
        debug_assert!(offset % 8 == 0 && (-512..=504).contains(&offset));
        let imm7 = ((offset / 8) as u32) & 0x7f;
        self.emit(0xa940_0000 | (imm7 << 15) | (rt2.code() << 10) | (rn.code() << 5) | rt1.code());
    }

    /// `STP Xt1, Xt2, [Xn, #imm]!` (pre-index).
    pub(crate) fn stp_pre(&mut self, rt1: Reg, rt2: Reg, rn: Reg, offset: i32) {
        debug_assert!(offset % 8 == 0 && (-512..=504).contains(&offset));
        let imm7 = ((offset / 8) as u32) & 0x7f;
        self.emit(0xa980_0000 | (imm7 << 15) | (rt2.code() << 10) | (rn.code() << 5) | rt1.code());
    }

    /// `LDP Xt1, Xt2, [Xn], #imm` (post-index).
    pub(crate) fn ldp_post(&mut self, rt1: Reg, rt2: Reg, rn: Reg, offset: i32) {
        debug_assert!(offset % 8 == 0 && (-512..=504).contains(&offset));
        let imm7 = ((offset / 8) as u32) & 0x7f;
        self.emit(0xa8c0_0000 | (imm7 << 15) | (rt2.code() << 10) | (rn.code() << 5) | rt1.code());
    }

    /// `STP Dt1, Dt2, [Xn, #imm]`.
    pub(crate) fn stp_d(&mut self, dt1: FReg, dt2: FReg, rn: Reg, offset: i32) {
        debug_assert!(offset % 8 == 0 && (-512..=504).contains(&offset));
        let imm7 = ((offset / 8) as u32) & 0x7f;
        self.emit(0x6d00_0000 | (imm7 << 15) | (dt2.code() << 10) | (rn.code() << 5) | dt1.code());
    }

    /// `LDP Dt1, Dt2, [Xn, #imm]`.
    pub(crate) fn ldp_d(&mut self, dt1: FReg, dt2: FReg, rn: Reg, offset: i32) {
        debug_assert!(offset % 8 == 0 && (-512..=504).contains(&offset));
        let imm7 = ((offset / 8) as u32) & 0x7f;
        self.emit(0x6d40_0000 | (imm7 << 15) | (dt2.code() << 10) | (rn.code() << 5) | dt1.code());
    }

    // ---- Floating-Point (Double / f64) -------------------------------------

    pub(crate) fn ldr_d(&mut self, dt: FReg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(8) && offset < 32768);
        self.emit(0xfd40_0000 | ((offset / 8) << 10) | (rn.code() << 5) | dt.code());
    }

    pub(crate) fn str_d(&mut self, dt: FReg, rn: Reg, offset: u32) {
        debug_assert!(offset.is_multiple_of(8) && offset < 32768);
        self.emit(0xfd00_0000 | ((offset / 8) << 10) | (rn.code() << 5) | dt.code());
    }

    pub(crate) fn fmov_d(&mut self, dd: FReg, dn: FReg) {
        if dd != dn {
            // 128-bit `ORR Vd.16B, Vn.16B, Vn.16B` is 0-cycle register-renamed on
            // Apple Silicon / modern ARM64 (unlike 64-bit scalar `FMOV Dd, Dn`).
            self.emit(0x4ea0_1c00 | (dn.code() << 16) | (dn.code() << 5) | dd.code());
        }
    }

    pub(crate) fn fmov_d_from_x(&mut self, dd: FReg, xn: Reg) {
        self.emit(0x9e67_0000 | (xn.code() << 5) | dd.code());
    }

    pub(crate) fn fmov_x_from_d(&mut self, xd: Reg, dn: FReg) {
        self.emit(0x9e66_0000 | (dn.code() << 5) | xd.code());
    }

    pub(crate) fn scvtf_d_x(&mut self, dd: FReg, xn: Reg) {
        self.emit(0x9e62_0000 | (xn.code() << 5) | dd.code());
    }

    pub(crate) fn fcvtzs_x_d(&mut self, xd: Reg, dn: FReg) {
        self.emit(0x9e78_0000 | (dn.code() << 5) | xd.code());
    }

    pub(crate) fn fadd_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit(0x1e60_2800 | (dm.code() << 16) | (dn.code() << 5) | dd.code());
    }

    pub(crate) fn fsub_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit(0x1e60_3800 | (dm.code() << 16) | (dn.code() << 5) | dd.code());
    }

    pub(crate) fn fmul_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit(0x1e60_0800 | (dm.code() << 16) | (dn.code() << 5) | dd.code());
    }

    pub(crate) fn fdiv_d(&mut self, dd: FReg, dn: FReg, dm: FReg) {
        self.emit(0x1e60_1800 | (dm.code() << 16) | (dn.code() << 5) | dd.code());
    }

    pub(crate) fn fneg_d(&mut self, dd: FReg, dn: FReg) {
        self.emit(0x1e61_4000 | (dn.code() << 5) | dd.code());
    }

    pub(crate) fn fcmp_d(&mut self, dn: FReg, dm: FReg) {
        self.emit(0x1e60_2000 | (dm.code() << 16) | (dn.code() << 5));
    }

    pub(crate) fn fcmp_d_zero(&mut self, dn: FReg) {
        self.emit(0x1e60_2008 | (dn.code() << 5));
    }

    /// Load an `f64` immediate into `dd` using single-cycle FP immediates where
    /// representable (avoiding GPR->FPR crossing), falling back to `tmp`.
    pub(crate) fn fmov_imm(&mut self, dd: FReg, tmp: Reg, val: f64) {
        let bits = val.to_bits();
        if bits == 0 {
            // `EOR Vd.16B, Vd.16B, Vd.16B` (0-cycle zero idiom).
            self.emit(0x6e20_1c00 | (dd.code() << 16) | (dd.code() << 5) | dd.code());
            return;
        }
        if let Some(imm8) = Self::encode_fmov_imm8(bits) {
            self.emit(0x1e60_1000 | ((imm8 as u32) << 13) | dd.code());
            return;
        }
        self.mov_imm64(tmp, bits);
        self.fmov_d_from_x(dd, tmp);
    }

    /// Encode IEEE-754 `f64` bits into ARM64 8-bit `FMOV (immediate)` `aBbbbbbb_cdefgh00...`
    /// format when exactly representable (`0.5`, `1.0`, `1.5`, `2.0`, `4.0`, `-1.0`, `-1.5`, ...).
    #[inline]
    fn encode_fmov_imm8(bits: u64) -> Option<u8> {
        // Low 48 mantissa bits must be zero.
        if bits & ((1u64 << 48) - 1) != 0 {
            return None;
        }
        let sign = ((bits >> 63) & 1) as u8;
        let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
        if !(-3..=4).contains(&exp) {
            return None;
        }
        let frac = ((bits >> 48) & 0xf) as u8;
        let exp_enc = (exp + 3) as u8; // 0..=7
        let b = ((exp_enc >> 2) ^ 1) & 1;
        let cd = exp_enc & 0x3;
        Some((sign << 7) | (b << 6) | (cd << 4) | frac)
    }

    /// The local target is within the short test-branch range.
    pub(super) fn test_bit_zero_near(&mut self, mask: Reg, bit: Reg, target: Label) {
        self.lsrv_w(mask, mask, bit);
        self.tbz(mask, 0, target);
    }

    /// Branch to `target` if bit `bit_reg` (0..31) of 32-bit `mask_reg` is 0.
    /// Uses `ANDS WZR, mask_reg, #1` + `b_cond` (+/- 1 MiB range); may clobber `mask_reg`.
    pub(crate) fn test_bit_zero(&mut self, mask_reg: Reg, bit_reg: Reg, target: Label) {
        self.lsrv_w(mask_reg, mask_reg, bit_reg);
        self.emit(0x7200_001F | (mask_reg.code() << 5));
        self.b_cond(Cond::Eq, target);
    }

    /// Branch to `target` if bit `bit_reg` (0..31) of 32-bit `mask_reg` is 1.
    /// May clobber `mask_reg`.
    pub(crate) fn test_bit_nonzero(&mut self, mask_reg: Reg, bit_reg: Reg, target: Label) {
        self.lsrv_w(mask_reg, mask_reg, bit_reg);
        self.emit(0x7200_001F | (mask_reg.code() << 5));
        self.b_cond(Cond::Ne, target);
    }

    /// `LDR Wrt, [base, idx, LSL #2]` (zero-extending 32-bit indexed load).
    pub(crate) fn ldr_w_indexed(&mut self, rt: Reg, base: Reg, idx: Reg) {
        self.emit(0xB860_7800 | (idx.code() << 16) | (base.code() << 5) | rt.code());
    }

    // ---- Compound Helpers for Large Offsets --------------------------------

    /// Compute `base + slot_idx * 16`. Literal operands use the same register
    /// for the table base and the result, so both adds must preserve the base.
    pub(crate) fn slot_addr(&mut self, dst: Reg, base: Reg, slot_idx: u32) {
        let pages = slot_idx >> 8;
        let low = ((slot_idx & 255) * 16) as u16;
        if pages == 0 {
            self.add_imm(dst, base, low);
        } else if pages < 4096 {
            // ADD Xd, Xn, #pages, LSL #12
            self.emit(0x9140_0000 | (pages << 10) | (base.code() << 5) | dst.code());
            if low != 0 {
                self.add_imm(dst, dst, low);
            }
        } else {
            self.failed = true;
        }
    }

    /// `LDRB rt, [base, slot_idx * 16]` using `tmp` if offset >= 4096.
    pub(crate) fn ldrb_slot(&mut self, rt: Reg, base: Reg, slot_idx: u32, tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        let off = slot_idx * 16;
        if off < 4096 {
            self.ldrb(rt, base, off);
        } else {
            self.slot_addr(tmp, base, slot_idx);
            self.ldrb(rt, tmp, 0);
        }
        #[cfg(feature = "jit-profile")]
        self.span(start, "tag");
    }

    /// `LDR rt, [base, slot_idx * 16 + 8]` using `tmp` if offset >= 32768.
    pub(crate) fn ldr_slot_payload(&mut self, rt: Reg, base: Reg, slot_idx: u32, tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        let off = slot_idx * 16 + 8;
        if off < 32768 {
            self.ldr(rt, base, off);
        } else {
            self.slot_addr(tmp, base, slot_idx);
            self.ldr(rt, tmp, 8);
        }
        #[cfg(feature = "jit-profile")]
        self.span(start, "load");
    }

    /// `LDR dt, [base, slot_idx * 16 + 8]`.
    pub(crate) fn ldr_slot_f64(&mut self, dt: FReg, base: Reg, slot_idx: u32, tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        let off = slot_idx * 16 + 8;
        if off < 32768 {
            self.ldr_d(dt, base, off);
        } else {
            self.slot_addr(tmp, base, slot_idx);
            self.ldr_d(dt, tmp, 8);
        }
        #[cfg(feature = "jit-profile")]
        self.span(start, "load");
    }

    /// Load 16-byte pair `(lo, hi)` from `[base, slot_idx * 16]`.
    pub(crate) fn ldp_slot(&mut self, lo: Reg, hi: Reg, base: Reg, slot_idx: u32, tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        let off = (slot_idx * 16) as i32;
        if off <= 504 {
            self.ldp(lo, hi, base, off);
        } else {
            self.slot_addr(tmp, base, slot_idx);
            self.ldp(lo, hi, tmp, 0);
        }
        #[cfg(feature = "jit-profile")]
        self.span(start, "load");
    }

    /// Store 16-byte pair `(lo, hi)` into `[base, slot_idx * 16]`.
    pub(crate) fn stp_slot(&mut self, lo: Reg, hi: Reg, base: Reg, slot_idx: u32, tmp: Reg) {
        #[cfg(feature = "jit-profile")]
        let start = self.byte_offset();
        let off = (slot_idx * 16) as i32;
        if off <= 504 {
            self.stp(lo, hi, base, off);
        } else {
            self.slot_addr(tmp, base, slot_idx);
            self.stp(lo, hi, tmp, 0);
        }
        #[cfg(feature = "jit-profile")]
        self.span(start, "store");
    }

    // ---- Portable Macro-Ops Shared with `asm_x86_64` -----------------------

    /// Emit OSR loop prologue saving FP/LR, X19..X28, and D8..D15.
    pub(crate) fn emit_loop_prologue(&mut self, frame_size: u32) {
        self.sub_imm(Reg::SpZr, Reg::SpZr, frame_size as u16);
        self.stp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
        self.mov_sp(Reg::Fp, Reg::SpZr);
        self.stp(Reg::X19, Reg::X20, Reg::SpZr, 16);
        self.stp(Reg::X21, Reg::X22, Reg::SpZr, 32);
        self.stp(Reg::X23, Reg::X24, Reg::SpZr, 48);
        self.stp(Reg::X25, Reg::X26, Reg::SpZr, 64);
        self.stp(Reg::X27, Reg::X28, Reg::SpZr, 80);
        self.stp_d(FReg::D8, FReg::D9, Reg::SpZr, 96);
        self.stp_d(FReg::D10, FReg::D11, Reg::SpZr, 112);
        self.stp_d(FReg::D12, FReg::D13, Reg::SpZr, 128);
        self.stp_d(FReg::D14, FReg::D15, Reg::SpZr, 144);
    }

    /// Emit OSR loop epilogue restoring D8..D15, X19..X28, FP/LR, and returning.
    pub(crate) fn emit_loop_epilogue(&mut self, frame_size: u32) {
        self.ldp_d(FReg::D14, FReg::D15, Reg::SpZr, 144);
        self.ldp_d(FReg::D12, FReg::D13, Reg::SpZr, 128);
        self.ldp_d(FReg::D10, FReg::D11, Reg::SpZr, 112);
        self.ldp_d(FReg::D8, FReg::D9, Reg::SpZr, 96);
        self.ldp(Reg::X27, Reg::X28, Reg::SpZr, 80);
        self.ldp(Reg::X25, Reg::X26, Reg::SpZr, 64);
        self.ldp(Reg::X23, Reg::X24, Reg::SpZr, 48);
        self.ldp(Reg::X21, Reg::X22, Reg::SpZr, 32);
        self.ldp(Reg::X19, Reg::X20, Reg::SpZr, 16);
        self.ldp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
        self.add_imm(Reg::SpZr, Reg::SpZr, frame_size as u16);
        self.ret();
    }

    /// Emit function/method prologue saving FP/LR and X19..X28.
    pub(crate) fn emit_func_prologue(&mut self, frame_size: u32) {
        if frame_size <= 512 {
            self.stp_pre(Reg::Fp, Reg::Lr, Reg::SpZr, -(frame_size as i32));
        } else {
            self.sub_imm(Reg::SpZr, Reg::SpZr, frame_size as u16);
            self.stp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
        }
        self.mov_sp(Reg::Fp, Reg::SpZr);
        self.stp(Reg::X19, Reg::X20, Reg::SpZr, 16);
        self.stp(Reg::X21, Reg::X22, Reg::SpZr, 32);
        self.stp(Reg::X23, Reg::X24, Reg::SpZr, 48);
        self.stp(Reg::X25, Reg::X26, Reg::SpZr, 64);
        self.stp(Reg::X27, Reg::X28, Reg::SpZr, 80);
    }

    /// Emit function/method epilogue restoring X19..X28, FP/LR, and returning.
    pub(crate) fn emit_func_epilogue(&mut self, frame_size: u32) {
        self.ldp(Reg::X27, Reg::X28, Reg::SpZr, 80);
        self.ldp(Reg::X25, Reg::X26, Reg::SpZr, 64);
        self.ldp(Reg::X23, Reg::X24, Reg::SpZr, 48);
        self.ldp(Reg::X21, Reg::X22, Reg::SpZr, 32);
        self.ldp(Reg::X19, Reg::X20, Reg::SpZr, 16);
        if frame_size <= 504 {
            self.ldp_post(Reg::Fp, Reg::Lr, Reg::SpZr, frame_size as i32);
        } else {
            self.ldp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
            self.add_imm(Reg::SpZr, Reg::SpZr, frame_size as u16);
        }
        self.ret();
    }

    /// Emit compact prologue for `ObjFactoryInt` (FP/LR + X19..X22).
    pub(crate) fn emit_factory_prologue(&mut self) {
        self.sub_imm(Reg::SpZr, Reg::SpZr, 48);
        self.stp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
        self.mov_sp(Reg::Fp, Reg::SpZr);
        self.stp(Reg::X19, Reg::X20, Reg::SpZr, 16);
        self.stp(Reg::X21, Reg::X22, Reg::SpZr, 32);
    }

    /// Emit compact epilogue for `ObjFactoryInt`.
    pub(crate) fn emit_factory_epilogue(&mut self) {
        self.ldp(Reg::X21, Reg::X22, Reg::SpZr, 32);
        self.ldp(Reg::X19, Reg::X20, Reg::SpZr, 16);
        self.ldp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
        self.add_imm(Reg::SpZr, Reg::SpZr, 48);
        self.ret();
    }

    /// Signed 64-bit multiply `dst = lhs * rhs`, jumping to `deopt` on overflow.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mul_checked(
        &mut self,
        dst: Reg,
        lhs: Reg,
        rhs: Reg,
        tmp1: Reg,
        tmp2: Reg,
        tmp3: Reg,
        deopt: Label,
    ) {
        self.mul(tmp1, lhs, rhs);
        self.smulh(tmp2, lhs, rhs);
        self.asr_imm(tmp3, tmp1, 63);
        self.cmp(tmp2, tmp3);
        self.b_cond(Cond::Ne, deopt);
        self.mov(dst, tmp1);
    }

    /// Signed 64-bit modulo `dst = lhs % rhs`, jumping to `deopt` on `rhs == 0`
    /// or `i64::MIN % -1`.
    pub(crate) fn smod_checked(&mut self, dst: Reg, lhs: Reg, rhs: Reg, tmp: Reg, deopt: Label) {
        self.cbz(rhs, deopt);
        let ok = self.label();
        self.adds_imm(tmp, rhs, 1);
        self.b_cond(Cond::Ne, ok);
        self.mov_imm64(tmp, i64::MIN as u64);
        self.cmp(lhs, tmp);
        self.b_cond(Cond::Eq, deopt);
        self.bind(ok);
        self.sdiv(tmp, lhs, rhs);
        self.msub(dst, tmp, rhs, lhs);
    }

    /// Compare `dn` against `0.0`: sets flags so `Cond::Eq` iff `dn == ±0.0`
    /// and `Cond::Ne` iff `dn != 0.0` (including NaN).
    pub(crate) fn fcmp_zero_test(&mut self, dn: FReg, _tmp: Reg) {
        self.fcmp_d_zero(dn);
    }

    /// Compare `dn` and `dm` for PHP float comparison `code`, returning the
    /// exact IEEE-754 / NaN-safe branch `Cond` (whose `.invert()` is also exact).
    pub(crate) fn fcmp_cond(
        &mut self,
        code: crate::opcode::Opcode,
        dn: FReg,
        dm: FReg,
        _tmp1: Reg,
        _tmp2: Reg,
    ) -> Option<Cond> {
        self.fcmp_d(dn, dm);
        Some(match code {
            crate::opcode::Opcode::IsSmaller => Cond::Mi,
            crate::opcode::Opcode::IsSmallerOrEqual => Cond::Ls,
            crate::opcode::Opcode::IsIdentical | crate::opcode::Opcode::IsEqual => Cond::Eq,
            crate::opcode::Opcode::IsNotIdentical | crate::opcode::Opcode::IsNotEqual => Cond::Ne,
            _ => return None,
        })
    }

    /// Truncate `dn` to `i64` in `dst`, jumping to `deopt` on NaN, Inf, or out-of-range.
    pub(crate) fn f64_to_i64_checked(
        &mut self,
        dst: Reg,
        dn: FReg,
        ftmp: FReg,
        tmp: Reg,
        deopt: Label,
    ) {
        self.fmov_imm(ftmp, tmp, -9223372036854775808.0_f64);
        self.fcmp_d(dn, ftmp);
        self.b_cond(Cond::Lt, deopt);
        self.fmov_imm(ftmp, tmp, 9223372036854775808.0_f64);
        self.fcmp_d(dn, ftmp);
        self.b_cond(Cond::Hs, deopt);
        self.fcvtzs_x_d(dst, dn);
    }

    /// Set flags so `Cond::Eq` is unconditionally true and `Cond::Ne` is false.
    pub(crate) fn cmp_always_true(&mut self) {
        self.cmp(Reg::SpZr, Reg::SpZr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_masks_extract_fields_in_one_instruction() {
        let mut a = Assembler::new();
        for mask in [0, u64::MAX, 0x55, 0x8000_0000_0000_0001] {
            assert!(!a.and_immediate(Reg::X0, Reg::X0, mask));
        }
        assert!(a.code.is_empty());
        for mask in [0xffff, 0xffff_ffff, !0x3ffff, 0x7fff_ffff_ffff_ffff, 0x7800] {
            let mut a = Assembler::new();
            assert!(a.and_immediate(Reg::X0, Reg::X0, mask));
            assert_eq!(a.code.len(), 1);
            a.ret();
            let (code, _) = crate::jit::memory::emit_code(a.finish().unwrap()).unwrap();
            // SAFETY: the emitted leaf masks its sole integer argument in X0.
            let extract: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(code) };
            assert_eq!(extract(u64::MAX), mask);
            assert_eq!(extract(0x1234_5678_9abc_def0), mask & 0x1234_5678_9abc_def0);
        }
    }

    #[test]
    fn excluded_tag_guard_is_two_compares_and_one_branch() {
        let mut a = Assembler::new();
        let hit = a.label();
        a.branch_tag_except(Reg::X0, 24, 16, true, hit);
        assert_eq!(a.pos(), 3);
        a.bind(hit);
        assert!(a.finish().is_some());
    }

    #[test]
    fn helper_branch_range_and_alignment() {
        let pc = 0x2000_0000;
        assert_eq!(encode_bl(pc, pc - (1 << 27)), Some(0x9600_0000));
        assert_eq!(encode_bl(pc, pc + (1 << 27) - 4), Some(0x95ff_ffff));
        assert_eq!(encode_bl(pc, pc - (1 << 27) - 4), None);
        assert_eq!(encode_bl(pc, pc + (1 << 27)), None);
        assert_eq!(encode_bl(pc, pc + 2), None);
    }

    #[test]
    fn tail_branches_preserve_the_callers_link_even_through_a_veneer() {
        let mut a = Assembler::new();
        let base = 0x2000_0000;
        let far = 0x1_4000_0000;
        a.tail_call_abs(base - 4);
        a.tail_call_abs(far);
        a.call_abs(Reg::X16, far);
        let linked = a.finish().unwrap().link(base).unwrap();
        let word = |i: usize| u32::from_le_bytes(linked[i..i + 4].try_into().unwrap());
        assert_eq!(word(0), 0x17ff_ffff);
        assert_eq!(word(4), 0x1400_0003);
        assert_eq!(word(8), 0x9400_0002);
        assert_eq!(word(20), 0xd61f_0200);
    }

    #[test]
    fn near_and_distant_helpers_preserve_resume_offsets() {
        let mut a = Assembler::new();
        let resume = a.label();
        let base = 0x2000_0000;
        let far = 0x1_4000_0000;
        a.call_abs(Reg::X16, base - 4);
        a.bind(resume);
        a.call_abs(Reg::X16, far);
        a.call_abs(Reg::X16, far);
        let (code, offsets) = a.finish_with_labels(&[resume]).unwrap();
        let linked = code.link(base).unwrap();
        assert_eq!(offsets, [4]);
        assert_eq!(linked.len(), 32);
        let word = |i: usize| u32::from_le_bytes(linked[i..i + 4].try_into().unwrap());
        assert_eq!(word(0), 0x97ff_ffff);
        assert_eq!(word(4), 0x9400_0003);
        assert_eq!(word(8), 0x9400_0002);
        assert_eq!(word(16), 0x5800_0050);
        assert_eq!(word(20), 0xd61f_0200);
        assert_eq!(&linked[24..], &far.to_le_bytes());
    }
}
