//! Rational numbers as a pair of decimal integers.

use super::DecError;
use super::arith::*;
use super::parse::format_fixed;
use super::repr::*;
use num_integer::Integer;

#[derive(Clone, Debug)]
pub struct Rat {
    pub num: Dec,
    pub den: Dec,
}

impl Rat {
    pub fn nan() -> Self {
        Self {
            num: Dec::Nan,
            den: Dec::one(),
        }
    }
    pub fn from_dec(d: &Dec) -> Result<Self, DecError> {
        let mut r = Self {
            num: d.clone(),
            den: Dec::one(),
        };
        r.normalize()?;
        r.simplify()?;
        Ok(r)
    }

    pub fn normalize(&mut self) -> Result<(), DecError> {
        if self.num.is_special() {
            return Ok(());
        }
        let Dec::Finite { exp, .. } = &self.num else {
            return Ok(());
        };
        if *exp < 0 {
            let shift = -*exp;
            self.num = shift_coeff(&self.num, shift)?;
            self.den = shift_coeff(&self.den, shift)?;
        }
        Ok(())
    }

    pub fn simplify(&mut self) -> Result<(), DecError> {
        if self.num.is_nan() || self.den.is_nan() {
            *self = Self::nan();
            return Ok(());
        }
        if self.den.is_inf() {
            if self.num.is_special() {
                *self = Self::nan();
            } else {
                let neg = self.num.is_neg() != self.den.is_neg();
                self.num = Dec::zero(neg, 0);
                self.den = Dec::one();
            }
            return Ok(());
        }
        if self.num.is_inf() {
            self.den = Dec::one();
            return Ok(());
        }
        if !self.is_integral() {
            let mut num = as_coeff(&self.num)?;
            let mut den = as_coeff(&self.den)?;
            let g = gcd(&num, &den);
            if !g.is_zero() && g != Coeff::one() {
                num = num.div_rem(&g).0;
                den = den.div_rem(&g).0;
            }
            let negative = self.num.is_neg() != self.den.is_neg();
            self.num = Dec::signed(num.abs().with_sign(negative), 0, negative);
            self.den = Dec::finite(den.abs(), 0);
        } else if self.den.is_neg() {
            self.num = self.num.negate();
            self.den = self.den.abs();
        }
        self.num = self.num.trim();
        self.den = self.den.trim();
        Ok(())
    }

    /// Whether the denominator is one.
    pub fn is_integral(&self) -> bool {
        eq_numeric(&self.den, &Dec::one())
    }

    /// The truncated integer value as a machine integer.
    pub fn to_i64(&self) -> Result<i64, DecError> {
        to_i64(&rat_trunc(self)?.num)
    }

    pub fn evaluate(&self, prec: i64) -> Result<Dec, DecError> {
        div(&self.num, &self.den, prec)
    }

    pub fn to_string(&self) -> Result<Vec<u8>, DecError> {
        if eq_numeric(&self.den, &Dec::one()) {
            format_fixed(&self.num)
        } else {
            let mut s = format_fixed(&self.num)?;
            s.push(b'/');
            s.extend(format_fixed(&self.den)?);
            Ok(s)
        }
    }
}

fn shift_coeff(d: &Dec, places: i64) -> Result<Dec, DecError> {
    match d {
        Dec::Finite {
            coeff,
            exp,
            neg_zero,
        } => Ok(Dec::Finite {
            coeff: coeff.mul_pow10(checked_u32(places)?)?,
            exp: exp.checked_add(places).ok_or(DecError::Format)?,
            neg_zero: *neg_zero,
        }),
        other => Ok(other.clone()),
    }
}

fn as_coeff(d: &Dec) -> Result<Coeff, DecError> {
    match trunc_int(d) {
        Dec::Finite { coeff, exp, .. } => coeff.mul_pow10(checked_u32(exp)?),
        _ => Err(DecError::Parse),
    }
}

fn gcd(x: &Coeff, y: &Coeff) -> Coeff {
    if let (Some(x), Some(y)) = (x.as_i128(), y.as_i128()) {
        let (mut x, mut y) = (x.unsigned_abs(), y.unsigned_abs());
        while y != 0 {
            (x, y) = (y, x % y);
        }
        return Coeff::from_u128(x);
    }
    let g = x.to_bigint().magnitude().gcd(y.to_bigint().magnitude());
    Coeff::from_bigint(g.into())
}

pub fn rat_add(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    if a.num.is_nan() || b.num.is_nan() {
        return Ok(Rat::nan());
    }
    let ad = exact_mul(&a.num, &b.den)?;
    let bc = exact_mul(&b.num, &a.den)?;
    let mut r = Rat {
        num: exact_add(&ad, &bc)?,
        den: exact_mul(&a.den, &b.den)?,
    };
    r.simplify()?;
    Ok(r)
}

pub fn rat_sub(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    rat_add(
        a,
        &Rat {
            num: b.num.negate(),
            den: b.den.clone(),
        },
    )
}

pub fn rat_mul(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    if a.num.is_nan() || b.num.is_nan() {
        return Ok(Rat::nan());
    }
    let mut r = Rat {
        num: exact_mul(&a.num, &b.num)?,
        den: exact_mul(&a.den, &b.den)?,
    };
    r.simplify()?;
    Ok(r)
}

pub fn rat_div(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    if b.num.is_zero() {
        return Err(DecError::DivZero);
    }
    rat_mul(
        a,
        &Rat {
            num: b.den.clone(),
            den: b.num.clone(),
        },
    )
}

pub fn rat_cmp(a: &Rat, b: &Rat) -> Option<i32> {
    if a.num.is_nan() || b.num.is_nan() {
        return None;
    }
    let left = exact_mul(&a.num, &b.den).ok()?;
    let right = exact_mul(&b.num, &a.den).ok()?;
    cmp(&left, &right)
}

pub fn rat_mod(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    if b.num.is_zero() {
        return Err(DecError::DivZero);
    }
    if a.num.is_special() || b.num.is_nan() {
        return Ok(Rat::nan());
    }
    let q1 = rat_trunc(a)?.num;
    let q2 = rat_trunc(b)?.num;
    if q2.is_zero() {
        return Ok(Rat::nan());
    }
    let num = if q2.is_inf() {
        q1
    } else {
        exact_rem(&q1, &q2)?
    };
    Ok(Rat {
        num,
        den: Dec::one(),
    })
}

pub fn rat_rem(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    if b.num.is_zero() {
        return Err(DecError::DivZero);
    }
    if a.num.is_special() || b.num.is_nan() {
        return Ok(Rat::nan());
    }
    if b.num.is_inf() {
        return Ok(a.clone());
    }
    let n = exact_mul(&a.num, &b.den)?;
    let d = exact_mul(&a.den, &b.num)?;
    let r = exact_rem(&n, &d)?;
    let mut out = Rat {
        num: r,
        den: exact_mul(&a.den, &b.den)?,
    };
    out.simplify()?;
    Ok(out)
}

pub fn rat_pow(a: &Rat, b: &Rat) -> Result<Rat, DecError> {
    if b.num.is_zero() {
        return Ok(Rat {
            num: Dec::one(),
            den: Dec::one(),
        });
    }
    if b.num.is_nan() || a.num.is_nan() {
        return Ok(Rat::nan());
    }
    if a.num.is_inf() {
        return Ok(Rat {
            num: if b.num.is_neg() {
                Dec::zero(false, 0)
            } else {
                Dec::inf(false)
            },
            den: Dec::one(),
        });
    }
    let n = b.to_i64().map_err(|_| DecError::Overflow)?;
    let (base_n, base_d) = if n >= 0 {
        (a.num.clone(), a.den.clone())
    } else {
        (a.den.clone(), a.num.clone())
    };
    let p = i64::try_from(n.unsigned_abs()).map_err(|_| DecError::Overflow)?;
    let num = pow_int_exact(&base_n, p)?;
    let den = pow_int_exact(&base_d, p)?;
    let mut r = Rat { num, den };
    r.simplify()?;
    Ok(r)
}

fn pow_int_exact(base: &Dec, n: i64) -> Result<Dec, DecError> {
    let (coeff, exp, _) = base.finite_parts().ok_or(DecError::Parse)?;
    let negative = base.is_neg() && n % 2 != 0;
    if n == 0 {
        return Ok(Dec::one());
    }
    if coeff.is_zero() {
        return Ok(Dec::zero(negative, 0));
    }
    let value = coeff.abs().to_bigint();
    let bits = value.bits().saturating_sub(1).saturating_mul(n as u64);
    if bits > (WORK_PREC_CAP as u64) * 10 / 3 {
        return Err(DecError::Prec);
    }
    let exp = exp.checked_mul(n).ok_or(DecError::Format)?;
    if exp.unsigned_abs() > MAX_ABS_EXP as u64 {
        return Err(DecError::Format);
    }
    let power = match u32::try_from(n) {
        _ if bits == 0 => Coeff::one(),
        Ok(n) => Coeff::from_bigint(value.pow(n)),
        Err(_) => return Err(DecError::Prec),
    };
    Ok(Dec::finite(power.with_sign(negative), exp))
}

pub fn rat_floor(r: &Rat) -> Result<Rat, DecError> {
    if r.num.is_special() || eq_numeric(&r.den, &Dec::one()) {
        return Ok(r.clone());
    }
    let q = rat_trunc(r)?.num;
    let q = if r.num.is_neg() && !eq_numeric(&exact_mul(&q, &r.den)?, &r.num) {
        exact_add(&q, &Dec::from_i64(-1))?
    } else {
        q
    };
    Ok(Rat {
        num: q,
        den: Dec::one(),
    })
}

pub fn rat_ceil(r: &Rat) -> Result<Rat, DecError> {
    if r.num.is_special() || eq_numeric(&r.den, &Dec::one()) {
        return Ok(r.clone());
    }
    let q = rat_trunc(r)?.num;
    let q = if !r.num.is_neg() && !r.num.is_zero() && !eq_numeric(&exact_mul(&q, &r.den)?, &r.num) {
        exact_add(&q, &Dec::one())?
    } else {
        q
    };
    let q = if q.is_zero() && r.num.is_neg() {
        Dec::zero(true, 0)
    } else {
        q
    };
    Ok(Rat {
        num: q,
        den: Dec::one(),
    })
}

pub fn rat_trunc(r: &Rat) -> Result<Rat, DecError> {
    if r.num.is_special() || eq_numeric(&r.den, &Dec::one()) {
        return Ok(r.clone());
    }
    Ok(Rat {
        num: {
            let n = as_coeff(&r.num)?;
            let d = as_coeff(&r.den)?;
            if d.is_zero() {
                return Err(DecError::DivZero);
            }
            let q = n.div_rem(&d).0;
            if q.is_zero() && r.num.is_neg() {
                Dec::zero(true, 0)
            } else {
                Dec::finite(q, 0)
            }
        },
        den: Dec::one(),
    })
}

pub fn rat_shift(r: &Rat, places: i64) -> Result<Rat, DecError> {
    let mut out = Rat {
        num: shift(&r.num, places)?,
        den: r.den.clone(),
    };
    out.normalize()?;
    out.simplify()?;
    Ok(out)
}
