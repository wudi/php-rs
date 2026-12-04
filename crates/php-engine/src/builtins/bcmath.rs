//! ext/bcmath: arbitrary-precision decimal arithmetic, and `BcMath\Number`.
//!
//! The arithmetic is libbcmath's algorithm expressed over `num_bigint`:
//! a number is `mag × 10^-scale` with a sign, `n_len` is the integer-digit
//! count, and every function reproduces the C code's scale handling exactly.

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use num_bigint::{BigInt, Sign};
use num_traits::Zero;

use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::{BuiltinClass, arg, has_arg};

// ---- the number ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Bc {
    /// |value| × 10^scale
    mag: BigInt,
    /// fraction digits
    scale: usize,
    neg: bool,
}

const I32_MAX: i64 = i32::MAX as i64;

impl Bc {
    fn zero(scale: usize) -> Bc {
        Bc {
            mag: BigInt::zero(),
            scale,
            neg: false,
        }
    }
    fn one() -> Bc {
        Bc {
            mag: 1.into(),
            scale: 0,
            neg: false,
        }
    }
    fn from_long(l: i64) -> Bc {
        Bc {
            mag: l.unsigned_abs().into(),
            scale: 0,
            neg: l < 0,
        }
    }

    /// digits before the decimal point (`n_len`, ≥ 1)
    fn n_len(&self) -> usize {
        let d = self.mag.to_string().len();
        d.saturating_sub(self.scale).max(1)
    }

    fn is_zero(&self) -> bool {
        self.mag.is_zero()
    }
    /// `bc_is_zero_for_scale`: zero when truncated to `scale` fraction digits.
    fn is_zero_for_scale(&self, scale: usize) -> bool {
        let s = scale.min(self.scale);
        let m = self.mag.clone();
        m < BigInt::from(10u32).pow(if self.scale > s {
            (self.scale - s) as u32
        } else {
            0
        })
    }

    /// value × 10^extra (adding `extra` fraction digits)
    fn with_extra(&self, extra: usize) -> BigInt {
        if extra == 0 {
            self.mag.clone()
        } else {
            self.mag.clone() * BigInt::from(10u32).pow(extra as u32)
        }
    }

    /// `_bc_do_compare(use_sign=false)`: compare magnitudes truncated at
    /// `scale` fraction digits (both on the 10^-scale grid).
    fn cmp_mag(&self, other: &Bc, scale: usize) -> std::cmp::Ordering {
        let to_grid = |n: &Bc| {
            if n.scale > scale {
                &n.mag / BigInt::from(10u32).pow((n.scale - scale) as u32)
            } else {
                n.mag.clone() * BigInt::from(10u32).pow((scale - n.scale) as u32)
            }
        };
        to_grid(self).cmp(&to_grid(other))
    }

    /// `bc_compare` (`_bc_do_compare`, use_sign=true).
    fn cmp(&self, other: &Bc, scale: usize) -> i32 {
        if self.neg != other.neg {
            // both zero at n_len 1 and at `scale` → EQUAL (0.001 <=> -0.0011
            // at scale 0: both integer parts are 0)
            let z1 = self.n_len() == 1 && self.is_zero_for_scale(scale);
            let z2 = other.n_len() == 1 && other.is_zero_for_scale(scale);
            if z1 && z2 {
                return 0;
            }
            return if self.neg { -1 } else { 1 };
        }
        let (l, r) = if self.neg {
            (other, self)
        } else {
            (self, other)
        };
        match l.cmp_mag(r, scale) {
            std::cmp::Ordering::Greater => 1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Less => -1,
        }
    }
}

/// `bc_num2str_ex`: sign, integer digits, '.', min(n_scale, scale) fraction
/// digits, then zero padding to `scale`.
fn num2str(n: &Bc, scale: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let min_scale = n.scale.min(scale);
    let sign = n.neg && !n.is_zero_for_scale(min_scale);
    if sign {
        out.push(b'-');
    }
    let s = n.mag.to_string();
    let bytes = s.as_bytes();
    let n_len = n.n_len();
    // left-pad the digits to n_len + scale, then split at n_len
    let want = n_len + n.scale;
    let mut digits: Vec<u8> = Vec::with_capacity(want);
    if bytes.len() < want {
        digits.extend(std::iter::repeat_n(b'0', want - bytes.len()));
    }
    digits.extend_from_slice(&bytes[..bytes.len().min(want)]);
    out.extend_from_slice(&digits[..n_len]);
    if scale > 0 {
        out.push(b'.');
        out.extend_from_slice(&digits[n_len..n_len + min_scale]);
        out.extend(std::iter::repeat_n(b'0', scale.saturating_sub(n.scale)));
    }
    out
}

fn zstr(vm: &mut Vm, n: &Bc, scale: usize) -> Zval {
    let sign = n.neg && !n.is_zero_for_scale(n.scale.min(scale));
    let len = n.n_len() + usize::from(sign) + usize::from(scale > 0) + scale;
    // Zend allocates the full result (24-byte string header and trailing NUL)
    // before writing its digits. Check that request before growing a buffer.
    if crate::mem::demand_infallible((len + 25).next_multiple_of(8)) {
        vm.memory_overflow();
        return Zval::Null;
    }
    Zval::from(num2str(n, scale))
}

/// `bc_str2num`: returns None on a malformed string. `full_scale` is the raw
/// fraction length (trailing zeros kept); the stored scale strips them unless
/// `auto_scale` is false, in which case the fraction is truncated to `scale`.
fn str2num(s: &[u8], scale: usize, auto_scale: bool) -> Option<(Bc, usize)> {
    let mut i = 0;
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    while i < s.len() && s[i] == b'0' {
        i += 1;
    }
    let int_start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    let digits = &s[int_start..i];
    let mut frac: &[u8] = b"";
    let mut full_scale = 0usize;
    if i == s.len() {
        // no fraction
    } else if s[i] == b'.' {
        i += 1;
        if i == s.len() {
            // "012." ends the number
        } else {
            let fstart = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            if i != s.len() {
                return None;
            }
            frac = &s[fstart..i];
            full_scale = frac.len();
        }
    } else {
        return None;
    }
    // the num keeps `str_scale` (trailing zeros excluded); `full_scale` is the
    // raw fraction length that becomes `intern->scale` (bc_str2num)
    let mut fs = frac;
    let mut str_scale = fs.len();
    while fs.last() == Some(&b'0') {
        fs = &fs[..fs.len() - 1];
        str_scale -= 1;
    }
    if !auto_scale && str_scale > scale {
        // truncate to `scale`, then re-strip trailing zeros
        fs = &frac[..scale];
        str_scale = fs.len();
        while fs.last() == Some(&b'0') {
            fs = &fs[..fs.len() - 1];
            str_scale -= 1;
        }
    }
    if digits.is_empty() && str_scale == 0 {
        return Some((Bc::zero(0), full_scale));
    }
    // decimal digits, not base-256 bytes
    let mut mag = BigInt::zero();
    for &c in digits {
        mag = mag * 10 + (c - b'0') as u32;
    }
    if mag.is_zero() {
        mag = BigInt::zero();
    }
    for &c in fs {
        mag = mag * 10 + (c - b'0') as u32;
    }
    let nz = !mag.is_zero();
    Some((
        Bc {
            mag,
            scale: str_scale,
            neg: neg && nz,
        },
        full_scale,
    ))
}

fn parse_str(s: &ZStr) -> Option<(Bc, usize)> {
    str2num(s.as_bytes(), 0, true)
}

fn arg_str(v: &Zval) -> ZStr {
    match v {
        Zval::Str(s) => s.clone(),
        _ => ZStr::empty(),
    }
}

// ---- arithmetic ---------------------------------------------------------------------------

/// `bc_add` / `bc_sub` share the same scale rules: the exact result computed
/// at max(s1, s2) fraction digits, never rounded.
fn bc_add(a: &Bc, b: &Bc, scale_min: usize) -> Bc {
    let s = a.scale.max(b.scale).max(scale_min);
    let x = a.with_extra(s - a.scale);
    let y = b.with_extra(s - b.scale);
    let (neg, mag) = match (a.neg, b.neg) {
        (false, false) => (false, x + y),
        (true, true) => (true, x + y),
        (false, true) => sub_mag(&x, &y, b.neg, s),
        (true, false) => sub_mag(&y, &x, a.neg, s),
    };
    let nz = !mag.is_zero();
    Bc {
        mag,
        scale: s,
        neg: neg && nz,
    }
}

/// signed (x - y) where x is magnitude of the positive side
fn sub_mag(x: &BigInt, y: &BigInt, _yneg: bool, _s: usize) -> (bool, BigInt) {
    match x.cmp(y) {
        std::cmp::Ordering::Less => (true, y - x),
        _ => (false, x - y),
    }
}

fn bc_mul(a: &Bc, b: &Bc, scale: usize) -> Bc {
    let prod_scale = (a.scale + b.scale).min(scale.max(a.scale.max(b.scale)));
    let mag = a.mag.clone() * b.mag.clone();
    let full = a.scale + b.scale;
    let (mag, s) = truncate(mag, full, prod_scale);
    let nz = !mag.is_zero();
    Bc {
        mag,
        scale: s,
        neg: nz && (a.neg != b.neg),
    }
}

/// keep `keep` of the last `full` digits of `mag`
fn truncate(mag: BigInt, full: usize, keep: usize) -> (BigInt, usize) {
    let keep = keep.min(full);
    let drop = full - keep;
    if drop == 0 {
        (mag, full)
    } else {
        (mag / BigInt::from(10u32).pow(drop as u32), keep)
    }
}

/// `bc_divide`: |num|·10^(scale+s2·?) … implemented as integer division of
/// num·10^(scale+den.scale) by den·10^num.scale; truncating.
fn bc_div(a: &Bc, b: &Bc, scale: usize) -> Option<Bc> {
    if b.is_zero() {
        return None;
    }
    if a.is_zero() {
        return Some(Bc::zero(0));
    }
    let num = a.mag.clone() * BigInt::from(10u32).pow((scale + b.scale) as u32);
    let den = b.mag.clone() * BigInt::from(10u32).pow(a.scale as u32);
    let q = num / den;
    let neg = a.neg != b.neg;
    Some(if q.is_zero() {
        Bc::zero(0)
    } else {
        Bc { mag: q, scale, neg }
    })
}

/// `bc_divmod`: quotient truncated at scale 0; remainder = num1 − quot·num2
/// computed at rscale = max(num1.scale, num2.scale + scale), then trimmed to
/// min(scale, …).
fn bc_divmod(a: &Bc, b: &Bc, scale: usize) -> Option<(Bc, Bc)> {
    if b.is_zero() {
        return None;
    }
    // quotient: |a|/|b| truncated toward zero (scale 0, like bc_divide(…,0))
    let num = &a.mag * BigInt::from(10u32).pow(b.scale as u32);
    let den = &b.mag * BigInt::from(10u32).pow(a.scale as u32);
    let q = num / den;
    let qneg = !q.is_zero() && (a.neg != b.neg);
    let quot = if q.is_zero() {
        Bc::zero(0)
    } else {
        Bc {
            mag: q.clone(),
            scale: 0,
            neg: qneg,
        }
    };
    // remainder: num1 − quot·num2, exact at rscale (libbcmath computes it via
    // bc_multiply/bc_sub at rscale; the product may carry more fraction digits
    // than rscale, which the subtraction handles by aligning grids)
    let rscale = a.scale.max(b.scale + scale);
    let grid = rscale.max(a.scale + b.scale);
    // num1 − quot·num2 with signs on the common grid; q is the true quotient
    let signed_q = if qneg { -&q } else { q.clone() };
    let signed_b = if b.neg { -&b.mag } else { b.mag.clone() };
    let prod = signed_q * signed_b * BigInt::from(10u32).pow((grid - b.scale) as u32);
    let signed_a = if a.neg { -&a.mag } else { a.mag.clone() };
    let r = signed_a * BigInt::from(10u32).pow((grid - a.scale) as u32) - prod;
    let rneg = r.sign() == Sign::Minus;
    let r = if rneg { -r } else { r };
    let (r, rs) = truncate(r, grid, scale.min(rscale));
    let rem = if r.is_zero() {
        Bc::zero(0)
    } else {
        Bc {
            mag: r,
            scale: rs,
            neg: rneg,
        }
    };
    Some((quot, rem))
}

fn bc_mod(a: &Bc, b: &Bc, scale: usize) -> Option<Bc> {
    bc_divmod(a, b, scale).map(|(_, r)| r)
}

#[derive(PartialEq, Clone, Copy)]
enum RaiseStatus {
    DivZero,
    Overflow,
}

/// `bc_raise`: exponent is a checked `long`; result truncated to `scale`.
fn bc_raise(a: &Bc, exponent: i64, scale: usize) -> Result<Bc, RaiseStatus> {
    if exponent == 0 {
        return Ok(Bc::one());
    }
    let (is_neg, exp) = if exponent < 0 {
        (true, exponent.unsigned_abs())
    } else {
        (false, exponent as u64)
    };
    if a.is_zero() {
        if is_neg {
            return Err(RaiseStatus::DivZero);
        }
        return Ok(Bc::zero(0));
    }
    // overflow checks mirror libbcmath's SIZE_MAX guards; on 64-bit the
    // power's digit count must fit both size_t and our memory
    let total_digits = a.mag.to_string().len() as u64;
    let power_full = total_digits.checked_mul(exp).ok_or(RaiseStatus::Overflow)?;
    if power_full > (1u64 << 40) / 4 {
        return Err(RaiseStatus::Overflow);
    }
    let full_scale = a.scale as u64 * exp;
    let mag = a.mag.clone();
    let (pow, pow_scale) = if is_neg {
        // 1 / power, at `scale` fraction digits
        let num = BigInt::from(10u32).pow((a.scale * exp as usize + scale) as u32);
        let den = mag.pow(exp as u32);
        let q = num / den;
        (q, scale)
    } else {
        // C: the value is truncated at min(scale, n_scale·exp) —
        // rscale = MIN(n_scale·exp, MAX(scale, n_scale)) then
        // n_scale = MIN(scale, rscale) leaves exactly that
        let p = mag.pow(exp as u32);
        truncate(p, full_scale as usize, scale.min(full_scale as usize))
    };
    // power_sign: MINUS only when the base is negative and the exponent odd;
    // 1/power keeps that sign (bc_divide(1, power) preserves x's sign)
    let neg = !pow.is_zero() && a.neg && exp % 2 == 1;
    let nz = !pow.is_zero();
    Ok(Bc {
        mag: pow,
        scale: pow_scale,
        neg: neg && nz,
    })
}

enum RaiseModStatus {
    BaseFrac,
    ExpoFrac,
    ExpoNeg,
    ModFrac,
    ModZero,
}

fn bc_raisemod(a: &Bc, e: &Bc, m: &Bc, scale: usize) -> Result<Bc, RaiseModStatus> {
    if a.scale != 0 {
        return Err(RaiseModStatus::BaseFrac);
    }
    if e.scale != 0 {
        return Err(RaiseModStatus::ExpoFrac);
    }
    if e.neg {
        return Err(RaiseModStatus::ExpoNeg);
    }
    if m.scale != 0 {
        return Err(RaiseModStatus::ModFrac);
    }
    if m.is_zero() {
        return Err(RaiseModStatus::ModZero);
    }
    if m.cmp_mag(&Bc::one(), 0) == std::cmp::Ordering::Equal {
        return Ok(Bc::zero(scale));
    }
    // exponentiation by squaring; exponent fits in long (checked by caller)
    let exp = e.mag.to_string().parse::<i64>().unwrap_or(i64::MAX);
    let mut power = a.clone();
    let mut result = Bc::one();
    let mut k = exp;
    while k > 0 {
        if k & 1 == 1 {
            let t = bc_mul(&result, &power, scale);
            result = bc_mod(&t, m, scale).ok_or(RaiseModStatus::ModZero)?;
        }
        k >>= 1;
        if k > 0 {
            let t = bc_mul(&power, &power, scale);
            power = bc_mod(&t, m, scale).ok_or(RaiseModStatus::ModZero)?;
        }
    }
    Ok(result)
}

/// `bc_floor_or_ceil`.
fn bc_floor_ceil(a: &Bc, is_floor: bool) -> Bc {
    let mut r = Bc {
        mag: truncate_copy(a),
        scale: 0,
        neg: a.neg,
    };
    if a.scale == 0 || a.neg != is_floor {
        // positive+floor / negative+ceil: done
    } else if (&a.mag % BigInt::from(10u32).pow(a.scale as u32)).is_zero() {
        // fraction digits all zero
    } else {
        r.mag += 1;
    }
    if r.mag.is_zero() {
        r.neg = false;
    }
    r
}

/// integer part magnitude
fn truncate_copy(a: &Bc) -> BigInt {
    if a.scale == 0 {
        a.mag.clone()
    } else {
        &a.mag / BigInt::from(10u32).pow(a.scale as u32)
    }
}

const ROUND_HALF_UP: i64 = 1;
const ROUND_HALF_DOWN: i64 = 2;
const ROUND_HALF_EVEN: i64 = 3;
const ROUND_HALF_ODD: i64 = 4;
const ROUND_CEILING: i64 = 5;
const ROUND_FLOOR: i64 = 6;
const ROUND_TOWARD_ZERO: i64 = 7;

/// `bc_round`: returns (number, result scale).
fn bc_round(a: &Bc, precision: i64, mode: i64) -> (Bc, usize) {
    // digit array: index 0 is the most significant integer digit; the
    // fraction digits follow (a.mag carries exactly a.scale of them)
    let n_len = a.n_len();
    let s = a.mag.to_string();
    // pad to n_len + scale so the fraction digits are always present
    let want = n_len + a.scale;
    let mut digits: Vec<u8> = Vec::new();
    if s.len() < want {
        digits.extend(std::iter::repeat_n(b'0', want - s.len()));
    }
    digits.extend_from_slice(s.as_bytes());
    let digit = |i: i64| -> u8 {
        if i < 0 || i as usize >= digits.len() {
            b'0'
        } else {
            digits[i as usize]
        }
    };

    // e.g. value is 0.1 and precision is -3, ret is 0 or 1000
    if precision < 0 && (n_len as i64) < -(precision + 1) + 1 {
        let neg = a.neg;
        match mode {
            ROUND_HALF_UP | ROUND_HALF_DOWN | ROUND_HALF_EVEN | ROUND_HALF_ODD
            | ROUND_TOWARD_ZERO => return (Bc::zero(0), 0),
            ROUND_CEILING => {
                if neg {
                    return (Bc::zero(0), 0);
                }
            }
            ROUND_FLOOR if !neg => {
                return (Bc::zero(0), 0);
            }
            _ => {}
        }
        if a.is_zero() {
            return (Bc::zero(0), 0);
        }
        let mut m = BigInt::from(1u8);
        for _ in 0..(-precision) {
            m *= 10;
        }
        return (
            Bc {
                mag: m,
                scale: 0,
                neg,
            },
            0,
        );
    }

    // pads with zeros at the end if necessary
    if precision >= 0 && a.scale <= precision as usize {
        let mut mag = a.mag.clone();
        for _ in a.scale..precision as usize {
            mag *= 10;
        }
        let neg = a.neg && !mag.is_zero();
        return (
            Bc {
                mag,
                scale: precision as usize,
                neg,
            },
            precision as usize,
        );
    }

    // rounded_len = n_len + precision; 0 means rounding 50 to 100 or 0
    let rounded_len = n_len as i64 + precision;
    let deciding = digit(rounded_len);
    let any_after = |from: i64| -> bool {
        let mut i = from;
        while i < digits.len() as i64 {
            if digits[i as usize] != b'0' {
                return true;
            }
            i += 1;
        }
        false
    };
    let up = match mode {
        ROUND_HALF_UP => deciding >= b'5',
        ROUND_HALF_DOWN | ROUND_HALF_EVEN | ROUND_HALF_ODD => {
            if deciding != b'5' {
                deciding > b'5'
            } else if any_after(rounded_len + 1) {
                true
            } else {
                match mode {
                    // half-even: up unless the last kept digit is even;
                    // half-odd: up unless the last kept digit is odd
                    ROUND_HALF_EVEN => rounded_len != 0 && (digit(rounded_len - 1) - b'0') % 2 == 1,
                    ROUND_HALF_ODD => {
                        !(rounded_len != 0 && (digit(rounded_len - 1) - b'0') % 2 == 1)
                    }
                    _ => false,
                }
            }
        }
        ROUND_CEILING => !a.neg && (deciding > b'0' || any_after(rounded_len + 1)),
        ROUND_FLOOR => a.neg && (deciding > b'0' || any_after(rounded_len + 1)),
        ROUND_TOWARD_ZERO => false,
        _ => deciding > b'0' || any_after(rounded_len + 1), // AWAY_FROM_ZERO
    };

    let (mag, scale) = if precision < 0 {
        // keep the first `rounded_len` digits, zero-padded back to n_len
        // digits (bc_new_num zeroes the rest); up adds 1 at that place
        let keep = rounded_len.max(0) as usize;
        let mut m = BigInt::zero();
        for &digit in &digits[..keep] {
            m = m * 10 + (digit - b'0') as u32;
        }
        m *= BigInt::from(10u32).pow((n_len - keep) as u32);
        if up {
            if rounded_len == 0 {
                m += BigInt::from(10u32).pow(n_len as u32);
            } else {
                m += BigInt::from(10u32).pow((n_len - keep) as u32);
            }
        }
        (m, 0usize)
    } else {
        // keep `precision` fraction digits: value × 10^precision, truncated,
        // then +1 when rounding up
        let mut m = a.mag.clone();
        for _ in 0..precision as usize {
            m *= 10;
        }
        let mut q = m / BigInt::from(10u32).pow(a.scale as u32);
        if up {
            q += 1;
        }
        (q, precision as usize)
    };
    // check_zero: a zero result keeps the caller-visible scale (only the sign
    // and n_scale are cleared); num2str pads back to it.
    if mag.is_zero() {
        return (
            Bc {
                mag,
                scale,
                neg: false,
            },
            scale,
        );
    }
    (
        Bc {
            mag,
            scale,
            neg: a.neg,
        },
        scale,
    )
}
/// `bc_sqrt`: Newton's method with libbcmath's cscale ramp.
fn bc_sqrt(a: &Bc, scale: usize) -> Option<Bc> {
    if a.neg && !a.is_zero() {
        return None;
    }
    if a.is_zero() {
        return Some(Bc::zero(0));
    }
    if a.cmp(&Bc::one(), a.scale) == 0 {
        return Some(Bc::one());
    }
    let rscale = scale.max(a.scale);
    let mut guess_scale;
    let two = Bc {
        mag: 2.into(),
        scale: 0,
        neg: false,
    };
    let half = Bc {
        mag: 5.into(),
        scale: 1,
        neg: false,
    };
    let mut guess;
    if a.cmp(&Bc::one(), a.scale) < 0 {
        // between 0 and 1
        guess = Bc::one();
        guess_scale = a.scale;
    } else {
        // initial guess 10^(n_len/2)
        let e = a.n_len() / 2;
        guess = Bc {
            mag: BigInt::from(10u32).pow(e as u32),
            scale: 0,
            neg: false,
        };
        guess_scale = 3;
    }
    loop {
        let prev = guess.clone();
        let g1 = bc_div(a, &guess, guess_scale)?;
        let g2 = bc_add(&g1, &prev, 0);
        let g3 = bc_mul(&g2, &half, guess_scale);
        guess = g3;
        // diff = guess − prev at cscale+1
        let diff = bc_sub(&guess, &prev, guess_scale + 1);
        // bc_is_near_zero
        let near = {
            // bc_is_near_zero: all digits zero except possibly the last, which is 1
            let d = diff;
            let s = (guess_scale + 1).min(d.scale);
            let div = BigInt::from(10u32).pow((d.scale - s) as u32);
            let q = &d.mag / &div;
            let m = &d.mag % &div;
            q.is_zero() && (m.is_zero() || m == BigInt::from(1u8))
        };
        if near {
            if guess_scale < rscale + 1 {
                guess_scale = (guess_scale * 3).min(rscale + 1);
            } else {
                break;
            }
        }
        let _ = two;
    }
    let r = bc_div(&guess, &Bc::one(), rscale)?;
    Some(r)
}

fn bc_sub(a: &Bc, b: &Bc, scale_min: usize) -> Bc {
    let mut nb = b.clone();
    nb.neg = !nb.neg;
    bc_add(a, &nb, scale_min)
}

// ---- scale helpers ------------------------------------------------------------------------

/// the `?int $scale` parameter: None means the INI default.
fn get_scale(vm: &mut Vm, args: &CallArgs, i: usize, argno: usize) -> Option<usize> {
    if !has_arg(args, i) || arg(args, i).deref().is_null() {
        return Some(vm_scale(vm) as usize);
    }
    let l = crate::vm::ops::to_long(&arg(args, i));
    if !(0..=I32_MAX).contains(&l) {
        vm.arg_value_error(argno, "must be between 0 and 2147483647");
        return None;
    }
    Some(l as usize)
}

fn vm_scale(vm: &Vm) -> i64 {
    vm.ini
        .get(b"bcmath.scale".as_slice())
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

// ---- the functions ------------------------------------------------------------------------

fn simple_binop(
    vm: &mut Vm,
    args: &mut CallArgs,
    f: fn(&Bc, &Bc, usize) -> Option<Bc>,
    argno: usize,
) -> Zval {
    let Some(scale) = get_scale(vm, args, 2, argno) else {
        return Zval::Null;
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let Some((b, _)) = parse_str(&arg_str(&arg(args, 1))) else {
        vm.arg_value_error(2, "is not well-formed");
        return Zval::Null;
    };
    match f(&a, &b, scale) {
        Some(r) => zstr(vm, &r, scale),
        None => {
            vm.throw_error("DivisionByZeroError", "Division by zero");
            Zval::Null
        }
    }
}

fn bcadd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_binop(vm, args, |a, b, s| Some(bc_add(a, b, s)), 3)
}
fn bcsub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_binop(vm, args, |a, b, s| Some(bc_sub(a, b, s)), 3)
}
fn bcmul(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_binop(vm, args, |a, b, s| Some(bc_mul(a, b, s)), 3)
}
fn bcdiv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_binop(vm, args, bc_div, 3)
}
fn bcmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(scale) = get_scale(vm, args, 2, 3) else {
        return Zval::Null;
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let Some((b, _)) = parse_str(&arg_str(&arg(args, 1))) else {
        vm.arg_value_error(2, "is not well-formed");
        return Zval::Null;
    };
    match bc_mod(&a, &b, scale) {
        Some(r) => zstr(vm, &r, scale),
        None => {
            // bcmod throws "Modulo by zero" (bcmath.c:452)
            vm.throw_error("DivisionByZeroError", "Modulo by zero");
            Zval::Null
        }
    }
}
fn bcdivmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(scale) = get_scale(vm, args, 2, 3) else {
        return Zval::Null;
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let Some((b, _)) = parse_str(&arg_str(&arg(args, 1))) else {
        vm.arg_value_error(2, "is not well-formed");
        return Zval::Null;
    };
    match bc_divmod(&a, &b, scale) {
        Some((q, r)) => {
            let mut arr = ZArray::new();
            arr.set(Key::Int(0), zstr(vm, &q, 0));
            arr.set(Key::Int(1), zstr(vm, &r, scale));
            Zval::arr(arr)
        }
        None => {
            vm.throw_error("DivisionByZeroError", "Division by zero");
            Zval::Null
        }
    }
}

/// exponent as i64, checking "cannot have a fractional part" / "is too large".
fn exponent_long(vm: &mut Vm, e: &Bc, argno: usize) -> Option<i64> {
    if e.scale != 0 {
        vm.arg_value_error(argno, "cannot have a fractional part");
        return None;
    }
    let s = e.mag.to_string();
    let mut v: i128 = 0;
    for c in s.bytes() {
        v = v * 10 + (c - b'0') as i128;
        if v > i64::MAX as i128 {
            vm.arg_value_error(argno, "is too large");
            return None;
        }
    }
    Some(if e.neg { -(v as i64) } else { v as i64 })
}

fn bcpow(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(scale) = get_scale(vm, args, 2, 3) else {
        return Zval::Null;
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let Some((e, _)) = parse_str(&arg_str(&arg(args, 1))) else {
        vm.arg_value_error(2, "is not well-formed");
        return Zval::Null;
    };
    let Some(exponent) = exponent_long(vm, &e, 2) else {
        return Zval::Null;
    };
    match bc_raise(&a, exponent, scale) {
        Ok(r) => zstr(vm, &r, scale),
        Err(RaiseStatus::DivZero) => {
            vm.throw_error("DivisionByZeroError", "Negative power of zero");
            Zval::Null
        }
        Err(RaiseStatus::Overflow) => {
            vm.arg_value_error(2, "exponent is too large, the number of digits overflowed");
            Zval::Null
        }
    }
}

fn bcpowmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(scale) = get_scale(vm, args, 3, 4) else {
        return Zval::Null;
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let Some((e, _)) = parse_str(&arg_str(&arg(args, 1))) else {
        vm.arg_value_error(2, "is not well-formed");
        return Zval::Null;
    };
    let Some((m, _)) = parse_str(&arg_str(&arg(args, 2))) else {
        vm.arg_value_error(3, "is not well-formed");
        return Zval::Null;
    };
    match bc_raisemod(&a, &e, &m, scale) {
        Ok(r) => zstr(vm, &r, scale),
        Err(RaiseModStatus::BaseFrac) => {
            vm.arg_value_error(1, "cannot have a fractional part");
            Zval::Null
        }
        Err(RaiseModStatus::ExpoFrac) => {
            vm.arg_value_error(2, "cannot have a fractional part");
            Zval::Null
        }
        Err(RaiseModStatus::ExpoNeg) => {
            vm.arg_value_error(2, "must be greater than or equal to 0");
            Zval::Null
        }
        Err(RaiseModStatus::ModFrac) => {
            vm.arg_value_error(3, "cannot have a fractional part");
            Zval::Null
        }
        Err(RaiseModStatus::ModZero) => {
            vm.throw_error("DivisionByZeroError", "Modulo by zero");
            Zval::Null
        }
    }
}

fn bcsqrt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(scale) = get_scale(vm, args, 1, 2) else {
        return Zval::Null;
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    match bc_sqrt(&a, scale) {
        Some(r) => zstr(vm, &r, scale),
        None => {
            vm.arg_value_error(1, "must be greater than or equal to 0");
            Zval::Null
        }
    }
}

fn bccomp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(scale) = get_scale(vm, args, 2, 3) else {
        return Zval::Null;
    };
    let Some(a) = str2num(arg_str(&arg(args, 0)).as_bytes(), scale, false) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let Some(b) = str2num(arg_str(&arg(args, 1)).as_bytes(), scale, false) else {
        vm.arg_value_error(2, "is not well-formed");
        return Zval::Null;
    };
    Zval::Long(a.0.cmp(&b.0, scale) as i64)
}

fn bcfloor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    floor_ceil(vm, args, true)
}
fn bcceil(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    floor_ceil(vm, args, false)
}
fn floor_ceil(vm: &mut Vm, args: &mut CallArgs, is_floor: bool) -> Zval {
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    zstr(vm, &bc_floor_ceil(&a, is_floor), 0)
}

fn bcround(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let precision = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    if !(i64::MIN + 1..=I32_MAX).contains(&precision) {
        vm.arg_value_error(2, "must be between -9223372036854775808 and 2147483647");
        return Zval::Null;
    }
    let mode = if has_arg(args, 2) {
        match arg(args, 2) {
            Zval::Obj(ref o) => super::enums::rounding_mode_value(o),
            _ => ROUND_HALF_UP,
        }
    } else {
        ROUND_HALF_UP
    };
    let Some((a, _)) = parse_str(&arg_str(&arg(args, 0))) else {
        vm.arg_value_error(1, "is not well-formed");
        return Zval::Null;
    };
    let (r, rs) = bc_round(&a, precision, mode);
    zstr(vm, &r, rs)
}

fn bcscale(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let old = vm_scale(vm);
    if has_arg(args, 0) && !arg(args, 0).deref().is_null() {
        let l = crate::vm::ops::to_long(&arg(args, 0));
        if !(0..=I32_MAX).contains(&l) {
            vm.arg_value_error(1, "must be between 0 and 2147483647");
            return Zval::Null;
        }
        vm.ini
            .insert(ZStr::from("bcmath.scale"), ZStr::from(l.to_string()));
    }
    Zval::Long(old)
}

// ---- BcMath\Number ------------------------------------------------------------------------

struct NumData {
    num: Option<Bc>,
    scale: usize,
}

fn is_bcmath_number(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"bcmath\\number"
}

fn number_create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(NumData {
        num: None,
        scale: 1,
    }))
}

pub fn number_clone(o: &ZObj) -> Option<Extra> {
    if !is_bcmath_number(o) {
        return None;
    }
    Some(
        o.native(|d: &mut NumData| {
            Extra::Native(Box::new(NumData {
                num: d.num.clone(),
                scale: d.scale,
            }))
        })
        .unwrap_or(Extra::None),
    )
}

fn value_str(_vm: &Vm, o: &ZObj) -> ZStr {
    o.native(|d: &mut NumData| match &d.num {
        Some(n) => ZStr::new(num2str(n, d.scale)),
        None => ZStr::from("0"),
    })
    .unwrap_or_else(ZStr::empty)
}

/// The number object's parsed value; a freshly created object (num == None)
/// reads as 0.
fn number_bc(o: &ZObj) -> Bc {
    o.native(|d: &mut NumData| match &d.num {
        Some(n) => n.clone(),
        None => Bc::zero(0),
    })
    .unwrap_or_else(|| Bc::zero(0))
}

fn number_scale(o: &ZObj) -> usize {
    o.native(|d: &mut NumData| d.scale).unwrap_or(0)
}

pub fn number_read_property(vm: &mut Vm, o: &ZObj, name: &ZStr, _is: bool) -> Option<Zval> {
    if !is_bcmath_number(o) {
        return None;
    }
    match name.as_bytes() {
        b"value" => Some(Zval::Str(value_str(vm, o))),
        b"scale" => Some(Zval::Long(number_scale(o) as i64)),
        _ => None,
    }
}

pub fn number_write_property(
    vm: &mut Vm,
    o: &ZObj,
    name: &ZStr,
    _v: &Zval,
) -> Option<Option<Zval>> {
    if !is_bcmath_number(o) {
        return None;
    }
    if matches!(name.as_bytes(), b"value" | b"scale") {
        vm.plain_error(format!(
            "Cannot modify readonly property {}::${}",
            o.ce().name.to_string_lossy(),
            name.to_string_lossy()
        ));
        return Some(None);
    }
    None
}

pub fn number_unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_bcmath_number(o) {
        return false;
    }
    if matches!(name.as_bytes(), b"value" | b"scale") {
        vm.plain_error(format!(
            "Cannot unset readonly property {}::${}",
            o.ce().name.to_string_lossy(),
            name.to_string_lossy()
        ));
        return true;
    }
    false
}

pub fn number_isset_property(_vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    if !is_bcmath_number(o) {
        return None;
    }
    match name.as_bytes() {
        // virtual props: read the hook value, then zend_is_true / != null
        b"value" => {
            let s = value_str(_vm, o);
            Some(if empty {
                !(!s.is_empty() && s.as_bytes() != b"0")
            } else {
                true
            })
        }
        b"scale" => Some(if empty { number_scale(o) == 0 } else { true }),
        _ => Some(empty), // strict class: isset=false, empty=true
    }
}

pub fn number_property_exists(_vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<bool> {
    if !is_bcmath_number(o) {
        return None;
    }
    Some(matches!(name.as_bytes(), b"value" | b"scale"))
}

pub fn number_properties(_vm: &mut Vm, o: &ZObj, _for_debug: bool) -> Option<ZArray> {
    if !is_bcmath_number(o) {
        return None;
    }
    let mut a = ZArray::new();
    a.set(Key::from("value"), Zval::Str(value_str(_vm, o)));
    a.set(Key::from("scale"), Zval::Long(number_scale(o) as i64));
    Some(a)
}

pub fn number_cast_bool(o: &ZObj) -> bool {
    !number_bc(o).is_zero()
}

// ---- operator plumbing -------------------------------------------------------------------

/// `bcmath_number_parse_num` + `bc_num_from_obj_or_str_or_long`.
/// Returns (num, full_scale) where full_scale is the Number's scale for
/// objects, the parsed string's raw fraction length for strings, 0 for longs.
fn parse_operand(vm: &mut Vm, v: &Zval, err_arg: Option<u32>, left: bool) -> Option<(Bc, usize)> {
    let v = v.deref();
    match v {
        Zval::Obj(o) => {
            if is_bcmath_number(&o) || o.ce().is_subclass_of_name(b"bcmath\\number") {
                let n = number_bc(&o);
                let s = number_scale(&o);
                Some((n, s))
            } else {
                // other objects fail the long conversion
                None
            }
        }
        Zval::Long(l) => Some((Bc::from_long(l), 0)),
        Zval::Str(s) => match str2num(s.as_bytes(), 0, true) {
            Some((n, fs)) => Some((n, fs)),
            None => {
                if let Some(_a) = err_arg {
                    vm.value_error(if left {
                        "Left string operand cannot be converted to BcMath\\Number"
                    } else {
                        "Right string operand cannot be converted to BcMath\\Number"
                    });
                }
                None
            }
        },
        Zval::Double(_) | Zval::Bool(_) | Zval::Null | Zval::Undef => None,
        _ => None,
    }
}

const EXPAND_SCALE: usize = 10;

/// `bcmath_number_add_internal` / `_sub_internal` / `_mul_internal`.
fn auto_add_sub_mul(a: &Bc, b: &Bc, a_fs: usize, b_fs: usize, op: u8) -> Bc {
    let scale = if op == b'*' {
        a_fs + b_fs
    } else {
        a_fs.max(b_fs)
    };
    let mut r = match op {
        b'*' => bc_mul(a, b, scale),
        b'-' => bc_sub(a, b, scale),
        _ => bc_add(a, b, scale),
    };
    r.scale = r.scale.min(scale);
    if r.is_zero() {
        r.neg = false;
    }
    strip_trailing(&mut r);
    r
}

fn strip_trailing(r: &mut Bc) {
    if r.scale == 0 {
        return;
    }
    while r.scale > 0 && r.mag.is_zero()
        || (!r.mag.is_zero() && (&r.mag % 10u32).is_zero() && r.scale > 0)
    {
        r.scale -= 1;
        r.mag = &r.mag / 10;
    }
}

fn auto_div(a: &Bc, b: &Bc, a_fs: usize) -> Option<(Bc, usize)> {
    let scale = a_fs + EXPAND_SCALE;
    let mut r = bc_div(a, b, scale)?;
    strip_trailing(&mut r);
    let diff = scale - r.scale;
    let scale = scale - diff.min(EXPAND_SCALE);
    Some((r, scale))
}

fn auto_mod(a: &Bc, b: &Bc, a_fs: usize, b_fs: usize) -> Option<Bc> {
    let scale = a_fs.max(b_fs);
    let mut r = bc_mod(a, b, scale)?;
    strip_trailing(&mut r);
    Some(r)
}

/// Pow failure kinds (`bc_pow_err`): the caller raises the right error.
pub enum PowErr {
    Frac,
    TooLarge,
    DivZero,
    Overflow,
}

fn auto_pow(a: &Bc, e: &Bc, a_fs: usize) -> Result<(Bc, usize), PowErr> {
    pow_internal(a, e, a_fs, 0, true)
}

/// `bcmath_number_pow_internal(a, e, ..., n1_full_scale, &scale, auto_scale, is_op)`.
/// The returned scale is `intern->scale`; the num itself has its trailing
/// zeros stripped, and `bc_num2str_ex` pads back to that scale.
fn pow_internal(
    a: &Bc,
    e: &Bc,
    a_fs: usize,
    explicit: usize,
    auto: bool,
) -> Result<(Bc, usize), PowErr> {
    if e.scale != 0 {
        return Err(PowErr::Frac);
    }
    let exponent = {
        let s = e.mag.to_string();
        let mut v: i128 = 0;
        for c in s.bytes() {
            v = v * 10 + (c - b'0') as i128;
            if v > i64::MAX as i128 {
                return Err(PowErr::TooLarge);
            }
        }
        if e.neg { -(v as i64) } else { v as i64 }
    };
    let mut scale = explicit;
    let mut expand = false;
    if auto {
        if exponent > 0 {
            scale = a_fs
                .checked_mul(exponent as usize)
                .ok_or(PowErr::Overflow)?;
            if scale < a_fs {
                return Err(PowErr::Overflow);
            }
        } else if exponent < 0 {
            scale = a_fs.checked_add(EXPAND_SCALE).ok_or(PowErr::Overflow)?;
            expand = true;
        } else {
            scale = 0;
        }
    }
    let mut r = match bc_raise(a, exponent, scale) {
        Ok(r) => r,
        Err(RaiseStatus::DivZero) => return Err(PowErr::DivZero),
        Err(_) => return Err(PowErr::Overflow),
    };
    strip_trailing(&mut r);
    if expand {
        let diff = scale.saturating_sub(r.scale);
        scale -= diff.min(EXPAND_SCALE);
    }
    Ok((r, scale))
}

fn new_number(vm: &mut Vm, n: Bc, scale: usize) -> Option<Zval> {
    let ce = vm.find_class(b"BcMath\\Number")?;
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut NumData| {
        d.num = Some(n);
        d.scale = scale;
    });
    Some(Zval::Obj(o))
}

/// `bcmath_number_do_operation`.
pub fn do_operation(vm: &mut Vm, code: crate::opcode::Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    use crate::opcode::Opcode;
    match code {
        Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Div | Opcode::Mod | Opcode::Pow => {}
        _ => return None,
    }
    let a = a.deref();
    let b = b.deref();
    let a_is_num = matches!(&a, Zval::Obj(o) if o.ce().is_subclass_of_name(b"bcmath\\number"));
    let b_is_num = matches!(&b, Zval::Obj(o) if o.ce().is_subclass_of_name(b"bcmath\\number"));
    if !a_is_num && !b_is_num {
        return None;
    }
    // parse both; NULL/other objects → None (fall through to the normal
    // binop error); floats/bools coerce weakly to long like ZPP
    let mut coerce = |v: &Zval, left: bool| -> Option<Option<(Bc, usize)>> {
        match v.deref() {
            Zval::Obj(_) | Zval::Long(_) | Zval::Str(_) => {
                // a malformed string raises here ("Left/Right string operand
                // cannot be converted to BcMath\Number")
                parse_operand(vm, v, Some(0), left).map(Some)
            }
            Zval::Double(d) => {
                if d == d.trunc() && d.is_finite() && d >= i64::MIN as f64 && d <= i64::MAX as f64 {
                    Some(Some((Bc::from_long(d as i64), 0)))
                } else {
                    vm.deprecated(format!(
                        "Implicit conversion from float {} to int loses precision",
                        crate::vm::fmt::format_double_repr(d, -1)
                    ));
                    if vm.exception.is_some() {
                        None
                    } else {
                        Some(Some((Bc::from_long(d as i64), 0)))
                    }
                }
            }
            Zval::Bool(x) => Some(Some((Bc::from_long(x as i64), 0))),
            Zval::Null | Zval::Undef => Some(None),
            _ => Some(None),
        }
    };
    let oa = coerce(&a, true)?;
    let ob = coerce(&b, false)?;
    let (Some((n1, fs1)), Some((n2, fs2))) = (oa, ob) else {
        return None;
    };
    // CHECK_SCALE_OVERFLOW
    if fs1 > I32_MAX as usize || fs2 > I32_MAX as usize {
        vm.value_error("scale must be between 0 and 2147483647");
        return None;
    }
    let r = match code {
        Opcode::Add => Some((auto_add_sub_mul(&n1, &n2, fs1, fs2, b'+'), fs1.max(fs2))),
        Opcode::Sub => Some((auto_add_sub_mul(&n1, &n2, fs1, fs2, b'-'), fs1.max(fs2))),
        Opcode::Mul => Some((auto_add_sub_mul(&n1, &n2, fs1, fs2, b'*'), fs1 + fs2)),
        Opcode::Div => {
            match auto_div(&n1, &n2, fs1) {
                Some(x) => Some(x),
                // Division by zero (bcmath_number_div_internal)
                None => {
                    vm.throw_error("DivisionByZeroError", "Division by zero");
                    return None;
                }
            }
        }
        Opcode::Mod => match auto_mod(&n1, &n2, fs1, fs2) {
            Some(r) => Some((r, fs1.max(fs2))),
            None => {
                vm.throw_error("DivisionByZeroError", "Modulo by zero");
                return None;
            }
        },
        Opcode::Pow => match auto_pow(&n1, &n2, fs1) {
            Ok((r, s)) => Some((r, s)),
            Err(e) => {
                pow_err_op(vm, &e);
                return None;
            }
        },
        _ => unreachable!(),
    }?;
    let (r, scale) = r;
    new_number(vm, r, scale)
}

/// `bc_pow_err` for operators (arg_num = 0).
fn pow_err_op(vm: &mut Vm, e: &PowErr) {
    match e {
        PowErr::Frac => vm.value_error("exponent cannot have a fractional part"),
        PowErr::TooLarge => vm.value_error("exponent is too large"),
        PowErr::DivZero => vm.throw_error("DivisionByZeroError", "Negative power of zero"),
        PowErr::Overflow => {
            vm.value_error("exponent is too large, the number of digits overflowed")
        }
    }
}

/// `bcmath_number_compare`.
pub fn number_compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    // the handler lives on BcMath\Number's ce: other object pairs fall through
    let is_num = |v: &Zval| matches!(v.deref(), Zval::Obj(o) if o.ce().is_subclass_of_name(b"bcmath\\number"));
    if !is_num(a) && !is_num(b) {
        return None;
    }
    let oa = parse_operand(vm, a, None, true);
    let ob = parse_operand(vm, b, None, false);
    let (Some((n1, _)), Some((n2, _))) = (oa, ob) else {
        return Some(1); // ZEND_UNCOMPARABLE
    };
    Some(n1.cmp(&n2, n1.scale.max(n2.scale)))
}

// ---- Number methods -----------------------------------------------------------------------

/// `BCMATH_PARAM_NUMBER_OR_STR_OR_LONG`: the argument must be Number|string|int
/// (weak coercion for floats/bools); errors with Zend's message otherwise.
fn method_operand(
    vm: &mut Vm,
    args: &CallArgs,
    i: usize,
    argno: usize,
    pname: &str,
) -> Option<(Bc, usize)> {
    if !has_arg(args, i) {
        return None;
    }
    let v = arg(args, i).deref();
    match v {
        Zval::Obj(o) if o.ce().is_subclass_of_name(b"bcmath\\number") => {
            Some((number_bc(&o), number_scale(&o)))
        }
        Zval::Long(l) => Some((Bc::from_long(l), 0)),
        Zval::Str(s) => match str2num(s.as_bytes(), 0, true) {
            Some((n, fs)) => Some((n, fs)),
            None => {
                vm.arg_value_error(argno, "is not well-formed");
                None
            }
        },
        Zval::Double(d) => {
            if d.is_finite() && d >= i64::MIN as f64 && d <= i64::MAX as f64 {
                let l = d as i64;
                if l as f64 != d {
                    vm.deprecated(format!(
                        "Implicit conversion from float {} to int loses precision",
                        crate::vm::fmt::format_double_repr(d, -1)
                    ));
                    if vm.exception.is_some() {
                        return None;
                    }
                }
                Some((Bc::from_long(l), 0))
            } else {
                vm.deprecated(format!(
                    "Implicit conversion from float {} to int loses precision",
                    crate::vm::fmt::format_double_repr(d, -1)
                ));
                if vm.exception.is_some() {
                    return None;
                }
                Some((Bc::from_long(d as i64), 0))
            }
        }
        Zval::Bool(b) => Some((Bc::from_long(b as i64), 0)),
        Zval::Null => {
            let fname = vm.current_function_name();
            vm.deprecated(format!(
                "{fname}(): Passing null to parameter #{argno} (${pname}) of type BcMath\\Number|string|int is deprecated"
            ));
            if vm.exception.is_some() {
                None
            } else {
                Some((Bc::from_long(0), 0))
            }
        }
        _ => {
            vm.arg_type_error(
                argno,
                &format!(
                    "must be of type int, string, or BcMath\\Number, {} given",
                    v.value_name()
                ),
            );
            None
        }
    }
}

fn method_scale(vm: &mut Vm, args: &CallArgs, i: usize, argno: usize) -> Option<(usize, bool)> {
    if !has_arg(args, i) || arg(args, i).deref().is_null() {
        return Some((0, true));
    }
    let v = arg(args, i).deref();
    match v {
        Zval::Long(l) => {
            if !(0..=I32_MAX).contains(&l) {
                vm.arg_value_error(argno, "must be between 0 and 2147483647");
                return None;
            }
            Some((l as usize, false))
        }
        Zval::Double(d) => {
            vm.deprecated(format!(
                "Implicit conversion from float {} to int loses precision",
                crate::vm::fmt::format_double_repr(d, -1)
            ));
            if vm.exception.is_some() {
                return None;
            }
            let l = d as i64;
            if !(0..=I32_MAX).contains(&l) {
                vm.arg_value_error(argno, "must be between 0 and 2147483647");
                return None;
            }
            Some((l as usize, false))
        }
        _ => {
            vm.arg_type_error(
                argno,
                &format!("must be of type ?int, {} given", v.value_name()),
            );
            None
        }
    }
}

fn calc_method(vm: &mut Vm, args: &mut CallArgs, code: crate::opcode::Opcode) -> Zval {
    use crate::opcode::Opcode;
    let Some((n, nfs)) = method_operand(
        vm,
        args,
        0,
        1,
        if matches!(code, Opcode::Pow) {
            "exponent"
        } else {
            "num"
        },
    ) else {
        return Zval::Null;
    };
    let Some((scale, is_null)) = method_scale(vm, args, 1, 2) else {
        return Zval::Null;
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    let afs = number_scale(&this);
    let res: Option<(Bc, usize)> = match code {
        Opcode::Add => Some((
            auto_add_sub_mul(&a, &n, afs, nfs, b'+'),
            if is_null { afs.max(nfs) } else { scale },
        )),
        Opcode::Sub => Some((
            auto_add_sub_mul(&a, &n, afs, nfs, b'-'),
            if is_null { afs.max(nfs) } else { scale },
        )),
        Opcode::Mul => Some((
            auto_add_sub_mul(&a, &n, afs, nfs, b'*'),
            if is_null { afs + nfs } else { scale },
        )),
        Opcode::Div => {
            if is_null {
                auto_div(&a, &n, afs)
            } else {
                bc_div(&a, &n, scale).map(|r| (r, scale))
            }
        }
        Opcode::Mod => {
            let s = if is_null { afs.max(nfs) } else { scale };
            bc_mod(&a, &n, s).map(|r| (r, s))
        }
        Opcode::Pow => match pow_internal(&a, &n, afs, scale, is_null) {
            Ok((r, s)) => Some((r, s)),
            Err(e) => {
                match e {
                    PowErr::Frac => vm.arg_value_error(1, "exponent cannot have a fractional part"),
                    PowErr::TooLarge => vm.arg_value_error(1, "exponent is too large"),
                    PowErr::DivZero => {
                        vm.throw_error("DivisionByZeroError", "Negative power of zero")
                    }
                    PowErr::Overflow => vm.arg_value_error(
                        1,
                        "exponent is too large, the number of digits overflowed",
                    ),
                }
                return Zval::Null;
            }
        },
        _ => unreachable!(),
    };
    let Some((r, rs)) = res else {
        // Division by zero
        if vm.exception.is_none() {
            if matches!(code, Opcode::Div) {
                vm.throw_error("DivisionByZeroError", "Division by zero");
            } else {
                vm.throw_error("DivisionByZeroError", "Modulo by zero");
            }
        }
        return Zval::Null;
    };
    let scale = if is_null { rs.max(scale) } else { scale };
    // for add/sub/mul with explicit scale, the result is truncated to it
    let (r, rs) = match code {
        Opcode::Add | Opcode::Sub | Opcode::Mul if !is_null => {
            let (mag, s) = truncate(r.mag, r.scale, scale.min(r.scale));
            let mut r = Bc {
                mag,
                scale: s,
                neg: r.neg,
            };
            if r.is_zero() {
                r.neg = false;
            }
            strip_trailing(&mut r);
            let rs = r.scale;
            (r, rs)
        }
        _ => (r, rs),
    };
    match new_number(vm, r, rs) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn number_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    calc_method(vm, args, crate::opcode::Opcode::Add)
}
fn number_sub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    calc_method(vm, args, crate::opcode::Opcode::Sub)
}
fn number_mul(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    calc_method(vm, args, crate::opcode::Opcode::Mul)
}
fn number_div(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    calc_method(vm, args, crate::opcode::Opcode::Div)
}
fn number_mod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    calc_method(vm, args, crate::opcode::Opcode::Mod)
}
fn number_pow(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    calc_method(vm, args, crate::opcode::Opcode::Pow)
}

fn number_divmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((n, nfs)) = method_operand(vm, args, 0, 1, "num") else {
        return Zval::Null;
    };
    let Some((scale, is_null)) = method_scale(vm, args, 1, 2) else {
        return Zval::Null;
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    let scale = if is_null { afs_max(&this, nfs) } else { scale };
    match bc_divmod(&a, &n, scale) {
        Some((mut q, mut r)) => {
            strip_trailing(&mut q);
            strip_trailing(&mut r);
            let Some(qv) = new_number(vm, q, 0) else {
                return Zval::Null;
            };
            let Some(rv) = new_number(vm, r, scale) else {
                return Zval::Null;
            };
            let mut arr = ZArray::new();
            arr.set(Key::Int(0), qv);
            arr.set(Key::Int(1), rv);
            Zval::arr(arr)
        }
        None => {
            vm.throw_error("DivisionByZeroError", "Division by zero");
            Zval::Null
        }
    }
}

fn afs_max(this: &ZObj, nfs: usize) -> usize {
    number_scale(this).max(nfs)
}

fn number_powmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((e, _)) = method_operand(vm, args, 0, 1, "exponent") else {
        return Zval::Null;
    };
    let Some((m, _)) = method_operand(vm, args, 1, 2, "modulus") else {
        return Zval::Null;
    };
    let Some((scale, _is_null)) = method_scale(vm, args, 2, 3) else {
        return Zval::Null;
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    match bc_raisemod(&a, &e, &m, scale) {
        Ok(mut r) => {
            strip_trailing(&mut r);
            match new_number(vm, r, scale) {
                Some(v) => v,
                None => Zval::Null,
            }
        }
        Err(RaiseModStatus::BaseFrac) => {
            vm.value_error("Base number cannot have a fractional part");
            Zval::Null
        }
        Err(RaiseModStatus::ExpoFrac) => {
            vm.arg_value_error(1, "cannot have a fractional part");
            Zval::Null
        }
        Err(RaiseModStatus::ExpoNeg) => {
            vm.arg_value_error(1, "must be greater than or equal to 0");
            Zval::Null
        }
        Err(RaiseModStatus::ModFrac) => {
            vm.arg_value_error(2, "cannot have a fractional part");
            Zval::Null
        }
        Err(RaiseModStatus::ModZero) => {
            vm.throw_error("DivisionByZeroError", "Modulo by zero");
            Zval::Null
        }
    }
}

fn number_sqrt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((scale, is_null)) = method_scale(vm, args, 0, 1) else {
        return Zval::Null;
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    // auto scale: intern->scale + BC_MATH_NUMBER_EXPAND_SCALE
    let scale = if is_null {
        number_scale(&this) + EXPAND_SCALE
    } else {
        scale
    };
    match bc_sqrt(&a, scale) {
        Some(r) => {
            let (mag, s) = truncate(r.mag, r.scale, scale.min(r.scale));
            let mut r = Bc {
                mag,
                scale: s,
                neg: r.neg,
            };
            if r.is_zero() {
                r.neg = false;
            }
            strip_trailing(&mut r);
            let scale = if is_null {
                let diff = scale - r.scale;
                scale - diff.min(EXPAND_SCALE)
            } else {
                scale
            };
            match new_number(vm, r, scale) {
                Some(v) => v,
                None => Zval::Null,
            }
        }
        None => {
            vm.value_error("Base number must be greater than or equal to 0");
            Zval::Null
        }
    }
}

fn number_compare_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((n, _)) = method_operand(vm, args, 0, 1, "num") else {
        return Zval::Null;
    };
    let Some((scale, is_null)) = method_scale(vm, args, 1, 2) else {
        return Zval::Null;
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    let scale = if is_null { a.scale.max(n.scale) } else { scale };
    Zval::Long(a.cmp(&n, scale) as i64)
}

fn number_floor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    floor_ceil_method(vm, true)
}
fn number_ceil(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    floor_ceil_method(vm, false)
}
fn floor_ceil_method(vm: &mut Vm, is_floor: bool) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    let r = bc_floor_ceil(&a, is_floor);
    match new_number(vm, r, 0) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn number_round(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let precision = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        0
    };
    if !(i64::MIN + 1..=I32_MAX).contains(&precision) {
        vm.arg_value_error(1, "must be between -9223372036854775808 and 2147483647");
        return Zval::Null;
    }
    let mode = if has_arg(args, 1) {
        match arg(args, 1) {
            Zval::Obj(ref o) => super::enums::rounding_mode_value(o),
            _ => ROUND_HALF_UP,
        }
    } else {
        ROUND_HALF_UP
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let a = number_bc(&this);
    let (mut r, rs) = bc_round(&a, precision, mode);
    strip_trailing(&mut r);
    match new_number(vm, r, rs) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn number_tostring(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    Zval::Str(value_str(vm, &this))
}

fn number_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    a.set(Key::from("value"), Zval::Str(value_str(vm, &this)));
    Zval::arr(a)
}

fn number_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fail = |vm: &mut Vm| -> Zval {
        // zend_throw_exception_ex(NULL, ...): the base Exception class
        vm.throw_error(
            "Exception",
            "Invalid serialization data for BcMath\\Number object",
        );
        Zval::Null
    };
    let arr = match arg(args, 0) {
        Zval::Arr(a) => a,
        _ => return fail(vm),
    };
    let v = arr.query_str(b"value", Zval::deref);
    let Some(Zval::Str(s)) = v else {
        return fail(vm);
    };
    if s.as_bytes().is_empty() {
        return fail(vm);
    }
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let init = this
        .native(|d: &mut NumData| d.num.is_some())
        .unwrap_or(false);
    if init {
        vm.plain_error("Cannot modify readonly property BcMath\\Number::$value");
        return Zval::Null;
    }
    match str2num(s.as_bytes(), 0, true) {
        Some((n, fs)) => {
            if fs > I32_MAX as usize {
                return fail(vm);
            }
            this.native(|d: &mut NumData| {
                d.num = Some(n);
                d.scale = fs;
            });
            Zval::Null
        }
        None => fail(vm),
    }
}

fn number_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let init = this
        .native(|d: &mut NumData| d.num.is_some())
        .unwrap_or(false);
    if init {
        vm.plain_error("Cannot modify readonly property BcMath\\Number::$value");
        return Zval::Null;
    }
    let v = arg(args, 0).deref();
    let (n, fs) = match v {
        Zval::Long(l) => (Bc::from_long(l), 0),
        Zval::Str(s) => match str2num(s.as_bytes(), 0, true) {
            Some(x) => x,
            None => {
                vm.arg_value_error(1, "is not well-formed");
                return Zval::Null;
            }
        },
        Zval::Double(d) => {
            vm.deprecated(format!(
                "Implicit conversion from float {} to int loses precision",
                crate::vm::fmt::format_double_repr(d, -1)
            ));
            if vm.exception.is_some() {
                return Zval::Null;
            }
            (Bc::from_long(d as i64), 0)
        }
        _ => {
            vm.arg_type_error(
                1,
                &format!("must be of type string|int, {} given", v.value_name()),
            );
            return Zval::Null;
        }
    };
    this.native(|d: &mut NumData| {
        d.num = Some(n);
        d.scale = fs;
    });
    Zval::Null
}

pub static NUMBER: BuiltinClass = BuiltinClass {
    name: "bcmath\\number",
    methods: &[
        ("__construct", number_construct),
        ("add", number_add),
        ("sub", number_sub),
        ("mul", number_mul),
        ("div", number_div),
        ("mod", number_mod),
        ("divmod", number_divmod),
        ("powmod", number_powmod),
        ("pow", number_pow),
        ("sqrt", number_sqrt),
        ("floor", number_floor),
        ("ceil", number_ceil),
        ("round", number_round),
        ("compare", number_compare_method),
        ("__tostring", number_tostring),
        ("__serialize", number_serialize),
        ("__unserialize", number_unserialize),
    ],
    create: Some(number_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("bcmath", bcadd(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcsub(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcmul(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcdiv(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcmod(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcdivmod(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> array),
    php_function!("bcmath", bcpowmod(
        php_param!(num: string),
        php_param!(exponent: string),
        php_param!(modulus: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcpow(
        php_param!(num: string),
        php_param!(exponent: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bcsqrt(
        php_param!(num: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> string),
    php_function!("bcmath", bccomp(
        php_param!(num1: string),
        php_param!(num2: string),
        php_param!(scale: (null|int) = php_default!(null))
    ) -> int),
    php_function!("bcmath", bcscale(php_param!(scale: (null|int) = php_default!(null))) -> int),
    php_function!("bcmath", bcfloor(php_param!(num: string)) -> string),
    php_function!("bcmath", bcceil(php_param!(num: string)) -> string),
    php_function!("bcmath", bcround(
        php_param!(num: string),
        php_param!(precision: int = php_default!(0)),
        php_param!(mode: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"RoundingMode"))] }] = ("RoundingMode::HalfAwayFromZero", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"RoundingMode"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"RoundingMode"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"HalfAwayFromZero")))) }))
    ) -> string),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(NumData, NumData { num: _, scale: _ });
