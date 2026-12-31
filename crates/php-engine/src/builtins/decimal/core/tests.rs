use super::*;

fn p(s: &str) -> Dec {
    parse_decimal(s.as_bytes()).unwrap()
}

fn s(d: &Dec) -> String {
    String::from_utf8(format_fixed(d).unwrap()).unwrap()
}

#[test]
fn parse_and_format_preserve_trailing_zeros() {
    assert_eq!(s(&p("0.2000")), "0.2000");
    assert_eq!(s(&p("-0")), "-0");
    assert_eq!(s(&p("1E+9")), "1000000000");
    assert_eq!(
        String::from_utf8(format_sci(&p("1230")).unwrap()).unwrap(),
        "1.230E+3"
    );
    assert_eq!(
        String::from_utf8(format_sci(&p("0.0")).unwrap()).unwrap(),
        "0E-1"
    );
}

#[test]
fn add_half_even_and_preferred_exponent() {
    let a = p("0.1");
    let b = p("0.1");
    assert_eq!(s(&add(&a, &b, 34).unwrap()), "0.2");
    assert_eq!(s(&add(&p("-0.1"), &p("0.1"), 34).unwrap()), "0.0");
    let x = p("0.11111111111111111111111111111");
    let y = p("0.22222222222222222222222222222");
    assert_eq!(s(&add(&x, &y, 12).unwrap()), "0.333333333333");
}

#[test]
fn i128_boundary_promotes_to_bigint() {
    let a = Coeff::from_i128(i128::MAX);
    let b = Coeff::from_i128(1);
    let sum = a.add(&b);
    assert!(sum.as_i128().is_none());
    assert_eq!(sum.to_bigint(), num_bigint::BigInt::from(i128::MAX) + 1);

    let wide = parse_decimal(b"170141183460469231731687303715884105728").unwrap();
    assert!(matches!(
        wide,
        Dec::Finite {
            coeff: Coeff::Big(_),
            ..
        }
    ));
    let still_small = parse_decimal(b"99999999999999999999999999999999999999").unwrap();
    assert!(matches!(
        still_small,
        Dec::Finite {
            coeff: Coeff::Small(_),
            ..
        }
    ));
}

#[test]
fn rounding_modes() {
    let n = p("1.235");
    assert_eq!(s(&rescale(&n, -2, Round::HalfEven).unwrap()), "1.24");
    assert_eq!(
        s(&rescale(&p("1.225"), -2, Round::HalfEven).unwrap()),
        "1.22"
    );
    assert_eq!(s(&rescale(&p("1.221"), -2, Round::Up).unwrap()), "1.23");
}

#[test]
fn sqrt_ln_match_known_values() {
    assert_eq!(s(&sqrt(&p("0.1"), 5).unwrap()), "0.31623");
    assert_eq!(s(&ln(&p("1"), 34).unwrap()), "0");
    let e = exp(&p("1"), 20).unwrap();
    assert!(s(&e).starts_with("2.718281828459045235"));
}

#[test]
fn rational_arithmetic() {
    let a = Rat::from_dec(&p("1.5")).unwrap();
    let b = Rat::from_dec(&p("0.5")).unwrap();
    let sum = rat_add(&a, &b).unwrap();
    assert_eq!(String::from_utf8(sum.to_string().unwrap()).unwrap(), "2");
    let third = Rat::from_dec(&p("0.1")).unwrap();
    assert_eq!(
        String::from_utf8(third.to_string().unwrap()).unwrap(),
        "1/10"
    );
}

fn sci(d: &Dec) -> String {
    String::from_utf8(format_sci(d).unwrap()).unwrap()
}

#[test]
fn wide_division_and_digit_counts() {
    let den = p("12345678901234567890123456789012345");
    assert_eq!(
        s(&div(&p("1"), &den, 34).unwrap()),
        "0.00000000000000000000000000000000008100000072900000663390006036849055"
    );
    for n in [38, 39, 100, 511, 512, 513, 2000] {
        let power = Coeff::one().mul_pow10(n).unwrap();
        assert_eq!(power.digit_count(), n as usize + 1);
        assert_eq!(power.add(&Coeff::one().neg()).digit_count(), n as usize);
        assert_eq!(power.strip_zeros(i64::MAX), (Coeff::one(), i64::from(n)));
    }
}

#[test]
fn preferred_exponents_and_limits() {
    assert_eq!(sci(&add(&p("9.99"), &p("0.009"), 3).unwrap()), "1.00E+1");
    assert_eq!(
        sci(&add(&p("1"), &p("1E-900000000"), 3).unwrap()),
        "1.00E+0"
    );
    assert_eq!(sci(&div(&p("1.00"), &p("2"), 34).unwrap()), "5.0E-1");
    assert_eq!(sci(&div(&p("1"), &p("8"), MAX_PREC).unwrap()), "1.25E-1");
    assert!(div(&p("1"), &p("3"), MAX_PREC).is_err());
    assert_eq!(sci(&rem(&p("1E+35"), &p("7"), 34).unwrap()), "NAN");
    assert_eq!(sci(&pow(&p("2"), &p("9000000000000"), 34).unwrap()), "INF");
    assert_eq!(sci(&pow(&p("3"), &p("-3"), 5).unwrap()), "3.7037E-2");
    assert!(to_i64(&p("1E+900000000")).is_err());
}
