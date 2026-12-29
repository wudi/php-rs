//! Call preparation, frame storage and access to live execution frames.

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use super::VmState;
use super::{Vm, call_buffer, iter, native_stack};
use crate::args::Arguments;
use crate::array::{BoxArray, ZArray};
use crate::class::{ClassEntry, ClassId};
use crate::func::{Func, FuncBody, FuncRef};
use crate::object::ZObj;
use crate::opcode::{OpArrayRef, Operand};
pub(crate) use crate::value_buffer::SlotPool;
use crate::value_buffer::ValueBuffer;
use crate::zval::{ZRef, ZStr, Zval};
use std::cell::RefCell;
use std::rc::Rc;

#[path = "frame_owner.rs"]
pub mod frame_owner;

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
    /// The request or the frame's closure owns the function. Synthetic
    /// frames start owned, including those that assign their flags outright.
    pub(super) const BORROWED_FUNC: u32 = 1 << 22;
    /// Frames that execute code in the caller's symbol table.
    pub(in crate::vm) const SHARED_SYMBOLS: u32 = INCLUDE | EVAL;
}

/// A call being prepared by INIT_* and SEND_* ops.
#[derive(Clone)]
pub struct Call {
    pub func: FuncRef,
    pub this: Option<ZObj>,
    pub called_scope: Option<ClassId>,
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

/// Cold, rarely populated per-frame state moved out of `Frame` so hot user
/// frames stay compact.
#[derive(Clone, Default)]
pub struct FrameCold {
    /// All internal arguments, or the user arguments beyond the fixed CVs.
    /// A single extra scalar stays at the end of the opcode slots instead.
    pub args: Arguments,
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

/// A pointer-sized view of a function. Keep the original FuncRef representation
/// so calls can read its cached parameter plans without knowing Rc's layout.
/// The frame records ownership in its flags. Snapshots always own a count.
#[repr(transparent)]
pub struct FrameFunc(std::mem::ManuallyDrop<FuncRef>);

impl FrameFunc {
    #[inline(always)]
    fn owned(func: FuncRef) -> Self {
        Self(std::mem::ManuallyDrop::new(func))
    }

    /// The request table, receiver or retained closure must own this exact
    /// allocation until retirement or promotion. Never borrow a table slot:
    /// insertion can move the handle, while the allocation stays put.
    #[inline(always)]
    #[allow(unsafe_code)]
    pub(super) fn borrowed(func: &FuncRef) -> Self {
        // SAFETY: copy only the shared handle, never move from the owner.
        // ManuallyDrop suppresses release of the uncounted copy on all exits.
        Self(std::mem::ManuallyDrop::new(unsafe { std::ptr::read(func) }))
    }

    #[inline(always)]
    pub(crate) fn as_func_ref(&self) -> &FuncRef {
        &self.0
    }

    #[inline]
    pub fn to_func_ref(&self) -> FuncRef {
        self.as_func_ref().clone()
    }
}

impl std::ops::Deref for FrameFunc {
    type Target = Func;

    #[inline(always)]
    fn deref(&self) -> &Func {
        &self.0
    }
}

/// Class arena indices start at zero. Reserve the top index for an absent
/// scope so each frame stores both visibility and late binding in eight bytes.
#[derive(Clone, Copy)]
struct FrameScope(ClassId);

impl FrameScope {
    const NONE: Self = Self(ClassId::MAX);

    #[inline(always)]
    fn new(scope: Option<ClassId>) -> Self {
        debug_assert_ne!(scope, Some(Self::NONE.0));
        Self(scope.unwrap_or(Self::NONE.0))
    }

    #[inline(always)]
    fn get(self) -> Option<ClassId> {
        (self.0 != Self::NONE.0).then_some(self.0)
    }
}

/// A cloned frame is a backtrace snapshot (fiber/reflection), never resumed:
/// its foreach iterators keep the objects but drop their store handles.
pub struct Frame {
    pub func: FrameFunc,
    pub ip: u32,
    /// User opcode slots, or original ZPP scalar values for an Ev native frame.
    pub slots: crate::value_buffer::ValueBuffer,
    pub this: Option<ZObj>,
    /// class scope for visibility checks (`EG(fake_scope)`/func scope)
    scope: FrameScope,
    /// late static binding class
    called_scope: FrameScope,
    pub calls: call_buffer::CallBuffer<Call>,
    // Keep argument destruction after slots and the receiver, before the closure.
    pub cold: Option<Box<FrameCold>>,
    pub num_args: u32,
    pub ret_op: Operand,
    pub flags: u32,
    pub closure: Option<ZObj>,
    /// line of the op that called into this frame (for internal frames)
    pub call_line: u32,
}

const _: () = assert!(size_of::<Frame>() <= 128);

impl Drop for Frame {
    #[inline(always)]
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.flags & fflags::BORROWED_FUNC == 0 {
            // SAFETY: owned construction and promotion each supply exactly
            // one count. Drop runs once, before the closure and slot owners.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.func.0) };
        }
    }
}

impl Clone for Frame {
    fn clone(&self) -> Self {
        Self {
            ip: self.ip,
            slots: self.slots.clone(),
            this: self.this.clone(),
            scope: self.scope,
            called_scope: self.called_scope,
            calls: self.calls.clone(),
            num_args: self.num_args,
            ret_op: self.ret_op,
            flags: self.flags & !fflags::BORROWED_FUNC,
            closure: self.closure.clone(),
            call_line: self.call_line,
            cold: self.cold.clone(),
            func: FrameFunc::owned(self.func_ref()),
        }
    }
}

impl Frame {
    pub(crate) const SCOPE_NONE: u32 = FrameScope::NONE.0;
    pub(crate) const SCOPE_OFFSET: u32 = std::mem::offset_of!(Self, scope) as u32;
    pub(crate) const CALLED_SCOPE_OFFSET: u32 = std::mem::offset_of!(Self, called_scope) as u32;

    #[inline]
    pub fn func_ref(&self) -> FuncRef {
        self.func.to_func_ref()
    }

    #[inline]
    pub(crate) fn ensure_owned_func(&mut self) {
        if self.flags & fflags::BORROWED_FUNC != 0 {
            self.func = FrameFunc::owned(self.func_ref());
            self.flags &= !fflags::BORROWED_FUNC;
        }
    }

    /// General call paths can also receive synthesized functions from a
    /// host. Only discard the pending owner after checking identity.
    #[inline]
    pub(super) fn for_call(
        func: FuncRef,
        slots: ValueBuffer,
        scope: Option<ClassId>,
        anchored: bool,
    ) -> Self {
        if anchored {
            Self::new_borrowed(&func, slots, scope)
        } else {
            Self::with_slots_and_scope(func, slots, scope)
        }
    }

    /// A supplied body must match the one kept alive by the function.
    pub fn new(func: FuncRef, oa: Option<OpArrayRef>) -> Frame {
        debug_assert!(match (func.op_array(), oa.as_ref()) {
            (Some(body), Some(code)) => OpArrayRef::ptr_eq(body, code),
            (None, None) => true,
            _ => false,
        });
        Self::new_owned(func)
    }

    pub fn new_owned(func: FuncRef) -> Frame {
        let slots = ValueBuffer::undef(func.op_array().map_or(0, |o| o.num_slots as usize));
        let scope = func.scope;
        Self::with_slots_and_scope(func, slots, scope)
    }

    #[inline(always)]
    pub fn oa(&self) -> Option<&OpArrayRef> {
        self.func.op_array()
    }

    #[inline(always)]
    pub fn scope(&self) -> Option<ClassId> {
        self.scope.get()
    }

    #[inline(always)]
    pub fn set_scope(&mut self, scope: Option<ClassId>) {
        self.scope = FrameScope::new(scope);
    }

    #[inline(always)]
    pub fn called_scope(&self) -> Option<ClassId> {
        self.called_scope.get()
    }

    #[inline(always)]
    pub fn set_called_scope(&mut self, scope: Option<ClassId>) {
        self.called_scope = FrameScope::new(scope);
    }

    // Class IDs refer to the request's class arena, including for suspended frames.
    #[inline(always)]
    pub fn scope_entry(&self) -> Option<Rc<ClassEntry>> {
        self.scope().map(crate::class::class_by_id)
    }

    #[inline(always)]
    pub fn called_scope_entry(&self) -> Option<Rc<ClassEntry>> {
        self.called_scope().map(crate::class::class_by_id)
    }

    pub(super) fn script(oa: OpArrayRef, scope: Option<ClassId>) -> Frame {
        let main = FuncRef::new(Func {
            name: ZStr::empty(),
            scope,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::User(oa),
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        Self::new_owned(main)
    }

    pub(super) fn main(oa: OpArrayRef) -> Frame {
        let mut frame = Self::script(oa, None);
        frame.flags = fflags::MAIN | fflags::NESTED;
        frame
    }

    #[inline(always)]
    pub(crate) fn with_slots_and_scope(
        func: FuncRef,
        slots: crate::value_buffer::ValueBuffer,
        scope: Option<ClassId>,
    ) -> Frame {
        Self::build(FrameFunc::owned(func), slots, scope, 0)
    }

    /// Only for resolved request declarations and closures retained in this
    /// frame. Transient functions and arbitrary host calls must move an owner.
    #[inline(always)]
    pub(crate) fn new_borrowed(
        func: &FuncRef,
        slots: ValueBuffer,
        scope: Option<ClassId>,
    ) -> Frame {
        Self::build(
            FrameFunc::borrowed(func),
            slots,
            scope,
            fflags::BORROWED_FUNC,
        )
    }

    #[inline(always)]
    fn build(func: FrameFunc, slots: ValueBuffer, scope: Option<ClassId>, flags: u32) -> Frame {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.frames);
        debug_assert!(slots.len() >= func.op_array().map_or(0, |o| o.num_slots as usize));
        Frame {
            func,
            ip: 0,
            slots,
            this: None,
            scope: FrameScope::new(scope),
            called_scope: FrameScope::NONE,
            calls: call_buffer::CallBuffer::pooled(),
            num_args: 0,
            ret_op: Operand::Unused,
            flags,
            closure: None,
            call_line: 0,
            cold: None,
        }
    }

    #[inline]
    pub fn cold_mut(&mut self) -> &mut FrameCold {
        self.cold
            .get_or_insert_with(|| Box::new(FrameCold::default()))
    }

    #[inline]
    pub fn args(&self) -> Option<&Arguments> {
        self.cold.as_deref().map(|cold| &cold.args)
    }

    #[inline]
    pub(super) fn builtin_args(&self) -> &Arguments {
        self.args().expect("installed internal frame")
    }

    #[inline]
    pub(super) fn builtin_args_mut(&mut self) -> &mut Arguments {
        &mut self
            .cold
            .as_deref_mut()
            .expect("installed internal frame")
            .args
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

    /// Only a detached stack or empty frame with no auxiliary owners.
    /// The caller routes allocated argument views, closures and retained
    /// call buffers through ordinary in-place destruction.
    #[inline(always)]
    pub(super) fn retire_plain(mut self, used: usize) {
        debug_assert!(self.cold.is_none() && self.closure.is_none());
        debug_assert_eq!(self.calls.capacity(), 0);
        debug_assert!(self.slots.is_on_stack() || self.slots.capacity() == 0);
        let rc_mask = self.oa().map_or(u128::MAX, |oa| oa.rc_slot_mask);
        // Move the two remaining owners into locals in reverse drop order.
        // The receiver must also be released if slot destruction unwinds.
        let _receiver = self.this.take();
        let mut slots = std::mem::take(&mut self.slots);
        if self.flags & fflags::BORROWED_FUNC != 0 {
            std::mem::forget(self);
        } else {
            drop(self);
        }
        let live = used.min(slots.len());
        if live != 0 && live <= u128::BITS as usize {
            let owners = rc_mask & crate::kernel::vec::mask_low(live);
            if owners == 0 {
                crate::kernel::vec::release_scalar_stack_frame(&mut slots, live);
                std::mem::forget(slots);
                return;
            }
            if owners.count_ones() * 2 <= live as u32 {
                crate::kernel::vec::release_stack_frame_masked(&mut slots, live, owners);
                std::mem::forget(slots);
                return;
            }
        }
        slots.clamp_frame_len(used);
        drop(slots);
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
        self.oa().is_some()
    }

    /// Current source line (line of the op being executed).
    pub fn line(&self) -> u32 {
        match self.oa() {
            Some(oa) => {
                let i = (self.ip as usize).saturating_sub(1);
                oa.ops.get(i).map(|o| o.line).unwrap_or(oa.line_start)
            }
            None => self.call_line,
        }
    }
}

/// Reusable cold-frame and pending-call buffers.
#[derive(Default)]
pub(crate) struct FramePool {
    pub(super) calls: Vec<crate::owned_vec::OwnedVec<Call>>,
    #[allow(clippy::vec_box)] // Retain the allocation used by Frame::cold.
    pub(super) cold: Vec<Box<FrameCold>>,
}

impl Vm<'_> {
    /// Once INIT has resolved a plain name, the request table is stable.
    /// Borrow its declaration directly instead of upgrading a weak pointer
    /// solely to transfer the resulting count to a frame. Namespace fallback
    /// must keep the target chosen on the first call.
    #[inline]
    pub(super) fn resolved_frame_func(
        &self,
        oa: &crate::opcode::OpArray,
        ip: usize,
        dynamic: Option<&ZStr>,
    ) -> Option<FrameFunc> {
        use crate::opcode::Opcode;
        let init = &oa.ops[ip];
        if init.code == Opcode::InitNsFcallByName {
            let cached = oa.cached_function(ip)?;
            return self
                .registered_func(&cached.name)
                .filter(|f| FuncRef::ptr_eq(f, &cached))
                .map(FrameFunc::borrowed);
        }
        oa.fn_cache.borrow().get(ip)?.as_ref()?;
        let name = if let Some(name) = dynamic {
            name
        } else {
            let Operand::Const(index) = init.op2 else {
                return None;
            };
            let Zval::Str(name) = &oa.literals[index as usize] else {
                return None;
            };
            name
        };
        let func = self.registered_func(name)?;
        if dynamic.is_some() && !func.is_user() {
            return None;
        }
        Some(FrameFunc::borrowed(func))
    }

    #[inline]
    fn registered_func(&self, name: &ZStr) -> Option<&FuncRef> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        if name.iter().any(u8::is_ascii_uppercase) {
            let mut buffer = [0; 64];
            self.functions
                .get(super::lowercase_lookup_name(name, &mut buffer).as_ref())
        } else {
            self.functions.get(name)
        }
    }

    /// An arbitrary callback is not necessarily registered. Only the
    /// matching declaration (or the retained closure) anchors the frame.
    pub(super) fn anchors_call(&self, call: &Call) -> bool {
        if call.magic_name.is_some() {
            return false;
        }
        let func = &call.func;
        if let Some(closure) = &call.closure {
            return Self::closure_data(closure, |data| FuncRef::ptr_eq(&data.func, func))
                == Some(true);
        }
        if let Some(scope) = func.scope {
            let mut buffer = [0; 64];
            let key = super::lowercase_lookup_name(&func.name, &mut buffer);
            let id = call.called_scope.unwrap_or(scope);
            return crate::class::query_class_by_id(id, |ce| {
                ce.methods
                    .get(key.as_ref())
                    .is_some_and(|f| FuncRef::ptr_eq(f, func))
            }) == Some(true);
        }
        self.registered_func(&func.name)
            .is_some_and(|f| FuncRef::ptr_eq(f, func))
    }

    /// Execute frames until the stack drops back to `base`.
    pub fn run_until(&mut self, base: usize) {
        self.execute(base);
    }

    // ---- frames / variables ------------------------------------------------------------

    #[inline]
    pub fn frame(&self) -> &Frame {
        self.frames.last().unwrap()
    }
    #[inline]
    pub fn frame_mut(&mut self) -> &mut Frame {
        // A host with mutable access can move the whole frame out of the VM.
        let frame = self.frames.last_mut().unwrap();
        frame.ensure_owned_func();
        frame
    }

    /// Publish a resolved JIT INIT using the same lazy call buffer as
    /// interpreted calls. Set the resume IP before growing either buffer.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn push_resolved_call(&mut self, fi: usize, ip: usize, init: impl FnOnce() -> Call) {
        self.try_push_resolved_call(fi, ip, |_| Some(init));
    }

    /// Resolve and publish through one caller borrow. On a cache miss the
    /// original IP and pending call stack remain available for replay.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn try_push_resolved_call<F: FnOnce() -> Call>(
        &mut self,
        fi: usize,
        ip: usize,
        resolve: impl FnOnce(&mut Frame) -> Option<F>,
    ) -> bool {
        let state: &mut VmState = self;
        let frame = &mut state.frames[fi];
        let Some(init) = resolve(frame) else {
            return false;
        };
        frame.ip = ip as u32 + 1;
        frame
            .calls
            .push_pooled_with(&mut state.frame_pool.calls, init);
        true
    }

    /// Framed entry checks the handler and stack limits independently of
    /// the signal policy selected by the direct or fused call site.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn jit_frame_context_available(&self) -> bool {
        self.direct_call_context() && (self.stack_limit == 0 || stack_position() > self.stack_limit)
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
    #[inline(always)]
    pub(crate) fn retire_compiled_frame(&mut self, fi: usize, used: usize) {
        self.pop_or_recycle_frame_used(fi, used);
    }

    /// The innermost frame running user code.
    pub fn user_frame_idx(&self) -> Option<usize> {
        self.frames.iter().rposition(|f| f.is_user())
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
                (f.oa().unwrap().filename.clone(), f.line())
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
                let oa = f.oa().unwrap();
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
            if f.is_user() || f.scope().is_some() {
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
    pub(super) fn var_owner(&self, fi: usize, name: &[u8]) -> (usize, Option<u32>) {
        let mut i = fi;
        loop {
            let f = &self.frames[i];
            if let Some(oa) = f.oa()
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

    pub(super) fn var_read<R>(
        &self,
        fi: usize,
        name: &[u8],
        read: impl FnOnce(&Zval) -> R,
    ) -> Option<R> {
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
        if let Some(oa) = f.oa() {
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

    /// `attach_symbol_table`: a main script's CVs take the value of the
    /// same-named global, and the rest stay in the symbol table.
    pub(super) fn attach_symbols(&mut self, syms: ZArray) {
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
    pub(super) fn mark_sym_watermark(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;

    // FuncRef::make_mut uses Rc::get_mut and copies on sharing. With no
    // weak references, retaining the address proves the strong count is one.
    #[test]
    fn borrowed_push_and_plain_retirement_keep_the_only_strong_owner() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut owner = vm.dummy_func();
        let address = owner.as_ptr();
        vm.frames
            .push(Frame::new_borrowed(&owner, ValueBuffer::new(), None));
        assert!(std::ptr::eq(FuncRef::make_mut(&mut owner), address));
        vm.pop_or_recycle_frame();
        assert!(std::ptr::eq(FuncRef::make_mut(&mut owner), address));
        let snapshot = Frame::new_borrowed(&owner, ValueBuffer::new(), None).clone();
        assert!(!std::ptr::eq(FuncRef::make_mut(&mut owner), address));
        assert_eq!(snapshot.func.as_func_ref().as_ptr(), address);
    }

    fn install_probe(vm: &mut Vm, handler: crate::func::BuiltinFn) {
        let mut func = vm.dummy_func();
        let probe = FuncRef::make_mut(&mut func);
        probe.name = ZStr::from("frame_probe");
        probe.body = FuncBody::Builtin(handler);
        vm.declare_function(func);
        vm.capture_output();
    }

    #[test]
    fn only_owning_extras_need_argument_storage_on_plain_user_calls() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        install_probe(&mut vm, |vm, args| {
            let builtin = vm.frame();
            assert!(builtin.slots.is_empty());
            assert_eq!(builtin.builtin_args().identity(), args.identity());
            let caller = &vm.frames[vm.frames.len() - 2];
            if let Some(extra) = caller.args() {
                assert_eq!(extra.len(), 1);
                assert_eq!(caller.flags & fflags::EXTRA_SCALAR, 0);
                return extra.deref_value(0).unwrap();
            }
            if caller.flags & fflags::EXTRA_SCALAR != 0 {
                return caller.slots.last().unwrap().clone();
            }
            assert_eq!(caller.num_args, 1);
            caller.slots[0].clone()
        });
        assert_eq!(
            vm.run_direct(
                r#"
            function probe($x) { return frame_probe(); }
            echo probe(1), probe(1, 2), probe(1, "three"), probe(4);
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"12three4");
    }

    #[test]
    fn live_user_frames_borrow_the_exact_declaration() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        install_probe(&mut vm, |vm, _| {
            let frame = &vm.frames[vm.frames.len() - 2];
            let func = frame.func.as_func_ref();
            assert_ne!(frame.flags & fflags::BORROWED_FUNC, 0);
            let kind = if let Some(object) = &frame.closure {
                assert_eq!(
                    Vm::closure_data(object, |c| FuncRef::ptr_eq(&c.func, func)),
                    Some(true)
                );
                3
            } else if let Some(scope) = frame.scope_entry() {
                assert!(FuncRef::ptr_eq(&scope.methods[func.name.as_bytes()], func));
                2
            } else {
                assert!(FuncRef::ptr_eq(&vm.functions[func.name.as_bytes()], func));
                1
            };
            Zval::Long(kind)
        });
        let code = r#"
            function plain() { return frame_probe(); }
            class Test {
                function method() { return frame_probe(); }
                static function stat() { return frame_probe(); }
            }
            $o = new Test;
            $f = function () { return frame_probe(); };
            for ($i = 0; $i < 3; ++$i) {
                echo plain(), $o->method(), Test::stat(), $f();
            }
        "#;
        assert_eq!(vm.run_direct(code), 0);
        assert_eq!(vm.take_output(), b"122312231223");
    }

    #[test]
    fn detached_snapshot_and_trampoline_outlive_the_vm() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.push_trampoline_frame_strict(ZStr::from("attribute.php"), 42, true);
        let trampoline = vm.frames.pop().unwrap();
        let weak = trampoline.func.as_func_ref().downgrade();
        let mut frame =
            Frame::new_borrowed(trampoline.func.as_func_ref(), ValueBuffer::new(), None);
        frame.ip = 1;
        let snapshot = frame.clone();
        drop(frame);
        drop(vm);
        assert_eq!(trampoline.line(), 42);
        drop(trampoline);
        assert_eq!(snapshot.line(), 42);
        assert!(weak.upgrade().is_some());
        drop(snapshot);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn include_and_eval_own_code_through_exception_unwind() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        install_probe(&mut vm, |vm, _| {
            let frame = &vm.frames[vm.frames.len() - 2];
            assert_eq!(frame.flags & fflags::BORROWED_FUNC, 0);
            assert!(frame.oa().is_some());
            assert_eq!(frame.oa().unwrap().filename.as_bytes(), b"probe.php");
            Zval::Long((frame.flags & fflags::SHARED_SYMBOLS) as i64)
        });
        assert!(vm.start_request());
        for (is_eval, flag) in [(false, fflags::INCLUDE), (true, fflags::EVAL)] {
            let code = b"<?php try { throw new Exception; } finally { echo frame_probe(); }";
            assert!(
                vm.exec_include(0, code, &ZStr::from("probe.php"), is_eval)
                    .is_none()
            );
            assert!(vm.exception.take().is_some());
            assert_eq!(vm.frames.len(), 1);
            assert_eq!(vm.take_output(), flag.to_string().as_bytes());
            vm.capture_output();
        }
        vm.shutdown();
    }

    #[test]
    fn suspended_generator_owns_code_independently_of_reflection_metadata() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.execute_source(
            b"<?php function suspend_me() { yield 42; } $g = suspend_me(); $g->current();",
            b"suspend.php",
            false,
            true,
        );
        let Some(Zval::Obj(generator)) = vm.var_get(0, b"g") else {
            panic!()
        };
        let mut extra = generator.extra.borrow_mut();
        let crate::object::Extra::Generator(data) = &mut *extra else {
            panic!()
        };
        assert_eq!(data.state, super::super::generator::GenState::Suspended);
        let frame = data.frame.take().unwrap();
        assert_eq!(frame.flags & fflags::BORROWED_FUNC, 0);
        let weak = data.func.take().unwrap().downgrade();
        drop(extra);
        drop(generator);
        vm.shutdown();
        drop(vm);
        assert_eq!(frame.func.name.as_bytes(), b"suspend_me");
        assert_eq!(frame.oa().unwrap().filename.as_bytes(), b"suspend.php");
        assert!(weak.upgrade().is_some());
        drop(frame);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn compact_scopes_preserve_class_zero_and_distinct_bindings() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let mut frame = Frame::with_slots_and_scope(vm.dummy_func(), ValueBuffer::new(), Some(0));
        assert_eq!(frame.scope(), Some(0));
        assert_eq!(frame.called_scope(), None);
        frame.set_called_scope(Some(1));
        let snapshot = frame.clone();
        frame.set_scope(None);
        frame.set_called_scope(Some(0));
        assert_eq!(
            (snapshot.scope(), snapshot.called_scope()),
            (Some(0), Some(1))
        );
        assert_eq!((frame.scope(), frame.called_scope()), (None, Some(0)));
    }

    #[test]
    fn call_and_frame_buffer_layouts() {
        #[cfg(target_pointer_width = "64")]
        {
            assert!(size_of::<super::Call>() <= 104);
            assert_eq!(size_of::<FrameFunc>(), 8);
            assert_eq!(size_of::<FrameScope>(), 4);
            assert_eq!(size_of::<Frame>(), 128);
            assert_eq!(align_of::<super::Call>(), 8);
            assert_eq!(align_of::<super::Frame>(), 8);
        }
    }
}
