//! Square root, logarithms, exponential and power.
//!
//! Logarithms and exponentials run in fixed-point integer arithmetic with
//! guard digits, and retry with more digits when the result lies too close
//! to a rounding boundary. Precision above [`TRANS_PREC_CAP`] is refused.

use std::cell::RefCell;

use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{Signed, ToPrimitive, Zero};

use super::DecError;
use super::arith::*;
use super::repr::*;

pub fn sqrt(d: &Dec, prec: i64) -> Result<Dec, DecError> {
    if d.is_nan() || d.is_neg() {
        return Ok(Dec::Nan);
    }
    let Some((coeff, exp, _)) = d.finite_parts() else {
        return Ok(d.clone());
    };
    let ideal = exp.div_euclid(2);
    if coeff.is_zero() {
        return Ok(Dec::zero(false, ideal));
    }
    let prec = check_trans_prec(prec)?;
    let digits = coeff.digit_count() as i64;
    // Scale so the integer root has at least `prec + 1` digits.
    let mut scale = (2 * (prec + 1) - digits).max(0);
    if (exp - scale) % 2 != 0 {
        scale += 1;
    }
    let radicand = coeff.mul_pow10(scale as u32)?.to_bigint();
    let root = radicand.sqrt();
    let inexact = &root * &root != radicand;
    let (result, rounded) = fit(
        Coeff::from_bigint(root),
        (exp - scale) / 2,
        inexact,
        false,
        prec,
    )?;
    if rounded {
        return Ok(result);
    }
    toward_ideal(result, ideal, prec)
}

/// Fixed-point scale: values are integers in units of `10^-digits`.
struct Fixed {
    digits: i64,
    one: BigInt,
}

impl Fixed {
    fn new(digits: i64) -> Self {
        Self {
            digits,
            one: ten_pow_bigint(digits as u32),
        }
    }

    fn mul(&self, a: &BigInt, b: &BigInt) -> BigInt {
        a * b / &self.one
    }

    fn div(&self, a: &BigInt, b: &BigInt) -> BigInt {
        a * &self.one / b
    }

    /// `coeff * 10^exp` in this scale.
    fn load(&self, coeff: &Coeff, exp: i64) -> BigInt {
        let shift = exp + self.digits;
        let c = coeff.to_bigint();
        if shift >= 0 {
            c * ten_pow_bigint(shift as u32)
        } else if -shift > coeff.digit_count() as i64 {
            BigInt::zero()
        } else {
            c / ten_pow_bigint(-shift as u32)
        }
    }

    /// `2 * atanh(z)` for `|z| <= 1/3`.
    fn double_atanh(&self, z: &BigInt) -> BigInt {
        let z2 = self.mul(z, z);
        let mut term = z.clone();
        let mut sum = z.clone();
        let mut n = 1u64;
        loop {
            n += 2;
            term = self.mul(&term, &z2);
            if term.is_zero() {
                return sum << 1;
            }
            sum += &term / n;
        }
    }

    /// `2 * atanh(1 / k)`.
    fn atanh_inv(&self, k: u32) -> BigInt {
        let mut term = &self.one / k;
        let mut sum = term.clone();
        let mut n = 1u64;
        loop {
            n += 2;
            term /= k * k;
            if term.is_zero() {
                return sum << 1;
            }
            sum += &term / n;
        }
    }

    /// `(ln 2, ln 10)`.
    fn constants(&self) -> (BigInt, BigInt) {
        thread_local! {
            static CACHE: RefCell<Option<(i64, BigInt, BigInt)>> = const { RefCell::new(None) };
        }
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some((digits, ln2, ln10)) = cache.as_ref()
                && *digits >= self.digits
            {
                let p = ten_pow_bigint((digits - self.digits) as u32);
                return (ln2 / &p, ln10 / p);
            }
            // a, b and c are ln(16/15), ln(25/24) and ln(81/80).
            let a = self.atanh_inv(31);
            let b = self.atanh_inv(49);
            let c = self.atanh_inv(161);
            let ln2: BigInt = &a * 7u32 + &b * 5u32 + &c * 3u32;
            let ln10: BigInt = a * 23u32 + b * 17u32 + c * 10u32;
            *cache = Some((self.digits, ln2.clone(), ln10.clone()));
            (ln2, ln10)
        })
    }

    /// Natural logarithm of `x` for `x` in `[0.5, 10]`.
    fn ln_near(&self, x: &BigInt) -> BigInt {
        let mut m = x.clone();
        let mut k = 0i32;
        let limit = &self.one * 3 / 2;
        while m > limit {
            m >>= 1;
            k += 1;
        }
        let z = self.div(&(&m - &self.one), &(&m + &self.one));
        let mut result = self.double_atanh(&z);
        if k > 0 {
            result += self.constants().0 * k;
        }
        result
    }

    /// Natural logarithm of the positive value `coeff * 10^exp`.
    fn ln(&self, coeff: &Coeff, exp: i64) -> BigInt {
        let (mant, e) = mantissa(coeff, exp);
        let mut result = self.ln_near(&self.load(coeff, mant));
        if e != 0 {
            result += self.constants().1 * e;
        }
        result
    }

    /// Exponential of `|x| <= 2.4`.
    fn exp_near(&self, x: &BigInt) -> BigInt {
        // Halve the argument so the Taylor series converges quickly.
        let halvings = ((self.digits as f64).sqrt() as u32 / 2).clamp(4, 40);
        let y = x.abs() >> halvings;
        let mut term = self.one.clone();
        let mut sum = self.one.clone();
        let mut n = 0u64;
        loop {
            n += 1;
            term = self.mul(&term, &y) / n;
            if term.is_zero() {
                break;
            }
            sum += &term;
        }
        for _ in 0..halvings {
            sum = self.mul(&sum, &sum);
        }
        if x.is_negative() {
            self.div(&self.one, &sum)
        } else {
            sum
        }
    }

    /// `exp(x)` as a fixed-point mantissa and a power of ten.
    fn exp(&self, x: &BigInt) -> (BigInt, i64) {
        let ln10 = self.constants().1;
        let (k, r) = x.div_mod_floor(&ln10);
        (self.exp_near(&r), k.to_i64().unwrap_or(0))
    }
}

/// Split a positive value into a mantissa in `[0.5, 5)` times `10^e`.
/// Returns the exponent to apply to `coeff` and `e`.
fn mantissa(coeff: &Coeff, exp: i64) -> (i64, i64) {
    let digits = coeff.digit_count() as i64;
    let mut e = exp + digits - 1;
    let lead = coeff.split_digits((digits - 1) as u32).0;
    if lead.to_i64().unwrap_or(1) >= 5 {
        e += 1;
    }
    (exp - e, e)
}

fn int_digits(n: i64) -> i64 {
    n.unsigned_abs()
        .checked_ilog10()
        .map_or(1, |d| i64::from(d) + 1)
}

/// Round a fixed-point approximation, or `None` when the accumulated error
/// could change the rounded result.
fn settle(value: BigInt, exp: i64, error_digits: u32, prec: i64) -> Result<Option<Dec>, DecError> {
    let negative = value.is_negative();
    let mag = value.abs();
    let error = ten_pow_bigint(error_digits);
    if mag <= error {
        return Ok(None);
    }
    let round = |m: BigInt| fit(Coeff::from_bigint(m), exp, true, negative, prec);
    let low = round(&mag - &error)?.0;
    let high = round(mag + error)?.0;
    Ok((low == high).then_some(low))
}

/// Evaluate `f` with growing guard digits until the rounding is certain.
fn correctly_rounded(
    prec: i64,
    extra: i64,
    f: impl Fn(&Fixed) -> (BigInt, i64),
) -> Result<Dec, DecError> {
    let mut guard = TRANS_GUARD;
    loop {
        let fixed = Fixed::new(prec + extra + guard);
        let (value, e) = f(&fixed);
        let exp = e - fixed.digits;
        if let Some(result) = settle(value.clone(), exp, 6, prec)? {
            return Ok(result);
        }
        if guard > 8 * TRANS_GUARD {
            let negative = value.is_negative();
            return Ok(fit(Coeff::from_bigint(value.abs()), exp, true, negative, prec)?.0);
        }
        guard *= 2;
    }
}

/// Extra digits lost when `x` is close to one.
fn closeness(coeff: &Coeff, exp: i64) -> i64 {
    let (mant, e) = mantissa(coeff, exp);
    if e != 0 {
        return 0;
    }
    let digits = coeff.digit_count() as i64;
    let probe = Fixed::new(digits.min(2 * TRANS_PREC_CAP) + 2);
    let diff = (probe.load(coeff, mant) - &probe.one).abs();
    probe.digits - Coeff::from_bigint(diff).digit_count() as i64 + 1
}

fn special_log(d: &Dec) -> Option<Dec> {
    if d.is_nan() || (d.is_neg() && !d.is_zero()) {
        Some(Dec::Nan)
    } else if d.is_zero() {
        Some(Dec::inf(true))
    } else if d.is_inf() {
        Some(Dec::inf(false))
    } else {
        None
    }
}

fn log_extra(coeff: &Coeff, exp: i64) -> i64 {
    closeness(coeff, exp).max(0) + int_digits(exp + coeff.digit_count() as i64)
}

pub fn ln(d: &Dec, prec: i64) -> Result<Dec, DecError> {
    if let Some(s) = special_log(d) {
        return Ok(s);
    }
    if eq_numeric(d, &Dec::one()) {
        return Ok(Dec::zero(false, 0));
    }
    let prec = check_trans_prec(prec)?;
    let (coeff, exp, _) = d.finite_parts().ok_or(DecError::Parse)?;
    correctly_rounded(prec, log_extra(coeff, exp), |f| (f.ln(coeff, exp), 0))
}

pub fn log10(d: &Dec, prec: i64) -> Result<Dec, DecError> {
    if let Some(s) = special_log(d) {
        return Ok(s);
    }
    let (coeff, exp, _) = d.finite_parts().ok_or(DecError::Parse)?;
    let (stripped, removed) = coeff.clone().strip_zeros(i64::MAX);
    if stripped == Coeff::one() {
        return round_to_prec(&Dec::from_i64(exp + removed), prec, Round::HalfEven);
    }
    let prec = check_trans_prec(prec)?;
    correctly_rounded(prec, log_extra(coeff, exp), |f| {
        (f.div(&f.ln(coeff, exp), &f.constants().1), 0)
    })
}

/// Result for a magnitude outside the supported exponent range.
fn out_of_range(negative: bool, overflow: bool) -> Dec {
    if overflow {
        Dec::inf(negative)
    } else {
        Dec::zero(negative, 0)
    }
}

/// One padded to the full precision, the result of an inexact value that
/// rounds to one.
fn full_one(prec: i64) -> Result<Dec, DecError> {
    Ok(Dec::finite(
        Coeff::one().mul_pow10(prec as u32 - 1)?,
        1 - prec,
    ))
}

fn check_range(result: Dec) -> Dec {
    if result.adjusted().abs() >= MAX_ABS_EXP {
        out_of_range(result.is_neg(), result.adjusted() > 0)
    } else {
        result
    }
}

/// `fit` rejects exponents beyond the limit, so map them first.
fn bounded(result: Result<Dec, DecError>, negative: bool, overflow: bool) -> Result<Dec, DecError> {
    match result {
        Err(DecError::Format) => Ok(out_of_range(negative, overflow)),
        other => other.map(check_range),
    }
}

pub fn exp(d: &Dec, prec: i64) -> Result<Dec, DecError> {
    let Some((coeff, exp, _)) = d.finite_parts() else {
        return Ok(match d {
            Dec::Inf { neg: true } => Dec::zero(false, 0),
            other => other.clone(),
        });
    };
    if coeff.is_zero() {
        return Ok(Dec::one());
    }
    let prec = check_trans_prec(prec)?;
    let adjusted = d.adjusted();
    if adjusted > 10 {
        return Ok(out_of_range(false, !d.is_neg()));
    }
    if adjusted < -prec - 2 {
        return full_one(prec);
    }
    let result = correctly_rounded(prec, adjusted.max(0) + 1, |f| f.exp(&f.load(coeff, exp)));
    bounded(result, false, !d.is_neg())
}

/// Approximate base-10 logarithm of a positive magnitude.
fn approx_log10(coeff: &Coeff, exp: i64) -> f64 {
    let digits = coeff.digit_count() as i64;
    let drop = (digits - 17).max(0);
    let lead = coeff.split_digits(drop as u32).0.to_i64().unwrap_or(1);
    (lead as f64).log10() + (exp + drop) as f64
}

/// Largest exact power computed before falling back to guarded precision.
const EXACT_POW_DIGITS: f64 = 4000.0;

fn exact_pow(coeff: &Coeff, n: u64) -> Coeff {
    Coeff::from_bigint(coeff.to_bigint().pow(n as u32))
}

/// `coeff^n` truncated to about `work` digits, with its exponent shift.
fn guarded_pow(coeff: &Coeff, mut n: u64, work: i64) -> (Coeff, i64) {
    let cut = |c: Coeff, e: i64| {
        let drop = c.digit_count() as i64 - work;
        if drop > 0 {
            (c.split_digits(drop as u32).0, e + drop)
        } else {
            (c, e)
        }
    };
    let (mut base, mut base_exp) = cut(coeff.clone(), 0);
    let (mut acc, mut acc_exp) = (Coeff::one(), 0);
    while n > 0 {
        if n & 1 == 1 {
            (acc, acc_exp) = cut(acc.mul(&base), acc_exp + base_exp);
        }
        n >>= 1;
        if n > 0 {
            (base, base_exp) = cut(base.mul(&base), base_exp * 2);
        }
    }
    (acc, acc_exp)
}

fn pow_int(coeff: &Coeff, exp: i64, n: i64, negative: bool, prec: i64) -> Result<Dec, DecError> {
    let m = n.unsigned_abs();
    let magnitude = approx_log10(coeff, exp) * n as f64;
    if magnitude.abs() >= MAX_ABS_EXP as f64 + 1.0 {
        return Ok(out_of_range(negative, magnitude > 0.0));
    }
    let (stripped, removed) = coeff.clone().strip_zeros(i64::MAX);
    let exact_digits = approx_log10(&stripped, 0) * m as f64 + 1.0;
    let budget = if prec > WORK_PREC_CAP {
        WORK_PREC_CAP as f64
    } else {
        EXACT_POW_DIGITS.max(2.0 * prec as f64)
    };
    let base_exp = i128::from(exp) * i128::from(m);

    if exact_digits <= budget {
        let power = if stripped == Coeff::one() {
            Coeff::one()
        } else {
            exact_pow(&stripped, m)
        };
        let power_exp = base_exp + i128::from(removed) * i128::from(m);
        if n < 0 {
            let ideal = i64::try_from(-power_exp).map_err(|_| DecError::Format)?;
            return div_magnitudes(&Coeff::one(), &power, ideal, negative, prec);
        }
        let power_exp = i64::try_from(power_exp).map_err(|_| DecError::Format)?;
        let (result, rounded) = fit(power, power_exp, false, negative, prec)?;
        if rounded {
            return Ok(result);
        }
        // Padding is bounded by `prec`, so a saturated ideal is harmless.
        let ideal = i64::try_from(base_exp).unwrap_or(i64::MIN / 2);
        return toward_ideal(result, ideal, prec);
    }
    if prec > WORK_PREC_CAP {
        return Err(DecError::Prec);
    }
    let mut work = prec + TRANS_GUARD + int_digits(n);
    loop {
        let (power, shift) = guarded_pow(&stripped, m, work);
        let power_exp = i64::try_from(base_exp + i128::from(removed) * i128::from(m))
            .map_err(|_| DecError::Format)?
            + shift;
        let (value, value_exp) = if n < 0 {
            let scale = work + power.digit_count() as i64;
            let q = ten_pow_bigint(scale as u32) / power.to_bigint();
            (q, -power_exp - scale)
        } else {
            (power.to_bigint(), power_exp)
        };
        let value = if negative { -value } else { value };
        if let Some(result) = settle(value.clone(), value_exp, 6, prec)? {
            return Ok(result);
        }
        if work > prec + 200 {
            return Ok(fit(
                Coeff::from_bigint(value.abs()),
                value_exp,
                true,
                negative,
                prec,
            )?
            .0);
        }
        work += 2 * TRANS_GUARD;
    }
}

/// General power `base^expn` through `exp(expn * ln(base))`.
fn pow_real(
    coeff: &Coeff,
    exp: i64,
    expn: &Dec,
    negative: bool,
    prec: i64,
) -> Result<Dec, DecError> {
    let (ec, ee, _) = expn.finite_parts().ok_or(DecError::Parse)?;
    let order = cmp(&Dec::finite(coeff.clone(), exp), &Dec::one()).unwrap_or(0);
    if order == 0 {
        return full_one(prec);
    }
    let grows = (order > 0) != ec.is_negative();
    // log10 of |expn * log10(base)|, computed without underflow.
    let near = closeness(coeff, exp);
    let log_size = if near > 3 {
        -(near as f64)
    } else {
        approx_log10(coeff, exp).abs().log10()
    };
    let size = approx_log10(&ec.abs(), ee) + log_size;
    if size > 9.5 {
        return Ok(out_of_range(negative, grows));
    }
    if size < (-prec - 4) as f64 {
        return full_one(prec);
    }
    // Digits of the product's integer part consume guard digits.
    let whole = size.max(0.0) as i64 + 3;
    let tiny = (-size).max(0.0) as i64 + 3;
    let extra = log_extra(coeff, exp) + whole + tiny;
    let result = correctly_rounded(prec, extra, |f| {
        let l = f.mul(&f.ln(coeff, exp), &f.load(ec, ee));
        let (v, e) = f.exp(&l);
        (if negative { -v } else { v }, e)
    });
    bounded(result, negative, grows)
}

pub fn pow(base: &Dec, expn: &Dec, prec: i64) -> Result<Dec, DecError> {
    if expn.is_zero() {
        return Ok(Dec::one());
    }
    if base.is_nan() || expn.is_nan() {
        return Ok(Dec::Nan);
    }
    let prec = work_prec(prec)?;
    let integer = is_integer(expn);
    let negative = base.is_neg() && is_odd(expn);
    let inverse = expn.is_neg();

    if expn.is_inf() {
        if base.is_neg() && !base.is_zero() {
            return Ok(Dec::Nan);
        }
        let order = cmp(base, &Dec::one()).unwrap_or(0);
        return Ok(match order {
            0 => full_one(check_trans_prec(prec)?)?,
            _ => out_of_range(false, (order > 0) != inverse),
        });
    }
    if !integer && base.is_neg() && !base.is_zero() {
        return Ok(Dec::Nan);
    }
    if base.is_zero() {
        return Ok(out_of_range(negative, inverse));
    }
    let Some((coeff, exp, _)) = base.finite_parts() else {
        return Ok(out_of_range(negative, !inverse));
    };
    let coeff = coeff.abs();
    if integer {
        match to_i64(expn) {
            Ok(n) if n.unsigned_abs() <= 1 << 40 => {
                let overflow = (approx_log10(&coeff, exp) > 0.0) != inverse;
                return bounded(pow_int(&coeff, exp, n, negative, prec), negative, overflow);
            }
            _ => {
                if eq_numeric(&base.abs(), &Dec::one()) {
                    let one = Dec::finite(Coeff::one().with_sign(negative), 0);
                    let ideal = if exp < 0 && !inverse { i64::MIN / 2 } else { 0 };
                    return toward_ideal(one, ideal, prec);
                }
            }
        }
    }
    pow_real(&coeff, exp, expn, negative, check_trans_prec(prec)?)
}
