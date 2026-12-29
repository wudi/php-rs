//! Native AArch64 & x86_64 Tier-1 JIT compiler for `php-engine`.
//!
//! Architecture:
//! - `memory`: executable `MAP_JIT` / RWX code arena outside PHP's request heap.
//! - `asm_arm64` / `asm_x86_64`: zero-dependency native macro-assemblers with label patching.
//! - `arch`: target ABI register constants and stack-frame helpers.
//! - `abi`: runtime-verified `Zval`/`ArraySlot` layout constants and safe C-ABI bridges.
//! - `ir`: shared SSA compiler for loops, functions and methods with native calls and PICs.
//! - `method_jit`: mixed-value bytecode compiler with framed and frameless entries.
//!
//! On WASI and other targets, `OpArrayJit` compiles to a zero-overhead stub.

#[cfg(all(
    feature = "jit-profile",
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod profile;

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
mod ir;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod loop_jit {
    pub(crate) use super::ir::LoopEntryFn;
}
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod memory;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) mod method_jit;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod osr;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod setter;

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

// Compilation counters report only activity on the test's VM thread.
#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
thread_local! {
    static TEST_COMPILED_LOOPS: Cell<usize> = const { Cell::new(0) };
    static TEST_COMPILED_FUNCS: Cell<usize> = const { Cell::new(0) };
    static TEST_METHOD_RESOLUTIONS: Cell<usize> = const { Cell::new(0) };
    static TEST_CLOSURE_TAILS: Cell<usize> = const { Cell::new(0) };
    static TEST_CLOSURE_SENDS: Cell<usize> = const { Cell::new(0) };
    static TEST_SEND_RUNS: Cell<usize> = const { Cell::new(0) };
    static TEST_FRAMED_TAILS: Cell<usize> = const { Cell::new(0) };
    static TEST_SHORT_CALLS: Cell<usize> = const { Cell::new(0) };
    static TEST_COMMITTED_ENTRIES: Cell<usize> = const { Cell::new(0) };
    static TEST_PAIR_FETCHES: Cell<usize> = const { Cell::new(0) };
    static TEST_FIRST_FETCHES: Cell<usize> = const { Cell::new(0) };
    static TEST_ARRAY_SENDS: Cell<usize> = const { Cell::new(0) };
    static TEST_ARRAY_PREFIXES: Cell<usize> = const { Cell::new(0) };
    static TEST_RESERVED_CTORS: Cell<usize> = const { Cell::new(0) };
    static TEST_PREPARED_METHODS: Cell<usize> = const { Cell::new(0) };
    static TEST_PENDING_FRAMES: Cell<usize> = const { Cell::new(0) };
    static TEST_PENDING_ENTRIES: Cell<usize> = const { Cell::new(0) };
    static TEST_SCALAR_CALLBACKS: Cell<usize> = const { Cell::new(0) };
    static TEST_COMPILED_METHODS: Cell<usize> = const { Cell::new(0) };
}

/// Calls before General Method JIT compiles a hot mixed-Zval function/method.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
fn method_hot_threshold(vm: &Vm<'_>) -> u16 {
    // FPM retains bytecode but tears down native code at each request.
    // More entries must pay for compiling a whole method in this request.
    if vm.fpm_fast_cache { 64 } else { 6 }
}

/// Bound nested `Vm::execute` calls made by frameless side exits. Deeper
/// user calls can run in the VM's dispatch loop on the existing native frame.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
const MAX_MATERIALIZATION_DEPTH: usize = 12;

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
    Ir(ir::LoopEntryFn),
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
    Compiled(ir::CompiledFunc),
    Unsupported,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) enum MethodRunOutcome {
    Returned(method_jit::FramedReturn),
    FrameDone,
    ResumeAt(usize),
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) enum FramelessCallOutcome<T = ()> {
    Skipped(T),
    Returned(Zval),
    Unwound,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
enum FramelessReceiver<'a> {
    Call(Option<ZObj>),
    Callback(Option<&'a ZObj>),
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
enum MethodState {
    Cold,
    Compiled(method_jit::CompiledMethod),
    Unsupported,
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
enum FramelessState {
    Cold,
    Compiled(method_jit::CompiledFrameless),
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
    published: Cell<bool>,
    loops: RefCell<Vec<LoopSlot>>,
    func_hits: Cell<u16>,
    func_state: Cell<FuncState>,
    pic_recompiles: Cell<u8>,
    method_hits: Cell<u16>,
    /// One short, already warm loop may specialize on the last interpreted call.
    probe_ir: Cell<Option<u32>>,
    method_recompiles: Cell<u8>,
    /// Fast steady-state Framed `MethodEntryFn` pointer (`0` while cold/recompiling/loop-backed).
    method_entry: Cell<usize>,
    method_inline_return: Cell<bool>,
    method_needs_cold_check: Cell<bool>,
    method_unsupported: Cell<bool>,
    method_state: RefCell<MethodState>,
    /// Retired compiled methods kept alive until request end so recursive
    /// activations still executing old code/metadata never see freed memory.
    retired_methods: RefCell<Vec<method_jit::CompiledMethod>>,
    /// Published native `FramelessEntryFn` pointer (`0` when not yet compiled).
    /// Callers read this slot dynamically so newly-compiled frameless callees
    /// become hot immediately without recompiling their callers!
    frameless_entry: Cell<usize>,
    /// Value parameter prefix for a published entry that needs no more
    /// cold-site polling. A paused entry always has a null code pointer.
    frameless_prefix: Cell<Option<u8>>,
    frameless_hits: Cell<u16>,
    /// Nonzero while a compiled entry is unpublished after repeated exits.
    frameless_pause: Cell<u16>,
    frameless_recompiles: Cell<u8>,
    frameless_unsupported: Cell<bool>,
    frameless_state: RefCell<FramelessState>,
    /// Retired frameless artifacts kept alive until request end.
    retired_frameless: RefCell<Vec<method_jit::CompiledFrameless>>,
    /// Encoded `scope_id` this `OpArrayJit` was compiled for (`0` = unset,
    /// `u32::MAX` = multi-scope trait `OpArray` that must not alias class layouts,
    /// otherwise `scope_id.map_or(1, |id| id + 2)`).
    compiled_scope: Cell<u32>,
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
                published: Cell::new(false),
                loops: RefCell::new(Vec::new()),
                func_hits: Cell::new(0),
                func_state: Cell::new(FuncState::Unsupported),
                pic_recompiles: Cell::new(0),
                method_hits: Cell::new(0),
                probe_ir: Cell::new(None),
                method_recompiles: Cell::new(0),
                method_entry: Cell::new(0),
                method_inline_return: Cell::new(false),
                method_needs_cold_check: Cell::new(false),
                method_unsupported: Cell::new(true),
                method_state: RefCell::new(MethodState::Unsupported),
                retired_methods: RefCell::new(Vec::new()),
                frameless_entry: Cell::new(0),
                frameless_prefix: Cell::new(None),
                frameless_hits: Cell::new(0),
                frameless_pause: Cell::new(0),
                frameless_recompiles: Cell::new(0),
                frameless_unsupported: Cell::new(true),
                frameless_state: RefCell::new(FramelessState::Unsupported),
                retired_frameless: RefCell::new(Vec::new()),
                compiled_scope: Cell::new(0),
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
            published: Cell::new(false),
            loops: RefCell::new(found),
            func_hits: Cell::new(0),
            func_state: Cell::new(FuncState::Cold),
            pic_recompiles: Cell::new(0),
            method_hits: Cell::new(0),
            probe_ir: Cell::new(None),
            method_recompiles: Cell::new(0),
            method_entry: Cell::new(0),
            method_inline_return: Cell::new(false),
            method_needs_cold_check: Cell::new(false),
            method_unsupported: Cell::new(false),
            method_state: RefCell::new(MethodState::Cold),
            retired_methods: RefCell::new(Vec::new()),
            frameless_entry: Cell::new(0),
            frameless_prefix: Cell::new(None),
            frameless_hits: Cell::new(0),
            frameless_pause: Cell::new(0),
            frameless_recompiles: Cell::new(0),
            frameless_unsupported: Cell::new(false),
            frameless_state: RefCell::new(FramelessState::Cold),
            retired_frameless: RefCell::new(Vec::new()),
            compiled_scope: Cell::new(0),
        }
    }

    /// Register once across all tiers. The cache can outlive its worker
    /// request even if it never produced a frameless entry.
    fn published(&self, vm: &Vm<'_>, oa: &crate::opcode::OpArrayRef) {
        if !self.published.replace(true) {
            vm.jit_code.register(oa);
        }
    }

    #[inline(always)]
    fn encode_scope(scope_id: Option<crate::class::ClassId>) -> u32 {
        match scope_id {
            None => 1,
            Some(id) => id.saturating_add(2).min(u32::MAX - 1),
        }
    }

    /// Ensure this `OpArrayJit` is only used for a single class `scope_id`.
    /// Trait methods share one `OpArray` across multiple classes with different
    /// property layouts; if a second `scope_id` arrives, disable compiled code
    /// so property slot offsets are never aliased across classes!
    #[inline(always)]
    fn check_or_bind_scope(&self, scope_id: Option<crate::class::ClassId>) -> bool {
        let want = Self::encode_scope(scope_id);
        let cur = self.compiled_scope.get();
        if cur == want {
            return true;
        }
        if cur == 0 {
            self.dirty.set(true);
            self.compiled_scope.set(want);
            return true;
        }
        if cur != u32::MAX {
            self.dirty.set(true);
            self.compiled_scope.set(u32::MAX);
            self.replace_method_state(MethodState::Unsupported);
            self.replace_frameless_state(FramelessState::Unsupported);
        }
        false
    }

    /// Eagerly compile and publish `frameless_entry` for a known callee (1-hop
    /// from a hot caller or on-demand closure call) without waiting for the normal entry threshold.
    pub(crate) fn compile_frameless_now(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
        this_obj: Option<&ZObj>,
    ) -> usize {
        self.compile_frameless_for_class(vm, func, oa_ref, scope, this_obj.map(|o| o.ce().id))
    }

    /// A resolved instance arm already knows the concrete receiver class.
    /// Use it for the same guarded property layout as a VM-initiated call.
    /// No receiver is retained and every other class still takes its guards.
    fn compile_frameless_for_class(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
        expected_this_ce: Option<crate::class::ClassId>,
    ) -> usize {
        if !enabled() || !self.check_or_bind_scope(scope.as_ref().map(|s| s.id)) {
            return 0;
        }
        let existing = self.frameless_entry.get();
        if existing != 0 {
            return existing;
        }
        // Compiled entries are either published above or paused.
        if self.frameless_unsupported.get() || self.frameless_pause.get() != 0 {
            return 0;
        }
        thread_local! {
            static EAGER_DEPTH: Cell<u8> = const { Cell::new(0) };
        }
        let depth = EAGER_DEPTH.with(Cell::get);
        if depth >= 2 {
            return 0;
        }
        EAGER_DEPTH.with(|d| d.set(depth + 1));
        self.dirty.set(true);
        let compiled =
            method_jit::compile_frameless_method(vm, func, oa_ref, scope, expected_this_ce);
        EAGER_DEPTH.with(|d| d.set(depth));
        match compiled {
            Some(f) => {
                #[cfg(test)]
                TEST_COMPILED_METHODS.set(TEST_COMPILED_METHODS.get() + 1);
                let ptr = f.entry as usize;
                self.replace_frameless_state(FramelessState::Compiled(f));
                ptr
            }
            None => {
                self.replace_frameless_state(FramelessState::Unsupported);
                0
            }
        }
    }

    #[inline(always)]
    pub(crate) fn has_loops(&self) -> bool {
        self.has_loops
    }

    /// Look up a request-owned SSA entry without affecting hotness or compiling.
    /// Callers must supply the active frame and observe the OSR sandbox and
    /// timer restrictions. Never cache this pointer across request teardown.
    pub(crate) fn ir_loop_entry(&self, header_ip: usize) -> Option<ir::LoopEntryFn> {
        self.loops
            .borrow()
            .iter()
            .find_map(|slot| match slot.state {
                LoopState::Ir(entry) if slot.header_ip as usize == header_ip => Some(entry),
                _ => None,
            })
    }

    /// Stable pointer to the `frameless_entry` slot (`usize`) so compiled
    /// callers can load the callee's `FramelessEntryFn` dynamically at runtime.
    #[inline(always)]
    pub(crate) fn frameless_entry_ptr(&self) -> *const usize {
        self.frameless_entry.as_ptr() as *const usize
    }

    /// Increment frameless hotness and compile `frameless_entry` on demand when
    /// called from `jit_call_user_framed_direct`, so callees graduate to the
    /// 7-instruction frameless ABI instead of staying on the framed path forever.
    #[inline]
    pub(crate) fn maybe_compile_frameless(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<crate::class::ClassId>,
        this_obj: Option<&ZObj>,
    ) {
        if self.frameless_entry.get() != 0 || self.frameless_pause.get() != 0 {
            return;
        }
        if self.frameless_unsupported.get() {
            return;
        }
        let _ = self.get_or_compile_frameless(vm, func, oa_ref, scope, this_obj);
    }

    // Rebuilding a frame and resuming the interpreter costs more than a
    // framed entry. Match the framed retry policy: two native returns pay
    // for one exit. Alternating hits and misses must eventually pause too.
    const EXIT_COST: u32 = 2;
    const EXIT_THRESHOLD: u32 = 16 * Self::EXIT_COST;

    /// Direct native callers bypass the VM entry poll. A newly resolved
    /// property can keep succeeding indefinitely without a materialization.
    fn note_frameless_property_hit(&self, vm: &Vm<'_>, meta: &abi::FramelessMeta) {
        if self.frameless_recompiles.get() >= 2 || self.frameless_pause.get() != 0 {
            return;
        }
        let state = self.frameless_state.borrow();
        if let FramelessState::Compiled(f) = &*state
            && std::ptr::eq(f.meta.as_ref(), meta)
            && f.cold_sites.should_refresh(&meta.oa, &self.frameless_hits)
        {
            drop(state);
            self.refresh_frameless(vm, meta);
        }
    }

    fn refresh_frameless(&self, vm: &Vm<'_>, meta: &abi::FramelessMeta) {
        self.frameless_recompiles
            .set(self.frameless_recompiles.get() + 1);
        self.frameless_hits.set(0);
        let receiver = match &*self.frameless_state.borrow() {
            FramelessState::Compiled(f) => f.expected_this_ce,
            _ => return,
        };
        if let Some(f) = method_jit::compile_frameless_method(
            vm,
            &meta.func,
            &meta.oa,
            meta.scope.clone(),
            receiver,
        ) {
            // Nested compilation can invalidate a shared trait's scope.
            if self.compiled_scope.get() == Self::encode_scope(meta.scope.as_ref().map(|ce| ce.id))
            {
                self.replace_frameless_state(FramelessState::Compiled(f));
            }
        } else {
            self.replace_frameless_state(FramelessState::Unsupported);
        }
    }

    /// Recompile cold sites first. When the same code keeps materializing
    /// frames, keep it alive but route new calls through the framed tier.
    pub(crate) fn note_frameless_materialize(
        &self,
        vm: &Vm<'_>,
        meta: &abi::FramelessMeta,
        ip: usize,
    ) {
        let refresh = {
            let state = self.frameless_state.borrow();
            let FramelessState::Compiled(f) = &*state else {
                return;
            };
            if self.frameless_pause.get() != 0 || !std::ptr::eq(f.meta.as_ref(), meta) {
                return;
            }
            let before = meta.exit_score.get();
            let exits = before + Self::EXIT_COST;
            let mut run = meta.exit_run.get();
            let repeated = run.record(ip, before, exits);
            meta.exit_run.set(run);
            meta.exit_score.set(exits);
            if exits == Self::EXIT_COST {
                // Native returns cleared the previous exits, including a
                // successful probe. Start the next pause at the minimum.
                meta.retry_delay.set(0);
            }
            let can_refresh = self.frameless_recompiles.get() < 2;
            // A deterministic exit rebuilds the same frame chain on every
            // invocation. Check for newly warmed sites before pausing it.
            if !repeated && exits < Self::EXIT_THRESHOLD {
                // Direct native calls skip get_or_compile_frameless. Sample
                // their misses too, even if other paths keep paying down the
                // exit score before the pause threshold is reached.
                if !can_refresh || !f.cold_sites.should_refresh(&meta.oa, &self.frameless_hits) {
                    return;
                }
                true
            } else {
                can_refresh && f.cold_sites.ready(&meta.oa)
            }
        };
        if refresh {
            self.refresh_frameless(vm, meta);
            return;
        }
        // Some calls only succeed in the framed tier. Increase the delay
        // when a probe repeatedly materializes frames.
        let delay = meta
            .retry_delay
            .get()
            .saturating_mul(2)
            .max(method_hot_threshold(vm));
        meta.retry_delay.set(delay);
        self.frameless_entry.set(0);
        self.frameless_pause.set(delay);
    }

    /// Only full framed calls provide evidence for a retry. The single-op
    /// bridge and child materialization save a resume IP in the caller.
    /// An unchanged IP suggests a native run, but is only a heuristic:
    /// the republished entry still checks every guard on the next call.
    #[inline(always)]
    fn observe_framed_return(&self, vm: &Vm<'_>, fi: usize, start_ip: usize) {
        let remaining = self.frameless_pause.get();
        if remaining == 0 {
            return;
        }
        let frame = &vm.frames[fi];
        if frame.ip as usize != start_ip {
            // A bridged call costs two native returns. At or above the
            // initial delay it cannot change the countdown, so avoid even
            // chasing the function's parameter metadata on that path.
            let limit = method_hot_threshold(vm);
            if remaining < limit && (start_ip == 0 || start_ip <= frame.func.num_params()) {
                self.frameless_pause.set((remaining + 2).min(limit));
            }
        } else if start_ip == 0 || start_ip <= frame.func.num_params() {
            if remaining == 1 {
                self.resume_frameless(vm, frame);
            } else {
                self.frameless_pause.set(remaining - 1);
            }
        }
    }

    #[cold]
    fn resume_frameless(&self, vm: &Vm<'_>, frame: &crate::vm::Frame) {
        // Eager compilation can precede the first concrete receiver.
        // A native framed run may have succeeded precisely because its
        // property guards were compiled with the subclass layout.
        if !self.refresh_inherited_entry(vm, frame) {
            self.retry_frameless();
        }
    }

    #[cold]
    fn refresh_inherited_entry(&self, vm: &Vm<'_>, frame: &crate::vm::Frame) -> bool {
        let (Some(receiver), Some(scope), Some(oa)) = (&frame.this, frame.scope(), frame.oa())
        else {
            return false;
        };
        let ce = receiver.ce();
        // Plain subclass layouts already pass the generic property guard.
        // Spend at most the first refresh on a guarded subclass arm. The
        // compiler still checks the inherited slots, hooks and handlers.
        if ce.id == scope
            || ce.flags & crate::class::cflags::NONPLAIN_PROPS == 0
            || ce.has_internal_property_handlers
            || self.frameless_recompiles.get() != 0
            || !matches!(&*self.frameless_state.borrow(), FramelessState::Compiled(f)
                if f.expected_this_ce != Some(ce.id) && FuncRef::ptr_eq(frame.func.as_func_ref(), &f.meta.func))
        {
            return false;
        }
        self.frameless_recompiles.set(1);
        let Some(compiled) = method_jit::compile_frameless_method(
            vm,
            frame.func.as_func_ref(),
            oa,
            frame.scope_entry(),
            Some(ce.id),
        ) else {
            return false;
        };
        // Resolving nested calls can invalidate a shared trait op array.
        if self.compiled_scope.get() != Self::encode_scope(Some(scope)) {
            return false;
        }
        self.frameless_hits.set(0);
        self.replace_frameless_state(FramelessState::Compiled(compiled));
        true
    }

    fn retry_frameless(&self) {
        self.frameless_pause.set(0);
        let state = self.frameless_state.borrow();
        if let FramelessState::Compiled(f) = &*state {
            // Allow one isolated exit so a periodic slow call cannot defeat
            // every probe. Native returns pay down the score in generated code.
            f.meta
                .exit_score
                .set(Self::EXIT_THRESHOLD - 2 * Self::EXIT_COST);
            f.meta.exit_run.set(Default::default());
            self.frameless_entry.set(f.entry as usize);
        }
    }

    // A caller can still be executing the previous version on a suspended
    // or recursive stack, even when publishing its replacement failed.
    fn replace_method_state(&self, state: MethodState) {
        self.probe_ir.set(None);
        self.method_unsupported
            .set(matches!(state, MethodState::Unsupported));
        self.method_inline_return
            .set(matches!(&state, MethodState::Compiled(m) if m.can_inline_return));
        match &state {
            MethodState::Compiled(m) => {
                self.method_entry.set(m.entry as usize);
                self.method_needs_cold_check.set(
                    self.method_recompiles.get() < 2
                        && (m.can_upgrade_return || !m.cold_sites.is_empty()),
                );
            }
            _ => {
                self.method_entry.set(0);
                self.method_needs_cold_check.set(false);
            }
        }
        if let MethodState::Compiled(previous) = self.method_state.replace(state) {
            self.retired_methods.borrow_mut().push(previous);
        }
    }

    fn replace_frameless_state(&self, state: FramelessState) {
        self.frameless_unsupported
            .set(matches!(state, FramelessState::Unsupported));
        self.frameless_pause.set(0);
        self.frameless_prefix.set(match &state {
            FramelessState::Compiled(f)
                if self.frameless_recompiles.get() >= 2 || f.cold_sites.is_empty() =>
            {
                u8::try_from(f.value_params).ok()
            }
            _ => None,
        });
        self.frameless_entry.set(match &state {
            FramelessState::Compiled(f) => f.entry as usize,
            _ => 0,
        });
        let old = self.frameless_state.replace(state);
        if let FramelessState::Compiled(prev) = old {
            self.retired_frameless.borrow_mut().push(prev);
        }
    }

    /// Return the native entry point if this `OpArray` is already compiled as a
    /// 0-arg `ObjMethodInt` for `ce_id` (used to link cross-class PIC arms).
    #[inline]
    pub(crate) fn compiled_obj_method_zero_arg(
        &self,
        ce_id: crate::class::ClassId,
    ) -> Option<ir::ObjMethodEntry> {
        match self.func_state.get() {
            FuncState::Compiled(ir::CompiledFunc::ObjMethodInt {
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
            self.published.set(false);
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
            self.method_hits.set(0);
            self.probe_ir.set(None);
            self.method_recompiles.set(0);
            self.method_entry.set(0);
            self.method_inline_return.set(false);
            self.method_needs_cold_check.set(false);
            self.method_unsupported.set(!enabled());
            *self.method_state.borrow_mut() = if enabled() {
                MethodState::Cold
            } else {
                MethodState::Unsupported
            };
            self.retired_methods.borrow_mut().clear();
            self.frameless_entry.set(0);
            self.frameless_prefix.set(None);
            self.frameless_hits.set(0);
            self.frameless_recompiles.set(0);
            self.frameless_pause.set(0);
            self.compiled_scope.set(0);
            self.frameless_unsupported.set(!enabled());
            *self.frameless_state.borrow_mut() = if enabled() {
                FramelessState::Cold
            } else {
                FramelessState::Unsupported
            };
            self.retired_frameless.borrow_mut().clear();
        }
    }

    /// Ensure the frameless direct entry for this `OpArray` is compiled & published
    /// into `self.frameless_entry` once hot.
    #[inline]
    fn get_or_compile_frameless(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<crate::class::ClassId>,
        this_obj: Option<&ZObj>,
    ) -> Option<(method_jit::FramelessEntryFn, u32, u32)> {
        if self.frameless_unsupported.get() || !self.check_or_bind_scope(scope) {
            return None;
        }
        let entry = self.frameless_entry.get();
        if entry != 0
            && let Some(params) = self.frameless_prefix.get()
        {
            // SAFETY: only a compiled artifact publishes a nonzero entry.
            // The request owns its code across replacement and reentry.
            let entry =
                unsafe { std::mem::transmute::<usize, method_jit::FramelessEntryFn>(entry) };
            return Some((entry, oa_ref.num_slots, u32::from(params)));
        }
        self.prepare_frameless(vm, func, oa_ref, scope, this_obj)
    }

    fn prepare_frameless(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<crate::class::ClassId>,
        this_obj: Option<&ZObj>,
    ) -> Option<(method_jit::FramelessEntryFn, u32, u32)> {
        let recompile_cold = {
            let state = self.frameless_state.borrow();
            match &*state {
                FramelessState::Compiled(f) => {
                    if self.frameless_pause.get() != 0 {
                        return None;
                    }
                    if self.frameless_recompiles.get() >= 2
                        || !f.cold_sites.should_refresh(oa_ref, &self.frameless_hits)
                    {
                        return Some((f.entry, f.num_slots, f.value_params));
                    }
                    true
                }
                FramelessState::Unsupported => return None,
                FramelessState::Cold => false,
            }
        };
        self.dirty.set(true);
        if recompile_cold {
            self.frameless_recompiles
                .set(self.frameless_recompiles.get() + 1);
            self.frameless_hits.set(0);
        } else {
            let hits = self.frameless_hits.get().saturating_add(1);
            self.frameless_hits.set(hits);
            if hits < method_hot_threshold(vm) {
                return None;
            }
            self.frameless_hits.set(0);
        }
        match method_jit::compile_frameless_method(
            vm,
            func,
            oa_ref,
            scope.map(crate::class::class_by_id),
            this_obj.map(|o| o.ce().id),
        ) {
            Some(f) => {
                #[cfg(test)]
                TEST_COMPILED_METHODS.set(TEST_COMPILED_METHODS.get() + 1);
                let res = (f.entry, f.num_slots, f.value_params);
                self.replace_frameless_state(FramelessState::Compiled(f));
                Some(res)
            }
            None => {
                self.replace_frameless_state(FramelessState::Unsupported);
                None
            }
        }
    }

    /// Execute a hot PHP function/method/closure from ANY `start_ip` via the
    /// General-Purpose Native Method JIT.
    ///
    /// Returns:
    /// - `None` if not yet hot or unsupported
    /// - `Some(MethodRunOutcome::Returned(val))` when inline `Return` finished
    /// - `Some(MethodRunOutcome::FrameDone)` when slow-path popped/unwound the frame
    /// - `Some(MethodRunOutcome::ResumeAt(ip))` to resume interpreter at `ip`
    #[inline]
    pub(crate) fn try_method_jit(
        &self,
        vm: &mut Vm<'_>,
        fi: usize,
        oa_ref: &crate::opcode::OpArrayRef,
        start_ip: usize,
        can_inline_return_caller: bool,
        timeout_countdown: &mut u32,
    ) -> Option<MethodRunOutcome> {
        if self.method_unsupported.get()
            || vm.jit_materialization_depth >= MAX_MATERIALIZATION_DEPTH
        {
            return None;
        }
        if !self.check_or_bind_scope(vm.frames[fi].scope()) {
            return None;
        }
        let fast_entry = self.method_entry.get();
        if fast_entry != 0 {
            if self.method_inline_return.get() && !can_inline_return_caller {
                return None;
            }
            let skip_cold = !self.method_needs_cold_check.get() || {
                let hits = self.method_hits.get().wrapping_add(1);
                self.method_hits.set(hits);
                (hits & 63) != 0 || start_ip > vm.frames[fi].func.num_params()
            };
            if skip_cold {
                let entry: method_jit::MethodEntryFn = unsafe { std::mem::transmute(fast_entry) };
                return self.run_compiled_method(vm, fi, entry, start_ip, timeout_countdown);
            }
        }
        let oa: &OpArray = oa_ref;
        let mut need_recompile = false;
        let entry = {
            let state = self.method_state.borrow();
            match &*state {
                MethodState::Compiled(m) => {
                    if m.can_inline_return && !can_inline_return_caller {
                        return None;
                    }
                    need_recompile = self.method_recompiles.get() < 2
                        && start_ip <= vm.frames[fi].func.num_params()
                        // The fast entry has already sampled this call.
                        // OSR has no caller to receive a native return. Once
                        // ordinary calls get hot, specialize for their ABI.
                        && ((m.can_upgrade_return && can_inline_return_caller)
                            || m.cold_sites.ready(oa));
                    (!need_recompile).then_some(m.entry)
                }
                MethodState::Unsupported => return None,
                MethodState::Cold => None,
            }
        };
        let entry = match entry {
            Some(e) => e,
            None => {
                // Only count actual function entries (at `ip == 0` or `prepared_entry`
                // right after `Recv`/`RecvInit`), NOT mid-loop resumes after child calls,
                // so the first invocation can still enter a hot loop via OSR.
                let frame = &vm.frames[fi];
                if !need_recompile
                    && start_ip > frame.func.num_params()
                    && self.has_loops
                    && self.frameless_entry.get() == 0
                {
                    return None;
                }
                self.dirty.set(true);
                if need_recompile {
                    self.method_recompiles.set(self.method_recompiles.get() + 1);
                    self.method_hits.set(0);
                } else {
                    let hits = self.method_hits.get().saturating_add(1);
                    self.method_hits.set(hits);
                    let threshold = method_hot_threshold(vm);
                    if hits < threshold {
                        // Framed code embeds the SSA entries known at compilation.
                        // Sample at a live header while locals are initialized.
                        if self.has_loops && hits == threshold - 1 && hits <= LOOP_HOT_THRESHOLD {
                            // Only loops warm on earlier calls qualify. A first
                            // burst on this call can still use ordinary OSR.
                            let loops = self.loops.borrow();
                            let candidate = loops
                                .iter()
                                .filter(|slot| Self::can_probe_ir(slot, oa))
                                .max_by_key(|slot| slot.hits);
                            self.probe_ir.set(candidate.map(|slot| slot.header_ip));
                        }
                        return None;
                    }
                    self.method_hits.set(0);
                }
                let compiled = method_jit::compile_method(
                    vm,
                    frame.func.as_func_ref(),
                    oa_ref,
                    frame.scope(),
                    frame.this.as_ref(),
                    can_inline_return_caller,
                );
                // A hot framed call alone doesn't show that an optional
                // reference is ever omitted. Let a direct caller with a
                // compatible argument count request that second entry.
                let refresh_frameless = match &*self.frameless_state.borrow() {
                    FramelessState::Cold => frame.func.as_func_ref().accepts_positional_values(
                        (frame.num_args as usize).min(frame.func.num_params()),
                    ),
                    FramelessState::Compiled(_) => {
                        need_recompile && self.frameless_pause.get() == 0
                    }
                    FramelessState::Unsupported => false,
                };
                if refresh_frameless
                    && method_jit::is_frameless_eligible(frame.func.as_func_ref(), oa)
                {
                    if let Some(f) = method_jit::compile_frameless_method(
                        vm,
                        frame.func.as_func_ref(),
                        oa_ref,
                        frame.scope_entry(),
                        frame.this.as_ref().map(|o| o.ce().id),
                    ) {
                        self.replace_frameless_state(FramelessState::Compiled(f));
                    } else if !need_recompile {
                        self.replace_frameless_state(FramelessState::Unsupported);
                    }
                }
                match compiled {
                    Some(m) => {
                        #[cfg(test)]
                        TEST_COMPILED_METHODS.set(TEST_COMPILED_METHODS.get() + 1);
                        let entry = m.entry;
                        let inline_ok = !m.can_inline_return || can_inline_return_caller;
                        self.replace_method_state(MethodState::Compiled(m));
                        if !inline_ok {
                            return None;
                        }
                        entry
                    }
                    None => {
                        self.replace_method_state(MethodState::Unsupported);
                        return None;
                    }
                }
            }
        };

        self.run_compiled_method(vm, fi, entry, start_ip, timeout_countdown)
    }

    #[inline(always)]
    pub(crate) fn fast_method_entry(
        &self,
        scope_id: Option<crate::class::ClassId>,
    ) -> Option<method_jit::MethodEntryFn> {
        let fast_entry = self.method_entry.get();
        if fast_entry == 0 || !self.check_or_bind_scope(scope_id) {
            return None;
        }
        if self.method_needs_cold_check.get() {
            let hits = self.method_hits.get().wrapping_add(1);
            // try_method_jit owns the polling call. Advancing here too
            // would skip every sample in direct framed callers.
            if (hits & 63) == 0 {
                return None;
            }
            self.method_hits.set(hits);
        }
        Some(unsafe { std::mem::transmute::<usize, method_jit::MethodEntryFn>(fast_entry) })
    }

    #[inline(always)]
    pub(crate) fn run_compiled_method(
        &self,
        vm: &mut Vm<'_>,
        fi: usize,
        entry: method_jit::MethodEntryFn,
        start_ip: usize,
        timeout_countdown: &mut u32,
    ) -> Option<MethodRunOutcome> {
        let slots_ptr = vm.frames[fi].slots.as_mut_ptr();
        let this_ptr = vm.frames[fi]
            .this
            .as_ref()
            .map_or(std::ptr::null(), ZObj::as_ptr);
        let budget = if vm.timer.armed() {
            *timeout_countdown as u64
        } else {
            UNARMED_JIT_BUDGET
        };
        let fi_and_start_ip = (start_ip << 32) | (fi & 0xFFFF_FFFF);
        let mut out_ret = method_jit::FramedReturn {
            stack_backed: vm.frames[fi].slots.is_on_stack(),
            ..Default::default()
        };
        let exit = unsafe {
            entry(
                vm as *mut Vm<'_>,
                fi_and_start_ip,
                slots_ptr,
                this_ptr,
                budget,
                &mut out_ret,
            )
        };
        if vm.timer.armed() {
            *timeout_countdown = exit.timeout_remaining as u32;
        }
        if exit.next_ip_or_status == abi::METHOD_EXIT_RETURN {
            #[cfg(test)]
            if out_ret.untouched != 0 {
                let frame = &vm.frames[fi];
                let end = frame.oa().unwrap().num_slots as usize;
                assert!(
                    frame.slots[end - out_ret.untouched as usize..end]
                        .iter()
                        .all(Zval::is_undef)
                );
                TEST_FRAMED_TAILS.set(TEST_FRAMED_TAILS.get() + 1);
            }
            self.observe_framed_return(vm, fi, start_ip);
            Some(MethodRunOutcome::Returned(out_ret))
        } else if exit.next_ip_or_status == abi::METHOD_EXIT_FRAME_DONE {
            Some(MethodRunOutcome::FrameDone)
        } else {
            Some(MethodRunOutcome::ResumeAt(exit.next_ip_or_status))
        }
    }

    #[inline]
    fn can_enter_frameless(vm: &Vm<'_>) -> bool {
        vm.jit_materialization_depth < MAX_MATERIALIZATION_DEPTH
            && !vm.timer.armed()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && !vm.abandoning
            && vm.delayed_oom.is_none()
            && vm.safepoint.get() == 0
    }

    /// The first positional SEND may already have reserved every local on
    /// VmStack. Borrow that reservation only after all fallback checks pass.
    #[inline]
    pub(crate) fn try_call_pending(
        vm: &mut Vm<'_>,
        call: &mut crate::vm::Call,
    ) -> FramelessCallOutcome {
        let oa = call.func.op_array().unwrap();
        let jit = oa.jit();
        let scope = call.func.scope;
        if jit.frameless_entry.get() == 0
            || !call.args.is_on_stack()
            || call.dynamic
            || call.closure.is_some()
        {
            return FramelessCallOutcome::Skipped(());
        }
        // Materialization derives called_scope from the receiver or the
        // declaration. Static forwarding can require a different scope.
        match (&call.this, call.called_scope) {
            (Some(obj), Some(ce)) if obj.ce().id == ce => {}
            (None, None) if scope.is_none() => {}
            (None, Some(ce)) if call.func.is_static() && scope == Some(ce) => {}
            _ => return FramelessCallOutcome::Skipped(()),
        }
        let nargs = call.args.len();
        if call
            .args
            .iter()
            .any(|v| matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        {
            return FramelessCallOutcome::Skipped(());
        }
        let outcome = jit.try_call_reserved(
            vm,
            &call.func,
            oa,
            scope,
            &mut call.this,
            call.implicit_this,
            call.is_ctor,
            &mut call.args,
            nargs,
        );
        #[cfg(test)]
        if !matches!(outcome, FramelessCallOutcome::Skipped(())) {
            TEST_PENDING_ENTRIES.set(TEST_PENDING_ENTRIES.get() + 1);
        }
        outcome
    }

    /// A pending SEND or a committed native call has already populated the
    /// positional prefix with defined values and published the caller IP.
    /// Leave both owners intact on a miss so the same slots can back a Frame.
    #[inline]
    #[allow(
        clippy::too_many_arguments,
        reason = "Borrow the call fields separately so a native caller needs no temporary Call"
    )]
    fn try_call_reserved(
        &self,
        vm: &mut Vm<'_>,
        func: &FuncRef,
        oa: &crate::opcode::OpArrayRef,
        scope: Option<crate::class::ClassId>,
        this: &mut Option<ZObj>,
        implicit_this: bool,
        is_ctor: bool,
        args: &mut crate::value_buffer::ValueBuffer,
        nargs: usize,
    ) -> FramelessCallOutcome {
        if !args.is_on_stack()
            || func.hook.is_some()
            || !Self::can_enter_frameless(vm)
            || vm.sandbox.is_some()
        {
            return FramelessCallOutcome::Skipped(());
        }
        #[cfg(feature = "ext-parallel")]
        if vm.parallel_interrupt.is_some() {
            return FramelessCallOutcome::Skipped(());
        }
        let Some((entry, slots, value_params)) =
            self.get_or_compile_frameless(vm, func, oa, scope, this.as_ref())
        else {
            return FramelessCallOutcome::Skipped(());
        };
        // A shared op array can also be reached through a method alias.
        // A side exit must reconstruct the function that was actually called.
        if nargs > value_params as usize
            || args.capacity() != slots as usize
            || !matches!(&*self.frameless_state.borrow(), FramelessState::Compiled(f)
                if FuncRef::ptr_eq(func, &f.meta.func))
        {
            return FramelessCallOutcome::Skipped(());
        }
        args.resize_undef(slots as usize);
        // SAFETY: the caller owns this initialized stack reservation. Native
        // cleanup resets every slot, or materialization moves the live values
        // and receiver into a real frame before reentering the VM.
        let outcome = unsafe {
            Self::run_frameless(
                vm,
                entry,
                args.as_mut_ptr(),
                FramelessReceiver::Call(this.take()),
                0,
                abi::reserved_call_info(nargs, implicit_this, is_ctor),
            )
        };
        args.clamp_frame_len(0);
        outcome
    }

    /// A fresh stack reservation contains only Undef. Each send owns a
    /// distinct destination, including a possible tail beyond the locals.
    #[inline(always)]
    fn install_argument(dst: &mut Zval, value: Zval) {
        debug_assert!(dst.is_undef());
        std::mem::forget(std::mem::replace(dst, value));
    }

    /// Execute a hot user method/function directly on `VmStack` from adjacent
    /// `SEND_*` ops (`try_method_at`, `try_function_at`, `try_static_method_at`)
    /// with ZERO `Frame` struct allocation!
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_call_frameless_sends(
        &self,
        vm: &mut Vm<'_>,
        fi: usize,
        caller_resume_ip: usize,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<crate::class::ClassId>,
        this: Option<ZObj>,
        implicit_this: bool,
        closure_ptr: usize,
        sends: &[Op],
    ) -> FramelessCallOutcome<Option<ZObj>> {
        if !Self::can_enter_frameless(vm) {
            return FramelessCallOutcome::Skipped(this);
        }
        let Some((entry, num_slots, value_params)) =
            self.get_or_compile_frameless(vm, func, oa_ref, scope, this.as_ref())
        else {
            return FramelessCallOutcome::Skipped(this);
        };
        let nargs = sends.len();
        let params = value_params as usize;
        let extra = nargs > params;
        if nargs.min(params) > num_slots as usize
            || (extra
                && (func.is_variadic()
                    || params != func.num_params()
                    || nargs != params + 1
                    || !crate::vm::calls_fast::has_extra_scalar(&vm.frames[fi], sends)))
        {
            return FramelessCallOutcome::Skipped(this);
        }
        let count = num_slots as usize + usize::from(extra);
        let Some(nn_slots) = crate::kernel::stack::alloc_frame_slots(count) else {
            return FramelessCallOutcome::Skipped(this);
        };
        let slots_ptr = nn_slots.as_ptr();
        {
            let frame = &mut vm.frames[fi];
            let caller_oa = frame.func.op_array().unwrap();
            let dst = unsafe { std::slice::from_raw_parts_mut(slots_ptr, count) };
            for (i, send) in sends.iter().enumerate() {
                let idx = if i == params { num_slots as usize } else { i };
                let value = match send.op1 {
                    Operand::Cv(i) => frame.slots[i as usize].clone(),
                    Operand::Tmp(i) => std::mem::take(&mut frame.slots[i as usize]),
                    Operand::Const(i) => caller_oa.literals[i as usize].clone(),
                    _ => unreachable!(),
                };
                Self::install_argument(&mut dst[idx], value);
            }
        }
        // SAFETY: all slots are initialized and the tail matches the extra flag.
        unsafe {
            Self::enter_frameless(
                vm,
                entry,
                nn_slots,
                num_slots as usize,
                extra,
                FramelessReceiver::Call(this),
                closure_ptr,
                // A first-class method callable shares the original method's
                // bytecode. Its declaration alone cannot identify this borrow.
                abi::pack_frameless_call(
                    caller_resume_ip,
                    nargs,
                    implicit_this || closure_ptr != 0,
                    None,
                ),
            )
        }
    }

    /// Enter Framed Method JIT mid-loop via OSR when the SSA compiler has rejected a
    /// hot loop (e.g. top-level `{main}` loops containing method calls, `new`,
    /// or closures). Always compiles with `allow_inline_return = false` so
    /// `Return` exits cleanly back to the interpreter.
    #[inline]
    pub(crate) fn try_method_jit_osr(
        &self,
        vm: &mut Vm<'_>,
        fi: usize,
        oa_ref: &crate::opcode::OpArrayRef,
        start_ip: usize,
        timeout_countdown: &mut u32,
    ) -> Option<MethodRunOutcome> {
        if self.method_unsupported.get()
            || vm.jit_materialization_depth >= MAX_MATERIALIZATION_DEPTH
        {
            return None;
        }
        let loop_unsupported =
            self.loops.borrow().iter().any(|s| {
                s.header_ip as usize == start_ip && matches!(s.state, LoopState::Unsupported)
            });
        if !loop_unsupported {
            return None;
        }
        let oa: &OpArray = oa_ref;
        if !self.check_or_bind_scope(vm.frames[fi].scope()) {
            return None;
        }
        let mut need_recompile = false;
        let entry = {
            let state = self.method_state.borrow();
            match &*state {
                MethodState::Compiled(m) => {
                    if m.can_inline_return {
                        return None;
                    }
                    need_recompile = self.method_recompiles.get() < 2
                        && m.cold_sites.should_refresh(oa, &self.method_hits);
                    (!need_recompile).then_some(m.entry)
                }
                MethodState::Unsupported => return None,
                MethodState::Cold => None,
            }
        };
        let entry = match entry {
            Some(e) => e,
            None => {
                self.dirty.set(true);
                if need_recompile {
                    self.method_recompiles.set(self.method_recompiles.get() + 1);
                    self.method_hits.set(0);
                } else {
                    let hits = self.method_hits.get().saturating_add(1);
                    self.method_hits.set(hits);
                    if hits < method_hot_threshold(vm) {
                        return None;
                    }
                    self.method_hits.set(0);
                }
                let frame = &vm.frames[fi];
                let compiled = method_jit::compile_method(
                    vm,
                    frame.func.as_func_ref(),
                    oa_ref,
                    frame.scope(),
                    frame.this.as_ref(),
                    false,
                );
                match compiled {
                    Some(m) => {
                        let e = m.entry;
                        self.replace_method_state(MethodState::Compiled(m));
                        e
                    }
                    None => {
                        if !need_recompile {
                            self.replace_method_state(MethodState::Unsupported);
                        }
                        return None;
                    }
                }
            }
        };
        let slots_ptr = vm.frames[fi].slots.as_mut_ptr();
        let this_ptr = vm.frames[fi]
            .this
            .as_ref()
            .map_or(std::ptr::null(), ZObj::as_ptr);
        let fi_and_start_ip = (fi & 0xFFFF_FFFF) | (start_ip << 32);
        let mut out_ret = method_jit::FramedReturn {
            stack_backed: vm.frames[fi].slots.is_on_stack(),
            ..Default::default()
        };
        let budget = if vm.timer.armed() {
            (*timeout_countdown).max(1) as u64
        } else {
            UNARMED_JIT_BUDGET
        };
        let exit = unsafe {
            entry(
                vm as *mut Vm<'_>,
                fi_and_start_ip,
                slots_ptr,
                this_ptr,
                budget,
                &mut out_ret,
            )
        };
        if vm.timer.armed() {
            *timeout_countdown = exit.timeout_remaining.min(u32::MAX as u64) as u32;
        }
        match exit.next_ip_or_status {
            abi::METHOD_EXIT_RETURN => Some(MethodRunOutcome::Returned(out_ret)),
            abi::METHOD_EXIT_FRAME_DONE => Some(MethodRunOutcome::FrameDone),
            next_ip => Some(MethodRunOutcome::ResumeAt(next_ip)),
        }
    }

    /// Execute a hot user function/method/closure directly on `VmStack` from
    /// owned positional arguments (e.g. `Vm::invoke_call_fixed` in `array_filter`,
    /// `array_map`, `array_reduce`) with ZERO `Frame` struct allocation!
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_call_frameless_args<const N: usize>(
        &self,
        vm: &mut Vm<'_>,
        func: &FuncRef,
        oa_ref: &crate::opcode::OpArrayRef,
        scope: Option<crate::class::ClassId>,
        this_obj: Option<&ZObj>,
        closure_ptr: usize,
        args: [Zval; N],
    ) -> FramelessCallOutcome<[Zval; N]> {
        if !Self::can_enter_frameless(vm) {
            return FramelessCallOutcome::Skipped(args);
        }
        let Some((entry, num_slots, value_params)) =
            self.get_or_compile_frameless(vm, func, oa_ref, scope, this_obj)
        else {
            return FramelessCallOutcome::Skipped(args);
        };
        let params = value_params as usize;
        let extra = N > params;
        if extra {
            if params > num_slots as usize
                || func.is_variadic()
                || params != func.num_params()
                || !crate::vm::Call::extra_scalar(&args, params)
            {
                return FramelessCallOutcome::Skipped(args);
            }
        } else if N > num_slots as usize {
            return FramelessCallOutcome::Skipped(args);
        }
        // Keep the extra key passed by array_filter outside the compiled
        // locals. A side exit transfers this tail slot to the regular frame.
        let count = num_slots as usize + usize::from(extra);
        let Some(nn_slots) = crate::kernel::stack::alloc_frame_slots(count) else {
            return FramelessCallOutcome::Skipped(args);
        };
        let slots_ptr = nn_slots.as_ptr();
        {
            let dst = unsafe { std::slice::from_raw_parts_mut(slots_ptr, count) };
            // The common case is a contiguous prefix. Only the surplus
            // scalar skips over locals, and extra_scalar ruled out a Ref.
            let mut args = args.into_iter();
            if extra {
                Self::install_argument(&mut dst[num_slots as usize], args.next_back().unwrap());
            }
            for (slot, value) in dst.iter_mut().zip(args) {
                Self::install_argument(slot, value.unref());
            }
        }
        // SAFETY: all slots are initialized and the tail matches the extra flag.
        unsafe {
            Self::enter_frameless(
                vm,
                entry,
                nn_slots,
                num_slots as usize,
                extra,
                FramelessReceiver::Callback(this_obj),
                closure_ptr,
                abi::pack_frameless_call(0, N, closure_ptr != 0, None),
            )
        }
    }

    /// Run the entry compiled for `num_slots` locals and release its allocation.
    /// The caller owns an initialized stack frame with one additional scalar
    /// slot iff `extra` is set. Receiver and closure owners outlive the call.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    unsafe fn enter_frameless<T>(
        vm: &mut Vm<'_>,
        entry: method_jit::FramelessEntryFn,
        nn_slots: std::ptr::NonNull<Zval>,
        num_slots: usize,
        extra: bool,
        receiver: FramelessReceiver<'_>,
        closure_ptr: usize,
        info: usize,
    ) -> FramelessCallOutcome<T> {
        let count = num_slots + usize::from(extra);
        let slots_ptr = nn_slots.as_ptr();
        let info = info | if extra { abi::EXTRA_SCALAR_SLOT } else { 0 };
        // SAFETY: the allocation and receiver remain live until the entry returns.
        let outcome =
            unsafe { Self::run_frameless(vm, entry, slots_ptr, receiver, closure_ptr, info) };
        #[cfg(test)]
        if extra {
            TEST_SCALAR_CALLBACKS.set(TEST_SCALAR_CALLBACKS.get() + 1);
        }
        // Generated cleanup covers only the declared frame. The tail is
        // scalar on direct return and already empty after materialization.
        if extra {
            unsafe { *slots_ptr.add(num_slots) = Zval::Undef };
        }
        unsafe { crate::kernel::stack::free_frame_slots(nn_slots, count) };
        outcome
    }

    /// Borrow initialized VmStack slots matching the compiled entry and
    /// packed argument count. The caller keeps all backing owners live and
    /// releases the reservation after the entry has reset or moved its slots.
    #[inline]
    unsafe fn run_frameless<T>(
        vm: &mut Vm<'_>,
        entry: method_jit::FramelessEntryFn,
        slots_ptr: *mut Zval,
        receiver: FramelessReceiver<'_>,
        closure_ptr: usize,
        info: usize,
    ) -> FramelessCallOutcome<T> {
        // A callback's client keeps its own handle. A VM call instead hands
        // its existing handle to the materializer or releases it on return.
        let (this_ptr, outer) = match receiver {
            FramelessReceiver::Call(Some(obj)) => {
                let ptr = obj.as_ptr();
                let prev = vm.jit_pending_receiver.replace((slots_ptr as usize, obj));
                (ptr, Some(prev))
            }
            FramelessReceiver::Call(None) => (std::ptr::null(), None),
            FramelessReceiver::Callback(obj) => (obj.map_or(std::ptr::null(), ZObj::as_ptr), None),
        };
        // Ordinary method calls usually leave the active closure unchanged.
        let prev_closure = vm.active_closure_obj;
        if prev_closure != closure_ptr {
            vm.active_closure_obj = closure_ptr;
            crate::kernel::stack::set_active_closure(closure_ptr);
        }
        let mut out_ret = Zval::Undef;
        let exit = unsafe {
            entry(
                vm as *mut Vm<'_>,
                slots_ptr,
                this_ptr,
                UNARMED_JIT_BUDGET,
                info,
                &mut out_ret as *mut Zval,
            )
        };
        if prev_closure != closure_ptr {
            vm.active_closure_obj = prev_closure;
            crate::kernel::stack::set_active_closure(prev_closure);
        }
        if let Some(prev) = outer {
            let owner = std::mem::replace(&mut vm.jit_pending_receiver, prev);
            if info & abi::BORROWED_THIS != 0
                && let Some((_, obj)) = owner
            {
                obj.drop_borrow();
            }
        }
        if exit.next_ip_or_status == abi::METHOD_EXIT_RETURN {
            FramelessCallOutcome::Returned(out_ret)
        } else {
            FramelessCallOutcome::Unwound
        }
    }

    /// Execute a hot user function/method via the native JIT when eligible
    /// (`args` are already materialized in a `Call`'s argument slice).
    #[inline]
    pub(crate) fn try_call_func(
        &self,
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &crate::opcode::OpArrayRef,
        this_obj: Option<&ZObj>,
        args: &mut [Zval],
    ) -> Option<Zval> {
        let compiled = self.get_or_compile_func(vm, func, oa, this_obj)?;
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
        oa: &crate::opcode::OpArrayRef,
        this_obj: Option<&ZObj>,
        sends: &[Op],
    ) -> Option<Zval> {
        let compiled = self.get_or_compile_func(vm, func, oa, this_obj)?;
        let frame = &vm.frames[fi];
        let caller_literals = &frame.oa()?.literals;

        match compiled {
            ir::CompiledFunc::IntFunc {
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
            ir::CompiledFunc::ObjMethodInt {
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
            ir::CompiledFunc::ObjMethodArrayInt {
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
            ir::CompiledFunc::ObjFactoryInt { entry } => {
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
            ir::CompiledFunc::RefArrayIntFunc { .. } => None,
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
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &crate::opcode::OpArrayRef,
        this_obj: Option<&ZObj>,
    ) -> Option<ir::CompiledFunc> {
        match self.func_state.get() {
            FuncState::Compiled(c) => Some(c),
            FuncState::Unsupported => None,
            FuncState::Cold => {
                self.dirty.set(true);
                let hits = self.func_hits.get().saturating_add(1);
                self.func_hits.set(hits);
                let threshold = if self.pic_recompiles.get() > 0 {
                    32
                } else if self.has_loops
                    && self
                        .loops
                        .borrow()
                        .iter()
                        .any(|s| matches!(s.state, LoopState::Ir(_)))
                {
                    // An already hot loop counts toward whole-function
                    // specialization before framed recursive calls take over.
                    FUNC_HOT_THRESHOLD - 1
                } else {
                    FUNC_HOT_THRESHOLD
                };
                if hits < threshold {
                    return None;
                }
                match ir::compile_func(func, oa, this_obj) {
                    Some(c) => {
                        #[cfg(test)]
                        TEST_COMPILED_FUNCS.set(TEST_COMPILED_FUNCS.get() + 1);
                        self.published(vm, oa);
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
        compiled: ir::CompiledFunc,
        this_obj: Option<&ZObj>,
        args: &mut [Zval],
    ) -> Option<Zval> {
        let (depth, budget) = self.func_budgets(vm)?;
        match compiled {
            ir::CompiledFunc::IntFunc {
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
            ir::CompiledFunc::RefArrayIntFunc {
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
                let ret = ir::call_packed(entry, &mut args[0], depth, budget, iargs)?;
                if ret.status != 0 {
                    return None;
                }
                Some(if returns_void {
                    Zval::Null
                } else {
                    Zval::Long(ret.value)
                })
            }
            ir::CompiledFunc::ObjMethodInt {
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
            ir::CompiledFunc::ObjMethodArrayInt {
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
            ir::CompiledFunc::ObjFactoryInt { entry } => {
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
mod tests;
