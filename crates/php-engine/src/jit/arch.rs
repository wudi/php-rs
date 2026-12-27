//! Target architecture abstraction for the native JIT backend.
//!
//! Selects `asm_arm64` on AArch64 and `asm_x86_64` on x86_64, exposing unified
//! ABI register constants and stack-frame layout helpers so `loop_jit.rs` and
//! `func_jit.rs` share 100% of their analysis and code-generation logic.

#[cfg(target_arch = "aarch64")]
pub(crate) use super::asm_arm64::{Assembler, Cond, FReg, Label, Reg};
#[cfg(target_arch = "x86_64")]
pub(crate) use super::asm_x86_64::{Assembler, Cond, FReg, Label, Reg};

#[cfg(target_arch = "aarch64")]
mod target {
    use super::{FReg, Reg};

    pub(crate) const SP: Reg = Reg::SpZr;
    pub(crate) const ARG0: Reg = Reg::X0;
    pub(crate) const ARG1: Reg = Reg::X1;
    pub(crate) const ARG2: Reg = Reg::X2;
    pub(crate) const ARG3: Reg = Reg::X3;
    pub(crate) const ARG4: Reg = Reg::X4;
    pub(crate) const ARG5: Reg = Reg::X5;
    pub(crate) const RET0: Reg = Reg::X0;
    pub(crate) const RET1: Reg = Reg::X1;
    pub(crate) const CALL_TMP: Reg = Reg::X16;

    // Loop JIT register allocation (AAPCS64: X19..X28 & D8..D15 callee-saved).
    pub(crate) const LOOP_SLOTS: Reg = Reg::X19;
    pub(crate) const LOOP_TIMEOUT: Reg = Reg::X20;
    pub(crate) const LOOP_CV_GPRS: &[Reg] = &[
        Reg::X21,
        Reg::X22,
        Reg::X23,
        Reg::X24,
        Reg::X25,
        Reg::X26,
        Reg::X27,
        Reg::X28,
    ];
    pub(crate) const LOOP_CV_FPRS: &[FReg] = &[
        FReg::D8,
        FReg::D9,
        FReg::D10,
        FReg::D11,
        FReg::D12,
        FReg::D13,
        FReg::D14,
        FReg::D15,
    ];
    pub(crate) const LOOP_TMP_GPRS: &[Reg] = &[
        Reg::X0,
        Reg::X1,
        Reg::X2,
        Reg::X3,
        Reg::X4,
        Reg::X5,
        Reg::X6,
        Reg::X7,
        Reg::X12,
        Reg::X13,
        Reg::X14,
        Reg::X15,
    ];
    pub(crate) const LOOP_TMP_FPRS: &[FReg] =
        &[FReg::D2, FReg::D3, FReg::D4, FReg::D5, FReg::D6, FReg::D7];
    pub(crate) const LOOP_SCR0: Reg = Reg::X9;
    pub(crate) const LOOP_SCR1: Reg = Reg::X10;
    pub(crate) const LOOP_SCR2: Reg = Reg::X11;
    pub(crate) const LOOP_SCR3: Reg = Reg::X17;
    pub(crate) const FSCR0: FReg = FReg::D0;
    pub(crate) const FSCR1: FReg = FReg::D1;

    /// Saved area at `[sp + 0 .. sp + 160]` (FP/LR + X19..X28 + D8..D15).
    pub(crate) const LOOP_SAVE_BYTES: u32 = 160;

    // Function JIT register allocation.
    pub(crate) const FUNC_DEPTH: Reg = Reg::X19;
    pub(crate) const FUNC_TIMEOUT: Reg = Reg::X20;
    pub(crate) const FUNC_ALLOC_GPRS: &[Reg] = &[
        Reg::X21,
        Reg::X22,
        Reg::X23,
        Reg::X24,
        Reg::X25,
        Reg::X26,
        Reg::X27,
        Reg::X28,
    ];
    pub(crate) const FUNC_SCR0: Reg = Reg::X9;
    pub(crate) const FUNC_SCR1: Reg = Reg::X10;
    pub(crate) const FUNC_SCR2: Reg = Reg::X11;
    pub(crate) const FUNC_SCR3: Reg = Reg::X12;
    pub(crate) const FUNC_SCR4: Reg = Reg::X13;
    pub(crate) const FUNC_SCR5: Reg = Reg::X14;
    /// Saved area at `[sp + 0 .. sp + 96]` (FP/LR + X19..X28).
    pub(crate) const FUNC_SAVE_BYTES: u32 = 96;

    pub(crate) const FACTORY_D: Reg = Reg::X21;
    pub(crate) const FACTORY_LEFT: Reg = Reg::X22;

    // General Method JIT callee-saved register allocation (reuses `emit_func_prologue`).
    pub(crate) const MJ_VM: Reg = Reg::X19;
    pub(crate) const MJ_SLOTS: Reg = Reg::X20;
    pub(crate) const MJ_THIS: Reg = Reg::X21;
    pub(crate) const MJ_TIMEOUT: Reg = Reg::X22;
    pub(crate) const MJ_THIS_PROPS: Reg = Reg::X23;
    pub(crate) const MJ_FI: Option<Reg> = Some(Reg::X24);
    pub(crate) const MJ_OUT_RET: Option<Reg> = Some(Reg::X25);
    pub(crate) const MJ_LITS: Option<Reg> = Some(Reg::X26);
    pub(crate) const MJ_STACK_HDR: Option<Reg> = Some(Reg::X27);
    pub(crate) const MJ_SAVED_SP: Option<Reg> = Some(Reg::X28);
    pub(crate) const MJ_SCR0: Reg = Reg::X9;
    pub(crate) const MJ_SCR1: Reg = Reg::X10;
    pub(crate) const MJ_SCR2: Reg = Reg::X11;
    pub(crate) const MJ_SCR3: Reg = Reg::X12;
    pub(crate) const MJ_SCR4: Reg = Reg::X13;
    pub(crate) const MJ_SCR5: Reg = Reg::X14;
    pub(crate) const MJ_SAVE_BYTES: u32 = FUNC_SAVE_BYTES;

    #[inline]
    pub(crate) const fn align_frame_size(raw_end: u32) -> u32 {
        raw_end.next_multiple_of(16)
    }
}

#[cfg(target_arch = "x86_64")]
mod target {
    use super::{FReg, Reg};

    pub(crate) const SP: Reg = Reg::Rsp;
    pub(crate) const ARG0: Reg = Reg::Rdi;
    pub(crate) const ARG1: Reg = Reg::Rsi;
    pub(crate) const ARG2: Reg = Reg::Rdx;
    pub(crate) const ARG3: Reg = Reg::Rcx;
    pub(crate) const ARG4: Reg = Reg::R8;
    pub(crate) const ARG5: Reg = Reg::R9;
    pub(crate) const RET0: Reg = Reg::Rax;
    pub(crate) const RET1: Reg = Reg::Rdx;
    pub(crate) const CALL_TMP: Reg = Reg::R11;

    // Loop JIT register allocation (System V AMD64: RBX, R12..R15 callee-saved;
    // XMM2..XMM15 live purely inside the C-call-free loop body).
    pub(crate) const LOOP_SLOTS: Reg = Reg::Rbx;
    pub(crate) const LOOP_TIMEOUT: Reg = Reg::R12;
    pub(crate) const LOOP_CV_GPRS: &[Reg] = &[Reg::R13, Reg::R14, Reg::R15];
    pub(crate) const LOOP_CV_FPRS: &[FReg] = &[
        FReg::Xmm2,
        FReg::Xmm3,
        FReg::Xmm4,
        FReg::Xmm5,
        FReg::Xmm6,
        FReg::Xmm7,
        FReg::Xmm8,
        FReg::Xmm9,
    ];
    pub(crate) const LOOP_TMP_GPRS: &[Reg] = &[Reg::Rdi, Reg::Rsi, Reg::R8, Reg::R9];
    pub(crate) const LOOP_TMP_FPRS: &[FReg] = &[
        FReg::Xmm10,
        FReg::Xmm11,
        FReg::Xmm12,
        FReg::Xmm13,
        FReg::Xmm14,
        FReg::Xmm15,
    ];
    pub(crate) const LOOP_SCR0: Reg = Reg::Rax;
    pub(crate) const LOOP_SCR1: Reg = Reg::Rcx;
    pub(crate) const LOOP_SCR2: Reg = Reg::Rdx;
    pub(crate) const LOOP_SCR3: Reg = Reg::R10;
    pub(crate) const FSCR0: FReg = FReg::Xmm0;
    pub(crate) const FSCR1: FReg = FReg::Xmm1;

    /// Pushes live above `[rsp + 0]`, so locals start right at offset 0.
    pub(crate) const LOOP_SAVE_BYTES: u32 = 0;

    // Function JIT register allocation.
    pub(crate) const FUNC_DEPTH: Reg = Reg::Rbx;
    pub(crate) const FUNC_TIMEOUT: Reg = Reg::R12;
    pub(crate) const FUNC_ALLOC_GPRS: &[Reg] = &[Reg::R13, Reg::R14, Reg::R15];
    pub(crate) const FUNC_SCR0: Reg = Reg::Rax;
    pub(crate) const FUNC_SCR1: Reg = Reg::Rcx;
    pub(crate) const FUNC_SCR2: Reg = Reg::Rdx;
    pub(crate) const FUNC_SCR3: Reg = Reg::R10;
    pub(crate) const FUNC_SCR4: Reg = Reg::R11;
    pub(crate) const FUNC_SCR5: Reg = Reg::R8;
    pub(crate) const FUNC_SAVE_BYTES: u32 = 0;

    pub(crate) const FACTORY_D: Reg = Reg::R13;
    pub(crate) const FACTORY_LEFT: Reg = Reg::R14;

    // General Method JIT callee-saved register allocation (reuses `emit_func_prologue`).
    pub(crate) const MJ_VM: Reg = Reg::Rbx;
    pub(crate) const MJ_SLOTS: Reg = Reg::R12;
    pub(crate) const MJ_THIS: Reg = Reg::R13;
    pub(crate) const MJ_TIMEOUT: Reg = Reg::R14;
    pub(crate) const MJ_THIS_PROPS: Reg = Reg::R15;
    pub(crate) const MJ_FI: Option<Reg> = None;
    pub(crate) const MJ_OUT_RET: Option<Reg> = None;
    pub(crate) const MJ_LITS: Option<Reg> = None;
    pub(crate) const MJ_STACK_HDR: Option<Reg> = None;
    pub(crate) const MJ_SAVED_SP: Option<Reg> = None;
    pub(crate) const MJ_SCR0: Reg = Reg::Rax;
    pub(crate) const MJ_SCR1: Reg = Reg::Rcx;
    pub(crate) const MJ_SCR2: Reg = Reg::Rdx;
    pub(crate) const MJ_SCR3: Reg = Reg::R10;
    pub(crate) const MJ_SCR4: Reg = Reg::R11;
    pub(crate) const MJ_SCR5: Reg = Reg::R8;
    pub(crate) const MJ_SAVE_BYTES: u32 = FUNC_SAVE_BYTES;

    /// After `call` (-8) + 6 pushes (`rbp, rbx, r12..r15` = -48), `rsp % 16 == 8`.
    /// Subtracting `frame_size` with `frame_size % 16 == 8` guarantees 16-byte
    /// alignment at every nested `call`!
    #[inline]
    pub(crate) const fn align_frame_size(raw_end: u32) -> u32 {
        let n = if raw_end < 8 { 8 } else { raw_end };
        if n % 16 <= 8 {
            (n & !15) + 8
        } else {
            ((n + 15) & !15) + 8
        }
    }
}

pub(crate) use target::*;
