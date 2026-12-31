//! Decimal representation, coefficient storage and rounding modes.

use std::cell::RefCell;

use num_bigint::{BigInt, BigUint};
use num_integer::Integer;
use num_traits::{Signed, ToPrimitive, Zero};

pub const DEFAULT_PREC: i64 = 34;
pub const MIN_PREC: i64 = 1;
pub const MAX_PREC: i64 = 999_999_999_999_999_999;
pub const WORK_PREC_CAP: i64 = 1_000_000;
pub const MAX_ABS_EXP: i64 = 1_000_000_000;
pub const MAX_FORMAT_BYTES: usize = 16 * 1024 * 1024;
/// Guard digits used by transcendental functions on top of the requested precision.
pub const TRANS_GUARD: i64 = 16;
/// Transcendental working precision is capped so a single call stays bounded.
pub const TRANS_PREC_CAP: i64 = 10_000;

pub const ROUND_UP: i64 = 101;
pub const ROUND_DOWN: i64 = 102;
pub const ROUND_CEILING: i64 = 103;
pub const ROUND_FLOOR: i64 = 104;
pub const ROUND_TRUNCATE: i64 = 105;
pub const ROUND_HALF_UP: i64 = 1;
pub const ROUND_HALF_DOWN: i64 = 2;
pub const ROUND_HALF_EVEN: i64 = 3;
pub const ROUND_HALF_ODD: i64 = 4;
pub const DEFAULT_ROUNDING: i64 = ROUND_HALF_EVEN;

/// Coefficients with at most 38 decimal digits stay in `i128`.
pub const I128_MAX_DIGITS: usize = 38;
const POW10_CACHE: u32 = 512;
/// Largest decimal shift materialized as an integer.
pub const MAX_SHIFT: i64 = WORK_PREC_CAP + 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
    Up,
    Down,
    Ceiling,
    Floor,
    Truncate,
    HalfUp,
    HalfDown,
    HalfEven,
    HalfOdd,
}

impl Round {
    pub fn from_php(mode: i64) -> Option<Self> {
        Some(match mode {
            ROUND_UP => Self::Up,
            ROUND_DOWN => Self::Down,
            ROUND_CEILING => Self::Ceiling,
            ROUND_FLOOR => Self::Floor,
            ROUND_TRUNCATE => Self::Truncate,
            ROUND_HALF_UP => Self::HalfUp,
            ROUND_HALF_DOWN => Self::HalfDown,
            ROUND_HALF_EVEN => Self::HalfEven,
            ROUND_HALF_ODD => Self::HalfOdd,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Coeff {
    Small(i128),
    Big(Box<BigInt>),
}

thread_local! {
    static POW10: RefCell<Vec<BigUint>> = const { RefCell::new(Vec::new()) };
}

const POW10_I128: [i128; 39] = {
    let mut table = [1i128; 39];
    let mut i = 1;
    while i < 39 {
        table[i] = table[i - 1] * 10;
        i += 1;
    }
    table
};

fn with_pow10<R>(n: u32, f: impl FnOnce(&BigUint) -> R) -> R {
    if n > POW10_CACHE {
        return f(&BigUint::from(10u32).pow(n));
    }
    POW10.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.is_empty() {
            cache.push(BigUint::from(1u32));
        }
        while cache.len() <= n as usize {
            let next = &cache[cache.len() - 1] * 10u32;
            cache.push(next);
        }
        f(&cache[n as usize])
    })
}

pub fn ten_pow_bigint(n: u32) -> BigInt {
    with_pow10(n, |p| BigInt::from(p.clone()))
}

fn digit_count_biguint(n: &BigUint) -> usize {
    if n.is_zero() {
        return 1;
    }
    // log10(2) * 2^32, rounded down, so the estimate is at most one too low.
    let bits = n.bits();
    let mut digits = (((bits - 1) * 1_292_913_986) >> 32) as u32 + 1;
    while with_pow10(digits, |p| n >= p) {
        digits += 1;
    }
    digits as usize
}

impl Coeff {
    pub fn zero() -> Self {
        Self::Small(0)
    }
    pub fn one() -> Self {
        Self::Small(1)
    }
    pub fn from_i128(n: i128) -> Self {
        Self::Small(n)
    }
    pub fn from_u128(n: u128) -> Self {
        match i128::try_from(n) {
            Ok(v) => Self::Small(v),
            Err(_) => Self::Big(Box::new(BigInt::from(n))),
        }
    }
    pub fn from_bigint(n: BigInt) -> Self {
        match n.to_i128() {
            Some(v) => Self::Small(v),
            None => Self::Big(Box::new(n)),
        }
    }
    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Self::Small(n) => Some(*n),
            Self::Big(_) => None,
        }
    }
    pub fn to_bigint(&self) -> BigInt {
        match self {
            Self::Small(n) => BigInt::from(*n),
            Self::Big(n) => (**n).clone(),
        }
    }
    pub fn is_zero(&self) -> bool {
        matches!(self, Self::Small(0))
    }
    pub fn is_negative(&self) -> bool {
        match self {
            Self::Small(n) => *n < 0,
            Self::Big(n) => n.is_negative(),
        }
    }
    pub fn is_odd(&self) -> bool {
        match self {
            Self::Small(n) => n % 2 != 0,
            Self::Big(n) => n.bit(0),
        }
    }
    pub fn abs(&self) -> Self {
        if self.is_negative() {
            self.neg()
        } else {
            self.clone()
        }
    }
    pub fn neg(&self) -> Self {
        match self {
            Self::Small(n) => match n.checked_neg() {
                Some(v) => Self::Small(v),
                None => Self::Big(Box::new(-BigInt::from(*n))),
            },
            Self::Big(n) => Self::from_bigint(-n.as_ref()),
        }
    }
    /// Apply `negative` to a non-negative coefficient.
    pub fn with_sign(self, negative: bool) -> Self {
        if negative { self.neg() } else { self }
    }
    pub fn digit_count(&self) -> usize {
        match self {
            Self::Small(n) => n
                .unsigned_abs()
                .checked_ilog10()
                .map_or(1, |d| d as usize + 1),
            Self::Big(n) => digit_count_biguint(n.magnitude()),
        }
    }
    pub fn add(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => match a.checked_add(*b) {
                Some(v) => Self::Small(v),
                None => Self::from_bigint(BigInt::from(*a) + BigInt::from(*b)),
            },
            (Self::Big(a), Self::Big(b)) => Self::from_bigint(a.as_ref() + b.as_ref()),
            (Self::Big(a), Self::Small(b)) | (Self::Small(b), Self::Big(a)) => {
                Self::from_bigint(a.as_ref() + BigInt::from(*b))
            }
        }
    }
    pub fn mul(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => match a.checked_mul(*b) {
                Some(v) => Self::Small(v),
                None => Self::from_bigint(BigInt::from(*a) * BigInt::from(*b)),
            },
            (Self::Big(a), Self::Big(b)) => Self::from_bigint(a.as_ref() * b.as_ref()),
            (Self::Big(a), Self::Small(b)) | (Self::Small(b), Self::Big(a)) => {
                Self::from_bigint(a.as_ref() * BigInt::from(*b))
            }
        }
    }
    pub fn mul_pow10(&self, n: u32) -> Result<Self, DecError> {
        if n == 0 || self.is_zero() {
            return Ok(self.clone());
        }
        if i64::from(n) > MAX_SHIFT {
            return Err(DecError::Prec);
        }
        if let (Self::Small(v), Some(p)) = (self, ten_pow_i128(n))
            && let Some(r) = v.checked_mul(p)
        {
            return Ok(Self::Small(r));
        }
        let value = self.to_bigint();
        Ok(Self::from_bigint(with_pow10(n, |p| {
            value * BigInt::from(p.clone())
        })))
    }
    pub fn div_rem(&self, other: &Self) -> (Self, Self) {
        if other.is_zero() {
            return (Self::zero(), Self::zero());
        }
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => {
                if let (Some(q), Some(r)) = (a.checked_div(*b), a.checked_rem(*b)) {
                    (Self::Small(q), Self::Small(r))
                } else {
                    let (q, r) = BigInt::from(*a).div_rem(&BigInt::from(*b));
                    (Self::from_bigint(q), Self::from_bigint(r))
                }
            }
            (Self::Big(a), Self::Big(b)) => {
                let (q, r) = a.div_rem(b);
                (Self::from_bigint(q), Self::from_bigint(r))
            }
            _ => {
                let (q, r) = self.to_bigint().div_rem(&other.to_bigint());
                (Self::from_bigint(q), Self::from_bigint(r))
            }
        }
    }
    /// Split off the `n` lowest digits of a non-negative coefficient.
    /// Returns the quotient, the leading dropped digit and whether any
    /// lower dropped digit is nonzero.
    pub fn split_digits(&self, n: u32) -> (Self, u8, bool) {
        if n == 0 {
            return (self.clone(), 0, false);
        }
        if let (Self::Small(v), Some(p)) = (self, ten_pow_i128(n - 1)) {
            let v = *v as u128;
            let p = p as u128;
            let (high, low) = (v / p, v % p);
            return (
                Self::Small((high / 10) as i128),
                (high % 10) as u8,
                low != 0,
            );
        }
        let value = self.to_bigint().into_parts().1;
        let (high, low) = with_pow10(n - 1, |p| value.div_rem(p));
        let (q, lead) = high.div_rem(&BigUint::from(10u32));
        (
            Self::from_bigint(BigInt::from(q)),
            lead.to_u8().unwrap_or(0),
            !low.is_zero(),
        )
    }
    /// Remove up to `limit` trailing zero digits. Returns the count removed.
    pub fn strip_zeros(self, limit: i64) -> (Self, i64) {
        if limit <= 0 || self.is_zero() {
            return (self, 0);
        }
        let mut removed = 0i64;
        let mut value = self;
        if let Self::Big(big) = &value {
            if value.is_odd() {
                return (value, 0);
            }
            let mut big = (**big).clone();
            let mut step = 19i64;
            // Large runs of zeros come off in one division.
            let mut wide = 38i64;
            while wide <= limit - removed {
                let (q, r) = big.div_rem(&ten_pow_bigint(wide as u32));
                if !r.is_zero() {
                    break;
                }
                big = q;
                removed += wide;
                wide *= 2;
                if let Some(v) = big.to_i128() {
                    let (v, more) = Self::Small(v).strip_zeros(limit - removed);
                    return (v, removed + more);
                }
            }
            while step > 0 && removed < limit {
                step = step.min(limit - removed);
                let p = BigInt::from(POW10_I128[step as usize] as u64);
                let (q, r) = big.div_rem(&p);
                if r.is_zero() {
                    big = q;
                    removed += step;
                    if let Some(v) = big.to_i128() {
                        let (v, more) = Self::Small(v).strip_zeros(limit - removed);
                        return (v, removed + more);
                    }
                } else {
                    step /= 2;
                }
            }
            return (Self::Big(Box::new(big)), removed);
        }
        let Self::Small(mut v) = value else {
            return (value, removed);
        };
        if v % 10 != 0 {
            return (value, removed);
        }
        for step in [16, 8, 4, 2, 1] {
            let p = POW10_I128[step];
            while removed + step as i64 <= limit && v % p == 0 {
                v /= p;
                removed += step as i64;
            }
        }
        value = Self::Small(v);
        (value, removed)
    }
    pub fn to_i64(&self) -> Option<i64> {
        match self {
            Self::Small(n) => i64::try_from(*n).ok(),
            Self::Big(_) => None,
        }
    }
    pub fn cmp_abs(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => a.unsigned_abs().cmp(&b.unsigned_abs()),
            (Self::Big(a), Self::Big(b)) => a.magnitude().cmp(b.magnitude()),
            (Self::Small(a), Self::Big(b)) => BigUint::from(a.unsigned_abs()).cmp(b.magnitude()),
            (Self::Big(a), Self::Small(b)) => a.magnitude().cmp(&BigUint::from(b.unsigned_abs())),
        }
    }
}

pub fn ten_pow_i128(n: u32) -> Option<i128> {
    POW10_I128.get(n as usize).copied()
}

pub fn checked_u32(n: i64) -> Result<u32, DecError> {
    u32::try_from(n).map_err(|_| DecError::Format)
}

/// Parse validated ASCII digits into a coefficient.
pub fn parse_digit_bytes(digits: &[u8]) -> Result<Coeff, DecError> {
    if digits.len() as i64 > WORK_PREC_CAP {
        return Err(DecError::Prec);
    }
    if digits.len() <= I128_MAX_DIGITS {
        let mut small = 0i128;
        for &b in digits {
            small = small * 10 + i128::from(b - b'0');
        }
        return Ok(Coeff::Small(small));
    }
    BigInt::parse_bytes(digits, 10)
        .map(Coeff::from_bigint)
        .ok_or(DecError::Parse)
}

pub fn coeff_to_digits(coeff: &Coeff) -> Vec<u8> {
    match coeff {
        Coeff::Small(n) => n.unsigned_abs().to_string().into_bytes(),
        Coeff::Big(n) => n.magnitude().to_str_radix(10).into_bytes(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dec {
    Nan,
    Inf {
        neg: bool,
    },
    Finite {
        coeff: Coeff,
        exp: i64,
        neg_zero: bool,
    },
}

#[derive(Clone, Debug)]
pub enum DecError {
    Parse,
    Prec,
    DivZero,
    Overflow,
    Underflow,
    SpecialToInt,
    Format,
}

impl Dec {
    pub fn inf(neg: bool) -> Self {
        Self::Inf { neg }
    }
    pub fn zero(neg: bool, exp: i64) -> Self {
        Self::Finite {
            coeff: Coeff::zero(),
            exp,
            neg_zero: neg,
        }
    }
    pub fn from_i64(n: i64) -> Self {
        Self::Finite {
            coeff: Coeff::from_i128(i128::from(n)),
            exp: 0,
            neg_zero: false,
        }
    }
    pub fn one() -> Self {
        Self::from_i64(1)
    }
    pub fn finite(coeff: Coeff, exp: i64) -> Self {
        if coeff.is_zero() {
            Self::zero(false, exp)
        } else {
            Self::Finite {
                coeff,
                exp,
                neg_zero: false,
            }
        }
    }

    pub fn is_nan(&self) -> bool {
        matches!(self, Self::Nan)
    }
    pub fn is_inf(&self) -> bool {
        matches!(self, Self::Inf { .. })
    }
    pub fn is_special(&self) -> bool {
        self.is_nan() || self.is_inf()
    }
    pub fn is_zero(&self) -> bool {
        matches!(self, Self::Finite { coeff, .. } if coeff.is_zero())
    }
    pub fn is_neg(&self) -> bool {
        match self {
            Self::Nan => false,
            Self::Inf { neg } => *neg,
            Self::Finite {
                coeff, neg_zero, ..
            } => {
                if coeff.is_zero() {
                    *neg_zero
                } else {
                    coeff.is_negative()
                }
            }
        }
    }
    pub fn digits(&self) -> i64 {
        match self {
            Self::Finite { coeff, .. } => coeff.digit_count() as i64,
            _ => 0,
        }
    }
    pub fn exp(&self) -> i64 {
        match self {
            Self::Finite { exp, .. } => *exp,
            _ => 0,
        }
    }
    /// Adjusted exponent: exponent of the most significant digit.
    pub fn adjusted(&self) -> i64 {
        match self {
            Self::Finite { coeff, exp, .. } if !coeff.is_zero() => {
                exp.saturating_add(coeff.digit_count() as i64 - 1)
            }
            Self::Finite { exp, .. } => *exp,
            _ => 0,
        }
    }
    pub fn finite_parts(&self) -> Option<(&Coeff, i64, bool)> {
        match self {
            Self::Finite {
                coeff,
                exp,
                neg_zero,
            } => Some((coeff, *exp, *neg_zero)),
            _ => None,
        }
    }
    pub fn negate(&self) -> Self {
        match self {
            Self::Nan => Self::Nan,
            Self::Inf { neg } => Self::Inf { neg: !*neg },
            Self::Finite {
                coeff,
                exp,
                neg_zero,
            } => {
                if coeff.is_zero() {
                    Self::zero(!*neg_zero, *exp)
                } else {
                    Self::Finite {
                        coeff: coeff.neg(),
                        exp: *exp,
                        neg_zero: false,
                    }
                }
            }
        }
    }

    pub fn abs(&self) -> Self {
        if self.is_neg() {
            self.negate()
        } else {
            self.clone()
        }
    }

    /// A finite value that keeps `negative` even when `coeff` is zero.
    pub fn signed(coeff: Coeff, exp: i64, negative: bool) -> Self {
        if coeff.is_zero() {
            Self::zero(negative, exp)
        } else {
            Self::finite(coeff, exp)
        }
    }

    pub fn trim(&self) -> Self {
        match self {
            Self::Finite { coeff, exp, .. } => {
                if coeff.is_zero() {
                    return Self::zero(self.is_neg(), 0);
                }
                self.clone().reduce_toward(MAX_ABS_EXP.max(*exp))
            }
            other => other.clone(),
        }
    }

    /// Drop trailing zeros without moving the exponent past `ideal`.
    pub fn reduce_toward(self, ideal: i64) -> Self {
        match self {
            Self::Finite { coeff, exp, .. } if exp < ideal && !coeff.is_zero() => {
                let (coeff, removed) = coeff.strip_zeros(ideal - exp);
                Self::Finite {
                    coeff,
                    exp: exp + removed,
                    neg_zero: false,
                }
            }
            other => other,
        }
    }
}

/// Working precision: values above the cap keep exact results when they fit.
pub fn work_prec(prec: i64) -> Result<i64, DecError> {
    if !(MIN_PREC..=MAX_PREC).contains(&prec) {
        Err(DecError::Prec)
    } else {
        Ok(prec)
    }
}

/// Reject transcendental precision that would make one call unbounded.
pub fn check_trans_prec(prec: i64) -> Result<i64, DecError> {
    let prec = work_prec(prec)?;
    if prec > TRANS_PREC_CAP {
        return Err(DecError::Prec);
    }
    Ok(prec)
}
