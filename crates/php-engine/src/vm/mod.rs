//! The executor (`execute.c` / `vm_def.h`).

#![deny(unsafe_code)]

pub mod call_buffer;
pub mod calls;
pub(crate) mod calls_fast;
pub mod classes;
pub mod classes_consts;
pub mod classes_variance;
pub mod closure;
pub mod consteval;
pub mod errors;
pub mod execute;
#[cfg(all(test, not(target_os = "wasi")))]
mod fiber_activation_prototype;
pub mod fmt;
pub mod frame_owner;
pub mod gc;
pub mod generator;
pub mod include;
pub mod iter;
mod location;
mod native_stack;
pub mod objects;
pub mod ops;
pub mod output;
mod output_fd;
pub mod paths;
pub mod typecheck;

use crate::array::{ArrayHandle, ArraySnapshot, BoxArray};
#[cfg(not(target_os = "wasi"))]
use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use crate::args::Arguments;
use crate::array::ZArray;
use crate::class::ClassEntry;
use crate::func::{Func, FuncBody, FuncRef};
use crate::object::ZObj;
use crate::opcode::{OpArrayRef, Operand};
use crate::value_buffer::ValueBuffer;
use crate::zval::{ZRef, ZStr, Zval};

pub use errors::E;

/// Frame flags.
pub mod fflags {
    /// return to native code (nested execute) instead of a caller op
    pub const NESTED: u32 = 1 << 0;
    /// constructor call: discard the return value
    pub const CTOR: u32 = 1 << 1;
    /// include/require frame (shares the caller's variables)
    pub const INCLUDE: u32 = 1 << 2;
    pub const EVAL: u32 = 1 << 3;
    /// running generator body
    pub const GENERATOR: u32 = 1 << 4;
    /// the main script frame
    pub const MAIN: u32 = 1 << 5;
    /// called with strict_types caller (for internal functions)
    pub const STRICT_CALLER: u32 = 1 << 6;
    /// internal (builtin) function frame
    pub const INTERNAL: u32 = 1 << 7;
    /// the result of this call is unused (NoDiscard)
    pub const RESULT_UNUSED: u32 = 1 << 8;
    /// a property hook frame
    pub const HOOK: u32 = 1 << 9;
    /// shutdown / destructor call: don't report as nested
    pub const DTOR: u32 = 1 << 10;
    /// bottom frame of a fiber (`fiber_function`)
    pub const FIBER_ENTRY: u32 = 1 << 11;
    /// ... whose resumer is not linked (fiber being destroyed)
    pub const FIBER_UNLINKED: u32 = 1 << 12;
    /// `ACC_CALL_VIA_TRAMPOLINE` frame (attribute newInstance): a dummy
    /// user frame carrying the file/line an internal caller fakes for the trace
    pub const TRAMPOLINE: u32 = 1 << 13;
    /// `CALL_DYNAMIC`: the callee was a value (`$f()`), not a name
    pub const DYNAMIC: u32 = 1 << 14;
    /// `set_exception_handler` call: a top-level frame with no caller location
    pub const EXC_HANDLER: u32 = 1 << 15;
    /// user error handler: its caller is the user op that raised the warning,
    /// not the builtin frame PHP never pushes for a frameless icall
    pub const ERROR_HANDLER: u32 = 1 << 18;
    /// `-a`'s persistent shell scope: the snippet frames' caller
    /// (`readline_cli.c:readline_shell_run`'s NULL scope)
    pub const SHELL: u32 = 1 << 16;
    /// include/eval frame whose CVs are attached to the caller's variables
    /// (`CALL_HAS_SYMBOL_TABLE`): a CV aliased to an UNDEF cell is an
    /// undefined variable, exactly like PHP's plain UNDEF CV slot
    pub const ATTACHED: u32 = 1 << 17;
    /// a delegating generator's frame standing in for
    /// `orig_generator->execute_fake` while its delegate is cleaned up: the
    /// trace skips it when it is the caller of a destructor
    pub const PLACEHOLDER: u32 = 1 << 19;
    /// The last frame slot holds one extra non-owning scalar argument.
    pub const EXTRA_SCALAR: u32 = 1 << 20;
    /// The receiver stays owned by the caller or by its bound callable.
    pub(crate) const BORROWED_THIS: u32 = 1 << 21;
    /// Frames that execute code in the caller's symbol table.
    pub(super) const SHARED_SYMBOLS: u32 = INCLUDE | EVAL;
}

/// A call being prepared by INIT_* and SEND_* ops.
#[derive(Clone)]
pub struct Call {
    pub func: FuncRef,
    pub this: Option<ZObj>,
    pub called_scope: Option<Rc<ClassEntry>>,
    pub closure: Option<ZObj>,
    pub args: crate::value_buffer::ValueBuffer,
    /// named args not matching a parameter (collected by variadics)
    pub named: Option<BoxArray>,
    pub has_named: bool,
    /// `__call`/`__callStatic` trampoline: the original method name
    pub magic_name: Option<ZStr>,
    /// constructor call from NEW
    pub is_ctor: bool,
    /// the function was found via a dynamic callable (`$f()`, callbacks)
    pub dynamic: bool,
    /// `CALL_HAS_EXTRA_NAMED_PARAMS`: a magic trampoline saw a named
    /// argument it cannot pass on (`closure_call_magic`)
    pub extra_named: bool,
    /// The caller supplied its own receiver implicitly.
    pub implicit_this: bool,
}

impl Call {
    #[inline]
    pub fn new(func: FuncRef) -> Call {
        Self::with_args(func, crate::value_buffer::ValueBuffer::new())
    }

    #[inline]
    pub(crate) fn with_args(func: FuncRef, args: crate::value_buffer::ValueBuffer) -> Call {
        Call {
            func,
            this: None,
            called_scope: None,
            closure: None,
            args,
            named: None,
            has_named: false,
            magic_name: None,
            is_ctor: false,
            dynamic: false,
            extra_named: false,
            implicit_this: false,
        }
    }
}

/// A write-path segment (FETCH_DIM_W / FETCH_OBJ_W chain).
#[derive(Clone)]
pub enum Seg {
    /// `[key]`, `None` = append. The key is already evaluated.
    Dim(Option<Zval>),
    /// `[cv]`. Read at use time, after the container has been observed:
    /// an undefined-variable handler must not see a container that was
    /// fetched only after it ran (`fetch_dimension_address_read`).
    DimCv(u32),
    Obj(Zval),
}

#[derive(Default, Clone)]
pub enum PathBase {
    #[default]
    None,
    /// CV or TMP slot
    Slot(u32),
    /// an owned temporary value (call results)
    Value(Zval),
    This,
    /// static property storage cell
    Static(Rc<RefCell<Zval>>, crate::class::PropInfoRef),
    VarVar(ZStr),
    Global(ZStr),
}

#[derive(Default, Clone)]
pub struct Path {
    pub base: PathBase,
    pub segs: smallvec::SmallVec<[Seg; 1]>,
    // Cargo feature unification can enable smallvec's compact union layout.
    // Preserve the same frame allocation size across dependency configurations.
    #[cfg(target_pointer_width = "64")]
    _layout_reserve: [u8; 40 - size_of::<smallvec::SmallVec<[Seg; 1]>>()],
}

fn lowercase_lookup_name<'a>(name: &[u8], buffer: &'a mut [u8]) -> std::borrow::Cow<'a, [u8]> {
    match buffer.get_mut(..name.len()) {
        Some(buffer) => {
            buffer.copy_from_slice(name);
            buffer.make_ascii_lowercase();
            std::borrow::Cow::Borrowed(buffer)
        }
        None => std::borrow::Cow::Owned(name.to_ascii_lowercase()),
    }
}

/// Cold, rarely populated per-frame state moved out of `Frame` so hot user
/// frames stay compact (~152 bytes instead of 304 bytes).
#[derive(Clone, Default)]
pub struct FrameCold {
    pub path: Path,
    /// variables not in CVs (dynamic `$$x`, extract())
    pub sym: Option<BoxArray>,
    /// `sym` bucket count after the main frame's autoglobals exist and before
    /// its compiled variables. `get_defined_vars` emits that prefix, then the
    /// CVs, then symbols created later (`$GLOBALS` insertion order).
    pub sym_before_cvs: usize,
    pub generator: Option<crate::object::WeakZObj>,
    /// foreach iterators by TMP slot
    pub iters: call_buffer::FrameControlBuffer<(u32, iter::FeIter)>,
    pub named_extra: Option<BoxArray>,
    /// `execute_data->prev_execute_data` of a synthetic frame: the caller the
    /// backtrace continues with (ReflectionGenerator splices a saved stack in
    /// after the current generator's frame).
    pub prev: Option<frame_owner::OwnedFrame>,
    /// active `@` operators: (BEGIN_SILENCE op, saved error_reporting),
    /// like PHP's LIVE_SILENCE live ranges
    pub silence: call_buffer::FrameControlBuffer<(u32, i64)>,
}

/// A cloned frame is a backtrace snapshot (fiber/reflection), never resumed:
/// its foreach iterators keep the objects but drop their store handles.
#[derive(Clone)]
pub struct Frame {
    pub func: FuncRef,
    pub oa: Option<OpArrayRef>,
    pub ip: u32,
    /// User opcode slots, or original ZPP scalar values for an Ev native frame.
    pub slots: crate::value_buffer::ValueBuffer,
    pub this: Option<ZObj>,
    /// class scope for visibility checks (`EG(fake_scope)`/func scope)
    pub scope: Option<Rc<ClassEntry>>,
    /// late static binding class
    pub called_scope: Option<Rc<ClassEntry>>,
    pub calls: call_buffer::CallBuffer<Call>,
    /// Builtins store all arguments here. User functions store extras
    /// here unless EXTRA_SCALAR places the only extra in the slot tail.
    pub args: Arguments,
    pub num_args: u32,
    pub ret_op: Operand,
    pub flags: u32,
    pub closure: Option<ZObj>,
    /// line of the op that called into this frame (for internal frames)
    pub call_line: u32,
    pub cold: Option<Box<FrameCold>>,
}

impl Frame {
    pub fn new(func: FuncRef, oa: Option<OpArrayRef>) -> Frame {
        let n = oa.as_ref().map(|o| o.num_slots as usize).unwrap_or(0);
        let scope = func.scope.map(crate::class::class_by_id);
        Self::with_slots_and_scope(func, oa, ValueBuffer::undef(n), scope)
    }

    fn main(oa: OpArrayRef) -> Frame {
        let main = FuncRef::new(Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa.clone()),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let slots = ValueBuffer::undef(oa.num_slots as usize);
        let mut frame = Self::with_slots_and_scope(main, Some(oa), slots, None);
        frame.flags = fflags::MAIN | fflags::NESTED;
        frame
    }

    #[inline]
    pub(crate) fn with_slots_and_scope(
        func: FuncRef,
        oa: Option<OpArrayRef>,
        slots: crate::value_buffer::ValueBuffer,
        scope: Option<Rc<ClassEntry>>,
    ) -> Frame {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.frames);
        debug_assert!(slots.len() >= oa.as_ref().map_or(0, |o| o.num_slots as usize));
        Frame {
            func,
            oa,
            ip: 0,
            slots,
            this: None,
            scope,
            called_scope: None,
            calls: call_buffer::CallBuffer::pooled(),
            args: Arguments::new(),
            num_args: 0,
            ret_op: Operand::Unused,
            flags: 0,
            closure: None,
            call_line: 0,
            cold: None,
        }
    }

    /// Install into a retired shell without dropping a second whole frame.
    /// The call buffer is the only allocation that can stay attached.
    #[inline]
    fn install(&mut self, frame: Frame) {
        self.func = frame.func;
        self.oa = frame.oa;
        self.ip = frame.ip;
        self.slots = frame.slots;
        self.this = frame.this;
        self.scope = frame.scope;
        self.called_scope = frame.called_scope;
        if frame.calls.capacity() != 0 {
            self.calls = frame.calls;
        }
        self.args = frame.args;
        self.num_args = frame.num_args;
        self.ret_op = frame.ret_op;
        self.flags = frame.flags;
        self.closure = frame.closure;
        self.call_line = frame.call_line;
        self.cold = frame.cold;
    }

    #[inline]
    pub fn cold_mut(&mut self) -> &mut FrameCold {
        self.cold
            .get_or_insert_with(|| Box::new(FrameCold::default()))
    }

    #[inline]
    pub fn take_path(&mut self) -> Path {
        match &mut self.cold {
            Some(c) => std::mem::take(&mut c.path),
            None => Path::default(),
        }
    }

    #[inline]
    pub fn sym(&self) -> Option<&BoxArray> {
        self.cold.as_deref().and_then(|c| c.sym.as_ref())
    }

    #[inline]
    pub fn sym_mut(&mut self) -> Option<&mut BoxArray> {
        self.cold.as_deref_mut().and_then(|c| c.sym.as_mut())
    }

    #[inline]
    pub fn iters(&self) -> &[(u32, iter::FeIter)] {
        match self.cold.as_deref() {
            Some(c) => &c.iters,
            None => &[],
        }
    }

    #[inline]
    pub fn named_extra(&self) -> Option<&BoxArray> {
        self.cold.as_deref().and_then(|c| c.named_extra.as_ref())
    }

    #[inline]
    fn borrows_this(&self) -> bool {
        self.flags & fflags::BORROWED_THIS != 0 || self.closure.is_some()
    }

    /// The caller or the bound closure already owns the receiver. Exclude
    /// Rust handles kept alive during argument evaluation and execution
    /// from debug_zval_dump, without changing the collector's strong counts.
    pub(crate) fn borrowed_receivers(&self, object: &ZObj) -> usize {
        let same = |o: &ZObj| ZObj::ptr_eq(o, object);
        usize::from(self.borrows_this() && self.this.as_ref().is_some_and(same))
            + self
                .calls
                .iter()
                .filter(|c| {
                    (c.implicit_this || c.closure.is_some()) && c.this.as_ref().is_some_and(same)
                })
                .count()
    }

    /// Retiring a borrowed handle must not add a second possible root
    /// alongside the closure. A generator retains its own frame.
    #[inline]
    pub(super) fn release_borrowed_this(&mut self) {
        if self.borrows_this()
            && self.flags & fflags::GENERATOR == 0
            && let Some(receiver) = self.this.take()
        {
            receiver.drop_borrow();
        }
    }

    #[inline]
    pub fn ctor_this(&self) -> Option<&ZObj> {
        // A NEW frame already owns its receiver. A second owner here would
        // change the refcount visible inside the constructor.
        self.this
            .as_ref()
            .filter(|_| self.flags & fflags::CTOR != 0)
    }

    #[inline]
    pub fn generator(&self) -> Option<&crate::object::WeakZObj> {
        self.cold.as_deref().and_then(|c| c.generator.as_ref())
    }

    #[inline]
    pub fn prev(&self) -> Option<&frame_owner::OwnedFrame> {
        self.cold.as_deref().and_then(|c| c.prev.as_ref())
    }

    pub fn is_user(&self) -> bool {
        self.oa.is_some()
    }

    /// Current source line (line of the op being executed).
    pub fn line(&self) -> u32 {
        match &self.oa {
            Some(oa) => {
                let i = (self.ip as usize).saturating_sub(1);
                oa.ops.get(i).map(|o| o.line).unwrap_or(oa.line_start)
            }
            None => self.call_line,
        }
    }
}

/// A defined constant.
#[derive(Clone)]
pub struct Constant {
    pub value: Zval,
    /// defined by the engine (persistent) vs user
    pub internal: bool,
    /// declared name with the namespace part canonicalized (the hashtable key
    /// lowercases it; `ReflectionConstant::getName` needs the real spelling)
    pub name: ZStr,
    /// `constant.filename`: the file a user constant was defined in
    pub filename: Option<ZStr>,
    /// `constant.attributes`
    pub attrs: Vec<crate::func::AttrDecl>,
}

/// Immutable, thread-shared table of pure-value builtin constants built once
/// per `(ExtensionRegistry, sapi)` on each thread. Request-scoped resource
/// constants (`STDIN`/`STDOUT`/`STDERR`) live in `Vm::constants` while their
/// original registration positions stay recorded in `order`.
#[derive(Default)]
pub struct BuiltinConstants {
    pub map: crate::array::FastHashMap<ZStr, Constant>,
    pub order: Vec<ZStr>,
    pub has_stdio: bool,
}

/// Output buffer level (`ob_start`).
pub struct ObBuffer {
    pub data: crate::byte_buffer::ByteBuffer,
    pub callback: Option<Zval>,
    pub chunk_size: usize,
    /// PHP's handler flags are a C int; the input API still accepts a PHP long.
    pub flags: i32,
    pub name: ZStr,
    /// PHP_OUTPUT_HANDLER_DISABLED: a handler that threw is no longer called
    pub disabled: bool,
    /// the `zlib output compression` handler's `php_zlib_context`
    // boxed: zlib keeps a back-pointer into the z_stream, so it may not move
    #[cfg(feature = "ext-zlib")]
    pub gz_ctx: Option<Box<crate::builtins::zlib_ob::ObCtx>>,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    // The inline buffer ticket uses space recovered from flags and padding;
    // Vec<ObBuffer> must keep its existing allocation/accounting stride.
    #[cfg(feature = "ext-zlib")]
    assert!(std::mem::size_of::<ObBuffer>() == 88);
    #[cfg(not(feature = "ext-zlib"))]
    assert!(std::mem::size_of::<ObBuffer>() == 80);
};

/// What the `cli-server` SAPI knows about the request it is serving. Filled in
/// by `php-cli` before `run_main`, read by `$_SERVER` registration, `$_GET`/
/// `$_POST`/`$_COOKIE` parsing and `php://input`.
/// The worker's stderr pipe to FPM's master, plus zlog's external-logger
/// buffer (`FCGI_STDERR`).
///
/// `stdout` and `stderr` are the child's two pipes. The master finishes the
/// open line when the next read is the other one, so they stay separate.
/// `stderr` also receives `error_log`'s child-side copy.
/// `external` collects what zlog's external logger forwards straight to the
/// client, which is how `error_log()` reaches `FCGI_STDERR` under FPM. `fd` is
/// the client connection and `log_limit` bounds each forwarded message.
#[derive(Clone, Debug, Default)]
pub struct FpmPipe {
    pub fd: i32,
    pub log_limit: usize,
    pub stdout: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    pub stderr: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    pub external: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    /// `fastcgi_finish_request` asked for `fpm_stdio_flush_child`'s marker
    pub flush: std::rc::Rc<std::cell::Cell<bool>>,
}

/// Next request provider callback for persistent FPM worker loops.
pub type NextWorkerRequestFn = Box<dyn FnMut(&mut Vm) -> Option<(ServerRequest, Vec<u8>)>>;

/// Generic SAPI hooks for persistent FPM worker scripts calling `fpm_handle_request($handler)`.
pub struct FpmWorkerHooks {
    pub flush_response: Box<dyn FnMut(&mut Vm)>,
    pub next_request: NextWorkerRequestFn,
    pub first_pending: bool,
    pub flushed: bool,
}

#[derive(Default, Clone)]
pub struct ServerRequest {
    /// `sapi_cli_server_register_variables`'s `$_SERVER` entries, in order
    pub server: Vec<(Vec<u8>, Vec<u8>)>,
    /// the request headers, lowercased name => value (PHP's `headers`)
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    /// `getallheaders()`'s array: the headers in their original case
    pub headers_original_case: Vec<(Vec<u8>, Vec<u8>)>,
    pub query_string: Vec<u8>,
    /// the raw request body (`php://input`)
    pub body: Vec<u8>,
    /// `SG(request_info).auth_user`/`auth_password` from `Authorization: Basic`
    pub auth_user: Option<Vec<u8>>,
    pub auth_password: Option<Vec<u8>>,
    /// `SG(request_info).auth_digest` from `Authorization: Digest`
    pub auth_digest: Option<Vec<u8>>,
}

/// Recorded non-fatal error deferred until compilation/linking completes.
pub type RecordedError = (i64, Vec<u8>, ZStr, u32);

/// The pool shares one inert function across the inactive stack suffix.
/// A shell must never pin a user function or its declaration graph.
#[derive(Default)]
pub(crate) struct FramePool {
    empty_func: Option<FuncRef>,
    calls: Vec<crate::owned_vec::OwnedVec<Call>>,
    #[allow(clippy::vec_box)] // Retain the allocation used by Frame::cold.
    cold: Vec<Box<FrameCold>>,
}

/// Live frames form a prefix. The initialized suffix holds empty shells
/// until the next call at that depth. Keep the four fully initialized words
/// read by the native request guard, including the allocation address. Only
/// the owning vector is used to access memory.
#[repr(C)]
pub struct FrameStack {
    storage: Box<crate::owned_vec::OwnedVec<Frame>>,
    base: usize,
    live: usize,
    capacity: usize,
}

impl FrameStack {
    pub(crate) fn new() -> Self {
        Self::from_storage(Default::default())
    }

    fn from_storage(storage: crate::owned_vec::OwnedVec<Frame>) -> Self {
        Self {
            base: storage.as_ptr().addr(),
            live: storage.len(),
            capacity: storage.capacity(),
            storage: Box::new(storage),
        }
    }

    fn from_exact_iter(iter: impl ExactSizeIterator<Item = Frame>) -> Self {
        Self::from_storage(crate::owned_vec::OwnedVec::from_exact_iter(iter))
    }

    #[cfg(test)]
    fn with_capacity(capacity: usize) -> Self {
        Self::from_storage(crate::owned_vec::OwnedVec::with_capacity(capacity))
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.live
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    fn sync_storage(&mut self) {
        self.live = self.storage.len();
        self.base = self.storage.as_ptr().addr();
        self.capacity = self.storage.capacity();
    }

    #[cfg(all(
        test,
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn reserve_exact(&mut self, additional: usize) {
        self.discard_shells();
        self.storage.reserve_exact(additional);
        self.sync_storage();
    }

    #[inline(always)]
    pub(crate) fn push(&mut self, frame: Frame) {
        self.push_with(|| frame);
    }

    #[inline(always)]
    pub(crate) fn push_with(&mut self, init: impl FnOnce() -> Frame) {
        if self.live < self.storage.len() {
            let frame = init();
            self.storage[self.live].install(frame);
            self.live += 1;
        } else {
            self.storage.push_with(init);
            self.sync_storage();
        }
    }

    /// Ordinary calls can initialize the live fields directly. Transferred
    /// frames and JIT materialization use push_with for their full metadata.
    #[inline]
    fn push_scoped(
        &mut self,
        func: FuncRef,
        oa: Option<OpArrayRef>,
        slots: ValueBuffer,
        scope: Option<Rc<ClassEntry>>,
    ) -> &mut Frame {
        let index = self.live;
        if index == self.storage.len() {
            self.storage
                .push_with(|| Frame::with_slots_and_scope(func, oa, slots, scope));
            self.sync_storage();
        } else {
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.frames);
            debug_assert!(slots.len() >= oa.as_ref().map_or(0, |o| o.num_slots as usize));
            let frame = &mut self.storage[index];
            debug_assert!(frame.calls.is_empty() && frame.cold.is_none());
            frame.func = func;
            frame.oa = oa;
            frame.slots = slots;
            frame.scope = scope;
            frame.ip = 0;
            frame.num_args = 0;
            frame.ret_op = Operand::Unused;
            frame.flags = 0;
            frame.call_line = 0;
            self.live += 1;
        }
        &mut self.storage[index]
    }

    /// Detach before any release. A panic still leaves all remaining
    /// fields owned by the initialized suffix.
    #[inline]
    fn detach_top(&mut self, index: usize) -> &mut Frame {
        assert_eq!(index + 1, self.live);
        self.live = index;
        &mut self.storage[index]
    }

    // Transfers (generators, fibers and exception unwinds) move live
    // frames only. Empty shells never travel with a suspended stack.
    #[inline]
    fn discard_shells(&mut self) {
        self.storage.truncate(self.live);
    }

    pub(crate) fn pop(&mut self) -> Option<Frame> {
        self.discard_shells();
        let frame = self.storage.pop()?;
        self.live -= 1;
        Some(frame)
    }

    fn truncate(&mut self, len: usize) {
        self.live = self.live.min(len);
        self.storage.truncate(self.live);
    }

    fn clear(&mut self) {
        self.truncate(0);
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn split_off(&mut self, at: usize) -> crate::owned_vec::OwnedVec<Frame> {
        self.discard_shells();
        let suffix = self.storage.split_off(at);
        self.sync_storage();
        suffix
    }

    #[cfg(any(not(target_os = "wasi"), test))]
    pub(crate) fn extend_owned(&mut self, frames: impl Into<crate::owned_vec::OwnedVec<Frame>>) {
        self.discard_shells();
        self.storage.extend_owned(frames.into());
        self.sync_storage();
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn extend_remaining(&mut self, frames: crate::owned_vec::IntoIter<Frame>) {
        self.discard_shells();
        self.storage.extend_remaining(frames);
        self.sync_storage();
    }
}

#[cfg(test)]
impl From<FrameStack> for crate::owned_vec::OwnedVec<Frame> {
    fn from(mut frames: FrameStack) -> Self {
        frames.discard_shells();
        *frames.storage
    }
}

impl Default for FrameStack {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Deref for FrameStack {
    type Target = [Frame];

    #[inline(always)]
    fn deref(&self) -> &[Frame] {
        &self.storage[..self.live]
    }
}

impl std::ops::DerefMut for FrameStack {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Frame] {
        &mut self.storage[..self.live]
    }
}

impl<'a> IntoIterator for &'a FrameStack {
    type Item = &'a Frame;
    type IntoIter = std::slice::Iter<'a, Frame>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
pub(crate) const JIT_MAX_FRAMES: usize = calls::MAX_FRAMES;

/// The timer is disarmed at construction. Any mutable access may arm it,
/// so require a fresh check before omitting another frame.
#[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
#[derive(Default)]
pub struct RequestTimer {
    inner: crate::timer::ExecutionTimer,
    pub(crate) needs_check: Cell<bool>,
}

#[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
impl std::ops::Deref for RequestTimer {
    type Target = crate::timer::ExecutionTimer;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

#[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
impl std::ops::DerefMut for RequestTimer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.needs_check.set(true);
        &mut self.inner
    }
}

/// The active execution wrapper for a PHP request.
pub struct Vm<'stack> {
    state: Option<Box<VmState>>,
    #[cfg(target_os = "wasi")]
    fiber: std::marker::PhantomData<&'stack ()>,
    #[cfg(not(target_os = "wasi"))]
    fiber: Option<FiberActivation<'stack>>,
}

#[cfg(not(target_os = "wasi"))]
struct FiberActivation<'stack> {
    recovery: Rc<RequestRecovery>,
    yielder: &'stack crate::builtins::fiber::FiberYielder,
}

#[cfg(not(target_os = "wasi"))]
pub(crate) type RequestRecovery = Cell<Option<Box<VmState>>>;

pub use ini_map::IniMap;

// Keep the backing map private even to VM handlers. All writes must go
// through the revisioned methods, so there is deliberately no DerefMut.
mod ini_map {
    use crate::array::FastHashMap;
    use crate::zval::ZStr;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Live INI settings. A thread-local consumer can see many requests
    /// and VMs, including clones with the same keys but different values.
    pub struct IniMap {
        entries: FastHashMap<ZStr, ZStr>,
        revision: u64,
    }

    fn next_revision() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("INI revision space exhausted")
    }

    impl Default for IniMap {
        fn default() -> Self {
            Self {
                entries: FastHashMap::default(),
                revision: next_revision(),
            }
        }
    }

    impl Clone for IniMap {
        fn clone(&self) -> Self {
            Self {
                entries: self.entries.clone(),
                revision: next_revision(),
            }
        }
    }

    impl std::ops::Deref for IniMap {
        type Target = FastHashMap<ZStr, ZStr>;

        fn deref(&self) -> &Self::Target {
            &self.entries
        }
    }

    impl<'a> IntoIterator for &'a IniMap {
        type Item = (&'a ZStr, &'a ZStr);
        type IntoIter = std::collections::hash_map::Iter<'a, ZStr, ZStr>;

        fn into_iter(self) -> Self::IntoIter {
            self.entries.iter()
        }
    }

    impl IniMap {
        #[inline]
        pub fn revision(&self) -> u64 {
            self.revision
        }

        pub fn insert(&mut self, key: ZStr, value: ZStr) -> Option<ZStr> {
            self.revision = next_revision();
            self.entries.insert(key, value)
        }

        pub fn remove<Q: std::hash::Hash + Eq + ?Sized>(&mut self, key: &Q) -> Option<ZStr>
        where
            ZStr: std::borrow::Borrow<Q>,
        {
            self.revision = next_revision();
            self.entries.remove(key)
        }

        pub fn clear(&mut self) {
            self.revision = next_revision();
            self.entries.clear();
        }
    }
}

/// Request-owned data. Its address does not depend on the execution wrapper.
pub struct VmState {
    pub(crate) request_identity: u64,
    #[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
    _signal_scope: crate::jit::abi::SignalScope,
    pub(crate) abandoning: bool,
    pub(crate) gc_scratch: crate::vm::gc::GcScratch,
    pub frames: FrameStack,
    parked_chain: Option<generator::ParkedChain>,
    active_delegation: Option<generator::ActiveDelegation>,
    pub functions: crate::array::FastHashMap<ZStr, FuncRef>,
    pub(crate) preload_request: Option<Box<crate::preload::RequestState>>,
    /// user functions in declaration order (get_defined_functions)
    pub user_function_order: Vec<ZStr>,
    pub classes: crate::array::FastHashMap<ZStr, Rc<ClassEntry>>,
    /// classes mid-link (name -> reserved id): only their parent and interfaces
    /// are known, but `instanceof` checks still need to find them
    pub linking: crate::array::FastHashMap<ZStr, crate::class::ClassId>,
    /// `CG(delayed_autoloads)`: classes a signature check could not load yet.
    /// Insertion order matters -- the first entry names the class in the
    /// "Could not check compatibility" error.
    pub delayed_autoloads: Vec<ZStr>,
    /// `CG(delayed_variance_obligations)`: per class id, the signature checks
    /// that wait for a delayed autoload.
    pub delayed_obligations: crate::array::FastHashMap<
        crate::class::ClassId,
        Vec<crate::vm::classes::VarianceObligation>,
    >,
    /// class ids with `ACC_UNRESOLVED_VARIANCE`: linked, but their
    /// inherited signatures are still unchecked
    pub unresolved_variance: crate::array::FastHashSet<crate::class::ClassId>,
    /// `CG(unlinked_uses)`: classes a variance check observed while they
    /// were still unlinked. A later load failure for one of these becomes a
    /// fatal (`During inheritance of %s with variance dependencies`).
    pub unlinked_uses: crate::array::FastHashSet<crate::class::ClassId>,
    pub class_order: Vec<ZStr>,
    /// Shared immutable builtin constants (pure scalars/strings, O(1) Rc clone per request).
    pub builtin_constants: Rc<BuiltinConstants>,
    /// Per-request mutable/user constants (plus `STDIN`/`STDOUT`/`STDERR` resources).
    pub constants: crate::array::FastHashMap<ZStr, Constant>,
    pub constant_order: Vec<ZStr>,
    /// evaluating a builtin class's constant AST: constant fetches are silent
    pub const_eval_silent: bool,
    /// constants whose deprecation is being reported: the message's own
    /// fetch of that constant must not report it again
    pub deprecating: Vec<ZStr>,
    /// `EG(filename_override)`/`EG(lineno_override)` while a class constant or
    /// property default is evaluated (ast.c:569): exceptions raised there
    /// report the declaring file and the AST's own line
    pub const_expr_loc: Option<(ZStr, u32)>,
    /// `get_attribute_object` evaluates the attribute arguments before it
    /// pushes its declaration-site frame, so a backtrace taken then carries
    /// the override's file/line but no `[constant expression]` frame
    pub const_expr_no_frame: bool,
    pub exception: Option<ZObj>,
    /// exit() was called: unwinding
    pub exiting: bool,
    pub exit_status: i32,
    /// fatal error raised: stop executing
    pub bailout: bool,
    #[cfg(feature = "ext-parallel")]
    pub(crate) parallel_channels: std::sync::Arc<crate::builtins::parallel::Channels>,
    #[cfg(feature = "ext-parallel")]
    pub(crate) parallel_input_opened: Option<bool>,
    #[cfg(feature = "ext-parallel")]
    pub(crate) parallel_interrupt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// `EG(delayed_oom)`: the soft memory limit was crossed, but PHP keeps
    /// running until the main script or a PHP call reaches its interrupt.
    pub delayed_oom: Option<crate::mem::DelayedOom>,
    /// This thread's `safepoint` word, polled after every opcode.
    pub(crate) safepoint: crate::safepoint::Flags,
    /// `php -r` uses eval_string: it has no execute_script hook at
    /// its end, so an OOM left pending by the eval body is not reported
    pub direct_mode: bool,
    /// a delayed OOM is being raised: PHP unwinds the userland stack first,
    /// so the fatal's trace keeps only the allocating call
    pub oom_unwind: bool,
    pub ob: Vec<ObBuffer>,
    /// OG(running): an output handler is executing, so ob_* is locked
    pub ob_running: bool,
    /// The frame `ob_apply_handler` pushed for the running handler. Its
    /// closure is what `php_output_handler_free` drops (gh20906); the frame
    /// above it is the builtin the handler called into.
    ob_handler_frame: Option<usize>,
    /// PHP_OUTPUT_HANDLER_PRODUCED_OUTPUT: the running handler echoed
    pub ob_produced_output: bool,
    pub out: std::io::BufWriter<output::Out>,
    /// bytes written to the real stdout so far
    pub headers_sent: bool,
    /// CLI server client socket. A failed header send leaves `headers_sent`
    /// false (`sapi_cli_server_send_headers`, GH-23425).
    pub cli_client: Option<std::os::fd::RawFd>,
    /// `fastcgi_finish_request()` ran: the response is over, and this is the
    /// body it sent
    pub sapi_finished: bool,
    pub sapi_finished_output: Option<Vec<u8>>,
    /// `fpm_get_status()`'s pool counters, filled by the FPM worker
    pub fpm_status: Option<Vec<(String, Zval)>>,
    /// The FastCGI request whose child stderr is a pipe: FPM's worker writes
    /// its stdout/stderr there (the master turns it into log lines), instead
    /// of the process stderr a CLI build uses.
    pub fpm_pipe: Option<FpmPipe>,
    /// Generic persistent-worker hooks installed by `php-fpm` for `fpm_handle_request()`.
    pub fpm_worker_hooks: Option<FpmWorkerHooks>,
    /// `PHP_VALUE` is applied while the previous request's shutdown flag is
    /// still set, so the diagnostic says "PHP Request Shutdown".
    pub ini_docref_shutdown: bool,
    /// `OG(flags) & PHP_OUTPUT_ACTIVATED`: module-startup writes go straight to
    /// stdout without sending headers, so they do not set `headers_sent`
    pub output_activated: bool,
    /// `SG(sapi_headers).headers`: pending header lines (CLI drops them)
    pub headers: Vec<Vec<u8>>,
    /// `SG(sapi_headers).http_response_code` (0 = none set)
    pub response_code: i64,
    /// `OG(output_start_filename)`/`lineno`: where output first reached the SAPI
    pub output_start: Option<(ZStr, u32)>,
    /// `SG(callback_func)`: run by sapi_send_headers before `headers_sent`
    pub header_callback: Option<Zval>,
    /// `SG(sapi_headers).mimetype`: the Content-Type set by header()
    pub mimetype: Option<ZStr>,
    /// `SG(sapi_headers).send_default_content_type`
    pub send_default_content_type: bool,
    /// `SG(sapi_headers).http_status_line`: the `header('HTTP/...')` line
    pub status_line: Option<Vec<u8>>,
    /// `SG(request_info).proto_num` (1000 = HTTP/1.0)
    pub proto_num: i32,
    /// `SG(request_info).request_method`, for `Location`'s 302/303 choice
    pub request_method: Vec<u8>,
    /// `sapi_module.name`: "cli", or "cli-server" under `php -S`
    pub sapi_name: &'static str,
    /// Host opt-in to bounded, process-wide, request-independent AST reuse.
    pub cache_source: bool,
    pub fpm_fast_cache: bool,
    pub(crate) slot_pool: crate::value_buffer::SlotPool,
    pub(crate) frame_pool: FramePool,
    // Both key components are internal identities assigned by the engine.
    pub(crate) scoped_closure_cache:
        crate::array::FastHashMap<(usize, crate::class::ClassId), FuncRef>,
    /// Recycled `Arguments` storages for zero-alloc builtin calls in FPM fast mode.
    pub(crate) args_pool: Vec<crate::args::Arguments>,
    /// Cached `Closure` class entry to avoid HashMap lookup on every closure creation.
    pub(crate) closure_ce_cache: Option<Rc<ClassEntry>>,
    /// the SAPI keeps `header()` lines (cli-server) instead of dropping them
    pub sapi_header_keep: bool,
    /// `header()` used `SAPI_HEADER_REPLACE` (the default) rather than `$replace = false`
    pub sapi_header_replace: bool,
    /// the cli-server's request data: `$_SERVER` entries, the query string,
    /// the raw body and the request headers in their original case
    pub server_request: Option<ServerRequest>,
    pub error_reporting: i64,
    /// stack of (handler, mask)
    pub error_handlers: Vec<(Zval, i64)>,
    /// `EG(user_exception_handler)`: the handler in force, Undef when none
    pub exception_handler: Zval,
    /// `EG(user_exception_handlers)`: the handlers `set_exception_handler`
    /// saved, newest last (an Undef entry is a saved "no handler")
    pub exception_handlers: Vec<Zval>,
    pub in_error_handler: u32,
    /// the next user call is `set_exception_handler`'s (a top-level frame)
    pub exc_handler_call: bool,
    /// the next call is the user error handler (`error`'s `call_user_function`)
    pub error_handler_call: bool,
    pub recording_errors: Option<Vec<RecordedError>>,
    pub bypass_error_handler: bool,
    /// `EG(exception_string_param_max_len)`: trace arguments truncate here
    pub exception_param_max_len: i64,
    pub included: crate::array::FastHashSet<ZStr>,
    pub included_order: Vec<ZStr>,
    pub ini: IniMap,
    /// `ini_entry.modified` with PHP_INI_SYSTEM: names a
    /// `php_admin_value`/`php_admin_flag` locked so a later `.user.ini` or
    /// `ini_set` cannot change them (`fpm_php_apply_defines_ex` with
    /// INI_SYSTEM). Keyed by the lower-cased directive name.
    pub ini_system: std::collections::HashSet<ZStr>,
    /// the startup configuration hash (`PG(configuration_hash)`): what
    /// `-d` and the ini file defined, which `get_cfg_var` reads. Runtime
    /// `ini_set` does not touch it.
    pub cfg: crate::array::FastHashMap<ZStr, Zval>,
    pub ini_loaded_file: Option<ZStr>,
    /// Original SAPI User-Agent, before userland $_SERVER copy-on-write.
    pub request_user_agent: Option<ZStr>,
    pub ini_scanned_files: Option<ZStr>,
    pub precision: i32,
    pub serialize_precision: i32,
    /// `EG(timeout_seconds)`/`EG(hard_timeout)` and the running deadline
    #[cfg(not(all(not(target_os = "wasi"), target_arch = "aarch64")))]
    pub timer: crate::timer::ExecutionTimer,
    #[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
    pub timer: RequestTimer,
    pub main_file: ZStr,
    /// `script_filename` in sapi/cli: what `SCRIPT_FILENAME`/`PATH_TRANSLATED`
    /// report. `None` means `$argv[0]`; `php -r` passes an empty string.
    pub script_filename: Option<ZStr>,
    /// `php_self` in sapi/cli: what `PHP_SELF`/`SCRIPT_NAME` report. `None`
    /// means `$argv[0]`, or `main_file` when argc is still 0. `php -i` sets
    /// the empty string before the CLI rewrites either name (php_cli.c:313).
    pub php_self: Option<ZStr>,
    pub shutdown_functions: call_buffer::FrameControlBuffer<(Call, ValueBuffer)>,
    /// `BG(user_tick_functions)`: (callback, bound args, `calling`)
    pub tick_functions: Vec<(Zval, Vec<Zval>, bool)>,
    /// `EG(ticks_count)`
    pub ticks_count: u32,
    /// `fiber_switch_blocking` (fibers.c:187): non-zero inside a
    /// tick function / signal dispatcher, where a switch must fail
    pub fiber_switch_blocking: u32,
    /// `spl_autoload_functions`: the resolved handler, its object and the
    /// calling scope, all fixed when the loader was registered
    pub autoloaders: Vec<crate::builtins::classobj::Autoloader>,
    /// `spl_autoload_extensions`
    pub autoload_extensions: Option<ZStr>,
    /// classes currently being autoloaded (recursion guard)
    pub autoloading: crate::array::FastHashSet<ZStr>,
    /// Process-shared native binary symbol index (`.phprs-idx`).
    pub symbol_index: Option<std::sync::Arc<crate::symbol_index::SymbolIndex>>,
    /// Mounted `.prx` self-contained bundle (supplies `prx://` virtual FS and AOT entrypoint).
    pub prx_bundle: Option<std::sync::Arc<crate::bundle::PrxBundle>>,
    /// Optional package-level capability security sandbox policy.
    pub sandbox: Option<std::sync::Arc<crate::sandbox::SandboxPolicy>>,
    /// Optional process-shared cross-worker native memory store (`phprs_shared_*`).
    pub shared_store: Option<std::sync::Arc<crate::shared_store::SharedStore>>,
    /// Optional process-shared Tokio async HTTP/1.1 Keep-Alive client pool (`phprs_http_*`).
    #[cfg(not(target_os = "wasi"))]
    pub http_pool: Option<std::sync::Arc<crate::http_pool::HttpPool>>,
    /// Optional process-shared asynchronous background task queue (`phprs_task_*`).
    #[cfg(not(target_os = "wasi"))]
    pub task_queue: Option<std::sync::Arc<crate::task_queue::TaskQueue>>,
    /// Active background task `(id, payload)` when this VM is running inside a task worker.
    pub current_task: Option<(u64, crate::shared_store::SharedVal)>,
    /// Enable the optional persistent PDO pool management functions.
    pdo_pool_enabled: bool,
    /// Per-`FileId` state for `symbol_index`: 0 = unloaded, 1 = loading,
    /// 2 = loaded, 3 = failed.
    pub(crate) index_file_state: Vec<u8>,
    /// Whether `symbol_index`'s eager side-effect files already ran for this request.
    pub(crate) index_eager_done: bool,
    /// return value handed back by a nested execute
    pub nested_ret: Zval,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    /// Active frameless closure `*const ZObject` as `usize` (`0` when not in a frameless closure).
    pub(crate) active_closure_obj: usize,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    /// Receiver handle from the VM entry, keyed by the native frame's slots
    /// so only the corresponding materialized frame can take it.
    pub(crate) jit_pending_receiver: Option<(usize, ZObj)>,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) jit_materialization_depth: usize,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) jit_property_writes: Option<Box<crate::jit::abi::PropertyWriteCache>>,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) jit_code: crate::jit::memory::RequestCode,
    /// last byte the SAPI wrote (`php_last_char` in the `-a` shell)
    pub sapi_last_char: u8,
    /// `CLIR_G(prompt_str)`: the SAPI write is appended here as well as to
    /// stdout while a backtick expression in `cli.prompt` runs
    pub sapi_capture: Option<Vec<u8>>,
    /// the `-a` shell installed the SAPI write callbacks
    pub sapi_shell: bool,
    /// `pager_pipe`: bytes the shell wrote go to `cli.pager`'s stdin too
    pub sapi_pager: Option<Vec<u8>>,
    pub last_error: Option<(i64, String, ZStr, u32)>,
    /// `EG(last_fatal_error_backtrace)`: the trace `error_get_last()` reports
    pub last_fatal_trace: Option<ZArray>,
    /// `EG(error_handling)`: EH_THROW turns warnings into an exception of
    /// this class instead of reporting them (main.c:1368).
    pub error_throw: Option<&'static [u8]>,
    /// the typed property an `ASSIGN_REF` target resolved to
    /// (`assign_to_property_reference`'s prop_info)
    pub ref_prop: Option<crate::class::PropInfoRef>,
    /// lowercase builtin function name -> handler (shared Rc, COW on `disable_functions`)
    pub builtin_fns:
        Rc<crate::array::FastHashMap<std::borrow::Cow<'static, [u8]>, crate::func::BuiltinFn>>,
    pub cwd: ZStr,
    /// `PG(open_basedir)` as the checks see it: the expanded form
    /// `OnUpdateBaseDir` stored, or None when the ini entry is authoritative
    pub open_basedir_expanded: Option<ZStr>,
    pub argv: Vec<ZStr>,
    /// set_include_path
    pub include_path: ZStr,
    /// depth of nested native->VM calls (stack overflow guard)
    pub depth: u32,
    /// `EG(stack_limit)`: address below which the stack counts as exhausted
    pub stack_limit: usize,
    pub assertions: i64,
    /// `BG(page_*)`: the main script's stat, computed once by php_statpage
    pub page_stat: Option<crate::builtins::fs::PageStat>,
    /// `BG(realpath_cache)`: resolved entries keyed by the requested path.
    pub(crate) realpath_cache: crate::builtins::fs::RealpathCache,
    /// cached closures for first-class callables of builtin functions
    pub rand: crate::builtins::random::RandState,
    pub ext: crate::builtins::ExtState,
    extensions: std::sync::Arc<crate::builtins::extensions::ExtensionRegistry>,
    pub(crate) extension_lifecycle: crate::builtins::extensions::RequestLifecycle,
    extension_states: crate::extension::RequestStates,
    pub(crate) native_ini: crate::extension::declarations::IniState,
    pub halt_offsets: crate::array::FastHashMap<ZStr, usize>,
    /// a fatal error stack trace collector (8.5 fatal_error_backtraces)
    pub in_shutdown: bool,
    pub strict_types_main: bool,
    /// the main script returned (its frame stays as the global scope)
    pub main_finished: bool,
    /// `opcache.preload` ran once (it happens at startup, not per request)
    pub preload_done: bool,
    pub in_preload: bool,
    /// native behavior for the builtin class being linked
    pub pending_builtin: Option<&'static crate::builtins::BuiltinClass>,
    /// next id handed out by `resource::make_resource` (ids start at 1)
    pub next_resource_id: i64,
    /// every resource ever made, in handle order, for `get_resources()` and
    /// the shutdown close: closed ones stay here as a weak ref that no longer
    /// upgrades
    pub resources: Vec<std::rc::Weak<crate::resource::Resource>>,
    /// Streams an internal include opened through a user wrapper. PHP keeps
    /// them in EG(regular_list) until the file handle is destroyed, so a
    /// read that bails leaves them for the shutdown close (gh19844).
    pub include_streams: Vec<std::rc::Rc<crate::resource::Resource>>,
    /// `FG(default_context)`, created on first use
    pub default_context: Option<Zval>,
    /// `auto_globals_jit` superglobals the compiler has referenced
    /// (`is_auto_global`): created when the main frame starts
    jit_globals: std::cell::RefCell<Vec<Vec<u8>>>,
}

impl std::ops::Deref for Vm<'_> {
    type Target = VmState;

    fn deref(&self) -> &Self::Target {
        self.active_state()
            .expect("request state is on another stack")
    }
}

impl std::ops::DerefMut for Vm<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.state
            .as_deref_mut()
            .expect("request state is on another stack")
    }
}

impl<'stack> Vm<'stack> {
    pub(crate) fn active_state(&self) -> Option<&VmState> {
        self.state.as_deref()
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn for_fiber(
        state: Box<VmState>,
        recovery: Rc<RequestRecovery>,
        yielder: &'stack crate::builtins::fiber::FiberYielder,
    ) -> Self {
        Self {
            state: Some(state),
            fiber: Some(FiberActivation { recovery, yielder }),
        }
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn fiber_yielder(&self) -> Option<&'stack crate::builtins::fiber::FiberYielder> {
        self.fiber.as_ref().map(|fiber| fiber.yielder)
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn take_state(&mut self) -> Box<VmState> {
        self.state.take().expect("request is on this stack")
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn restore_state(&mut self, state: Box<VmState>) {
        assert!(self.state.is_none());
        self.state = Some(state);
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn resume_with_state<T>(
        &mut self,
        recovery: &RequestRecovery,
        resume: impl FnOnce(Box<VmState>) -> (Box<VmState>, T),
    ) -> T {
        struct Restore<'a> {
            state: &'a mut Option<Box<VmState>>,
            recovery: &'a RequestRecovery,
        }

        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                if self.state.is_none() {
                    *self.state = self.recovery.take();
                }
            }
        }

        let state = self.take_state();
        let restore = Restore {
            state: &mut self.state,
            recovery,
        };
        let (state, result) = resume(state);
        *restore.state = Some(state);
        result
    }
}

pub(crate) struct Env<'a> {
    pub vm: &'a Vm<'a>,
}

impl crate::compile::CompileEnv for Env<'_> {
    fn class_exists(&self, lcname: &[u8]) -> bool {
        self.vm.classes.contains_key(lcname)
            || crate::builtins::classes::is_builtin_class(self.vm, lcname)
    }
    fn inherited_methods(&self, class: &[u8], names: &[&[u8]]) -> Vec<Option<FuncRef>> {
        crate::builtins::classes::inherited_methods(
            self.vm.extension_registry(),
            |name| self.vm.classes.get(name).cloned(),
            class,
            names,
        )
    }
    fn function_exists(&self, lcname: &[u8]) -> bool {
        self.vm.functions.contains_key(lcname)
            || self.vm.builtin_fns.contains_key(lcname)
            || (self.vm.shared_store.is_some() && crate::shared_store::is_shared_fn(lcname))
            || self.vm.has_host_builtin(lcname)
            || (self.vm.pdo_pool_enabled && crate::pdo_pool::is_pdo_pool_fn(lcname))
            || crate::metrics::php_api::is_metrics_fn(lcname)
    }
    fn function_is_builtin(&self, lcname: &[u8]) -> bool {
        // Dedicated opcodes implement bundled PHP semantics, not arbitrary
        // host handlers that reuse a disabled builtin's name.
        if self
            .vm
            .extension_registry()
            .function_owner(lcname)
            .and_then(|owner| self.vm.extension_registry().find(owner.as_bytes()))
            .is_some_and(|module| !module.is_builtin())
        {
            return false;
        }
        match self.vm.functions.get(lcname) {
            Some(f) => matches!(
                f.body,
                crate::func::FuncBody::Builtin(_) | crate::func::FuncBody::Native(_)
            ),
            None => {
                self.vm.builtin_fns.contains_key(lcname)
                    || (self.vm.shared_store.is_some() && crate::shared_store::is_shared_fn(lcname))
                    || self.vm.has_host_builtin(lcname)
                    || (self.vm.pdo_pool_enabled && crate::pdo_pool::is_pdo_pool_fn(lcname))
                    || crate::metrics::php_api::is_metrics_fn(lcname)
            }
        }
    }
    fn function_location(&self, lcname: &[u8]) -> Option<(ZStr, u32)> {
        let o = self.vm.functions.get(lcname)?.op_array()?;
        Some((o.filename.clone(), o.line_start))
    }
    fn is_preloaded_function(&self, lcname: &[u8], file: &[u8], line: u32) -> bool {
        self.vm
            .ext
            .opcache
            .preloaded_functions
            .get(lcname)
            .is_some_and(|(pf, pl)| pf.as_bytes() == file && *pl == line)
    }
    fn auto_global(&self, name: &[u8]) {
        self.vm.activate_auto_global(name);
    }
    fn multibyte(&self) -> bool {
        self.vm
            .ini
            .get(b"zend.multibyte".as_slice())
            .is_some_and(|v| {
                !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
            })
    }
    fn ct_eval_const(&self, name: &[u8]) -> Option<Zval> {
        let c = self.vm.find_constant_entry(name)?;
        // can_ct_eval_const: deprecated constants keep their runtime lookup
        if crate::builtins::declarations::deprecated_const(name).is_some()
            || c.attrs
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(b"Deprecated"))
        {
            return None;
        }
        match &c.value {
            Zval::Arr(a) => {
                let mut checks = 50u32;
                array_is_const(a, &mut checks).then(|| c.value.clone())
            }
            Zval::Undef
            | Zval::Null
            | Zval::Bool(_)
            | Zval::Long(_)
            | Zval::Double(_)
            | Zval::Str(_) => Some(c.value.clone()),
            _ => None,
        }
    }
}

/// `array_is_const`: every element is a scalar or an array of those.
fn array_is_const(a: &ZArray, checks: &mut u32) -> bool {
    let n = a.len() as u32;
    if n > *checks {
        return false;
    }
    *checks -= n;
    a.values().all(|v| match &*v {
        Zval::Arr(inner) => array_is_const(inner, checks),
        Zval::Undef
        | Zval::Null
        | Zval::Bool(_)
        | Zval::Long(_)
        | Zval::Double(_)
        | Zval::Str(_) => true,
        _ => false,
    })
}

/// Compile environment for extension declarations supplied as PHP source.
pub struct StubEnv;

impl crate::compile::CompileEnv for StubEnv {
    fn class_exists(&self, _: &[u8]) -> bool {
        false
    }
    fn function_exists(&self, _: &[u8]) -> bool {
        false
    }
    fn is_stub(&self) -> bool {
        true
    }
}

impl Drop for Vm<'_> {
    fn drop(&mut self) {
        #[cfg(not(target_os = "wasi"))]
        if let Some(fiber) = &self.fiber {
            // On normal return or suspension the packet already owns the state.
            // Unwinding an active stack returns it through the recovery slot.
            if let Some(state) = self.state.take() {
                debug_assert!(std::thread::panicking());
                let previous = fiber.recovery.replace(Some(state));
                debug_assert!(previous.is_none());
            }
            return;
        }
        let Some(state) = self.active_state() else {
            return;
        };
        struct Invalidate(u64);
        impl Drop for Invalidate {
            fn drop(&mut self) {
                crate::extension::native::invalidate_request(self.0);
            }
        }
        let _invalidate = Invalidate(state.request_identity);
        #[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
        if state.ext.pcntl.is_some() {
            crate::jit::abi::SignalScope::disable();
        }
        let _persistent = crate::mem::pause();
        crate::compiled_cache::flush_local_hits();
        crate::metrics::record_vm_finish(crate::mem::peak_usage());
        self.abandoning = true;
        self.bailout = true;
        self.exiting = true;
        self.delayed_oom = None;
        let _ = crate::mem::take_overflow();
        self.timer.shutdown();
        #[cfg(not(target_os = "wasi"))]
        crate::builtins::fiber::abandon_suspended(self);
        self.extension_states.close();
        // Suspended fibers can still hold native continuations until abandoned.
        // Clear every published tier before this VM releases its code lease.
        // This also breaks the cycle through frameless metadata.
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        self.jit_code.clear();
        drop(self.preload_request.take());
    }
}

impl Vm<'_> {
    fn has_host_builtin(&self, _name: &[u8]) -> bool {
        #[cfg(not(target_os = "wasi"))]
        {
            (self.http_pool.is_some() && crate::http_pool::is_http_pool_fn(_name))
                || (self.task_queue.is_some() && crate::task_queue::is_task_fn(_name))
        }
        #[cfg(target_os = "wasi")]
        {
            false
        }
    }

    pub fn new() -> Vm<'static> {
        Vm::new_for("cli")
    }

    /// A `Vm` for the named SAPI: `sapi_module.name` decides which constants
    /// and functions exist (`PHP_SAPI`, `getallheaders`).
    pub fn new_for(sapi: &'static str) -> Vm<'static> {
        Self::with_extensions(sapi, crate::builtins::extensions::shared_registry())
            .expect("default extension registry must contain Core")
    }

    /// Construct a request with a host-selected, shared immutable registry.
    /// Selection is validated before allocating any VM/request state.
    pub fn with_extensions(
        sapi: &'static str,
        extensions: std::sync::Arc<crate::builtins::extensions::ExtensionRegistry>,
    ) -> Result<Vm<'static>, crate::builtins::extensions::RegistryError> {
        Self::build_request(sapi, extensions, false)
    }

    #[cfg(feature = "ext-parallel")]
    pub(crate) fn parallel_worker(
        sapi: &'static str,
        extensions: std::sync::Arc<crate::builtins::extensions::ExtensionRegistry>,
    ) -> Result<Vm<'static>, crate::builtins::extensions::RegistryError> {
        Self::build_request(sapi, extensions, true)
    }

    fn build_request(
        sapi: &'static str,
        extensions: std::sync::Arc<crate::builtins::extensions::ExtensionRegistry>,
        _parallel_worker: bool,
    ) -> Result<Vm<'static>, crate::builtins::extensions::RegistryError> {
        if !extensions.builtin_enabled(b"Core") {
            return Err(crate::builtins::extensions::RegistryError::MissingCore);
        }
        // a fresh engine: `gc_reset()` starts the collector's clock. The CLI
        // applies `-d` values after building the Vm, so disabling GC
        // still overrides the reset's default.
        crate::vm::gc::reset();
        crate::metrics::record_vm_start();
        static NEXT_REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request_identity = NEXT_REQUEST
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |id| id.checked_add(1),
            )
            .expect("VM identity space exhausted");
        let state = VmState {
            request_identity,
            #[cfg(all(not(target_os = "wasi"), target_arch = "aarch64"))]
            _signal_scope: crate::jit::abi::SignalScope::enter(),
            abandoning: false,
            gc_scratch: Default::default(),
            frames: FrameStack::new(),
            parked_chain: None,
            active_delegation: None,
            functions: Default::default(),
            preload_request: None,
            user_function_order: Vec::new(),
            classes: Default::default(),
            linking: Default::default(),
            delayed_autoloads: Vec::new(),
            delayed_obligations: Default::default(),
            unresolved_variance: Default::default(),
            unlinked_uses: Default::default(),
            class_order: Vec::new(),
            builtin_constants: Rc::new(BuiltinConstants::default()),
            constants: Default::default(),
            constant_order: Vec::new(),
            const_eval_silent: false,
            deprecating: Vec::new(),
            const_expr_loc: None,
            const_expr_no_frame: false,
            exception: None,
            exiting: false,
            exit_status: 0,
            bailout: false,
            #[cfg(feature = "ext-parallel")]
            parallel_channels: Default::default(),
            #[cfg(feature = "ext-parallel")]
            parallel_input_opened: _parallel_worker.then_some(false),
            #[cfg(feature = "ext-parallel")]
            parallel_interrupt: None,
            delayed_oom: None,
            safepoint: crate::safepoint::handle(),
            direct_mode: false,
            oom_unwind: false,
            ob: Vec::new(),
            ob_running: false,
            ob_handler_frame: None,
            ob_produced_output: false,
            out: std::io::BufWriter::with_capacity(8192, output::Out::Stdout(std::io::stdout())),
            headers_sent: false,
            cli_client: None,
            sapi_finished: false,
            sapi_finished_output: None,
            fpm_status: None,
            fpm_pipe: None,
            fpm_worker_hooks: None,
            ini_docref_shutdown: false,
            output_activated: false,
            headers: Vec::new(),
            response_code: 0,
            output_start: None,
            header_callback: None,
            mimetype: None,
            send_default_content_type: true,
            status_line: None,
            proto_num: 1000,
            request_method: Vec::new(),
            sapi_name: sapi,
            cache_source: false,
            fpm_fast_cache: false,
            slot_pool: Default::default(),
            frame_pool: FramePool::default(),
            scoped_closure_cache: Default::default(),
            args_pool: Vec::new(),
            closure_ce_cache: None,
            sapi_header_keep: false,
            sapi_header_replace: true,
            server_request: None,
            error_reporting: E::ALL,
            error_handlers: Vec::new(),
            exception_handler: Zval::Undef,
            exception_handlers: Vec::new(),
            in_error_handler: 0,
            exc_handler_call: false,
            error_handler_call: false,
            recording_errors: None,
            bypass_error_handler: false,
            exception_param_max_len: 15,
            included: Default::default(),
            included_order: Vec::new(),
            ini: Default::default(),
            ini_system: Default::default(),
            cfg: Default::default(),
            ini_loaded_file: None,
            request_user_agent: None,
            ini_scanned_files: None,
            precision: 14,
            serialize_precision: -1,
            timer: Default::default(),
            main_file: ZStr::empty(),
            script_filename: None,
            php_self: None,
            shutdown_functions: call_buffer::FrameControlBuffer::new(),
            tick_functions: Vec::new(),
            ticks_count: 0,
            fiber_switch_blocking: 0,
            autoloaders: Vec::new(),
            autoload_extensions: None,
            autoloading: Default::default(),
            symbol_index: None,
            prx_bundle: None,
            sandbox: None,
            shared_store: None,
            #[cfg(not(target_os = "wasi"))]
            http_pool: None,
            #[cfg(not(target_os = "wasi"))]
            task_queue: None,
            current_task: None,
            pdo_pool_enabled: false,
            index_file_state: Vec::new(),
            index_eager_done: false,
            nested_ret: Zval::Null,
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            active_closure_obj: 0,
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            jit_pending_receiver: None,
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            jit_materialization_depth: 0,
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            jit_property_writes: None,
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            jit_code: crate::jit::memory::RequestCode::new(),
            sapi_last_char: 0,
            sapi_capture: None,
            sapi_shell: false,
            sapi_pager: None,
            last_error: None,
            last_fatal_trace: None,
            error_throw: None,
            ref_prop: None,
            builtin_fns: Rc::new(Default::default()),
            cwd: ZStr::empty(),
            open_basedir_expanded: None,
            argv: Vec::new(),
            // PG(include_path)'s default is PHP_INCLUDE_PATH, the same value
            // ini_get("include_path") reports until a php.ini overrides it
            include_path: ZStr::from(".:"),
            depth: 0,
            stack_limit: 0,
            assertions: 1,
            page_stat: None,
            realpath_cache: Default::default(),
            rand: Default::default(),
            ext: Default::default(),
            extensions,
            extension_lifecycle: Default::default(),
            extension_states: Default::default(),
            native_ini: Default::default(),
            halt_offsets: Default::default(),
            in_shutdown: false,
            strict_types_main: false,
            main_finished: false,
            preload_done: false,
            in_preload: false,
            pending_builtin: None,
            next_resource_id: 1,
            resources: Vec::new(),
            include_streams: Vec::new(),
            default_context: None,
            jit_globals: std::cell::RefCell::new(Vec::new()),
        };
        let mut vm = {
            // The execution wrapper's box is host bookkeeping. Allocations
            // made while constructing the request above keep their charges.
            let _metadata = crate::mem::pause();
            Vm {
                state: Some(Box::new(state)),
                #[cfg(target_os = "wasi")]
                fiber: std::marker::PhantomData,
                #[cfg(not(target_os = "wasi"))]
                fiber: None,
            }
        };
        crate::builtins::locale::initialize_ctype();
        vm.cwd = std::env::current_dir()
            .map(|p| ZStr::new(p.into_os_string().into_encoded_bytes()))
            .unwrap_or_default();
        if let Err(error) = crate::builtins::register(&mut vm) {
            vm.shutdown();
            return Err(error);
        }
        // REGISTER_INI_ENTRIES: memory_limit starts at its default before any
        // `-d` value; OnChangeMemoryLimit then applies it
        let _ = crate::builtins::errfuncs::ini_set_impl(
            &mut vm,
            &mut Arguments::from([Zval::from("memory_limit"), Zval::from("128M")]),
            true,
        );
        // REGISTER_INI_ENTRIES also runs the stack handlers on their defaults,
        // so `call_stack_init` computes the limit even without `-d`
        for k in ["zend.max_allowed_stack_size", "zend.reserved_stack_size"] {
            let _ = crate::builtins::errfuncs::ini_set_impl(
                &mut vm,
                &mut Arguments::from([Zval::from(k), Zval::from("0")]),
                true,
            );
        }
        Ok(vm)
    }

    pub fn extension_registry(
        &self,
    ) -> &std::sync::Arc<crate::builtins::extensions::ExtensionRegistry> {
        &self.extensions
    }

    /// Attach a process-shared native binary symbol index to this VM.
    pub fn set_symbol_index(&mut self, index: std::sync::Arc<crate::symbol_index::SymbolIndex>) {
        self.index_file_state.clear();
        self.index_file_state.resize(index.file_count(), 0);
        self.index_eager_done = false;
        self.symbol_index = Some(index);
    }

    /// Attach a package-level capability sandbox policy to this VM.
    pub fn set_sandbox(&mut self, policy: std::sync::Arc<crate::sandbox::SandboxPolicy>) {
        self.sandbox = Some(policy);
    }

    pub fn set_shared_store(&mut self, store: std::sync::Arc<crate::shared_store::SharedStore>) {
        self.shared_store = Some(store);
    }

    #[cfg(not(target_os = "wasi"))]
    pub fn set_http_pool(&mut self, pool: std::sync::Arc<crate::http_pool::HttpPool>) {
        self.http_pool = Some(pool);
    }

    #[cfg(not(target_os = "wasi"))]
    pub fn set_task_queue(&mut self, queue: std::sync::Arc<crate::task_queue::TaskQueue>) {
        self.task_queue = Some(queue);
    }

    pub fn set_current_task(&mut self, id: u64, payload: crate::shared_store::SharedVal) {
        self.current_task = Some((id, payload));
    }

    pub fn set_pdo_pool_enabled(&mut self, enabled: bool) {
        self.pdo_pool_enabled = enabled;
    }

    /// Get this VM's state for a loaded module. The returned handle can be
    /// cloned before callback reentry; shutdown invalidates all retained values.
    pub fn extension_state(
        &mut self,
        name: &[u8],
    ) -> Result<std::rc::Rc<crate::extension::RequestState>, crate::extension::StateError> {
        let module = self
            .extensions
            .find(name)
            .ok_or_else(|| {
                crate::extension::StateError::UnknownModule(
                    String::from_utf8_lossy(name).into_owned(),
                )
            })?
            .name;
        let order = self
            .extensions
            .activation_order()
            .position(|entry| entry.name == module)
            .unwrap();
        self.extension_states.get(module, order)
    }

    // ---- lookup -------------------------------------------------------------------------

    /// Find a function by name (case-insensitive), materializing builtins.
    pub fn find_function(&mut self, name: &[u8]) -> Option<FuncRef> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        // most names are already lowercase: look them up without allocating
        let lc;
        let key = if name.iter().any(u8::is_ascii_uppercase) {
            lc = name.to_ascii_lowercase();
            lc.as_slice()
        } else {
            name
        };
        if let Some(f) = self.functions.get(key) {
            return Some(f.clone());
        }
        if let Some(&handler) = self.builtin_fns.get(key) {
            // An internal function entry lives in PHP's persistent heap, so its
            // first call does not show up in memory_get_usage()
            let _persistent = crate::mem::pause();
            let f = crate::builtins::declarations::make_builtin_func(self, key, handler);
            self.functions.insert(ZStr::new(key.to_vec()), f.clone());
            return Some(f);
        }
        if self.shared_store.is_some()
            && let Some(f) = crate::shared_store::make_shared_func(key)
        {
            let _persistent = crate::mem::pause();
            self.functions.insert(ZStr::new(key.to_vec()), f.clone());
            return Some(f);
        }
        #[cfg(not(target_os = "wasi"))]
        if self.http_pool.is_some()
            && let Some(f) = crate::http_pool::make_http_pool_func(key)
        {
            let _persistent = crate::mem::pause();
            self.functions.insert(ZStr::new(key.to_vec()), f.clone());
            return Some(f);
        }
        #[cfg(not(target_os = "wasi"))]
        if self.task_queue.is_some()
            && let Some(f) = crate::task_queue::make_task_func(key)
        {
            let _persistent = crate::mem::pause();
            self.functions.insert(ZStr::new(key.to_vec()), f.clone());
            return Some(f);
        }
        if self.pdo_pool_enabled
            && let Some(f) = crate::pdo_pool::make_pdo_pool_func(key)
        {
            let _persistent = crate::mem::pause();
            self.functions.insert(ZStr::new(key.to_vec()), f.clone());
            return Some(f);
        }
        if let Some(f) = crate::metrics::php_api::make_metrics_func(key) {
            let _persistent = crate::mem::pause();
            self.functions.insert(ZStr::new(key.to_vec()), f.clone());
            return Some(f);
        }
        if let Some(index) = self.symbol_index.clone()
            && let Some(file_id) = index.lookup_function(key)
        {
            self.load_indexed_file(&index, file_id);
            if self.exception.is_some() || self.bailout {
                return None;
            }
            return self.functions.get(key).cloned();
        }
        None
    }

    /// Find a declared class (no autoload).
    pub fn find_class_noload(&mut self, name: &[u8]) -> Option<Rc<ClassEntry>> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        let mut buffer = [0; 128];
        let lc = lowercase_lookup_name(name, &mut buffer);
        if self.linking.contains_key(lc.as_ref()) {
            // `lookup_class_ex` returns NULL for an entry that is not
            // LINKED; only `lookup_class_allow_unlinked` sees it
            return None;
        }
        self.find_linked_class(&lc)
    }

    fn find_linked_class(&mut self, key: &[u8]) -> Option<Rc<ClassEntry>> {
        if let Some(c) = self.classes.get(key) {
            return Some(c.clone());
        }
        crate::builtins::classes::load_builtin_class(self, key)
    }

    /// `lookup_class_ex(..., FETCH_CLASS_ALLOW_UNLINKED |
    /// FETCH_CLASS_NO_AUTOLOAD)`: the signature checker and
    /// `unlinked_instanceof` are the only users. Observing an unlinked or
    /// nearly-linked entry records it in `CG(unlinked_uses)`.
    pub fn find_class_allow_unlinked(&mut self, name: &[u8]) -> Option<Rc<ClassEntry>> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        let lc = name.to_ascii_lowercase();
        if let Some(&id) = self.linking.get(lc.as_slice()) {
            self.unlinked_uses.insert(id);
            return Some(crate::class::class_by_id(id));
        }
        let ce = self.find_class_noload(name)?;
        if self.unresolved_variance.contains(&ce.id) {
            self.unlinked_uses.insert(ce.id);
        }
        Some(ce)
    }

    /// `lookup_class`: declared classes, then autoloaders.
    pub fn find_class(&mut self, name: &[u8]) -> Option<Rc<ClassEntry>> {
        // `lookup_class_ex` finds the entry in the class table but, since
        // this fetch did not ask for an unlinked class, returns NULL right
        // there -- before the autoload section.
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        let mut buffer = [0; 128];
        let key = lowercase_lookup_name(name, &mut buffer);
        if self.linking.contains_key(key.as_ref()) {
            return None;
        }
        if let Some(c) = self.find_linked_class(&key) {
            return Some(c);
        }
        if !crate::vm::classes::valid_class_name(name) {
            return None;
        }
        if let Some(index) = self.symbol_index.clone()
            && let Some(file_id) = index.lookup_class(&key)
        {
            self.load_indexed_file(&index, file_id);
            if self.exception.is_some() || self.bailout {
                return None;
            }
            if let Some(c) = self.classes.get(key.as_ref()) {
                return Some(c.clone());
            }
        }
        if self.autoloaders.is_empty() {
            return None;
        }
        let lc = ZStr::new(key.into_owned());
        // `lookup_class_ex`'s `EG(in_autoload)` guard: a name whose
        // autoloader already runs still reaches the other loaders. When that
        // outer autoload was the one linking a class that failed, the nested
        // fetch reports the failure against the name that was asked for.
        if self.autoloading.contains(&lc) {
            return None;
        }
        self.autoloading.insert(lc.clone());
        // `lookup_class_ex` clears the const-expression location for the
        // duration of the autoload, so errors inside the loader report the
        // loader's file and line
        let saved_loc = self.const_expr_loc.take();
        // `spl_perform_autoload` walks the live list: a loader may register or
        // unregister another one while it runs.
        let mut i = 0;
        let found = loop {
            let Some(l) = self.autoloaders.get(i).cloned() else {
                break None;
            };
            i += 1;
            self.call_autoloader(&l, name);
            if self.exception.is_some() {
                // spl_perform_autoload returns NULL as soon as a loader throws,
                // even if that loader went on to declare the class: the fetch
                // fails with the loader's exception still pending
                self.autoloading.remove(&lc);
                break None;
            }
            if let Some(c) = self.classes.get(&lc) {
                let c = c.clone();
                self.autoloading.remove(&lc);
                break Some(c);
            }
        };
        self.const_expr_loc = saved_loc;
        if found.is_some() || self.exception.is_some() {
            return found;
        }
        self.autoloading.remove(&lc);
        self.classes.get(&lc).cloned()
    }

    /// `spl_perform_autoload`'s `call_known_function`: the registered
    /// handler runs directly, without re-resolving the callable (so a
    /// protected method registered from its own class is called, not
    /// `__call`).
    fn call_autoloader(&mut self, l: &crate::builtins::classobj::Autoloader, name: &[u8]) {
        let mut call = Call::new(l.func.clone());
        call.this = l.this.clone();
        call.called_scope = l.called_scope.clone();
        call.closure = l.closure.clone();
        call.magic_name = l.magic_name.clone();
        let _ = self.invoke_call(call, vec![Zval::Str(ZStr::from_slice(name))]);
    }

    /// Look up a constant entry by canonical key across request-local and shared
    /// builtin constant tables (`self.constants` takes precedence for `SID` etc.).
    #[inline]
    pub fn get_constant_entry(&self, key: &[u8]) -> Option<&Constant> {
        self.constants
            .get(key)
            .or_else(|| self.builtin_constants.map.get(key))
    }

    /// `deprecated_constant` at the current location.
    pub fn deprecated_constant(&mut self, name: &[u8]) {
        let entry = self
            .get_constant_entry(name)
            .or_else(|| {
                name.iter().rposition(|&c| c == b'\\').and_then(|p| {
                    let mut k = name[..p].to_ascii_lowercase();
                    k.extend_from_slice(&name[p..]);
                    self.get_constant_entry(k.as_slice())
                })
            })
            .cloned();
        // the message may read this very constant: PHP builds the suffix once,
        // so a re-entrant report of the same constant is skipped
        let id = ZStr::from_slice(name);
        if self.deprecating.contains(&id) {
            return;
        }
        let marker = ZStr::from_slice(id.as_bytes());
        self.deprecating.push(marker);
        let suffix: Option<(String, String, bool)> = match &entry {
            // Look up deprecation metadata for eagerly registered internal constants.
            Some(c) => match crate::vm::classes::deprecation_suffix(self, &c.attrs, None) {
                Some((since, message)) => Some((since, message, !c.internal)),
                // The registration metadata supplies any attribute absent from the entry.
                None => crate::builtins::declarations::deprecated_const(name)
                    .map(|(since, message)| (since.to_string(), message.to_string(), false)),
            },
            None => crate::builtins::declarations::deprecated_const(name)
                .map(|(since, message)| (since.to_string(), message.to_string(), false)),
        };
        self.deprecating.pop();
        // the Deprecated constructor threw while the suffix was built
        if self.exception.is_some() {
            return;
        }
        let Some((since, message, user)) = suffix else {
            return;
        };
        let mut msg = b"Constant ".to_vec();
        msg.extend_from_slice(name);
        msg.extend_from_slice(b" is deprecated");
        if !since.is_empty() {
            msg.extend_from_slice(b" since ");
            msg.extend_from_slice(since.as_bytes());
        }
        if !message.is_empty() {
            msg.extend_from_slice(b", ");
            msg.extend_from_slice(message.as_bytes());
        }
        let (file, line) = self.current_location();
        let level = if user {
            crate::vm::errors::E::USER_DEPRECATED
        } else {
            crate::vm::errors::E::DEPRECATED
        };
        self.error_at_bytes(level, &msg, file, line);
    }

    /// The constant table entry for `name`, without triggering a lazy
    /// registration (compile-time substitution only sees defined constants).
    fn find_constant_entry(&self, name: &[u8]) -> Option<&Constant> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        if let Some(c) = self.get_constant_entry(name) {
            return Some(c);
        }
        let p = name.iter().rposition(|&c| c == b'\\')?;
        let mut k = name[..p].to_ascii_lowercase();
        k.extend_from_slice(&name[p..]);
        self.get_constant_entry(k.as_slice())
    }

    pub fn lookup_constant(&mut self, name: &[u8], silent: bool) -> Option<Zval> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        if let Some(c) = self.get_constant_entry(name) {
            let v = c.value.clone();
            if !silent && !self.const_eval_silent {
                self.deprecated_constant(name);
            }
            return Some(v);
        }
        // namespaced constants: namespace part is case-insensitive
        if let Some(p) = name.iter().rposition(|&c| c == b'\\') {
            let mut k = name[..p].to_ascii_lowercase();
            k.extend_from_slice(&name[p..]);
            if let Some(c) = self.get_constant_entry(k.as_slice()) {
                let v = c.value.clone();
                if !silent && !self.const_eval_silent {
                    self.deprecated_constant(&k);
                }
                return Some(v);
            }
        }
        if let Some(v) = crate::builtins::constants::lazy_constant(self, name) {
            return Some(v);
        }
        if let Some(index) = self.symbol_index.clone() {
            let mut buf = [0u8; 128];
            let canon = crate::symbol_index::canonicalize_const_key(name, &mut buf);
            if let Some(file_id) = index.lookup_constant(&canon) {
                self.load_indexed_file(&index, file_id);
                if self.exception.is_some() || self.bailout {
                    return None;
                }
                if let Some(c) = self.get_constant_entry(canon.as_ref()) {
                    let v = c.value.clone();
                    if !silent && !self.const_eval_silent {
                        self.deprecated_constant(&canon);
                    }
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn define_constant(&mut self, name: ZStr, value: Zval, internal: bool) -> bool {
        self.define_constant_ex(name, value, internal, Vec::new())
    }

    /// `register_constant`: the namespace part of the key is lowercased,
    /// the constant's own name keeps its case.
    pub fn define_constant_ex(
        &mut self,
        name: ZStr,
        value: Zval,
        internal: bool,
        attrs: Vec<crate::func::AttrDecl>,
    ) -> bool {
        let key = match name.iter().rposition(|&c| c == b'\\') {
            Some(p) => {
                let mut k = name[..p].to_ascii_lowercase();
                k.extend_from_slice(&name[p..]);
                ZStr::new(k)
            }
            None => name.clone(),
        };
        if self.constants.contains_key(&key) || self.builtin_constants.map.contains_key(&key) {
            return false;
        }
        let filename = (!internal).then(|| self.current_location().0);
        // STDIN/STDOUT/STDERR already occupy their original registration slot in
        // `builtin_constants.order` when hydrated from a startup template.
        let in_template_order = self.builtin_constants.has_stdio
            && matches!(key.as_bytes(), b"STDIN" | b"STDOUT" | b"STDERR");
        if !in_template_order {
            self.constant_order.push(key.clone());
        }
        self.constants.insert(
            key,
            Constant {
                value,
                internal,
                name,
                filename,
                attrs,
            },
        );
        true
    }

    // ---- frames / variables ------------------------------------------------------------

    #[inline]
    pub fn frame(&self) -> &Frame {
        self.frames.last().unwrap()
    }
    #[inline]
    pub fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    /// Publish a resolved JIT INIT using the same lazy call buffer as
    /// interpreted calls. Set the resume IP before growing either buffer.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn push_resolved_call(&mut self, fi: usize, ip: usize, init: impl FnOnce() -> Call) {
        let state: &mut VmState = self;
        let frame = &mut state.frames[fi];
        frame.ip = ip as u32 + 1;
        frame
            .calls
            .push_pooled_with(&mut state.frame_pool.calls, init);
    }

    /// The prefix guard also checks pending interrupts. Use the combined
    /// VM guard when a compiled initializer omits the constructor frame.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn can_inline_initializer(&self) -> bool {
        self.can_omit_direct_call()
    }

    /// Compiled RETURN supplies the live slot prefix. Keep retirement off
    /// the native dispatch stack, including cleanup after a side exit.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(never)]
    pub(crate) fn retire_compiled_frame(&mut self, fi: usize, used: usize) {
        self.pop_or_recycle_frame_used(fi, used);
    }

    /// The innermost frame running user code.
    pub fn user_frame_idx(&self) -> Option<usize> {
        self.frames.iter().rposition(|f| f.is_user())
    }

    /// `php_output_lock_error(op)`: any buffer operation from inside an
    /// output handler is fatal (main/output.c:768).
    pub fn ob_lock_error(&mut self, fname: &str) -> bool {
        if !self.ob_running {
            return false;
        }
        // php_output_deactivate() drops every buffer, clears OG(running) and
        // OG(ACTIVATED), so the handler's own output goes straight out and a
        // later ob_start() cannot create a buffer any more
        // Clear the lock before freeing. `php_output_deactivate` drops
        // OG(running) first (main/output.c:185), so a destructor that calls
        // back into output throws "Unable to start output handler" instead of
        // taking this path again (gh20906).
        self.ob_running = false;
        self.output_activated = false;
        self.ob.clear();
        // The handler frame holds the callback PHP only borrows. Dropping it
        // frees captured variables (gh20906) and an invokable object's last
        // reference (gh20352). `$this` stays so the fatal's trace still prints
        // `->`. Destructors are only queued by Drop, and the fatal below sets
        // bailout, so they have to run now.
        if let Some(idx) = self.ob_handler_frame {
            let closure = self.frames.get_mut(idx).and_then(|f| f.closure.take());
            drop(closure);
            let this = self.frames.get(idx).and_then(|f| f.this.clone());
            if let Some(o) = &this
                && o.refcount() <= 3
                && o.flags() & crate::object::oflags::DESTRUCTOR_CALLED == 0
                && o.ce().magic.dtor.is_some()
            {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                self.call_destructor_now(o);
            }
            if !self.bailout {
                self.run_dtors();
            }
        }
        self.fatal_at(
            &format!("{fname}(): Cannot use output buffering in output buffering display handlers"),
            self.current_location().0,
            self.current_location().1,
        );
        true
    }

    /// Whether a boolean ini directive is on. The map is sparse, so an unset
    /// directive falls back to its registered default.
    pub fn ini_on(&self, name: &[u8]) -> bool {
        let v = match self.ini.get(name) {
            Some(v) => v.as_bytes(),
            None => match crate::builtins::errfuncs::ini_default(name) {
                Some(d) => d.as_bytes(),
                None => return false,
            },
        };
        !matches!(v, b"" | b"0" | b"off" | b"Off" | b"false" | b"no" | b"none")
    }

    /// The innermost user frame's file and line (`get_executed_filename`).
    /// After the main script returned its frame is still on the stack but PHP
    /// cleared `EG(current_execute_data)`, so the walk finds nothing and
    /// reports "[no active file]" (execute_API.c:660).
    pub fn executed_location(&self) -> (ZStr, u32) {
        let idx = self
            .frames
            .iter()
            .rposition(|f| f.is_user() && !(self.main_finished && f.flags & fflags::MAIN != 0));
        match idx {
            Some(i) => {
                let f = &self.frames[i];
                (f.oa.as_ref().unwrap().filename.clone(), f.line())
            }
            None if self.main_finished => (ZStr::from("[no active file]"), 0),
            None => (self.main_file.clone(), 0),
        }
    }

    /// `EX(opline)` for the op about to run: the VM's interrupt check fires
    /// after a handler and before that op executes (`interrupt_helper`
    /// saves the upcoming opline), so a timeout reports its line.
    pub fn next_location(&self) -> (ZStr, u32) {
        let idx = self
            .frames
            .iter()
            .rposition(|f| f.is_user() && !(self.main_finished && f.flags & fflags::MAIN != 0));
        match idx {
            Some(i) => {
                let f = &self.frames[i];
                let oa = f.oa.as_ref().unwrap();
                let line = oa
                    .ops
                    .get(f.ip as usize)
                    .map_or_else(|| f.line(), |o| o.line);
                (oa.filename.clone(), line)
            }
            None => self.executed_location(),
        }
    }

    /// Current file and line, honoring `EG(filename_override)` /
    /// `EG(lineno_override)` while a constant expression is evaluated.
    pub fn current_location(&self) -> (ZStr, u32) {
        match &self.const_expr_loc {
            Some((f, l)) => (f.clone(), *l),
            None => self.executed_location(),
        }
    }

    /// `$this` of the calling user code (for builtins that are methods, the
    /// internal frame's this).
    pub fn this(&self) -> Option<ZObj> {
        self.frames.last().and_then(|f| f.this.clone())
    }

    /// `get_this_object` (execute_API.c:1329): skip internal
    /// functions without a class scope; anything else ends the search.
    pub fn this_object(&self) -> Option<ZObj> {
        for f in self.frames.iter().rev() {
            if let Some(o) = &f.this {
                return Some(o.clone());
            }
            if f.is_user() || f.scope.is_some() {
                return None;
            }
        }
        None
    }

    /// The frame of the calling user code when inside a builtin.
    pub fn caller_frame_idx(&self) -> usize {
        match self.caller_frame() {
            Some(fi) => fi,
            None => self.frames.len() - 1,
        }
    }

    /// `EX(prev_execute_data)`, skipping internal frames with no counterpart
    /// in a PHP backtrace. `None` once the main script returned, when PHP has
    /// cleared `EG(current_execute_data)`.
    pub fn caller_frame(&self) -> Option<usize> {
        let n = self.frames.len();
        if n >= 2 && !self.frames[n - 1].is_user() {
            let f = &self.frames[n - 2];
            if !(self.main_finished && f.flags & fflags::MAIN != 0) {
                return Some(n - 2);
            }
            return None;
        }
        Some(n - 1)
    }

    /// `EX(prev_execute_data) && (CALL_INFO(ex) & CALL_CODE)`:
    /// whether the caller is a non-function frame: the main script, an
    /// include/eval body or a closure's top level.
    pub fn caller_is_code_frame(&self, fi: usize) -> bool {
        let f = &self.frames[fi];
        f.flags & fflags::MAIN != 0 || f.func.name.is_empty()
    }

    /// Where a name lives for frame `fi`: the owning frame and its CV slot, or
    /// `None` for the frame's dynamic symbol table. An include/eval shares the
    /// caller's symbol table (execute.c:4513), so a name that is not one
    /// of its own CVs resolves against the includer.
    fn var_owner(&self, fi: usize, name: &[u8]) -> (usize, Option<u32>) {
        let mut i = fi;
        loop {
            let f = &self.frames[i];
            if let Some(oa) = &f.oa
                && let Some(s) = oa.var_index(name)
            {
                return (i, Some(s));
            }
            if f.flags & fflags::SHARED_SYMBOLS == 0 || i == 0 {
                return (i, None);
            }
            i -= 1;
        }
    }

    /// Look up a variable of frame `fi` by name (no creation).
    pub fn var_get(&self, fi: usize, name: &[u8]) -> Option<Zval> {
        self.var_read(fi, name, Zval::clone)
    }

    fn var_read<R>(&self, fi: usize, name: &[u8], read: impl FnOnce(&Zval) -> R) -> Option<R> {
        let (fi, slot) = self.var_owner(fi, name);
        let f = &self.frames[fi];
        if let Some(i) = slot {
            let v = &f.slots[i as usize];
            return (!v.is_undef()).then(|| read(v));
        }
        f.sym().and_then(|s| s.query_str(name, read))
    }

    /// A short variable update, creating the symbol if needed. The closure
    /// returns displaced ownership; cleanup and PHP calls belong afterwards.
    pub fn var_update<R>(
        &mut self,
        fi: usize,
        name: &[u8],
        update: impl FnOnce(&mut Zval) -> R,
    ) -> R {
        let (fi, slot) = self.var_owner(fi, name);
        let f = &mut self.frames[fi];
        if let Some(i) = slot {
            return update(&mut f.slots[i as usize]);
        }
        let sym = f
            .cold_mut()
            .sym
            .get_or_insert_with(|| BoxArray::new(ZArray::new()));
        let k = crate::array::Key::Str(ZStr::from_slice(name));
        let (p, _) = sym.lookup_or_insert(k, Zval::Undef);
        sym.update_at(p, update)
    }

    pub fn var_replace(&mut self, fi: usize, name: &[u8], value: Zval) -> Zval {
        let mut pending = Some(value);
        self.var_update(fi, name, |slot| {
            std::mem::replace(slot, pending.take().unwrap())
        })
    }

    pub fn var_unset(&mut self, fi: usize, name: &[u8]) {
        let (fi, slot) = self.var_owner(fi, name);
        let f = &mut self.frames[fi];
        if let Some(i) = slot {
            f.slots[i as usize] = Zval::Undef;
            return;
        }
        if let Some(s) = f.sym_mut() {
            s.remove(&crate::array::Key::Str(ZStr::from_slice(name)));
        }
    }

    /// The symbol table of frame `fi` as an array (get_defined_vars,
    /// $GLOBALS): name => value (references preserved).
    pub fn frame_symbols(&self, fi: usize) -> ZArray {
        let f = &self.frames[fi];
        // an include/eval shares the includer's symbol table: its names come
        // first, then the included file's own CVs
        let mut a = if f.flags & fflags::SHARED_SYMBOLS != 0 && fi > 0 {
            self.frame_symbols(fi - 1)
        } else {
            ZArray::new()
        };
        // PHP's main symbol table is one hash: CVs and dynamic names share
        // its insertion order, so sort the merged entries by slot position
        // (CVs first, then `sym`) is what the frames do here.
        let (early, late) = match f.cold.as_deref() {
            Some(c) => match &c.sym {
                Some(s) => s.split_at_bucket(c.sym_before_cvs),
                None => (Vec::new(), Vec::new()),
            },
            None => (Vec::new(), Vec::new()),
        };
        let mut seen = Vec::new();
        for (k, v) in early {
            if !v.is_undef() {
                seen.push(k.clone());
                a.set(k, v);
            }
        }
        if let Some(oa) = &f.oa {
            for (i, n) in oa.vars.iter().enumerate() {
                let v = &f.slots[i];
                if v.is_undef() {
                    continue;
                }
                let k = crate::array::Key::Str(n.clone());
                if seen.iter().any(|s| s == &k) {
                    continue;
                }
                a.set(k, v.clone());
            }
        }
        for (k, v) in late {
            if !v.is_undef() && !a.contains_key(&k) {
                a.set(k, v);
            }
        }
        a
    }

    /// Make variable `name` of frame `fi` a reference and return it.
    pub fn var_ref(&mut self, fi: usize, name: &[u8]) -> ZRef {
        self.var_update(fi, name, make_ref)
    }

    // ---- running ---------------------------------------------------------------------------

    /// Execute frames until the stack drops back to `base`.
    pub fn run_until(&mut self, base: usize) {
        self.execute(base);
    }

    /// Compile and run the main script.
    pub fn run_main(&mut self, path: &str) -> i32 {
        self.run_main_path(std::path::Path::new(path))
    }

    /// Compile and run a main script at an OS path.
    pub fn run_main_path(&mut self, path: &std::path::Path) -> i32 {
        self.run_script_in_request(path, false);
        self.shutdown();
        self.exit_status
    }

    /// Execute a mounted `.prx` self-contained bundle (AOT entrypoint + embedded
    /// symbol index + `prx://` virtual assets) with full request startup and shutdown.
    pub fn run_bundle(&mut self, bundle: &std::sync::Arc<crate::bundle::PrxBundle>) -> i32 {
        #[cfg(feature = "ext-libxml")]
        let _vm_guard = crate::builtins::xmlrw::VmGuard::enter(self);

        self.prx_bundle = Some(bundle.clone());
        if let Some(policy) = bundle.sandbox_policy() {
            self.set_sandbox(policy.clone());
        }
        if let Some(index) = bundle.symbol_index() {
            self.set_symbol_index(index.clone());
        }
        let entry_path = bundle.entry_virtual_path();
        let entry_z = ZStr::from_slice(&entry_path);
        self.main_file = entry_z.clone();
        if !self.start_request() {
            self.shutdown();
            return self.exit_status;
        }
        self.included.insert(entry_z.clone());
        self.included_order.push(entry_z);

        let startup_usage = crate::mem::snapshot_usage();
        let short_tags = self.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
            !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
        });

        let aot_cf = bundle
            .load_or_decode_entry()
            .filter(|entry| entry.short_tags() == short_tags)
            .and_then(|entry| {
                let env = Env { vm: self };
                let allocations = crate::mem::infallible();
                let cf = entry.instantiate_for(&env);
                drop(allocations);
                cf
            });

        let main_oa = if let Some(cf) = aot_cf {
            self.memory_overflow();
            if !self.frames.is_empty() {
                self.create_jit_globals();
            }
            let mut ok = true;
            for f in cf.functions {
                self.declare_function(f);
                if self.bailout {
                    ok = false;
                    break;
                }
            }
            if ok {
                for c in cf.classes {
                    self.declare_class(&c, true);
                    if self.bailout || self.exception.is_some() {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                if let Some(off) = cf.main.halt_offset {
                    let state = &mut **self;
                    state.halt_offsets.insert(state.main_file.clone(), off);
                }
                Some(cf.main)
            } else {
                None
            }
        } else {
            self.compile_source(bundle.entry_source(), &entry_path, false)
        };

        match main_oa {
            Some(oa) => {
                let carried = self.frame_symbols(0);
                self.frames.clear();
                self.frames.push(Frame::main(oa));
                self.main_finished = false;
                self.attach_symbols(carried);
                self.create_jit_globals();
                self.mark_sym_watermark();
                crate::mem::calibrate_preserving(startup_usage);
                if !self.index_eager_done
                    && self.exception.is_none()
                    && !self.bailout
                    && !self.exiting
                {
                    self.index_eager_done = true;
                    if let Some(index) = self.symbol_index.clone() {
                        for file_id in index.eager_files() {
                            self.load_indexed_file(&index, file_id);
                            if self.exception.is_some() || self.bailout || self.exiting {
                                break;
                            }
                        }
                    }
                }
                if self.exception.is_none() && !self.bailout && !self.exiting {
                    self.execute(0);
                    if !self.direct_mode {
                        self.handle_delayed_oom();
                    }
                    self.main_finished = true;
                    if self.exception.is_some() && !self.exiting {
                        self.uncaught_exception();
                    }
                }
            }
            None if self.exception.is_some() && !self.bailout => {
                self.uncaught_exception_with(E::PARSE);
            }
            None => {}
        }

        self.shutdown();
        self.exit_status
    }

    /// `php -r`: `eval_string_ex(exec_direct, NULL, "Command line code", 1)`
    /// (sapi/cli/php_cli.c:990). The code is scanned as if it followed an open
    /// tag, so a leading `<?php` is a syntax error and `?>` still works.
    pub fn run_direct(&mut self, code: &str) -> i32 {
        self.run_direct_bytes(code.as_bytes())
    }

    /// Execute command-line PHP source, preserving the supplied bytes.
    pub fn run_direct_bytes(&mut self, code: &[u8]) -> i32 {
        let mut src = b"<?php ".to_vec();
        src.extend_from_slice(code);
        self.direct_mode = true;
        self.execute_source(&src, b"Command line code", false, true);
        self.shutdown();
        self.exit_status
    }

    pub fn run_stdin_source(&mut self, source: &[u8]) -> i32 {
        self.script_filename = Some(ZStr::empty());
        self.execute_source(source, b"Standard input code", false, true);
        self.shutdown();
        self.exit_status
    }

    /// The cli-server's router script: a returned `false` declines the request
    /// (`php_cli_server_dispatch_router`). The request stays open: the caller
    /// runs the target script next and calls `shutdown` once at the end.
    pub fn run_router_main(&mut self, path: &str) -> bool {
        let v = self.run_script_in_request(std::path::Path::new(path), true);
        matches!(v, Some(Zval::Bool(false)))
    }

    /// The cli-server's target script, executed in the router's request.
    pub fn run_main_in_request(&mut self, path: &str) -> i32 {
        self.run_script_in_request(std::path::Path::new(path), false);
        self.exit_status
    }

    /// Execute a PHP script file for a background task and capture its `return` value.
    pub fn run_task_script(&mut self, path: &str) -> Option<Zval> {
        self.run_script_in_request(std::path::Path::new(path), true)
    }

    /// Initialize one request before compiling or executing PHP. A temporary
    /// global frame lets startup hooks access globals without a user script.
    /// Repeated calls preserve the request, including router/target execution.
    /// Failure reports the startup error and leaves cleanup to `shutdown`.
    pub fn start_request(&mut self) -> bool {
        #[cfg(feature = "ext-libxml")]
        let _vm_guard = crate::builtins::xmlrw::VmGuard::enter(self);
        let first = self.extension_lifecycle.needs_startup();
        if first {
            if self.frames.is_empty() {
                let mut frame =
                    Frame::with_slots_and_scope(self.dummy_func(), None, ValueBuffer::new(), None);
                frame.flags = fflags::MAIN | fflags::NESTED;
                self.frames.push(frame);
            }
            // `.user.ini` is applied before the post reader (gh8157):
            // `post_max_size` has to be the per-dir value when the body is
            // accepted or rejected.
            if self.sapi_name == "fpm-fcgi" {
                self.load_user_ini();
            }
            self.init_superglobals();
            self.create_jit_globals();
            self.mark_sym_watermark();
            crate::object::warm_store();
            crate::mem::calibrate();
            self.output_activated = true;
            self.start_timeout();
        }
        if let Err(error) = self.extensions.clone().request_start(self) {
            if self.exception.is_none() && !self.bailout && !self.exiting {
                self.throw_error("Error", error.to_string());
            }
            if self.exception.is_some() && !self.exiting {
                self.uncaught_exception();
            }
            return false;
        }
        if first {
            #[cfg(feature = "ext-zlib")]
            self.start_zlib_output();
            self.start_output_handler();
            self.start_output_buffering();
            #[cfg(feature = "ext-tidy")]
            if self.ext.tidy_clean_output
                && !self
                    .ob
                    .iter()
                    .any(|buffer| buffer.name.as_bytes() == b"ob_tidyhandler")
            {
                crate::builtins::tidy::start_output(self, 112);
            }
        }
        self.exception.is_none() && !self.bailout && !self.exiting
    }

    /// `php_cgi_ini_activate_user_config` (fpm_main.c:730): load the user
    /// `.user.ini` files for the current script's directory tree, from the
    /// script's directory up to DOCUMENT_ROOT. Each file applies
    /// PHP_INI_PERDIR (`php_value`) directives only.
    fn load_user_ini(&mut self) {
        let filename = self
            .ini
            .get(b"user_ini.filename".as_slice())
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .unwrap_or_else(|| ".user.ini".to_string());
        if filename.is_empty() {
            return;
        }
        // the script the request will run (main_file) and DOCUMENT_ROOT
        let script = String::from_utf8_lossy(&self.main_file).into_owned();
        let doc_root = self
            .server_request
            .as_ref()
            .and_then(|r| r.server.iter().find(|(k, _)| k == b"DOCUMENT_ROOT"))
            .map(|(_, v)| String::from_utf8_lossy(v).into_owned());
        let script_dir = std::path::Path::new(&script)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        // Walk the script directory up to (and including) DOCUMENT_ROOT; the
        // reference applies root-to-leaf, but the observable result here is a
        // single `.user.ini` next to the test's script.
        let mut dirs: Vec<String> = Vec::new();
        let mut dir = script_dir.clone();
        loop {
            dirs.push(dir.clone());
            if let Some(root) = &doc_root
                && dir == *root
            {
                break;
            }
            let Some(parent) = std::path::Path::new(&dir).parent() else {
                break;
            };
            let parent = parent.to_string_lossy().into_owned();
            if parent == dir {
                break;
            }
            dir = parent;
        }
        // root-to-leaf order
        dirs.reverse();
        for dir in dirs {
            let path = format!("{dir}/{filename}");
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if let Some(entries) = crate::builtins::ini::parse(self, &bytes, false, 0, Some(&path))
            {
                for (key, value) in entries.iter() {
                    if let (crate::array::Key::Str(k), Zval::Str(v)) = (&*key, &*value) {
                        // php_parse_user_ini_file: PHP_INI_PERDIR only; a
                        // php_admin_value (SYSTEM) entry has already locked it.
                        let name = k.to_string_lossy();
                        let value = v.to_string_lossy();
                        if crate::builtins::session::is_perdir(name.as_bytes()) {
                            continue;
                        }
                        // `php_ini_activate_config(..., PHP_INI_PERDIR, HTACCESS)`
                        // can change PERDIR directives such as `post_max_size`,
                        // which `ini_set` (PHP_INI_USER only) refuses.
                        let mut a = crate::args::Arguments::from([
                            Zval::from(name.as_str()),
                            Zval::from(value.as_str()),
                        ]);
                        let set = crate::builtins::errfuncs::ini_set_impl(self, &mut a, false);
                        if matches!(set, Zval::Bool(false)) {
                            let key = crate::zval::ZStr::from(name.to_ascii_lowercase());
                            if !self.ini_system.contains(key.as_bytes())
                                && self.ini.contains_key(&key)
                            {
                                self.ini
                                    .insert(key, crate::zval::ZStr::from(value.as_str()));
                            }
                        }
                    }
                }
            }
        }
    }

    /// `php_lint_script`: parse and compile `path` without running it, so
    /// compile-time checks (not just the parser's) reject the file like
    /// `php -l`. Returns the exit status: 0 or 255.
    pub fn lint_file(&mut self, path: &str) -> i32 {
        let src = match std::fs::read(path) {
            Ok(s) => s,
            Err(_) => {
                self.stderr_write(format!("Could not open input file: {path}\n").as_bytes());
                self.exit_status = 1;
                return self.exit_status;
            }
        };
        let abs = std::fs::canonicalize(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string());
        self.lint_source(&src, abs.as_bytes())
    }

    /// `php_lint_script` over an in-memory source (`-l` from stdin).
    pub fn lint_source(&mut self, src: &[u8], filename: &[u8]) -> i32 {
        // `compile_file` reports a compile error through error_cb;
        // a parse error arrives as a ParseError the lint path reports with
        // `exception_error(EG(exception), E_ERROR)` (main.c:2838)
        self.main_file = ZStr::from_slice(filename);
        self.main_finished = false;
        if !self.start_request() {
            return self.exit_status;
        }
        let _ = self.compile_source(src, filename, false);
        if self.exception.is_some() && !self.bailout {
            self.uncaught_exception_with(E::PARSE);
        }
        self.exit_status
    }

    /// Refresh request superglobals (`$_SERVER`, `$_GET`, `$_POST`, `$_COOKIE`,
    /// `$_REQUEST`) for the next request handled inside a persistent worker loop.
    pub fn refresh_request_superglobals(&mut self, server: ServerRequest) {
        let mut s = true;
        let mut g = true;
        let mut p = true;
        let mut c = true;
        if let Some(order) = self.ini.get(b"variables_order".as_slice()) {
            let b = order.as_bytes();
            s = b.iter().any(|x| x.eq_ignore_ascii_case(&b'S'));
            g = b.iter().any(|x| x.eq_ignore_ascii_case(&b'G'));
            p = b.iter().any(|x| x.eq_ignore_ascii_case(&b'P'));
            c = b.iter().any(|x| x.eq_ignore_ascii_case(&b'C'));
        }
        self.init_request_superglobals(s, g, p, c, &server);
        self.server_request = Some(server);
    }

    fn run_script_in_request(&mut self, path: &std::path::Path, want_retval: bool) -> Option<Zval> {
        use crate::platform::OsStrExt;

        let absolute = std::fs::canonicalize(path).ok();
        let filename = absolute.as_deref().unwrap_or(path).as_os_str().as_bytes();
        let src = match std::fs::read(path) {
            Ok(s) => s,
            Err(_) => {
                let mut message = b"Could not open input file: ".to_vec();
                message.extend_from_slice(path.as_os_str().as_bytes());
                message.push(b'\n');
                self.stderr_write(&message);
                // php_execute_script fails, so the CLI exits 1
                self.exit_status = 1;
                return None;
            }
        };
        crate::builtins::fs::cache_main_script(self, path.as_os_str().as_bytes(), filename);
        self.execute_source(&src, filename, want_retval, false)
    }

    /// `direct` is `php -r`'s eval body: not a file, so it is absent from
    /// `get_included_files()` and keeps its shebang-less source verbatim.
    fn execute_source(
        &mut self,
        src: &[u8],
        filename: &[u8],
        want_retval: bool,
        direct: bool,
    ) -> Option<Zval> {
        // libxml I/O callbacks (XMLWriter's stream output) need the VM while a
        // native object is freed mid-script, when no builtin guard is active.
        #[cfg(feature = "ext-libxml")]
        let _vm_guard = crate::builtins::xmlrw::VmGuard::enter(self);
        self.main_file = ZStr::from_slice(filename);
        if !self.start_request() {
            return None;
        }
        if !direct {
            self.included.insert(ZStr::from_slice(filename));
            self.included_order.push(ZStr::from_slice(filename));
        }
        // php_execute_script_ex runs the INI files in the same request as the
        // primary script. CLI -r instead evaluates code directly.
        let (prepend, append) = if self.direct_mode {
            (None, None)
        } else {
            (
                self.ini_script(b"auto_prepend_file"),
                self.ini_script(b"auto_append_file"),
            )
        };
        // Initialize OPcache (INI validation, blacklist, file cache, restart).
        crate::builtins::opcache::startup(self);
        if self.bailout || self.exiting {
            return None;
        }
        // `opcache.preload` compiles/executes a file at engine startup before
        // the main script is compiled or executed.
        let preload = self.ini_script(b"opcache.preload");
        if !self.preload_done {
            self.preload_done = true;
            if let Some(p) = &preload {
                crate::builtins::opcache::run_preload(self, p);
                if self.bailout || self.exiting {
                    return None;
                }
            }
        }
        let startup_usage = crate::mem::snapshot_usage();
        let mut ret = None;
        let embedded_stub = if direct {
            None
        } else {
            crate::builtins::phar::stream::embedded_stub(self, filename, src)
        };
        let source = embedded_stub.as_deref().unwrap_or(src);
        match self.compile_source(source, filename, direct) {
            Some(oa) => {
                // Preserve the startup/router global table while replacing its
                // frame with the compiled script's CV layout.
                let carried = self.frame_symbols(0);
                self.frames.clear();
                self.frames.push(Frame::main(oa.clone()));
                self.main_finished = false;
                self.attach_symbols(carried);
                self.create_jit_globals();
                self.mark_sym_watermark();
                // Exclude compiler/frame bookkeeping without erasing PHP data
                // allocated by RINIT or by the preceding router script.
                crate::mem::calibrate_preserving(startup_usage);
                if let Some(p) = &prepend {
                    self.run_ini_script(p);
                }
                if !self.index_eager_done
                    && self.exception.is_none()
                    && !self.bailout
                    && !self.exiting
                {
                    self.index_eager_done = true;
                    if let Some(index) = self.symbol_index.clone() {
                        for file_id in index.eager_files() {
                            self.load_indexed_file(&index, file_id);
                            if self.exception.is_some() || self.bailout || self.exiting {
                                break;
                            }
                        }
                    }
                }
                if self.exception.is_none() && !self.bailout && !self.exiting {
                    self.execute(0);
                    // execute_script (files) reports an OOM left pending
                    // by the script; eval_string (`php -r`) does not
                    if !self.direct_mode {
                        self.handle_delayed_oom();
                    }
                    // execute has returned: EG(current_execute_data) is
                    // NULL, so post-main calls have no caller script frame
                    self.main_finished = true;
                    if self.exception.is_some() && !self.exiting {
                        self.uncaught_exception();
                    }
                    if want_retval {
                        ret = Some(std::mem::take(&mut self.nested_ret));
                    }
                }
                // the append file runs only when the primary one succeeded
                if self.exception.is_none()
                    && !self.bailout
                    && !self.exiting
                    && let Some(a) = &append
                {
                    self.run_ini_script(a);
                }
            }
            // the main script failed to compile: `php_execute_script_ex`
            // reports the ParseError without running a user exception handler
            None if self.exception.is_some() && !self.bailout => {
                self.uncaught_exception_with(E::PARSE);
            }
            None => {}
        }
        ret
    }

    /// The `auto_prepend_file`/`auto_append_file` value, resolved like
    /// `php_execute_script_ex`'s `stream_init_filename`: an empty string
    /// means "none", anything else is a path or a wrapper URL.
    fn ini_script(&self, name: &[u8]) -> Option<Vec<u8>> {
        match self.ini.get(name) {
            Some(v) if !v.as_bytes().is_empty() => Some(v.as_bytes().to_vec()),
            _ => None,
        }
    }

    /// Run one of those ini scripts, in the request that is already open.
    /// `execute_script` resolves the path, so include_path applies and a
    /// missing file is a fatal "Failed opening ... for inclusion".
    fn run_ini_script(&mut self, path: &[u8]) {
        let resolved = self.resolve_include_path(0, path);
        let Some(p) = resolved else {
            if crate::builtins::fs::open_basedir_detail(self, path).is_some() {
                self.startup_basedir_fail(path, path);
                return;
            }
            let shown = String::from_utf8_lossy(path);
            self.error(
                E::ERROR,
                format!(
                    "Failed opening '{shown}' for inclusion (include_path='{}')",
                    self.include_path_str()
                ),
            );
            return;
        };
        use crate::platform::OsStrExt;
        let resolved_bytes = p.as_os_str().as_bytes().to_vec();
        if crate::builtins::fs::open_basedir_detail(self, &resolved_bytes).is_some() {
            self.startup_basedir_fail(path, &resolved_bytes);
            return;
        }
        let Ok(src) = std::fs::read(&p) else {
            let shown = String::from_utf8_lossy(path);
            self.error(
                E::ERROR,
                format!(
                    "Failed opening '{shown}' for inclusion (include_path='{}')",
                    self.include_path_str()
                ),
            );
            return;
        };
        let canon = std::fs::canonicalize(&p).unwrap_or(p.clone());
        let fname = ZStr::from_slice(canon.as_os_str().as_bytes());
        self.included.insert(fname.clone());
        self.included_order.push(fname.clone());
        let _ = self.exec_include(0, &src, &fname, false);
    }

    /// auto_prepend/append open before any user frame is active, so both
    /// warnings and the fatal are reported from `Unknown` on line 0.
    fn startup_basedir_fail(&mut self, original: &[u8], checked: &[u8]) {
        let unknown = ZStr::empty();
        if let Some(detail) = crate::builtins::fs::open_basedir_detail(self, checked) {
            self.error_at(
                E::WARNING,
                &format!("Unknown: {detail}"),
                unknown.clone(),
                0,
            );
        }
        self.error_at(
            E::WARNING,
            "Unknown: Failed to open stream: Operation not permitted",
            unknown.clone(),
            0,
        );
        let mut msg = b"Failed opening required '".to_vec();
        msg.extend_from_slice(original);
        msg.extend_from_slice(b"' (include_path='");
        msg.extend_from_slice(&self.include_path);
        msg.extend_from_slice(b"')");
        self.error_at_bytes(E::ERROR, &msg, unknown, 0);
    }

    fn include_path_str(&self) -> String {
        String::from_utf8_lossy(&self.include_path).into_owned()
    }

    #[cfg(feature = "ext-parallel")]
    pub(crate) fn parallel_bootstrap_file(&mut self, path: &[u8]) -> bool {
        use crate::platform::OsStrExt;

        let Some(path) = self.resolve_include_path(0, path) else {
            self.error_at(
                E::WARNING,
                "Unknown: Failed to open stream: No such file or directory",
                ZStr::from("Unknown"),
                0,
            );
            return false;
        };
        let bytes = path.as_os_str().as_bytes();
        if !crate::sandbox::check_fs(self, bytes, false)
            || crate::builtins::fs::check_open_basedir(self, bytes)
        {
            return false;
        }
        let Ok(source) = std::fs::read(&path) else {
            return false;
        };
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        let filename = ZStr::from_slice(path.as_os_str().as_bytes());
        self.included.insert(filename.clone());
        self.included_order.push(filename.clone());
        self.exec_include(0, &source, &filename, false).is_some()
    }

    /// zlib RINIT: `zlib.output_compression` starts the internal handler,    /// then `zlib.output_handler` (if any) goes on top of it (zlib.c:1389).
    #[cfg(feature = "ext-zlib")]
    fn start_zlib_output(&mut self) {
        if crate::builtins::zlib_ob::compression_wanted(self) {
            let size = self.ext.output_compression.max(0) as usize;
            let flags = 112; // PHP_OUTPUT_HANDLER_STDFLAGS
            self.ob_start(None, size, flags, ZStr::from("zlib output compression"));
            crate::builtins::zlib_ob::start_inner_handler(self);
        }
    }

    /// `output_handler` INI: start a buffer with that handler at request startup.
    fn start_output_handler(&mut self) {
        let Some(name) = self.ini.get(b"output_handler".as_slice()).cloned() else {
            return;
        };
        if name.as_bytes().is_empty() {
            return;
        }
        #[cfg(feature = "ext-tidy")]
        if name.as_bytes().eq_ignore_ascii_case(b"ob_tidyhandler")
            && self.extension_registry().find(b"tidy").is_some()
        {
            crate::builtins::tidy::start_output(self, 112);
            return;
        }
        let cb = Zval::Str(name);
        if !self.is_callable(&cb, None) {
            return;
        }
        let display = crate::vm::calls::callable_name(&cb);
        self.ob_start(Some(cb), 0, 112, display);
    }

    /// `output_buffering` (main.c:1959): the other branch of `output_handler`.
    /// `On`/`1` buffers until flush; a larger integer is the chunk size.
    fn start_output_buffering(&mut self) {
        if self
            .ini
            .get(b"output_handler".as_slice())
            .is_some_and(|n| !n.as_bytes().is_empty())
        {
            return;
        }
        let Some(raw) = self.ini.get(b"output_buffering".as_slice()).cloned() else {
            return;
        };
        let text = String::from_utf8_lossy(raw.as_bytes());
        let text = text.trim();
        let chunk = if text.eq_ignore_ascii_case("on") {
            0
        } else {
            match text.parse::<i64>() {
                Ok(n) if n > 1 => n as usize,
                Ok(1) => 0,
                _ => return,
            }
        };
        self.ob_start(None, chunk, 112, ZStr::from("default output handler"));
    }

    /// `attach_symbol_table`: a main script's CVs take the value of the
    /// same-named global, and the rest stay in the symbol table.
    fn attach_symbols(&mut self, syms: ZArray) {
        for (k, v) in syms.iter() {
            let name = match &*k {
                crate::array::Key::Str(s) => s.as_bytes().to_vec(),
                crate::array::Key::Int(_) => continue,
            };
            self.var_update(0, &name, |slot| {
                if slot.is_undef() {
                    *slot = v.clone();
                }
            });
        }
    }

    /// Record how far `sym` had been filled before this frame's compiled
    /// variables, so `get_defined_vars` keeps the autoglobals in front.
    fn mark_sym_watermark(&mut self) {
        let n = self
            .frames
            .last()
            .and_then(|f| f.sym().map(|s| s.used()))
            .unwrap_or(0);
        if let Some(f) = self.frames.last_mut()
            && n > 0
        {
            f.cold_mut().sym_before_cvs = n;
        }
    }

    /// php_hash_environment / php_register_server_variables for the CLI.
    fn init_superglobals(&mut self) {
        use crate::array::Key;
        // php_build_argv runs before activate_auto_globals, so argv/argc
        // come first in $GLOBALS
        let argv: Vec<Zval> = self.argv.iter().map(|a| Zval::Str(a.clone())).collect();
        let argc = argv.len() as i64;
        let argv = Zval::arr(ZArray::from_list(argv));
        drop(self.var_replace(0, b"argv", argv.clone()));
        drop(self.var_replace(0, b"argc", Zval::Long(argc)));
        for n in [&b"_GET"[..], b"_POST", b"_COOKIE", b"_FILES"] {
            drop(self.var_replace(0, n, Zval::new_arr()));
        }
        // `variables_order` decides which superglobals are populated at all
        let order = self
            .ini
            .get(b"variables_order".as_slice())
            .map(|v| v.to_vec())
            .unwrap_or_else(|| b"EGPCS".to_vec());
        let has = |c: u8| order.iter().any(|x| x.to_ascii_uppercase() == c);
        // HTTP / FPM SAPIs supply $_SERVER, $_GET, $_POST, $_COOKIE directly via
        // `server_request` and do not seed $_SERVER from CLI `std::env::vars_os()`.
        // Returning early here avoids acquiring the global ENV_LOCK and reading
        // the entire OS environment on every HTTP/FPM request.
        if let Some(req) = self.server_request.clone() {
            self.init_request_superglobals(has(b'S'), has(b'G'), has(b'P'), has(b'C'), &req);
            return;
        }
        let mut env = ZArray::new();
        if has(b'E') {
            // same lock as getenv/putenv: `set_var` may not race `vars_os`
            let _env = crate::builtins::errfuncs::env_lock();
            for (k, v) in std::env::vars_os() {
                use crate::platform::OsStrExt;
                env.set(
                    Key::from_bytes(k.as_bytes()),
                    Zval::Str(ZStr::from_slice(v.as_bytes())),
                );
            }
        }
        let env = Zval::arr(env);
        let mut server = if has(b'S') {
            ZArray::clone(env.as_arr().unwrap())
        } else {
            ZArray::new()
        };
        let script = self.php_self.clone().unwrap_or_else(|| {
            self.argv
                .first()
                .cloned()
                .unwrap_or_else(|| self.main_file.clone())
        });
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        server.set(Key::from_bytes(b"PHP_SELF"), Zval::Str(script.clone()));
        server.set(Key::from_bytes(b"SCRIPT_NAME"), Zval::Str(script.clone()));
        // `php_self` and `script_filename` are separate in the CLI SAPI:
        // direct code has php_self = "Standard input code" but an empty
        // script_filename (sapi/cli/php_cli.c:326)
        let script_filename = self
            .script_filename
            .clone()
            .unwrap_or_else(|| script.clone());
        server.set(
            Key::from_bytes(b"SCRIPT_FILENAME"),
            Zval::Str(script_filename.clone()),
        );
        server.set(
            Key::from_bytes(b"PATH_TRANSLATED"),
            Zval::Str(script_filename),
        );
        server.set(Key::from_bytes(b"DOCUMENT_ROOT"), Zval::Str(ZStr::empty()));
        server.set(
            Key::from_bytes(b"REQUEST_TIME_FLOAT"),
            Zval::Double(now.as_secs_f64()),
        );
        server.set(
            Key::from_bytes(b"REQUEST_TIME"),
            Zval::Long(now.as_secs() as i64),
        );
        // `php_auto_globals_create_server` (main/php_variables.c:902): the CLI
        // SAPI always has `SG(request_info).argc`, so argv/argc land in
        // $_SERVER whatever `register_argc_argv` says. That directive only
        // covers the query-string derivation, which belongs to the server
        // SAPIs.
        if has(b'S') && argc > 0 {
            server.set(Key::from_bytes(b"argv"), argv.clone());
            server.set(Key::from_bytes(b"argc"), Zval::Long(argc));
        }
        // $_ENV and $_REQUEST are auto_globals_jit: created at the first
        // compiled reference (activate_auto_global), not here
        self.request_user_agent = if has(b'S') {
            server
                .query_str(b"HTTP_USER_AGENT", |v| match v {
                    Zval::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .flatten()
        } else {
            None
        };
        let server = if has(b'S') {
            Zval::arr(server)
        } else {
            Zval::new_arr()
        };
        drop(self.var_replace(0, b"_SERVER", server));
    }

    /// `is_auto_global`: a jit auto-global is created at the first
    /// compiled reference to it (main/php_variables.c, compile.c:1974).
    /// The CLI creates `$_SERVER` up front and `argv`/`argc` before that, so
    /// those keep their order; `$_ENV`/`$_REQUEST` appear when first named.
    pub fn activate_auto_global(&self, name: &[u8]) {
        if name == b"_SERVER" {
            self.ext.phar.server_global_used.set(true);
            return;
        }
        if !matches!(name, b"_ENV" | b"_REQUEST") {
            return;
        }
        let mut pending = self.jit_globals.borrow_mut();
        if !pending.iter().any(|n| n == name) {
            pending.push(name.to_vec());
        }
    }

    /// Create the superglobals the compiler saw referenced, in reference order
    /// (main/php_variables.c:929 php_auto_globals_create_*).
    pub(crate) fn create_jit_globals(&mut self) {
        let pending: Vec<Vec<u8>> = std::mem::take(&mut *self.jit_globals.borrow_mut());
        for name in pending {
            // is_auto_global only calls the create hook for an inactive
            // auto-global. A script that already assigned $_REQUEST (WordPress's
            // wp_magic_quotes) must keep its value when a later include first
            // names the superglobal (phpinfo.rs:1517 depends on the same rule).
            if self.var_get(0, &name).is_some() {
                continue;
            }
            let value = match name.as_slice() {
                b"_ENV" => {
                    let has = self
                        .ini
                        .get(b"variables_order".as_slice())
                        .map(|v| v.to_vec())
                        .unwrap_or_else(|| b"EGPCS".to_vec())
                        .iter()
                        .any(|c| c.eq_ignore_ascii_case(&b'E'));
                    let mut env = ZArray::new();
                    if has {
                        let _env = crate::builtins::errfuncs::env_lock();
                        for (k, v) in std::env::vars_os() {
                            use crate::platform::OsStrExt;
                            env.set(
                                crate::array::Key::from_bytes(k.as_bytes()),
                                Zval::Str(ZStr::from_slice(v.as_bytes())),
                            );
                        }
                    }
                    Zval::arr(env)
                }
                b"_REQUEST" => Zval::arr(self.request_array()),
                _ => continue,
            };
            drop(self.var_replace(0, &name, value));
        }
    }

    /// `php_auto_globals_create_request`: merge the *current* `$_GET`, `$_POST`
    /// and `$_COOKIE` in `request_order` order. Read from the superglobals, not
    /// from the request: the script may already have written to them.
    fn request_array(&mut self) -> ZArray {
        let order = self
            .ini
            .get(b"request_order".as_slice())
            .map(|v| v.to_vec())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                self.ini
                    .get(b"variables_order".as_slice())
                    .map(|v| v.to_vec())
                    .unwrap_or_else(|| b"EGPCS".to_vec())
            });
        let mut request = ZArray::new();
        let mut done = [false; 3];
        for ch in order {
            let (name, slot) = match ch.to_ascii_uppercase() {
                b'G' => (&b"_GET"[..], 0),
                b'P' => (&b"_POST"[..], 1),
                b'C' => (&b"_COOKIE"[..], 2),
                _ => continue,
            };
            if std::mem::replace(&mut done[slot], true) {
                continue;
            }
            self.var_update(0, name, |slot| {
                if let Zval::Arr(a) = slot {
                    merge_autoglobal(&mut request, a);
                }
            });
        }
        request
    }

    /// The `cli-server` half of `php_hash_environment`: `$_SERVER` comes from
    /// the SAPI, `$_GET` from the query string, `$_POST` from the body and
    /// `$_COOKIE` from the `Cookie` header, all gated on `variables_order`.
    fn init_request_superglobals(
        &mut self,
        s: bool,
        g: bool,
        p: bool,
        c: bool,
        req: &ServerRequest,
    ) {
        use crate::array::Key;
        let mut server = ZArray::new();
        if s {
            for (k, v) in &req.server {
                server.set(Key::from_bytes(k), Zval::Str(ZStr::from_slice(v)));
            }
            if let Some(u) = &req.auth_user {
                server.set(
                    Key::from_bytes(b"PHP_AUTH_USER"),
                    Zval::Str(ZStr::from_slice(u)),
                );
            }
            if let Some(pw) = &req.auth_password {
                server.set(
                    Key::from_bytes(b"PHP_AUTH_PW"),
                    Zval::Str(ZStr::from_slice(pw)),
                );
            }
            if let Some(d) = &req.auth_digest {
                server.set(
                    Key::from_bytes(b"PHP_AUTH_DIGEST"),
                    Zval::Str(ZStr::from_slice(d)),
                );
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            server.set(
                Key::from_bytes(b"REQUEST_TIME_FLOAT"),
                Zval::Double(now.as_secs_f64()),
            );
            server.set(
                Key::from_bytes(b"REQUEST_TIME"),
                Zval::Long(now.as_secs() as i64),
            );
            // cli-server turns request headers into $_SERVER HTTP_* (and
            // CONTENT_TYPE/CONTENT_LENGTH) entries. FPM already receives those
            // keys in the FastCGI PARAMS map (`req.server`); re-emitting them
            // here would invent HTTP_CONTENT_TYPE / HTTP_CONTENT_LENGTH.
            if self.sapi_name == "cli-server" {
                let mut header_vars: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
                for (name, val) in &req.headers {
                    let mut key: Vec<u8> = name
                        .iter()
                        .map(|c| {
                            if *c == b'-' {
                                b'_'
                            } else {
                                c.to_ascii_uppercase()
                            }
                        })
                        .collect();
                    let plain = key == b"CONTENT_TYPE" || key == b"CONTENT_LENGTH";
                    if plain {
                        header_vars.push((key.clone(), val.clone()));
                    }
                    key.splice(0..0, b"HTTP_".iter().copied());
                    header_vars.push((key, val.clone()));
                }
                for (k, v) in header_vars {
                    server.set(Key::from_bytes(&k), Zval::Str(ZStr::from_slice(&v)));
                }
            }
            if !req.query_string.is_empty() {
                server.set(
                    Key::from_bytes(b"QUERY_STRING"),
                    Zval::Str(ZStr::from_slice(&req.query_string)),
                );
            }
            // `php_auto_globals_create_server`: register_argc_argv derives
            // argv/argc from the query string under server SAPIs (deprecated).
            // PHP emits the notice with the lineno of the first `$_SERVER`
            // access (often a dead helper that still anchors the auto-global);
            // we eagerly build $_SERVER at request start, so attribute the
            // notice to the first `$_SERVER` in the main file when present.
            if self.ini_on(b"register_argc_argv") {
                let msg = "Deriving $_SERVER['argv'] from the query string is deprecated. Configure register_argc_argv=0 to turn this message off";
                let file = self.main_file.clone();
                let line = std::fs::read(file.to_string_lossy().as_str())
                    .ok()
                    .and_then(|src| {
                        src.split(|&b| b == b'\n').enumerate().find_map(|(i, row)| {
                            if row.windows(b"$_SERVER".len()).any(|w| w == b"$_SERVER") {
                                Some((i + 1) as u32)
                            } else {
                                None
                            }
                        })
                    })
                    .unwrap_or(0);
                self.error_at(crate::vm::errors::E::DEPRECATED, msg, file, line);
                // `php_build_argv`: split the query string on `+`.
                let mut argv_items = Vec::new();
                if !req.query_string.is_empty() {
                    for part in req.query_string.split(|&b| b == b'+') {
                        argv_items.push(Zval::Str(ZStr::from_slice(part)));
                    }
                }
                let argc = argv_items.len() as i64;
                server.set(
                    Key::from_bytes(b"argv"),
                    Zval::arr(ZArray::from_list(argv_items)),
                );
                server.set(Key::from_bytes(b"argc"), Zval::Long(argc));
            }
            // `check_http_proxy` (php_variables.c): drop a request-supplied
            // HTTP_PROXY unless the process environ already has one (bug #72573).
            let proxy_key = Key::from_bytes(b"HTTP_PROXY");
            if server.get(&proxy_key).is_some() {
                let keep_proxy = {
                    let _env = crate::builtins::errfuncs::env_lock();
                    std::env::var_os("HTTP_PROXY").is_some()
                        || std::env::var_os("http_proxy").is_some()
                };
                if !keep_proxy {
                    let _ = server.remove(&proxy_key);
                }
            }
        }
        let mut get = ZArray::new();
        if g && !req.query_string.is_empty() {
            crate::builtins::string::treat_data(
                self,
                &req.query_string,
                &mut get,
                crate::builtins::string::DataKind::Get,
            );
        }
        let mut cookie = ZArray::new();
        if c && let Some((_, v)) = req.headers.iter().find(|(k, _)| k == b"cookie") {
            let v = v.clone();
            crate::builtins::string::treat_data(
                self,
                &v,
                &mut cookie,
                crate::builtins::string::DataKind::Cookie,
            );
        }
        let mut post = ZArray::new();
        let mut files = ZArray::new();
        let method = self.request_method.clone();
        if p && method.eq_ignore_ascii_case(b"POST") && !self.headers_sent {
            let ct = req
                .headers
                .iter()
                .find(|(k, _)| k == b"content-type")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let kind = ct
                .split(|&b| b == b';')
                .next()
                .map(|m| m.trim_ascii().to_ascii_lowercase())
                .unwrap_or_default();
            let body = req.body.clone();
            let content_length = req
                .server
                .iter()
                .find(|(k, _)| k == b"CONTENT_LENGTH")
                .and_then(|(_, v)| std::str::from_utf8(v).ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(body.len() as i64);
            let post_max = self
                .ini
                .get(b"post_max_size".as_slice())
                .map(|v| crate::builtins::errfuncs::parse_quantity(v).0)
                .unwrap_or(8 * 1024 * 1024);
            // `sapi_read_standard_form_data`: over the limit the body is
            // discarded and the warning is attributed to request startup.
            if post_max > 0 && content_length > post_max {
                self.error_at(
                    crate::vm::errors::E::WARNING,
                    &format!(
                        "PHP Request Startup: POST Content-Length of {content_length} bytes exceeds the limit of {post_max} bytes"
                    ),
                    crate::zval::ZStr::from("Unknown"),
                    0,
                );
            } else if kind == b"application/x-www-form-urlencoded" || kind == b"multipart/form-data"
            {
                if crate::mem::charge_huge_request_body(body.len()) {
                    self.report_oom_now();
                }
                if kind == b"application/x-www-form-urlencoded" {
                    crate::builtins::string::handle_post_urlencoded(self, &body, &mut post);
                } else {
                    crate::builtins::string::handle_post_multipart(
                        self, &ct, &body, &mut post, &mut files,
                    );
                }
            }
        }
        let mut request = ZArray::new();
        let order = self
            .ini
            .get(b"request_order".as_slice())
            .map(|v| v.to_vec())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                self.ini
                    .get(b"variables_order".as_slice())
                    .map(|v| v.to_vec())
                    .unwrap_or_else(|| b"EGPCS".to_vec())
            });
        let mut done = [false; 3];
        for ch in order {
            let (src, slot) = match ch.to_ascii_uppercase() {
                b'G' => (&get, 0),
                b'P' => (&post, 1),
                b'C' => (&cookie, 2),
                _ => continue,
            };
            if std::mem::replace(&mut done[slot], true) {
                continue;
            }
            merge_autoglobal(&mut request, src);
        }
        drop(self.var_replace(0, b"_GET", Zval::arr(get)));
        drop(self.var_replace(0, b"_POST", Zval::arr(post)));
        drop(self.var_replace(0, b"_FILES", Zval::arr(files)));
        drop(self.var_replace(0, b"_COOKIE", Zval::arr(cookie)));
        drop(self.var_replace(0, b"_REQUEST", Zval::arr(request)));
        self.request_user_agent = if s {
            server
                .query_str(b"HTTP_USER_AGENT", |v| match v {
                    Zval::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .flatten()
        } else {
            None
        };
        let server = if s {
            Zval::arr(server)
        } else {
            Zval::new_arr()
        };
        drop(self.var_replace(0, b"_SERVER", server));
    }

    /// Compile a file and list its opcodes (debugging aid).
    pub fn dump_file(&mut self, path: &str) -> String {
        let src = std::fs::read(path).unwrap_or_default();
        let mut out = String::new();
        let env = Env { vm: self };
        match php_parser::parse(&src) {
            Ok(prog) => {
                match crate::compile::compile(&env, &prog, path.as_bytes(), &src, false, true) {
                    Ok((cf, _)) => {
                        crate::opcode::dump(&cf.main, "main", &mut out);
                        for f in &cf.functions {
                            if let Some(o) = f.op_array() {
                                crate::opcode::dump(o, &f.name.to_string_lossy(), &mut out);
                            }
                        }
                        for c in &cf.classes {
                            for m in &c.methods {
                                if let Some(o) = m.op_array() {
                                    crate::opcode::dump(
                                        o,
                                        &format!(
                                            "{}::{}",
                                            c.name.to_string_lossy(),
                                            m.name.to_string_lossy()
                                        ),
                                        &mut out,
                                    );
                                }
                            }
                        }
                    }
                    Err(e) => out.push_str(&format!("compile error: {} line {}\n", e.msg, e.line)),
                }
            }
            Err(e) => out.push_str(&format!("parse error: {} line {}\n", e.message, e.line)),
        }
        out
    }

    /// Request shutdown: shutdown functions, destructors, output flush.
    pub fn shutdown(&mut self) {
        if !self.extension_lifecycle.begin_shutdown() {
            return;
        }
        // destructors here free native objects (XMLWriter flushes its stream)
        #[cfg(feature = "ext-libxml")]
        let _vm_guard = crate::builtins::xmlrw::VmGuard::enter(self);
        let fatal = self.bailout;
        self.bailout = false;
        self.exiting = false;
        if self.unwind_exit_pending() {
            self.exception = None;
        }
        // php_request_shutdown: EG(delayed_oom).state = NONE, so shutdown
        // callbacks start with a clean OOM state
        self.delayed_oom = None;
        let _ = crate::mem::take_overflow();
        // main.c:1967 clears EG(current_execute_data) before shutdown, so the
        // script is no longer a caller in a shutdown-time backtrace
        self.main_finished = true;
        self.run_shutdown_functions();
        if !fatal && !self.bailout {
            // FFI callbacks keep callable objects alive until request shutdown,
            // so their destructors run after the script prints and before the
            // output buffers are discarded.
            #[cfg(not(target_os = "wasi"))]
            if let Some(ffi) = self.ext.ffi.as_mut() {
                ffi.release_callbacks();
            }
            if crate::object::dtors_pending() {
                self.run_dtors();
            }
            self.call_global_destructors();
        }
        self.ob_end_all();
        // main.c:2031: no PHP code runs after the output buffers are gone, so
        // the timer stops there — shutdown functions and destructors above
        // were still under it
        self.timer.shutdown();
        // main.c:1999: extension RSHUTDOWN runs after the output buffers are gone
        self.extensions.clone().request_shutdown(self);
        // php_output_deactivate() sends the headers even when the script
        // produced no output, so a registered header callback still runs
        // (main/output.c:181)
        self.send_headers();
        // main.c:2013: deactivate() -> ini_deactivate runs after the
        // extensions' RSHUTDOWN
        crate::builtins::errfuncs::ini_deactivate(self);
        // shutdown_executor_values closes every resource in reverse
        // insertion order (execute_API.c:277): a stream's write chain is
        // flushed and its user filters run their closing flush + onClose()
        self.close_resources();
        self.extensions.clone().post_request_shutdown(self);
        self.extension_states.close();
        use std::io::Write;
        let _ = self.out.flush();
    }

    /// `close_rsrc_list`: the resource list, newest first. A
    /// `stream_close()` that bails does not stop it: PHP catches the bailout
    /// and retries the list, so the remaining streams still close.
    fn close_resources(&mut self) {
        // Release BG(last_http_headers) before closing open streams so a
        // user-space stream_close() at shutdown sees NULL (GH-25693).
        self.ext.last_http_headers = None;
        let had = self.bailout;
        let had_exiting = self.exiting;
        let mut bailed = false;
        let mut exited = false;
        // close_rsrc_list walks the list newest first and restarts from
        // the top when a destructor registers a resource (an include inside a
        // user wrapper's stream_close), so STDERR outlives those callbacks
        loop {
            // streams freed during the last op never reached a safepoint
            while self.drain_stream_dtors() {}
            let Some(w) = self.resources.pop() else {
                break;
            };
            let Some(r) = w.upgrade() else { continue };
            if r.is_closed() {
                continue;
            }
            // the borrow must not outlive this block: close_stream borrows again
            let filter = {
                let k = r.kind.borrow();
                match &*k {
                    crate::resource::ResourceKind::Stream(_) => None,
                    crate::resource::ResourceKind::Filter(f) => Some(f.clone()),
                    _ => continue,
                }
            };
            // a pending bailout or exit from the script must not keep the
            // userland close from running (close_rsrc_list retries)
            self.bailout = false;
            self.exiting = false;
            match filter {
                Some(f) => {
                    *r.kind.borrow_mut() = crate::resource::ResourceKind::Closed;
                    crate::builtins::filters::close_user(self, &f);
                }
                None => crate::builtins::streams::close_stream(self, &r, true),
            }
            bailed |= self.bailout;
            exited |= self.is_exiting();
            if self.unwind_exit_pending() {
                self.exception = None;
            }
        }
        self.bailout = had || bailed;
        self.exiting = had_exiting || exited;
        self.include_streams.clear();
    }

    pub fn run_shutdown_functions(&mut self) {
        let mut i = 0;
        while i < self.shutdown_functions.len() {
            let (call, args) = self.shutdown_functions[i].clone();
            self.exiting = false;
            let _ = self.invoke_call_values(call, args.into_values());
            // Cloning a callback/its arguments can trip the allocator before
            // invoke_call enters PHP. That call refuses a pending raw OOM,
            // so the request-shutdown boundary must report it itself rather
            // than silently skipping the rest of the callback list.
            if crate::mem::overflow_pending() && self.delayed_oom.is_none() && !self.bailout {
                self.memory_overflow();
                self.report_oom_now();
            }
            // call_function's tail interrupt check reports an OOM the
            // shutdown function queued, and bails out of the whole list
            if self.delayed_oom.is_some() && !self.bailout {
                self.handle_delayed_oom();
            }
            if self.exception.is_some() && !self.exiting {
                self.uncaught_exception();
                // E_ERROR bails out of `hash_apply`, so the remaining
                // shutdown functions are skipped (basic_functions.c:1650)
                return;
            }
            // exit() bails out of the shutdown-function list
            // (`php_call_shutdown_functions`'s try); destructors still run
            if self.bailout || self.exiting {
                return;
            }
            self.exiting = false;
            i += 1;
        }
    }

    /// The TICKS handler (vm_def.h:8028).
    pub fn run_ticks(&mut self, ticks: u32) {
        self.ticks_count += 1;
        if self.ticks_count < ticks {
            return;
        }
        self.ticks_count = 0;
        // `fiber_switch_block()`: a tick handler may not switch fibers
        self.ext.fiber_switch_blocking += 1;
        // pcntl's RINIT registers its dispatcher with php_add_tick_function, so
        // it runs before any register_tick_function callback
        crate::builtins::pcntl::tick(self);
        if self.exception.is_some() || self.exiting || self.bailout {
            self.ext.fiber_switch_blocking -= 1;
            return;
        }
        let mut i = 0;
        while i < self.tick_functions.len() {
            if !self.tick_functions[i].2 {
                self.tick_functions[i].2 = true;
                let (cb, args) = (
                    self.tick_functions[i].0.clone(),
                    self.tick_functions[i].1.clone(),
                );
                // TICKS: a tick function may not switch fibers
                // (vm_def.h:8037)
                self.fiber_switch_blocking += 1;
                self.call_value(&cb, args);
                self.fiber_switch_blocking -= 1;
                if let Some(t) = self.tick_functions.get_mut(i) {
                    t.2 = false;
                }
                if self.exception.is_some() || self.exiting || self.bailout {
                    self.ext.fiber_switch_blocking -= 1;
                    return;
                }
            }
            i += 1;
        }
        self.ext.fiber_switch_blocking -= 1;
    }

    /// `shutdown_destructors` + `objects_store_call_destructors`.
    pub fn call_global_destructors(&mut self) {
        self.in_shutdown = true;
        self.exiting = false;
        // destroy globals (reverse order) whose only reference is the symbol table
        if !self.frames.is_empty() {
            // the main execute_data is already gone, so its temporaries are
            // not roots. A `new` passed into a call otherwise keeps that
            // object alive until this sweep and its destructor runs too late
            let ncv = self.frames[0]
                .oa
                .as_ref()
                .map(|o| o.vars.len())
                .unwrap_or(0);
            let n = self.frames[0].slots.len();
            for i in (ncv..n).rev() {
                let old = std::mem::take(&mut self.frames[0].slots[i]);
                drop(old);
            }
            if crate::object::dtors_pending() {
                self.run_dtors();
                if self.bailout {
                    return;
                }
            }
            loop {
                let mut changed = false;
                // dynamic symbols
                let keys: ArraySnapshot<crate::array::Key> = match self.frames[0].sym() {
                    Some(sym) => sym.map_entries_owned(|k, _| k.clone()),
                    None => ArraySnapshot::default(),
                };
                for k in keys.into_iter().rev() {
                    let sole = self.frames[0]
                        .sym()
                        .and_then(|s| {
                            s.query(
                                &k,
                                |value| matches!(value, Zval::Obj(o) if o.refcount() == 1),
                            )
                        })
                        .unwrap_or(false);
                    if sole {
                        let removed = self.frames[0].sym_mut().and_then(|s| s.remove(&k));
                        drop(removed);
                        changed = true;
                        self.run_dtors();
                        if self.bailout {
                            return;
                        }
                    }
                }
                let n = self.frames[0].slots.len();
                for i in (0..n).rev() {
                    let sole =
                        matches!(&self.frames[0].slots[i], Zval::Obj(o) if o.refcount() == 1);
                    if sole {
                        let old = std::mem::take(&mut self.frames[0].slots[i]);
                        drop(old);
                        changed = true;
                        self.run_dtors();
                        if self.bailout {
                            return;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
        }
        // remaining objects in creation (handle) order. The sweep repeats
        // because `objects->top` grows while it runs: an object a destructor
        // creates is destructed by the same loop (objects_API.c:46), and
        // it gets a fresh handle (`EG_FLAGS_OBJECT_STORE_NO_REUSE`).
        crate::object::set_no_reuse(true);
        loop {
            let mut ran = false;
            // `live_objects` addrefs every object. Holding that for the whole
            // pass would keep a child alive across its parent's destructor,
            // so `unset($this->children)` could not destroy it. Snapshot the
            // handles, then look up one object at a time.
            let handles: Vec<u32> = crate::object::live_objects()
                .iter()
                .map(|o| o.handle())
                .collect();
            for h in handles {
                let Some(o) = crate::object::object_by_handle(h) else {
                    continue;
                };
                if o.flags() & crate::object::oflags::DESTRUCTOR_CALLED != 0 {
                    continue;
                }
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                ran = true;
                if o.flags() & crate::object::oflags::NATIVE_DTOR != 0 {
                    self.native_dtor(&o);
                } else if crate::builtins::spl_directory::is_fs(&o) {
                    // spl_filesystem_object_destroy_object: a non-default dtor_obj
                    // runs even without __destruct (it closes the stream)
                    crate::builtins::spl_directory::destroy_object(self, &o);
                } else if let Some(d) = o.ce().magic.dtor.clone() {
                    self.call_destructor(&o, &d);
                }
                if self.bailout {
                    return;
                }
            }
            if !ran {
                break;
            }
        }
        crate::object::set_no_dtors(true);
    }

    /// `object_make_lazy`'s "reset an object" destructor call
    /// (`obj->handlers->dtor_obj(obj)`), which also covers native handlers.
    pub fn call_destructor_now(&mut self, o: &ZObj) {
        if o.flags() & crate::object::oflags::NATIVE_DTOR != 0 {
            self.native_dtor(o);
        } else if crate::builtins::spl_directory::is_fs(o) {
            crate::builtins::spl_directory::destroy_object(self, o);
        } else if let Some(d) = o.ce().magic.dtor.clone() {
            self.call_destructor(o, &d);
        }
    }

    /// Close streams whose last reference was dropped without `fclose()`:
    /// PHP's resource destructor still runs the write chain's closing flush
    /// and the wrapper's `stream_close`. True when it closed at least one.
    fn drain_stream_dtors(&mut self) -> bool {
        let streams = crate::resource::take_stream_dtors();
        let had = !streams.is_empty();
        for (id, kind) in streams {
            #[cfg(not(target_os = "wasi"))]
            if let crate::resource::ResourceKind::Process(p) = kind {
                crate::builtins::exec::close_process(self, p);
                continue;
            }
            let r = std::rc::Rc::new(crate::resource::Resource::new(id, kind));
            crate::builtins::streams::close_stream(self, &r, true);
        }
        had
    }

    /// Run queued destructors (objects whose last reference went away).
    pub fn run_dtors(&mut self) {
        if self.abandoning {
            while !crate::object::take_dtor_queue().is_empty() {}
            return;
        }
        self.gc_safepoint();
        loop {
            let q = crate::object::take_dtor_queue();
            if !q.is_empty() {
                for rc in q {
                    let o = ZObj::from_rc(rc);
                    if o.flags() & crate::object::oflags::NATIVE_DTOR != 0 {
                        self.native_dtor(&o);
                    } else if let Some(d) = o.ce().magic.dtor.clone() {
                        self.call_destructor(&o, &d);
                    }
                }
                continue;
            }
            // streams whose last reference went away unclosed
            if !self.drain_stream_dtors() {
                break;
            }
        }
        crate::object::flush_deferred_handles();
    }

    /// Destruction hooks for native objects.
    pub fn native_dtor(&mut self, o: &ZObj) {
        if self.abandoning {
            return;
        }
        if let Some((destructor, true)) = o.native_destructor() {
            destructor(self, o);
        }
        if let Some(dtor) = o.ce().magic.dtor.clone() {
            self.call_destructor(o, &dtor);
        }
        if let Some((destructor, false)) = o.native_destructor() {
            destructor(self, o);
        }
    }

    pub fn call_destructor(&mut self, o: &ZObj, d: &FuncRef) {
        if self.bailout || self.abandoning {
            return;
        }
        // objects_destroy_object: only callable from an accessible scope;
        // during shutdown (no current execute data) it is skipped with a warning.
        if d.flags & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED) != 0 {
            let vis = objects::visibility_str(d.flags);
            let name = o.class_name().c_str().to_string();
            if self.in_shutdown {
                // no current execute data: PHP warns and skips the destructor
                self.error_at(
                    errors::E::WARNING,
                    &format!(
                        "Call to {vis} {name}::__destruct() from global scope during shutdown ignored"
                    ),
                    ZStr::empty(),
                    0,
                );
                return;
            }
            let scope = self.frames.last().and_then(|f| f.scope.clone());
            let ok = match &scope {
                None => false,
                Some(s) => {
                    if d.flags & crate::func::acc::PRIVATE != 0 {
                        Some(s.id) == d.scope
                    } else {
                        match d.scope {
                            Some(id) => {
                                objects::check_protected(&crate::class::class_by_id(id), Some(s))
                            }
                            None => true,
                        }
                    }
                }
            };
            if !ok {
                let from = match &scope {
                    Some(s) => format!("scope {}", s.name.c_str()),
                    None => "global scope".into(),
                };
                self.plain_error(format!("Call to {vis} {name}::__destruct() from {from}"));
                return;
            }
        }
        // a pending exception is preserved and chained like objects_destroy_object
        let saved = self.exception.take();
        let saved_exiting = self.exiting;
        if saved_exiting {
            return;
        }
        let _ = self.call_method_func(o.clone(), d.clone(), Vec::new());
        if let Some(prev) = saved {
            match self.exception.clone() {
                Some(cur) => {
                    errors::set_previous(&cur, &prev);
                }
                None => self.exception = Some(prev),
            }
        }
        if self.exception.is_some() && self.frames.len() <= 1 && self.in_shutdown {
            // exception_error(E_ERROR) bails out of
            // `objects_store_call_destructors`, so no further destructor
            // runs (execute_API.c:268)
            self.uncaught_exception();
            self.bailout = true;
            self.exiting = true;
        }
    }
}

impl Default for Vm<'static> {
    fn default() -> Self {
        Vm::new()
    }
}

thread_local! {
    /// `EG(max_allowed_stack_size)` and `EG(reserved_stack_size)`
    static MAX_ALLOWED: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    /// `EG(reserved_stack_size)`; 0 means the 32K default is in effect
    static RESERVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// `EG(call_stack)`: the current native thread's stack top and usable size.
    static STACK_BOUNDS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub fn set_reserved_stack(size: usize) {
    RESERVED.with(|r| r.set(size));
}

/// `OnUpdateReservedStackSize` default: 32K, plus the alloca limit on
/// platforms where php-src defines `ALLOCA_MAX_SIZE` (all but Apple).
fn default_reserved_stack() -> usize {
    if cfg!(target_os = "macos") {
        32 * 1024
    } else {
        48 * 1024
    }
}

pub fn max_allowed_stack() -> i64 {
    MAX_ALLOWED.with(|m| m.get())
}

/// `call_stack_position`: an approximation of the current stack pointer.
#[inline(always)]
pub fn stack_position() -> usize {
    let a = 0u8;
    std::hint::black_box(&a) as *const u8 as usize
}

/// `call_stack_init` + `call_stack_limit` for `size` (0 = detect
/// the stack size, -1 = unchecked). Cached in the thread-local so every
/// check is a single comparison.
pub fn stack_limit(size: i64) -> usize {
    MAX_ALLOWED.with(|m| m.set(size));
    let reserved = RESERVED.with(|r| match r.get() {
        0 => default_reserved_stack(),
        n => n,
    });
    if size == -1 {
        return 0;
    }
    // `call_stack_get`: the real stack top, so the reserved size is a
    // full reserve and not partly spent by the init frame
    let (base, native_size) = STACK_BOUNDS.with(|bounds| {
        if bounds.get().0 == 0 {
            bounds.set(native_stack::bounds().unwrap_or_else(|| {
                const DEFAULT_SIZE: usize = 8 * 1024 * 1024;
                if cfg!(target_os = "linux") {
                    (stack_position(), DEFAULT_SIZE - 32 * 1024)
                } else {
                    (stack_position().saturating_add(DEFAULT_SIZE), DEFAULT_SIZE)
                }
            }));
        }
        bounds.get()
    });
    let size = if size == 0 {
        native_size
    } else {
        size as usize
    };
    if size > base {
        return 0;
    }
    let below = base - size;
    if usize::MAX - below < reserved {
        return usize::MAX;
    }
    below + reserved
}

/// `fiber_stack_limit`: a fiber stack's own limit, `reserved` bytes
/// above its bottom (`fibers.c:338`).
pub fn fiber_stack_limit(size: usize) -> usize {
    let reserved = RESERVED.with(|r| match r.get() {
        0 => default_reserved_stack(),
        n => n,
    });
    // the caller sits at the top of the fiber stack
    stack_position().saturating_sub(size) + reserved
}

impl Vm<'_> {
    /// `call_stack_overflowed(EG(stack_limit))` followed by
    /// `call_stack_size_error`: recursive builtin helpers call this at
    /// entry and stop when it reports true.
    /// `forbid_dynamic_call`: extract()/compact()/func_get_args() and
    /// friends reach into the caller's variables, which a `$f()` call cannot
    /// name (API.h:901).
    pub fn forbid_dynamic_call(&mut self) -> bool {
        let Some(f) = self.frames.last() else {
            return false;
        };
        if f.flags & fflags::DYNAMIC == 0 {
            return false;
        }
        let name = crate::vm::errors::func_display_name(&f.func);
        self.throw_error("Error", format!("Cannot call {name}() dynamically"));
        true
    }

    /// `call_stack_overflowed(EG(stack_limit))`: the bare predicate, for
    /// call sites that report exhaustion their own way (json sets
    /// JSON_ERROR_DEPTH, var.c prints "nesting level too deep").
    ///
    /// The reserved size alone (32K by default) is too little for a Rust
    /// frame's error path, so the check fires this much earlier; the message
    /// still reports PHP's `stack_base - stack_limit`.
    pub fn stack_overflowed(&self) -> bool {
        const RUST_HEADROOM: usize = 128 * 1024;
        self.stack_limit != 0 && stack_position() <= self.stack_limit.saturating_add(RUST_HEADROOM)
    }

    pub fn stack_overflow(&mut self) -> bool {
        if self.stack_overflowed() {
            stack_size_error(self);
            true
        } else {
            false
        }
    }
}

/// `call_stack_size_error`: throws the "Maximum call stack size" Error.
pub fn stack_size_error(vm: &mut Vm) {
    let limit = vm.stack_limit;
    let base = STACK_BOUNDS.with(|bounds| bounds.get().0);
    let max = base.saturating_sub(limit);
    vm.plain_error(format!(
        "Maximum call stack size of {max} bytes (zend.max_allowed_stack_size - zend.reserved_stack_size) reached. Infinite recursion?"
    ));
}

/// Turn a slot into a reference (ZVAL_MAKE_REF) and return it.
pub fn make_ref(slot: &mut Zval) -> ZRef {
    match slot {
        Zval::Ref(r) => r.clone(),
        v => {
            let val = std::mem::take(v);
            let val = if val.is_undef() { Zval::Null } else { val };
            let r = ZRef::new(val);
            *v = Zval::Ref(r.clone());
            r
        }
    }
}

/// `<SHEBANG>"#!".*{NEWLINE}` (language_scanner.l:2287): skip the line,
/// then rescan in INITIAL. Without a newline the whole buffer is consumed, so
/// nothing is left to parse.
pub(crate) fn strip_shebang(src: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if !src.starts_with(b"#!") {
        return std::borrow::Cow::Borrowed(src);
    }
    // "<?php ?>\n" keeps line numbers without producing output (the close
    // tag eats the newline); the scanner's lineno starts at 1 either way
    match src.iter().position(|&c| c == b'\n') {
        Some(p) => {
            let mut v = b"<?php ?>".to_vec();
            v.extend_from_slice(&src[p..]);
            std::borrow::Cow::Owned(v)
        }
        None => std::borrow::Cow::Owned(Vec::new()),
    }
}

#[cfg(test)]
mod request_state_tests {
    use super::*;

    #[test]
    fn ini_revisions_distinguish_maps_and_writes() {
        let mut ini = IniMap::default();
        let mut revisions = std::collections::HashSet::from([0, ini.revision()]);
        assert!(revisions.insert(IniMap::default().revision()));
        let key = ZStr::from_slice(b"precision");
        for value in [b"14", b"17"] {
            ini.insert(key.clone(), ZStr::from_slice(value));
            assert!(revisions.insert(ini.revision()));
        }
        let copy = ini.clone();
        assert!(revisions.insert(copy.revision()));
        ini.remove(key.as_bytes());
        assert!(revisions.insert(ini.revision()));
        ini.clear();
        assert!(revisions.insert(ini.revision()));
        assert_eq!(copy[&key].as_bytes(), b"17");
        assert_eq!((&copy).into_iter().count(), 1);
    }

    #[test]
    fn class_owned_objects_are_released_after_shutdown() {
        let request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let code = r#"
            class Base { public static $instances = []; }
            class Child extends Base {}
            Child::$instances[] = new Child;
            enum Choice { case A; const ALIAS = self::A; }
            $choice = Choice::ALIAS;
        "#;
        assert_eq!(vm.run_direct(code), 0);
        let classes = ["base", "child", "choice"]
            .map(|name| (name, Rc::downgrade(&vm.classes[name.as_bytes()])));
        drop(vm);
        drop(request);
        for (name, class) in classes {
            assert!(class.upgrade().is_none(), "retained {name}");
        }
    }

    #[test]
    fn resolved_targets_do_not_keep_request_code_alive() {
        let request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let code = r#"
            function recur($n) { if ($n) recur(0); }
            function first() { second(); }
            function second($n = 0) { if ($n) first(); }
            function dynamic($f = null) { if ($f) $f(); }
            function with_default($f = with_default(...)) {}
            class Factory {
                static function make() { return new Factory; }
                static function check($x) { return $x instanceof Factory; }
            }
            recur(1);
            second(1);
            dynamic('dynamic');
            dynamic('first');
            with_default();
            Factory::check(Factory::make());
        "#;
        assert_eq!(vm.run_direct(code), 0);
        let functions = ["recur", "first", "second", "dynamic", "with_default"]
            .map(|name| (name, vm.functions[name.as_bytes()].downgrade()));
        let class = Rc::downgrade(&vm.classes[b"factory".as_slice()]);
        drop(vm);
        drop(request);
        for (name, function) in functions {
            assert!(function.upgrade().is_none(), "retained {name}");
        }
        assert!(class.upgrade().is_none());
    }

    #[test]
    fn request_can_leave_a_wrapper_without_running_its_teardown() {
        let _request = crate::RequestGuard::begin();
        let mut first = Vm::new();
        first.precision = 17;
        first.capture_output();
        let identity = first.request_identity;
        let mut next = Vm {
            state: first.state.take(),
            #[cfg(target_os = "wasi")]
            fiber: std::marker::PhantomData,
            #[cfg(not(target_os = "wasi"))]
            fiber: None,
        };
        assert!(first.active_state().is_none());
        drop(first);

        assert_eq!(next.request_identity, identity);
        assert_eq!(next.precision, 17);
        assert_eq!(next.run_direct("echo 'request survived';"), 0);
        assert_eq!(next.take_output(), b"request survived");
    }
}

#[cfg(test)]
mod buffer_layout_tests {
    #[test]
    fn legacy_call_and_frame_buffer_layouts() {
        #[cfg(target_pointer_width = "64")]
        {
            assert!(size_of::<super::Call>() <= 104);
            assert!(size_of::<super::Frame>() <= 176);
            assert_eq!(align_of::<super::Call>(), 8);
            assert_eq!(align_of::<super::Frame>(), 8);
        }
    }
}

/// `php_autoglobal_merge`: arrays merge recursively, anything else overwrites.
fn merge_autoglobal(dest: &mut ZArray, src: &ZArray) {
    for (k, v) in src.iter() {
        let merged = if let Zval::Arr(s) = v.deref() {
            dest.update(&k, |value| {
                if let Zval::Arr(d) = value {
                    merge_autoglobal(ArrayHandle::make_mut(d), &s);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
        } else {
            false
        };
        if !merged {
            dest.set(k.clone(), v.clone());
        }
    }
}
