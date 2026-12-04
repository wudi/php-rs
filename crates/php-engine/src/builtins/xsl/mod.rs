//! ext/xsl: `XSLTProcessor` over libxslt.
//!
//! The document half is ext/dom's (`DocRef`/`NodeData`, or `SxeData` for a
//! SimpleXMLElement); this module owns the stylesheet, the parameter table and
//! the per-transform state that libxslt needs to reach back into PHP.

pub use super::dom::xpath_callbacks as callbacks;
pub(crate) mod ffi;
mod methods;

use std::cell::{Cell, RefCell};
use std::os::raw::{c_char, c_void};
use std::rc::Rc;

use crate::builtins::{BuiltinClass, BuiltinFn};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `XSL_SECPREF_*` bits (ext/xsl/xsl.c: they are `1 << libxslt option`).
pub const SECPREF_NONE: i64 = 0;
pub const SECPREF_READ_FILE: i64 = 2;
pub const SECPREF_WRITE_FILE: i64 = 4;
pub const SECPREF_CREATE_DIRECTORY: i64 = 8;
pub const SECPREF_READ_NETWORK: i64 = 16;
pub const SECPREF_WRITE_NETWORK: i64 = 32;
pub const SECPREF_DEFAULT: i64 = 44;

/// `xsl_object` without the libxml node part: the stylesheet, the parameters
/// and the callbacks registered through `registerPHPFunctions()`.
pub struct XslData {
    ptr: Cell<ffi::xsltStylesheetPtr>,
    /// `intern->parameter`: clark-notation key -> value, in insertion order
    pub parameters: RefCell<Vec<(Vec<u8>, ZStr)>>,
    /// `intern->transform_depth`: importStylesheet() refuses while non-zero
    pub transform_depth: Cell<u32>,
    /// `intern->hasKeys`: the stylesheet uses `xsl:key`
    pub has_keys: Cell<bool>,
    /// `intern->securityPrefs`
    pub security_prefs: Cell<i64>,
    /// `intern->profiling`: the file xsltApplyStylesheetUser() profiles into
    pub profiling: RefCell<Option<ZStr>>,
    pub callbacks: Rc<RefCell<callbacks::Callbacks>>,
}

impl XslData {
    pub fn sheet(&self) -> ffi::xsltStylesheetPtr {
        self.ptr.get()
    }

    /// `xsl_free_sheet`
    pub fn free_sheet(&self) {
        let p = self.ptr.replace(std::ptr::null_mut());
        if !p.is_null() {
            unsafe { ffi::xsltFreeStylesheet(p) };
        }
    }
}

impl Drop for XslData {
    fn drop(&mut self) {
        self.free_sheet();
    }
}

/// `php_xsl_set_object`
pub fn set_sheet(o: &ZObj, sheet: ffi::xsltStylesheetPtr) {
    with(o, |d| d.ptr.set(sheet));
}

pub fn is_xsl(o: &ZObj) -> bool {
    o.native(|_: &mut XslData| ()).is_some()
}

/// Short-lived access to the native state: never hold the borrow across a
/// call into the VM.
pub fn with<T>(o: &ZObj, f: impl FnOnce(&mut XslData) -> T) -> Option<T> {
    o.native(f)
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(XslData {
        ptr: Cell::new(std::ptr::null_mut()),
        parameters: RefCell::new(Vec::new()),
        transform_depth: Cell::new(0),
        has_keys: Cell::new(false),
        security_prefs: Cell::new(SECPREF_DEFAULT),
        profiling: RefCell::new(None),
        callbacks: Rc::new(RefCell::new(callbacks::Callbacks::default())),
    }))
}

// ---- the two validated properties ---------------------------------------------------------

const VALIDATED: [&[u8]; 2] = [b"maxTemplateDepth", b"maxTemplateVars"];

fn is_validated(o: &ZObj, name: &ZStr) -> bool {
    is_xsl(o) && VALIDATED.contains(&name.as_bytes())
}

/// `xsl_objects_new`: the two limits default to libxslt's globals, so they
/// are initialized from the library at object creation.
pub fn init_class_defaults(ce: &Rc<ClassEntry>, defaults: &mut [Zval]) {
    if ce.lcname.as_bytes() != b"xsltprocessor" {
        return;
    }
    let depth = unsafe { ffi::php_xsl_shim_max_depth() };
    let vars = unsafe { ffi::php_xsl_shim_max_vars() };
    for (name, v) in [
        (b"maxTemplateDepth".as_slice(), depth),
        (b"maxTemplateVars".as_slice(), vars),
    ] {
        if let Some(slot) = ce.props.get(name).map(|i| i.slot as usize)
            && let Some(d) = defaults.get_mut(slot)
        {
            *d = Zval::Long(v);
        }
    }
}

/// `xsl_objects_write_property_with_validation`: validation runs after the
/// typed slot coerced the value, and the old value comes back on failure.
pub fn write_property_rejected(vm: &mut Vm, o: &ZObj, name: &ZStr, slot: usize) -> bool {
    if !is_validated(o, name) {
        return false;
    }
    if !matches!(o.props.borrow().get(slot), Some(Zval::Long(n)) if *n < 0) {
        return false;
    }
    vm.value_error(format!(
        "{}::${} must be greater than or equal to 0",
        o.ce().name.c_str(),
        name.c_str()
    ));
    true
}

/// `get_property_ptr_ptr` returns NULL for both limits, so a by-ref or
/// compound fetch reaches `read_property`/`write_property` instead of the slot.
pub(crate) fn property_location(
    vm: &mut Vm,
    o: &ZObj,
    name: &ZStr,
    mode: crate::vm::paths::FetchMode,
) -> Option<crate::vm::paths::Loc> {
    // a compound assignment reads with BP_VAR_R, which is allowed
    // (zend_fetch_property_address: `read_type = ... BP_VAR_R`)
    if !is_validated(o, name)
        || matches!(
            mode,
            crate::vm::paths::FetchMode::Rw | crate::vm::paths::FetchMode::RwQuiet
        )
    {
        return None;
    }
    vm.plain_error(format!(
        "Indirect modification of {}::${} is not allowed",
        o.ce().name.c_str(),
        name.c_str()
    ));
    Some(crate::vm::paths::Loc::Err)
}

/// `xsl_objects_unset_property`
pub fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_validated(o, name) {
        return false;
    }
    vm.plain_error(format!(
        "Cannot unset {}::${}",
        o.ce().name.c_str(),
        name.c_str()
    ));
    true
}

// ---- libxslt error reporting --------------------------------------------------------------

thread_local! {
    /// The VM libxslt's error callback reports to; set around every call into
    /// libxslt and restored on the way out (ext/xsl installs the handler for
    /// the whole request, but php-rs scopes it to the calls that can report).
    pub(super) static ACTIVE_VM: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
    static ERROR_DEPTH: Cell<u32> = const { Cell::new(0) };
}

pub struct ErrGuard {
    prev: *mut c_void,
    installed: bool,
    _io: super::xmlrw::VmGuard,
}

impl Drop for ErrGuard {
    fn drop(&mut self) {
        if self.installed {
            unsafe { ffi::php_xsl_shim_clear_error_handlers() };
        }
        ERROR_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        ACTIVE_VM.with(|c| c.set(self.prev));
    }
}

/// `xsl_libxslt_error_handler` reaches the VM through `user`.
pub fn errors_begin(vm: &mut Vm) -> ErrGuard {
    let io = super::xmlrw::VmGuard::enter(vm);
    let prev = ACTIVE_VM.with(|c| c.replace(std::ptr::from_mut(vm).cast()));
    let installed = ERROR_DEPTH.with(|d| {
        let n = d.get();
        d.set(n + 1);
        n == 0
    });
    if installed {
        unsafe { ffi::php_xsl_shim_install_error_handlers(Some(error_cb), std::ptr::null_mut()) };
    }
    ErrGuard {
        prev,
        installed,
        _io: io,
    }
}

/// `xsl_libxslt_error_handler`: a warning through the standard docref path,
/// unless an exception is already pending (`php_libxml` skips those).
unsafe extern "C" fn error_cb(msg: *const c_char, _user: *mut c_void) {
    let p = ACTIVE_VM.with(|c| c.get());
    if p.is_null() || msg.is_null() {
        return;
    }
    let vm = unsafe { &mut *p.cast::<Vm<'_>>() };
    let bytes = unsafe { std::ffi::CStr::from_ptr(msg) }.to_bytes();
    report_native_error(vm, bytes);
}

pub(super) fn report_native_error(vm: &mut Vm, bytes: &[u8]) {
    // `php_libxml_internal_error_handler_ex`: the list wins over the warning
    // and is fed even while an exception is pending
    if super::dom::libxml::issue_generic_error(vm, bytes) {
        return;
    }
    if vm.exception.is_some() || vm.bailout {
        return;
    }
    let func = vm.current_function_name();
    vm.docref_message(crate::vm::E::WARNING, &func, bytes);
}

// ---- the class ----------------------------------------------------------------------------

pub fn register(vm: &mut Vm) {
    let _ = vm;
    unsafe {
        ffi::php_xsl_shim_exslt_register_all();
        ffi::php_xsl_shim_register_php_ns();
        ffi::php_xsl_shim_set_func_handler(Some(callbacks::trampoline));
    }
}

pub static XSLT_PROCESSOR: BuiltinClass = BuiltinClass {
    name: "xsltprocessor",
    methods: METHODS,
    create: Some(create),
    no_new: false,
    // xsl_object_handlers.clone_obj = NULL
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

const METHODS: &[(&str, BuiltinFn)] = &[
    ("importstylesheet", methods::import_stylesheet),
    ("transformtodoc", methods::transform_to_doc),
    ("transformtouri", methods::transform_to_uri),
    ("transformtoxml", methods::transform_to_xml),
    ("setparameter", methods::set_parameter),
    ("getparameter", methods::get_parameter),
    ("removeparameter", methods::remove_parameter),
    ("hasexsltsupport", methods::has_exslt_support),
    ("registerphpfunctions", methods::register_php_functions),
    ("registerphpfunctionns", methods::register_php_function_ns),
    ("setprofiling", methods::set_profiling),
    ("setsecurityprefs", methods::set_security_prefs),
    ("getsecurityprefs", methods::get_security_prefs),
];

impl crate::object::NativeData for XslData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let callbacks = self.callbacks.borrow();
        for ns in callbacks
            .php_ns
            .iter()
            .chain(callbacks.namespaces.iter().map(|(_, ns)| ns))
        {
            for (_, v) in &ns.funcs {
                visit(v);
            }
        }
    }
}
