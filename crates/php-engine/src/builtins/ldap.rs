//! ext/ldap (`ext/ldap/ldap.c`): a thin layer over the same OpenLDAP the
//! reference PHP links. `build.rs` points the linker at Homebrew's
//! libldap/liblber, so every error string, option value and result shape comes
//! from the library itself rather than from a reimplementation.
//!
//! Object lifetimes mirror the C object handlers: `LDAP\Connection` owns an
//! `LDAP *` freed with `ldap_destroy`, `LDAP\Result` owns an `LDAPMessage *`
//! freed with `ldap_msgfree`, and a `LDAP\ResultEntry` borrows both — it keeps
//! its result object alive so the message outlives the entry, exactly like
//! `ZVAL_COPY(&resultentry->res, result)` in ldap.c:1866.

#![allow(non_camel_case_types, non_snake_case)]

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::ptr;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

/// `phpversion('ldap')`: `PHP_LDAP_VERSION` is `PHP_VERSION` (php_ldap.h:35).
pub const VERSION: &str = crate::builtins::constants::PHP_VERSION;

// ---- OpenLDAP -------------------------------------------------------------------------------

type BerElement = c_void;
type LDAPControl = c_void;
/// `typedef BerValue *BerVarray` (lber.h:217): an array of structs, not of pointers.
type BerVarray = *mut Berval;

/// `LDAP_PORT` (ldap.h:99).
const LDAP_PORT: i64 = 389;

const LDAP_SUCCESS: c_int = 0;
const LDAP_SIZELIMIT_EXCEEDED: c_int = 4;
const LDAP_COMPARE_FALSE: c_int = 5;
const LDAP_COMPARE_TRUE: c_int = 6;
const LDAP_REFERRAL: c_int = 10;
const LDAP_ADMINLIMIT_EXCEEDED: c_int = 11;

/// `LDAP_SCOPE_BASE` / `ONELEVEL` / `SUBTREE` (ldap.h:594).
const SCOPE_BASE: c_int = 0;
const SCOPE_ONELEVEL: c_int = 1;
const SCOPE_SUBTREE: c_int = 2;

const MOD_ADD: c_int = 0;
const MOD_DELETE: c_int = 1;
const MOD_REPLACE: c_int = 2;
const MOD_BVALUES: c_int = 0x80;

const OPT_DEREF: c_int = 2;
const OPT_SIZELIMIT: c_int = 3;
const OPT_TIMELIMIT: c_int = 4;
const OPT_PROTOCOL_VERSION: c_int = 17;
const OPT_ERROR_NUMBER: c_int = 49;
const OPT_X_TLS_NEWCTX: c_int = 0x600f;
const VERSION3: c_int = 3;

/// `LDAP_MSG_ALL` and `LDAP_RES_ANY`.
const MSG_ALL: c_int = 1;
const RES_ANY: c_int = -1;

/// `LDAP_SASL_QUIET`.
const SASL_QUIET: u32 = 2;

/// `PHP_LD_FULL_ADD` (ldap.c:2140): ldap_add reuses the modify path.
const FULL_ADD: c_int = 0xff;

// The declarations carry `ldapc_*` names so they do not collide with the
// `PHP_FUNCTION` wrappers below; `#[link_name]` points each at the library's
// own symbol.
unsafe extern "C" {
    // ldap_destroy is a macro over ldap_unbind_ext_s(ld, NULL, NULL); the
    // library exports the unbind form.
    #[link_name = "ldap_unbind_ext_s"]
    fn ldapc_unbind_ext_s(
        ld: *mut c_void,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_initialize"]
    fn ldapc_initialize(ldp: *mut *mut c_void, url: *const c_char) -> c_int;
    #[link_name = "ldap_sasl_bind_s"]
    fn ldapc_sasl_bind_s(
        ld: *mut c_void,
        dn: *const c_char,
        mechanism: *const c_char,
        cred: *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        servercredp: *mut *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_sasl_bind"]
    fn ldapc_sasl_bind(
        ld: *mut c_void,
        dn: *const c_char,
        mechanism: *const c_char,
        cred: *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_sasl_interactive_bind_s"]
    fn ldapc_sasl_interactive_bind_s(
        ld: *mut c_void,
        dn: *const c_char,
        mechanism: *const c_char,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        flags: u32,
        interact: *const c_void,
        defaults: *mut c_void,
    ) -> c_int;
    #[link_name = "ldap_start_tls_s"]
    fn ldapc_start_tls_s(
        ld: *mut c_void,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_search_ext_s"]
    fn ldapc_search_ext_s(
        ld: *mut c_void,
        base: *const c_char,
        scope: c_int,
        filter: *const c_char,
        attrs: *mut *mut c_char,
        attrsonly: c_int,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        timeout: *mut Timeval,
        sizelimit: c_int,
        res: *mut *mut c_void,
    ) -> c_int;
    #[link_name = "ldap_search_ext"]
    fn ldapc_search_ext(
        ld: *mut c_void,
        base: *const c_char,
        scope: c_int,
        filter: *const c_char,
        attrs: *mut *mut c_char,
        attrsonly: c_int,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        timeout: *mut Timeval,
        sizelimit: c_int,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_result"]
    fn ldapc_result(
        ld: *mut c_void,
        msgid: c_int,
        all: c_int,
        timeout: *mut Timeval,
        result: *mut *mut c_void,
    ) -> c_int;
    #[link_name = "ldap_msgfree"]
    fn ldapc_msgfree(lm: *mut c_void) -> c_int;
    #[link_name = "ldap_count_entries"]
    fn ldapc_count_entries(ld: *mut c_void, res: *mut c_void) -> c_int;
    #[link_name = "ldap_first_entry"]
    fn ldapc_first_entry(ld: *mut c_void, res: *mut c_void) -> *mut c_void;
    #[link_name = "ldap_next_entry"]
    fn ldapc_next_entry(ld: *mut c_void, entry: *mut c_void) -> *mut c_void;
    #[link_name = "ldap_count_references"]
    fn ldapc_count_references(ld: *mut c_void, res: *mut c_void) -> c_int;
    #[link_name = "ldap_first_reference"]
    fn ldapc_first_reference(ld: *mut c_void, res: *mut c_void) -> *mut c_void;
    #[link_name = "ldap_next_reference"]
    fn ldapc_next_reference(ld: *mut c_void, entry: *mut c_void) -> *mut c_void;
    #[link_name = "ldap_first_attribute"]
    fn ldapc_first_attribute(
        ld: *mut c_void,
        entry: *mut c_void,
        ber: *mut *mut BerElement,
    ) -> *mut c_char;
    #[link_name = "ldap_next_attribute"]
    fn ldapc_next_attribute(
        ld: *mut c_void,
        entry: *mut c_void,
        ber: *mut BerElement,
    ) -> *mut c_char;
    #[link_name = "ldap_get_values_len"]
    fn ldapc_get_values_len(
        ld: *mut c_void,
        entry: *mut c_void,
        attr: *const c_char,
    ) -> *mut *mut Berval;
    #[link_name = "ldap_count_values_len"]
    fn ldapc_count_values_len(vals: *mut *mut Berval) -> c_int;
    #[link_name = "ldap_value_free_len"]
    fn ldapc_value_free_len(vals: *mut *mut Berval);
    #[link_name = "ldap_get_dn"]
    fn ldapc_get_dn(ld: *mut c_void, entry: *mut c_void) -> *mut c_char;
    #[link_name = "ldap_explode_dn"]
    fn ldapc_explode_dn(dn: *const c_char, notypes: c_int) -> *mut *mut c_char;
    #[link_name = "ldap_dn2ufn"]
    fn ldapc_dn2ufn(dn: *const c_char) -> *mut c_char;
    #[link_name = "ldap_memfree"]
    fn ldapc_memfree(p: *mut c_void);
    #[link_name = "ldap_memvfree"]
    fn ldapc_memvfree(v: *mut *mut c_void);
    fn ber_free(ber: *mut BerElement, freebuf: c_int);
    fn ber_memfree(p: *mut c_void);
    #[link_name = "ldap_err2string"]
    fn ldapc_err2string(err: c_int) -> *mut c_char;
    #[link_name = "ldap_get_option"]
    fn ldapc_get_option(ld: *mut c_void, option: c_int, out: *mut c_void) -> c_int;
    #[link_name = "ldap_set_option"]
    fn ldapc_set_option(ld: *mut c_void, option: c_int, in_: *const c_void) -> c_int;
    #[link_name = "ldap_control_create"]
    fn ldapc_control_create(
        oid: *const c_char,
        iscritical: c_int,
        value: *mut Berval,
        dupval: c_int,
        ctrlp: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_control_free"]
    fn ldapc_control_free(ctrl: *mut LDAPControl);
    #[link_name = "ldap_controls_free"]
    fn ldapc_controls_free(ctrls: *mut *mut LDAPControl);
    #[link_name = "ldap_parse_result"]
    fn ldapc_parse_result(
        ld: *mut c_void,
        res: *mut c_void,
        errcodep: *mut c_int,
        matcheddnp: *mut *mut c_char,
        diagmsgp: *mut *mut c_char,
        referralsp: *mut *mut *mut c_char,
        serverctrls: *mut *mut *mut LDAPControl,
        freeit: c_int,
    ) -> c_int;
    #[link_name = "ldap_parse_reference"]
    fn ldapc_parse_reference(
        ld: *mut c_void,
        entry: *mut c_void,
        referralsp: *mut *mut *mut c_char,
        serverctrls: *mut *mut *mut LDAPControl,
        freeit: c_int,
    ) -> c_int;
    #[link_name = "ldap_parse_extended_result"]
    fn ldapc_parse_extended_result(
        ld: *mut c_void,
        res: *mut c_void,
        oidp: *mut *mut c_char,
        datap: *mut *mut Berval,
        freeit: c_int,
    ) -> c_int;
    #[link_name = "ldap_add_ext"]
    fn ldapc_add_ext(
        ld: *mut c_void,
        dn: *const c_char,
        attrs: *mut *mut LDAPMod,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_add_ext_s"]
    fn ldapc_add_ext_s(
        ld: *mut c_void,
        dn: *const c_char,
        attrs: *mut *mut LDAPMod,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_modify_ext"]
    fn ldapc_modify_ext(
        ld: *mut c_void,
        dn: *const c_char,
        mods: *mut *mut LDAPMod,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_modify_ext_s"]
    fn ldapc_modify_ext_s(
        ld: *mut c_void,
        dn: *const c_char,
        mods: *mut *mut LDAPMod,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_delete_ext"]
    fn ldapc_delete_ext(
        ld: *mut c_void,
        dn: *const c_char,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_delete_ext_s"]
    fn ldapc_delete_ext_s(
        ld: *mut c_void,
        dn: *const c_char,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_rename"]
    fn ldapc_rename(
        ld: *mut c_void,
        dn: *const c_char,
        newrdn: *const c_char,
        newSuperior: *const c_char,
        deleteoldrdn: c_int,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_rename_s"]
    fn ldapc_rename_s(
        ld: *mut c_void,
        dn: *const c_char,
        newrdn: *const c_char,
        newSuperior: *const c_char,
        deleteoldrdn: c_int,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_compare_ext_s"]
    fn ldapc_compare_ext_s(
        ld: *mut c_void,
        dn: *const c_char,
        attr: *const c_char,
        bvalue: *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_extended_operation_s"]
    fn ldapc_extended_operation_s(
        ld: *mut c_void,
        oid: *const c_char,
        data: *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        retoidp: *mut *mut c_char,
        retdatap: *mut *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_extended_operation"]
    fn ldapc_extended_operation(
        ld: *mut c_void,
        oid: *const c_char,
        data: *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_passwd"]
    fn ldapc_passwd(
        ld: *mut c_void,
        user: *mut Berval,
        oldpw: *mut Berval,
        newpw: *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
        msgidp: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_parse_passwd"]
    fn ldapc_parse_passwd(ld: *mut c_void, res: *mut c_void, newpw: *mut Berval) -> c_int;
    #[link_name = "ldap_create_passwordpolicy_control"]
    fn ldapc_create_passwordpolicy_control(ld: *mut c_void, ctrlp: *mut *mut LDAPControl) -> c_int;
    #[link_name = "ldap_whoami_s"]
    fn ldapc_whoami_s(
        ld: *mut c_void,
        authzidp: *mut *mut Berval,
        sctrls: *mut *mut LDAPControl,
        cctrls: *mut *mut LDAPControl,
    ) -> c_int;
    #[link_name = "ldap_create_page_control_value"]
    fn ldapc_create_page_control_value(
        ld: *mut c_void,
        pagesize: c_ulong,
        cookie: *mut Berval,
        value: *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_parse_pageresponse_control"]
    fn ldapc_parse_pageresponse_control(
        ld: *mut c_void,
        ctrl: *mut LDAPControl,
        countp: *mut c_int,
        cookie: *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_create_assertion_control_value"]
    fn ldapc_create_assertion_control_value(
        ld: *mut c_void,
        assertstr: *const c_char,
        value: *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_parse_sortresponse_control"]
    fn ldapc_parse_sortresponse_control(
        ld: *mut c_void,
        ctrl: *mut LDAPControl,
        errcodep: *mut c_int,
        attributep: *mut *mut c_char,
    ) -> c_int;
    #[link_name = "ldap_create_sort_control_value"]
    fn ldapc_create_sort_control_value(
        ld: *mut c_void,
        keylist: *mut *mut SortKey,
        value: *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_create_vlv_control_value"]
    fn ldapc_create_vlv_control_value(
        ld: *mut c_void,
        info: *mut VlvInfo,
        value: *mut Berval,
    ) -> c_int;
    #[link_name = "ldap_put_vrFilter"]
    fn ldapc_put_vrFilter(ber: *mut BerElement, vrf: *const c_char) -> c_int;
    fn ber_alloc_t(beroptions: c_int) -> *mut BerElement;
    fn ber_init2(ber: *mut BerElement, bv: *mut Berval, options: c_int);
    fn ber_flatten2(ber: *mut BerElement, bv: *mut Berval, alloc: c_int) -> c_int;
    fn ber_printf(ber: *mut BerElement, fmt: *const c_char, ...) -> c_int;
    fn ber_scanf(ber: *mut BerElement, fmt: *const c_char, ...) -> c_int;
    fn ber_init(bv: *mut Berval) -> *mut BerElement;
    fn ber_bvarray_free(v: BerVarray);
    #[link_name = "ldap_parse_vlvresponse_control"]
    fn ldapc_parse_vlvresponse_control(
        ld: *mut c_void,
        ctrl: *mut LDAPControl,
        target_posp: *mut c_int,
        list_countp: *mut c_int,
        contextp: *mut *mut Berval,
        errcodep: *mut c_int,
    ) -> c_int;
    #[link_name = "ldap_parse_passwordpolicy_control"]
    fn ldapc_parse_passwordpolicy_control(
        ld: *mut c_void,
        ctrl: *mut LDAPControl,
        expirep: *mut c_int,
        gracep: *mut c_int,
        errorp: *mut c_int,
    ) -> c_int;
}

/// `struct berval` (lber.h:212). `ber_len_t` is `unsigned int` on this build.
#[repr(C)]
struct Berval {
    bv_len: c_ulong,
    bv_val: *mut c_char,
}

/// `LDAPMod` (ldap.h:768): `mod_vals` is the union of the two value pointers.
#[repr(C)]
struct LDAPMod {
    mod_op: c_int,
    mod_type: *mut c_char,
    mod_vals: *mut *mut Berval,
}

/// `LDAPControl` (ldap.h:254).
#[repr(C)]
struct Control {
    ldctl_oid: *mut c_char,
    ldctl_value: Berval,
    ldctl_iscritical: c_char,
}

/// `struct timeval`.
#[repr(C)]
struct Timeval {
    tv_sec: c_long,
    tv_usec: c_int,
    _pad: c_int,
}

/// `LDAPSortKey` (ldap.h:2186).
#[repr(C)]
struct SortKey {
    attribute_type: *mut c_char,
    ordering_rule: *mut c_char,
    reverse_order: c_int,
}

/// `sasl_interact_t` (sasl/sasl.h): the callback fills `result`/`len`.
#[repr(C)]
struct SaslInteract {
    id: c_ulong,
    challenge: *const c_char,
    prompt: *const c_char,
    defaultresult: *const c_char,
    result: *const c_void,
    len: c_uint,
}

/// `php_ldap_bictx` (ldap.c:1225): what `_php_sasl_interact` answers from.
#[repr(C)]
struct Bictx {
    mech: *const c_char,
    realm: *const c_char,
    authcid: *const c_char,
    passwd: *const c_char,
    authzid: *const c_char,
}

/// SASL callback ids (sasl.h).
const SASL_CB_USER: c_ulong = 0x4001;
const SASL_CB_AUTHNAME: c_ulong = 0x4002;
const SASL_CB_PASS: c_ulong = 0x4004;
const SASL_CB_GETREALM: c_ulong = 0x4008;
const SASL_CB_LIST_END: c_ulong = 0;

/// `_php_sasl_interact` (ldap.c:1271): answer each challenge from the context.
unsafe extern "C" fn sasl_interact(
    _ld: *mut c_void,
    _flags: c_uint,
    defaults: *mut c_void,
    inp: *mut c_void,
) -> c_int {
    let ctx = unsafe { &*(defaults as *const Bictx) };
    let mut it = inp as *mut SaslInteract;
    loop {
        let i = unsafe { &mut *it };
        if i.id == SASL_CB_LIST_END {
            break;
        }
        let p = match i.id {
            SASL_CB_GETREALM => ctx.realm,
            SASL_CB_AUTHNAME => ctx.authcid,
            SASL_CB_USER => ctx.authzid,
            SASL_CB_PASS => ctx.passwd,
            _ => ptr::null(),
        };
        if !p.is_null() {
            i.result = p as *const c_void;
            i.len = unsafe { libc::strlen(p) } as c_uint;
        }
        it = unsafe { it.add(1) };
    }
    LDAP_SUCCESS
}

/// An argument that falls back to the session option when unset
/// (`_php_sasl_setdefs`).
fn filled_opt(
    vm: &mut Vm,
    args: &CallArgs,
    i: usize,
    ld: *mut c_void,
    option: c_int,
) -> Option<Vec<u8>> {
    match opt_bytes(vm, args, i) {
        Some(v) => Some(v),
        None => get_str_opt(ld, option),
    }
}

/// A `char *` session option, freed after the copy (`ldap_get_option`'s owner).
fn get_str_opt(ld: *mut c_void, option: c_int) -> Option<Vec<u8>> {
    let mut val: *mut c_char = ptr::null_mut();
    let rc = unsafe { ldapc_get_option(ld, option, &mut val as *mut *mut c_char as *mut c_void) };
    if rc != LDAP_SUCCESS || val.is_null() || val.is_null() {
        return None;
    }
    let out = unsafe { CStr::from_ptr(val) }.to_bytes().to_vec();
    unsafe { ldapc_memfree(val as *mut c_void) };
    Some(out)
}

/// One optional string as a C pointer, owned by `keep` for the call's duration.
fn to_c(v: &Option<Vec<u8>>, keep: &mut Vec<CString>) -> *const c_char {
    match v {
        Some(b) => match CString::new(b.clone()) {
            Ok(c) => {
                keep.push(c);
                keep.last().unwrap().as_ptr()
            }
            Err(_) => ptr::null(),
        },
        None => ptr::null(),
    }
}

/// `LDAPVLVInfo` (ldap.h:2227).
#[repr(C)]
struct VlvInfo {
    version: c_int,
    before_count: c_int,
    after_count: c_int,
    offset: c_int,
    count: c_int,
    attrvalue: *mut Berval,
    context: *mut Berval,
    extradata: *mut c_void,
}

// ---- module globals -------------------------------------------------------------------------

/// `ZEND_BEGIN_MODULE_GLOBALS(ldap)` (php_ldap.h:39). `max_links` is not
/// cached: `-d ldap.max_links=N` must take effect, so it is read from the INI
/// on every connect.
pub struct LdapState {
    pub num_links: i64,
    /// `LDAPG(tls_newctx)`: a new TLS context is needed before the next connect
    pub tls_newctx: bool,
}

impl Default for LdapState {
    fn default() -> Self {
        // RINIT sets tls_newctx (ldap.c:868)
        LdapState {
            num_links: 0,
            tls_newctx: true,
        }
    }
}

/// `LDAPG(max_links)`: the `ldap.max_links` directive, -1 (unlimited) by default.
fn max_links(vm: &Vm) -> i64 {
    vm.ini
        .get(b"ldap.max_links".as_slice())
        .and_then(|v| String::from_utf8_lossy(v.as_bytes()).trim().parse().ok())
        .unwrap_or(-1)
}

// ---- native object state --------------------------------------------------------------------

/// `ldap_linkdata`.
pub struct LinkData {
    link: Cell<*mut c_void>,
    /// the callback `ldap_set_rebind_proc` registered, kept for the object's
    /// lifetime so a referral chase can find it
    pub rebind: Cell<Option<Zval>>,
}

impl Drop for LinkData {
    fn drop(&mut self) {
        let l = self.link.get();
        if !l.is_null() {
            // `ldap_destroy`: unlike ldap_unbind it always runs the destructor,
            // even with a critical client control set (ldap.c:124)
            unsafe { ldapc_unbind_ext_s(l, ptr::null_mut(), ptr::null_mut()) };
        }
    }
}

/// `ldap_resultdata`.
pub struct ResultData {
    result: Cell<*mut c_void>,
}

impl Drop for ResultData {
    fn drop(&mut self) {
        let r = self.result.get();
        if !r.is_null() {
            unsafe { ldapc_msgfree(r) };
        }
    }
}

/// `ldap_result_entry`.
pub struct EntryData {
    data: Cell<*mut c_void>,
    ber: Cell<*mut BerElement>,
    /// the result object this entry iterates (`ZVAL_COPY(&res, result)`)
    pub res: Option<Zval>,
}

impl Drop for EntryData {
    fn drop(&mut self) {
        let b = self.ber.get();
        if !b.is_null() {
            unsafe { ber_free(b, 0) };
        }
    }
}

// ---- argument helpers ----------------------------------------------------------------------

/// A `LDAP\Connection` argument, or None after the engine's TypeError.
fn link_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
    typed_obj(vm, args, i, b"ldap\\connection", "LDAP\\Connection")
}

fn result_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
    typed_obj(vm, args, i, b"ldap\\result", "LDAP\\Result")
}

fn entry_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
    typed_obj(vm, args, i, b"ldap\\resultentry", "LDAP\\ResultEntry")
}

/// The declared class argument. The native type check runs first, so only
/// subclasses accepted by argument preparation reach this check.
fn typed_obj(vm: &mut Vm, args: &CallArgs, i: usize, lc: &[u8], name: &str) -> Option<ZObj> {
    let v = arg(args, i);
    if let Zval::Obj(o) = &v
        && o.ce().lcname.as_bytes() == lc
    {
        return Some(o.clone());
    }
    vm.arg_type_error(
        i + 1,
        &format!("must be of type {name}, {} given", v.value_name()),
    );
    None
}

/// `VERIFY_LDAP_LINK_CONNECTED` (ldap.c:233).
fn link_ptr(vm: &mut Vm, o: &ZObj) -> Option<*mut c_void> {
    let p = o.native(|d: &mut LinkData| d.link.get())?;
    if p.is_null() {
        vm.plain_error("LDAP connection has already been closed");
        return None;
    }
    Some(p)
}

/// `VERIFY_LDAP_RESULT_OPEN` (ldap.c:240).
fn result_ptr(vm: &mut Vm, o: &ZObj) -> Option<*mut c_void> {
    let p = o.native(|d: &mut ResultData| d.result.get())?;
    if p.is_null() {
        vm.plain_error("LDAP result has already been closed");
        return None;
    }
    Some(p)
}

fn entry_parts(o: &ZObj) -> Option<(*mut c_void, *mut BerElement)> {
    o.native(|d: &mut EntryData| (d.data.get(), d.ber.get()))
}

fn new_link(vm: &mut Vm, link: *mut c_void) -> Zval {
    let Some(ce) = vm.find_class(b"LDAP\\Connection") else {
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut LinkData| d.link.set(link));
    Zval::Obj(o)
}

fn new_result(vm: &mut Vm, res: *mut c_void) -> Zval {
    let Some(ce) = vm.find_class(b"LDAP\\Result") else {
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut ResultData| d.result.set(res));
    Zval::Obj(o)
}

fn new_entry(vm: &mut Vm, msg: *mut c_void, res: Zval) -> Zval {
    let Some(ce) = vm.find_class(b"LDAP\\ResultEntry") else {
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut EntryData| {
        d.data.set(msg);
        d.ber.set(ptr::null_mut());
        d.res = Some(res);
    });
    Zval::Obj(o)
}

/// `_get_lderrno` (ldap.c:1163): the new-API form, `LDAP_OPT_ERROR_NUMBER`.
fn lderrno(ld: *mut c_void) -> c_int {
    let mut e: c_int = 0;
    unsafe { ldapc_get_option(ld, OPT_ERROR_NUMBER, &mut e as *mut c_int as *mut c_void) };
    e
}

fn err_string(err: c_int) -> String {
    unsafe {
        let p = ldapc_err2string(err);
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// `php_error_docref(NULL, E_WARNING, ...)` for the running function.
fn warn(vm: &mut Vm, msg: &str) {
    let f = vm.current_function_name();
    vm.docref_warning(&f, msg.as_bytes());
}

pub(super) fn openldap_version() -> Option<String> {
    #[repr(C)]
    struct ApiInfo {
        info_version: c_int,
        api_version: c_int,
        protocol_version: c_int,
        extensions: *mut *mut c_void,
        vendor: *mut c_char,
        vendor_version: c_int,
    }
    let mut info = ApiInfo {
        info_version: 1,
        api_version: 0,
        protocol_version: 0,
        extensions: std::ptr::null_mut(),
        vendor: std::ptr::null_mut(),
        vendor_version: 0,
    };
    // LDAP_OPT_API_INFO returns library details without an LDAP connection.
    unsafe {
        let status = ldapc_get_option(std::ptr::null_mut(), 0, (&mut info as *mut ApiInfo).cast());
        if status != 0 {
            return None;
        }
        let openldap =
            !info.vendor.is_null() && CStr::from_ptr(info.vendor).to_bytes() == b"OpenLDAP";
        if !info.extensions.is_null() {
            ldapc_memvfree(info.extensions);
        }
        if !info.vendor.is_null() {
            ldapc_memfree(info.vendor.cast());
        }
        openldap.then(|| {
            let version = info.vendor_version;
            format!(
                "{}.{}.{}",
                version / 10000,
                version / 100 % 100,
                version % 100
            )
        })
    }
}

/// Copy a library-allocated `char *`, then free it with `ldap_memfree`.
unsafe fn take_string(p: *mut c_char) -> Option<ZStr> {
    if p.is_null() {
        return None;
    }
    let s = unsafe { ZStr::from(CStr::from_ptr(p).to_bytes().to_vec()) };
    unsafe { ldapc_memfree(p as *mut c_void) };
    Some(s)
}

/// A `struct berval`'s bytes as a PHP string (binary safe).
unsafe fn berval_str(bv: *const Berval) -> ZStr {
    if bv.is_null() {
        return ZStr::empty();
    }
    let b = unsafe { &*bv };
    if b.bv_val.is_null() {
        return ZStr::empty();
    }
    ZStr::from(unsafe {
        std::slice::from_raw_parts(b.bv_val as *const u8, b.bv_len as usize).to_vec()
    })
}

/// The `?string` argument at `i`: absent and null are both None.
fn opt_bytes(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<Vec<u8>> {
    if !has_arg(args, i) {
        return None;
    }
    match arg(args, i) {
        Zval::Null => None,
        v => Some(vm.zval_to_bytes_silent(&v)),
    }
}

/// A NUL-terminated copy of `b`; errors (so the caller returns) when `b` has
/// an embedded NUL.
fn cstr_arg(vm: &mut Vm, b: &[u8], argno: usize) -> Option<CString> {
    cstr_arg_worded(vm, b, argno, "must not contain null bytes")
}

/// The same check where php-src words it "any null bytes" (ldap_exop's OID).
fn cstr_arg_any(vm: &mut Vm, b: &[u8], argno: usize) -> Option<CString> {
    cstr_arg_worded(vm, b, argno, "must not contain any null bytes")
}

fn cstr_arg_worded(vm: &mut Vm, b: &[u8], argno: usize, msg: &str) -> Option<CString> {
    match CString::new(b) {
        Ok(c) => Some(c),
        Err(_) => {
            vm.arg_value_error(argno, msg);
            None
        }
    }
}

/// `&mut berval` when the value was given, else NULL.
fn berval_arg(v: &mut Vec<u8>) -> *mut Berval {
    Box::into_raw(Box::new(Berval {
        bv_len: v.len() as c_ulong,
        bv_val: v.as_mut_ptr() as *mut c_char,
    }))
}

// ---- connect / bind ------------------------------------------------------------------------

fn ldap_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // ZEND_NUM_ARGS(): the count the caller passed, before registered defaults were
    // filled in (ldap_connect($uri) must not look like the deprecated 2-arg form)
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    // this build is OpenLDAP: ZPP is "|s!l", and more than two arguments are
    // still an error (ldap.c:973)
    if nargs > 2 {
        vm.deprecated("Calling ldap_connect() with Oracle-specific arguments is deprecated");
        if vm.exception.is_some() {
            return Zval::Null;
        }
    } else if nargs == 2 {
        vm.deprecated("Usage of ldap_connect with two arguments is deprecated");
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let host = opt_bytes(vm, args, 0);
    let port = if nargs >= 2 {
        to_long(&arg(args, 1))
    } else {
        LDAP_PORT
    };

    let limit = max_links(vm);
    if limit != -1 && vm.ext.ldap_num_links() >= limit {
        let n = vm.ext.ldap_num_links();
        warn(vm, &format!("Too many open links ({n})"));
        return Zval::Bool(false);
    }

    // a bare hostname becomes an ldap:// URL; an LDAP URL is used verbatim
    let url = match &host {
        None => Vec::new(),
        Some(h) if is_ldap_url(h) => h.clone(),
        Some(h) => {
            if !(1..=65535).contains(&port) {
                vm.arg_value_error(2, "must be between 1 and 65535");
                return Zval::Null;
            }
            let mut u = b"ldap://".to_vec();
            u.extend_from_slice(h);
            u.push(b':');
            u.extend_from_slice(port.to_string().as_bytes());
            u
        }
    };

    if vm.ext.ldap.as_ref().is_some_and(|l| l.tls_newctx) && url.starts_with(b"ldaps:") {
        let val: c_int = 0;
        let rc = unsafe {
            ldapc_set_option(
                ptr::null_mut(),
                OPT_X_TLS_NEWCTX,
                &val as *const c_int as *const c_void,
            )
        };
        if rc != LDAP_SUCCESS {
            warn(vm, "Could not create new security context");
            return Zval::Bool(false);
        }
        vm.ext.ldap_mut().tls_newctx = false;
    }

    let Some(url_c) = cstr_arg(vm, &url, 1) else {
        return Zval::Bool(false);
    };
    let mut ld: *mut c_void = ptr::null_mut();
    // with no URI, `ldap_initialize(NULL)` falls back to the host in
    // $LDAPCONF/$LDAPRC or the system ldap.conf: the C code passes its NULL
    // `host`, while a bare "" is a (bad) URL
    let url_ptr = if host.is_none() {
        ptr::null()
    } else {
        url_c.as_ptr()
    };
    let rc = unsafe { ldapc_initialize(&mut ld, url_ptr) };
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!("Could not create session handle: {}", err_string(rc)),
        );
        return Zval::Bool(false);
    }
    vm.ext.ldap_mut().num_links += 1;
    new_link(vm, ld)
}

/// `ldap_is_ldap_url()`: a scheme this client understands.
fn is_ldap_url(s: &[u8]) -> bool {
    ["ldap://", "ldaps://", "ldapi://", "cldap://"]
        .iter()
        .any(|p| s.len() > p.len() && s[..p.len()].eq_ignore_ascii_case(p.as_bytes()))
}

fn ldap_unbind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &o) else {
        return Zval::Null;
    };
    unsafe { ldapc_unbind_ext_s(ld, ptr::null_mut(), ptr::null_mut()) };
    o.native(|d: &mut LinkData| d.link.set(ptr::null_mut()));
    vm.ext.ldap_mut().num_links -= 1;
    Zval::Bool(true)
}

fn ldap_bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &o) else {
        return Zval::Null;
    };
    let dn = opt_bytes(vm, args, 1);
    let mut pw = opt_bytes(vm, args, 2).unwrap_or_default();
    let dn_c = match &dn {
        Some(d) => match cstr_arg(vm, d, 2) {
            Some(c) => Some(c),
            None => return Zval::Null,
        },
        None => None,
    };
    let cred = berval_arg(&mut pw);
    let rc = unsafe {
        ldapc_sasl_bind_s(
            ld,
            dn_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            ptr::null(), // LDAP_SASL_SIMPLE
            cred,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    drop(unsafe { Box::from_raw(cred) });
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("Unable to bind to server: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn ldap_bind_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &o) else {
        return Zval::Null;
    };
    let Some(mut ctrls) = controls_arg(vm, args, 3, ld) else {
        return Zval::Bool(false);
    };
    let dn = opt_bytes(vm, args, 1);
    let mut pw = opt_bytes(vm, args, 2).unwrap_or_default();
    let dn_c = match &dn {
        Some(d) => match cstr_arg(vm, d, 2) {
            Some(c) => Some(c),
            None => return Zval::Null,
        },
        None => None,
    };
    let cred = berval_arg(&mut pw);
    let mut msgid: c_int = 0;
    let rc = unsafe {
        ldapc_sasl_bind(
            ld,
            dn_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            ptr::null(),
            cred,
            ctrls.ptr_or_null(),
            ptr::null_mut(),
            &mut msgid,
        )
    };
    drop(unsafe { Box::from_raw(cred) });
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!("Unable to bind to server: {} ({})", err_string(rc), rc),
        );
        return Zval::Bool(false);
    }
    let mut res: *mut c_void = ptr::null_mut();
    if unsafe { ldapc_result(ld, msgid, MSG_ALL, ptr::null_mut(), &mut res) } == -1 {
        warn(vm, "Bind operation failed");
        return Zval::Bool(false);
    }
    new_result(vm, res)
}

fn ldap_sasl_bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &o) else {
        return Zval::Null;
    };
    let dn = opt_bytes(vm, args, 1);
    let mech = opt_bytes(vm, args, 3);
    // secprops is a connection option; the SASL identity fields feed the
    // interact callback below
    let props = opt_bytes(vm, args, 7);
    if let Some(p) = &props
        && let Ok(c) = CString::new(p.clone())
    {
        // LDAP_OPT_X_SASL_SECPROPS (ldap.h:161)
        unsafe { ldapc_set_option(ld, 24836, c.as_ptr() as *const c_void) };
    }
    let dn_c = match &dn {
        Some(d) => match cstr_arg(vm, d, 2) {
            Some(c) => Some(c),
            None => return Zval::Null,
        },
        None => None,
    };
    // `_php_sasl_setdefs`: an unset mechanism comes from the session option
    // (`LDAP_OPT_X_SASL_MECH`), which is NULL on a fresh connection, so the
    // library's default (simple bind) applies
    let mech_c = match &mech {
        Some(m) => match cstr_arg(vm, m, 4) {
            Some(c) => Some(c),
            None => return Zval::Null,
        },
        None => None,
    };
    let mech_opt = if mech_c.is_none() {
        get_str_opt(ld, 24832)
    } else {
        None
    };
    // `_php_sasl_setdefs`: an unset field is replaced by the session option
    // (`ldap_get_option(ld, LDAP_OPT_X_SASL_*)`); the strings stay alive until
    // the bind returns
    let realm = filled_opt(vm, args, 4, ld, 24833);
    let authc = filled_opt(vm, args, 5, ld, 24834);
    let authz = filled_opt(vm, args, 6, ld, 24835);
    let pw = opt_bytes(vm, args, 2);
    let mut keep: Vec<CString> = Vec::new();
    let realm_c = to_c(&realm, &mut keep);
    let authc_c = to_c(&authc, &mut keep);
    let authz_c = to_c(&authz, &mut keep);
    let pw_c = to_c(&pw, &mut keep);
    let mut mech_keep: Vec<CString> = Vec::new();
    let mech_ptr = match (&mech_opt, &mech_c) {
        (_, Some(c)) => c.as_ptr(),
        (Some(o), None) => to_c(&Some(o.clone()), &mut mech_keep),
        _ => ptr::null(),
    };
    let ctx = Bictx {
        mech: mech_ptr,
        realm: realm_c,
        authcid: authc_c,
        passwd: pw_c,
        authzid: authz_c,
    };
    let rc = unsafe {
        ldapc_sasl_interactive_bind_s(
            ld,
            dn_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            ctx.mech,
            ptr::null_mut(),
            ptr::null_mut(),
            SASL_QUIET,
            sasl_interact as *const c_void,
            &ctx as *const Bictx as *mut c_void,
        )
    };
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("Unable to bind to server: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

// ---- search --------------------------------------------------------------------------------

/// `php_ldap_do_search` (ldap.c:1613).
fn do_search(vm: &mut Vm, args: &mut CallArgs, scope: c_int) -> Zval {
    let link = arg(args, 0);
    let base = arg(args, 1);
    let filter = arg(args, 2);
    // ZEND_NUM_ARGS(): the defaults the VM filled in are not arguments
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);

    let attrs = if has_arg(args, 3) {
        match arg(args, 3) {
            Zval::Arr(a) if !a.is_empty() => {
                if !is_numerically_indexed(&a) {
                    vm.arg_value_error(4, "must be an array with numeric keys");
                    return Zval::Null;
                }
                let mut out = Vec::new();
                for (_, v) in a.iter() {
                    let v = v.deref();
                    let Zval::Str(s) = &v else {
                        vm.arg_type_error(
                            4,
                            &format!("must be a list of strings, {} given", v.value_name()),
                        );
                        return Zval::Null;
                    };
                    if s.contains(&0) {
                        vm.arg_value_error(4, "must not contain strings with any null bytes");
                        return Zval::Null;
                    }
                    out.push(s.as_bytes().to_vec());
                }
                Some(out)
            }
            Zval::Arr(_) => Some(Vec::new()),
            v => {
                vm.arg_type_error(
                    4,
                    &format!("must be of type array, {} given", v.value_name()),
                );
                return Zval::Null;
            }
        }
    } else {
        None
    };
    let mut attrsonly: c_int = 0;
    let mut sizelimit: c_int = -1;
    let mut timelimit: c_int = -1;
    let mut deref: c_int = -1;
    if nargs >= 5 {
        attrsonly = to_long(&arg(args, 4)) as c_int;
    }
    if nargs >= 6 {
        sizelimit = to_long(&arg(args, 5)) as c_int;
    }
    if nargs >= 7 {
        timelimit = to_long(&arg(args, 6)) as c_int;
    }
    if nargs >= 8 {
        deref = to_long(&arg(args, 7)) as c_int;
    }

    if let Zval::Arr(links) = &link {
        return do_search_parallel(
            vm,
            links,
            &base,
            &filter,
            attrs.as_deref(),
            attrsonly,
            sizelimit,
            timelimit,
            deref,
            scope,
            args,
        );
    }

    // php_ldap_do_search parses $ldap as a bare zval and reports
    // "LDAP\Connection|array" itself (ldap.c:1589)
    let v = arg(args, 0);
    let Zval::Obj(o) = &v else {
        vm.arg_type_error(
            1,
            &format!(
                "must be of type LDAP\\Connection|array, {} given",
                v.value_name()
            ),
        );
        return Zval::Null;
    };
    if o.ce().lcname.as_bytes() != b"ldap\\connection" {
        vm.arg_type_error(
            1,
            &format!(
                "must be of type LDAP\\Connection|array, {} given",
                v.value_name()
            ),
        );
        return Zval::Null;
    }
    let o = o.clone();
    let Some(ld) = link_ptr(vm, &o) else {
        return Zval::Null;
    };
    let Zval::Str(base_s) = &base else {
        vm.arg_type_error(
            2,
            "must be of type string when argument #1 ($ldap) is an LDAP\\Connection instance",
        );
        return Zval::Null;
    };
    let Zval::Str(filter_s) = &filter else {
        vm.arg_type_error(
            3,
            "must be of type string when argument #1 ($ldap) is an LDAP\\Connection instance",
        );
        return Zval::Null;
    };
    let Some(mut ctrls) = controls_arg(vm, args, 8, ld) else {
        return Zval::Bool(false);
    };
    let Some(base_c) = cstr_arg(vm, base_s, 2) else {
        return Zval::Null;
    };
    let Some(filter_c) = cstr_arg(vm, filter_s, 3) else {
        return Zval::Null;
    };
    let mut attr_list = CStrList::new(attrs.as_deref().unwrap_or(&[]));

    let (old_size, old_time, old_deref) = set_opts(ld, sizelimit, timelimit, deref);
    let mut res: *mut c_void = ptr::null_mut();
    let rc = unsafe {
        ldapc_search_ext_s(
            ld,
            base_c.as_ptr(),
            scope,
            filter_c.as_ptr(),
            attr_list.ptr(),
            attrsonly,
            ctrls.ptr_or_null(),
            ptr::null_mut(),
            ptr::null_mut(),
            sizelimit,
            &mut res,
        )
    };
    set_opts(ld, old_size, old_time, old_deref);

    if rc != LDAP_SUCCESS
        && rc != LDAP_SIZELIMIT_EXCEEDED
        && rc != LDAP_ADMINLIMIT_EXCEEDED
        && rc != LDAP_REFERRAL
    {
        if !res.is_null() {
            unsafe { ldapc_msgfree(res) };
        }
        warn(vm, &format!("Search: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    if rc == LDAP_SIZELIMIT_EXCEEDED {
        warn(vm, "Partial search results returned: Sizelimit exceeded");
    } else if rc == LDAP_ADMINLIMIT_EXCEEDED {
        warn(vm, "Partial search results returned: Adminlimit exceeded");
    }
    new_result(vm, res)
}

/// `php_ldap_do_search`'s parallel branch: one asynchronous search per link.
#[allow(clippy::too_many_arguments)]
fn do_search_parallel(
    vm: &mut Vm,
    links: &ArrayHandle,
    base: &Zval,
    filter: &Zval,
    attrs: Option<&[Vec<u8>]>,
    attrsonly: c_int,
    sizelimit: c_int,
    timelimit: c_int,
    deref: c_int,
    scope: c_int,
    args: &mut CallArgs,
) -> Zval {
    let num_links = links.len();
    if num_links == 0 {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if !is_numerically_indexed(links) {
        vm.arg_value_error(1, "must be a list");
        return Zval::Null;
    }
    let base_list = match base {
        Zval::Arr(a) => Some(a.clone()),
        _ => None,
    };
    let base_str = match base {
        Zval::Str(s) => Some(s.clone()),
        _ => None,
    };
    let filter_list = match filter {
        Zval::Arr(a) => Some(a.clone()),
        _ => None,
    };
    let filter_str = match filter {
        Zval::Str(s) => Some(s.clone()),
        _ => None,
    };
    // `php_ldap_do_search` validates the lists first; a scalar base/filter's
    // NUL check happens inside the per-link loop, so the connection list's
    // errors are reported before it
    if let Some(l) = &base_list {
        if !is_numerically_indexed(l) {
            vm.arg_value_error(2, "must be a list");
            return Zval::Null;
        }
        if l.len() != num_links {
            vm.arg_value_error(2, "must be the same size as argument #1");
            return Zval::Null;
        }
    }
    if let Some(l) = &filter_list {
        if !is_numerically_indexed(l) {
            vm.arg_value_error(3, "must be a list");
            return Zval::Null;
        }
        if l.len() != num_links {
            vm.arg_value_error(3, "must be the same size as argument #1");
            return Zval::Null;
        }
    }

    // every element must be an open LDAP\Connection
    let mut lds: Vec<*mut c_void> = Vec::new();
    for (_, v) in links.iter() {
        let v = v.deref();
        let Zval::Obj(o) = &v else {
            vm.arg_value_error(1, "must be a list of LDAP\\Connection");
            return Zval::Null;
        };
        if o.ce().lcname.as_bytes() != b"ldap\\connection" {
            vm.arg_value_error(1, "must be a list of LDAP\\Connection");
            return Zval::Null;
        }
        let p = o
            .native(|d: &mut LinkData| d.link.get())
            .unwrap_or(ptr::null_mut());
        if p.is_null() {
            vm.plain_error("LDAP connection has already been closed");
            return Zval::Null;
        }
        lds.push(p);
    }

    let Some(mut ctrls) = controls_arg(vm, args, 8, lds[0]) else {
        return Zval::Bool(false);
    };
    let mut attr_list = CStrList::new(attrs.unwrap_or(&[]));
    let mut rcs: Vec<c_int> = vec![-1; num_links];
    let mut msgs: Vec<*mut c_void> = vec![ptr::null_mut(); num_links];
    for i in 0..num_links {
        let b = match &base_list {
            Some(l) => match l.get(&Key::Int(i as i64)).map(|v| v.deref()) {
                Some(Zval::Str(s)) => s.clone(),
                Some(v) => {
                    vm.arg_type_error(
                        2,
                        &format!("must be a list of strings, {} given", v.value_name()),
                    );
                    return Zval::Null;
                }
                None => continue,
            },
            None => base_str.clone().unwrap_or_else(ZStr::empty),
        };
        let f = match &filter_list {
            Some(l) => match l.get(&Key::Int(i as i64)).map(|v| v.deref()) {
                Some(Zval::Str(s)) => s.clone(),
                Some(v) => {
                    vm.arg_type_error(
                        3,
                        &format!("must be a list of strings, {} given", v.value_name()),
                    );
                    return Zval::Null;
                }
                None => continue,
            },
            None => filter_str.clone().unwrap_or_else(ZStr::empty),
        };
        if b.contains(&0) {
            vm.arg_value_error(2, "must not contain null bytes");
            return Zval::Null;
        }
        if f.contains(&0) {
            vm.arg_value_error(3, "must not contain null bytes");
            return Zval::Null;
        }
        let (bc, fc) = (
            CString::new(b.as_bytes().to_vec()).unwrap_or_default(),
            CString::new(f.as_bytes().to_vec()).unwrap_or_default(),
        );
        set_opts(lds[i], sizelimit, timelimit, deref);
        let mut msgid: c_int = 0;
        rcs[i] = unsafe {
            ldapc_search_ext(
                lds[i],
                bc.as_ptr(),
                scope,
                fc.as_ptr(),
                attr_list.ptr(),
                attrsonly,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
                ptr::null_mut(),
                sizelimit,
                &mut msgid,
            )
        };
    }
    let mut out = ZArray::new();
    for i in 0..num_links {
        if rcs[i] != -1 {
            rcs[i] =
                unsafe { ldapc_result(lds[i], RES_ANY, MSG_ALL, ptr::null_mut(), &mut msgs[i]) };
        }
        if rcs[i] != -1 {
            out.push(new_result(vm, msgs[i]));
        } else {
            out.push(Zval::Bool(false));
        }
    }
    Zval::arr(out)
}

/// `php_ldap_is_numerically_indexed_array` (ldap.c:238).
fn is_numerically_indexed(a: &ZArray) -> bool {
    a.is_empty() || a.iter().all(|(k, _)| matches!(&*k, Key::Int(_)))
}

/// A NULL-terminated `char **` over owned C strings.
struct CStrList {
    _keep: Vec<CString>,
    ptrs: Vec<*mut c_char>,
}

impl CStrList {
    fn new(items: &[Vec<u8>]) -> CStrList {
        let mut keep = Vec::with_capacity(items.len());
        let mut ptrs = Vec::with_capacity(items.len() + 1);
        for i in items {
            let c = CString::new(i.clone()).unwrap_or_default();
            ptrs.push(c.as_ptr() as *mut c_char);
            keep.push(c);
        }
        ptrs.push(ptr::null_mut());
        CStrList { _keep: keep, ptrs }
    }
    fn ptr(&mut self) -> *mut *mut c_char {
        self.ptrs.as_mut_ptr()
    }
}

/// `php_set_opts` (ldap.c:1427): apply the non-negative limits and return the
/// previous ones so the caller can restore them.
fn set_opts(ld: *mut c_void, size: c_int, time: c_int, deref: c_int) -> (c_int, c_int, c_int) {
    let mut old = (-1, -1, -1);
    unsafe {
        if size > -1 {
            ldapc_get_option(ld, OPT_SIZELIMIT, &mut old.0 as *mut c_int as *mut c_void);
            ldapc_set_option(ld, OPT_SIZELIMIT, &size as *const c_int as *const c_void);
        }
        if time > -1 {
            ldapc_get_option(ld, OPT_TIMELIMIT, &mut old.1 as *mut c_int as *mut c_void);
            ldapc_set_option(ld, OPT_TIMELIMIT, &time as *const c_int as *const c_void);
        }
        if deref > -1 {
            ldapc_get_option(ld, OPT_DEREF, &mut old.2 as *mut c_int as *mut c_void);
            ldapc_set_option(ld, OPT_DEREF, &deref as *const c_int as *const c_void);
        }
    }
    old
}

fn ldap_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_search(vm, args, SCOPE_BASE)
}

fn ldap_list(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_search(vm, args, SCOPE_ONELEVEL)
}

fn ldap_search(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_search(vm, args, SCOPE_SUBTREE)
}

// ---- results and entries --------------------------------------------------------------------

fn ldap_free_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &o) else {
        return Zval::Null;
    };
    unsafe { ldapc_msgfree(res) };
    o.native(|d: &mut ResultData| d.result.set(ptr::null_mut()));
    Zval::Bool(true)
}

fn ldap_count_entries(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(r) = result_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &r) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ldapc_count_entries(ld, res) } as i64)
}

fn ldap_count_references(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(r) = result_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &r) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ldapc_count_references(ld, res) } as i64)
}

fn ldap_first_entry(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    first_like(vm, args, false)
}

fn ldap_first_reference(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    first_like(vm, args, true)
}

fn first_like(vm: &mut Vm, args: &mut CallArgs, reference: bool) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(r) = result_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &r) else {
        return Zval::Null;
    };
    let e = unsafe {
        if reference {
            ldapc_first_reference(ld, res)
        } else {
            ldapc_first_entry(ld, res)
        }
    };
    if e.is_null() {
        return Zval::Bool(false);
    }
    new_entry(vm, e, arg(args, 1))
}

fn ldap_next_entry(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    next_like(vm, args, false)
}

fn ldap_next_reference(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    next_like(vm, args, true)
}

fn next_like(vm: &mut Vm, args: &mut CallArgs, reference: bool) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, _)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    let next = unsafe {
        if reference {
            ldapc_next_reference(ld, e)
        } else {
            ldapc_next_entry(ld, e)
        }
    };
    if next.is_null() {
        return Zval::Bool(false);
    }
    // the new entry copies the old one's result reference
    let res = eo
        .native(|d: &mut EntryData| d.res.clone())
        .flatten()
        .unwrap_or(Zval::Null);
    new_entry(vm, next, res)
}

/// `ldap_get_entries` (ldap.c:1918): "count", one array per entry holding the
/// lowercased attributes, an index list, "count" and "dn".
fn ldap_get_entries(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(r) = result_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &r) else {
        return Zval::Null;
    };
    let num_entries = unsafe { ldapc_count_entries(ld, res) };
    let mut out = ZArray::new();
    out.set(
        Key::Str(ZStr::from("count")),
        Zval::Long(num_entries as i64),
    );
    if num_entries == 0 {
        return Zval::arr(out);
    }
    let mut entry = unsafe { ldapc_first_entry(ld, res) };
    if entry.is_null() {
        return Zval::Bool(false);
    }
    let mut n = 0i64;
    while !entry.is_null() {
        let (e, _) = entry_to_array(ld, entry, true);
        out.set(Key::Int(n), e);
        n += 1;
        entry = unsafe { ldapc_next_entry(ld, entry) };
    }
    out.set(Key::Str(ZStr::from("count")), Zval::Long(n));
    Zval::arr(out)
}

/// One entry's attribute array. `lower_keys` is ldap_get_entries' lowercase
/// attribute names plus the numeric index list; ldap_get_attributes keeps the
/// names as the server sent them and omits "dn".
fn entry_to_array(ld: *mut c_void, entry: *mut c_void, lower_keys: bool) -> (Zval, i64) {
    let mut e = ZArray::new();
    let mut num_attrib = 0i64;
    let mut ber: *mut BerElement = ptr::null_mut();
    let mut attribute = unsafe { ldapc_first_attribute(ld, entry, &mut ber) };
    while !attribute.is_null() {
        let vals = unsafe { ldapc_get_values_len(ld, entry, attribute) };
        let count = if vals.is_null() {
            0
        } else {
            unsafe { ldapc_count_values_len(vals) }
        };
        let mut inner = ZArray::new();
        inner.set(Key::Str(ZStr::from("count")), Zval::Long(count as i64));
        for i in 0..count {
            let bv = unsafe { *vals.add(i as usize) };
            inner.set(Key::Int(i as i64), Zval::Str(unsafe { berval_str(bv) }));
        }
        if !vals.is_null() {
            unsafe { ldapc_value_free_len(vals) };
        }
        let name = unsafe { CStr::from_ptr(attribute).to_bytes().to_vec() };
        // `zend_str_tolower(attribute, attr_len)` lowercases in place, so both
        // the hash key and the numeric index use the lowercased name
        let key = if lower_keys {
            name.to_ascii_lowercase()
        } else {
            name.clone()
        };
        e.set(Key::Str(ZStr::from(key.clone())), Zval::arr(inner));
        e.set(Key::Int(num_attrib), Zval::Str(ZStr::from(key)));
        num_attrib += 1;
        unsafe { ldapc_memfree(attribute as *mut c_void) };
        attribute = unsafe { ldapc_next_attribute(ld, entry, ber) };
    }
    if !ber.is_null() {
        unsafe { ber_free(ber, 0) };
    }
    e.set(Key::Str(ZStr::from("count")), Zval::Long(num_attrib));
    if lower_keys {
        let dn = unsafe { take_string(ldapc_get_dn(ld, entry)) };
        match dn {
            Some(s) => e.set(Key::Str(ZStr::from("dn")), Zval::Str(s)),
            None => e.set(Key::Str(ZStr::from("dn")), Zval::Null),
        };
    }
    (Zval::arr(e), num_attrib)
}

fn ldap_get_attributes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, _)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    entry_to_array(ld, e, false).0
}

fn ldap_first_attribute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, _)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    let mut ber: *mut BerElement = ptr::null_mut();
    let a = unsafe { ldapc_first_attribute(ld, e, &mut ber) };
    eo.native(|d: &mut EntryData| d.ber.set(ber));
    match unsafe { take_string(a) } {
        Some(s) => Zval::Str(s),
        None => Zval::Bool(false),
    }
}

fn ldap_next_attribute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, ber)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    if ber.is_null() {
        warn(
            vm,
            "Called before calling ldap_first_attribute() or no attributes found in result entry",
        );
        return Zval::Bool(false);
    }
    let a = unsafe { ldapc_next_attribute(ld, e, ber) };
    if a.is_null() {
        unsafe { ber_free(ber, 0) };
        eo.native(|d: &mut EntryData| d.ber.set(ptr::null_mut()));
        return Zval::Bool(false);
    }
    match unsafe { take_string(a) } {
        Some(s) => Zval::Str(s),
        None => Zval::Bool(false),
    }
}

fn ldap_get_values_len(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, _)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    let attr = vm.zval_to_bytes_silent(&arg(args, 2));
    let Some(attr_c) = cstr_arg(vm, &attr, 3) else {
        return Zval::Null;
    };
    let vals = unsafe { ldapc_get_values_len(ld, e, attr_c.as_ptr()) };
    if vals.is_null() {
        warn(
            vm,
            &format!(
                "Cannot get the value(s) of attribute {}",
                err_string(lderrno(ld))
            ),
        );
        return Zval::Bool(false);
    }
    let count = unsafe { ldapc_count_values_len(vals) };
    let mut out = ZArray::new();
    for i in 0..count {
        let bv = unsafe { *vals.add(i as usize) };
        out.push(Zval::Str(unsafe { berval_str(bv) }));
    }
    out.set(Key::Str(ZStr::from("count")), Zval::Long(count as i64));
    unsafe { ldapc_value_free_len(vals) };
    Zval::arr(out)
}

fn ldap_get_dn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, _)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    match unsafe { take_string(ldapc_get_dn(ld, e)) } {
        Some(s) => Zval::Str(s),
        None => Zval::Bool(false),
    }
}

fn ldap_explode_dn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let dn = vm.zval_to_bytes_silent(&arg(args, 0));
    let with_attrib = to_long(&arg(args, 1));
    let Some(dn_c) = cstr_arg(vm, &dn, 1) else {
        return Zval::Null;
    };
    let v = unsafe { ldapc_explode_dn(dn_c.as_ptr(), with_attrib as c_int) };
    if v.is_null() {
        return Zval::Bool(false);
    }
    let mut count = 0i64;
    while !unsafe { *v.add(count as usize) }.is_null() {
        count += 1;
    }
    let mut out = ZArray::new();
    out.set(Key::Str(ZStr::from("count")), Zval::Long(count));
    for i in 0..count {
        let p = unsafe { *v.add(i as usize) };
        let s = ZStr::from(unsafe { CStr::from_ptr(p).to_bytes().to_vec() });
        out.set(Key::Int(i), Zval::Str(s));
    }
    unsafe { ldapc_memvfree(v as *mut *mut c_void) };
    Zval::arr(out)
}

fn ldap_dn2ufn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let dn = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(dn_c) = cstr_arg(vm, &dn, 1) else {
        return Zval::Null;
    };
    match unsafe { take_string(ldapc_dn2ufn(dn_c.as_ptr())) } {
        Some(s) => Zval::Str(s),
        None => Zval::Bool(false),
    }
}

// ---- modify --------------------------------------------------------------------------------

/// One attribute modification. The buffers it points at live in the same struct,
/// so the pointers stay valid while the `LDAPMod` list is handed to libldap.
struct ModEntry {
    name: CString,
    values: Vec<Vec<u8>>,
    bvals: Vec<Berval>,
    bval_ptrs: Vec<*mut Berval>,
    op: c_int,
}

/// The `LDAPMod **` list `php_ldap_do_modify` builds.
struct Mods {
    entries: Vec<ModEntry>,
    mods: Vec<LDAPMod>,
    ptrs: Vec<*mut LDAPMod>,
}

impl Mods {
    fn new() -> Mods {
        Mods {
            entries: Vec::new(),
            mods: Vec::new(),
            ptrs: Vec::new(),
        }
    }

    /// Add one modification; `values` is None for "delete the attribute".
    fn push(&mut self, op: c_int, name: &[u8], values: Option<Vec<Vec<u8>>>) {
        self.entries.push(ModEntry {
            name: CString::new(name).unwrap_or_default(),
            values: values.unwrap_or_default(),
            bvals: Vec::new(),
            bval_ptrs: Vec::new(),
            op,
        });
    }

    /// Build the C view. Must run after the last `push`, so no `Vec` moves.
    fn build(&mut self) -> *mut *mut LDAPMod {
        for e in &mut self.entries {
            // the value bytes never move again: `values` is finished
            e.bvals = e
                .values
                .iter()
                .map(|v| Berval {
                    bv_len: v.len() as c_ulong,
                    bv_val: v.as_ptr() as *mut c_char,
                })
                .collect();
            e.bval_ptrs = e.bvals.iter_mut().map(|b| b as *mut Berval).collect();
            if !e.values.is_empty() {
                e.bval_ptrs.push(ptr::null_mut());
            }
        }
        self.mods = self
            .entries
            .iter_mut()
            .map(|e| LDAPMod {
                mod_op: e.op | MOD_BVALUES,
                mod_type: e.name.as_ptr() as *mut c_char,
                mod_vals: if e.values.is_empty() {
                    ptr::null_mut()
                } else {
                    e.bval_ptrs.as_mut_ptr()
                },
            })
            .collect();
        self.ptrs = self.mods.iter_mut().map(|m| m as *mut LDAPMod).collect();
        self.ptrs.push(ptr::null_mut());
        self.ptrs.as_mut_ptr()
    }
}

/// `php_ldap_try_get_ldap_value_from_zval` (ldap.c:257): an object goes
/// through `zval_try_get_string`, so a class without __toString is an Error.
fn ldap_value(vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
    // `ZVAL_DEREF` runs once in the caller, and this switch reads the raw
    // zval: a value still inside a reference takes the default branch
    let d = v.deref();
    match v {
        Zval::Ref(_) => ldap_value_default(vm, &d),
        _ => match &d {
            Zval::Str(s) => Some(s.as_bytes().to_vec()),
            Zval::Long(_) => Some(vm.zval_to_bytes_silent(&d)),
            Zval::Bool(true) => Some(b"TRUE".to_vec()),
            Zval::Bool(false) => Some(b"FALSE".to_vec()),
            Zval::Obj(o) => vm.object_to_string(o).map(|s| s.as_bytes().to_vec()),
            other => ldap_value_default(vm, other),
        },
    }
}

/// The switch's `default:` arm.
fn ldap_value_default(vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
    vm.type_error(format!(
        "LDAP value must be of type string|int|bool, {} given",
        v.value_name()
    ));
    None
}

/// `php_ldap_do_modify` (ldap.c:2147), including `PHP_LD_FULL_ADD`.
fn do_modify(vm: &mut Vm, args: &mut CallArgs, oper: c_int, ext: bool) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let dn = vm.zval_to_bytes_silent(&arg(args, 1));
    let Zval::Arr(attrs) = arg(args, 2) else {
        return Zval::Null;
    };
    if attrs.is_empty() {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Null;
    }
    // a full add is LDAP_MOD_ADD over the entry's attributes
    let is_full_add = oper == FULL_ADD;
    let oper = if is_full_add { MOD_ADD } else { oper };

    let mut mods = Mods::new();
    for (k, v) in attrs.iter() {
        let Key::Str(name) = &*k else {
            vm.arg_value_error(3, "must be an associative array of attribute => values");
            return Zval::Bool(false);
        };
        if name.is_empty() {
            vm.arg_value_error(3, "key must not be empty");
            return Zval::Bool(false);
        }
        if name.contains(&0) {
            vm.arg_value_error(3, "key must not contain any null bytes");
            return Zval::Bool(false);
        }
        let dv = v.deref();
        if let Zval::Arr(values) = &dv {
            if values.is_empty() {
                if oper == MOD_ADD {
                    vm.arg_value_error(
                        3,
                        &format!(
                            "attribute \"{}\" must be a non-empty list of attribute values",
                            String::from_utf8_lossy(name)
                        ),
                    );
                    return Zval::Bool(false);
                }
                // an empty replace/delete list removes the attribute
                mods.push(oper, name, None);
                continue;
            }
            if !is_numerically_indexed(values) {
                vm.arg_value_error(
                    3,
                    &format!(
                        "attribute \"{}\" must be an array of attribute values with numeric keys",
                        String::from_utf8_lossy(name)
                    ),
                );
                return Zval::Bool(false);
            }
            let mut vals = Vec::new();
            for (_, item) in values.iter() {
                match ldap_value(vm, &item) {
                    Some(v) => vals.push(v),
                    None => return Zval::Bool(false),
                }
            }
            mods.push(oper, name, Some(vals));
        } else {
            let Some(v) = ldap_value(vm, &dv) else {
                return Zval::Bool(false);
            };
            mods.push(oper, name, Some(vec![v]));
        }
    }
    let list = mods.build();
    let Some(mut ctrls) = controls_arg(vm, args, 3, ld) else {
        return Zval::Bool(false);
    };
    let Some(dn_c) = cstr_arg(vm, &dn, 2) else {
        return Zval::Null;
    };

    let mut msgid: c_int = 0;
    let rc = unsafe {
        match (is_full_add, ext) {
            (true, true) => ldapc_add_ext(
                ld,
                dn_c.as_ptr(),
                list,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
                &mut msgid,
            ),
            (true, false) => ldapc_add_ext_s(
                ld,
                dn_c.as_ptr(),
                list,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
            ),
            (false, true) => ldapc_modify_ext(
                ld,
                dn_c.as_ptr(),
                list,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
                &mut msgid,
            ),
            (false, false) => ldapc_modify_ext_s(
                ld,
                dn_c.as_ptr(),
                list,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
            ),
        }
    };
    let verb = if is_full_add { "Add" } else { "Modify" };
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("{verb}: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    if !ext {
        return Zval::Bool(true);
    }
    let mut res: *mut c_void = ptr::null_mut();
    if unsafe { ldapc_result(ld, msgid, MSG_ALL, ptr::null_mut(), &mut res) } == -1 {
        warn(vm, &format!("{verb} operation failed"));
        return Zval::Bool(false);
    }
    new_result(vm, res)
}

fn ldap_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, FULL_ADD, false)
}
fn ldap_add_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, FULL_ADD, true)
}
fn ldap_mod_replace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, MOD_REPLACE, false)
}
fn ldap_mod_replace_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, MOD_REPLACE, true)
}
fn ldap_mod_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, MOD_ADD, false)
}
fn ldap_mod_add_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, MOD_ADD, true)
}
fn ldap_mod_del(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, MOD_DELETE, false)
}
fn ldap_mod_del_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_modify(vm, args, MOD_DELETE, true)
}

fn do_delete(vm: &mut Vm, args: &mut CallArgs, ext: bool) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let dn = vm.zval_to_bytes_silent(&arg(args, 1));
    let Some(mut ctrls) = controls_arg(vm, args, 2, ld) else {
        return Zval::Bool(false);
    };
    let Some(dn_c) = cstr_arg(vm, &dn, 2) else {
        return Zval::Null;
    };
    let mut msgid: c_int = 0;
    let rc = unsafe {
        if ext {
            ldapc_delete_ext(
                ld,
                dn_c.as_ptr(),
                ctrls.ptr_or_null(),
                ptr::null_mut(),
                &mut msgid,
            )
        } else {
            ldapc_delete_ext_s(ld, dn_c.as_ptr(), ctrls.ptr_or_null(), ptr::null_mut())
        }
    };
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("Delete: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    if !ext {
        return Zval::Bool(true);
    }
    let mut res: *mut c_void = ptr::null_mut();
    if unsafe { ldapc_result(ld, msgid, MSG_ALL, ptr::null_mut(), &mut res) } == -1 {
        warn(vm, "Delete operation failed");
        return Zval::Bool(false);
    }
    new_result(vm, res)
}

fn ldap_delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_delete(vm, args, false)
}
fn ldap_delete_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_delete(vm, args, true)
}

// ---- LDAP_MODIFY_BATCH_* (php_ldap.h:56) ----------------------------------------------------

const BATCH_ADD: i64 = 0x01;
const BATCH_REMOVE: i64 = 0x02;
const BATCH_REMOVE_ALL: i64 = 0x12;
const BATCH_REPLACE: i64 = 0x03;

/// `ldap_modify_batch` (ldap.c:2604): every entry is validated before any is
/// applied, and the messages name the option keys verbatim.
fn ldap_modify_batch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let dn = vm.zval_to_bytes_silent(&arg(args, 1));
    // the DN is validated before the modification list (ldap.c:2654)
    let Some(dn_c) = cstr_arg_any(vm, &dn, 2) else {
        return Zval::Null;
    };
    let Zval::Arr(mods_in) = arg(args, 2) else {
        return Zval::Null;
    };
    if mods_in.is_empty() {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Null;
    }
    if !is_numerically_indexed(&mods_in) {
        vm.arg_value_error(3, "must be an array with numeric keys");
        return Zval::Null;
    }
    let attrib_key = Key::Str(ZStr::from("attrib"));
    let modtype_key = Key::Str(ZStr::from("modtype"));
    let values_key = Key::Str(ZStr::from("values"));
    type ParsedModification = (Vec<u8>, c_int, Option<Vec<Vec<u8>>>);

    let mut parsed: Vec<ParsedModification> = Vec::new();
    for (_, mv) in mods_in.iter() {
        let dv = mv.deref();
        let Zval::Arr(m) = &dv else {
            vm.arg_type_error(3, "must only contain arrays");
            return Zval::Null;
        };
        if m.len() != 2 && m.len() != 3 {
            vm.arg_value_error(
                3,
                "a modification entry must only contain the keys \"attrib\", \"modtype\", and \"values\"",
            );
            return Zval::Null;
        }
        let attrib = match m.get(&attrib_key).map(|v| v.deref()) {
            Some(Zval::Str(s)) => s.clone(),
            Some(v) => {
                vm.arg_type_error(
                    3,
                    &format!(
                        "the value for option \"attrib\" must be of type string, {} given",
                        v.value_name()
                    ),
                );
                return Zval::Null;
            }
            None => {
                vm.arg_value_error(3, "a modification entry must contain the \"attrib\" option");
                return Zval::Null;
            }
        };
        if attrib.contains(&0) {
            vm.arg_value_error(
                3,
                "the value for option \"attrib\" must not contain null bytes",
            );
            return Zval::Null;
        }
        let modtype = match m.get(&modtype_key).map(|v| v.deref()) {
            Some(Zval::Long(n)) => n,
            Some(other) => {
                vm.arg_type_error(
                    3,
                    &format!(
                        "the value for option \"modtype\" must be of type int, {} given",
                        other.value_name()
                    ),
                );
                return Zval::Null;
            }
            None => {
                vm.arg_value_error(
                    3,
                    "a modification entry must contain the \"modtype\" option",
                );
                return Zval::Null;
            }
        };
        if !matches!(
            modtype,
            BATCH_ADD | BATCH_REMOVE | BATCH_REPLACE | BATCH_REMOVE_ALL
        ) {
            vm.arg_value_error(
                3,
                "the value for option \"modtype\" must be LDAP_MODIFY_BATCH_ADD, \
                 LDAP_MODIFY_BATCH_REMOVE, LDAP_MODIFY_BATCH_REPLACE, or \
                 LDAP_MODIFY_BATCH_REMOVE_ALL",
            );
            return Zval::Null;
        }
        if modtype == BATCH_REMOVE_ALL && m.len() == 3 {
            vm.arg_value_error(
                3,
                "a modification entry must not contain the \"values\" option when option \
                 \"modtype\" is LDAP_MODIFY_BATCH_REMOVE_ALL",
            );
            return Zval::Null;
        }
        let values = match m.get(&values_key) {
            None => {
                if modtype != BATCH_REMOVE_ALL {
                    vm.arg_value_error(
                        3,
                        "a modification entry must contain the \"values\" option when the \
                         \"modtype\" option is not LDAP_MODIFY_BATCH_REMOVE_ALL",
                    );
                    return Zval::Null;
                }
                None
            }
            Some(v) => {
                let dv = v.deref();
                let Zval::Arr(arr) = &dv else {
                    vm.arg_type_error(
                        3,
                        &format!(
                            "the value for option \"values\" must be of type array, {} given",
                            dv.value_name()
                        ),
                    );
                    return Zval::Null;
                };
                if arr.is_empty() {
                    vm.arg_value_error(3, "the value for option \"values\" must not be empty");
                    return Zval::Null;
                }
                if !is_numerically_indexed(arr) {
                    vm.arg_value_error(
                        3,
                        "the value for option \"values\" must be an array with numeric keys",
                    );
                    return Zval::Null;
                }
                let mut vals = Vec::new();
                for (_, item) in arr.iter() {
                    vals.push(vm.zval_to_bytes_silent(&item));
                }
                Some(vals)
            }
        };
        let op = match modtype {
            BATCH_ADD => MOD_ADD,
            BATCH_REMOVE | BATCH_REMOVE_ALL => MOD_DELETE,
            _ => MOD_REPLACE,
        };
        parsed.push((attrib.as_bytes().to_vec(), op, values));
    }
    let Some(mut ctrls) = controls_arg(vm, args, 3, ld) else {
        return Zval::Bool(false);
    };
    let mut mods = Mods::new();
    for (name, op, values) in parsed {
        mods.push(op, &name, values);
    }
    let list = mods.build();
    let rc = unsafe {
        ldapc_modify_ext_s(
            ld,
            dn_c.as_ptr(),
            list,
            ctrls.ptr_or_null(),
            ptr::null_mut(),
        )
    };
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("Batch Modify: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn ldap_rename_impl(vm: &mut Vm, args: &mut CallArgs, ext: bool) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let dn = vm.zval_to_bytes_silent(&arg(args, 1));
    let rdn = vm.zval_to_bytes_silent(&arg(args, 2));
    let parent = vm.zval_to_bytes_silent(&arg(args, 3));
    let delete_old = truthy(&arg(args, 4));
    let Some(mut ctrls) = controls_arg(vm, args, 5, ld) else {
        return Zval::Bool(false);
    };
    let (Some(dn_c), Some(rdn_c)) = (
        CString::new(dn.clone()).ok(),
        CString::new(rdn.clone()).ok(),
    ) else {
        vm.arg_value_error(2, "must not contain null bytes");
        return Zval::Null;
    };
    // an empty new_parent means "keep the parent" (`newparent = NULL`)
    let parent_c = if parent.is_empty() {
        None
    } else {
        match CString::new(parent.clone()) {
            Ok(c) => Some(c),
            Err(_) => {
                vm.arg_value_error(4, "must not contain null bytes");
                return Zval::Null;
            }
        }
    };
    let parent_ptr = parent_c.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    let mut msgid: c_int = 0;
    let rc = unsafe {
        if ext {
            ldapc_rename(
                ld,
                dn_c.as_ptr(),
                rdn_c.as_ptr(),
                parent_ptr,
                delete_old as c_int,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
                &mut msgid,
            )
        } else {
            ldapc_rename_s(
                ld,
                dn_c.as_ptr(),
                rdn_c.as_ptr(),
                parent_ptr,
                delete_old as c_int,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
            )
        }
    };
    if rc != LDAP_SUCCESS {
        return Zval::Bool(false);
    }
    if !ext {
        return Zval::Bool(true);
    }
    let mut res: *mut c_void = ptr::null_mut();
    if unsafe { ldapc_result(ld, msgid, MSG_ALL, ptr::null_mut(), &mut res) } == -1 {
        warn(vm, "Rename operation failed");
        return Zval::Bool(false);
    }
    new_result(vm, res)
}

fn ldap_rename(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ldap_rename_impl(vm, args, false)
}
fn ldap_rename_ext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    ldap_rename_impl(vm, args, true)
}

// ---- errors ---------------------------------------------------------------------------------

fn ldap_errno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    Zval::Long(lderrno(ld) as i64)
}

fn ldap_err2str(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::from(err_string(to_long(&arg(args, 0)) as c_int))
}

fn ldap_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    Zval::from(err_string(lderrno(ld)))
}

fn ldap_compare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let dn = vm.zval_to_bytes_silent(&arg(args, 1));
    let attr = vm.zval_to_bytes_silent(&arg(args, 2));
    let mut value = vm.zval_to_bytes_silent(&arg(args, 3));
    let Some(mut ctrls) = controls_arg(vm, args, 4, ld) else {
        return Zval::Bool(false);
    };
    let Some(dn_c) = cstr_arg(vm, &dn, 2) else {
        return Zval::Null;
    };
    let Some(attr_c) = cstr_arg(vm, &attr, 3) else {
        return Zval::Null;
    };
    let mut bv = Berval {
        bv_len: value.len() as c_ulong,
        bv_val: value.as_mut_ptr() as *mut c_char,
    };
    let rc = unsafe {
        ldapc_compare_ext_s(
            ld,
            dn_c.as_ptr(),
            attr_c.as_ptr(),
            &mut bv,
            ctrls.ptr_or_null(),
            ptr::null_mut(),
        )
    };
    match rc {
        LDAP_COMPARE_TRUE => Zval::Bool(true),
        LDAP_COMPARE_FALSE => Zval::Bool(false),
        _ => {
            warn(vm, &format!("Compare: {}", err_string(rc)));
            Zval::Long(-1)
        }
    }
}

// ---- options --------------------------------------------------------------------------------

/// `php_ldap_controls_from_array` (ldap.c:790): each element is an array with
/// an "oid"; the resulting list is freed when this guard drops.
struct Controls {
    ptrs: Vec<*mut LDAPControl>,
}

impl Controls {
    fn empty() -> Controls {
        Controls {
            ptrs: vec![ptr::null_mut()],
        }
    }
    fn ptr(&mut self) -> *mut *mut LDAPControl {
        self.ptrs.as_mut_ptr()
    }

    /// NULL when no control was given: an empty list would override the
    /// connection's `LDAP_OPT_SERVER_CONTROLS` (ldap.c passes NULL there).
    fn ptr_or_null(&mut self) -> *mut *mut LDAPControl {
        if self.ptrs.len() == 1 {
            ptr::null_mut()
        } else {
            self.ptrs.as_mut_ptr()
        }
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        for p in self.ptrs.iter().take(self.ptrs.len() - 1) {
            if !p.is_null() {
                unsafe { ldapc_control_free(*p) };
            }
        }
    }
}

/// Parse the `?array $controls` argument at `i`. None after reporting an error.
fn controls_arg(vm: &mut Vm, args: &CallArgs, i: usize, ld: *mut c_void) -> Option<Controls> {
    if !has_arg(args, i) {
        return Some(Controls::empty());
    }
    match arg(args, i) {
        Zval::Null => Some(Controls::empty()),
        Zval::Arr(a) => controls_from_array(vm, &a, ld, i + 1),
        v => {
            vm.arg_type_error(
                i + 1,
                &format!("must be of type ?array, {} given", v.value_name()),
            );
            None
        }
    }
}

fn controls_from_array(vm: &mut Vm, a: &ZArray, ld: *mut c_void, argno: usize) -> Option<Controls> {
    let mut out = Controls::empty();
    for (_, v) in a.iter() {
        let dv = v.deref();
        let Zval::Arr(c) = &dv else {
            vm.arg_type_error(
                argno,
                "must contain only arrays, where each array is a control",
            );
            return None;
        };
        let ctrl = control_from_array(vm, c, ld)?;
        out.ptrs.insert(out.ptrs.len() - 1, ctrl);
    }
    Some(out)
}

/// An array-valued control's encoded value. `ber_flatten2(.., alloc=0)` points
/// the value at the builder's own buffer, so the builder must outlive
/// `ldap_control_create`; the C code keeps `ber` until its cleanup label.
struct Encoded {
    value: *mut Berval,
    ber: *mut BerElement,
    /// value bytes the library did not allocate (the `{v}` form)
    owned_value: bool,
}

impl Encoded {
    /// Read the value bytes for `ldap_control_create` before any drop.
    fn berval(&self) -> *mut Berval {
        self.value
    }
}

impl Drop for Encoded {
    fn drop(&mut self) {
        unsafe {
            if self.owned_value && !self.value.is_null() && !(*self.value).bv_val.is_null() {
                ber_memfree((*self.value).bv_val as *mut c_void);
            }
            if !self.value.is_null() {
                drop(Box::from_raw(self.value));
            }
            if !self.ber.is_null() {
                ber_free(self.ber, 1);
            }
        }
    }
}

/// One control: "oid" (required), "iscritical", "value".
fn control_from_array(vm: &mut Vm, c: &ZArray, ld: *mut c_void) -> Option<*mut LDAPControl> {
    let oid = match c.get(&Key::Str(ZStr::from("oid"))) {
        Some(v) => vm.zval_to_bytes_silent(&v),
        None => {
            let f = vm.current_function_name();
            vm.value_error(format!("{f}(): Control must have an \"oid\" key"));
            return None;
        }
    };
    let iscritical = c
        .query(&Key::Str(ZStr::from("iscritical")), truthy)
        .unwrap_or(false);
    // The raw value bytes must outlive ldap_control_create, which only copies
    // them with dupval; `keep` owning them is what the C code's zend_string is.
    // `keep` owns the bytes the berval points at until ldap_control_create
    // has copied them
    let (_keep, encoded, value): (Vec<u8>, Option<Encoded>, *mut Berval) =
        match c.get(&Key::Str(ZStr::from("value"))) {
            Some(v) => {
                let dv = v.deref();
                match &dv {
                    Zval::Arr(arr) => (
                        Vec::new(),
                        Some(encode_control_value(vm, &oid, arr, ld)?),
                        ptr::null_mut(),
                    ),
                    _ => {
                        let mut keep = vm.zval_to_bytes_silent(&dv);
                        let value = if keep.is_empty() {
                            ptr::null_mut()
                        } else {
                            let bv = Box::new(Berval {
                                bv_len: keep.len() as c_ulong,
                                bv_val: keep.as_mut_ptr() as *mut c_char,
                            });
                            Box::into_raw(bv)
                        };
                        (keep, None, value)
                    }
                }
            }
            None => (Vec::new(), None, ptr::null_mut()),
        };
    let value_ptr = match &encoded {
        Some(e) => e.berval(),
        None => value,
    };
    let Some(oid_c) = CString::new(oid.clone()).ok() else {
        let f = vm.current_function_name();
        vm.value_error(format!("{f}(): Control OID must not contain null bytes"));
        return None;
    };
    let mut ctrl: *mut LDAPControl = ptr::null_mut();
    let rc = unsafe {
        ldapc_control_create(
            oid_c.as_ptr(),
            iscritical as c_int,
            value_ptr,
            1, // dupval
            &mut ctrl,
        )
    };
    drop(encoded);
    if !value.is_null() {
        drop(unsafe { Box::from_raw(value) });
    }
    if rc != LDAP_SUCCESS {
        let f = vm.current_function_name();
        vm.value_error(format!("{f}(): Failed to create control"));
        return None;
    }
    Some(ctrl)
}

/// The array-valued controls PHP knows how to encode (ldap.c:455).
fn encode_control_value(vm: &mut Vm, oid: &[u8], arr: &ZArray, ld: *mut c_void) -> Option<Encoded> {
    let get = |name: &str| arr.get(&Key::Str(ZStr::from(name))).map(|v| v.deref());
    match oid {
        // LDAP_CONTROL_PAGEDRESULTS: { size, cookie }
        b"1.2.840.113556.1.4.319" => {
            let size = get("size").map(|v| to_long(&v)).unwrap_or(1);
            // the input cookie must stay alive for the call and is not owned by
            // the library afterwards
            let cookie = get("cookie")
                .map(|v| vm.zval_to_bytes_silent(&v))
                .unwrap_or_default();
            let mut cookie_bv = Berval {
                bv_len: cookie.len() as c_ulong,
                bv_val: cookie.as_ptr() as *mut c_char,
            };
            let mut out = Berval {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            let rc = unsafe {
                ldapc_create_page_control_value(ld, size as c_ulong, &mut cookie_bv, &mut out)
            };
            if rc != LDAP_SUCCESS {
                let msg = format!(
                    "Failed to create paged result control value: {} ({})",
                    err_string(rc),
                    rc
                );
                warn(vm, &msg);
                return None;
            }
            Some(Encoded {
                value: Box::into_raw(Box::new(out)),
                ber: ptr::null_mut(),
                owned_value: true,
            })
        }
        // LDAP_CONTROL_ASSERT: { filter }
        b"1.3.6.1.1.12" => {
            let Some(f) = get("filter") else {
                let name = vm.current_function_name();
                vm.value_error(format!("{name}(): Control must have a \"filter\" key"));
                return None;
            };
            let filter = vm.zval_to_bytes_silent(&f);
            let fc = CString::new(filter).ok()?;
            let mut out = Berval {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            // the library does not reset ld_errno here (openldap ITS#8674)
            let success: c_int = LDAP_SUCCESS;
            unsafe {
                ldapc_set_option(
                    ld,
                    OPT_ERROR_NUMBER,
                    &success as *const c_int as *const c_void,
                )
            };
            let rc = unsafe { ldapc_create_assertion_control_value(ld, fc.as_ptr(), &mut out) };
            if rc != LDAP_SUCCESS {
                let msg = format!(
                    "Failed to create assert control value: {} ({})",
                    err_string(rc),
                    rc
                );
                warn(vm, &msg);
                return None;
            }
            Some(Encoded {
                value: Box::into_raw(Box::new(out)),
                ber: ptr::null_mut(),
                owned_value: true,
            })
        }
        // LDAP_CONTROL_SORTREQUEST: a list of { attr, oid?, reverse? }
        b"1.2.840.113556.1.4.473" => {
            let mut num = arr.len() as i64;
            if !is_numerically_indexed(arr) {
                num = 0;
            }
            let mut keys: Vec<SortKey> = Vec::new();
            let mut names: Vec<CString> = Vec::new();
            let mut rules: Vec<CString> = Vec::new();
            for i in 0..num {
                let Some(kv) = arr.get(&Key::Int(i)) else {
                    warn(vm, "Failed to encode sort keys list");
                    return None;
                };
                let kv = kv.deref();
                let Zval::Arr(key) = &kv else {
                    warn(vm, "Failed to encode sort keys list");
                    return None;
                };
                let field = |n: &str| key.get(&Key::Str(ZStr::from(n))).map(|v| v.deref());
                let Some(attr) = field("attr") else {
                    let name = vm.current_function_name();
                    vm.value_error(format!("{name}(): Sort key list must have an \"attr\" key"));
                    return None;
                };
                names.push(CString::new(vm.zval_to_bytes_silent(&attr)).ok()?);
                let rule = field("oid").map(|v| vm.zval_to_bytes_silent(&v));
                rules.push(match &rule {
                    Some(r) => CString::new(r.clone()).ok()?,
                    None => CString::new("").unwrap(),
                });
                keys.push(SortKey {
                    attribute_type: names[names.len() - 1].as_ptr() as *mut c_char,
                    ordering_rule: match &rule {
                        Some(_) => rules[rules.len() - 1].as_ptr() as *mut c_char,
                        None => ptr::null_mut(),
                    },
                    reverse_order: field("reverse").is_some_and(|v| truthy(&v)) as c_int,
                });
            }
            let mut list: Vec<*mut SortKey> = keys.iter_mut().map(|k| k as *mut SortKey).collect();
            list.push(ptr::null_mut());
            let mut out = Berval {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            let rc = unsafe { ldapc_create_sort_control_value(ld, list.as_mut_ptr(), &mut out) };
            if rc != LDAP_SUCCESS {
                let msg = format!(
                    "Failed to create sort control value: {} ({})",
                    err_string(rc),
                    rc
                );
                warn(vm, &msg);
                return None;
            }
            // the library allocated the value bytes
            Some(Encoded {
                value: Box::into_raw(Box::new(out)),
                ber: ptr::null_mut(),
                owned_value: true,
            })
        }
        // LDAP_CONTROL_VLVREQUEST: { before, after, attrvalue|offset, count?, context? }
        b"2.16.840.1.113730.3.4.9" => {
            let before = match get("before") {
                Some(v) => to_long(&v) as c_int,
                None => {
                    let name = vm.current_function_name();
                    vm.value_error(format!(
                        "{name}(): Array value for VLV control must have a \"before\" key"
                    ));
                    return None;
                }
            };
            let after = match get("after") {
                Some(v) => to_long(&v) as c_int,
                None => {
                    let name = vm.current_function_name();
                    vm.value_error(format!(
                        "{name}(): Array value for VLV control must have an \"after\" key"
                    ));
                    return None;
                }
            };
            let mut info = VlvInfo {
                version: 0,
                before_count: before,
                after_count: after,
                offset: 0,
                count: 0,
                attrvalue: ptr::null_mut(),
                context: ptr::null_mut(),
                extradata: ptr::null_mut(),
            };
            #[allow(unused_assignments)]
            let mut attr_keep: Vec<u8> = Vec::new();
            #[allow(unused_assignments)]
            let mut ctx_keep: Vec<u8> = Vec::new();
            if let Some(v) = get("attrvalue") {
                attr_keep = vm.zval_to_bytes_silent(&v);
                info.attrvalue = Box::into_raw(Box::new(Berval {
                    bv_len: attr_keep.len() as c_ulong,
                    bv_val: attr_keep.as_mut_ptr() as *mut c_char,
                }));
            } else if let Some(v) = get("offset") {
                info.offset = to_long(&v) as c_int;
                match get("count") {
                    Some(c) => info.count = to_long(&c) as c_int,
                    None => {
                        let name = vm.current_function_name();
                        vm.value_error(format!(
                            "{name}(): Array value for VLV control must have a \"count\" key"
                        ));
                        return None;
                    }
                }
            } else {
                let name = vm.current_function_name();
                vm.value_error(format!(
                    "{name}(): Array value for VLV control must have either an \"attrvalue\" or an \"offset\" key"
                ));
                return None;
            }
            if let Some(v) = get("context") {
                ctx_keep = vm.zval_to_bytes_silent(&v);
                info.context = Box::into_raw(Box::new(Berval {
                    bv_len: ctx_keep.len() as c_ulong,
                    bv_val: ctx_keep.as_mut_ptr() as *mut c_char,
                }));
            }
            let mut out = Berval {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            let rc = unsafe { ldapc_create_vlv_control_value(ld, &mut info, &mut out) };
            if !info.attrvalue.is_null() {
                drop(unsafe { Box::from_raw(info.attrvalue) });
            }
            if !info.context.is_null() {
                drop(unsafe { Box::from_raw(info.context) });
            }
            if rc != LDAP_SUCCESS {
                let msg = format!(
                    "Failed to create VLV control value: {} ({})",
                    err_string(rc),
                    rc
                );
                warn(vm, &msg);
                return None;
            }
            // ldap_create_vlv_control_value allocates the value itself
            Some(Encoded {
                value: Box::into_raw(Box::new(out)),
                ber: ptr::null_mut(),
                owned_value: true,
            })
        }
        // LDAP_CONTROL_VALUESRETURNFILTER: { filter }, BER-encoded here
        b"1.2.826.0.1.3344810.2.3" => {
            let Some(f) = get("filter") else {
                let name = vm.current_function_name();
                vm.value_error(format!("{name}(): Control must have a \"filter\" key"));
                return None;
            };
            let filter = vm.zval_to_bytes_silent(&f);
            let fc = CString::new(filter.clone()).ok()?;
            let ber = unsafe { ber_alloc_t(0x01) }; // LBER_USE_DER
            if ber.is_null() {
                warn(vm, "Failed to allocate control value");
                return None;
            }
            let mut out = Berval {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            if unsafe { ldapc_put_vrFilter(ber, fc.as_ptr()) } == -1 {
                warn(
                    vm,
                    &format!(
                        "Failed to create control value: Bad ValuesReturnFilter: {}",
                        String::from_utf8_lossy(&filter)
                    ),
                );
                unsafe { ber_free(ber, 1) };
                return None;
            }
            // alloc=0: `out` points into the builder, which must stay alive
            let rc = unsafe { ber_flatten2(ber, &mut out, 0) };
            if rc == -1 {
                unsafe { ber_free(ber, 1) };
                return None;
            }
            Some(Encoded {
                value: Box::into_raw(Box::new(out)),
                ber,
                owned_value: false,
            })
        }
        // LDAP_CONTROL_PRE_READ / POST_READ: { attrs }
        b"1.3.6.1.1.13.1" | b"1.3.6.1.1.13.2" => {
            let Some(a) = get("attrs") else {
                let name = vm.current_function_name();
                vm.value_error(format!("{name}(): Control must have an \"attrs\" key"));
                return None;
            };
            let Zval::Arr(attrs) = a.deref() else {
                let name = vm.current_function_name();
                vm.value_error(format!("{name}(): Control must have an \"attrs\" key"));
                return None;
            };
            let mut names: Vec<CString> = Vec::new();
            for i in 0..attrs.len() {
                let Some(v) = attrs.get(&Key::Int(i as i64)) else {
                    warn(vm, "Failed to encode attribute list");
                    return None;
                };
                match CString::new(vm.zval_to_bytes_silent(&v.deref())) {
                    Ok(c) => names.push(c),
                    Err(_) => {
                        warn(vm, "Failed to encode attribute list");
                        return None;
                    }
                }
            }
            let ber = unsafe { ber_alloc_t(0x01) };
            if ber.is_null() {
                warn(vm, "Failed to allocate control value");
                return None;
            }
            let mut list: Vec<*const c_char> = names.iter().map(|c| c.as_ptr()).collect();
            list.push(ptr::null());
            unsafe { ber_init2(ber, ptr::null_mut(), 0x01) };
            // "{v}": a sequence of the NULL-terminated attribute names
            let rc = unsafe { ber_printf(ber, c"{v}".as_ptr(), list.as_ptr()) };
            let mut out = Berval {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            if rc == -1 {
                warn(vm, "Failed to encode attribute list");
                unsafe { ber_free(ber, 1) };
                return None;
            }
            let err = unsafe { ber_flatten2(ber, &mut out, 0) };
            if err < 0 {
                unsafe { ber_free(ber, 1) };
                warn(vm, &format!("Failed to encode control value ({err})"));
                return None;
            }
            Some(Encoded {
                value: Box::into_raw(Box::new(out)),
                ber,
                owned_value: false,
            })
        }
        _ => {
            let name = vm.current_function_name();
            vm.type_error(format!(
                "{name}(): Control OID {} cannot be of type array",
                String::from_utf8_lossy(oid)
            ));
            None
        }
    }
}

/// `_php_ldap_control_to_array` (ldap.c:280).
fn control_to_array(ld: *mut c_void, ctrl: *mut LDAPControl, request: bool) -> Zval {
    let c = unsafe { &*(ctrl as *const Control) };
    let oid = unsafe { CStr::from_ptr(c.ldctl_oid).to_bytes().to_vec() };
    let mut out = ZArray::new();
    out.set(
        Key::Str(ZStr::from("oid")),
        Zval::Str(ZStr::from(oid.clone())),
    );
    if request {
        out.set(
            Key::Str(ZStr::from("iscritical")),
            Zval::Bool(c.ldctl_iscritical != 0),
        );
    }
    let value = match oid.as_slice() {
        // pre-read / post-read response: { "dn", attr => [values] }
        b"1.3.6.1.1.13.1" | b"1.3.6.1.1.13.2" => {
            let b = unsafe { ber_init(ctl_value_mut(ctrl)) };
            if b.is_null() {
                Zval::Null
            } else {
                let v = unsafe { read_attr_sequence(b) };
                unsafe { ber_free(b, 1) };
                v
            }
        }
        // password policy response: { expire, grace, error? }
        b"1.3.6.1.4.1.42.2.27.8.5.1" => {
            let mut expire: c_int = 0;
            let mut grace: c_int = 0;
            let mut err: c_int = 0;
            let rc = unsafe {
                ldapc_parse_passwordpolicy_control(ld, ctrl, &mut expire, &mut grace, &mut err)
            };
            if rc == LDAP_SUCCESS {
                let mut v = ZArray::new();
                v.set(Key::Str(ZStr::from("expire")), Zval::Long(expire as i64));
                v.set(Key::Str(ZStr::from("grace")), Zval::Long(grace as i64));
                if err != 0 {
                    v.set(Key::Str(ZStr::from("error")), Zval::Long(err as i64));
                }
                Zval::arr(v)
            } else {
                Zval::Null
            }
        }
        // paged results response: { size, cookie }
        b"1.2.840.113556.1.4.319" => {
            if c.ldctl_value.bv_len == 0 {
                Zval::Null
            } else {
                let mut size: c_int = 0;
                let mut cookie = Berval {
                    bv_len: 0,
                    bv_val: ptr::null_mut(),
                };
                let rc =
                    unsafe { ldapc_parse_pageresponse_control(ld, ctrl, &mut size, &mut cookie) };
                let v = if rc == LDAP_SUCCESS {
                    let mut v = ZArray::new();
                    v.set(Key::Str(ZStr::from("size")), Zval::Long(size as i64));
                    v.set(
                        Key::Str(ZStr::from("cookie")),
                        Zval::Str(unsafe { berval_str(&cookie) }),
                    );
                    Zval::arr(v)
                } else {
                    Zval::Null
                };
                if !cookie.bv_val.is_null() {
                    unsafe { ldapc_memfree(cookie.bv_val as *mut c_void) };
                }
                v
            }
        }
        // VLV response: { target, count, errcode, context? }
        b"2.16.840.1.113730.3.4.10" => {
            if c.ldctl_value.bv_len == 0 {
                Zval::Null
            } else {
                let mut target: c_int = 0;
                let mut count: c_int = 0;
                let mut errcode: c_int = 0;
                let mut context: *mut Berval = ptr::null_mut();
                let rc = unsafe {
                    ldapc_parse_vlvresponse_control(
                        ld,
                        ctrl,
                        &mut target,
                        &mut count,
                        &mut context,
                        &mut errcode,
                    )
                };
                let v = if rc == LDAP_SUCCESS {
                    let mut v = ZArray::new();
                    v.set(Key::Str(ZStr::from("target")), Zval::Long(target as i64));
                    v.set(Key::Str(ZStr::from("count")), Zval::Long(count as i64));
                    v.set(Key::Str(ZStr::from("errcode")), Zval::Long(errcode as i64));
                    if !context.is_null() {
                        v.set(
                            Key::Str(ZStr::from("context")),
                            Zval::Str(unsafe { berval_str(context) }),
                        );
                    }
                    Zval::arr(v)
                } else {
                    Zval::Null
                };
                if !context.is_null() {
                    unsafe { ber_memfree(context as *mut c_void) };
                }
                v
            }
        }
        // sort response: { errcode, attribute? }
        b"1.2.840.113556.1.4.474" => {
            if c.ldctl_value.bv_len == 0 {
                Zval::Null
            } else {
                let mut errcode: c_int = 0;
                let mut attribute: *mut c_char = ptr::null_mut();
                let rc = unsafe {
                    ldapc_parse_sortresponse_control(ld, ctrl, &mut errcode, &mut attribute)
                };

                if rc == LDAP_SUCCESS {
                    let mut v = ZArray::new();
                    v.set(Key::Str(ZStr::from("errcode")), Zval::Long(errcode as i64));
                    if !attribute.is_null() {
                        let s =
                            ZStr::from(unsafe { CStr::from_ptr(attribute).to_bytes().to_vec() });
                        v.set(Key::Str(ZStr::from("attribute")), Zval::Str(s));
                        unsafe { ldapc_memfree(attribute as *mut c_void) };
                    }
                    Zval::arr(v)
                } else {
                    Zval::Null
                }
            }
        }
        _ => {
            if c.ldctl_value.bv_len > 0 {
                Zval::Str(unsafe { berval_str(&c.ldctl_value) })
            } else {
                Zval::Null
            }
        }
    };
    out.set(Key::Str(ZStr::from("value")), value);
    Zval::arr(out)
}

/// `ctrl->ldctl_value` as a mutable berval (`ber_init` reads it in place).
unsafe fn ctl_value_mut(ctrl: *mut LDAPControl) -> *mut Berval {
    unsafe { ptr::addr_of_mut!((*(ctrl as *mut Control)).ldctl_value) }
}

/// The pre-read/post-read control's `{m{ {m [W]} }}` walk (ldap.c:349): the
/// DN, then one `attribute => [values]` entry per attribute.
unsafe fn read_attr_sequence(ber: *mut BerElement) -> Zval {
    // "m" fills a `struct berval` the caller owns and allocates bv_val itself
    let mut dn = Berval {
        bv_len: 0,
        bv_val: ptr::null_mut(),
    };
    if unsafe { ber_scanf(ber, c"{m{".as_ptr(), &mut dn) } == -1 {
        return Zval::Null;
    }
    let mut value = ZArray::new();
    value.set(
        Key::Str(ZStr::from("dn")),
        Zval::Str(unsafe { berval_str(&dn) }),
    );
    loop {
        let mut name = Berval {
            bv_len: 0,
            bv_val: ptr::null_mut(),
        };
        if unsafe { ber_scanf(ber, c"{m".as_ptr(), &mut name) } == -1 {
            break;
        }
        let mut vals: BerVarray = ptr::null_mut();
        if unsafe { ber_scanf(ber, c"[W]".as_ptr(), &mut vals) } == -1 || vals.is_null() {
            break;
        }
        let mut tmp = ZArray::new();
        let mut i = 0;
        loop {
            // `vals[i].bv_val != NULL` terminates the array (ldap.c:358)
            let bv = unsafe { vals.add(i) };
            if unsafe { (*bv).bv_val.is_null() } {
                break;
            }
            tmp.push(Zval::Str(unsafe { berval_str(bv) }));
            i += 1;
        }
        if !name.bv_val.is_null() {
            let key = unsafe { CStr::from_ptr(name.bv_val).to_bytes().to_vec() };
            value.set(Key::Str(ZStr::from(key)), Zval::arr(tmp));
        }
        unsafe { ber_bvarray_free(vals) };
    }
    Zval::arr(value)
}

/// `_php_ldap_controls_to_array` (ldap.c:766): keyed by OID; frees the list.
fn controls_to_array(ld: *mut c_void, ctrls: *mut *mut LDAPControl, request: bool) -> ZArray {
    let mut out = ZArray::new();
    if ctrls.is_null() {
        return out;
    }
    let mut i = 0;
    loop {
        let c = unsafe { *ctrls.add(i) };
        if c.is_null() {
            break;
        }
        let oid = unsafe {
            CStr::from_ptr((*(c as *const Control)).ldctl_oid)
                .to_bytes()
                .to_vec()
        };
        let v = control_to_array(ld, c, request);
        out.set(Key::Str(ZStr::from(oid)), v);
        i += 1;
    }
    unsafe { ldapc_controls_free(ctrls) };
    out
}

/// The integer-valued options `ldap_get_option` reads as an `int`.
const INT_OPTS: &[c_int] = &[
    2, 3, 4, 17, 49, 8, 9, 24843, 24582, 24587, 24583, 24603, 25344, 25345, 25346,
];
/// The string-valued options `ldap_get_option` reads as a `char *`.
const STR_OPTS: &[c_int] = &[
    50, 48, 24832, 24833, 24834, 24835, 24844, 24579, 24578, 24580, 24584, 24581, 24585, 24593,
    24592, 24590, 51,
];
/// `LDAP_OPT_NETWORK_TIMEOUT` / `LDAP_OPT_TIMEOUT`: a `struct timeval`.
const TIMEVAL_OPTS: &[c_int] = &[20485, 20482];

fn ldap_get_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // a NULL connection reads the library's global options
    let ldap = match arg(args, 0) {
        Zval::Null => ptr::null_mut(),
        _ => {
            let Some(o) = link_arg(vm, args, 0) else {
                return Zval::Null;
            };
            match link_ptr(vm, &o) {
                Some(p) => p,
                None => return Zval::Null,
            }
        }
    };
    let option = to_long(&arg(args, 1)) as c_int;
    let out = if INT_OPTS.contains(&option) {
        let mut val: c_int = 0;
        if unsafe { ldapc_get_option(ldap, option, &mut val as *mut c_int as *mut c_void) } != 0 {
            return Zval::Bool(false);
        }
        Zval::Long(val as i64)
    } else if TIMEVAL_OPTS.contains(&option) {
        let mut tv: *mut Timeval = ptr::null_mut();
        let rc =
            unsafe { ldapc_get_option(ldap, option, &mut tv as *mut *mut Timeval as *mut c_void) };
        if rc != 0 || tv.is_null() {
            if !tv.is_null() {
                unsafe { ldapc_memfree(tv as *mut c_void) };
            }
            return Zval::Bool(false);
        }
        let secs = unsafe { (*tv).tv_sec };
        unsafe { ldapc_memfree(tv as *mut c_void) };
        Zval::Long(secs as i64)
    } else if STR_OPTS.contains(&option) {
        let mut val: *mut c_char = ptr::null_mut();
        let rc =
            unsafe { ldapc_get_option(ldap, option, &mut val as *mut *mut c_char as *mut c_void) };
        if rc != 0 || val.is_null() || unsafe { *val } == 0 {
            if !val.is_null() {
                unsafe { ldapc_memfree(val as *mut c_void) };
            }
            return Zval::Bool(false);
        }
        let s = ZStr::from(unsafe { CStr::from_ptr(val).to_bytes().to_vec() });
        unsafe { ldapc_memfree(val as *mut c_void) };
        Zval::Str(s)
    } else if option == 18 || option == 19 {
        let mut ctrls: *mut *mut LDAPControl = ptr::null_mut();
        let rc = unsafe {
            ldapc_get_option(
                ldap,
                option,
                &mut ctrls as *mut *mut *mut LDAPControl as *mut c_void,
            )
        };
        if rc != 0 || ctrls.is_null() {
            if !ctrls.is_null() {
                unsafe { ldapc_memfree(ctrls as *mut c_void) };
            }
            return Zval::Bool(false);
        }
        Zval::arr(controls_to_array(ldap, ctrls, true))
    } else {
        vm.arg_value_error(2, "must be a valid LDAP option");
        return Zval::Null;
    };
    // `ZEND_TRY_ASSIGN_REF_LONG(retval, val)`: the third argument is by
    // reference, so read the slot un-dereferenced
    if has_arg(args, 2)
        && let Zval::Ref(r) = (*args.at(2)).clone()
    {
        r.set(out);
    }
    Zval::Bool(true)
}

/// The TLS options whose change needs a fresh context (ldap.c:3179).
const TLS_CTX_OPTS: &[c_int] = &[24582, 24587, 24583, 24603];
/// The TLS file options, which also reset the context when set.
const TLS_FILE_OPTS: &[c_int] = &[24579, 24578, 24580, 24584, 24581, 24585, 24592, 24590];

fn ldap_set_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ldap = match arg(args, 0) {
        Zval::Null => ptr::null_mut(),
        _ => {
            let Some(o) = link_arg(vm, args, 0) else {
                return Zval::Null;
            };
            match link_ptr(vm, &o) {
                Some(p) => p,
                None => return Zval::Null,
            }
        }
    };
    let option = to_long(&arg(args, 1)) as c_int;
    let newval = arg(args, 2);
    if TLS_CTX_OPTS.contains(&option) || TLS_FILE_OPTS.contains(&option) {
        vm.ext.ldap_mut().tls_newctx = true;
    }
    let rc = if option == 8 || option == 9 || option == 24843 {
        // LDAP_OPT_ON is `&ber_pvt_opt_on` (ldap.h:231), not just any pointer:
        // libldap compares the value against that address
        static mut OPT_ON: [u8; 8] = [0; 8];
        let on: *const c_void = ptr::addr_of!(OPT_ON) as *const c_void;
        let val = if truthy(&newval) { on } else { ptr::null() };
        unsafe { ldapc_set_option(ldap, option, val) }
    } else if INT_OPTS.contains(&option) || option == 20481 || TLS_CTX_OPTS.contains(&option) {
        let Some(lval) = option_int(vm, &newval) else {
            return Zval::Null;
        };
        let val = lval as c_int;
        unsafe { ldapc_set_option(ldap, option, &val as *const c_int as *const c_void) }
    } else if TIMEVAL_OPTS.contains(&option) {
        let Some(lval) = option_int(vm, &newval) else {
            return Zval::Null;
        };
        let tv = Timeval {
            tv_sec: lval as c_long,
            tv_usec: 0,
            _pad: 0,
        };
        unsafe { ldapc_set_option(ldap, option, &tv as *const Timeval as *const c_void) }
    } else if STR_OPTS.contains(&option) || TLS_FILE_OPTS.contains(&option) {
        let Some(val) = option_string(vm, &newval) else {
            return Zval::Null;
        };
        unsafe { ldapc_set_option(ldap, option, val.as_ptr() as *const c_void) }
    } else if option == 18 || option == 19 {
        let dv = newval.deref();
        let Zval::Arr(a) = &dv else {
            let opt_name = if option == 18 {
                "LDAP_OPT_SERVER_CONTROLS"
            } else {
                "LDAP_OPT_CLIENT_CONTROLS"
            };
            vm.arg_type_error(
                3,
                &format!(
                    "must be of type array for the {opt_name} option, {} given",
                    dv.value_name()
                ),
            );
            return Zval::Null;
        };
        let Some(mut ctrls) = controls_from_array(vm, a, ldap, 3) else {
            return Zval::Bool(false);
        };
        unsafe { ldapc_set_option(ldap, option, ctrls.ptr() as *const c_void) }
    } else {
        vm.arg_value_error(2, "must be a valid LDAP option");
        return Zval::Null;
    };
    Zval::Bool(rc == LDAP_SUCCESS)
}

/// `zval_try_get_long` for an int option: a TypeError when it is not an int.
fn option_int(vm: &mut Vm, v: &Zval) -> Option<i64> {
    let d = v.deref();
    // `zval_try_get_long` converts only an int; bool, float and string all fail
    match &d {
        Zval::Long(n) => Some(*n),
        _ => {
            vm.arg_type_error(
                3,
                &format!(
                    "must be of type int for the given option, {} given",
                    d.value_name()
                ),
            );
            None
        }
    }
}

/// `zval_try_get_string` for a string option.
fn option_string(vm: &mut Vm, v: &Zval) -> Option<CString> {
    let d = v.deref();
    match &d {
        Zval::Str(s) => match CString::new(s.as_bytes().to_vec()) {
            Ok(c) => Some(c),
            Err(_) => {
                vm.arg_value_error(3, "must not contain null bytes");
                None
            }
        },
        _ => {
            let b = vm.zval_to_bytes_silent(&d);
            match CString::new(b) {
                Ok(c) => Some(c),
                Err(_) => {
                    vm.arg_value_error(3, "must not contain null bytes");
                    None
                }
            }
        }
    }
}

// ---- parse result / reference / exop --------------------------------------------------------

/// `ZEND_TRY_ASSIGN_REF_*`: write an output argument through its reference.
fn set_out(args: &mut CallArgs, i: usize, v: Zval) {
    if let Some(slot) = args.get(i) {
        let target = slot.to_value();
        drop(slot);
        match target {
            Zval::Ref(r) => {
                r.set(v);
            }
            _ => drop(args.replace(i, v)),
        }
    }
}

fn ldap_parse_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(r) = result_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &r) else {
        return Zval::Null;
    };
    let want_matched = has_arg(args, 3);
    let want_msg = has_arg(args, 4);
    let want_refs = has_arg(args, 5);
    let want_ctrls = has_arg(args, 6);
    let mut errcode: c_int = 0;
    let mut matched: *mut c_char = ptr::null_mut();
    let mut msg: *mut c_char = ptr::null_mut();
    let mut refs: *mut *mut c_char = ptr::null_mut();
    let mut ctrls: *mut *mut LDAPControl = ptr::null_mut();
    let rc = unsafe {
        ldapc_parse_result(
            ld,
            res,
            &mut errcode,
            if want_matched {
                &mut matched
            } else {
                ptr::null_mut()
            },
            if want_msg { &mut msg } else { ptr::null_mut() },
            if want_refs {
                &mut refs
            } else {
                ptr::null_mut()
            },
            if want_ctrls {
                &mut ctrls
            } else {
                ptr::null_mut()
            },
            0,
        )
    };
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("Unable to parse result: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    set_out(args, 2, Zval::Long(errcode as i64));
    if want_ctrls {
        let v = Zval::arr(controls_to_array(ld, ctrls, false));
        set_out(args, 6, v);
    }
    if want_refs {
        let mut a = ZArray::new();
        if !refs.is_null() {
            let mut i = 0;
            loop {
                let p = unsafe { *refs.add(i) };
                if p.is_null() {
                    break;
                }
                a.push(Zval::Str(unsafe {
                    ZStr::from(CStr::from_ptr(p).to_bytes().to_vec())
                }));
                i += 1;
            }
            unsafe { ldapc_memvfree(refs as *mut *mut c_void) };
        }
        set_out(args, 5, Zval::arr(a));
    }
    if want_msg {
        let v = match unsafe { take_string(msg) } {
            Some(s) => Zval::Str(s),
            None => Zval::Str(ZStr::empty()),
        };
        set_out(args, 4, v);
    }
    if want_matched {
        let v = match unsafe { take_string(matched) } {
            Some(s) => Zval::Str(s),
            None => Zval::Str(ZStr::empty()),
        };
        set_out(args, 3, v);
    }
    Zval::Bool(true)
}

/// Read a `char **` referral list into an array and free it.
fn referrals_array(refs: *mut *mut c_char) -> ZArray {
    let mut a = ZArray::new();
    if refs.is_null() {
        return a;
    }
    let mut i = 0;
    loop {
        let p = unsafe { *refs.add(i) };
        if p.is_null() {
            break;
        }
        a.push(Zval::Str(unsafe {
            ZStr::from(CStr::from_ptr(p).to_bytes().to_vec())
        }));
        i += 1;
    }
    unsafe { ldapc_memvfree(refs as *mut *mut c_void) };
    a
}

fn ldap_parse_reference(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(eo) = entry_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some((e, _)) = entry_parts(&eo) else {
        return Zval::Null;
    };
    let mut refs: *mut *mut c_char = ptr::null_mut();
    if unsafe { ldapc_parse_reference(ld, e, &mut refs, ptr::null_mut(), 0) } != LDAP_SUCCESS {
        return Zval::Bool(false);
    }
    set_out(args, 2, Zval::arr(referrals_array(refs)));
    Zval::Bool(true)
}

fn ldap_parse_exop(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let Some(r) = result_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(res) = result_ptr(vm, &r) else {
        return Zval::Null;
    };
    let want_data = has_arg(args, 2);
    let want_oid = has_arg(args, 3);
    let mut oid: *mut c_char = ptr::null_mut();
    let mut data: *mut Berval = ptr::null_mut();
    let rc = unsafe {
        ldapc_parse_extended_result(
            ld,
            res,
            if want_oid { &mut oid } else { ptr::null_mut() },
            if want_data {
                &mut data
            } else {
                ptr::null_mut()
            },
            0,
        )
    };
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!(
                "Unable to parse extended operation result: {}",
                err_string(rc)
            ),
        );
        return Zval::Bool(false);
    }
    if want_oid {
        let v = match unsafe { take_string(oid) } {
            Some(s) => Zval::Str(s),
            None => Zval::Str(ZStr::empty()),
        };
        set_out(args, 3, v);
    }
    if want_data {
        let v = if data.is_null() {
            Zval::Str(ZStr::empty())
        } else {
            let s = unsafe { berval_str(data) };
            unsafe {
                if !(*data).bv_val.is_null() {
                    ldapc_memfree((*data).bv_val as *mut c_void);
                }
                ldapc_memfree(data as *mut c_void);
            }
            Zval::Str(s)
        };
        set_out(args, 2, v);
    }
    Zval::Bool(true)
}

fn ldap_start_tls(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let protocol: c_int = VERSION3;
    let mut rc = unsafe {
        ldapc_set_option(
            ld,
            OPT_PROTOCOL_VERSION,
            &protocol as *const c_int as *const c_void,
        )
    };
    if rc == LDAP_SUCCESS && vm.ext.ldap.as_ref().is_some_and(|l| l.tls_newctx) {
        rc = tls_newctx(ld);
    }
    if rc == LDAP_SUCCESS {
        rc = unsafe { ldapc_start_tls_s(ld, ptr::null_mut(), ptr::null_mut()) };
    }
    if rc != LDAP_SUCCESS {
        warn(vm, &format!("Unable to start TLS: {}", err_string(rc)));
        return Zval::Bool(false);
    }
    vm.ext.ldap_mut().tls_newctx = false;
    Zval::Bool(true)
}

/// `_php_ldap_tls_newctx` (ldap.c:3762): inherit the global TLS files, then
/// force a new context.
fn tls_newctx(ld: *mut c_void) -> c_int {
    for opt in TLS_FILE_OPTS {
        let mut path: *mut c_char = ptr::null_mut();
        unsafe { ldapc_get_option(ld, *opt, &mut path as *mut *mut c_char as *mut c_void) };
        if !path.is_null() {
            unsafe { ldapc_memfree(path as *mut c_void) };
            continue;
        }
        unsafe {
            ldapc_get_option(
                ptr::null_mut(),
                *opt,
                &mut path as *mut *mut c_char as *mut c_void,
            )
        };
        if !path.is_null() {
            unsafe { ldapc_set_option(ld, *opt, path as *const c_void) };
            unsafe { ldapc_memfree(path as *mut c_void) };
        }
    }
    for opt in [24583 as c_int, 24603] {
        let mut v: c_int = 0;
        unsafe { ldapc_get_option(ld, opt, &mut v as *mut c_int as *mut c_void) };
        if v <= 0 {
            unsafe { ldapc_get_option(ptr::null_mut(), opt, &mut v as *mut c_int as *mut c_void) };
            if v > 0 {
                unsafe { ldapc_set_option(ld, opt, &v as *const c_int as *const c_void) };
            }
        }
    }
    let val: c_int = 0;
    unsafe { ldapc_set_option(ld, OPT_X_TLS_NEWCTX, &val as *const c_int as *const c_void) }
}

fn ldap_set_rebind_proc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(_ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    // The 3-arg OpenLDAP rebind entry point needs a C trampoline that re-enters
    // the VM. The callback is stored on the connection here; until such a
    // trampoline exists a referral chase reports the library's own error.
    let cb = arg(args, 1);
    let value = if cb.is_null() { None } else { Some(cb) };
    l.native(|d: &mut LinkData| d.rebind.set(value));
    Zval::Bool(true)
}

// ---- escape ---------------------------------------------------------------------------------

/// `ldap_escape` (ldap.c:3946).
fn ldap_escape(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = vm.zval_to_bytes_silent(&arg(args, 0));
    let ignore = if has_arg(args, 1) {
        vm.zval_to_bytes_silent(&arg(args, 1))
    } else {
        Vec::new()
    };
    let flags = if has_arg(args, 2) {
        to_long(&arg(args, 2))
    } else {
        0
    };
    if value.is_empty() {
        return Zval::Str(ZStr::empty());
    }
    let mut map = [false; 256];
    let mut have_list = false;
    if flags & 1 != 0 {
        have_list = true;
        for c in b"\\*()\0" {
            map[*c as usize] = true;
        }
    }
    if flags & 2 != 0 {
        have_list = true;
        for c in b"\\,=+<>;\"#\r" {
            map[*c as usize] = true;
        }
    }
    if !have_list {
        map = [true; 256];
    }
    for c in &ignore {
        map[*c as usize] = false;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(value.len());
    for (i, &b) in value.iter().enumerate() {
        // RFC 4514: an edge space is escaped only in DN mode
        let edge_space = flags & 2 != 0 && (i == 0 || i + 1 == value.len()) && b == b' ';
        if map[b as usize] || edge_space {
            out.push(b'\\');
            out.push(HEX[(b >> 4) as usize]);
            out.push(HEX[(b & 0x0f) as usize]);
        } else {
            out.push(b);
        }
    }
    Zval::Str(ZStr::from(out))
}

// ---- extended operations -------------------------------------------------------------------

fn do_exop(vm: &mut Vm, args: &mut CallArgs, force_sync: bool) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if !force_sync && nargs > 4 {
        vm.deprecated(
            "Calling ldap_exop() with more than 4 arguments is deprecated, use ldap_exop_sync() instead",
        );
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let oid = vm.zval_to_bytes_silent(&arg(args, 1));
    if oid.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    // `lreqdata` is only filled when a value was passed at all: an empty string
    // is still a (zero-length) value, while null leaves `bv_len` at 0 and the
    // pointer is then dropped from the call (ldap.c:4097)
    // `lreqdata.bv_len > 0 ? &lreqdata : NULL` (ldap.c:4133): the berval is
    // passed whenever it carries bytes, however the argument was spelled
    let mut data = opt_bytes(vm, args, 2).unwrap_or_default();
    let Some(mut ctrls) = controls_arg(vm, args, 3, ld) else {
        return Zval::Bool(false);
    };
    let want_data = has_arg(args, 4);
    let want_oid = has_arg(args, 5);
    let Some(oid_c) = cstr_arg_any(vm, &oid, 2) else {
        return Zval::Null;
    };
    let req = if data.is_empty() {
        ptr::null_mut()
    } else {
        berval_arg(&mut data)
    };
    // `force_sync || retdata`: the synchronous form
    if force_sync || want_data {
        let mut retoid: *mut c_char = ptr::null_mut();
        let mut retdata: *mut Berval = ptr::null_mut();
        let rc = unsafe {
            ldapc_extended_operation_s(
                ld,
                oid_c.as_ptr(),
                req,
                ctrls.ptr_or_null(),
                ptr::null_mut(),
                if want_oid {
                    &mut retoid
                } else {
                    ptr::null_mut()
                },
                &mut retdata,
            )
        };
        if !req.is_null() {
            drop(unsafe { Box::from_raw(req) });
        }
        if rc != LDAP_SUCCESS {
            warn(
                vm,
                &format!(
                    "Extended operation {} failed: {} ({})",
                    String::from_utf8_lossy(&oid),
                    err_string(rc),
                    rc
                ),
            );
            return Zval::Bool(false);
        }
        if want_oid {
            let v = match unsafe { take_string(retoid) } {
                Some(s) => Zval::Str(s),
                None => Zval::Str(ZStr::empty()),
            };
            set_out(args, 5, v);
        }
        if want_data {
            let v = if retdata.is_null() {
                Zval::Str(ZStr::empty())
            } else {
                let s = unsafe { berval_str(retdata) };
                unsafe {
                    if !(*retdata).bv_val.is_null() {
                        ldapc_memfree((*retdata).bv_val as *mut c_void);
                    }
                    ldapc_memfree(retdata as *mut c_void);
                }
                Zval::Str(s)
            };
            set_out(args, 4, v);
        }
        return Zval::Bool(true);
    }
    let mut msgid: c_int = 0;
    let rc = unsafe {
        ldapc_extended_operation(
            ld,
            oid_c.as_ptr(),
            req,
            ctrls.ptr_or_null(),
            ptr::null_mut(),
            &mut msgid,
        )
    };
    if !req.is_null() {
        drop(unsafe { Box::from_raw(req) });
    }
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!(
                "Extended operation {} failed: {} ({})",
                String::from_utf8_lossy(&oid),
                err_string(rc),
                rc
            ),
        );
        return Zval::Bool(false);
    }
    let mut res: *mut c_void = ptr::null_mut();
    if unsafe { ldapc_result(ld, msgid, MSG_ALL, ptr::null_mut(), &mut res) } == -1 {
        warn(
            vm,
            &format!(
                "Extended operation {} failed",
                String::from_utf8_lossy(&oid)
            ),
        );
        return Zval::Bool(false);
    }
    new_result(vm, res)
}

fn ldap_exop(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_exop(vm, args, false)
}
fn ldap_exop_sync(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_exop(vm, args, true)
}

/// `ldap_exop_passwd` (ldap.c:4165).
fn ldap_exop_passwd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let mut user = opt_bytes(vm, args, 1).unwrap_or_default();
    let mut oldpw = opt_bytes(vm, args, 2).unwrap_or_default();
    let mut newpw = opt_bytes(vm, args, 3).unwrap_or_default();
    let want_ctrls = has_arg(args, 4);
    let mut request: [*mut LDAPControl; 2] = [ptr::null_mut(), ptr::null_mut()];
    if want_ctrls {
        let mut ctrl: *mut LDAPControl = ptr::null_mut();
        if unsafe { ldapc_create_passwordpolicy_control(ld, &mut ctrl) } == LDAP_SUCCESS {
            request[0] = ctrl;
        }
    }
    let mut lu = Berval {
        bv_len: user.len() as c_ulong,
        bv_val: user.as_mut_ptr() as *mut c_char,
    };
    let mut lo = Berval {
        bv_len: oldpw.len() as c_ulong,
        bv_val: oldpw.as_mut_ptr() as *mut c_char,
    };
    let mut ln = Berval {
        bv_len: newpw.len() as c_ulong,
        bv_val: newpw.as_mut_ptr() as *mut c_char,
    };
    let mut msgid: c_int = 0;
    let rc = unsafe {
        ldapc_passwd(
            ld,
            &mut lu,
            if oldpw.is_empty() {
                ptr::null_mut()
            } else {
                &mut lo
            },
            if newpw.is_empty() {
                ptr::null_mut()
            } else {
                &mut ln
            },
            request.as_mut_ptr(),
            ptr::null_mut(),
            &mut msgid,
        )
    };
    if !request[0].is_null() {
        unsafe { ldapc_control_free(request[0]) };
    }
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!(
                "Passwd modify extended operation failed: {} ({})",
                err_string(rc),
                rc
            ),
        );
        return Zval::Bool(false);
    }
    let mut res: *mut c_void = ptr::null_mut();
    let got = unsafe { ldapc_result(ld, msgid, MSG_ALL, ptr::null_mut(), &mut res) };
    if got < 0 || res.is_null() {
        let e = lderrno(ld);
        warn(
            vm,
            &format!(
                "Passwd modify extended operation failed: {} ({})",
                err_string(e),
                e
            ),
        );
        return Zval::Bool(false);
    }
    let mut generated = Berval {
        bv_len: 0,
        bv_val: ptr::null_mut(),
    };
    let rc = unsafe { ldapc_parse_passwd(ld, res, &mut generated) };
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!(
                "Passwd modify extended operation failed: {} ({})",
                err_string(rc),
                rc
            ),
        );
        unsafe { ldapc_msgfree(res) };
        return Zval::Bool(false);
    }
    let mut err: c_int = 0;
    let mut errmsg: *mut c_char = ptr::null_mut();
    let mut sctrls: *mut *mut LDAPControl = ptr::null_mut();
    let rc = unsafe {
        ldapc_parse_result(
            ld,
            res,
            &mut err,
            ptr::null_mut(),
            &mut errmsg,
            ptr::null_mut(),
            if want_ctrls {
                &mut sctrls
            } else {
                ptr::null_mut()
            },
            0,
        )
    };
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!(
                "Passwd modify extended operation failed: {} ({})",
                err_string(rc),
                rc
            ),
        );
        unsafe { ldapc_msgfree(res) };
        return Zval::Bool(false);
    }
    if want_ctrls {
        let v = Zval::arr(controls_to_array(ld, sctrls, false));
        set_out(args, 4, v);
    }
    let result = if newpw.is_empty() {
        if generated.bv_len == 0 {
            Zval::Str(ZStr::empty())
        } else {
            Zval::Str(unsafe { berval_str(&generated) })
        }
    } else if err == LDAP_SUCCESS {
        Zval::Bool(true)
    } else {
        let m = if errmsg.is_null() {
            err_string(err)
        } else {
            unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() }
        };
        warn(
            vm,
            &format!("Passwd modify extended operation failed: {} ({})", m, err),
        );
        Zval::Bool(false)
    };
    if !generated.bv_val.is_null() {
        unsafe { ldapc_memfree(generated.bv_val as *mut c_void) };
    }
    unsafe { ldapc_msgfree(res) };
    if !errmsg.is_null() {
        unsafe { ldapc_memfree(errmsg as *mut c_void) };
    }
    result
}

fn ldap_exop_whoami(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(l) = link_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(ld) = link_ptr(vm, &l) else {
        return Zval::Null;
    };
    let mut authzid: *mut Berval = ptr::null_mut();
    let rc = unsafe { ldapc_whoami_s(ld, &mut authzid, ptr::null_mut(), ptr::null_mut()) };
    if rc != LDAP_SUCCESS {
        warn(
            vm,
            &format!(
                "Whoami extended operation failed: {} ({})",
                err_string(rc),
                rc
            ),
        );
        return Zval::Bool(false);
    }
    if authzid.is_null() {
        return Zval::Str(ZStr::empty());
    }
    let s = unsafe { berval_str(authzid) };
    unsafe {
        if !(*authzid).bv_val.is_null() {
            ldapc_memfree((*authzid).bv_val as *mut c_void);
        }
        ldapc_memfree(authzid as *mut c_void);
    }
    Zval::Str(s)
}

// ---- classes and registration ---------------------------------------------------------------

pub static CONNECTION: BuiltinClass = BuiltinClass {
    name: "ldap\\connection",
    methods: &[],
    create: Some(|_, _| {
        Extra::Native(Box::new(LinkData {
            link: Cell::new(ptr::null_mut()),
            rebind: Cell::new(None),
        }))
    }),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct LDAP\\Connection, use ldap_connect() instead"),
};

pub static RESULT: BuiltinClass = BuiltinClass {
    name: "ldap\\result",
    methods: &[],
    create: Some(|_, _| {
        Extra::Native(Box::new(ResultData {
            result: Cell::new(ptr::null_mut()),
        }))
    }),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct LDAP\\Result, use the dedicated functions instead"),
};

pub static RESULT_ENTRY: BuiltinClass = BuiltinClass {
    name: "ldap\\resultentry",
    methods: &[],
    create: Some(|_, _| {
        Extra::Native(Box::new(EntryData {
            data: Cell::new(ptr::null_mut()),
            ber: Cell::new(ptr::null_mut()),
            res: None,
        }))
    }),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct LDAP\\ResultEntry, use the dedicated functions instead",
    ),
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("ldap", ldap_connect(
        php_param!(uri: (null|string) = php_default!(null)),
        php_param!(port: int = php_default!(389))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
    php_function!("ldap", ldap_unbind(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }])
    ) -> bool),
    php_function!("ldap", "ldap_close" => ldap_unbind(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }])
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "ldap_bind",
        module: "ldap",
        handler: ldap_bind,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ldap"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dn"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "ldap_bind_ext",
        module: "ldap",
        handler: ldap_bind_ext,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ldap"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dn"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"controls"),
                    ty: Some(crate::types::TypeDecl::simple(65)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"LDAP\x5cResult"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "ldap_sasl_bind",
        module: "ldap",
        handler: ldap_sasl_bind,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ldap"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dn"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mech"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"realm"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"authc_id"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"authz_id"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"props"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("ldap", ldap_read(
        php_param!(ldap: none),
        php_param!(base: (string|array)),
        php_param!(filter: (string|array)),
        php_param!(attributes: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(attributes_only: int = php_default!(0)),
        php_param!(sizelimit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(timelimit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(deref: int = php_constant_default!(LDAP_DEREF_NEVER)),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 66, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_list(
        php_param!(ldap: none),
        php_param!(base: (string|array)),
        php_param!(filter: (string|array)),
        php_param!(attributes: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(attributes_only: int = php_default!(0)),
        php_param!(sizelimit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(timelimit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(deref: int = php_constant_default!(LDAP_DEREF_NEVER)),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 66, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_search(
        php_param!(ldap: none),
        php_param!(base: (string|array)),
        php_param!(filter: (string|array)),
        php_param!(attributes: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(attributes_only: int = php_default!(0)),
        php_param!(sizelimit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(timelimit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(deref: int = php_constant_default!(LDAP_DEREF_NEVER)),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 66, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_free_result(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }])
    ) -> bool),
    php_function!("ldap", ldap_count_entries(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }])
    ) -> int),
    php_function!("ldap", ldap_first_entry(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
    php_function!("ldap", ldap_next_entry(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
    php_function!("ldap", ldap_get_entries(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }])
    ) -> (false|array)),
    php_function!("ldap", ldap_first_attribute(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }])
    ) -> (false|string)),
    php_function!("ldap", ldap_next_attribute(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }])
    ) -> (false|string)),
    php_function!("ldap", ldap_get_attributes(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }])
    ) -> array),
    php_function!("ldap", ldap_get_values_len(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
        php_param!(attribute: string)
    ) -> (false|array)),
    php_function!("ldap", "ldap_get_values" => ldap_get_values_len(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
        php_param!(attribute: string)
    ) -> (false|array)),
    php_function!("ldap", ldap_get_dn(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }])
    ) -> (false|string)),
    php_function!("ldap", ldap_explode_dn(php_param!(dn: string), php_param!(with_attrib: int)) -> (false|array)),
    php_function!("ldap", ldap_dn2ufn(php_param!(dn: string)) -> (false|string)),
    php_function!("ldap", ldap_add(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_add_ext(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_delete(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_delete_ext(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_modify_batch(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(modifications_info: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_mod_add(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_mod_add_ext(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_mod_replace(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", "ldap_modify" => ldap_mod_replace(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_mod_replace_ext(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_mod_del(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_mod_del_ext(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(entry: array),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_errno(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }])
    ) -> int),
    php_function!("ldap", ldap_error(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }])
    ) -> string),
    php_function!("ldap", ldap_err2str(php_param!(errno: int)) -> string),
    php_function!("ldap", ldap_compare(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(attribute: string),
        php_param!(value: string),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> (bool|int)),
    php_function!("ldap", ldap_rename(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(new_rdn: string),
        php_param!(new_parent: string),
        php_param!(delete_old_rdn: bool),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_rename_ext(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(dn: string),
        php_param!(new_rdn: string),
        php_param!(new_parent: string),
        php_param!(delete_old_rdn: bool),
        php_param!(controls: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_get_option(
        php_param!(ldap: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(option: int),
        php_param!(&value: none = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_set_option(
        php_param!(ldap: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(option: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("ldap", ldap_count_references(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }])
    ) -> int),
    php_function!("ldap", ldap_first_reference(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
    php_function!("ldap", ldap_next_reference(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
    php_function!("ldap", ldap_parse_reference(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(entry: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResultEntry"))] }]),
        php_param!(&referrals: none)
    ) -> bool),
    php_function!("ldap", ldap_parse_result(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
        php_param!(&error_code: none),
        php_param!(&matched_dn: none = php_default!(null)),
        php_param!(&error_message: none = php_default!(null)),
        php_param!(&referrals: none = php_default!(null)),
        php_param!(&controls: none = php_default!(null))
    ) -> bool),
    php_function!("ldap", ldap_set_rebind_proc(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(callback: (null|callable))
    ) -> bool),
    php_function!("ldap", ldap_start_tls(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }])
    ) -> bool),
    php_function!("ldap", ldap_escape(
        php_param!(value: string),
        php_param!(ignore: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(flags: int = php_default!(0))
    ) -> string),
    php_function!("ldap", ldap_exop(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(request_oid: string),
        php_param!(request_data: (null|string) = php_default!(null)),
        php_param!(controls: (null|array) = php_default!(null)),
        php_param!(&response_data: none = php_constant_default!(UNKNOWN)),
        php_param!(&response_oid: none = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 6, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    php_function!("ldap", ldap_exop_sync(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(request_oid: string),
        php_param!(request_data: (null|string) = php_default!(null)),
        php_param!(controls: (null|array) = php_default!(null)),
        php_param!(&response_data: none = php_default!(null)),
        php_param!(&response_oid: none = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 6, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
    crate::builtins::signatures::Function {
        name: "ldap_exop_passwd",
        module: "ldap",
        handler: ldap_exop_passwd,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ldap"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"user"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"old_password"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"new_password"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"controls"),
                    ty: None,
                    by_ref: true,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(38)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("ldap", ldap_exop_whoami(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }])
    ) -> (false|string)),
    php_function!("ldap", ldap_parse_exop(
        php_param!(ldap: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cConnection"))] }]),
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"LDAP\x5cResult"))] }]),
        php_param!(&response_data: none = php_default!(null)),
        php_param!(&response_oid: none = php_default!(null))
    ) -> bool),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(ResultData, ResultData { result: _ });

impl crate::object::NativeData for LinkData {
    // ext/ldap/ldap.c: LDAP objects use zend_std_get_gc.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let callback = self.rebind.take();
        if let Some(v) = &callback {
            visit(v);
        }
        self.rebind.set(callback);
    }
}

impl crate::object::NativeData for EntryData {
    // ext/ldap/ldap.c: LDAP objects use zend_std_get_gc.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(v) = &self.res {
            visit(v);
        }
    }
}
