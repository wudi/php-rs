use super::{ClassHooks, NativeModule, abi, context};
use crate::args::{ArgumentValues, Arguments as CallArgs};
use crate::extension::{
    IniStage, ProcessContext, ProcessData, ProcessState, RequestState, RetainedValue,
};
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

pub(super) struct Process {
    pub module: &'static NativeModule,
    pub pointer: *mut c_void,
}
// The ABI requires a thread-safe module. Only the module dereferences its data.
unsafe impl Send for Process {}
unsafe impl Sync for Process {}
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(free) = self.module.process_finalize {
            context::without_api(|| unsafe { free(self.pointer) });
        }
    }
}
pub(super) struct Request {
    pub process: ProcessState<Process>,
    pub pointer: Cell<*mut c_void>,
    pub retained: RefCell<HashMap<u64, RetainedValue>>,
    module: &'static NativeModule,
}
impl Drop for Request {
    fn drop(&mut self) {
        if let Some(free) = self.module.request_finalize {
            context::without_api(|| unsafe { free(self.pointer.get()) });
        }
    }
}
pub(super) struct Resource {
    pub request: Rc<Request>,
    pub module: &'static NativeModule,
    pub pointer: *mut c_void,
    pub finalize: Option<abi::Finalize>,
    pub clone: Option<abi::CloneResource>,
    pub values: Vec<Zval>,
}
impl NativeData for Resource {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for value in &self.values {
            visit(value);
        }
    }
}
impl Drop for Resource {
    fn drop(&mut self) {
        if let Some(free) = self.finalize {
            context::without_api(|| unsafe { free(self.pointer) });
        }
    }
}
pub(crate) fn initialize_process(
    module: &'static NativeModule,
    ctx: &ProcessContext<'_>,
) -> Result<ProcessData, String> {
    let mut data = Process {
        module,
        pointer: std::ptr::null_mut(),
    };
    if let Some(initialize) = module.process_initialize {
        let mut context = context::Context::process(module, ctx);
        let status = context::invoke(&mut context, None, |env| unsafe {
            initialize(env, &mut data.pointer)
        });
        if status != abi::OK {
            return Err(format!(
                "native process initialization failed (status {status})"
            ));
        }
    }
    Ok(ProcessData::new(|| data))
}
pub(super) fn request(
    vm: &mut Vm,
    module: &'static NativeModule,
) -> Result<(Rc<RequestState>, Rc<Request>), u32> {
    let state = vm
        .extension_state(module.name.as_bytes())
        .map_err(|_| abi::WRONG_PHASE)?;
    let data = state
        .data::<Request>()
        .map_err(|_| abi::HOST_FAILURE)?
        .ok_or(abi::WRONG_PHASE)?;
    Ok((state, data))
}
pub(crate) fn start_request(vm: &mut Vm, module: &'static NativeModule) -> Result<(), String> {
    let state = vm
        .extension_state(module.name.as_bytes())
        .map_err(|e| e.to_string())?;
    let process = vm
        .extension_registry()
        .process_state::<Process>(module.name.as_bytes())
        .map_err(|e| e.to_string())?
        .ok_or("native persistent state is unavailable")?;
    let data = state
        .initialize(Request {
            process,
            pointer: Cell::new(std::ptr::null_mut()),
            retained: RefCell::new(HashMap::new()),
            module,
        })
        .map_err(|e| e.to_string())?;
    if let Some(initialize) = module.request_initialize {
        let mut context = context::Context::request(
            vm,
            module,
            Some((state, data.clone())),
            ArgumentValues::default(),
            context::Phase::Request,
        );
        let status = context::invoke(&mut context, Some(vm), |env| unsafe {
            initialize(env, data.pointer.as_ptr())
        });
        if status != abi::OK {
            return Err(format!(
                "native request initialization failed (status {status})"
            ));
        }
    }
    Ok(())
}
pub(crate) fn shutdown_request(vm: &mut Vm, module: &'static NativeModule, post: bool) {
    let callback = if post {
        module.post_shutdown
    } else {
        module.request_shutdown
    };
    let Some(callback) = callback else { return };
    let Ok(data) = request(vm, module) else {
        return;
    };
    let mut context = context::Context::request(
        vm,
        module,
        Some(data),
        ArgumentValues::default(),
        context::Phase::Cleanup,
    );
    let status = context::invoke(&mut context, Some(vm), |env| unsafe { callback(env) });
    report_status(vm, module, status);
}
fn report_status(vm: &mut Vm, module: &NativeModule, status: u32) {
    if status != abi::OK
        && vm.exception.is_none()
        && !vm.bailout
        && !vm.exiting
        && !crate::mem::overflow_pending()
    {
        vm.plain_error(format!(
            "Native extension {} callback failed (status {status})",
            module.name
        ));
    }
}
pub(crate) fn dispatch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let function = vm.frame().func.clone();
    let crate::func::FuncBody::Native(binding) = function.body else {
        vm.plain_error("Native callback binding is unavailable");
        return Zval::Null;
    };
    let Some(module) = vm
        .extension_registry()
        .find(binding.module.as_bytes())
        .and_then(|definition| definition.native)
    else {
        vm.plain_error("Native extension metadata is unavailable");
        return Zval::Null;
    };
    let callback = binding.callback;
    let data = match request(vm, module) {
        Ok(data) => data,
        Err(_) => {
            vm.plain_error("Native extension request is not initialized");
            return Zval::Null;
        }
    };
    let mut context = context::Context::request(
        vm,
        module,
        Some(data),
        args.to_values(),
        context::Phase::Function,
    );
    let status = context::invoke(&mut context, Some(vm), |env| unsafe { callback(env) });
    let value = context.return_value.take().unwrap_or(Zval::Null);
    report_status(vm, module, status);
    value
}
pub(super) fn allocate(vm: &mut Vm, ce: &Rc<crate::class::ClassEntry>) -> Extra {
    let mut class = Some(ce.clone());
    let mut provider = None;
    while let Some(entry) = class {
        if let Some(name) = entry.builtin.map(|handlers| handlers.name) {
            let module = vm
                .extension_registry()
                .class_owner(name.as_bytes())
                .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
                .and_then(|definition| definition.native);
            if let Some(module) = module {
                if let Some(hooks) = module
                    .classes
                    .get(name)
                    .copied()
                    .filter(|hooks| hooks.allocate.is_some())
                {
                    provider = Some((module, hooks));
                    break;
                }
            }
        }
        class = entry.parent.clone();
    }
    let Some((
        module,
        ClassHooks {
            allocate: Some(allocate),
            finalize,
            clone,
        },
    )) = provider
    else {
        return Extra::None;
    };
    let Ok((_, request)) = request(vm, module) else {
        vm.plain_error("Native extension request is not initialized");
        return Extra::None;
    };
    let process = request.process.with(|data| data.pointer);
    let pointer = context::without_api(|| unsafe { allocate(process, request.pointer.get()) });
    Extra::Native(Box::new(Resource {
        request,
        module,
        pointer,
        finalize,
        clone,
        values: Vec::new(),
    }))
}
pub(super) fn clone_resource(vm: &mut Vm, object: &ZObj) -> Option<Extra> {
    let data = object.native::<Resource, _>(|data| {
        (
            data.request.clone(),
            data.module,
            data.pointer,
            data.finalize,
            data.clone,
            data.values.clone(),
        )
    });
    let Some((request, module, pointer, finalize, inherited_clone, values)) = data else {
        vm.plain_error("Native resource is unavailable");
        return None;
    };
    let mut class = Some(object.ce().clone());
    let mut clone = None;
    while let Some(entry) = class {
        if let Some(name) = entry.builtin.map(|handlers| handlers.name) {
            let owner = vm
                .extension_registry()
                .class_owner(name.as_bytes())
                .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
                .and_then(|definition| definition.native);
            clone = owner
                .and_then(|module| module.classes.get(name))
                .and_then(|hooks| hooks.clone);
            if clone.is_some() {
                break;
            }
        }
        class = entry.parent.clone();
    }
    let Some(clone) = clone.or(inherited_clone) else {
        vm.plain_error("Native resource has no clone callback");
        return None;
    };
    let pointer = context::without_api(|| unsafe { clone(pointer) });
    Some(Extra::Native(Box::new(Resource {
        request,
        module,
        pointer,
        finalize,
        clone: Some(clone),
        values,
    })))
}
pub(super) fn modify_ini(
    vm: &mut Vm,
    name: &'static str,
    value: Option<&[u8]>,
    stage: IniStage,
) -> bool {
    let module = vm
        .extension_registry()
        .ini_module(name.as_bytes())
        .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
        .and_then(|definition| definition.native);
    let Some(module) = module else { return false };
    let Some(callback) = module.ini.get(name).copied() else {
        return false;
    };
    let data = request(vm, module).ok();
    let phase = if stage == IniStage::Startup {
        context::Phase::StartupIni
    } else {
        context::Phase::Ini
    };
    let mut context = context::Context::request(vm, module, data, ArgumentValues::default(), phase);
    let stage = match stage {
        IniStage::Startup => 0,
        IniStage::Runtime => 1,
        IniStage::Restore => 2,
        IniStage::Shutdown => 3,
    };
    context::invoke(&mut context, Some(vm), |env| unsafe {
        callback(
            env,
            abi::Bytes {
                data: value.map_or(std::ptr::null(), |value| value.as_ptr()),
                len: value.map_or(0, |value| value.len()),
            },
            stage,
        )
    }) == abi::OK
}
