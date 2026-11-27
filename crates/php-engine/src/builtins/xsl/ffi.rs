//! libxslt declarations plus the `third_party/xsl` shim (struct access and the
//! variadic error handlers). The libxml2 side is `dom::ffi`.

#![allow(non_camel_case_types)]

use std::os::raw::{c_char, c_int, c_long, c_void};

use crate::builtins::dom::ffi::{xmlChar, xmlDocPtr};

#[repr(C)]
pub struct xsltStylesheet {
    _p: [u8; 0],
}
pub type xsltStylesheetPtr = *mut xsltStylesheet;

#[repr(C)]
pub struct xsltTransformContext {
    _p: [u8; 0],
}
pub type xsltTransformContextPtr = *mut xsltTransformContext;

#[repr(C)]
pub struct xsltSecurityPrefs {
    _p: [u8; 0],
}
pub type xsltSecurityPrefsPtr = *mut xsltSecurityPrefs;

// `xsltSecurityOption`: PHP's XSL_SECPREF_* bits shift down to these.
pub const XSLT_SECPREF_READ_FILE: c_int = 1;
pub const XSLT_SECPREF_WRITE_FILE: c_int = 2;
pub const XSLT_SECPREF_CREATE_DIRECTORY: c_int = 3;
pub const XSLT_SECPREF_READ_NETWORK: c_int = 4;
pub const XSLT_SECPREF_WRITE_NETWORK: c_int = 5;

// mode: 0 = php:functionString, 1 = php:function, 2 = a registered namespace
pub type FuncCb = unsafe extern "C" fn(*mut c_void, c_int, c_int);
pub type ErrorCb = unsafe extern "C" fn(*const c_char, *mut c_void);

#[repr(C)]
pub struct TransformErrors {
    pub fragment: unsafe extern "C" fn(*const c_char, usize, *mut c_void),
    pub user: *mut c_void,
}

unsafe extern "C" {
    pub fn xsltParseStylesheetDoc(doc: xmlDocPtr) -> xsltStylesheetPtr;
    pub fn xsltFreeStylesheet(sheet: xsltStylesheetPtr);
    pub fn xsltApplyStylesheetUser(
        sheet: xsltStylesheetPtr,
        doc: xmlDocPtr,
        params: *mut *const u8,
        output: *mut c_void,
        profile: *mut c_void,
        ctxt: xsltTransformContextPtr,
    ) -> xmlDocPtr;
    pub fn xsltSaveResultToString(
        doc_txt_ptr: *mut *mut xmlChar,
        doc_txt_len: *mut c_int,
        result: xmlDocPtr,
        sheet: xsltStylesheetPtr,
    ) -> c_int;
    pub fn xsltNewTransformContext(
        sheet: xsltStylesheetPtr,
        doc: xmlDocPtr,
    ) -> xsltTransformContextPtr;
    pub fn xsltFreeTransformContext(ctxt: xsltTransformContextPtr);
    pub fn xsltQuoteOneUserParam(
        ctxt: xsltTransformContextPtr,
        name: *const xmlChar,
        value: *const xmlChar,
    ) -> c_int;
    pub fn xsltNewSecurityPrefs() -> xsltSecurityPrefsPtr;
    pub fn xsltFreeSecurityPrefs(prefs: xsltSecurityPrefsPtr);
    pub fn xsltSetCtxtSecurityPrefs(
        prefs: xsltSecurityPrefsPtr,
        ctxt: xsltTransformContextPtr,
    ) -> c_int;

    // ---- third_party/xsl/xsl_compat.c ----
    pub fn php_xsl_shim_parse_globals_begin(saved: *mut c_int);
    pub fn php_xsl_shim_parse_globals_end(saved: *mut c_int);
    pub fn php_xsl_shim_free(p: *mut c_void);
    pub fn php_xsl_shim_open_profile(path: *const c_char) -> *mut c_void;
    pub fn php_xsl_shim_close_profile(f: *mut c_void);
    pub fn php_xsl_shim_max_depth() -> c_long;
    pub fn php_xsl_shim_max_vars() -> c_long;
    pub fn php_xsl_shim_libxslt_version() -> c_int;
    pub fn php_xsl_shim_libxml_version() -> c_int;
    pub fn php_xsl_shim_stylesheet_doc(sheet: xsltStylesheetPtr) -> xmlDocPtr;
    pub fn php_xsl_shim_set_context(
        ctxt: xsltTransformContextPtr,
        xinclude: c_int,
        max_depth: c_long,
        max_vars: c_long,
        priv_: *mut c_void,
    );
    pub fn php_xsl_shim_set_callback_data(ctxt: xsltTransformContextPtr, data: *mut c_void);
    pub fn php_xsl_shim_callback_data(ctxt: *mut c_void) -> *mut c_void;
    pub fn php_xsl_shim_set_secpref(prefs: xsltSecurityPrefsPtr, option: c_int) -> c_int;
    pub fn php_xsl_shim_set_func_handler(cb: Option<FuncCb>);
    pub fn php_xsl_shim_register_php_ns();
    pub fn php_xsl_shim_register_ctxt_function(
        ctxt: xsltTransformContextPtr,
        name: *const xmlChar,
        ns: *const xmlChar,
    ) -> c_int;
    pub fn php_xsl_shim_exslt_register_all();
    pub fn php_xsl_shim_set_transform_errors(
        ctxt: xsltTransformContextPtr,
        errors: *const TransformErrors,
    );
    pub fn php_xsl_shim_install_error_handlers(cb: Option<ErrorCb>, user: *mut c_void);
    pub fn php_xsl_shim_clear_error_handlers();
}
