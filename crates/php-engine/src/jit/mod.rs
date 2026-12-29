//! Native AArch64 & x86_64 Tier-1 JIT compiler for `php-engine`.
//!
//! Architecture:
//! - `memory`: executable `MAP_JIT` / RWX code arena outside PHP's request heap.
//! - `asm_arm64` / `asm_x86_64`: zero-dependency native macro-assemblers with label patching.
//! - `arch`: target ABI register constants and stack-frame helpers.
//! - `abi`: runtime-verified `Zval`/`ArraySlot` layout constants and safe C-ABI bridges.
//! - `ir`: shared SSA loop compiler with guarded string reads and linear-scan allocation.
//! - `loop_jit`: OSR hot-loop compiler with unboxed register promotion, LICM, and inlining.
//! - `func_jit`: standalone native function/method compiler with direct native calls & PICs.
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
pub(crate) mod func_jit;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod ir;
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
pub(crate) mod method_jit;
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
    Compiled(loop_jit::LoopEntryFn),
    Ir(loop_jit::LoopEntryFn),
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
    has_compiled_loop: Cell<bool>,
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
                has_compiled_loop: Cell::new(false),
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
            has_compiled_loop: Cell::new(false),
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
        if self.has_compiled_loop.get() {
            return 0;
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
    pub(crate) fn ir_loop_entry(&self, header_ip: usize) -> Option<loop_jit::LoopEntryFn> {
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
        scope: Option<&std::rc::Rc<crate::class::ClassEntry>>,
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
        if self.frameless_recompiles.get() >= 2
            || self.frameless_pause.get() != 0
            || self.has_compiled_loop.get()
        {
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
        let (Some(receiver), Some(scope), Some(oa)) = (&frame.this, &frame.scope, &frame.oa) else {
            return false;
        };
        let ce = receiver.ce();
        // Plain subclass layouts already pass the generic property guard.
        // Spend at most the first refresh on a guarded subclass arm. The
        // compiler still checks the inherited slots, hooks and handlers.
        if ce.id == scope.id
            || ce.flags & crate::class::cflags::NONPLAIN_PROPS == 0
            || ce.has_internal_property_handlers
            || self.frameless_recompiles.get() != 0
            || !matches!(&*self.frameless_state.borrow(), FramelessState::Compiled(f)
                if f.expected_this_ce != Some(ce.id) && FuncRef::ptr_eq(&frame.func, &f.meta.func))
        {
            return false;
        }
        self.frameless_recompiles.set(1);
        let Some(compiled) = method_jit::compile_frameless_method(
            vm,
            &frame.func,
            oa,
            frame.scope.clone(),
            Some(ce.id),
        ) else {
            return false;
        };
        // Resolving nested calls can invalidate a shared trait op array.
        if self.compiled_scope.get() != Self::encode_scope(Some(scope.id)) {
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
        // OSR also queries this bit when a loop suppresses the fast entry.
        self.method_inline_return
            .set(matches!(&state, MethodState::Compiled(m) if m.can_inline_return));
        match &state {
            MethodState::Compiled(m) if !self.has_compiled_loop.get() => {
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
            self.published.set(false);
            self.has_compiled_loop.set(false);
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
        scope: Option<&std::rc::Rc<crate::class::ClassEntry>>,
        this_obj: Option<&ZObj>,
    ) -> Option<(method_jit::FramelessEntryFn, u32, u32)> {
        if self.frameless_unsupported.get() || !self.check_or_bind_scope(scope.map(|s| s.id)) {
            return None;
        }
        if self.has_compiled_loop.get() {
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
        scope: Option<&std::rc::Rc<crate::class::ClassEntry>>,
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
            scope.cloned(),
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
        if !self.check_or_bind_scope(vm.frames[fi].scope.as_ref().map(|s| s.id)) {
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
        // Never shadow an unboxed register-promoted OSR `loop_jit` loop!
        if self.has_compiled_loop.get() {
            return None;
        }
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
                // so hot unboxed OSR `loop_jit` loops always get first crack on call 1!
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
                    &frame.func,
                    oa_ref,
                    frame.scope.as_ref().map(|s| s.id),
                    frame.this.as_ref(),
                    can_inline_return_caller,
                );
                // A hot framed call alone doesn't show that an optional
                // reference is ever omitted. Let a direct caller with a
                // compatible argument count request that second entry.
                let refresh_frameless = match &*self.frameless_state.borrow() {
                    FramelessState::Cold => frame.func.accepts_positional_values(
                        (frame.num_args as usize).min(frame.func.num_params()),
                    ),
                    FramelessState::Compiled(_) => {
                        need_recompile && self.frameless_pause.get() == 0
                    }
                    FramelessState::Unsupported => false,
                };
                if refresh_frameless && method_jit::is_frameless_eligible(&frame.func, oa) {
                    if let Some(f) = method_jit::compile_frameless_method(
                        vm,
                        &frame.func,
                        oa_ref,
                        frame.scope.clone(),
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
                let end = frame.oa.as_ref().unwrap().num_slots as usize;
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
        &self,
        vm: &mut Vm<'_>,
        call: &mut crate::vm::Call,
        oa: &crate::opcode::OpArrayRef,
        scope: Option<&std::rc::Rc<crate::class::ClassEntry>>,
    ) -> FramelessCallOutcome {
        if self.frameless_entry.get() == 0
            || !call.args.is_on_stack()
            || call.dynamic
            || call.closure.is_some()
        {
            return FramelessCallOutcome::Skipped(());
        }
        // Materialization derives called_scope from the receiver or the
        // declaration. Static forwarding can require a different scope.
        match (&call.this, &call.called_scope) {
            (Some(obj), Some(ce)) if obj.ce().id == ce.id => {}
            (None, None) if scope.is_none() => {}
            (None, Some(ce)) if call.func.is_static() && scope.is_some_and(|s| s.id == ce.id) => {}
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
        let outcome = self.try_call_reserved(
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
        scope: Option<&std::rc::Rc<crate::class::ClassEntry>>,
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
        scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
        this: Option<ZObj>,
        implicit_this: bool,
        closure_ptr: usize,
        sends: &[Op],
    ) -> FramelessCallOutcome<Option<ZObj>> {
        if !Self::can_enter_frameless(vm) {
            return FramelessCallOutcome::Skipped(this);
        }
        let Some((entry, num_slots, value_params)) =
            self.get_or_compile_frameless(vm, func, oa_ref, scope.as_ref(), this.as_ref())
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
            let caller_oa = frame.oa.as_ref().unwrap();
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

    /// Enter Framed Method JIT mid-loop via OSR when `loop_jit` has rejected a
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
        // Only engage after `loop_jit` has explicitly marked this loop header Unsupported,
        // so pure numeric loops always get unboxed register-promoted `loop_jit` first.
        let loop_unsupported =
            self.loops.borrow().iter().any(|s| {
                s.header_ip as usize == start_ip && matches!(s.state, LoopState::Unsupported)
            });
        if !loop_unsupported {
            return None;
        }
        let oa: &OpArray = oa_ref;
        if !self.check_or_bind_scope(vm.frames[fi].scope.as_ref().map(|s| s.id)) {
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
                    &frame.func,
                    oa_ref,
                    frame.scope.as_ref().map(|s| s.id),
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
        scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
        this_obj: Option<&ZObj>,
        closure_ptr: usize,
        args: [Zval; N],
    ) -> FramelessCallOutcome<[Zval; N]> {
        if !Self::can_enter_frameless(vm) {
            return FramelessCallOutcome::Skipped(args);
        }
        let Some((entry, num_slots, value_params)) =
            self.get_or_compile_frameless(vm, func, oa_ref, scope.as_ref(), this_obj)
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

    /// Execute a hot user function/method via native ARM64 JIT when eligible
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
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &crate::opcode::OpArrayRef,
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

    fn can_probe_ir(slot: &LoopSlot, oa: &OpArray) -> bool {
        matches!(slot.state, LoopState::Cold)
            && slot.hits >= LOOP_HOT_THRESHOLD / 2
            && slot.backedge_ip - slot.header_ip < 64
            && slot.last_failed_closure == 0
            && slot.recompiles == 0
            && ir::probe_candidate(&oa.ops[slot.header_ip as usize..=slot.backedge_ip as usize])
    }

    /// Cheap backedge check called inside `'pure: loop`: returns `true` when
    /// `target` is ready to enter or compile via OSR.
    #[inline]
    pub(crate) fn should_osr_at_backedge(&self, target: usize, allow_method_osr: bool) -> bool {
        if !self.has_loops {
            return false;
        }
        let mut loops = self.loops.borrow_mut();
        for slot in loops.iter_mut() {
            if slot.header_ip as usize == target {
                return match slot.state {
                    LoopState::Compiled(_) | LoopState::Ir(_) => true,
                    LoopState::Unsupported => {
                        allow_method_osr
                            && !self.method_unsupported.get()
                            && !self.method_inline_return.get()
                    }
                    LoopState::Cold => {
                        self.dirty.set(true);
                        slot.hits = slot.hits.saturating_add(1);
                        slot.hits >= LOOP_HOT_THRESHOLD
                            || self.probe_ir.get() == Some(slot.header_ip)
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
        oa: &crate::opcode::OpArrayRef,
        ip: usize,
        timeout_countdown: &mut u32,
    ) -> Option<usize> {
        if !self.has_loops || vm.timer.armed() {
            return None;
        }
        let mut probe_only = false;
        let (slot_idx, backedge_ip, entry_fn, last_failed_closure) = {
            let mut loops = self.loops.borrow_mut();
            let idx = loops.iter().position(|s| s.header_ip as usize == ip)?;
            let slot = &mut loops[idx];
            match slot.state {
                LoopState::Unsupported => return None,
                LoopState::Ir(_) if vm.sandbox.is_some() => return None,
                LoopState::Ir(f) | LoopState::Compiled(f) => {
                    (idx, slot.backedge_ip as usize, Some(f), 0)
                }
                LoopState::Cold => {
                    self.dirty.set(true);
                    if self.probe_ir.get() == Some(slot.header_ip) {
                        self.probe_ir.set(None);
                        probe_only = slot.hits < LOOP_HOT_THRESHOLD;
                    } else {
                        slot.hits = slot.hits.saturating_add(1);
                        if slot.hits < LOOP_HOT_THRESHOLD {
                            return None;
                        }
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
                // Scan only on failure or retry. Skip recompilation while the
                // same unsupported dynamic closure is still active.
                let retry = (last_failed_closure != 0)
                    .then(|| active_dynamic_closure_func(vm, fi, oa, ip, backedge_ip));
                if retry == Some(last_failed_closure) {
                    self.loops.borrow_mut()[slot_idx].hits = 0;
                    return None;
                }
                let ir_entry = ir::compile_loop(vm, fi, oa, ip, backedge_ip);
                // A speculative miss must leave normal OSR hotness and the
                // exclusive loop tier untouched.
                if probe_only && ir_entry.is_none() {
                    return None;
                }
                match ir_entry.or_else(|| loop_jit::compile_loop(vm, fi, oa, ip, backedge_ip)) {
                    Some(f) => {
                        #[cfg(test)]
                        TEST_COMPILED_LOOPS.set(TEST_COMPILED_LOOPS.get() + 1);
                        self.dirty.set(true);
                        let mut loops = self.loops.borrow_mut();
                        loops[slot_idx].fails = 0;
                        loops[slot_idx].last_failed_closure = 0;
                        self.published(vm, oa);
                        // Both tiers live in the request arena. The IR embeds no
                        // pointers to its compilation graph or to frame storage.
                        // Keep whole-method and frameless compilation eligible
                        // alongside SSA OSR loops so frequently called methods
                        // with short inner loops never fall back to run_ops.
                        loops[slot_idx].state = if ir_entry.is_some() {
                            LoopState::Ir(f)
                        } else {
                            LoopState::Compiled(f)
                        };
                        drop(loops);
                        if ir_entry.is_none() || self.method_unsupported.get() {
                            self.has_compiled_loop.set(true);
                            self.method_entry.set(0);
                        }
                        debug_assert_eq!(self.ir_loop_entry(ip).is_some(), ir_entry.is_some());
                        f
                    }
                    None => {
                        self.dirty.set(true);
                        let mut loops = self.loops.borrow_mut();
                        let slot = &mut loops[slot_idx];
                        let cur_dyn_func = retry.unwrap_or_else(|| {
                            active_dynamic_closure_func(vm, fi, oa, ip, backedge_ip)
                        });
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
        let oa_ptr = oa.as_ptr();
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
        assert!(abi.slot_inline_matches_zval);
        assert!(abi.slot_key_matches_zval);
        assert_eq!(abi.raw_undef, [u64::from(abi.tag_undef), 0]);
        assert_eq!(abi.raw_null, [u64::from(abi.tag_null), 0]);
        assert_eq!(abi.raw_bool_false, [u64::from(abi.tag_bool), 0]);
        let [lo, hi] = abi.raw_bool_true;
        assert_eq!(
            u128::from(lo) | (u128::from(hi) << 64),
            u128::from(abi.tag_bool) | (1 << (8 * abi.bool_byte_offset))
        );
        assert!(
            abi.zobj_fast_layout,
            "ZObject direct offsets should be detected"
        );
        assert!(
            abi.zref_fast_layout,
            "Reference direct offsets should be detected"
        );
    }

    #[test]
    fn slot_address_preserves_aliased_base() {
        for slot in [0, 255, 256, 257, 4096, 65535] {
            let mut a = Assembler::new();
            a.slot_addr(ARG0, ARG0, slot);
            a.mov(RET0, ARG0);
            a.ret();
            let bytes = a.finish().unwrap();
            let (code, _) = emit_code(bytes).unwrap();
            let address: extern "C" fn(usize) -> usize = unsafe { std::mem::transmute(code) };
            assert_eq!(address(0x1234_0000), 0x1234_0000 + slot as usize * 16);
        }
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
        let (code, _) = emit_code(bytes).expect("emit executable code");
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
        let (fcode, _) = emit_code(fbytes).expect("emit fp code");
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
        let before = super::TEST_COMPILED_LOOPS.get();
        let out = eval_php(src);
        let after = super::TEST_COMPILED_LOOPS.get();
        assert!(
            after > before,
            "JIT did NOT compile loop for case `{name}` (before={before}, after={after})"
        );
        out
    }

    #[test]
    fn osr_rebinds_packed_rows_and_preserves_the_last_owner() {
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $rows = [[1, 2], [3, 4], [5, 6], [7, 8]];
                $sum = 0;
                for ($i = 0; $i < 100; ++$i) {
                    $row = $rows[$i & 3];
                    $sum += $row[0];
                    $sum += $row[1];
                }
                $row[0] = 99;
                echo $sum, ',', $row[1], ',', $rows[3][0];",
                "packed row binding"
            ),
            "900,8,7"
        );
    }

    #[test]
    fn cached_row_loop_accepts_fresh_frames_without_recompiling() {
        let mut src = String::from(
            "<?php
            function sum_rows($rows) {
                $sum = 0;
                for ($i = 0; $i < 128; ++$i) {
                    $row = $rows[$i];
                    $sum += $row[1];
                }
                return $sum;
            }
            $rows = array_fill(0, 128, [0.5, 3]);",
        );
        // No caller loop: only the callee can increment the OSR counter.
        src.push_str(&"echo sum_rows($rows), ',';".repeat(80));
        let before = super::TEST_COMPILED_LOOPS.get();
        assert_eq!(eval_php(&src), "384,".repeat(80));
        assert_eq!(super::TEST_COMPILED_LOOPS.get() - before, 1);
    }

    #[test]
    fn osr_row_exit_keeps_prior_updates_and_the_current_row() {
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $rows = array_fill(0, 80, [1, 2]);
                $rows[79] = [5, '7'];
                $sum = 0;
                for ($i = 0; $i < 80; ++$i) {
                    $row = $rows[$i];
                    $sum += $row[0];
                    $sum += $row[1];
                }
                echo $sum, ',', $row[0], ',', $row[1];",
                "packed row side exit"
            ),
            "249,5,7"
        );
    }

    #[test]
    fn osr_row_column_checks_the_key_on_each_row() {
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $rows = [['price' => 3, 'tax' => 20], ['tax' => 10, 'price' => -1]];
                $sum = 0;
                for ($i = 0; $i < 128; ++$i) {
                    $row = $rows[$i & 1];
                    $sum += $row['price'];
                    $sum += $row['price'];
                }
                $row['price'] = 123;
                echo $sum, ',', $row['price'], ',', $rows[1]['price'];",
                "literal row column"
            ),
            "256,123,-1"
        );
    }

    #[test]
    fn cached_row_column_uses_the_current_frames_key() {
        let before = super::TEST_COMPILED_LOOPS.get();
        assert_eq!(
            eval_php(
                "<?php
                function scan($rows, $key) {
                    $sum = 0;
                    for ($i = 0; $i < 128; ++$i) {
                        $row = $rows[$i];
                        $sum += $row[$key];
                    }
                    echo $sum, ',';
                }
                $rows = array_fill(0, 128, ['qty' => 3, 1 => 0, '01' => 5]);
                scan($rows, 'qty');
                scan($rows, '1');
                scan($rows, '01');
                scan($rows, 1);"
            ),
            "384,0,640,0,"
        );
        assert_eq!(super::TEST_COMPILED_LOOPS.get() - before, 1);
    }

    #[test]
    fn row_column_miss_replays_the_iteration_once() {
        assert_eq!(
            eval_php_assert_jit(
                "<?php
                $rows = array_fill(0, 80, ['p' => 1]);
                $rows[79] = ['p' => '7'];
                $sum = 0;
                for ($i = 0; $i < 80; ++$i) {
                    $row = $rows[$i];
                    $sum += 3;
                    $sum += $row['p'];
                }
                echo $sum, ',', $row['p'];",
                "row column type exit"
            ),
            "326,7"
        );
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
        let before = super::TEST_COMPILED_FUNCS.get();
        let out = eval_php(src);
        let after = super::TEST_COMPILED_FUNCS.get();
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
        let before_bt = super::TEST_COMPILED_FUNCS.get();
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
        let after_bt = super::TEST_COMPILED_FUNCS.get();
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
        let before_fe = super::TEST_COMPILED_LOOPS.get();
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
        let after_fe = super::TEST_COMPILED_LOOPS.get();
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

    #[test]
    fn method_jit_mixed_zval_oop_string_correctness() {
        let before = super::TEST_COMPILED_METHODS.get();
        let out = eval_php(
            "<?php
            class Scanner {
                public const STATE_READY = 'READY';
                public const STATE_DONE = 'DONE';
                public string $state = self::STATE_READY;
                public int $pos = 0;
                public int $hits = 0;
                public function __construct(public string $input) {}
                public function step(string $needle): bool {
                    if ($this->state === self::STATE_DONE) {
                        return false;
                    }
                    $len = strlen($this->input);
                    if ($this->pos >= $len) {
                        $this->state = self::STATE_DONE;
                        return false;
                    }
                    $tag = match ($needle) {
                        'alpha' => 'A',
                        'beta' => 'B',
                        'gamma' => 'C',
                        'delta' => 'D',
                        default => 'X',
                    };
                    if (is_string($tag) && $tag !== 'Z') {
                        $this->hits++;
                    }
                    $this->pos += 1;
                    return $this instanceof Scanner;
                }
            }
            $s = new Scanner('abcdefghij');
            $n = 0;
            for ($i = 0; $i < 20; $i++) {
                if ($s->step($i % 2 === 0 ? 'alpha' : 'other')) {
                    $n++;
                }
            }
            echo $n, ':', $s->hits, ':', $s->state;",
        );
        assert_eq!(out, "10:10:DONE");
        let after = super::TEST_COMPILED_METHODS.get();
        assert!(
            after > before,
            "Method JIT did NOT compile Scanner::step (before={before}, after={after})"
        );
    }

    #[test]
    fn framed_two_argument_returns_skip_empty_verifier_and_moved_slots() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = super::TEST_FRAMED_TAILS.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function projectPair($prefix, $items): array {
                static $n = 0;
                ++$n;
                return array_map(function ($v) use ($prefix) { return $prefix . $v; }, $items);
            }
            for ($i = 0; $i < 160; ++$i) $out = projectPair('v', [$i, $i + 1]);
            echo implode(',', $out);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"v159,v160");
        assert!(super::TEST_FRAMED_TAILS.get() - before > 100);
    }

    #[test]
    fn frameless_property_operations_preserve_aliases_and_lexical_scope() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Record {
                public string $text = '';
                public array $items = [];
                private function __construct(string $prefix = '') { $this->text = $prefix; }
                static function make($s): self { return new self($s); }
                function append($s) { $this->text .= $s; }
                function populated(): bool { return $this->items !== []; }
            }
            class ChildRecord extends Record {}
            class Hooked extends Record {
                public string $text { get => $this->text; set { echo 'set:'; $this->text = $value; } }
                public function __construct() { $this->text = 'x'; }
            }
            function emptyRef(&$a) { if ([] === $a) return 'e'; return 'n'; }
            for ($i = 0; $i < 120; ++$i) {
                $r = ChildRecord::make('a');
                $r->append('b');
                $x = $r->populated();
                $a = [];
                $v = emptyRef($a);
            }
            echo get_class($r), ':', $r->text, ':', (int)$x, ':', $v, ':';
            $r->items[4] = 3;
            $a = [1];
            echo (int)$r->populated(), ':', emptyRef($a), ':';
            $alias = &$r->text;
            $r->append('c');
            echo $alias, ':';
            $h = new Hooked;
            $h->append('y');
            echo $h->text, ':';
            try { Record::make([]); } catch (TypeError $e) { echo 'type'; }
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"Record:ab:0:e:1:n:abc:set:set:xy:type");
        let ce = &vm.classes[b"record".as_slice()];
        for method in ["make", "append", "populated"] {
            let jit = ce.methods[method.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{method}");
            assert_eq!(jit.frameless_pause.get(), 0, "{method}");
        }
    }

    #[test]
    fn framed_iterator_and_nested_calls_resume_once_on_exception() {
        let before = super::TEST_COMPILED_METHODS.get();
        let out = eval_php(
            r#"<?php
            class Values implements IteratorAggregate {
                public int $calls = 0;
                function getIterator(): Traversable {
                    ++$this->calls;
                    if ($this->calls == 100) throw new Exception('iterator');
                    return new ArrayIterator($this->calls % 2 ? [2, 3] : []);
                }
                function consume($item) { return $item->n; }
            }
            class Entry {
                function __construct(public int $n) {
                    if ($n === 999) throw new Exception('constructor');
                }
            }
            function collect($values, $offset) {
                $sum = 0;
                foreach ($values as $v) $sum += $values->consume(new Entry($v + $offset));
                return $sum;
            }
            $values = new Values;
            $total = 0;
            for ($i = 0; $i < 120; ++$i) {
                try { $total += collect($values, $i == 110 ? 997 : 0); }
                catch (Exception $e) { echo $e->getMessage(), ':'; }
            }
            echo $values->calls, ':', $total;
            "#,
        );
        assert_eq!(out, "iterator:constructor:120:295");
        assert!(super::TEST_COMPILED_METHODS.get() > before);
    }

    #[test]
    fn register_sends_keep_the_called_scope_and_unwind_once() {
        let before = super::TEST_SHORT_CALLS.get();
        let out = eval_php(
            r#"<?php
            class ParentFrame {
                function inner($s, int $n) {
                    static $calls = 0;
                    ++$calls;
                    if ($n === 125) throw new Exception($s . $calls);
                    return static::class . $s . $calls;
                }
                function outer($n) { return $this->inner('!', $n); }
            }
            class ChildFrame extends ParentFrame {}
            $c = new ChildFrame;
            for ($i = 1; $i <= 150; ++$i) {
                try { $result = $c->outer($i); }
                catch (Exception $e) { echo $e->getMessage(), ':', $e->getTrace()[1]['function'], ':'; }
            }
            echo $result;
            "#,
        );
        assert_eq!(out, "!125:outer:ChildFrame!150");
        assert!(super::TEST_SHORT_CALLS.get() > before);
    }

    #[test]
    fn setter_paths_keep_hooks_and_types_live() {
        let before = super::setter::TEST_STORES.get();
        let out = eval_php(
            r#"<?php
            class Store {
                static bool $quiet = true;
                public int $n {
                    set {
                        if (!self::$quiet) { echo 'hook:'; $value++; }
                        $this->n = $value;
                    }
                }
                function write($x) {
                    static $runs = 0;
                    ++$runs;
                    $this->n = $x;
                }
            }
            $s = new Store;
            for ($i = 0; $i < 180; ++$i) $s->write($i);
            echo $s->n, ':';
            Store::$quiet = false;
            $s->write('21');
            echo $s->n, ':';
            try { $s->write([]); } catch (TypeError $e) { echo 'type'; }
            "#,
        );
        assert_eq!(out, "179:hook:22:type");
        assert!(super::setter::TEST_STORES.get() - before > 100);
    }

    #[test]
    fn fluent_store_preserves_result_and_falls_back_on_aliases() {
        let before = super::setter::TEST_STORES.get();
        let out = eval_php(
            r#"<?php
            class Writer {
                public int $n = 0;
                function put(int $n): static { $this->n = $n; return $this; }
            }
            class Other extends Writer {
                function put(int $n): static { $this->n = -$n; return $this; }
            }
            function write($o, $n) { return $o->put($n); }
            $w = new Writer;
            for ($i = 0; $i < 180; ++$i) $same = write($w, $i);
            echo (int)($same === $w), ':', $same->n, ':';
            $alias =& $w->n;
            write($w, '18');
            echo $alias, ':', write(new Other, 4)->n;
            "#,
        );
        assert_eq!(out, "1:179:18:-4");
        assert!(super::setter::TEST_STORES.get() - before > 100);
    }

    #[test]
    fn polymorphic_framed_calls_keep_wide_arguments_and_scope() {
        let before = super::TEST_SHORT_CALLS.get();
        let out = eval_php(
            r#"<?php
            class Base {
                function act($a, $b, $c, $d = 7) {
                    static $n = 0;
                    return static::class . ':' . (++$n + $a + $b + $c + $d);
                }
            }
            class Child extends Base {}
            class Alt {
                function act($a, $b, $c) {
                    static $n = 0;
                    return static::class . ':' . (++$n + $a - $b - $c);
                }
            }
            function send($o, $n) { return $o->act($n, 2, 3); }
            $a = new Child;
            $b = new Alt;
            for ($i = 0; $i < 180; ++$i) $r = send($i % 2 ? $a : $b, $i);
            echo $r, ':', send($b, 10);
            "#,
        );
        assert_eq!(out, "Child:281:Alt:96");
        assert!(super::TEST_SHORT_CALLS.get() - before > 100);
    }

    #[test]
    fn late_framed_receiver_reuses_its_resolved_target() {
        let before = super::TEST_METHOD_RESOLUTIONS.get();
        let out = eval_php(
            r#"<?php
            class First { function run($a, $b, $c) { return $a + $b + $c; } }
            class Later {
                function run($a, $b, $c) {
                    static $calls = 0;
                    return ++$calls + $a + $b + $c;
                }
            }
            function dispatch($obj, $n) {
                static $invocations = 0;
                ++$invocations;
                return $obj->run($n, 2, 3);
            }
            $a = new First;
            $b = new Later;
            for ($i = 0; $i < 120; ++$i) dispatch($a, $i);
            for ($i = 0; $i < 200; ++$i) $last = dispatch($b, $i);
            echo $last, ':', dispatch($a, 3);
            "#,
        );
        assert_eq!(out, "404:8");
        let resolutions = super::TEST_METHOD_RESOLUTIONS.get() - before;
        assert!((1..20).contains(&resolutions), "{resolutions} resolutions");
    }

    #[test]
    fn late_receiver_uses_the_published_method_link() {
        let before = super::TEST_METHOD_RESOLUTIONS.get();
        let out = eval_php(
            r#"<?php
            class Early { function value($n) { return 1 + $n; } }
            class Late { function value($n, $add = 5) { return $n + $add; } }
            function invoke($obj, $n) { return $obj->value($n); }
            $a = new Early;
            $b = new Late;
            for ($i = 0; $i < 160; ++$i) invoke($a, $i);
            $sum = 0;
            for ($i = 0; $i < 300; ++$i) $sum += invoke($b, $i);
            echo $sum;
            "#,
        );
        assert_eq!(out, "46350");
        let resolutions = super::TEST_METHOD_RESOLUTIONS.get() - before;
        assert!((1..20).contains(&resolutions), "{resolutions} resolutions");
    }

    #[test]
    fn positional_closures_capture_before_later_arguments() {
        let before = super::TEST_CLOSURE_SENDS.get();
        let out = eval_php(
            r#"<?php
            function consume($callback, $value) { return $callback($value); }
            function run($value) {
                return consume(static fn($x) => $x + $value, ++$value);
            }
            for ($i = 0; $i < 150; ++$i) $result = run($i);
            echo $result;
            "#,
        );
        assert_eq!(out, "299");
        assert!(super::TEST_CLOSURE_SENDS.get() - before > 100);
    }

    #[test]
    fn explicit_receivers_and_pending_arguments_enter_compiled_frames() {
        let short = super::TEST_SHORT_CALLS.get();
        let pending = super::TEST_PENDING_FRAMES.get();
        let out = eval_php(
            r#"<?php
            class Target {
                function run($self, $n) {
                    static $hits = 0;
                    if ($this !== $self) throw new Exception('receiver');
                    return ++$hits + $n;
                }
            }
            function direct($obj, $n) { return $obj->run($obj, $n); }
            function deferred($obj, $n) { return $obj->run($obj, [1, $n][1]); }
            $obj = new Target;
            for ($i = 0; $i < 150; ++$i) {
                $a = direct($obj, 3);
                $b = deferred($obj, 5);
            }
            echo $a, ':', $b;
            "#,
        );
        assert_eq!(out, "302:305");
        assert!(super::TEST_SHORT_CALLS.get() > short);
        assert!(super::TEST_PENDING_FRAMES.get() > pending);
    }

    #[test]
    fn nested_constructor_reuses_the_allocated_receiver() {
        let before = super::TEST_COMMITTED_ENTRIES.get();
        let out = eval_php(
            r#"<?php
            class Input {
                public int $next = 0;
                function read() { return ++$this->next; }
                function make($fee) { return new Product($this->read(), $fee); }
            }
            class Product {
                public int $value;
                function __construct(int $n, int $fee) {
                    $this->value = $n + $fee;
                    if ($n === 115) throw new Exception('failed');
                }
            }
            $input = new Input;
            for ($i = 0; $i < 140; ++$i) {
                try { $p = $input->make(2); }
                catch (Exception $e) { echo $e->getTrace()[1]['function'], ':'; }
            }
            echo $input->next, ':', $p->value;
            "#,
        );
        assert_eq!(out, "make:140:142");
        assert!(super::TEST_COMMITTED_ENTRIES.get() > before);
    }

    #[test]
    fn nested_constructor_and_offset_sends_keep_native_entries() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class Sequence {
                    public int $n = 0;
                    function read() { return ++$this->n; }
                }
                class Sample {
                    private static array $tags = ['x' => 'tag'];
                    public array $groups = ['x' => ['a', 'b']];
                    private function __construct(public int $n, public int $scale) {}
                    static function make($seq) { return new self($seq->read(), 2); }
                    function wrap($s) { return $s . '!'; }
                    function joinGroup($k) { return $this->wrap(implode('-', $this->groups[$k])); }
                    function copyGroup($k, $tail) { return array_merge($this->groups[$k], $tail); }
                    function check($k, $group) { return $this->groups[$k] === $group; }
                    function tag($k) { return self::$tags[$k] ?? '-'; }
                }
                $seq = new Sequence;
                for ($i = 0; $i < 180; ++$i) {
                    $v = Sample::make($seq);
                    $s = $v->joinGroup('x');
                    $a = $v->copyGroup('x', ['c']);
                    $b = $v->check('x', ['a', 'b']);
                    $t = $v->tag('x');
                }
                echo $v->n, $s, $a[2], $b, $t;
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"180a-b!c1tag");
        let ce = &vm.classes[b"sample".as_slice()];
        for name in ["make", "joingroup", "copygroup", "check", "tag"] {
            let jit = ce.methods[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing compiled {name}");
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
            if name == "make" {
                assert_eq!(f.meta.pending_outer.len(), 2);
            }
        }
    }

    #[test]
    fn native_variadic_tail_survives_a_type_miss() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                function collect_tail($base, int ...$values) {
                    return $base + count($values) + $values[1];
                }
                function send_tail($n) { return collect_tail(2, 3, $n); }
                for ($i = 0; $i < 160; ++$i) $last = send_tail($i);
                echo $last, ':', send_tail('41'), ':';
                try { send_tail([]); } catch (TypeError $e) { echo 'type'; }
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"163:45:type");
        let oa = vm.functions[b"collect_tail".as_slice()].op_array().unwrap();
        assert_ne!(oa.jit().frameless_entry.get(), 0);
    }

    #[test]
    fn committed_arguments_survive_a_frameless_side_exit() {
        let before = super::TEST_COMMITTED_ENTRIES.get();
        let out = eval_php(
            r#"<?php
            class Meter {
                public int $hits = 0;
                function next(): int { return ++$this->hits; }
                function adjust(int $value, int $fee = 2): int {
                    if ($value === 98) throw new Exception("stop");
                    return $value + $fee;
                }
                function run(): int { return $this->adjust($this->next()); }
            }
            $m = new Meter;
            $total = 0;
            for ($i = 0; $i < 120; ++$i) {
                try { $total += $m->run(); }
                catch (Exception $e) {
                    echo $e->getMessage(), ':', $e->getTrace()[1]['function'], ':';
                }
            }
            echo $total, ':', $m->hits;
            "#,
        );
        assert_eq!(out, "stop:run:7400:120");
        assert!(super::TEST_COMMITTED_ENTRIES.get() > before);
    }

    #[test]
    fn nested_positional_calls_keep_frameless_continuations() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                function pieces($slow) {
                    if ($slow) echo '!';
                    return ['a', 'b'];
                }
                function join_pieces($slow) { return implode('-', pieces($slow)); }
                function select_piece($index, $parts) { return $parts[$index]; }
                function pick($slow) { return select_piece(1, pieces($slow)); }
                for ($i = 0; $i < 160; ++$i) {
                    $a = join_pieces(false);
                    $b = pick(false);
                }
                echo $a, $b, join_pieces(true), pick(true);
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"a-bb!a-b!b");
        for name in ["join_pieces", "pick"] {
            let jit = vm.functions[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing compiled {name}");
            };
            assert_eq!(f.meta.pending_outer.len(), 1, "{name}");
            assert_eq!(f.meta.pending_outer[0].literals.len(), 1, "{name}");
        }
    }

    #[test]
    fn pending_predicates_resume_after_a_committed_child() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class Reader {
                    public int $count = 0;
                    function read($v) {
                        ++$this->count;
                        if ($v === 'slow') echo '!';
                        return $v;
                    }
                }
                function checked($r, $v) { return assert(false !== $r->read($v), 'bad'); }
                function tested($r, $v) { return is_numeric($r->read($v) === 'x'); }
                $r = new Reader;
                for ($i = 0; $i < 180; ++$i) {
                    checked($r, 'x');
                    tested($r, 'x');
                }
                echo checked($r, 'slow');
                try { checked($r, false); } catch (AssertionError $e) { echo $e->getMessage(); }
                echo (int)tested($r, 'slow'), ':', $r->count;
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"!1bad!0:363");
        for name in ["checked", "tested"] {
            let jit = vm.functions[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing compiled {name}");
            };
            assert!(
                f.meta
                    .pending_outer
                    .iter()
                    .any(|site| site.resume.start() < site.resume.end()),
                "{name}"
            );
        }
    }

    #[test]
    fn framed_array_arguments_resume_at_the_first_unconsumed_send() {
        let before = super::TEST_ARRAY_SENDS.get();
        let out = eval_php(
            r#"<?php
            function consume_list($a, $v) { return $a[1] + $v; }
            function consume_map($a, &$v) { $v += $a['x']; return $v; }
            function arrays($x, $v) {
                static $count = 0;
                $n = ++$count;
                $one = consume_list([$x, $n], $v);
                return $one + consume_map(['x' => $x, 'n' => $n], $v) + $v;
            }
            for ($i = 0; $i < 160; ++$i) $result = arrays($i, 1);
            echo $result;
            "#,
        );
        assert_eq!(out, "481");
        assert!(super::TEST_ARRAY_SENDS.get() - before > 100);
    }

    #[test]
    fn positional_runs_preserve_early_arguments_across_callbacks() {
        let before = super::TEST_SEND_RUNS.get();
        let out = eval_php(
            r#"<?php
            function collect($a, $b, $c, $d, $e) {
                return "$a:$b:$c:$d:$e";
            }
            function send_group($a, $change, $tail) {
                return collect($a, 2, $change($a), $a, $tail);
            }
            $change = function (&$a) { $a++; return 9; };
            for ($i = 0; $i < 120; $i++) $value = send_group($i, $change, 'end');
            echo $value;
        "#,
        );
        assert_eq!(out, "119:2:9:120:end");
        assert!(super::TEST_SEND_RUNS.get() - before > 100);
    }

    #[test]
    fn local_receiver_survives_nested_construction_and_materialization() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Item {
                public int $n;
                function __construct(int $n) {
                    if ($n < 0) echo '!';
                    $this->n = $n + 1;
                }
            }
            class Sink {
                function accept(Item $item, int $fee = 2): int {
                    return $item->n + $fee;
                }
            }
            function deliver($sink, $n) { return $sink->accept(new Item($n)); }
            $s = new Sink;
            for ($i = 0; $i < 180; ++$i) $v = deliver($s, $i);
            echo $v, deliver($s, -1), deliver($s, 0);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"182!23");
        let jit = vm.functions[b"deliver".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing native caller");
        };
        assert_eq!(f.meta.pending_outer.len(), 1);
        assert_ne!(jit.frameless_entry.get(), 0);
    }

    #[test]
    fn inherited_entry_recovers_without_bypassing_overridden_hooks() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class ParentValue {
                    public string $text = 'a';
                    function read(): string { return $this->text . '!'; }
                }
                class ChildValue extends ParentValue {
                    public int $unrelated { get => 1; }
                }
                class OverrideValue extends ParentValue {
                    public string $text { get => 'hook'; set => $value; }
                }
                function fetch(ParentValue $v): string { return $v->read(); }
                $v = new ChildValue;
                for ($i = 0; $i < 128; ++$i) $s = fetch($v);
                // The hook exits once. Both following reads should stay native.
                echo $s, fetch(new OverrideValue), fetch($v), fetch($v);
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"a!hook!a!a!");
        let ce = &vm.classes[b"parentvalue".as_slice()];
        let method = &ce.methods[b"read".as_slice()];
        let jit = method.op_array().unwrap().jit();
        assert_ne!(jit.frameless_entry.get(), 0);
        assert_eq!(jit.frameless_pause.get(), 0);
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing inherited entry");
        };
        assert_eq!(f.meta.exit_score.get(), 0);
    }

    #[test]
    fn compiled_calls_take_prepared_arrays_and_constructor_receivers() {
        let ctors = super::TEST_RESERVED_CTORS.get();
        let frames = super::TEST_PREPARED_METHODS.get();
        let arrays = super::TEST_ARRAY_PREFIXES.get();
        let out = eval_php(
            r#"<?php
            class Row {
                public int $value;
                function __construct(array $row, int $offset = 2) {
                    if ($row[0] < 0) throw new Exception('negative');
                    $this->value = $row[1] + $offset;
                }
                function record($fields) {
                    static $calls = 0;
                    return ++$calls + $fields['value'];
                }
            }
            class Sample extends Row {}
            function build($n) {
                $obj = new Sample([$n, $n]);
                return $obj->record(['value' => $obj->value, 'n' => $n]);
            }
            // A mixed key keeps the prepared constructor path live alongside
            // the direct packed-argument call in build().
            function prepared($n) { return new Sample([$n, $n, 'tag' => 1]); }
            for ($i = 0; $i < 150; ++$i) {
                $value = build($i);
                $row = prepared($i);
            }
            echo $row->value, ':';
            try { build(-1); } catch (Exception $e) { echo $e->getMessage(), ':'; }
            echo $value, ':', build(0);
            "#,
        );
        assert_eq!(out, "151:negative:301:153");
        assert!(super::TEST_RESERVED_CTORS.get() > ctors);
        assert!(super::TEST_PREPARED_METHODS.get() > frames);
        assert!(super::TEST_ARRAY_PREFIXES.get() - arrays > 200);
    }

    #[test]
    fn pending_call_reuses_stack_slots_and_materializes_once() {
        let before = super::TEST_PENDING_ENTRIES.get();
        let out = eval_php(
            r#"<?php
            class Reader {
                function read($value, $extra = 2) {
                    if ($value < 0) throw new Exception("stop");
                    return $value + $extra;
                }
            }
            $r = new Reader;
            $sum = 0;
            for ($i = 0; $i < 100; ++$i) {
                try {
                    $sum += $r->read($i === 98 ? -1 : $i + 1);
                } catch (Exception $e) {
                    echo $e->getMessage(), ":";
                }
            }
            echo $sum;
            "#,
        );
        assert_eq!(out, "stop:5149");
        assert!(super::TEST_PENDING_ENTRIES.get() > before);
    }

    #[test]
    fn pending_static_call_can_omit_an_optional_reference() {
        let before = super::TEST_PENDING_ENTRIES.get();
        let out = eval_php(
            r#"<?php
            class Counter {
                static function add(int $x, int &$sum = 2) {
                    $sum += $x;
                    if ($x < 0) throw new Exception(static::class);
                    return $sum;
                }
            }
            // Publish the value entry through adjacent sends, then reuse
            // it from a call with a non-adjacent argument expression.
            for ($i = 0; $i < 32; ++$i) Counter::add($i);
            $total = 0;
            for ($i = 0; $i < 100; ++$i) {
                try {
                    $total += Counter::add($i === 98 ? -1 : $i + 1);
                } catch (Exception $e) {
                    echo $e->getMessage(), ":";
                }
            }
            $x = 5;
            echo $total, ":", Counter::add(7, $x), ":", $x;
            "#,
        );
        assert_eq!(out, "Counter:5149:12:12");
        assert!(super::TEST_PENDING_ENTRIES.get() > before);
    }

    #[test]
    fn implicit_method_reuses_pending_slots() {
        let before = super::TEST_PENDING_ENTRIES.get();
        let out = eval_php(
            r#"<?php
            class Pricing {
                function apply(int $price, int $fee = 2): int {
                    return $price < 1000 ? $price + $fee : $price - 1;
                }
                function run(int $n): int {
                    $sum = 0;
                    for ($i = 0; $i < $n; ++$i) $sum += $this->apply($i % 2000);
                    return $sum;
                }
            }
            $p = new Pricing;
            echo $p->run(120);
            "#,
        );
        assert_eq!(out, "7380");
        assert!(super::TEST_PENDING_ENTRIES.get() > before);
    }

    #[test]
    fn closure_calls_consume_local_and_transformed_arguments() {
        let before = super::TEST_CLOSURE_TAILS.get();
        let out = eval_php(
            r#"<?php
            function apply($f, $v) { return $f($v); }
            function run($items, $n) {
                $a = apply(static fn($v) => $v + $n, $n);
                return apply(static fn($v) => $v[0] + $a, array_values($items));
            }
            for ($i = 0; $i < 160; ++$i) $result = run(['x' => $i], $i);
            echo $result;
            "#,
        );
        assert_eq!(out, "477");
        assert!(super::TEST_CLOSURE_TAILS.get() - before > 200);
    }

    #[test]
    fn framed_reset_fetches_first_key_and_value_once() {
        let before = super::TEST_FIRST_FETCHES.get();
        let pairs = super::TEST_PAIR_FETCHES.get();
        let out = eval_php(
            r#"<?php
            function walk($rows) {
                static $calls = 0;
                ++$calls;
                $sum = 0;
                foreach ($rows as $key => $value) $sum += $key * $value;
                return $sum;
            }
            $rows = [10, 3, 5];
            unset($rows[0]);
            for ($i = 0; $i < 160; ++$i) $total = walk($rows);
            echo $total, ':', walk([]), ':', walk(new ArrayIterator($rows));
            "#,
        );
        assert_eq!(out, "13:0:13");
        assert!(super::TEST_FIRST_FETCHES.get() - before > 100);
        assert!(super::TEST_PAIR_FETCHES.get() - pairs > 100);
    }

    #[test]
    fn lexical_defaults_and_argument_expressions_stay_frameless() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class Base { const DEFAULT_VALUE = 'a'; }
                class Choices extends Base {
                    const A = 'a', B = 'b';
                    function selected(string $s = parent::DEFAULT_VALUE): bool {
                        return in_array($s, [self::A, self::B], true);
                    }
                    function strip($s, $p) { return substr($s, strlen($p)); }
                }
                $choices = new Choices;
                for ($i = 0; $i < 160; ++$i) {
                    $a = $choices->selected();
                    $b = $choices->strip('abc', 'ab');
                }
                echo (int)$a, $b, (int)$choices->selected('x');
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"1c0");
        let ce = &vm.classes[b"choices".as_slice()];
        for name in ["selected", "strip"] {
            let jit = ce.methods[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing frameless entry for {name}");
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
        }
    }

    #[test]
    fn array_union_and_silent_scalar_offsets_stay_frameless() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                function prepend($n, $row) { return ['id' => $n] + $row; }
                function field($row, $key) { return $row[$key] ?? 'absent'; }
                $row = ['id' => 0, 'keep' => 4];
                for ($i = 0; $i < 128; ++$i) {
                    $updated = prepend($i, $row);
                    $missing = field(null, 'id');
                }
                echo $updated['id'], ':', $updated['keep'], ':', $row['id'], ':', $missing;
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"127:4:0:absent");
        for name in ["prepend", "field"] {
            let jit = vm.functions[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing frameless entry for {name}");
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
        }
    }

    #[test]
    fn scalar_builtin_arguments_keep_callbacks_frameless() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function field(array $row): string { return rawurlencode($row['field']); }
            function selected(string $s): bool {
                return in_array(urldecode(explode(':', $s)[0]), ['a b'], true);
            }
            $rows = array_fill(0, 128, ['field' => 'a b']);
            echo array_map('field', $rows)[127];
            echo count(array_filter(array_fill(0, 128, 'a+b:c'), 'selected'));
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"a%20b128");
        for name in ["field", "selected"] {
            let oa = vm.functions[name.as_bytes()].op_array().unwrap();
            let state = oa.jit().frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing frameless entry for {name}")
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
            assert_ne!(oa.jit().frameless_entry.get(), 0, "{name}");
        }
    }

    #[test]
    fn offset_calls_keep_native_entries_for_local_and_temporary_arrays() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(vm.run_direct(r#"
            namespace Fields;
            function quote($row) { return preg_quote($row['key'], '/'); }
            function trimField($row) { return strtoupper(trim($row['key'])); }
            function member($row) { return in_array($row['key'], ['a/b'], true); }
            function decode($s) { return rawurldecode(explode('::', $s)[1]); }
            function selected($s) { return in_array(rawurldecode(explode('::', $s)[1]), ['a b'], true); }
            function first($s) { return in_array(urldecode(explode(':', $s)[0]), ['a b'], true); }
            $rows = array_fill(0, 128, ['key' => 'a/b']);
            $parts = array_fill(0, 128, 'k::a%20b');
            $long = array_fill(0, 128, 'a+b:' . str_repeat('.', 150));
            echo array_map(__NAMESPACE__ . '\quote', $rows)[127];
            echo array_map(__NAMESPACE__ . '\trimField', $rows)[127];
            echo count(array_filter($rows, __NAMESPACE__ . '\member'));
            echo array_map(__NAMESPACE__ . '\decode', $parts)[127];
            echo count(array_filter($parts, __NAMESPACE__ . '\selected'));
            echo count(array_filter($long, __NAMESPACE__ . '\first'));
        "#), 0);
        assert_eq!(vm.take_output(), br"a\/bA/B128a b128128");
        for name in [
            "quote",
            "trimfield",
            "member",
            "decode",
            "selected",
            "first",
        ] {
            let jit = vm.functions[format!("fields\\{name}").as_bytes()]
                .op_array()
                .unwrap()
                .jit();
            let state = jit.frameless_state.borrow();
            let super::FramelessState::Compiled(f) = &*state else {
                panic!("missing frameless entry for {name}");
            };
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
        }
    }

    #[test]
    fn frameless_scalar_callback_preserves_extra_key() {
        let before = super::TEST_SCALAR_CALLBACKS.get();
        let out = eval_php(
            r#"<?php
            function observe_filter() { return debug_backtrace(0, 2)[1]['args']; }
            $filtered = array_filter(range(1000, 1199), static function ($price) {
                if ($price === 1197) echo json_encode(observe_filter());
                return $price > 1100;
            }, ARRAY_FILTER_USE_BOTH);
            echo ':', count($filtered);
            "#,
        );
        assert_eq!(out, "[1197,197]:99");
        assert!(super::TEST_SCALAR_CALLBACKS.get() > before);
    }

    #[test]
    fn integer_guard_restarts_before_the_first_effect() {
        let out = eval_php_assert_func_jit(
            r#"<?php
                function report($n) { echo "seen:$n;"; }
                function guarded($n) {
                    if ($n < 0) { report($n); return $n + 100; }
                    return (($n * 3) + 1) & 255;
                }
                for ($i = 0; $i < 128; ++$i) { $last = guarded($i); }
                echo $last, ':', guarded(-1), ':', guarded(2);
            "#,
            "guarded integer continuation",
        );
        assert_eq!(out, "126:seen:-1;99:7");
    }

    #[test]
    fn successful_property_reads_refresh_a_cold_frameless_loop() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class Point { public int $x = 3; }
                function total($items) {
                    $sum = 0;
                    foreach ($items as $item) $sum += $item->x;
                    return $sum;
                }
                for ($i = 0; $i < 20; ++$i) total([]);
                $items = array_fill(0, 128, new Point);
                echo total($items), ':', total($items);
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"384:384");
        let oa = vm.functions[b"total".as_slice()].op_array().unwrap();
        let jit = oa.jit();
        assert_eq!(jit.frameless_recompiles.get(), 1);
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing refreshed entry")
        };
        assert_eq!(f.meta.exit_score.get(), 0);
        assert!(!f.cold_sites.ready(oa));
    }

    #[test]
    fn cold_call_waits_for_a_resolved_target() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function choose($s) {
                if ($s === '') { return strrev($s); }
                return $s . '!';
            }
            for ($i = 0; $i < 200; ++$i) { choose('x'); }
        "#
            ),
            0
        );
        let oa = vm.functions[b"choose".as_slice()]
            .op_array()
            .unwrap()
            .clone();
        let jit = oa.jit();
        assert_ne!(jit.frameless_entry.get(), 0);
        assert_eq!(jit.frameless_recompiles.get(), 0);
        assert_eq!(jit.frameless_prefix.get(), None);
        let ip = oa
            .ops
            .iter()
            .position(|op| {
                matches!(
                    op.code,
                    super::Opcode::InitFcallByName | super::Opcode::InitNsFcallByName
                )
            })
            .unwrap();
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing entry")
        };
        assert!(!f.cold_sites.ready(&oa));
        oa.set_cached_function(ip, vm.find_function(b"strrev").unwrap());
        assert!(f.cold_sites.ready(&oa));
        let hits = std::cell::Cell::new(286);
        assert!(!f.cold_sites.should_refresh(&oa, &hits));
        assert!(f.cold_sites.should_refresh(&oa, &hits));
        drop(state);
        // A failed replacement must leave the old metadata alive for callers
        // that have not yet returned from the previously published code.
        jit.replace_frameless_state(super::FramelessState::Unsupported);
        assert_eq!(jit.frameless_entry.get(), 0);
        assert_eq!(jit.retired_frameless.borrow().len(), 1);
        assert_eq!(jit.frameless_prefix.get(), None);
        drop(vm);
        assert!(jit.retired_frameless.borrow().is_empty());
    }

    #[test]
    fn hot_calls_upgrade_a_loop_entry_to_native_returns() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                function collect($parts, $prefix): string {
                    $result = '';
                    foreach ($parts as $part) $result .= $part;
                    echo $prefix;
                    return $result;
                }
                echo strlen(collect(array_fill(0, 80, 'x'), 'start:')), ':';
                $parts = new ArrayIterator(['a', 'b']);
                for ($i = 0; $i < 200; ++$i) $r = collect($parts, '');
                echo $r;
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"start:80:ab");
        let jit = vm.functions[b"collect".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        assert!(
            jit.retired_methods
                .borrow()
                .iter()
                .any(|m| m.can_upgrade_return)
        );
        assert!(jit.method_inline_return.get());
    }

    #[test]
    fn method_misses_keep_receiver_scope_and_argument_modes() {
        let out = eval_php(
            r#"<?php
            interface Input {}
            class Base implements Input {
                protected function read($n) { return $n; }
                public function visit(Input $v, $n) { return $v->read($n); }
            }
            class A extends Base { protected function read($n) { return $n + 1; } }
            class B extends Base { public function read($n) { return $n + 2; } }
            class C extends Base { public function read($n) { return $n + 3; } }
            class D extends Base { public function read($n) { return $n + 4; } }
            class E extends Base { public function read($n) { return $n + 5; } }
            class F extends Base { protected function read($n) { return $n + 6; } }
            class Other implements Input { public function read(&$n) { return ++$n; } }
            class Magic implements Input { function __call($name, $args) { return $name; } }
            $visitor = new Base;
            $values = [new A, new B, new C, new D, new E, new F, new Other, new Magic];
            for ($i = 0; $i < 120; ++$i) {
                $s = '';
                foreach ($values as $v) $s .= $visitor->visit($v, 1);
            }
            echo $s;
            try { $visitor->visit(new stdClass, 0); } catch (TypeError $e) { echo ':type'; }
            "#,
        );
        assert_eq!(out, "2345672read:type");
    }

    #[test]
    fn nested_materialization_restores_frames_in_call_order() {
        let out = eval_php(
            r#"<?php
            function inner($n) {
                if ($n === 0) throw new Exception('stop');
                return $n;
            }
            function middle($n) { return inner($n) + 2; }
            function outer($n) { return middle($n) + 3; }
            for ($i = 1; $i < 120; ++$i) $r = outer($i);
            try { outer(0); } catch (Exception $e) {
                foreach ($e->getTrace() as $frame) echo $frame['function'], ':';
            }
            echo $r, ':', outer(4);
            "#,
        );
        assert_eq!(out, "inner:middle:outer:124:9");
    }

    #[test]
    fn repeated_exit_run_requires_same_site_and_no_native_return() {
        let mut run = super::abi::ExitRun::default();
        assert!(!run.record(3, 0, 2));
        assert!(!run.record(3, 2, 4));
        assert!(!run.record(7, 4, 6));
        assert!(!run.record(7, 6, 8));
        // A native return pays down one unit, breaking the run.
        assert!(!run.record(7, 7, 9));
        assert!(!run.record(7, 9, 11));
        assert!(!run.record(7, 11, 13));
        assert!(run.record(7, 13, 15));
    }

    #[test]
    fn unresolved_literal_instanceof_stays_native_and_observes_late_aliases() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class BaseType {}
                class DerivedType extends BaseType {}
                function accepts($value) {
                    if ($value instanceof FutureAlias) return 1;
                    return 0;
                }
                $obj = new DerivedType;
                $hits = 0;
                for ($i = 0; $i < 100; ++$i) $hits += accepts($obj);
                class_alias(BaseType::class, 'futurealias');
                echo $hits, accepts($obj), accepts(new stdClass);
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"010");
        let jit = vm.functions[b"accepts".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        assert_ne!(jit.frameless_entry.get(), 0);
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing native entry");
        };
        assert_eq!(f.meta.exit_score.get(), 0);
    }

    #[test]
    fn paused_returns_only_adjust_the_delay_for_full_calls() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        let func = vm.find_function(b"strlen").unwrap();
        let resumed = func.num_params() + 1;
        let fi = vm.frames.len();
        vm.frames.push(crate::vm::Frame::new(func, None));
        let jit = super::OpArrayJit::for_ops(&[]);
        let limit = super::method_hot_threshold(&vm);
        for remaining in [0, 2, limit - 1, limit, u16::MAX] {
            jit.frameless_pause.set(remaining);
            vm.frames[fi].ip = resumed as u32;
            jit.observe_framed_return(&vm, fi, resumed);
            assert_eq!(jit.frameless_pause.get(), remaining);
            jit.observe_framed_return(&vm, fi, 0);
            let bridged = if remaining == 0 {
                0
            } else {
                remaining.saturating_add(2).min(limit).max(remaining)
            };
            assert_eq!(jit.frameless_pause.get(), bridged);
            vm.frames[fi].ip = 0;
            jit.observe_framed_return(&vm, fi, 0);
            assert_eq!(jit.frameless_pause.get(), bridged.saturating_sub(1));
        }
    }

    #[test]
    fn frequent_side_exits_pause_even_with_native_returns() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                function mixed_exits($slow) {
                    if ($slow) echo '.';
                    return $slow;
                }
                function alternating($slow) {
                    if ($slow) echo '!';
                    return $slow;
                }
                for ($i = 0; $i < 180; ++$i) {
                    mixed_exits($i % 3 !== 0);
                    alternating($i % 2 === 0);
                }
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"!..!.!.".repeat(30));
        for name in ["mixed_exits", "alternating"] {
            let oa = vm.functions[name.as_bytes()].op_array().unwrap();
            assert_ne!(oa.jit().frameless_pause.get(), 0, "{name}");
            assert_eq!(oa.jit().frameless_entry.get(), 0, "{name}");
        }
    }

    #[test]
    fn periodic_slow_calls_allow_frameless_recovery() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function periodic($slow) {
                if ($slow) echo '.';
                return $slow;
            }
            for ($i = 0; $i < 200; ++$i) {
                $slow = $i < 60 || $i % 5 === 0;
                periodic($slow);
            }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), vec![b'.'; 88]);
        let oa = vm.functions[b"periodic".as_slice()].op_array().unwrap();
        assert_ne!(oa.jit().frameless_entry.get(), 0);
    }

    #[test]
    fn framed_direct_calls_refresh_newly_resolved_sites() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function late_site($s) {
                echo '.';
                if ($s !== '') return strrev($s);
                return $s;
            }
            for ($i = 0; $i < 300; ++$i) {
                $s = $i < 100 ? '' : 'abc';
                $last = late_site($s);
            }
            echo $last;
        "#
            ),
            0
        );
        assert_eq!(
            vm.take_output(),
            format!("{}cba", ".".repeat(300)).as_bytes()
        );
        let oa = vm.functions[b"late_site".as_slice()].op_array().unwrap();
        assert!(oa.jit().method_recompiles.get() > 0);
    }

    #[test]
    fn frameless_entry_recovers_after_a_change_in_workload() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        // Echo needs a frame. One function keeps hitting it, one takes the
        // fast branch, and one interrupts recovery with another slow call.
        assert_eq!(
            vm.run_direct(
                r#"
                function slow($x) { if ($x) echo 's'; return $x; }
                function changes($x) { if ($x) echo 'c'; return $x; }
                function interrupted($x) { if ($x) echo 'i'; return $x; }
                for ($i = 0; $i < 128; ++$i) {
                    slow(true);
                    $a = $i < 64;
                    $b = $i < 120 || $i == 124;
                    changes($a);
                    interrupted($b);
                }
                "#
            ),
            0
        );
        let output = vm.take_output();
        assert_eq!(output.iter().filter(|&&b| b == b's').count(), 128);
        assert_eq!(output.iter().filter(|&&b| b == b'c').count(), 64);
        assert_eq!(output.iter().filter(|&&b| b == b'i').count(), 121);
        let code = |name: &[u8]| vm.functions[name].op_array().unwrap().clone();
        let slow = code(b"slow");
        let changes = code(b"changes");
        let interrupted = code(b"interrupted");
        for oa in [&slow, &interrupted] {
            assert_eq!(oa.jit().frameless_entry.get(), 0);
            assert_ne!(oa.jit().frameless_pause.get(), 0);
        }
        let jit = changes.jit();
        assert_eq!(jit.frameless_prefix.get(), Some(1));
        assert_ne!(jit.frameless_entry.get(), 0);
        assert_eq!(jit.frameless_pause.get(), 0);
        assert!(jit.retired_frameless.borrow().is_empty());
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing recovered entry")
        };
        assert_eq!(f.meta.exit_score.get(), 0);
        drop(state);

        // If only the framed tier can finish, each unsuccessful probe
        // increases the delay until it saturates.
        let jit = slow.jit();
        let state = jit.frameless_state.borrow();
        let super::FramelessState::Compiled(f) = &*state else {
            panic!("missing paused entry")
        };
        for _ in 0..20 {
            let delay = f.meta.retry_delay.get();
            jit.retry_frameless();
            assert_eq!(jit.frameless_entry.get(), f.entry as usize);
            jit.note_frameless_materialize(&vm, &f.meta, 0);
            assert_eq!(jit.frameless_entry.get(), f.entry as usize);
            jit.note_frameless_materialize(&vm, &f.meta, 0);
            assert_eq!(jit.frameless_entry.get(), 0);
            assert_eq!(jit.frameless_pause.get(), delay.saturating_mul(2));
        }
        drop(state);

        // A scope mismatch must invalidate even an unpublished artifact.
        let jit = interrupted.jit();
        assert!(!jit.check_or_bind_scope(Some(0)));
        assert_eq!(jit.frameless_pause.get(), 0);
        assert_eq!(jit.frameless_entry.get(), 0);
        assert_eq!(jit.retired_frameless.borrow().len(), 1);
        assert_eq!(jit.frameless_prefix.get(), None);
        drop(vm);
        assert_eq!(slow.jit().frameless_pause.get(), 0);
        assert_eq!(changes.jit().frameless_entry.get(), 0);
        assert_eq!(changes.jit().frameless_prefix.get(), None);
        assert!(jit.retired_frameless.borrow().is_empty());
    }

    #[test]
    fn request_clears_cached_native_entries_in_every_tier() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function twice($x) { return $x * 2; }
            function decorated($x) { return $x . '!'; }
            for ($i = 0; $i < 120; ++$i) { twice($i); decorated('x'); }
        "#
            ),
            0
        );
        let integer = vm.functions[b"twice".as_slice()]
            .op_array()
            .unwrap()
            .clone();
        let method = vm.functions[b"decorated".as_slice()]
            .op_array()
            .unwrap()
            .clone();
        assert!(matches!(
            integer.jit().func_state.get(),
            super::FuncState::Compiled(_)
        ));
        assert!(matches!(
            *method.jit().method_state.borrow(),
            super::MethodState::Compiled(_)
        ));
        method
            .jit()
            .replace_method_state(super::MethodState::Unsupported);
        assert_eq!(method.jit().retired_methods.borrow().len(), 1);
        drop(vm);
        assert!(matches!(
            integer.jit().func_state.get(),
            super::FuncState::Cold
        ));
        assert!(method.jit().retired_methods.borrow().is_empty());
        assert_eq!(method.jit().frameless_entry.get(), 0);
    }

    #[test]
    fn frameless_metadata_released_after_request() {
        let request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function hot_string($s) { return strlen($s) . ':' . $s; }
            for ($i = 0; $i < 64; ++$i) { hot_string('value'); }
        "#
            ),
            0
        );
        let func = &vm.functions[b"hot_string".as_slice()];
        let jit = func.op_array().unwrap().jit();
        assert_ne!(jit.frameless_entry.get(), 0);
        let weak = func.downgrade();
        drop(vm);
        drop(request);
        assert!(
            weak.upgrade().is_none(),
            "JIT retained the request function"
        );
    }

    #[test]
    fn frameless_jit_direct_calls_and_materialize_correctness() {
        let before = super::TEST_COMPILED_METHODS.get();
        let out = eval_php(
            "<?php
            class Parser {
                public int $pos = 0;
                public function __construct(public string $html) {}
                public function skipWs(): int {
                    $n = strspn($this->html, \" \\t\\n\", $this->pos);
                    $this->pos += $n;
                    return $n;
                }
                public function nextWord(bool $fail = false): string {
                    $this->skipWs();
                    if ($fail) {
                        throw new RuntimeException('boom:' . $this->pos);
                    }
                    $len = strcspn($this->html, \" \\t\\n\", $this->pos);
                    $w = substr($this->html, $this->pos, $len);
                    $this->pos += $len;
                    return $w;
                }
                public function readPair(): string {
                    $a = $this->nextWord();
                    $b = $this->nextWord();
                    return $a . '+' . $b;
                }
            }
            $p = new Parser(str_repeat('  foo bar baz qux ', 10));
            $pairs = [];
            for ($i = 0; $i < 12; $i++) {
                $pairs[] = $p->readPair();
            }
            $caught = '';
            try {
                $p->nextWord(true);
            } catch (RuntimeException $e) {
                $caught = $e->getMessage();
            }
            $mapped = array_map(fn($x) => strlen($x) . ':' . $x, $pairs);
            echo count($mapped), '|', $mapped[0], '|', $mapped[11], '|', $caught;",
        );
        assert_eq!(out, "12|7:foo+bar|7:baz+qux|boom:110");
        let after = super::TEST_COMPILED_METHODS.get();
        assert!(
            after - before >= 3,
            "Expected Parser methods & closure to compile frameless (compiled {})",
            after - before
        );
    }
}
