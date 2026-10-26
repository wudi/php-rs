//! ext/gmp (`ext/gmp/gmp.c`): arbitrary precision integers.
//!
//! The numbers themselves are libgmp's, through `gmp-mpfr-sys` (system libgmp,
//! see build.rs). Each `GMP` object owns one `mpz_t` in its native state; the
//! PHP-side surface (operator overloading, casts, debug info, serialization)
//! mirrors the object handlers gmp.c installs.

use std::ffi::CStr;
use std::os::raw::{c_int, c_ulong, c_void};

use gmp_mpfr_sys::gmp::{self, mpz_t};

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::Num;
use crate::zval::{ZStr, Zval};

/// `GMP_ROUND_*` (gmp.c:39-41).
const ROUND_ZERO: i64 = 0;
const ROUND_PLUSINF: i64 = 1;
const ROUND_MINUSINF: i64 = 2;
/// `GMP_MSW_FIRST` .. `GMP_NATIVE_ENDIAN` (gmp.c:48-52).
const MSW_FIRST: i64 = 1 << 0;
const LSW_FIRST: i64 = 1 << 1;
const LITTLE_ENDIAN: i64 = 1 << 2;
const BIG_ENDIAN: i64 = 1 << 3;
const NATIVE_ENDIAN: i64 = 1 << 4;
/// `GMP_MAX_BASE`
const MAX_BASE: i64 = 62;

// ---- the mpz_t holder --------------------------------------------------------

/// One `mpz_t`, initialized on creation and cleared on drop. `Send` is not
/// needed: the VM is single threaded per `Vm`.
pub struct Mpz(mpz_t);

impl Mpz {
    fn new() -> Mpz {
        let mut z = std::mem::MaybeUninit::<mpz_t>::uninit();
        unsafe { gmp::mpz_init(z.as_mut_ptr()) };
        Mpz(unsafe { z.assume_init() })
    }
    fn raw(&self) -> *const mpz_t {
        &self.0
    }
    fn raw_mut(&mut self) -> *mut mpz_t {
        &mut self.0
    }
    fn set_si(&mut self, v: i64) {
        unsafe { gmp::mpz_set_si(self.raw_mut(), v) };
    }
    fn to_si(&self) -> i64 {
        unsafe { gmp::mpz_get_si(self.raw()) }
    }
    fn to_d(&self) -> f64 {
        unsafe { gmp::mpz_get_d(self.raw()) }
    }
    fn sgn(&self) -> i32 {
        unsafe { gmp::mpz_sgn(self.raw()) }
    }
    fn is_zero(&self) -> bool {
        self.sgn() == 0
    }
    fn fits_si(&self) -> bool {
        unsafe { gmp::mpz_fits_slong_p(self.raw()) != 0 }
    }
    /// `mpz_get_str` in `base` (2..62, or negative for uppercase).
    fn str_radix(&self, base: i32) -> Vec<u8> {
        let len = unsafe { gmp::mpz_sizeinbase(self.raw(), base.abs()) } + 2;
        let mut buf = vec![0u8; len];
        unsafe { gmp::mpz_get_str(buf.as_mut_ptr() as *mut _, base, self.raw()) };
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        buf.truncate(n);
        buf
    }
}

impl Drop for Mpz {
    fn drop(&mut self) {
        unsafe { gmp::mpz_clear(&mut self.0) };
    }
}

/// The native state of a `GMP` object (`php_gmp_object`).
pub struct GmpObj(Mpz);

impl GmpObj {
    fn new() -> GmpObj {
        GmpObj(Mpz::new())
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(GmpObj::new()))
}

use std::rc::Rc;

fn is_gmp(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"gmp"
}

/// `GET_GMP_FROM_ZVAL` for an object known to be a GMP.
fn gmp_of(o: &ZObj) -> Option<()> {
    let _ = o;
    None
}

fn with_gmp<R>(o: &ZObj, f: impl FnOnce(&Mpz) -> R) -> Option<R> {
    o.native::<GmpObj, R>(|g| f(&g.0))
}

fn with_gmp_mut<R>(o: &ZObj, f: impl FnOnce(&mut Mpz) -> R) -> Option<R> {
    o.native::<GmpObj, R>(|g| f(&mut g.0))
}

fn new_gmp(vm: &mut Vm) -> Option<(ZObj, *mut Mpz)> {
    let ce = vm.find_class_noload(b"gmp")?;
    let o = vm.instantiate_raw(&ce);
    let p = with_gmp_mut(&o, |m| m as *mut Mpz)?;
    Some((o, p))
}

/// `gmp_create` + `INIT_GMP_RETVAL`.
fn gmp_zval(vm: &mut Vm) -> Zval {
    match new_gmp(vm) {
        Some((o, _)) => Zval::Obj(o),
        None => Zval::Null,
    }
}

// ---- argument conversion ------------------------------------------------------

/// `convert_zstr_to_gmp` (gmp.c:631).
fn str_to_mpz(vm: &mut Vm, dst: &mut Mpz, val: &[u8], base: i64, arg_pos: usize) -> bool {
    let mut s = val;
    while let [b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c, rest @ ..] = s {
        s = rest;
    }
    let mut base = base;
    let mut skip_lead = false;
    if s.len() >= 2 && s[0] == b'0' {
        let c = s[1];
        if (base == 0 || base == 16) && (c == b'x' || c == b'X') {
            base = 16;
            skip_lead = true;
        } else if (base == 0 || base == 8) && (c == b'o' || c == b'O') {
            base = 8;
            skip_lead = true;
        } else if (base == 0 || base == 2) && (c == b'b' || c == b'B') {
            base = 2;
            skip_lead = true;
        }
    }
    let text = if skip_lead { &s[2..] } else { s };
    // mpz_set_str needs a NUL-terminated C string
    let mut c = text.to_vec();
    c.push(0);
    let ret = unsafe { gmp::mpz_set_str(dst.raw_mut(), c.as_ptr() as *const _, base as c_int) };
    if ret == -1 {
        if arg_pos == 0 {
            vm.value_error("Number is not an integer string");
        } else {
            vm.arg_value_error(arg_pos, "is not an integer string");
        }
        return false;
    }
    true
}

/// `gmp_zend_parse_arg_into_mpz_ex` for a function argument: `Some` = the
/// value converted (an owned `Mpz`, or the object's own when it is a GMP).
enum ArgMpz {
    /// the argument itself was a GMP object; use `with_gmp` on it
    Obj(ZObj),
    Owned(Mpz),
}

impl ArgMpz {
    fn with<R>(&self, f: impl FnOnce(&Mpz) -> R) -> R {
        match self {
            ArgMpz::Obj(o) => with_gmp(o, f).unwrap_or_else(|| unreachable!("gmp object state")),
            ArgMpz::Owned(m) => f(m),
        }
    }
}

fn arg_mpz(vm: &mut Vm, args: &[Zval], i: usize, is_operator: bool) -> Option<ArgMpz> {
    let v = arg(args, i);
    match &v {
        Zval::Obj(o) if is_gmp(o) => return Some(ArgMpz::Obj(o.clone())),
        Zval::Obj(_) => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "Number must be of type GMP|string|int, {} given",
                    v.value_name()
                ));
            }
            return None;
        }
        Zval::Str(s) => {
            let mut m = Mpz::new();
            if !str_to_mpz(vm, &mut m, s.as_bytes(), 0, 0) {
                return None;
            }
            return Some(ArgMpz::Owned(m));
        }
        Zval::Long(l) => {
            let mut m = Mpz::new();
            m.set_si(*l);
            return Some(ArgMpz::Owned(m));
        }
        _ => {}
    }
    // weak-mode scalar coercion (zend_parse_arg_long_weak)
    if is_operator && v.is_null() {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "Number must be of type GMP|string|int, {} given",
                v.value_name()
            ));
        }
        return None;
    }
    match vm.coerce_mpz_long(&v, i + 1, is_operator) {
        Some(l) => {
            let mut m = Mpz::new();
            m.set_si(l);
            Some(ArgMpz::Owned(m))
        }
        None => None,
    }
}

/// `gmp_verify_base` (gmp.c:699).
fn verify_base(vm: &mut Vm, base: i64, arg_num: usize) -> bool {
    if base != 0 && !(2..=MAX_BASE).contains(&base) {
        vm.arg_value_error(
            arg_num,
            &format!("must be 0 or between 2 and {MAX_BASE}"),
        );
        return false;
    }
    true
}

fn to_long_arg(args: &[Zval], i: usize) -> i64 {
    crate::vm::ops::to_long(&arg(args, i))
}

fn round_error(vm: &mut Vm) {
    vm.arg_value_error(
        3,
        "must be one of GMP_ROUND_ZERO, GMP_ROUND_PLUSINF, or GMP_ROUND_MINUSINF",
    );
}

fn division_by_zero(vm: &mut Vm, what: &str) {
    vm.throw_error("DivisionByZeroError", what);
}

// ---- functions -----------------------------------------------------------------

fn gmp_init(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let base = if has_arg(args, 1) {
        to_long_arg(args, 1)
    } else {
        0
    };
    if !verify_base(vm, base, 2) {
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    let ok = match &v {
        Zval::Str(s) => str_to_mpz(vm, unsafe { &mut *p }, s.as_bytes(), base, 1),
        Zval::Long(l) => {
            with_gmp_mut(&o, |m| m.set_si(*l));
            true
        }
        _ => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "gmp_init(): Argument #1 ($num) must be of type string|int, {} given",
                    v.value_name()
                ));
            }
            false
        }
    };
    if !ok {
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let base = if has_arg(args, 1) {
        to_long_arg(args, 1)
    } else {
        0
    };
    if !verify_base(vm, base, 2) {
        return Zval::Null;
    }
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    if !has_arg(args, 0) {
        return Zval::Null;
    }
    let v = arg(args, 0);
    match &v {
        Zval::Str(s) => {
            let mut m = with_gmp_mut(&this, |m| std::mem::replace(m, Mpz::new()));
            let ok = str_to_mpz(vm, &mut m, s.as_bytes(), base, 1);
            if ok {
                with_gmp_mut(&this, |slot| *slot = m);
            }
            if !ok {
                return Zval::Null;
            }
        }
        Zval::Long(l) => {
            with_gmp_mut(&this, |m| m.set_si(*l));
        }
        _ => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "GMP::__construct(): Argument #1 ($num) must be of type string|int, {} given",
                    v.value_name()
                ));
            }
        }
    }
    Zval::Null
}

fn gmp_strval(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let base = if has_arg(args, 1) {
        to_long_arg(args, 1)
    } else {
        10
    };
    // (base < 2 && base > -2) || base > 62 || base < -36
    if (base < 2 && base > -2) || base > MAX_BASE || base < -36 {
        vm.arg_value_error(
            2,
            &format!("must be between 2 and {MAX_BASE}, or -2 and -36"),
        );
        return Zval::Null;
    }
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    Zval::Str(ZStr::new(a.with(|m| m.str_radix(base as i32))))
}

fn gmp_intval(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    Zval::Long(a.with(|m| m.to_si()))
}

fn import_export_validate(
    vm: &mut Vm,
    size: i64,
    options: i64,
    order: &mut c_int,
    endian: &mut c_int,
) -> bool {
    if size < 1 {
        vm.arg_value_error(2, "must be greater than or equal to 1");
        return false;
    }
    match options & (LSW_FIRST | MSW_FIRST) {
        LSW_FIRST => *order = -1,
        MSW_FIRST | 0 => *order = 1,
        _ => {
            vm.arg_value_error(3, "cannot use multiple word order options");
            return false;
        }
    }
    match options & (LITTLE_ENDIAN | BIG_ENDIAN | NATIVE_ENDIAN) {
        LITTLE_ENDIAN => *endian = -1,
        BIG_ENDIAN => *endian = 1,
        NATIVE_ENDIAN | 0 => *endian = 0,
        _ => {
            vm.arg_value_error(3, "cannot use multiple endian options");
            return false;
        }
    }
    true
}

fn gmp_import(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let data = match arg(args, 0) {
        Zval::Str(s) => s,
        v => vm.to_zstr(&v).unwrap_or_default(),
    };
    let size = if has_arg(args, 1) {
        to_long_arg(args, 1)
    } else {
        1
    };
    let options = if has_arg(args, 2) {
        to_long_arg(args, 2)
    } else {
        MSW_FIRST | NATIVE_ENDIAN
    };
    let (mut order, mut endian) = (1, 0);
    if !import_export_validate(vm, size, options, &mut order, &mut endian) {
        return Zval::Null;
    }
    if data.len() as i64 % size != 0 {
        vm.arg_value_error(1, "must be a multiple of argument #2 ($word_size)");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    unsafe {
        gmp::mpz_import(
            p as *mut mpz_t,
            data.len() / size as usize,
            order,
            size as usize,
            endian,
            0,
            data.as_ptr() as *const c_void,
        );
    }
    Zval::Obj(o)
}

fn gmp_export(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let size = if has_arg(args, 1) {
        to_long_arg(args, 1)
    } else {
        1
    };
    let options = if has_arg(args, 2) {
        to_long_arg(args, 2)
    } else {
        MSW_FIRST | NATIVE_ENDIAN
    };
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let (mut order, mut endian) = (1, 0);
    if !import_export_validate(vm, size, options, &mut order, &mut endian) {
        return Zval::Null;
    }
    a.with(|m| {
        if m.is_zero() {
            return Zval::empty_str();
        }
        let size_in_base_2 = unsafe { gmp::mpz_sizeinbase(m.raw(), 2) };
        if size > i64::MAX / 4 || size_in_base_2 > usize::MAX - (size as usize) * 8 + 1 {
            vm.arg_value_error(2, "is too large for argument #1 ($num)");
            return Zval::Null;
        }
        let bits_per_word = (size as usize) * 8;
        let count = (size_in_base_2 + bits_per_word - 1) / bits_per_word;
        let mut out = vec![0u8; count * size as usize];
        unsafe {
            gmp::mpz_export(
                out.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                order,
                size as usize,
                endian,
                0,
                m.raw(),
            );
        }
        Zval::Str(ZStr::new(out))
    })
}

/// A `gmp_div_*` variant: (opcode name, result index in the pair).
fn div_variant(vm: &mut Vm, args: &mut [Zval], which: u8) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    if b.with(|m| m.is_zero()) {
        division_by_zero(vm, "Division by zero");
        return Zval::Null;
    }
    let round = if has_arg(args, 2) {
        to_long_arg(args, 2)
    } else {
        ROUND_ZERO
    };
    let (fq, fr): (
        unsafe extern "C" fn(*mut mpz_t, *const mpz_t, *const mpz_t),
        unsafe extern "C" fn(*mut mpz_t, *const mpz_t, *const mpz_t),
    ) = match round {
        ROUND_ZERO => (gmp::mpz_tdiv_q, gmp::mpz_tdiv_r),
        ROUND_PLUSINF => (gmp::mpz_cdiv_q, gmp::mpz_cdiv_r),
        ROUND_MINUSINF => (gmp::mpz_fdiv_q, gmp::mpz_fdiv_r),
        _ => {
            round_error(vm);
            return Zval::Null;
        }
    };
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let f = if which == 0 { fq } else { fr };
    a.with(|x| b.with(|y| unsafe { f(p, x.raw(), y.raw()) }));
    Zval::Obj(o)
}

fn gmp_div_q(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    div_variant(vm, args, 0)
}

fn gmp_div_r(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    div_variant(vm, args, 1)
}

fn gmp_div_qr(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    if b.with(|m| m.is_zero()) {
        // zend_argument_error(DivisionByZeroError, 2, "Division by zero")
        vm.arg_error("DivisionByZeroError", 2, "Division by zero");
        return Zval::Null;
    }
    let round = if has_arg(args, 2) {
        to_long_arg(args, 2)
    } else {
        ROUND_ZERO
    };
    let (fq, fr) = match round {
        ROUND_ZERO => (gmp::mpz_tdiv_qr, gmp::mpz_tdiv_qr),
        ROUND_PLUSINF => (gmp::mpz_cdiv_qr, gmp::mpz_cdiv_qr),
        ROUND_MINUSINF => (gmp::mpz_fdiv_qr, gmp::mpz_fdiv_qr),
        _ => {
            round_error(vm);
            return Zval::Null;
        }
    };
    let _ = fr;
    let Some((q, qp)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let Some((r, rp)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|x| b.with(|y| unsafe { fq(qp, rp, x.raw(), y.raw()) }));
    Zval::arr(ZArray::from_list(vec![Zval::Obj(q), Zval::Obj(r)]))
}

fn gmp_mod(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    if b.with(|m| m.is_zero()) {
        vm.arg_error("DivisionByZeroError", 2, "Modulo by zero");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|x| b.with(|y| unsafe { gmp::mpz_mod(p, x.raw(), y.raw()) }));
    Zval::Obj(o)
}

fn gmp_divexact(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    if b.with(|m| m.is_zero()) {
        vm.arg_error("DivisionByZeroError", 2, "Division by zero");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|x| b.with(|y| unsafe { gmp::mpz_divexact(p, x.raw(), y.raw()) }));
    Zval::Obj(o)
}

/// The `GMP_UNARY_OP_FUNCTION` macro (gmp.c:177).
fn unary(
    vm: &mut Vm,
    args: &mut [Zval],
    f: unsafe extern "C" fn(*mut mpz_t, *const mpz_t),
) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|x| unsafe { f(p, x.raw()) });
    Zval::Obj(o)
}

/// The `GMP_BINARY_OP_FUNCTION` macro (gmp.c:187).
fn binary(
    vm: &mut Vm,
    args: &mut [Zval],
    f: unsafe extern "C" fn(*mut mpz_t, *const mpz_t, *const mpz_t),
) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|x| b.with(|y| unsafe { f(p, x.raw(), y.raw()) }));
    Zval::Obj(o)
}

fn gmp_neg(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    unary(vm, a, gmp::mpz_neg)
}
fn gmp_abs(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    unary(vm, a, gmp::mpz_abs)
}
fn gmp_com(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    unary(vm, a, gmp::mpz_com)
}
fn gmp_nextprime(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    unary(vm, a, gmp::mpz_nextprime)
}
fn gmp_add(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_add)
}
fn gmp_sub(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_sub)
}
fn gmp_mul(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_mul)
}
fn gmp_gcd(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_gcd)
}
fn gmp_lcm(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_lcm)
}
fn gmp_and(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_and)
}
fn gmp_xor(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_xor)
}
fn gmp_or(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    binary(vm, a, gmp::mpz_ior)
}

fn gmp_fact(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    if a.with(|m| m.sgn()) < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| {
        let n = unsafe { gmp::mpz_get_ui(m.raw()) };
        unsafe { gmp::mpz_fac_ui(p, n) };
    });
    Zval::Obj(o)
}

fn gmp_binomial(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let k = to_long_arg(args, 1);
    if k < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| unsafe { gmp::mpz_bin_ui(p, m.raw(), k as c_ulong) });
    Zval::Obj(o)
}

fn gmp_pow(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let exp = to_long_arg(args, 1);
    if exp < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| unsafe { gmp::mpz_pow_ui(p, m.raw(), exp as c_ulong) });
    Zval::Obj(o)
}

fn gmp_powm(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(base) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(exp) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    let Some(modu) = arg_mpz(vm, args, 2, false) else {
        return Zval::Null;
    };
    if exp.with(|m| m.sgn()) < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if modu.with(|m| m.is_zero()) {
        division_by_zero(vm, "Modulo by zero");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    base.with(|b| exp.with(|e| modu.with(|m| unsafe { gmp::mpz_powm(p, b.raw(), e.raw(), m.raw()) })));
    Zval::Obj(o)
}

fn gmp_sqrt(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    if a.with(|m| m.sgn()) < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| unsafe { gmp::mpz_sqrt(p, m.raw()) });
    Zval::Obj(o)
}

fn gmp_sqrtrem(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    if a.with(|m| m.sgn()) < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some((r1, p1)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let Some((r2, p2)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| unsafe { gmp::mpz_sqrtrem(p1, p2, m.raw()) });
    Zval::arr(ZArray::from_list(vec![Zval::Obj(r1), Zval::Obj(r2)]))
}

fn gmp_root(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let nth = to_long_arg(args, 1);
    if nth <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    if nth % 2 == 0 && a.with(|m| m.sgn()) < 0 {
        vm.arg_value_error(2, "must be odd if argument #1 ($a) is negative");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| unsafe { gmp::mpz_root(p, m.raw(), nth as c_ulong) });
    Zval::Obj(o)
}

fn gmp_rootrem(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let nth = to_long_arg(args, 1);
    if nth <= 0 {
        vm.arg_value_error(2, "must be greater than or equal to 1");
        return Zval::Null;
    }
    if nth % 2 == 0 && a.with(|m| m.sgn()) < 0 {
        vm.arg_value_error(2, "must be odd if argument #1 ($a) is negative");
        return Zval::Null;
    }
    let Some((r1, p1)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let Some((r2, p2)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|m| unsafe { gmp::mpz_rootrem(p1, p2, m.raw(), nth as c_ulong) });
    Zval::arr(ZArray::from_list(vec![Zval::Obj(r1), Zval::Obj(r2)]))
}

fn gmp_perfect_square(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    Zval::Bool(a.with(|m| unsafe { gmp::mpz_perfect_square_p(m.raw()) != 0 }))
}

fn gmp_perfect_power(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    Zval::Bool(a.with(|m| unsafe { gmp::mpz_perfect_power_p(m.raw()) != 0 }))
}

fn gmp_prob_prime(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let reps = if has_arg(args, 1) {
        to_long_arg(args, 1)
    } else {
        10
    };
    Zval::Long(a.with(|m| unsafe { gmp::mpz_probab_prime_p(m.raw(), reps as c_int) }) as i64)
}

fn gmp_gcdext(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    let Some((g, gp)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let Some((s, sp)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let Some((t, tp)) = new_gmp(vm) else {
        return Zval::Null;
    };
    a.with(|x| b.with(|y| unsafe { gmp::mpz_gcdext(gp, sp, tp, x.raw(), y.raw()) }));
    let mut arr = ZArray::new();
    arr.set(Key::from(b"g".as_slice()), Zval::Obj(g));
    arr.set(Key::from(b"s".as_slice()), Zval::Obj(s));
    arr.set(Key::from(b"t".as_slice()), Zval::Obj(t));
    Zval::arr(arr)
}

fn gmp_invert(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    if b.with(|m| m.is_zero()) {
        division_by_zero(vm, "Division by zero");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let ok = a.with(|x| b.with(|y| unsafe { gmp::mpz_invert(p, x.raw(), y.raw()) != 0 }));
    if !ok {
        return Zval::Bool(false);
    }
    Zval::Obj(o)
}

fn symbol(
    vm: &mut Vm,
    args: &mut [Zval],
    f: unsafe extern "C" fn(*const mpz_t, *const mpz_t) -> c_int,
) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    Zval::Long(a.with(|x| b.with(|y| unsafe { f(x.raw(), y.raw()) })) as i64)
}

fn gmp_jacobi(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    symbol(vm, a, gmp::mpz_jacobi)
}
fn gmp_legendre(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    symbol(vm, a, gmp::mpz_legendre)
}
fn gmp_kronecker(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    symbol(vm, a, gmp::mpz_kronecker)
}

fn gmp_cmp(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    Zval::Long(a.with(|x| b.with(|y| unsafe { gmp::mpz_cmp(x.raw(), y.raw()) }).signum()) as i64)
}

fn gmp_sign(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    Zval::Long(a.with(|m| m.sgn()) as i64)
}

// ---- random -------------------------------------------------------------------

/// `GMPG(rand_state)` + `GMPG(rand_initialized)`.
pub struct GmpRand {
    state: gmp::randstate_t,
    initialized: bool,
}

impl Default for GmpRand {
    fn default() -> Self {
        GmpRand {
            state: unsafe { std::mem::zeroed() },
            initialized: false,
        }
    }
}

fn init_random(vm: &mut Vm) {
    if vm.ext.gmp_rand.initialized {
        return;
    }
    unsafe {
        gmp::randinit_mt(&mut vm.ext.gmp_rand.state);
    }
    let mut seed = [0u8; std::mem::size_of::<c_ulong>()];
    super::math::getrandom(&mut seed);
    let mut z = Mpz::new();
    unsafe { gmp::mpz_import(z.raw_mut(), seed.len(), 1, 1, 0, 0, seed.as_ptr() as *const c_void) };
    unsafe { gmp::randseed(&mut vm.ext.gmp_rand.state, z.raw()) };
    vm.ext.gmp_rand.initialized = true;
}

fn gmp_random_seed(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    init_random(vm);
    a.with(|m| unsafe { gmp::randseed(&mut vm.ext.gmp_rand.state, m.raw()) });
    Zval::Null
}

fn gmp_random_bits(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let bits = to_long_arg(args, 0);
    let maxbits = i32::MAX as i64;
    if bits <= 0 || bits > maxbits {
        vm.arg_value_error(1, &format!("must be between 1 and {maxbits}"));
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    init_random(vm);
    unsafe { gmp::mpz_urandomb(p, &mut vm.ext.gmp_rand.state, bits as u64) };
    Zval::Obj(o)
}

fn gmp_random_range(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(min) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(max) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    init_random(vm);
    if max.with(|x| min.with(|y| unsafe { gmp::mpz_cmp(x.raw(), y.raw()) })) <= 0 {
        vm.arg_value_error(1, "must be less than argument #2 ($maximum)");
        return Zval::Null;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Null;
    };
    let mut range = Mpz::new();
    max.with(|x| min.with(|y| unsafe { gmp::mpz_sub(range.raw_mut(), x.raw(), y.raw()) }));
    unsafe { gmp::mpz_add_ui(range.raw_mut(), range.raw(), 1) };
    unsafe { gmp::mpz_urandomm(p, &mut vm.ext.gmp_rand.state, range.raw()) };
    min.with(|y| unsafe { gmp::mpz_add(p, p, y.raw()) });
    Zval::Obj(o)
}

// ---- bits -----------------------------------------------------------------------

/// `gmp_is_bit_index_valid` (gmp.c:1529).
fn bit_index_valid(index: i64) -> bool {
    index >= 0 && index / gmp::NUMB_BITS as i64 < i32::MAX as i64
}

fn bit_index_error(vm: &mut Vm) {
    vm.arg_value_error(
        2,
        &format!("must be between 0 and {} * {}", i32::MAX, gmp::NUMB_BITS),
    );
}

fn gmp_setbit(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Zval::Obj(o) = &v else {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "gmp_setbit(): Argument #1 ($num) must be of type GMP, {} given",
                v.value_name()
            ));
        }
        return Zval::Null;
    };
    if !is_gmp(o) {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "gmp_setbit(): Argument #1 ($num) must be of type GMP, {} given",
                v.value_name()
            ));
        }
        return Zval::Null;
    }
    let index = to_long_arg(args, 1);
    if !bit_index_valid(index) {
        bit_index_error(vm);
        return Zval::Null;
    }
    let set = if has_arg(args, 2) {
        crate::vm::ops::truthy(&arg(args, 2))
    } else {
        true
    };
    with_gmp_mut(o, |m| unsafe {
        if set {
            gmp::mpz_setbit(m.raw_mut(), index as u64)
        } else {
            gmp::mpz_clrbit(m.raw_mut(), index as u64)
        }
    });
    Zval::Null
}

fn gmp_clrbit(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Zval::Obj(o) = &v else {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "gmp_clrbit(): Argument #1 ($num) must be of type GMP, {} given",
                v.value_name()
            ));
        }
        return Zval::Null;
    };
    if !is_gmp(o) {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "gmp_clrbit(): Argument #1 ($num) must be of type GMP, {} given",
                v.value_name()
            ));
        }
        return Zval::Null;
    }
    let index = to_long_arg(args, 1);
    if !bit_index_valid(index) {
        bit_index_error(vm);
        return Zval::Null;
    }
    with_gmp_mut(o, |m| unsafe { gmp::mpz_clrbit(m.raw_mut(), index as u64) });
    Zval::Null
}

fn gmp_testbit(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let index = to_long_arg(args, 1);
    if !bit_index_valid(index) {
        bit_index_error(vm);
        return Zval::Null;
    }
    Zval::Bool(a.with(|m| unsafe { gmp::mpz_tstbit(m.raw(), index as u64) != 0 }))
}

fn gmp_popcount(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    Zval::Long(a.with(|m| unsafe { gmp::mpz_popcount(m.raw()) }) as i64)
}

fn gmp_hamdist(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let Some(b) = arg_mpz(vm, args, 1, false) else {
        return Zval::Null;
    };
    Zval::Long(a.with(|x| b.with(|y| unsafe { gmp::mpz_hamdist(x.raw(), y.raw()) })) as i64)
}

fn gmp_scan0(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let start = to_long_arg(args, 1);
    if !bit_index_valid(start) {
        bit_index_error(vm);
        return Zval::Null;
    }
    Zval::Long(a.with(|m| unsafe { gmp::mpz_scan0(m.raw(), start as u64) }) as i64)
}

fn gmp_scan1(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(a) = arg_mpz(vm, args, 0, false) else {
        return Zval::Null;
    };
    let start = to_long_arg(args, 1);
    if !bit_index_valid(start) {
        bit_index_error(vm);
        return Zval::Null;
    }
    Zval::Long(a.with(|m| unsafe { gmp::mpz_scan1(m.raw(), start as u64) }) as i64)
}

// ---- the GMP class ----------------------------------------------------------------

/// `gmp_strval` (gmp.c:668): decimal text of a number.
fn decimal(m: &Mpz) -> ZStr {
    ZStr::new(m.str_radix(10))
}

fn method_serialize(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let mut arr = ZArray::new();
    let hex = with_gmp(&this, |m| ZStr::new(m.str_radix(16))).unwrap_or_default();
    arr.push(Zval::Str(hex));
    let props = vm.object_std_props(&this, false);
    if props.len() != 0 {
        arr.push(Zval::Arr(Rc::new(props)));
    }
    Zval::arr(arr)
}

fn method_unserialize(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let data = match arg(args, 0) {
        Zval::Arr(a) => a,
        v => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "GMP::__unserialize(): Argument #1 ($data) must be of type array, {} given",
                    v.value_name()
                ));
            }
            return Zval::Null;
        }
    };
    let num = data.get(&Key::Int(0));
    let Some(Zval::Str(s)) = num.map(|v| v.deref()) else {
        vm.throw_error("Exception", "Could not unserialize number");
        return Zval::Null;
    };
    let mut m = Mpz::new();
    if !str_to_mpz(vm, &mut m, s.as_bytes(), 16, 0) {
        vm.throw_error("Exception", "Could not unserialize number");
        return Zval::Null;
    }
    with_gmp_mut(&this, |slot| *slot = m);
    if let Some(props) = data.get(&Key::Int(1)) {
        let Zval::Arr(p) = props.deref() else {
            vm.throw_error("Exception", "Could not unserialize properties");
            return Zval::Null;
        };
        crate::vm::objects::load_object_props(vm, &this, &p);
    }
    Zval::Null
}

pub static GMP: BuiltinClass = BuiltinClass {
    name: "gmp",
    methods: &[
        ("__construct", construct),
        ("__serialize", method_serialize),
        ("__unserialize", method_unserialize),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("gmp_init", gmp_init),
    ("gmp_import", gmp_import),
    ("gmp_export", gmp_export),
    ("gmp_intval", gmp_intval),
    ("gmp_strval", gmp_strval),
    ("gmp_add", gmp_add),
    ("gmp_sub", gmp_sub),
    ("gmp_mul", gmp_mul),
    ("gmp_div_qr", gmp_div_qr),
    ("gmp_div_q", gmp_div_q),
    ("gmp_div_r", gmp_div_r),
    ("gmp_div", gmp_div_q),
    ("gmp_mod", gmp_mod),
    ("gmp_divexact", gmp_divexact),
    ("gmp_neg", gmp_neg),
    ("gmp_abs", gmp_abs),
    ("gmp_fact", gmp_fact),
    ("gmp_sqrt", gmp_sqrt),
    ("gmp_sqrtrem", gmp_sqrtrem),
    ("gmp_root", gmp_root),
    ("gmp_rootrem", gmp_rootrem),
    ("gmp_pow", gmp_pow),
    ("gmp_powm", gmp_powm),
    ("gmp_perfect_square", gmp_perfect_square),
    ("gmp_perfect_power", gmp_perfect_power),
    ("gmp_prob_prime", gmp_prob_prime),
    ("gmp_gcd", gmp_gcd),
    ("gmp_gcdext", gmp_gcdext),
    ("gmp_lcm", gmp_lcm),
    ("gmp_invert", gmp_invert),
    ("gmp_jacobi", gmp_jacobi),
    ("gmp_legendre", gmp_legendre),
    ("gmp_kronecker", gmp_kronecker),
    ("gmp_cmp", gmp_cmp),
    ("gmp_sign", gmp_sign),
    ("gmp_random_seed", gmp_random_seed),
    ("gmp_random_bits", gmp_random_bits),
    ("gmp_random_range", gmp_random_range),
    ("gmp_and", gmp_and),
    ("gmp_or", gmp_or),
    ("gmp_com", gmp_com),
    ("gmp_xor", gmp_xor),
    ("gmp_setbit", gmp_setbit),
    ("gmp_clrbit", gmp_clrbit),
    ("gmp_testbit", gmp_testbit),
    ("gmp_scan0", gmp_scan0),
    ("gmp_scan1", gmp_scan1),
    ("gmp_popcount", gmp_popcount),
    ("gmp_hamdist", gmp_hamdist),
    ("gmp_nextprime", gmp_nextprime),
    ("gmp_binomial", gmp_binomial),
];

// ---- object handlers ------------------------------------------------------------

/// `gmp_cast_object`.
pub fn cast_object(o: &ZObj, to_string: bool, to_double: bool) -> Option<Zval> {
    with_gmp(o, |m| {
        if to_string {
            Zval::Str(decimal(m))
        } else if to_double {
            Zval::Double(m.to_d())
        } else {
            // _IS_NUMBER: int when it fits, else double
            if m.fits_si() {
                Zval::Long(m.to_si())
            } else {
                Zval::Double(m.to_d())
            }
        }
    })
}

/// `gmp_get_debug_info`: the dynamic properties, then "num".
pub fn debug_props(vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut a = vm.object_std_props(o, true);
    let num = with_gmp(o, decimal).unwrap_or_else(ZStr::empty);
    a.set(Key::from(b"num".as_slice()), Zval::Str(num));
    a
}

/// `gmp_compare` for object comparisons.
pub fn compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    let (x, y) = match (a, b) {
        (Zval::Obj(x), Zval::Obj(y)) if is_gmp(x) && is_gmp(y) => (x, y),
        _ => return None,
    };
    let _ = vm;
    Some(with_gmp(x, |m| with_gmp(y, |n| unsafe { gmp::mpz_cmp(m.raw(), n.raw()) }).signum()))
}

/// The `do_operation` hook: `GMP OP x` / `x OP GMP`.
pub fn do_operation(vm: &mut Vm, opcode: crate::opcode::Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    use crate::opcode::Opcode;
    if !matches!(a, Zval::Obj(o) if is_gmp(o)) && !matches!(b, Zval::Obj(o) if is_gmp(o)) {
        return None;
    }
    Some(match opcode {
        Opcode::Add => binop(vm, a, b, gmp::mpz_add),
        Opcode::Sub => binop(vm, a, b, gmp::mpz_sub),
        Opcode::Mul => binop(vm, a, b, gmp::mpz_mul),
        Opcode::Div => binop_checked(vm, a, b, gmp::mpz_tdiv_q, "Division by zero"),
        Opcode::Mod => binop_checked(vm, a, b, gmp::mpz_mod, "Modulo by zero"),
        Opcode::BwOr => binop(vm, a, b, gmp::mpz_ior),
        Opcode::BwAnd => binop(vm, a, b, gmp::mpz_and),
        Opcode::BwXor => binop(vm, a, b, gmp::mpz_xor),
        Opcode::Pow => shift_op(vm, a, b, gmp::mpz_pow_ui, "Exponent", "**"),
        Opcode::Sl => shift_op(vm, a, b, gmp::mpz_mul_2exp, "Shift", "<<"),
        Opcode::Sr => shift_op(vm, a, b, gmp::mpz_fdiv_q_2exp, "Shift", ">>"),
        Opcode::BwNot => match a {
            Zval::Obj(o) if is_gmp(o) => {
                let Some((r, p)) = new_gmp(vm) else {
                    return Some(Zval::Null);
                };
                with_gmp(o, |m| unsafe { gmp::mpz_com(p, m.raw()) });
                Zval::Obj(r)
            }
            _ => return None,
        },
        _ => return None,
    })
}

fn binop(
    vm: &mut Vm,
    a: &Zval,
    b: &Zval,
    f: unsafe extern "C" fn(*mut mpz_t, *const mpz_t, *const mpz_t),
) -> Zval {
    let (Some(x), Some(y)) = (op_arg(vm, a), op_arg(vm, b)) else {
        return Zval::Undef;
    };
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Undef;
    };
    x.with(|m| y.with(|n| unsafe { f(p, m.raw(), n.raw()) }));
    Zval::Obj(o)
}

fn binop_checked(
    vm: &mut Vm,
    a: &Zval,
    b: &Zval,
    f: unsafe extern "C" fn(*mut mpz_t, *const mpz_t, *const mpz_t),
    zero_msg: &str,
) -> Zval {
    let (Some(x), Some(y)) = (op_arg(vm, a), op_arg(vm, b)) else {
        return Zval::Undef;
    };
    if y.with(|m| m.is_zero()) {
        division_by_zero(vm, zero_msg);
        return Zval::Undef;
    }
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Undef;
    };
    x.with(|m| y.with(|n| unsafe { f(p, m.raw(), n.raw()) }));
    Zval::Obj(o)
}

/// `shift_operator_helper` (gmp.c:332): the shift/exponent operand takes a
/// different path from the base.
fn shift_op(
    vm: &mut Vm,
    a: &Zval,
    b: &Zval,
    f: unsafe extern "C" fn(*mut mpz_t, *const mpz_t, c_ulong),
    what: &str,
    sigil: &str,
) -> Zval {
    let shift = match b.deref() {
        Zval::Long(l) => l,
        Zval::Double(d) => vm.to_long_cast(&Zval::Double(d)),
        Zval::Str(s) => match crate::vm::ops::is_numeric_str(&s, false) {
            Some(info) => match info.num {
                Num::Long(l) => l,
                Num::Double(d) => vm.to_long_cast(&Zval::Double(d)),
            },
            None => {
                vm.value_error("Number is not an integer string");
                return Zval::Undef;
            }
        },
        Zval::Obj(o) if is_gmp(o) => with_gmp(o, |m| m.to_si()).unwrap_or(0),
        _ => {
            // "Unsupported operand types: GMP << TypeOfOp2"
            let (ta, tb) = (type_name(a), type_name(b));
            vm.type_error(format!("Unsupported operand types: {ta} {sigil} {tb}"));
            return Zval::Undef;
        }
    };
    if shift < 0 {
        vm.value_error(format!("{what} must be greater than or equal to 0"));
        return Zval::Undef;
    }
    let Some(x) = op_arg(vm, a) else {
        let (ta, tb) = (type_name(a), type_name(b));
        vm.type_error(format!("Unsupported operand types: {ta} {sigil} {tb}"));
        return Zval::Undef;
    };
    let Some((o, p)) = new_gmp(vm) else {
        return Zval::Undef;
    };
    x.with(|m| unsafe { f(p, m.raw(), shift as c_ulong) });
    Zval::Obj(o)
}

/// `gmp_zend_parse_arg_into_mpz_ex(.., is_operator = true)` for a binary
/// operator operand.
fn op_arg(vm: &mut Vm, v: &Zval) -> Option<ArgMpz> {
    match &v.deref() {
        Zval::Obj(o) if is_gmp(o) => Some(ArgMpz::Obj(o.clone())),
        Zval::Obj(o) => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "Number must be of type GMP|string|int, {} given",
                    o.class_name().c_str()
                ));
            }
            None
        }
        Zval::Str(s) => {
            let mut m = Mpz::new();
            if !str_to_mpz(vm, &mut m, s.as_bytes(), 0, 0) {
                return None;
            }
            Some(ArgMpz::Owned(m))
        }
        Zval::Long(l) => {
            let mut m = Mpz::new();
            m.set_si(*l);
            Some(ArgMpz::Owned(m))
        }
        Zval::Null | Zval::Undef => {
            if vm.exception.is_none() {
                vm.type_error("Number must be of type GMP|string|int, null given");
            }
            None
        }
        Zval::Double(d) => {
            let d = *d;
            match vm.coerce_mpz_long(&Zval::Double(d), 1, true) {
                Some(l) => {
                    let mut m = Mpz::new();
                    m.set_si(l);
                    Some(ArgMpz::Owned(m))
                }
                None => None,
            }
        }
        other => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "Number must be of type GMP|string|int, {} given",
                    other.value_name()
                ));
            }
            None
        }
    }
}

/// `zend_zval_type_name` (the "Unsupported operand types" operand names).
fn type_name(v: &Zval) -> String {
    match v.deref() {
        Zval::Obj(o) => o.class_name().c_str(),
        v => v.type_name().to_string(),
    }
}

/// `GMP_VERSION` (`gmp_version`).
pub fn version() -> &'static str {
    use std::sync::OnceLock;
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| unsafe {
        let p = gmp::version;
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    })
}

pub fn register(vm: &mut Vm) {
    let def = |vm: &mut Vm, n: &str, v: Zval| vm.define_constant(ZStr::from(n), v, true);
    def(vm, "GMP_ROUND_ZERO", Zval::Long(ROUND_ZERO));
    def(vm, "GMP_ROUND_PLUSINF", Zval::Long(ROUND_PLUSINF));
    def(vm, "GMP_ROUND_MINUSINF", Zval::Long(ROUND_MINUSINF));
    def(vm, "GMP_MSW_FIRST", Zval::Long(MSW_FIRST));
    def(vm, "GMP_LSW_FIRST", Zval::Long(LSW_FIRST));
    def(vm, "GMP_LITTLE_ENDIAN", Zval::Long(LITTLE_ENDIAN));
    def(vm, "GMP_BIG_ENDIAN", Zval::Long(BIG_ENDIAN));
    def(vm, "GMP_NATIVE_ENDIAN", Zval::Long(NATIVE_ENDIAN));
    def(vm, "GMP_VERSION", Zval::from(version()));
}
