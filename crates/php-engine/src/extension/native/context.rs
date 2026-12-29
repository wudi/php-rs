use super::{
    NativeModule,
    abi::*,
    runtime::{self, Process, Request, Resource},
};
use crate::args::ArgumentValues;
use crate::array::ArrayHandle;
use crate::array::{Key, ZArray};
use crate::extension::{ProcessContext, RequestState};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
type Result<T = ()> = std::result::Result<T, Status>;
static IDS: AtomicU64 = AtomicU64::new(1);
fn identity() -> Result<u64> {
    IDS.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| HOST_FAILURE)
}
thread_local! {
    static ACTIVE:RefCell<Vec<Active>>=const{RefCell::new(Vec::new())};
    static BLOCKED:Cell<u32>=const{Cell::new(0)};
}
pub(super) fn without_api<T>(operation: impl FnOnce() -> T) -> T {
    struct Block;
    impl Drop for Block {
        fn drop(&mut self) {
            BLOCKED.with(|depth| depth.set(depth.get() - 1));
        }
    }
    BLOCKED.with(|depth| depth.set(depth.get() + 1));
    let _block = Block;
    operation()
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Process,
    Request,
    Function,
    Cleanup,
    StartupIni,
    Ini,
}
pub(super) struct Context {
    vm: *mut std::ffi::c_void,
    process: *const ProcessContext<'static>,
    pub module: &'static NativeModule,
    state: Option<Rc<RequestState>>,
    request: Option<Rc<Request>>,
    args: ArgumentValues,
    argument_count: u32,
    this: Option<ZObj>,
    values: HashMap<Value, Zval>,
    strings: Vec<ZStr>,
    phase: Phase,
    pub return_value: Option<Zval>,
    poisoned: bool,
}
impl Context {
    pub fn process(module: &'static NativeModule, process: &ProcessContext<'_>) -> Self {
        Self {
            vm: std::ptr::null_mut(),
            process: (process as *const ProcessContext<'_>).cast(),
            module,
            state: None,
            request: None,
            args: ArgumentValues::default(),
            argument_count: 0,
            this: None,
            values: HashMap::new(),
            strings: Vec::new(),
            phase: Phase::Process,
            return_value: None,
            poisoned: false,
        }
    }
    pub fn request(
        vm: &Vm,
        module: &'static NativeModule,
        data: Option<(Rc<RequestState>, Rc<Request>)>,
        args: ArgumentValues,
        phase: Phase,
    ) -> Self {
        let this = if phase == Phase::Function {
            vm.frames.last().and_then(|frame| frame.this.clone())
        } else {
            None
        };
        let argument_count = if phase == Phase::Function {
            vm.frames.last().map_or(0, |frame| frame.num_args)
        } else {
            0
        };
        let (state, request) = data.map_or((None, None), |(state, request)| {
            (Some(state), Some(request))
        });
        Self {
            vm: std::ptr::null_mut(),
            process: std::ptr::null(),
            module,
            state,
            request,
            args,
            argument_count,
            this,
            values: HashMap::new(),
            strings: Vec::new(),
            phase,
            return_value: None,
            poisoned: false,
        }
    }
    fn vm(&mut self) -> Result<&mut Vm<'_>> {
        // SAFETY: the foreign invocation registers this pointer only while
        // its execution wrapper lives. A suspended wrapper may have no state.
        let vm = unsafe { self.vm.cast::<Vm<'_>>().as_mut() }.ok_or(WRONG_PHASE)?;
        if vm.active_state().is_none() {
            return Err(INVALID_CONTEXT);
        }
        Ok(vm)
    }
    fn put(&mut self, value: Zval) -> Result<Value> {
        if self.vm.is_null() {
            return Err(WRONG_PHASE);
        }
        let id = identity()?;
        self.values.insert(id, value);
        Ok(id)
    }
    fn get(&self, id: Value) -> Result<Zval> {
        if self.vm.is_null() {
            return Err(WRONG_PHASE);
        }
        self.values.get(&id).cloned().ok_or(INVALID_HANDLE)
    }
    fn object(&self, id: Value) -> Result<ZObj> {
        match self.get(id)?.deref() {
            Zval::Obj(object) => Ok(object),
            _ => Err(TYPE_ERROR),
        }
    }
    fn array(&self, id: Value) -> Result<ArrayHandle> {
        match self.get(id)?.deref() {
            Zval::Arr(array) => Ok(array),
            _ => Err(TYPE_ERROR),
        }
    }
    fn arguments(&self, id: Value) -> Result<ArrayHandle> {
        if id == 0 {
            Ok(ArrayHandle::new(ZArray::new()))
        } else {
            self.array(id)
        }
    }
    fn ready(&mut self) -> Result {
        if self.phase == Phase::StartupIni {
            return Err(WRONG_PHASE);
        }
        let vm = self.vm()?;
        if vm.frames.is_empty() {
            return Err(WRONG_PHASE);
        }
        if vm.exception.is_some() {
            Err(EXCEPTION)
        } else if vm.bailout || vm.exiting {
            Err(BAILOUT)
        } else {
            Ok(())
        }
    }
    fn completed(&mut self) -> Result {
        let vm = self.vm()?;
        if vm.exception.is_some() {
            Err(EXCEPTION)
        } else if vm.bailout || vm.exiting {
            Err(BAILOUT)
        } else {
            Ok(())
        }
    }
    fn edit_array(&mut self, id: Value, operation: impl FnOnce(&mut ZArray) -> Result) -> Result {
        let original = self.get(id)?;
        let Zval::Arr(mut array) = original.deref() else {
            return Err(TYPE_ERROR);
        };
        operation(ArrayHandle::make_mut(&mut array))?;
        let value = Zval::Arr(array);
        if let Zval::Ref(reference) = original {
            self.vm()?.assign_to_typed_ref(&reference, value);
            self.completed()
        } else {
            self.values.insert(id, value);
            Ok(())
        }
    }
    fn resource(&self, object: &ZObj) -> Result {
        object
            .native::<Resource, _>(|data| std::ptr::eq(data.module, self.module))
            .filter(|&same| same)
            .map(|_| ())
            .ok_or(TYPE_ERROR)
    }
}
struct Active {
    id: Env,
    owner: u64,
    context: *mut Context,
    frame: Option<(*mut std::ffi::c_void, usize)>,
    busy: bool,
}

pub(super) fn invoke(
    context: &mut Context,
    vm: Option<&mut Vm>,
    operation: impl FnOnce(Env) -> Status,
) -> Status {
    let Ok(id) = identity() else {
        return HOST_FAILURE;
    };
    // Bind a request while the caller can still lend the VM directly. The
    // argument store identity validates callbacks across out-of-order resumes.
    // Preserve the previous zero-argument reservation and its accounting.
    let (owner, frame) = if let Some(vm) = vm {
        let frame = vm.frames.last_mut().map(|frame| {
            let args = &mut frame.cold_mut().args;
            if args.capacity() == 0 {
                args.reserve_exact(1);
            }
            args.identity()
        });
        let owner = vm.request_identity;
        context.vm = std::ptr::from_mut(vm).cast();
        (owner, frame.map(|key| (context.vm, key)))
    } else {
        (0, None)
    };
    struct Scope(Env);
    impl Drop for Scope {
        fn drop(&mut self) {
            let _ =
                ACTIVE.try_with(|active| active.borrow_mut().retain(|entry| entry.id != self.0));
        }
    }
    if ACTIVE
        .try_with(|active| {
            active.borrow_mut().push(Active {
                id,
                owner,
                context,
                frame,
                busy: false,
            })
        })
        .is_err()
    {
        context.vm = std::ptr::null_mut();
        return INVALID_CONTEXT;
    }
    let scope = Scope(id);
    let status = operation(id);
    drop(scope);
    context.vm = std::ptr::null_mut();
    if context.poisoned {
        HOST_FAILURE
    } else {
        status
    }
}

pub(crate) fn invalidate_request(owner: u64) {
    let _ = ACTIVE.try_with(|active| active.borrow_mut().retain(|entry| entry.owner != owner));
}

fn guard(env: Env, operation: impl FnOnce(&mut Context) -> Result) -> Status {
    if BLOCKED.with(|depth| depth.get() != 0) {
        return INVALID_CONTEXT;
    }
    let pointer = ACTIVE
        .try_with(|active| {
            let mut active = active.borrow_mut();
            let last_id = active.last().map(|entry| entry.id);
            let entry = active.iter_mut().find(|entry| entry.id == env)?;
            // Do not even inspect Context/Vm while an API operation borrows it.
            // PHP callbacks may suspend and resume fibres in a different order.
            if entry.busy {
                return None;
            }
            match entry.frame {
                Some((vm, key)) => {
                    // The registered wrapper can be suspended. Check for its
                    // state before inspecting the frame that owns this handle.
                    let state = unsafe { &*vm.cast::<Vm<'_>>() }.active_state()?;
                    if state
                        .frames
                        .last()
                        .and_then(|frame| frame.args())
                        .map(|args| args.identity())
                        != Some(key)
                    {
                        return None;
                    }
                }
                None if last_id != Some(env) => return None,
                None => {}
            }
            entry.busy = true;
            Some(entry.context)
        })
        .ok()
        .flatten();
    let Some(pointer) = pointer else {
        return INVALID_CONTEXT;
    };
    struct Busy(Env);
    impl Drop for Busy {
        fn drop(&mut self) {
            let _ = ACTIVE.try_with(|active| {
                if let Some(entry) = active
                    .borrow_mut()
                    .iter_mut()
                    .find(|entry| entry.id == self.0)
                {
                    entry.busy = false;
                }
            });
        }
    }
    let _busy = Busy(env);
    let context = unsafe { &mut *pointer };
    if context.poisoned {
        return HOST_FAILURE;
    }
    if !context.vm.is_null() {
        let Some(state) = (unsafe { &*context.vm.cast::<Vm<'_>>() }).active_state() else {
            return INVALID_CONTEXT;
        };
        if state.abandoning {
            return BAILOUT;
        }
    }
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(context))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => {
            context.poisoned = true;
            if let Ok(vm) = context.vm() {
                vm.bailout = true;
                vm.exiting = true;
                vm.exit_status = 255;
            }
            HOST_FAILURE
        }
    }
}

unsafe fn input<'a>(span: Bytes) -> Result<&'a [u8]> {
    if span.len > isize::MAX as usize || (span.len != 0 && span.data.is_null()) {
        return Err(INVALID_ARGUMENT);
    }
    Ok(if span.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(span.data, span.len) }
    })
}
unsafe fn out<T: Copy>(pointer: *mut T, value: T) -> Result {
    if pointer.is_null() || !(pointer as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return Err(INVALID_ARGUMENT);
    }
    unsafe { pointer.write(value) };
    Ok(())
}
fn key(value: Zval) -> Result<Key> {
    match value.deref() {
        Zval::Long(index) => Ok(Key::Int(index)),
        Zval::Str(name) => Ok(Key::from_bytes(name.as_bytes())),
        _ => Err(TYPE_ERROR),
    }
}
extern "C" fn get_arg(env: Env, index: u32, result: *mut Value) -> Status {
    guard(env, |c| {
        let value = c.args.get(index as usize).cloned().ok_or(NOT_FOUND)?;
        let value = c.put(value)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn get_this(env: Env, result: *mut Value) -> Status {
    guard(env, |c| {
        let object = c.this.clone().ok_or(NOT_FOUND)?;
        let value = c.put(Zval::Obj(object))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn make_null(env: Env, result: *mut Value) -> Status {
    guard(env, |c| {
        let value = c.put(Zval::Null)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn make_bool(env: Env, value: u32, result: *mut Value) -> Status {
    guard(env, |c| {
        if value > 1 {
            return Err(INVALID_ARGUMENT);
        }
        let value = c.put(Zval::Bool(value != 0))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn make_int(env: Env, value: i64, result: *mut Value) -> Status {
    guard(env, |c| {
        let value = c.put(Zval::Long(value))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn make_float(env: Env, value: f64, result: *mut Value) -> Status {
    guard(env, |c| {
        let value = c.put(Zval::Double(value))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn make_bytes(env: Env, bytes: Bytes, result: *mut Value) -> Status {
    guard(env, |context| {
        context.vm()?;
        let bytes = unsafe { input(bytes)? };
        if crate::mem::demand_string(bytes.len().saturating_add(24)) {
            return Err(BAILOUT);
        }
        let value = context.put(Zval::Str(ZStr::from_slice(bytes)))?;
        unsafe { out(result, value) }
    })
}

extern "C" fn value_kind(env: Env, value: Value, result: *mut u32) -> Status {
    guard(env, |c| {
        let kind = match c.get(value)?.deref() {
            Zval::Null => 0,
            Zval::Bool(_) => 1,
            Zval::Long(_) => 2,
            Zval::Double(_) => 3,
            Zval::Str(_) => 4,
            Zval::Arr(_) => 5,
            Zval::Obj(_) => 6,
            Zval::Resource(_) => 7,
            _ => 8,
        };
        unsafe { out(result, kind) }
    })
}
extern "C" fn get_bool(env: Env, value: Value, result: *mut u32) -> Status {
    guard(env, |c| {
        let Zval::Bool(value) = c.get(value)?.deref() else {
            return Err(TYPE_ERROR);
        };
        unsafe { out(result, u32::from(value)) }
    })
}
extern "C" fn get_int(env: Env, value: Value, result: *mut i64) -> Status {
    guard(env, |c| {
        let Zval::Long(value) = c.get(value)?.deref() else {
            return Err(TYPE_ERROR);
        };
        unsafe { out(result, value) }
    })
}
extern "C" fn get_float(env: Env, value: Value, result: *mut f64) -> Status {
    guard(env, |c| {
        let Zval::Double(value) = c.get(value)?.deref() else {
            return Err(TYPE_ERROR);
        };
        unsafe { out(result, value) }
    })
}
extern "C" fn get_bytes(env: Env, value: Value, result: *mut Bytes) -> Status {
    guard(env, |c| {
        let Zval::Str(value) = c.get(value)?.deref() else {
            return Err(TYPE_ERROR);
        };
        let bytes = Bytes {
            data: value.as_bytes().as_ptr(),
            len: value.len(),
        };
        c.strings.push(value);
        unsafe { out(result, bytes) }
    })
}
extern "C" fn array_new(env: Env, result: *mut Value) -> Status {
    guard(env, |c| {
        let value = c.put(Zval::new_arr())?;
        unsafe { out(result, value) }
    })
}
extern "C" fn array_len(env: Env, value: Value, result: *mut usize) -> Status {
    guard(env, |c| unsafe { out(result, c.array(value)?.len()) })
}
extern "C" fn array_get(env: Env, array: Value, index: Value, result: *mut Value) -> Status {
    guard(env, |c| {
        let key = key(c.get(index)?)?;
        let value = c.array(array)?.query(&key, Zval::clone).ok_or(NOT_FOUND)?;
        let value = c.put(value)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn array_set(env: Env, array: Value, index: Value, value: Value) -> Status {
    guard(env, |c| {
        let key = key(c.get(index)?)?;
        let value = c.get(value)?;
        c.edit_array(array, |array| {
            array.set(key, value);
            Ok(())
        })
    })
}
extern "C" fn array_push(env: Env, array: Value, value: Value) -> Status {
    guard(env, |c| {
        let value = c.get(value)?;
        c.edit_array(array, |array| {
            array.push(value).map(|_| ()).ok_or(INVALID_ARGUMENT)
        })
    })
}
extern "C" fn ref_set(env: Env, reference: Value, value: Value) -> Status {
    guard(env, |c| {
        let Zval::Ref(reference) = c.get(reference)? else {
            return Err(TYPE_ERROR);
        };
        let value = c.get(value)?.deref();
        c.vm()?.assign_to_typed_ref(&reference, value);
        c.completed()
    })
}
extern "C" fn call(env: Env, callable: Value, arguments: Value, result: *mut Value) -> Status {
    guard(env, |c| {
        c.ready()?;
        let callable = c.get(callable)?;
        let arguments = c.arguments(arguments)?;
        let value = c.vm()?.call_value_named(&callable, &arguments);
        c.completed()?;
        let value = c.put(value.ok_or(TYPE_ERROR)?)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn throw_error(env: Env, class: Bytes, message: Bytes) -> Status {
    guard(env, |c| {
        let class = std::str::from_utf8(unsafe { input(class)? })
            .map_err(|_| INVALID_ARGUMENT)?
            .to_owned();
        let message = unsafe { input(message)? }.to_vec();
        let vm = c.vm()?;
        if vm.exception.is_some() {
            return Err(EXCEPTION);
        }
        let entry = vm.find_class_noload(class.as_bytes()).ok_or(NOT_FOUND)?;
        let throwable = vm.find_class_noload(b"Throwable").ok_or(HOST_FAILURE)?;
        if !entry.instance_of(&throwable)
            || entry.is_interface()
            || entry.is_trait()
            || entry.flags
                & (crate::class::cflags::ABSTRACT | crate::class::cflags::IMPLICIT_ABSTRACT)
                != 0
        {
            return Err(TYPE_ERROR);
        }
        vm.throw_error_bytes(&class, &message);
        if vm.exception.is_some() {
            Ok(())
        } else {
            Err(HOST_FAILURE)
        }
    })
}
extern "C" fn exception_get(env: Env, result: *mut Value) -> Status {
    guard(env, |c| {
        let exception = c.vm()?.exception.clone().ok_or(NOT_FOUND)?;
        let value = c.put(Zval::Obj(exception))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn exception_clear(env: Env) -> Status {
    guard(env, |c| {
        c.vm()?.exception = None;
        Ok(())
    })
}
extern "C" fn retain(env: Env, value: Value, result: *mut Value) -> Status {
    guard(env, |c| {
        let value = c.get(value)?;
        let state = c.state.clone().ok_or(WRONG_PHASE)?;
        let request = c.request.clone().ok_or(WRONG_PHASE)?;
        let id = identity()?;
        let retained = state.retain(value).map_err(|_| WRONG_PHASE)?;
        request.retained.borrow_mut().insert(id, retained);
        unsafe { out(result, id) }
    })
}
extern "C" fn retained_get(env: Env, reference: Value, result: *mut Value) -> Status {
    guard(env, |c| {
        let state = c.state.clone().ok_or(WRONG_PHASE)?;
        let request = c.request.clone().ok_or(WRONG_PHASE)?;
        let reference = request
            .retained
            .borrow()
            .get(&reference)
            .copied()
            .ok_or(INVALID_HANDLE)?;
        let value = state.get(reference).map_err(|_| INVALID_HANDLE)?;
        let value = c.put(value)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn retained_release(env: Env, reference: Value) -> Status {
    guard(env, |c| {
        let state = c.state.clone().ok_or(WRONG_PHASE)?;
        let request = c.request.clone().ok_or(WRONG_PHASE)?;
        let reference = request
            .retained
            .borrow_mut()
            .remove(&reference)
            .ok_or(INVALID_HANDLE)?;
        state.release(reference).map_err(|_| INVALID_HANDLE)
    })
}
extern "C" fn object_new(env: Env, class: Bytes, arguments: Value, result: *mut Value) -> Status {
    guard(env, |c| {
        c.ready()?;
        let name = ZStr::from_slice(unsafe { input(class)? });
        let arguments = c.arguments(arguments)?;
        let vm = c.vm()?;
        let class = vm.find_class(name.as_bytes()).ok_or(NOT_FOUND)?;
        if let Some(constructor) = &class.magic.ctor {
            let scope = vm.frames.last().and_then(|frame| frame.scope_entry());
            let owner = constructor.scope.map(crate::class::class_by_id);
            let private = constructor.flags & crate::func::acc::PRIVATE != 0;
            let protected = constructor.flags & crate::func::acc::PROTECTED != 0;
            let allowed = match (scope, owner) {
                (Some(scope), Some(owner)) => {
                    if private {
                        scope.id == owner.id
                    } else {
                        scope.instance_of(&owner) || owner.instance_of(&scope)
                    }
                }
                _ => false,
            };
            if (private || protected) && !allowed {
                vm.plain_error(format!(
                    "Call to non-public {}::__construct()",
                    class.name.c_str()
                ));
                return Err(EXCEPTION);
            }
        }
        let object = vm.instantiate(&class).ok_or(EXCEPTION)?;
        if let Some(constructor) = class.magic.ctor.clone() {
            vm.call_method_func_named(object.clone(), constructor, &arguments);
        }
        c.completed()?;
        let value = c.put(Zval::Obj(object))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn property_get(env: Env, object: Value, name: Bytes, result: *mut Value) -> Status {
    guard(env, |c| {
        c.ready()?;
        let object = c.object(object)?;
        let name = ZStr::from_slice(unsafe { input(name)? });
        let vm = c.vm()?;
        let scope = vm.frames.last().and_then(|frame| frame.scope_entry());
        let value = vm.read_property(&object, &name, scope.as_ref(), false);
        c.completed()?;
        let value = c.put(value)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn property_set(env: Env, object: Value, name: Bytes, value: Value) -> Status {
    guard(env, |c| {
        c.ready()?;
        let object = c.object(object)?;
        let name = ZStr::from_slice(unsafe { input(name)? });
        let value = c.get(value)?;
        let vm = c.vm()?;
        let frame = vm.frames.len().checked_sub(1).ok_or(WRONG_PHASE)?;
        vm.write_property(frame, &object, &name, value);
        c.completed()
    })
}
extern "C" fn resource_attach(
    env: Env,
    object: Value,
    pointer: *mut c_void,
    finalize: Option<Finalize>,
) -> Status {
    guard(env, |c| {
        let object = c.object(object)?;
        let request = c.request.clone().ok_or(WRONG_PHASE)?;
        // An unsuccessful attachment leaves the C pointer owned by its caller.
        let resource = Resource {
            request,
            module: c.module,
            pointer,
            finalize: None,
            clone: None,
            values: Vec::new(),
        };
        // Borrowed/finalized/occupied checks happen before transferring ownership.
        if object.attach_native(resource).is_err() {
            return Err(INVALID_ARGUMENT);
        }
        object
            .native::<Resource, _>(|data| data.finalize = finalize)
            .ok_or(HOST_FAILURE)?;
        Ok(())
    })
}
extern "C" fn resource_get(env: Env, object: Value, result: *mut *mut c_void) -> Status {
    guard(env, |c| {
        let object = c.object(object)?;
        c.resource(&object)?;
        let pointer = object
            .native::<Resource, _>(|data| data.pointer)
            .ok_or(TYPE_ERROR)?;
        unsafe { out(result, pointer) }
    })
}
extern "C" fn resource_value_get(
    env: Env,
    object: Value,
    index: usize,
    result: *mut Value,
) -> Status {
    guard(env, |c| {
        let object = c.object(object)?;
        c.resource(&object)?;
        let value = object
            .native::<Resource, _>(|data| data.values.get(index).cloned())
            .flatten()
            .ok_or(NOT_FOUND)?;
        let value = c.put(value)?;
        unsafe { out(result, value) }
    })
}
extern "C" fn resource_value_set(env: Env, object: Value, index: usize, value: Value) -> Status {
    guard(env, |c| {
        if index > 65535 {
            return Err(INVALID_ARGUMENT);
        }
        let object = c.object(object)?;
        c.resource(&object)?;
        let value = c.get(value)?;
        object
            .native::<Resource, _>(|data| {
                if index >= data.values.len() {
                    data.values.resize(index + 1, Zval::Null);
                }
                data.values[index] = value;
            })
            .ok_or(TYPE_ERROR)?;
        Ok(())
    })
}
extern "C" fn module_data(env: Env, module: Bytes, which: u32, result: *mut *mut c_void) -> Status {
    guard(env, |c| {
        let name = unsafe { input(module)? };
        let pointer = if which == 0 {
            let state = if c.process.is_null() {
                c.vm()?.extension_registry().process_state::<Process>(name)
            } else {
                unsafe { &*c.process }.state::<Process>(name)
            }
            .map_err(|_| NOT_FOUND)?
            .ok_or(NOT_FOUND)?;
            state.with(|data| data.pointer)
        } else if which == 1 {
            let vm = c.vm()?;
            let owner = vm
                .extension_registry()
                .find(name)
                .and_then(|definition| definition.native)
                .ok_or(NOT_FOUND)?;
            runtime::request(vm, owner)
                .map_err(|_| NOT_FOUND)?
                .1
                .pointer
                .get()
        } else {
            return Err(INVALID_ARGUMENT);
        };
        unsafe { out(result, pointer) }
    })
}
extern "C" fn collect_cycles(env: Env, result: *mut i64) -> Status {
    guard(env, |c| {
        c.ready()?;
        let count = c.vm()?.gc_collect_cycles();
        c.completed()?;
        unsafe { out(result, count) }
    })
}
extern "C" fn set_return(env: Env, value: Value) -> Status {
    guard(env, |c| {
        if c.phase != Phase::Function {
            return Err(WRONG_PHASE);
        }
        c.return_value = Some(c.get(value)?);
        Ok(())
    })
}
extern "C" fn release_value(env: Env, value: Value) -> Status {
    guard(env, |c| {
        c.values.remove(&value).ok_or(INVALID_HANDLE)?;
        Ok(())
    })
}

extern "C" fn exception_throw(env: Env, value: Value) -> Status {
    guard(env, |context| {
        let object = context.object(value)?;
        let vm = context.vm()?;
        let throwable = vm.find_class_noload(b"Throwable").ok_or(HOST_FAILURE)?;
        if !object.ce().instance_of(&throwable) {
            return Err(TYPE_ERROR);
        }
        vm.throw(object);
        Ok(())
    })
}

extern "C" fn write_output(env: Env, bytes: Bytes) -> Status {
    guard(env, |context| {
        context.ready()?;
        let bytes = {
            let _native = crate::mem::pause();
            unsafe { input(bytes)? }.to_vec()
        };
        context.vm()?.output_write(&bytes);
        context.completed()
    })
}
extern "C" fn object_allocate(env: Env, name: Bytes, result: *mut Value) -> Status {
    guard(env, |context| {
        context.ready()?;
        let name = ZStr::from_slice(unsafe { input(name)? });
        let module = context.module;
        let vm = context.vm()?;
        let class = vm.find_class(name.as_bytes()).ok_or(NOT_FOUND)?;
        let owned = class
            .builtin
            .is_some_and(|handlers| module.classes.contains_key(handlers.name));
        if !owned
            || class.flags
                & (crate::class::cflags::INTERFACE
                    | crate::class::cflags::TRAIT
                    | crate::class::cflags::ENUM
                    | crate::class::cflags::ABSTRACT
                    | crate::class::cflags::IMPLICIT_ABSTRACT)
                != 0
        {
            return Err(TYPE_ERROR);
        }
        let object = vm.instantiate_raw(&class);
        context.completed()?;
        let value = context.put(Zval::Obj(object))?;
        unsafe { out(result, value) }
    })
}
extern "C" fn get_arg_count(env: Env, result: *mut u32) -> Status {
    guard(env, |context| {
        context.vm()?;
        unsafe { out(result, context.argument_count) }
    })
}

extern "C" fn get_ini(env: Env, name: Bytes, result: *mut Value) -> Status {
    guard(env, |context| {
        let name = unsafe { input(name)? };
        let vm = context.vm()?;
        if !vm.extension_registry().ini_available(name) {
            return Err(NOT_FOUND);
        }
        let value = if vm.extension_registry().ini_definition(name).is_some() {
            let master = vm
                .native_ini
                .masters
                .get(std::str::from_utf8(name).map_err(|_| INVALID_ARGUMENT)?)
                .ok_or(NOT_FOUND)?;
            vm.ini
                .get(name)
                .cloned()
                .or_else(|| master.clone())
                .map_or(Zval::Null, Zval::Str)
        } else {
            let value = vm
                .ini
                .get(name)
                .cloned()
                .or_else(|| crate::builtins::errfuncs::ini_default(name).map(ZStr::from))
                .ok_or(NOT_FOUND)?;
            Zval::Str(value)
        };
        let value = context.put(value)?;
        unsafe { out(result, value) }
    })
}

pub(super) static API: Api = Api {
    abi_version: 1,
    struct_size: std::mem::size_of::<Api>() as u32,
    get_arg,
    get_this,
    make_null,
    make_bool,
    make_int,
    make_float,
    make_bytes,
    value_kind,
    get_bool,
    get_int,
    get_float,
    get_bytes,
    array_new,
    array_len,
    array_get,
    array_set,
    array_push,
    ref_set,
    call,
    throw_error,
    exception_get,
    exception_clear,
    retain,
    retained_get,
    retained_release,
    object_new,
    property_get,
    property_set,
    resource_attach,
    resource_get,
    resource_value_get,
    resource_value_set,
    module_data,
    collect_cycles,
    set_return,
    release_value,
    exception_throw,
    write_output,
    object_allocate,
    get_arg_count,
    get_ini,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::{ExtensionDefinition, ExtensionRegistry};
    extern "C" fn panicking_api(env: Env) -> Status {
        guard(env, |_| panic!("synthetic host API panic"))
    }
    #[test]
    fn host_panics_return_a_poisoned_status_without_crossing_the_c_boundary() {
        let module = Box::leak(Box::new(NativeModule {
            name: "panic_boundary",
            version: "1",
            functions: HashMap::new(),
            classes: HashMap::new(),
            ini: HashMap::new(),
            process_initialize: None,
            process_finalize: None,
            request_initialize: None,
            request_finalize: None,
            request_shutdown: None,
            post_shutdown: None,
            definition: ExtensionDefinition::new("panic_boundary"),
        }));
        let registry = ExtensionRegistry::new([module.definition]).unwrap();
        let process = ProcessContext {
            registry: &registry,
            module: &registry.definitions()[0],
        };
        let mut context = Context::process(module, &process);
        let status = invoke(&mut context, None, |env| {
            assert_eq!(panicking_api(env), HOST_FAILURE);
            let mut value = 0;
            assert_eq!(make_null(env, &mut value), HOST_FAILURE);
            OK
        });
        assert_eq!(status, HOST_FAILURE);
        assert!(ACTIVE.with(|active| active.borrow().is_empty()));
    }
}
