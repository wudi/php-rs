//! Rounding and correctly rounded decimal arithmetic.
//!
//! Results follow the General Decimal Arithmetic rules for the preferred
//! exponent and for remainders whose integer quotient exceeds the precision.

use std::cmp::Ordering;

use num_bigint::BigInt;
use num_integer::Integer;

use super::DecError;
use super::parse::format_sci;
use super::repr::*;

fn should_round_up(
    round: Round,
    negative: bool,
    odd: bool,
    first_dropped: u8,
    rest_nonzero: bool,
) -> bool {
    if first_dropped == 0 && !rest_nonzero {
        return false;
    }
    let tie = first_dropped == 5 && !rest_nonzero;
    let above = first_dropped > 5 || (first_dropped == 5 && rest_nonzero);
    match round {
        Round::Down | Round::Truncate => false,
        Round::Up => true,
        Round::Ceiling => !negative,
        Round::Floor => negative,
        Round::HalfUp => above || tie,
        Round::HalfDown => above,
        Round::HalfEven => above || (tie && odd),
        Round::HalfOdd => above || (tie && !odd),
    }
}

fn check_exp(exp: i64) -> Result<i64, DecError> {
    if exp.unsigned_abs() > MAX_ABS_EXP as u64 {
        Err(DecError::Format)
    } else {
        Ok(exp)
    }
}

/// Round a non-negative magnitude down by `drop` digits. `sticky` marks a
/// nonzero remainder below the lowest digit.
fn round_magnitude(
    mag: &Coeff,
    drop: u32,
    sticky: bool,
    round: Round,
    negative: bool,
) -> (Coeff, bool) {
    let (kept, lead, rest) = mag.split_digits(drop);
    let rest = rest || sticky;
    let inexact = lead != 0 || rest;
    if inexact && should_round_up(round, negative, kept.is_odd(), lead, rest) {
        (kept.add(&Coeff::one()), true)
    } else {
        (kept, inexact)
    }
}

fn round_drop(coeff: &Coeff, exp: i64, drop: i64, round: Round) -> Result<Dec, DecError> {
    if drop <= 0 {
        return Ok(Dec::finite(coeff.clone(), exp));
    }
    let new_exp = check_exp(exp.checked_add(drop).ok_or(DecError::Format)?)?;
    let negative = coeff.is_negative();
    let digits = coeff.digit_count() as i64;
    let kept = if drop > digits {
        // Every digit is dropped below the leading dropped digit.
        if should_round_up(round, negative, false, 0, true) {
            Coeff::one()
        } else {
            Coeff::zero()
        }
    } else {
        round_magnitude(&coeff.abs(), drop as u32, false, round, negative).0
    };
    Ok(Dec::signed(kept.with_sign(negative), new_exp, negative))
}

/// Round a non-negative magnitude to `prec` digits. Returns the result and
/// whether rounding discarded anything.
pub(super) fn fit(
    mag: Coeff,
    exp: i64,
    sticky: bool,
    negative: bool,
    prec: i64,
) -> Result<(Dec, bool), DecError> {
    let digits = mag.digit_count() as i64;
    if digits <= prec {
        if sticky {
            return Err(DecError::Prec);
        }
        return Ok((Dec::signed(mag.with_sign(negative), exp, negative), false));
    }
    if prec > WORK_PREC_CAP {
        return Err(DecError::Prec);
    }
    let drop = digits - prec;
    let (mut kept, inexact) = round_magnitude(&mag, drop as u32, sticky, Round::HalfEven, negative);
    let mut exp = exp + drop;
    if kept.digit_count() as i64 > prec {
        // Rounding carried into a new leading digit.
        kept = kept.split_digits(1).0;
        exp += 1;
    }
    Ok((
        Dec::signed(kept.with_sign(negative), check_exp(exp)?, negative),
        inexact,
    ))
}

pub fn round_to_prec(d: &Dec, prec: i64, round: Round) -> Result<Dec, DecError> {
    let prec = work_prec(prec)?;
    let Some((coeff, exp, _)) = d.finite_parts() else {
        return Ok(d.clone());
    };
    let digits = coeff.digit_count() as i64;
    if digits <= prec {
        return Ok(d.clone());
    }
    if prec > WORK_PREC_CAP {
        return Err(DecError::Prec);
    }
    let rounded = round_drop(coeff, exp, digits - prec, round)?;
    if rounded.digits() > prec {
        return rescale(&rounded, rounded.exp() + 1, round);
    }
    Ok(rounded)
}

/// Round to `prec` digits and drop trailing zeros.
pub fn reduce(d: &Dec, prec: i64) -> Result<Dec, DecError> {
    Ok(round_to_prec(d, prec, Round::HalfEven)?.trim())
}

pub fn rescale(d: &Dec, new_exp: i64, round: Round) -> Result<Dec, DecError> {
    check_exp(new_exp)?;
    let Some((coeff, exp, neg_zero)) = d.finite_parts() else {
        return Ok(d.clone());
    };
    if coeff.is_zero() {
        return Ok(Dec::zero(neg_zero, new_exp));
    }
    if new_exp == exp {
        return Ok(d.clone());
    }
    if new_exp < exp {
        let shift = exp - new_exp;
        if shift > MAX_SHIFT {
            return Err(DecError::Format);
        }
        return Ok(Dec::finite(coeff.mul_pow10(shift as u32)?, new_exp));
    }
    round_drop(coeff, exp, new_exp - exp, round)
}

/// Move an exact result toward `ideal` as far as `prec` allows.
pub(super) fn toward_ideal(d: Dec, ideal: i64, prec: i64) -> Result<Dec, DecError> {
    let exp = d.exp();
    if exp < ideal {
        return Ok(d.reduce_toward(ideal));
    }
    if exp > ideal && !d.is_zero() {
        let room = prec.min(WORK_PREC_CAP) - d.digits();
        let pad = (exp - ideal).min(room);
        if pad > 0 {
            return rescale(&d, exp - pad, Round::HalfEven);
        }
    }
    Ok(d)
}

fn special_add(a: &Dec, b: &Dec) -> Option<Dec> {
    match (a, b) {
        (Dec::Nan, _) | (_, Dec::Nan) => Some(Dec::Nan),
        (Dec::Inf { neg: x }, Dec::Inf { neg: y }) => {
            Some(if x == y { Dec::inf(*x) } else { Dec::Nan })
        }
        (Dec::Inf { neg }, _) | (_, Dec::Inf { neg }) => Some(Dec::inf(*neg)),
        _ => None,
    }
}

fn special_mul(a: &Dec, b: &Dec) -> Option<Dec> {
    match (a, b) {
        (Dec::Nan, _) | (_, Dec::Nan) => Some(Dec::Nan),
        (Dec::Inf { neg: x }, Dec::Inf { neg: y }) => Some(Dec::inf(x != y)),
        (Dec::Inf { neg }, other) | (other, Dec::Inf { neg }) => Some(if other.is_zero() {
            Dec::Nan
        } else {
            Dec::inf(*neg != other.is_neg())
        }),
        _ => None,
    }
}

/// Coefficients of two finite values at their smaller exponent.
fn aligned(a: &Dec, b: &Dec) -> Result<(Coeff, Coeff, i64), DecError> {
    let (ca, ea, _) = a.finite_parts().ok_or(DecError::Parse)?;
    let (cb, eb, _) = b.finite_parts().ok_or(DecError::Parse)?;
    let exp = ea.min(eb);
    if (ea - eb).abs() > MAX_SHIFT {
        return Err(DecError::Prec);
    }
    Ok((
        ca.mul_pow10((ea - exp) as u32)?,
        cb.mul_pow10((eb - exp) as u32)?,
        exp,
    ))
}

pub fn exact_add(a: &Dec, b: &Dec) -> Result<Dec, DecError> {
    if let Some(s) = special_add(a, b) {
        return Ok(s);
    }
    let (aa, bb, exp) = aligned(a, b)?;
    Ok(Dec::finite(aa.add(&bb), exp))
}

pub fn exact_mul(a: &Dec, b: &Dec) -> Result<Dec, DecError> {
    if let Some(s) = special_mul(a, b) {
        return Ok(s);
    }
    let (ca, ea, _) = a.finite_parts().ok_or(DecError::Parse)?;
    let (cb, eb, _) = b.finite_parts().ok_or(DecError::Parse)?;
    let exp = check_exp(ea + eb)?;
    Ok(Dec::signed(ca.mul(cb), exp, a.is_neg() != b.is_neg()))
}

pub fn add(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    let prec = work_prec(prec)?;
    if let Some(s) = special_add(a, b) {
        return Ok(s);
    }
    let ideal = a.exp().min(b.exp());
    if a.is_zero() && b.is_zero() {
        return Ok(Dec::zero(a.is_neg() && b.is_neg(), ideal));
    }
    if a.is_zero() || b.is_zero() {
        let other = if a.is_zero() { b } else { a };
        let rounded = round_to_prec(other, prec, Round::HalfEven)?;
        return toward_ideal(rounded, ideal, prec);
    }
    if prec <= WORK_PREC_CAP {
        let (hi, lo) = if a.adjusted() >= b.adjusted() {
            (a, b)
        } else {
            (b, a)
        };
        // An addend far below the rounding position only acts as a sticky bit.
        let floor = (hi.adjusted() - prec - 3).min(hi.exp() - 2);
        if lo.adjusted() < floor {
            let sticky = Dec::finite(Coeff::one().with_sign(lo.is_neg()), floor - 1);
            let sum = exact_add(hi, &sticky)?;
            return round_to_prec(&sum, prec, Round::HalfEven);
        }
    }
    round_to_prec(&exact_add(a, b)?, prec, Round::HalfEven)
}

pub fn sub(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    add(a, &b.negate(), prec)
}

pub fn mul(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    let prod = exact_mul(a, b)?;
    round_to_prec(&prod, prec, Round::HalfEven)
}

/// `num * 10^scale / den` for positive magnitudes, producing digits in
/// chunks that stay inside `u128`.
fn scaled_div_small(num: u128, den: u128, mut scale: u32) -> Option<(u128, bool)> {
    let (mut q, mut r) = (num / den, num % den);
    // Digits that can be appended to any remainder without overflow.
    let room = 38u32.saturating_sub(den.ilog10() + 1).min(19);
    while scale > 0 {
        let k = scale.min(room.max(1));
        let p = ten_pow_i128(k)? as u128;
        let chunk = r.checked_mul(p)?;
        q = q.checked_mul(p)?.checked_add(chunk / den)?;
        r = chunk % den;
        scale -= k;
    }
    Some((q, r != 0))
}

fn scaled_div(num: &Coeff, den: &Coeff, scale: i64) -> Result<(Coeff, bool), DecError> {
    if scale < 0 {
        let (q, r) = num.div_rem(&den.mul_pow10(checked_u32(-scale)?)?);
        return Ok((q, !r.is_zero()));
    }
    let scale = checked_u32(scale)?;
    if let (Some(n), Some(d)) = (num.as_i128(), den.as_i128())
        && let Some((q, inexact)) = scaled_div_small(n as u128, d as u128, scale)
    {
        return Ok((Coeff::from_u128(q), inexact));
    }
    let (q, r) = num.mul_pow10(scale)?.div_rem(den);
    Ok((q, !r.is_zero()))
}

/// Exact quotient when the requested precision exceeds the working cap.
fn div_unbounded(num: &Coeff, den: &Coeff, ideal: i64, negative: bool) -> Result<Dec, DecError> {
    let (n, d) = (num.to_bigint(), den.to_bigint());
    let g = n.gcd(&d);
    let (mut n, mut d) = (n / &g, d / g);
    let twos = d.trailing_zeros().unwrap_or(0);
    d >>= twos;
    let mut fives = 0u64;
    for (factor, count) in [(BigInt::from(3125), 5u64), (BigInt::from(5), 1)] {
        loop {
            let (q, r) = d.div_rem(&factor);
            if !num_traits::Zero::is_zero(&r) {
                break;
            }
            d = q;
            fives += count;
        }
    }
    if !num_traits::One::is_one(&d) {
        return Err(DecError::Prec);
    }
    let scale = twos.max(fives);
    if scale > WORK_PREC_CAP as u64 {
        return Err(DecError::Prec);
    }
    n <<= scale - twos;
    n *= BigInt::from(5).pow((scale - fives) as u32);
    let coeff = Coeff::from_bigint(n);
    if coeff.digit_count() as i64 > WORK_PREC_CAP {
        return Err(DecError::Prec);
    }
    Ok(Dec::finite(
        coeff.with_sign(negative),
        check_exp(ideal - scale as i64)?,
    ))
}

/// Divide positive magnitudes whose quotient has exponent `ideal`.
pub(super) fn div_magnitudes(
    num: &Coeff,
    den: &Coeff,
    ideal: i64,
    negative: bool,
    prec: i64,
) -> Result<Dec, DecError> {
    if prec > WORK_PREC_CAP {
        return div_unbounded(num, den, ideal, negative);
    }
    // The scaled quotient has `prec + 1` or `prec + 2` digits.
    let scale = prec + 1 + den.digit_count() as i64 - num.digit_count() as i64;
    let (q, inexact) = scaled_div(num, den, scale)?;
    let (result, rounded) = fit(q, ideal - scale, inexact, negative, prec)?;
    if rounded {
        return Ok(result);
    }
    toward_ideal(result, ideal, prec)
}

pub fn div(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    if b.is_zero() {
        return Err(DecError::DivZero);
    }
    let negative = a.is_neg() != b.is_neg();
    let (ca, ea, cb, eb) = match (a, b) {
        (Dec::Nan, _) | (_, Dec::Nan) | (Dec::Inf { .. }, Dec::Inf { .. }) => {
            return Ok(Dec::Nan);
        }
        (Dec::Inf { .. }, _) => return Ok(Dec::inf(negative)),
        (_, Dec::Inf { .. }) => return Ok(Dec::zero(negative, 0)),
        (
            Dec::Finite {
                coeff: ca, exp: ea, ..
            },
            Dec::Finite {
                coeff: cb, exp: eb, ..
            },
        ) => (ca, *ea, cb, *eb),
    };
    let prec = work_prec(prec)?;
    let ideal = ea - eb;
    if ca.is_zero() {
        return Ok(Dec::zero(negative, check_exp(ideal)?));
    }
    div_magnitudes(&ca.abs(), &cb.abs(), ideal, negative, prec)
}

/// Exact remainder `a - trunc(a / b) * b` of two finite values.
pub fn exact_rem(a: &Dec, b: &Dec) -> Result<Dec, DecError> {
    let (aa, bb, exp) = aligned(a, b)?;
    Ok(Dec::signed(aa.div_rem(&bb).1, exp, a.is_neg()))
}

pub fn rem(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    if b.is_zero() {
        return Err(DecError::DivZero);
    }
    remainder(a, b, prec)
}

fn remainder(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    if a.is_special() || b.is_nan() || b.is_zero() {
        return Ok(Dec::Nan);
    }
    let prec = work_prec(prec)?;
    if b.is_inf() {
        return round_to_prec(a, prec, Round::HalfEven);
    }
    let ideal = a.exp().min(b.exp());
    if a.is_zero() {
        return Ok(Dec::zero(a.is_neg(), ideal));
    }
    let gap = a.adjusted() - b.adjusted();
    if gap > prec {
        return Ok(Dec::Nan);
    }
    if gap < 0 {
        let rounded = round_to_prec(a, prec, Round::HalfEven)?;
        return toward_ideal(rounded, ideal, prec);
    }
    let (aa, bb, exp) = aligned(a, b)?;
    let (q, r) = aa.div_rem(&bb);
    // The integer quotient must fit in `prec` digits.
    if !q.is_zero() && q.digit_count() as i64 > prec {
        return Ok(Dec::Nan);
    }
    round_to_prec(&Dec::signed(r, exp, a.is_neg()), prec, Round::HalfEven)
}

pub fn modulo(a: &Dec, b: &Dec, prec: i64) -> Result<Dec, DecError> {
    if b.is_zero() {
        return Err(DecError::DivZero);
    }
    if a.is_special() || b.is_special() {
        return Ok(Dec::Nan);
    }
    remainder(&trunc_int(a), &trunc_int(b), prec)
}

/// Integer part of a finite coefficient with a negative exponent, and
/// whether a fraction was discarded.
fn split_fraction(coeff: &Coeff, exp: i64) -> (Coeff, bool) {
    let drop = -exp;
    if drop > coeff.digit_count() as i64 {
        return (Coeff::zero(), !coeff.is_zero());
    }
    let (q, lead, rest) = coeff.abs().split_digits(drop as u32);
    (q.with_sign(coeff.is_negative()), lead != 0 || rest)
}

pub fn trunc_int(d: &Dec) -> Dec {
    match d.finite_parts() {
        Some((coeff, exp, _)) if exp < 0 => {
            Dec::signed(split_fraction(coeff, exp).0, 0, d.is_neg())
        }
        _ => d.clone(),
    }
}

fn round_integral(d: &Dec, away_when_negative: bool) -> Dec {
    match d.finite_parts() {
        Some((coeff, exp, _)) if exp < 0 => {
            let negative = d.is_neg();
            let (mut q, fraction) = split_fraction(coeff, exp);
            if fraction && negative == away_when_negative {
                q = q.add(&Coeff::one().with_sign(negative));
            }
            Dec::signed(q, 0, negative)
        }
        _ => d.clone(),
    }
}

pub fn floor(d: &Dec) -> Dec {
    round_integral(d, true)
}

pub fn ceil(d: &Dec) -> Dec {
    round_integral(d, false)
}

pub fn eq_numeric(a: &Dec, b: &Dec) -> bool {
    cmp(a, b) == Some(0)
}

/// Compare the magnitudes of two nonzero finite values.
fn cmp_magnitude(ca: &Coeff, ea: i64, cb: &Coeff, eb: i64) -> Ordering {
    if ea == eb {
        return ca.cmp_abs(cb);
    }
    let (da, db) = (ca.digit_count() as i64, cb.digit_count() as i64);
    let order = (ea + da).cmp(&(eb + db));
    if order != Ordering::Equal {
        return order;
    }
    let scaled = |c: &Coeff, by: i64| c.mul_pow10(by as u32).unwrap_or_else(|_| c.clone());
    if da < db {
        scaled(ca, db - da).cmp_abs(cb)
    } else {
        ca.cmp_abs(&scaled(cb, da - db))
    }
}

fn cmp_finite(a: &Dec, b: &Dec) -> i32 {
    let (Some((ca, ea, _)), Some((cb, eb, _))) = (a.finite_parts(), b.finite_parts()) else {
        return 0;
    };
    let sign = |c: &Coeff| {
        if c.is_zero() {
            0
        } else if c.is_negative() {
            -1
        } else {
            1
        }
    };
    let (sa, sb) = (sign(ca), sign(cb));
    if sa != sb || sa == 0 {
        return sa.cmp(&sb) as i32;
    }
    sa * cmp_magnitude(ca, ea, cb, eb) as i32
}

pub fn cmp(a: &Dec, b: &Dec) -> Option<i32> {
    match (a, b) {
        (Dec::Nan, _) | (_, Dec::Nan) => None,
        (Dec::Inf { neg: x }, Dec::Inf { neg: y }) => Some(y.cmp(x) as i32),
        (Dec::Inf { neg }, _) => Some(if *neg { -1 } else { 1 }),
        (_, Dec::Inf { neg }) => Some(if *neg { 1 } else { -1 }),
        _ => Some(cmp_finite(a, b)),
    }
}

pub fn is_integer(d: &Dec) -> bool {
    match d.finite_parts() {
        Some((coeff, exp, _)) => exp >= 0 || coeff.is_zero() || !split_fraction(coeff, exp).1,
        None => false,
    }
}

pub fn is_odd(d: &Dec) -> bool {
    match d.finite_parts() {
        Some((coeff, 0, _)) => coeff.is_odd(),
        Some((coeff, exp, _)) if exp < 0 && !coeff.is_zero() => {
            let (q, fraction) = split_fraction(coeff, exp);
            !fraction && q.is_odd()
        }
        _ => false,
    }
}

pub fn is_even(d: &Dec) -> bool {
    is_integer(d) && !is_odd(d)
}

pub fn shift(d: &Dec, places: i64) -> Result<Dec, DecError> {
    match d.finite_parts() {
        None => Ok(d.clone()),
        Some((coeff, exp, neg_zero)) => Ok(Dec::Finite {
            coeff: coeff.clone(),
            exp: check_exp(exp.checked_add(places).ok_or(DecError::Format)?)?,
            neg_zero,
        }),
    }
}

pub fn to_i64(d: &Dec) -> Result<i64, DecError> {
    let Some((coeff, exp, _)) = d.finite_parts() else {
        return Err(DecError::SpecialToInt);
    };
    if coeff.is_zero() {
        return Ok(0);
    }
    if d.adjusted() > 18 {
        return Err(DecError::Overflow);
    }
    let int = if exp < 0 {
        split_fraction(coeff, exp).0
    } else {
        coeff.mul_pow10(exp as u32)?
    };
    int.to_i64().ok_or(DecError::Overflow)
}

pub fn to_f64(d: &Dec) -> Result<f64, DecError> {
    match d {
        Dec::Nan => Ok(f64::NAN),
        Dec::Inf { neg } => Ok(if *neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }),
        Dec::Finite { coeff, exp, .. } => {
            if coeff.is_zero() {
                return Ok(if d.is_neg() { -0.0 } else { 0.0 });
            }
            // Both factors are exact, so one operation rounds correctly.
            if let Some(c) = coeff.as_i128()
                && c.unsigned_abs() <= 1 << 53
                && (-22..=22).contains(exp)
            {
                let p = ten_pow_i128(exp.unsigned_abs() as u32).unwrap_or(1) as f64;
                return Ok(if *exp < 0 { c as f64 / p } else { c as f64 * p });
            }
            let s = format_sci(d)?;
            let text = std::str::from_utf8(&s).map_err(|_| DecError::Overflow)?;
            let v: f64 = text.parse().map_err(|_| DecError::Overflow)?;
            if v.is_infinite() {
                return Err(DecError::Overflow);
            }
            if v == 0.0 {
                return Err(DecError::Underflow);
            }
            Ok(v)
        }
    }
}
