//! Native AArch64 & x86_64 Tier-1 JIT compiler for `php-engine`.
//!
//! Architecture:
//! - `memory`: executable `MAP_JIT` / RWX code arena outside PHP's request heap.
//! - `asm_arm64` / `asm_x86_64`: zero-dependency native macro-assemblers with label patching.
//! - `arch`: target ABI register constants and stack-frame helpers.
//! - `abi`: runtime-verified `Zval`/`ArraySlot` layout constants and safe C-ABI bridges.
//! - `loop_jit`: OSR hot-loop compiler with unboxed register promotion, LICM, and inlining.
//! - `func_jit`: standalone native function/method compiler with direct native calls & PICs.
//!
//! On WASI and other targets, `OpArrayJit` compiles to a zero-overhead stub.

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod abi;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod arch;
#[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
pub(crate) mod asm_arm64;
#[cfg(all(not(target_os = "wasi"), target_arch = "x86_64"))]
pub(crate) mod asm_x86_64;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod func_jit;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod loop_jit;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod memory;

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use std::cell::{Cell, RefCell};
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use std::sync::OnceLock;

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use crate::func::FuncRef;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use crate::object::ZObj;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use crate::opcode::{Op, OpArray, Opcode, Operand};
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use crate::vm::Vm;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use crate::zval::Zval;

#[cfg(test)]
static TEST_COMPILED_LOOPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static TEST_COMPILED_FUNCS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Iterations before OSR compiles a hot loop.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
const LOOP_HOT_THRESHOLD: u16 = 8;

/// Calls before Method/Function JIT compiles a hot user function.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
const FUNC_HOT_THRESHOLD: u16 = 4;

/// Budget given to JIT loops when no execution timer or async interrupt is armed.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
const UNARMED_JIT_BUDGET: u64 = 1 << 28;

/// Check whether the native JIT tier is enabled (`PHPRS_JIT=0` disables it).
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[inline(always)]
pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PHPRS_JIT")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false") && !v.eq_ignore_ascii_case("off"))
            .unwrap_or(true)
    })
}

#[cfg(not(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
#[inline(always)]
#[allow(dead_code)]
pub(crate) fn enabled() -> bool {
    false
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[derive(Clone, Copy)]
enum LoopState {
    Cold,
    Compiled(loop_jit::LoopEntryFn),
    Unsupported,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
struct LoopSlot {
    header_ip: u32,
    backedge_ip: u32,
    hits: u16,
    fails: u8,
    recompiles: u8,
    /// Pointer to the `Func` of the last `InitDynamicCall` closure that failed
    /// to compile in this loop so we don't retry the same non-inlinable closure.
    last_failed_closure: usize,
    state: LoopState,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[derive(Clone, Copy)]
enum FuncState {
    Cold,
    Compiled(func_jit::CompiledFunc),
    Unsupported,
}

/// Request-local JIT compilation cache attached to `SharedOpArray`.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) struct OpArrayJit {
    has_loops: bool,
    dirty: Cell<bool>,
    loops: RefCell<Vec<LoopSlot>>,
    func_hits: Cell<u16>,
    func_state: Cell<FuncState>,
    pic_recompiles: Cell<u8>,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
impl OpArrayJit {
    /// Scan bytecode once at `OpArrayRef` creation to record all loop headers
    /// `(header_ip, max_backedge_ip)`. Zero allocation for loop-free functions!
    pub(crate) fn for_ops(ops: &[Op]) -> Self {
        if !enabled() {
            return Self {
                has_loops: false,
                dirty: Cell::new(false),
                loops: RefCell::new(Vec::new()),
                func_hits: Cell::new(0),
                func_state: Cell::new(FuncState::Unsupported),
                pic_recompiles: Cell::new(0),
            };
        }
        let mut found: Vec<LoopSlot> = Vec::new();
        for (ip, op) in ops.iter().enumerate() {
            let target = match op.code {
                Opcode::Jmp | Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx => {
                    let t = op.jmp as usize;
                    (t <= ip).then_some(t)
                }
                _ => None,
            };
            if let Some(header) = target {
                if let Some(slot) = found.iter_mut().find(|s| s.header_ip as usize == header) {
                    if ip as u32 > slot.backedge_ip {
                        slot.backedge_ip = ip as u32;
                    }
                } else {
                    found.push(LoopSlot {
                        header_ip: header as u32,
                        backedge_ip: ip as u32,
                        hits: 0,
                        fails: 0,
                        recompiles: 0,
                        last_failed_closure: 0,
                        state: LoopState::Cold,
                    });
                }
            }
        }
        let has_loops = !found.is_empty();
        Self {
            has_loops,
            dirty: Cell::new(false),
            loops: RefCell::new(found),
            func_hits: Cell::new(0),
            func_state: Cell::new(FuncState::Cold),
            pic_recompiles: Cell::new(0),
        }
    }

    #[inline(always)]
    pub(crate) fn has_loops(&self) -> bool {
        self.has_loops
    }

    /// Return the native entry point if this `OpArray` is already compiled as a
    /// 0-arg `ObjMethodInt` for `ce_id` (used to link cross-class PIC arms).
    #[inline]
    pub(crate) fn compiled_obj_method_zero_arg(
        &self,
        ce_id: crate::class::ClassId,
    ) -> Option<func_jit::ObjMethodEntry> {
        match self.func_state.get() {
            FuncState::Compiled(func_jit::CompiledFunc::ObjMethodInt {
                entry,
                expected_ce_id,
                num_params: 0,
            }) if expected_ce_id == ce_id => Some(entry),
            _ => None,
        }
    }

    /// Clear compiled code & counters when a preloaded `OpArray` is reset
    /// between requests (invalidates request-scoped `ClassId`/`Func` pointers).
    #[inline]
    pub(crate) fn clear(&self) {
        if self.dirty.replace(false) {
            for slot in self.loops.borrow_mut().iter_mut() {
                slot.hits = 0;
                slot.fails = 0;
                slot.recompiles = 0;
                slot.last_failed_closure = 0;
                slot.state = LoopState::Cold;
            }
            self.func_hits.set(0);
            self.pic_recompiles.set(0);
            self.func_state.set(if enabled() {
                FuncState::Cold
            } else {
                FuncState::Unsupported
            });
        }
    }

    /// Execute a hot user function/method via native ARM64 JIT when eligible
    /// (`args` are already materialized in a `Call`'s argument slice).
    #[inline]
    pub(crate) fn try_call_func(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &OpArray,
        this_obj: Option<&ZObj>,
        args: &mut [Zval],
    ) -> Option<Zval> {
        let compiled = self.get_or_compile_func(func, oa, this_obj)?;
        self.invoke_compiled_func(vm, compiled, this_obj, args)
    }

    /// Execute a hot user function/method from adjacent `SEND_*` ops in
    /// `try_function_at` / `try_method_at` without allocating a `Frame`!
    #[inline]
    pub(crate) fn try_call_sends(
        &self,
        vm: &Vm<'_>,
        fi: usize,
        func: &FuncRef,
        oa: &OpArray,
        this_obj: Option<&ZObj>,
        sends: &[Op],
    ) -> Option<Zval> {
        let compiled = self.get_or_compile_func(func, oa, this_obj)?;
        let frame = &vm.frames[fi];
        let caller_literals = &frame.oa.as_ref()?.literals;

        match compiled {
            func_jit::CompiledFunc::IntFunc {
                entry,
                num_params,
                returns_void,
                returns_bool,
            } => {
                if sends.len() != num_params as usize {
                    return None;
                }
                let mut iargs = [0i64; 4];
                for (idx, send) in sends.iter().enumerate() {
                    let val = match send.op1 {
                        Operand::Cv(i) => &frame.slots[i as usize],
                        Operand::Const(i) => &caller_literals[i as usize],
                        _ => return None,
                    };
                    let Zval::Long(n) = val else { return None };
                    iargs[idx] = *n;
                }
                let (depth, budget) = self.func_budgets(vm)?;
                let ret = unsafe { entry(depth, budget, iargs[0], iargs[1], iargs[2], iargs[3]) };
                if ret.status != 0 {
                    return None;
                }
                Some(if returns_void {
                    Zval::Null
                } else if returns_bool {
                    Zval::Bool(ret.value != 0)
                } else {
                    Zval::Long(ret.value)
                })
            }
            func_jit::CompiledFunc::ObjMethodInt {
                entry,
                expected_ce_id,
                num_params,
            } => {
                let obj = this_obj?;
                if obj.ce().id != expected_ce_id || sends.len() != num_params as usize {
                    return None;
                }
                let mut iargs = [0i64; 2];
                for (idx, send) in sends.iter().enumerate() {
                    let val = match send.op1 {
                        Operand::Cv(i) => &frame.slots[i as usize],
                        Operand::Const(i) => &caller_literals[i as usize],
                        _ => return None,
                    };
                    let Zval::Long(n) = val else { return None };
                    iargs[idx] = *n;
                }
                let (depth, budget) = self.func_budgets(vm)?;
                let ret = unsafe { entry(depth, budget, obj.as_ptr(), iargs[0], iargs[1]) };
                if ret.status != 0 {
                    self.note_obj_pic_deopt();
                    return None;
                }
                Some(Zval::Long(ret.value))
            }
            func_jit::CompiledFunc::ObjMethodArrayInt {
                entry,
                expected_ce_id,
            } => {
                let obj = this_obj?;
                if obj.ce().id != expected_ce_id || sends.len() != 1 {
                    return None;
                }
                let val = match sends[0].op1 {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &caller_literals[i as usize],
                    _ => return None,
                };
                let Zval::Arr(arr) = val else { return None };
                let (ptr, len) = arr.jit_packed_slice_ptr()?;
                let (depth, budget) = self.func_budgets(vm)?;
                let ret = unsafe { entry(depth, budget, obj.as_ptr(), ptr, len) };
                if ret.status != 0 {
                    return None;
                }
                Some(Zval::Long(ret.value))
            }
            func_jit::CompiledFunc::ObjFactoryInt { entry } => {
                if sends.len() != 1 {
                    return None;
                }
                let val = match sends[0].op1 {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &caller_literals[i as usize],
                    _ => return None,
                };
                let Zval::Long(n) = val else { return None };
                let (depth, budget) = self.func_budgets(vm)?;
                let ret = unsafe { entry(depth, budget, *n) };
                if ret.status != 0 {
                    return None;
                }
                let obj = unsafe { std::mem::transmute::<usize, ZObj>(ret.value as usize) };
                Some(Zval::Obj(obj))
            }
            func_jit::CompiledFunc::RefArrayIntFunc { .. } => None,
        }
    }

    #[inline(always)]
    fn func_budgets(&self, vm: &Vm<'_>) -> Option<(i64, i64)> {
        #[cfg(feature = "ext-parallel")]
        let parallel = vm.parallel_interrupt.is_some();
        #[cfg(not(feature = "ext-parallel"))]
        let parallel = false;
        if vm.timer.armed() || parallel || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            return None;
        }
        Some((8192, UNARMED_JIT_BUDGET as i64))
    }

    /// On a PIC miss inside an `ObjMethodInt`, revert to `Cold` with a cooldown
    /// window so the interpreter traverses down to the leaves and populates
    /// `oa.method_cache` with all polymorphic receiver classes before recompiling.
    #[inline]
    fn note_obj_pic_deopt(&self) {
        let count = self.pic_recompiles.get();
        if count < 6 {
            self.pic_recompiles.set(count + 1);
            self.func_hits.set(0);
            self.func_state.set(FuncState::Cold);
        }
    }

    #[inline]
    fn get_or_compile_func(
        &self,
        func: &FuncRef,
        oa: &OpArray,
        this_obj: Option<&ZObj>,
    ) -> Option<func_jit::CompiledFunc> {
        match self.func_state.get() {
            FuncState::Compiled(c) => Some(c),
            FuncState::Unsupported => None,
            FuncState::Cold => {
                self.dirty.set(true);
                let hits = self.func_hits.get().saturating_add(1);
                self.func_hits.set(hits);
                let threshold = if self.pic_recompiles.get() > 0 {
                    32
                } else {
                    FUNC_HOT_THRESHOLD
                };
                if hits < threshold {
                    return None;
                }
                match func_jit::compile_func(func, oa, this_obj) {
                    Some(c) => {
                        #[cfg(test)]
                        TEST_COMPILED_FUNCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        self.func_state.set(FuncState::Compiled(c));
                        Some(c)
                    }
                    None => {
                        self.func_state.set(FuncState::Unsupported);
                        None
                    }
                }
            }
        }
    }

    #[inline]
    fn invoke_compiled_func(
        &self,
        vm: &Vm<'_>,
        compiled: func_jit::CompiledFunc,
        this_obj: Option<&ZObj>,
        args: &mut [Zval],
    ) -> Option<Zval> {
        let (depth, budget) = self.func_budgets(vm)?;
        match compiled {
            func_jit::CompiledFunc::IntFunc {
                entry,
                num_params,
                returns_void,
                returns_bool,
            } => {
                if args.len() != num_params as usize {
                    return None;
                }
                let mut iargs = [0i64; 4];
                for (idx, val) in args.iter().enumerate() {
                    let Zval::Long(n) = val else { return None };
                    iargs[idx] = *n;
                }
                let ret = unsafe { entry(depth, budget, iargs[0], iargs[1], iargs[2], iargs[3]) };
                if ret.status != 0 {
                    return None;
                }
                Some(if returns_void {
                    Zval::Null
                } else if returns_bool {
                    Zval::Bool(ret.value != 0)
                } else {
                    Zval::Long(ret.value)
                })
            }
            func_jit::CompiledFunc::RefArrayIntFunc {
                entry,
                num_int_params,
                returns_void,
            } => {
                if args.len() != num_int_params as usize + 1 {
                    return None;
                }
                let mut iargs = [0i64; 2];
                for (idx, val) in args[1..].iter().enumerate() {
                    let Zval::Long(n) = val else { return None };
                    iargs[idx] = *n;
                }
                let (ptr, len) = func_jit::prepare_packed_long_array(&mut args[0])?;
                let ret = unsafe { entry(depth, budget, ptr, len, iargs[0], iargs[1]) };
                if ret.status != 0 {
                    return None;
                }
                Some(if returns_void {
                    Zval::Null
                } else {
                    Zval::Long(ret.value)
                })
            }
            func_jit::CompiledFunc::ObjMethodInt {
                entry,
                expected_ce_id,
                num_params,
            } => {
                let obj = this_obj?;
                if obj.ce().id != expected_ce_id || args.len() != num_params as usize {
                    return None;
                }
                let mut iargs = [0i64; 2];
                for (idx, val) in args.iter().enumerate() {
                    let Zval::Long(n) = val else { return None };
                    iargs[idx] = *n;
                }
                let ret = unsafe { entry(depth, budget, obj.as_ptr(), iargs[0], iargs[1]) };
                if ret.status != 0 {
                    self.note_obj_pic_deopt();
                    return None;
                }
                Some(Zval::Long(ret.value))
            }
            func_jit::CompiledFunc::ObjMethodArrayInt {
                entry,
                expected_ce_id,
            } => {
                let obj = this_obj?;
                if obj.ce().id != expected_ce_id || args.len() != 1 {
                    return None;
                }
                let Zval::Arr(arr) = &args[0] else {
                    return None;
                };
                let (ptr, len) = arr.jit_packed_slice_ptr()?;
                let ret = unsafe { entry(depth, budget, obj.as_ptr(), ptr, len) };
                if ret.status != 0 {
                    return None;
                }
                Some(Zval::Long(ret.value))
            }
            func_jit::CompiledFunc::ObjFactoryInt { entry } => {
                if args.len() != 1 {
                    return None;
                }
                let Zval::Long(n) = args[0] else {
                    return None;
                };
                let ret = unsafe { entry(depth, budget, n) };
                if ret.status != 0 {
                    return None;
                }
                let obj = unsafe { std::mem::transmute::<usize, ZObj>(ret.value as usize) };
                Some(Zval::Obj(obj))
            }
        }
    }

    /// Cheap backedge check called inside `'pure: loop`: returns `true` when
    /// `target` is ready to enter or compile via OSR.
    #[inline]
    pub(crate) fn should_osr_at_backedge(&self, target: usize) -> bool {
        if !self.has_loops {
            return false;
        }
        let mut loops = self.loops.borrow_mut();
        for slot in loops.iter_mut() {
            if slot.header_ip as usize == target {
                return match slot.state {
                    LoopState::Compiled(_) => true,
                    LoopState::Unsupported => false,
                    LoopState::Cold => {
                        self.dirty.set(true);
                        slot.hits = slot.hits.saturating_add(1);
                        slot.hits >= LOOP_HOT_THRESHOLD
                    }
                };
            }
        }
        false
    }

    /// Attempt to enter (or compile & enter) a JIT loop at `ip`.
    /// Returns `Some(next_ip)` when the JIT ran and made progress (updating
    /// `*timeout_countdown` if a timer is armed), or `None` to fall through to
    /// the interpreter at `ip`.
    #[inline]
    pub(crate) fn try_osr(
        &self,
        vm: &mut Vm<'_>,
        fi: usize,
        oa: &OpArray,
        ip: usize,
        timeout_countdown: &mut u32,
    ) -> Option<usize> {
        if !self.has_loops || vm.timer.armed() {
            return None;
        }
        let (slot_idx, backedge_ip, entry_fn, last_failed_closure) = {
            let mut loops = self.loops.borrow_mut();
            let idx = loops.iter().position(|s| s.header_ip as usize == ip)?;
            let slot = &mut loops[idx];
            match slot.state {
                LoopState::Unsupported => return None,
                LoopState::Compiled(f) => (idx, slot.backedge_ip as usize, Some(f), 0),
                LoopState::Cold => {
                    self.dirty.set(true);
                    slot.hits = slot.hits.saturating_add(1);
                    if slot.hits < LOOP_HOT_THRESHOLD {
                        return None;
                    }
                    (
                        idx,
                        slot.backedge_ip as usize,
                        None,
                        slot.last_failed_closure,
                    )
                }
            }
        };

        let entry = match entry_fn {
            Some(f) => f,
            None => {
                // If this loop failed on a specific `InitDynamicCall` closure, skip
                // recompiling while the same closure is still active!
                let cur_dyn_func = active_dynamic_closure_func(vm, fi, oa, ip, backedge_ip);
                if last_failed_closure != 0 && cur_dyn_func == last_failed_closure {
                    self.loops.borrow_mut()[slot_idx].hits = 0;
                    return None;
                }
                match loop_jit::compile_loop(vm, fi, oa, ip, backedge_ip) {
                    Some(f) => {
                        #[cfg(test)]
                        TEST_COMPILED_LOOPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        self.dirty.set(true);
                        let mut loops = self.loops.borrow_mut();
                        loops[slot_idx].fails = 0;
                        loops[slot_idx].last_failed_closure = 0;
                        loops[slot_idx].state = LoopState::Compiled(f);
                        f
                    }
                    None => {
                        self.dirty.set(true);
                        let mut loops = self.loops.borrow_mut();
                        let slot = &mut loops[slot_idx];
                        if cur_dyn_func != 0 && slot.recompiles < 32 {
                            // Polymorphic closure loop (e.g. `bench($body)`): remember this
                            // closure failed and only retry when a DIFFERENT closure arrives!
                            slot.last_failed_closure = cur_dyn_func;
                            slot.hits = 0;
                        } else {
                            slot.state = LoopState::Unsupported;
                        }
                        return None;
                    }
                }
            }
        };

        #[cfg(feature = "ext-parallel")]
        let parallel = vm.parallel_interrupt.is_some();
        #[cfg(not(feature = "ext-parallel"))]
        let parallel = false;
        let armed = vm.timer.armed() || parallel;
        let budget = if armed {
            u64::from(*timeout_countdown)
        } else {
            UNARMED_JIT_BUDGET
        };

        let slots_ptr = vm.frames[fi].slots.as_mut_ptr();
        let literals_ptr = oa.literals.as_ptr();
        let oa_ptr = oa as *const OpArray;
        let vm_ptr = vm as *mut Vm<'_>;

        let exit = unsafe { entry(vm_ptr, slots_ptr, literals_ptr, oa_ptr, fi, budget) };

        if armed {
            *timeout_countdown = exit.timeout_remaining.min(u64::from(u32::MAX)) as u32;
        } else if exit.timeout_remaining == 0 {
            *timeout_countdown = 0;
        }

        // If we deopted at the exact header IP without running out of budget,
        // fall through to the interpreter so it executes the failing op cleanly.
        if exit.next_ip == ip && exit.timeout_remaining > 0 {
            if exit.timeout_remaining == budget {
                let mut loops = self.loops.borrow_mut();
                let slot = &mut loops[slot_idx];
                slot.fails = slot.fails.saturating_add(1);
                if slot.fails >= 2 {
                    if slot.recompiles < 32 {
                        // Pre-header specialization miss (e.g., new closure or type):
                        // reset to Cold so it recompiles for the new specialization!
                        slot.recompiles += 1;
                        slot.fails = 0;
                        slot.hits = 0;
                        slot.state = LoopState::Cold;
                    } else {
                        slot.state = LoopState::Unsupported;
                    }
                }
            }
            return None;
        }
        Some(exit.next_ip)
    }
}

/// If `[header_ip..=backedge_ip]` contains an `InitDynamicCall` targeting a CV
/// closure, return that closure's `Func` pointer identity (or 0 otherwise).
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[inline]
fn active_dynamic_closure_func(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    header_ip: usize,
    backedge_ip: usize,
) -> usize {
    for op in &oa.ops[header_ip..=backedge_ip] {
        if op.code == Opcode::InitDynamicCall
            && let crate::opcode::Operand::Cv(cv) = op.op2
            && let Some(Zval::Obj(obj)) = vm.frames[fi].slots.get(cv as usize)
            && let Ok(extra) = obj.extra.try_borrow()
            && let crate::object::Extra::Closure(cl) = &*extra
        {
            return (&*cl.func as *const crate::func::Func) as usize;
        }
    }
    0
}

/// Zero-size stub for WASI and non-AArch64 targets.
#[cfg(not(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
pub(crate) struct OpArrayJit;

#[cfg(not(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
impl OpArrayJit {
    #[inline(always)]
    pub(crate) fn for_ops(_ops: &[crate::opcode::Op]) -> Self {
        Self
    }

    #[inline(always)]
    pub(crate) fn clear(&self) {}
}

#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod tests {
    use super::abi::ZvalAbi;
    use super::arch::{
        ARG0, Assembler, Cond, FSCR0, FSCR1, LOOP_SCR0, LOOP_SCR1, LOOP_SCR2, LOOP_TMP_FPRS, RET0,
    };
    use super::memory::emit_code;

    #[test]
    fn zval_abi_detects_valid_layout() {
        let abi = ZvalAbi::get();
        assert_eq!(abi.str_tag_limit, 16);
        assert!(abi.tag_long >= 16 && abi.tag_long < 32);
        assert!(abi.tag_double >= 16 && abi.tag_double < 32);
        assert!(abi.tag_bool >= 16 && abi.tag_bool < 32);
        assert!(abi.tag_arr >= 16 && abi.tag_arr < 32);
        assert!(abi.tag_obj >= 16 && abi.tag_obj < 32);
        assert!(abi.tag_ref >= 16 && abi.tag_ref < 32);
        assert!(abi.slot_size_16, "ArraySlot<Zval> should be 16 bytes");
        assert!(
            abi.zobj_fast_layout,
            "ZObject direct offsets should be detected"
        );
    }

    #[test]
    fn native_jit_executes_sum_loop_and_floats() {
        let mut a = Assembler::new();
        let loop_lbl = a.label();
        let done_lbl = a.label();
        a.movz(LOOP_SCR0, 0, 0);
        a.movz(LOOP_SCR1, 0, 0);
        a.bind(loop_lbl);
        a.cmp(LOOP_SCR1, ARG0);
        a.b_cond(Cond::Ge, done_lbl);
        a.add(LOOP_SCR0, LOOP_SCR0, LOOP_SCR1);
        a.add_imm(LOOP_SCR1, LOOP_SCR1, 1);
        a.b(loop_lbl);
        a.bind(done_lbl);
        a.mov(RET0, LOOP_SCR0);
        a.ret();
        let bytes = a.finish().expect("assemble");
        let code = emit_code(&bytes).expect("emit executable code");
        let f: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(code) };
        assert_eq!(f(100), 4950);
        assert_eq!(f(10_000), 49_995_000);

        let mut fa = Assembler::new();
        let f2 = LOOP_TMP_FPRS[0];
        fa.fmov_imm(FSCR1, LOOP_SCR2, 2.5);
        fa.fmov_imm(f2, LOOP_SCR2, 1.25);
        fa.fmul_d(FSCR0, FSCR0, FSCR1);
        fa.fadd_d(FSCR0, FSCR0, f2);
        fa.ret();
        let fbytes = fa.finish().expect("assemble fp");
        let fcode = emit_code(&fbytes).expect("emit fp code");
        let ff: extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(fcode) };
        assert!((ff(4.0) - 11.25).abs() < 1e-12);
    }

    fn eval_php(src: &str) -> String {
        let _guard = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let status = vm.run_stdin_source(src.as_bytes());
        assert_eq!(status, 0, "PHP test exited with {status}");
        String::from_utf8_lossy(&vm.take_output()).into_owned()
    }

    fn eval_php_assert_jit(src: &str, name: &str) -> String {
        let before = super::TEST_COMPILED_LOOPS.load(std::sync::atomic::Ordering::Relaxed);
        let out = eval_php(src);
        let after = super::TEST_COMPILED_LOOPS.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            after > before,
            "JIT did NOT compile loop for case `{name}` (before={before}, after={after})"
        );
        out
    }

    #[test]
    fn osr_loop_jit_end_to_end_correctness() {
        // 1. Arith loop + empty loop
        assert_eq!(
            eval_php_assert_jit(
                "<?php $s = 0; for ($i = 0; $i < 1000; $i++) { $s = $s + $i; } echo $s;",
                "arith_loop"
            ),
            "499500"
        );
        // 2. Integer overflow inside JIT loop must deopt cleanly to f64!
        assert_eq!(
            eval_php_assert_jit(
                "<?php $x = PHP_INT_MAX - 20; for ($i = 0; $i < 30; $i++) { $x = $x + 1; } echo is_float($x) ? 'float' : 'int';",
                "int_overflow"
            ),
            "float"
        );
        // 3. Mandelbrot nested 3-deep FP loop
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $w = 40; $h = 40; $sum = 0;
                for ($y = 0; $y < $h; $y++) {
                    $ci = 2.0 * $y / $h - 1.0;
                    for ($x = 0; $x < $w; $x++) {
                        $cr = 2.0 * $x / $w - 1.5;
                        $zr = 0.0; $zi = 0.0; $iter = 0;
                        while ($iter < 50) {
                            $zr2 = $zr * $zr; $zi2 = $zi * $zi;
                            if ($zr2 + $zi2 > 4.0) break;
                            $zi = 2.0 * $zr * $zi + $ci;
                            $zr = $zr2 - $zi2 + $cr;
                            $iter++;
                        }
                        $sum += $iter;
                    }
                }
                echo $sum;",
                "mandelbrot"
            ),
            "38956"
        );
        // 4. Sieve of Eratosthenes (packed bool array read/write)
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $n = 1000;
                $a = array_fill(0, $n + 1, true);
                $count = 0;
                for ($i = 2; $i <= $n; $i++) {
                    if ($a[$i]) {
                        $count++;
                        for ($j = $i * $i; $j <= $n; $j += $i) $a[$j] = false;
                    }
                }
                echo $count;",
                "sieve"
            ),
            "168"
        );
        // 5. Array read, write, reference write, count, strlen
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $a = [1, 2, 3, 4, 5, 6, 7, 8];
                $s = 0;
                for ($i = 0; $i < 100; $i++) {
                    $s = $s + $a[$i & 7] + count($a) + strlen('abc');
                }
                $b = [0];
                $ref =& $b;
                for ($i = 0; $i < 50; $i++) { $ref[0] = $i; }
                echo $s, ',', $b[0];",
                "array_ops"
            ),
            "1542,49"
        );
        // 6. Foreach (standalone & nested)
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $a = range(1, 50);
                $s = 0;
                for ($j = 0; $j < 20; $j++) {
                    foreach ($a as $v) { $s = $s + $v; }
                }
                echo $s;",
                "foreach"
            ),
            "25500"
        );
        // 7a. Declared prop read & write, dynamic prop write, static prop write, prop-dim write
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                class P1 { public int $v = 1; }
                $o = new P1(); $s = 0;
                for ($i = 0; $i < 50; $i++) { $s = $s + $o->v; }
                echo $s;",
                "prop_access"
            ),
            "50"
        );
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                class P2 { public int $v = 0; }
                $o = new P2();
                for ($i = 0; $i < 50; $i++) { $o->v = $i; }
                echo $o->v;",
                "prop_write"
            ),
            "49"
        );
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                #[AllowDynamicProperties]
                class P3 {}
                $o = new P3(); $o->v = 0;
                for ($i = 0; $i < 50; $i++) { $o->v = $i; }
                echo $o->v;",
                "dynamic_prop_write"
            ),
            "49"
        );
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                class P4 { public array $items = [0]; }
                $o = new P4();
                for ($i = 0; $i < 50; $i++) { $o->items[0] = $i; }
                echo $o->items[0];",
                "prop_dimension_write"
            ),
            "49"
        );
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                class P5 { public static int $sv = 0; }
                for ($i = 0; $i < 50; $i++) { P5::$sv = $i; }
                echo P5::$sv;",
                "static_prop_write"
            ),
            "49"
        );
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                function add2($a, $b) { $sum = $a; $sum += $b; return $sum; }
                $s = 0;
                for ($i = 0; $i < 50; $i++) { $s = add2($s, $i); }
                echo $s;",
                "inlined_func_call"
            ),
            "1225"
        );
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                class P6 { public $v = 1; function get() { return $this->v; } }
                $o = new P6(); $s = 0;
                for ($i = 0; $i < 50; $i++) { $s = $s + $o->get(); }
                echo $s;",
                "inlined_method_call"
            ),
            "50"
        );
        // 8. Division by zero inside JIT loop must throw DivisionByZeroError!
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $s = 0.0;
                try {
                    for ($i = 20; $i >= 0; $i--) {
                        $s = $s + 10.0 / $i;
                    }
                    echo 'no-err';
                } catch (DivisionByZeroError $e) {
                    echo 'div0';
                }",
                "div_by_zero"
            ),
            "div0"
        );
    }

    fn eval_php_assert_func_jit(src: &str, name: &str) -> String {
        let before = super::TEST_COMPILED_FUNCS.load(std::sync::atomic::Ordering::Relaxed);
        let out = eval_php(src);
        let after = super::TEST_COMPILED_FUNCS.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            after > before,
            "Func JIT did NOT compile for case `{name}` (before={before}, after={after})"
        );
        out
    }

    #[test]
    fn func_and_method_jit_end_to_end_correctness() {
        // 1. Recursive fib (direct `bl self_entry`)
        assert_eq!(
            eval_php_assert_func_jit(
                "<?php
                function fib($n) { return $n < 2 ? $n : fib($n - 1) + fib($n - 2); }
                echo fib(20);",
                "fib20"
            ),
            "6765"
        );
        // 2. Recursive quicksort with by-reference packed integer array
        assert_eq!(
            eval_php_assert_func_jit(
                "<?php
                function qsort(array &$a, int $lo, int $hi): void {
                    if ($lo >= $hi) return;
                    $p = $a[($lo + $hi) >> 1];
                    $i = $lo; $j = $hi;
                    while ($i <= $j) {
                        while ($a[$i] < $p) $i++;
                        while ($a[$j] > $p) $j--;
                        if ($i <= $j) {
                            $tmp = $a[$i]; $a[$i] = $a[$j]; $a[$j] = $tmp;
                            $i++; $j--;
                        }
                    }
                    if ($lo < $j) qsort($a, $lo, $j);
                    if ($i < $hi) qsort($a, $i, $hi);
                }
                $a = []; $x = 12345;
                for ($i = 0; $i < 400; $i++) { $x = ($x * 1103515245 + 12345) & 0x7fffffff; $a[] = $x; }
                $expected = $a; sort($expected);
                qsort($a, 0, count($a) - 1);
                echo ($a === $expected) ? 'sorted' : 'wrong';",
                "quicksort"
            ),
            "sorted"
        );
        // 3. Polymorphic OOP dispatch (`Add::eval` with PIC inlining `Lit::eval`!)
        assert_eq!(
            eval_php_assert_func_jit(
                "<?php
                interface Expr { public function eval(): int; }
                class Lit implements Expr {
                    public function __construct(public int $v) {}
                    public function eval(): int { return $this->v; }
                }
                class Add implements Expr {
                    public function __construct(public Expr $a, public Expr $b) {}
                    public function eval(): int { return $this->a->eval() + $this->b->eval(); }
                }
                function build(int $d): Expr {
                    return $d === 0 ? new Lit(1) : new Add(build($d - 1), build($d - 1));
                }
                $tree = build(8);
                $sum = 0;
                for ($i = 0; $i < 10; $i++) $sum += $tree->eval();
                echo $sum;",
                "oop_dispatch"
            ),
            "2560"
        );
        // 4. Recursive OOP binarytrees (`make()` factory + `Node::check()`)
        let before_bt = super::TEST_COMPILED_FUNCS.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            eval_php(
                "<?php
                class Node {
                    public ?Node $l;
                    public ?Node $r;
                    public function __construct(?Node $l = null, ?Node $r = null) { $this->l = $l; $this->r = $r; }
                    public function check(): int {
                        return $this->l === null ? 1 : 1 + $this->l->check() + $this->r->check();
                    }
                }
                function make(int $d): Node {
                    return $d === 0 ? new Node() : new Node(make($d - 1), make($d - 1));
                }
                echo make(8)->check();"
            ),
            "511"
        );
        let after_bt = super::TEST_COMPILED_FUNCS.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            after_bt - before_bt >= 2,
            "Expected BOTH make() and Node::check() to compile (compiled {})",
            after_bt - before_bt
        );
        // 5. Nested self-recursive Ackermann (`ack($m - 1, ack($m, $n - 1))`)
        assert_eq!(
            eval_php_assert_func_jit(
                "<?php
                function ack(int $m, int $n): int {
                    if ($m === 0) return $n + 1;
                    if ($n === 0) return ack($m - 1, 1);
                    return ack($m - 1, ack($m, $n - 1));
                }
                echo ack(3, 8);",
                "ackermann"
            ),
            "2045"
        );
        // 6. Float packed-array loop (`matmul` inner dot product)
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $n = 16;
                $a = array_fill(0, $n * $n, 1.5);
                $b = array_fill(0, $n * $n, 2.0);
                $c = array_fill(0, $n * $n, 0.0);
                for ($i = 0; $i < $n; $i++) {
                    $row = $i * $n;
                    for ($j = 0; $j < $n; $j++) {
                        $s = 0.0;
                        for ($k = 0; $k < $n; $k++) {
                            $s += $a[$row + $k] * $b[$k * $n + $j];
                        }
                        $c[$row + $j] = $s;
                    }
                }
                echo (int)$c[0] . ',' . (int)$c[$n * $n - 1];",
                "matmul_float_array"
            ),
            "48,48"
        );
    }

    #[test]
    fn closure_and_obj_foreach_jit_correctness() {
        // 1. Polymorphic closure loop (`bench($body)` called with 5 different closures!)
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                function run_bench(callable $body, int $n): int {
                    for ($i = 0; $i < 20; $i++) $body($i);
                    $s = 0;
                    for ($i = 0; $i < $n; $i++) $s += $body($i);
                    return $s;
                }
                function pair_add(int $a, int $b): int { return $a + $b; }
                function extra_add(int $a): int { return $a + 7; }
                function to_f(float $v): float { return $v; }
                $exact = static function(int $a, int $b): int { return $a + $b; };
                $extra = static function(int $a): int { return $a + 7; };
                $k = 7;
                $r1 = run_bench(static fn(int $i): int => $i + 7, 100);
                $r2 = run_bench(static fn(int $i): int => pair_add($i, 7), 100);
                $r3 = run_bench(static fn(int $i): int => extra_add($i, 7), 100);
                $r4 = run_bench(static fn(int $i): int => $exact($i, 7), 100);
                $r5 = run_bench(static fn(int $v) => $extra($v, $k), 100);
                $r6 = run_bench(static fn(int $i): int => (int) to_f($i), 100);
                echo \"$r1,$r2,$r3,$r4,$r5,$r6\";",
                "polymorphic_closures"
            ),
            "5650,5650,5650,5650,5650,4950"
        );
        // 2. Object-array foreach (`GuardLoop::run`) + post-loop `$row` value preservation!
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                final class Row { public function __construct(public int $start) {} }
                final class Runner {
                    public function __construct(public int $limit) {}
                    public function run(array $rows): int {
                        $sum = 0;
                        foreach ($rows as $row) {
                            if ($row->start >= $this->limit) $sum += $row->start;
                            else $sum += 1;
                        }
                        return $sum * 100 + $row->start;
                    }
                }
                $rows = [];
                for ($i = 0; $i < 32; $i++) $rows[] = new Row($i % 11);
                $r = new Runner(5);
                $last = 0;
                for ($k = 0; $k < 40; $k++) $last = $r->run($rows);
                echo $last;",
                "obj_foreach"
            ),
            "14009"
        );
        // Assert `Runner::run` only compiled ONCE across 40 calls (no spurious recompiles!).
        let before_fe = super::TEST_COMPILED_LOOPS.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            eval_php(
                "<?php
                final class Row2 { public function __construct(public int $start) {} }
                final class Runner2 {
                    public function __construct(public int $limit) {}
                    public function run(array $rows): int {
                        $sum = 0;
                        foreach ($rows as $row) {
                            if ($row->start >= $this->limit) $sum += $row->start;
                            else $sum += 1;
                        }
                        return $sum;
                    }
                }
                $rows = [];
                for ($i = 0; $i < 32; $i++) $rows[] = new Row2($i % 11);
                $r = new Runner2(5);
                $tot = 0;
                for ($k = 0; $k < 40; $k++) $tot += $r->run($rows);
                echo $tot;"
            ),
            "5600"
        );
        let after_fe = super::TEST_COMPILED_LOOPS.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            after_fe - before_fe <= 3,
            "Runner2::run spuriously recompiled! compiled={} loops",
            after_fe - before_fe
        );
    }

    #[test]
    fn concat_hashmap_escape_and_array_method_jit_correctness() {
        // 1. Deferred string concat (`$s = "x" . $i`) + exact post-loop `$s`
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $s = '';
                for ($i = 0; $i < 200; $i++) {
                    $s = 'x' . $i;
                }
                echo $s;",
                "string_concat"
            ),
            "x199"
        );
        // 2. Fused HashMap counter (`$k = "key_" . ($i % 50); $map[$k] = ($map[$k] ?? 0) + 1;`)
        //    plus exact post-loop `$k` value!
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $map = [];
                for ($i = 0; $i < 500; $i++) {
                    $k = 'key_' . ($i % 50);
                    $map[$k] = ($map[$k] ?? 0) + 1;
                }
                echo count($map) . ',' . $map['key_0'] . ',' . $map['key_49'] . ',' . $k;",
                "hash_map_counter"
            ),
            "50,10,10,key_49"
        );
        // 3. Escape analysis: `typed_array_literal($i)[0]` inside closure + `temporary_write_target()[0] = $i`
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                function typed_arr(int $v): array { return [$v]; }
                function temp_arr() { return [0]; }
                $cl = static fn(int $i): int => typed_arr($i)[0];
                $sum = 0;
                for ($i = 0; $i < 200; $i++) {
                    $sum += $cl($i);
                    temp_arr()[0] = $i;
                }
                echo $sum;",
                "escape_array_literals"
            ),
            "19900"
        );
        // 4. Standalone `ObjMethodArrayInt` (`GuardLoop::run(array $rows): int`)!
        assert_eq!(
            eval_php_assert_func_jit(
                "<?php
                final class GRow { public function __construct(public int $start) {} }
                final class GLoop {
                    public function __construct(public int $limit) {}
                    public function run(array $rows): int {
                        $sum = 0;
                        foreach ($rows as $row) {
                            if ($row->start >= $this->limit) $sum += $row->start;
                            else $sum += 1;
                        }
                        return $sum;
                    }
                }
                $rows = [];
                for ($i = 0; $i < 32; $i++) $rows[] = new GRow($i % 11);
                $g = new GLoop(5);
                $tot = 0;
                for ($k = 0; $k < 60; $k++) $tot += $g->run($rows);
                echo $tot;",
                "obj_method_array_int"
            ),
            "8400"
        );
    }
}
