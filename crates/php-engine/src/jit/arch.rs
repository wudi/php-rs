//! Target architecture abstraction for the native JIT backend.
//!
//! Selects `asm_arm64` on AArch64 and `asm_x86_64` on x86_64, exposing unified
//! ABI registers, call targets and stack layouts for all native tiers.

#[cfg(target_arch = "aarch64")]
pub(crate) use super::asm_arm64::{Assembler, Code, Cond, FReg, Label, Reg};
#[cfg(target_arch = "x86_64")]
pub(crate) use super::asm_x86_64::{Assembler, Code, Cond, FReg, Label, Reg};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
unsafe extern "C" {
    fn pthread_jit_write_protect_np(enabled: libc::c_int);
    fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
}

#[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
unsafe extern "C" {
    fn __clear_cache(start: *mut libc::c_void, end: *mut libc::c_void);
}

/// The arena can reuse addresses after a request. On macOS x86_64, publish
/// whole pages with an explicit write-to-execute transition so translated
/// code never observes a partially rewritten block. No live entry shares a
/// page with a later emission, even when a protection change fails.
impl Code {
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    pub(super) fn alignment() -> usize {
        static PAGE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *PAGE.get_or_init(|| {
            // SAFETY: sysconf takes a system configuration selector.
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            usize::try_from(page)
                .ok()
                .filter(|n| n.is_power_of_two())
                .unwrap_or(16384)
        })
    }

    #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
    pub(super) fn alignment() -> usize {
        16
    }

    pub(super) fn mapping() -> (libc::c_int, libc::c_int) {
        let prot = libc::PROT_READ | libc::PROT_WRITE;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
        #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
        let prot = prot | libc::PROT_EXEC;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let flags = flags | libc::MAP_JIT;
        (prot, flags)
    }

    /// # Safety
    /// The destination is an exclusive, aligned arena range covering bytes.
    /// It contains no live entry and cannot overlap the source.
    pub(super) unsafe fn publish(dst: *mut u8, bytes: &[u8]) -> Option<()> {
        let len = bytes.len();
        // SAFETY: the arena reserves this range until the last owner retires.
        unsafe {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            pthread_jit_write_protect_np(0);
            #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
            if libc::mprotect(dst.cast(), len, libc::PROT_READ | libc::PROT_WRITE) != 0 {
                return None;
            }

            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len);

            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                pthread_jit_write_protect_np(1);
                sys_icache_invalidate(dst.cast(), len);
            }
            #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
            if libc::mprotect(dst.cast(), len, libc::PROT_READ | libc::PROT_EXEC) != 0 {
                return None;
            }
            #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
            __clear_cache(dst.cast(), dst.add(len).cast());
        }
        Some(())
    }
}

/// Native probes are available only when the VM publishes both live
/// invalidation state and verified offsets. Other backends use the bridges.
pub(super) struct RequestProbe<'a> {
    pub(super) cache: &'a std::cell::OnceCell<usize>,
    pub(super) signals: &'static std::sync::atomic::AtomicUsize,
    pub(super) frame_offsets: (u32, u32),
    pub(super) max_frames: usize,
    pub(super) timer_offset: usize,
}

#[cfg(target_arch = "aarch64")]
pub(super) fn request_probe<'a>(vm: &'a crate::vm::Vm<'_>) -> Option<RequestProbe<'a>> {
    let frame_offsets = super::abi::frame_offsets(&vm.frames)?;
    if !vm.timer.armed() {
        vm.timer.needs_check.set(false);
    }
    Some(RequestProbe {
        cache: &vm.jit_code.leaf_context,
        signals: &super::abi::SIGNAL_GUARD,
        frame_offsets,
        max_frames: crate::vm::JIT_MAX_FRAMES,
        timer_offset: std::mem::offset_of!(crate::vm::VmState, timer.needs_check),
    })
}

#[cfg(target_arch = "x86_64")]
pub(super) fn request_probe<'a>(_vm: &'a crate::vm::Vm<'_>) -> Option<RequestProbe<'a>> {
    None
}

#[cfg(target_arch = "aarch64")]
pub(super) fn timer_guard(vm: &crate::vm::Vm<'_>) -> Option<*const bool> {
    if !vm.timer.armed() {
        vm.timer.needs_check.set(false);
    }
    Some(vm.timer.needs_check.as_ptr())
}

#[cfg(target_arch = "x86_64")]
pub(super) fn timer_guard(_vm: &crate::vm::Vm<'_>) -> Option<*const bool> {
    None
}

impl super::abi::ZvalAbi {
    pub(super) fn reference_sources(&self) -> Option<(u32, u32)> {
        #[cfg(target_arch = "aarch64")]
        {
            self.zref_sources
        }
        #[cfg(target_arch = "x86_64")]
        {
            None
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Unbound,
    Local(usize),
    Call(usize),
}

impl Assembler {
    /// Finish a call-free send sequence before setting up ARG0 and ARG5.
    /// AArch64 already holds the target and receiver in their final registers.
    pub(super) fn finish_sends(&mut self, live_receiver: bool) {
        if MJ_SEND_ENTRY != CALL_TMP {
            self.mov(CALL_TMP, MJ_SEND_ENTRY);
        }
        if live_receiver && MJ_SEND_THIS != ARG2 {
            self.mov(ARG2, MJ_SEND_THIS);
        }
    }

    /// Extract a field, materializing the mask only if it cannot be encoded.
    pub(super) fn and_mask(&mut self, dst: Reg, src: Reg, mask: u64, scratch: Reg) {
        debug_assert_ne!(src, scratch);
        if !self.and_immediate(dst, src, mask) {
            self.mov_imm64(scratch, mask);
            self.and(dst, src, scratch);
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod target {
    use super::{FReg, Reg};

    pub(crate) const CALLER_SP_OFFSET: u32 = 0;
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
    pub(crate) const LOOP_FPRS_PRESERVED: bool = true;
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
    pub(crate) const MJ_SEND_SLOTS: Reg = MJ_SCR0;
    pub(crate) const MJ_SEND_ENTRY: Reg = CALL_TMP;
    pub(crate) const MJ_SEND_THIS: Reg = ARG2;
    pub(crate) const MJ_SAVE_BYTES: u32 = FUNC_SAVE_BYTES;

    #[inline]
    pub(crate) const fn align_frame_size(raw_end: u32) -> u32 {
        raw_end.next_multiple_of(16)
    }
}

#[cfg(target_arch = "x86_64")]
mod target {
    use super::{FReg, Reg};

    // CALL pushes the return address below the caller's scratch packet.
    pub(crate) const CALLER_SP_OFFSET: u32 = 8;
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
    pub(crate) const LOOP_FPRS_PRESERVED: bool = false;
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
    // Inline sends load the value into RAX:RDX. RSI is already the
    // destination for the child slot base in the native call ABI.
    pub(crate) const MJ_SEND_SLOTS: Reg = ARG1;
    // R11 and RDX are scratch during a send. Borrow two argument registers
    // until the last value is in place, then install the final ABI arguments.
    pub(crate) const MJ_SEND_ENTRY: Reg = ARG5;
    pub(crate) const MJ_SEND_THIS: Reg = ARG0;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::memory::emit_code;

    #[test]
    fn inline_sends_keep_the_slot_base_and_value_pair_live() {
        let live = [MJ_SEND_SLOTS, RET0, RET1];
        for (index, reg) in live.iter().enumerate() {
            assert!(!live[..index].contains(reg));
            assert!(![MJ_SCR3, MJ_SCR4, MJ_SCR5].contains(reg));
        }
    }

    #[test]
    fn direct_call_registers_survive_inline_sends() {
        for reg in [MJ_SEND_ENTRY, MJ_SEND_THIS] {
            assert!(
                ![
                    MJ_SEND_SLOTS,
                    RET0,
                    RET1,
                    MJ_SCR0,
                    MJ_SCR1,
                    MJ_SCR2,
                    MJ_SCR3,
                    MJ_SCR4,
                    MJ_SCR5
                ]
                .contains(&reg)
            );
        }
        assert_ne!(MJ_SEND_ENTRY, MJ_SEND_THIS);
        assert_ne!(MJ_SEND_THIS, CALL_TMP);
        assert!(![MJ_SCR1, MJ_SCR2, MJ_SCR3].contains(&RET0));
    }

    #[test]
    fn send_handoff_preserves_target_and_receiver_until_the_call() {
        extern "C" fn callee(
            vm: u64,
            slots: u64,
            this: u64,
            timeout: u64,
            info: u64,
            out: u64,
        ) -> u64 {
            vm + 10 * slots + 100 * this + 1000 * timeout + 10000 * info + 100000 * out
        }
        let frame = align_frame_size(MJ_SAVE_BYTES + 16);
        let mut a = Assembler::new();
        a.emit_func_prologue(frame);
        a.mov_imm64(MJ_SEND_ENTRY, callee as *const () as usize as u64);
        a.mov_imm64(MJ_SEND_THIS, 3);
        for reg in [
            RET0, RET1, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5,
        ] {
            a.mov_imm64(reg, 0);
        }
        a.mov_imm64(MJ_SEND_SLOTS, 2);
        a.mov(ARG1, MJ_SEND_SLOTS);
        a.finish_sends(true);
        a.mov_imm64(ARG0, 1);
        a.mov_imm64(ARG3, 4);
        a.mov_imm64(ARG4, 5);
        a.mov_imm64(ARG5, 6);
        a.blr(CALL_TMP);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: The generated wrapper has no inputs and calls the six-word C ABI.
        let call: extern "C" fn() -> u64 = unsafe { std::mem::transmute(entry) };
        assert_eq!(call(), 654321);
    }

    #[test]
    fn stub_call_preserves_the_caller_packet_and_return_address() {
        extern "C" fn increment(value: u64) -> u64 {
            value + 1
        }
        let mut stub = Assembler::new();
        stub.ldr(ARG0, SP, CALLER_SP_OFFSET + MJ_SAVE_BYTES);
        stub.call_from_stub(increment as *const () as usize, MJ_SAVE_BYTES + 8);
        stub.ret();
        let (entry, _) = emit_code(stub.finish().unwrap()).unwrap();

        let frame = align_frame_size(MJ_SAVE_BYTES + 16);
        let mut a = Assembler::new();
        a.emit_func_prologue(frame);
        a.str(ARG0, SP, MJ_SAVE_BYTES);
        a.mov_imm64(ARG0, 0);
        let label = a.call_label(entry.addr());
        a.bl(label);
        a.ldr(MJ_SCR3, SP, MJ_SAVE_BYTES);
        a.add(RET0, RET0, MJ_SCR3);
        a.emit_func_epilogue(frame);
        let (caller, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: Both entries use the target C ABI and the caller owns the packet.
        let call: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(caller) };
        assert_eq!(call(41), 83);
    }

    #[test]
    fn stub_byte_comparison_handles_empty_and_partial_words() {
        let mut a = Assembler::new();
        a.enter_stub(MJ_SLOTS);
        a.cmp_bytes();
        a.cset(RET0, Cond::Eq);
        a.leave_stub(MJ_SLOTS);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: ARG2 and ARG3 each point to at least ARG4 initialized bytes.
        let compare: extern "C" fn(usize, usize, *const u8, *const u8, usize) -> usize =
            unsafe { std::mem::transmute(entry) };
        let left = [0xab; 64];
        for len in 0..=left.len() {
            let mut right = left;
            let test = |right: &[u8]| compare(0, 0, left.as_ptr(), right.as_ptr(), len);
            assert_eq!(test(&right), 1);
            if len != 0 {
                right[len - 1] = 0;
                assert_eq!(test(&right), 0);
            }
        }
    }

    #[test]
    fn compare_immediates_preserves_all_class_id_bits() {
        for value in [0, 127, 128, 4095, 4096, 0x8000_0001, u32::MAX] {
            let mut a = Assembler::new();
            a.cmp_u32(ARG0, value, MJ_SCR3);
            a.cset(RET0, Cond::Eq);
            a.ret();
            let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
            // SAFETY: This leaf takes a single integer and returns 0 or 1.
            let equal: extern "C" fn(u32) -> u32 = unsafe { std::mem::transmute(entry) };
            assert_eq!(equal(value), 1);
            assert_eq!(equal(value ^ (1 << 31)), 0);
            assert_eq!(equal(value ^ 1), 0);
        }
    }
}
