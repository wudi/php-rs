//! ext/standard/math.c.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::{to_double, to_long};
use crate::zval::{ZStr, Zval};

/// PHP 8.4 `_php_math_round`.
pub fn php_round(value: f64, places: i64, mode: i64) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    if places == 0 && value == value.trunc() {
        return value;
    }
    let places = places.clamp(i32::MIN as i64 + 1, i32::MAX as i64) as i32;
    let ap = places.unsigned_abs();
    let exponent = if ap <= 22 {
        10f64.powi(ap as i32)
    } else {
        10f64.powf(ap as f64)
    };
    let (mut tmp, tmp2) = if value >= 0.0 {
        let t = if places > 0 {
            (value * exponent).floor()
        } else {
            (value / exponent).floor()
        };
        (t, t + 1.0)
    } else {
        let t = if places > 0 {
            (value * exponent).ceil()
        } else {
            (value / exponent).ceil()
        };
        (t, t - 1.0)
    };
    if (if places > 0 {
        tmp2 / exponent
    } else {
        tmp2 * exponent
    }) == value
    {
        tmp = tmp2;
    }
    if tmp.abs() >= 1e16 {
        return value;
    }
    let value_abs = value.abs();
    let basic_edge = |integral: f64| -> f64 {
        if places > 0 {
            ((integral + 0.5f64.copysign(integral)) / exponent).abs()
        } else {
            ((integral + 0.5f64.copysign(integral)) * exponent).abs()
        }
    };
    let zero_edge = |integral: f64| -> f64 {
        if places > 0 {
            (integral / exponent).abs()
        } else {
            (integral * exponent).abs()
        }
    };
    tmp = match mode {
        1 => {
            // HALF_UP
            if value_abs >= basic_edge(tmp) {
                tmp + 1f64.copysign(tmp)
            } else {
                tmp
            }
        }
        2 => {
            if value_abs > basic_edge(tmp) {
                tmp + 1f64.copysign(tmp)
            } else {
                tmp
            }
        }
        3 => {
            // HALF_EVEN
            let e = basic_edge(tmp);
            if value_abs > e || (value_abs == e && tmp % 2.0 != 0.0) {
                tmp + 1f64.copysign(tmp)
            } else {
                tmp
            }
        }
        4 => {
            // HALF_ODD
            let e = basic_edge(tmp);
            if value_abs > e || (value_abs == e && tmp % 2.0 == 0.0) {
                tmp + 1f64.copysign(tmp)
            } else {
                tmp
            }
        }
        5 => {
            // CEILING
            if value > 0.0 && value_abs > zero_edge(tmp) {
                tmp + 1.0
            } else {
                tmp
            }
        }
        6 => {
            // FLOOR
            if value < 0.0 && value_abs > zero_edge(tmp) {
                tmp - 1.0
            } else {
                tmp
            }
        }
        7 => tmp,
        8 => {
            if value_abs > zero_edge(tmp) {
                tmp + 1f64.copysign(tmp)
            } else {
                tmp
            }
        }
        _ => tmp,
    };
    if ap < 23 {
        if places > 0 {
            tmp / exponent
        } else {
            tmp * exponent
        }
    } else {
        let s = format!("{:15}e{}", tmp, -places);
        s.trim().parse::<f64>().unwrap_or(value)
    }
}

/// strtol with a base (intval($s, $base)).
pub fn strtol_base(s: &[u8], base: i64) -> i64 {
    let mut i = 0;
    // C `isspace` in the C locale: \v is whitespace there, not in Rust's set
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut base = base as u32;
    if base == 0 {
        if s[i..].starts_with(b"0x") || s[i..].starts_with(b"0X") {
            base = 16;
            i += 2;
        } else if s[i..].starts_with(b"0b") || s[i..].starts_with(b"0B") {
            base = 2;
            i += 2;
        } else if s[i..].starts_with(b"0o") || s[i..].starts_with(b"0O") {
            base = 8;
            i += 2;
        } else if s.get(i) == Some(&b'0') {
            base = 8;
        } else {
            base = 10;
        }
    } else if (base == 16 && (s[i..].starts_with(b"0x") || s[i..].starts_with(b"0X")))
        || (base == 2 && (s[i..].starts_with(b"0b") || s[i..].starts_with(b"0B")))
        || (base == 8 && (s[i..].starts_with(b"0o") || s[i..].starts_with(b"0O")))
    {
        i += 2;
    }
    if !(2..=36).contains(&base) {
        return 0;
    }
    let mut v: i64 = 0;
    let mut overflow = false;
    while i < s.len() {
        let Some(d) = (s[i] as char).to_digit(base) else {
            break;
        };
        match v
            .checked_mul(base as i64)
            .and_then(|x| x.checked_add(d as i64))
        {
            Some(n) => v = n,
            None => {
                overflow = true;
                break;
            }
        }
        i += 1;
    }
    if overflow {
        return if neg { i64::MIN } else { i64::MAX };
    }
    if neg { -v } else { v }
}

fn num_arg(args: &CallArgs, i: usize) -> Zval {
    arg(args, i)
}

fn abs(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match num_arg(args, 0) {
        Zval::Long(l) => {
            if l == i64::MIN {
                Zval::Double(-(l as f64))
            } else {
                Zval::Long(l.abs())
            }
        }
        Zval::Double(d) => Zval::Double(d.abs()),
        v => {
            let _ = vm;
            Zval::Double(to_double(&v).abs())
        }
    }
}

fn ceil(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Double(to_double(&num_arg(args, 0)).ceil())
}
fn floor(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Double(to_double(&num_arg(args, 0)).floor())
}

fn round(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = num_arg(args, 0);
    let places = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        0
    };
    let mode = if has_arg(args, 2) {
        match arg(args, 2) {
            Zval::Long(m) => {
                if !(1..=4).contains(&m) {
                    vm.arg_value_error(3, "must be a valid rounding mode (RoundingMode::*)");
                    return Zval::Null;
                }
                m
            }
            Zval::Obj(o) => super::enums::rounding_mode_value(&o),
            _ => 1,
        }
    } else {
        1
    };
    match v {
        Zval::Long(l) => {
            if places >= 0 {
                return Zval::Double(l as f64);
            }
            Zval::Double(php_round(l as f64, places, mode))
        }
        v => Zval::Double(php_round(to_double(&v), places, mode)),
    }
}

fn f1(args: &CallArgs, f: fn(f64) -> f64) -> Zval {
    Zval::Double(f(to_double(&arg(args, 0))))
}

fn sqrt(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::sqrt)
}
fn sin(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::sin)
}
fn cos(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::cos)
}
fn tan(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::tan)
}
fn asin(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::asin)
}
fn acos(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::acos)
}
fn atan(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::atan)
}
fn sinh(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::sinh)
}
fn cosh(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::cosh)
}
fn tanh(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::tanh)
}
fn asinh(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::asinh)
}
fn acosh(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::acosh)
}
fn atanh(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::atanh)
}
fn exp(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::exp)
}
fn expm1(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::exp_m1)
}
fn log10(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::log10)
}
fn log2(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::log2)
}
fn log1p(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    f1(a, f64::ln_1p)
}
// math.c:736 rounds differently from f64::to_radians: (deg / 180) * PI
fn deg2rad(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Double((to_double(&arg(a, 0)) / 180.0) * std::f64::consts::PI)
}
// math.c:749 is (rad / PI) * 180, not f64::to_degrees
fn rad2deg(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Double((to_double(&arg(a, 0)) / std::f64::consts::PI) * 180.0)
}

fn atan2(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Double(to_double(&arg(a, 0)).atan2(to_double(&arg(a, 1))))
}
fn hypot(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Double(to_double(&arg(a, 0)).hypot(to_double(&arg(a, 1))))
}
fn fmod(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Double(to_double(&arg(a, 0)) % to_double(&arg(a, 1)))
}
fn fdiv(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Double(to_double(&arg(a, 0)) / to_double(&arg(a, 1)))
}

fn log(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let x = to_double(&arg(a, 0));
    if has_arg(a, 1) {
        let b = to_double(&arg(a, 1));
        if b <= 0.0 {
            vm.arg_value_error(2, "must be greater than 0");
            return Zval::Null;
        }
        if b == 1.0 {
            return Zval::Double(f64::NAN);
        }
        if b == 2.0 {
            return Zval::Double(x.log2());
        }
        if b == 10.0 {
            return Zval::Double(x.log10());
        }
        return Zval::Double(x.ln() / b.ln());
    }
    Zval::Double(x.ln())
}

fn pi(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Double(std::f64::consts::PI)
}

fn pow(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    vm.binary_op(crate::opcode::Opcode::Pow, &arg(a, 0), &arg(a, 1))
}

/// `fpow()` (math.c:1432): the C library's pow(), no integer result.
fn fpow(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let b = vm.to_double_cast(&arg(a, 0));
    let e = vm.to_double_cast(&arg(a, 1));
    Zval::Double(b.powf(e))
}

fn intdiv(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let x = to_long(&arg(a, 0));
    let y = to_long(&arg(a, 1));
    if y == 0 {
        vm.throw_error("DivisionByZeroError", "Division by zero");
        return Zval::Null;
    }
    if y == -1 && x == i64::MIN {
        vm.throw_error(
            "ArithmeticError",
            "Division of PHP_INT_MIN by -1 is not an integer",
        );
        return Zval::Null;
    }
    Zval::Long(x / y)
}

fn is_nan(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(to_double(&arg(a, 0)).is_nan())
}
fn is_finite(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(to_double(&arg(a, 0)).is_finite())
}
fn is_infinite(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::Bool(to_double(&arg(a, 0)).is_infinite())
}

fn minmax(vm: &mut Vm, args: &CallArgs, max: bool) -> Zval {
    let name = if max { "max" } else { "min" };
    let vals: Vec<Zval> = if args.len() == 1 {
        match arg(args, 0) {
            Zval::Arr(a) => {
                if a.is_empty() {
                    vm.arg_value_error(1, "must contain at least one element");
                    return Zval::Null;
                }
                a.values().map(|v| v.deref()).collect()
            }
            other => {
                vm.type_error(format!(
                    "{name}(): Argument #1 ($value) must be of type array, {} given",
                    other.value_name()
                ));
                return Zval::Null;
            }
        }
    } else {
        args.iter().map(|v| v.deref()).collect()
    };
    let mut best = vals[0].clone();
    for v in &vals[1..] {
        let c = vm.compare(v, &best);
        if (max && c > 0) || (!max && c < 0) {
            best = v.clone();
        }
    }
    best
}

fn max(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    minmax(vm, a, true)
}
fn min(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    minmax(vm, a, false)
}

fn base_to_dec(vm: &mut Vm, s: &[u8], base: u32, fname: &str) -> Zval {
    let mut num: u64 = 0;
    let mut fnum: f64 = 0.0;
    let mut use_float = false;
    let mut invalid = false;
    let mut i = 0;
    // basetozval trims both ends before looking for the prefix (math.c:814)
    let (mut lo, mut hi) = (0, s.len());
    while lo < hi && s[lo].is_ascii_whitespace() {
        lo += 1;
    }
    while lo < hi && s[hi - 1].is_ascii_whitespace() {
        hi -= 1;
    }
    let s = &s[lo..hi];
    // optional prefix
    let pfx: &[u8] = match base {
        16 => b"0x",
        8 => b"0o",
        2 => b"0b",
        _ => b"",
    };
    let s = if !pfx.is_empty() && s.len() >= 2 && s[..2].eq_ignore_ascii_case(pfx) {
        &s[2..]
    } else {
        s
    };
    while i < s.len() {
        let c = s[i];
        i += 1;
        let Some(d) = (c as char).to_digit(base) else {
            invalid = true;
            continue;
        };
        if !use_float {
            match num
                .checked_mul(base as u64)
                .and_then(|x| x.checked_add(d as u64))
                .filter(|&x| x <= i64::MAX as u64)
            {
                Some(n) => num = n,
                None => {
                    use_float = true;
                    fnum = num as f64 * base as f64 + d as f64;
                }
            }
        } else {
            fnum = fnum * base as f64 + d as f64;
        }
    }
    if invalid {
        vm.deprecated(
            "Invalid characters passed for attempted conversion, these have been ignored",
        );
    }
    let _ = fname;
    if use_float {
        Zval::Double(fnum)
    } else {
        Zval::Long(num as i64)
    }
}

fn bindec(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    base_to_dec(vm, &s, 2, "bindec")
}
fn hexdec(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    base_to_dec(vm, &s, 16, "hexdec")
}
fn octdec(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    base_to_dec(vm, &s, 8, "octdec")
}
fn decbin(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::str(format!("{:b}", to_long(&arg(a, 0)) as u64))
}
fn dechex(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::str(format!("{:x}", to_long(&arg(a, 0)) as u64))
}
fn decoct(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    Zval::str(format!("{:o}", to_long(&arg(a, 0)) as u64))
}

fn base_convert(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0)).to_ascii_lowercase();
    let from = to_long(&arg(a, 1));
    let to = to_long(&arg(a, 2));
    if !(2..=36).contains(&from) {
        vm.arg_value_error(2, "must be between 2 and 36 (inclusive)");
        return Zval::Null;
    }
    if !(2..=36).contains(&to) {
        vm.arg_value_error(3, "must be between 2 and 36 (inclusive)");
        return Zval::Null;
    }
    let n = base_to_dec(vm, &s, from as u32, "base_convert");
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    match n {
        Zval::Long(mut v) => {
            if v == 0 {
                return Zval::str("0");
            }
            let mut out = Vec::new();
            while v > 0 {
                out.push(digits[(v % to) as usize]);
                v /= to;
            }
            out.reverse();
            Zval::Str(ZStr::new(out))
        }
        Zval::Double(mut f) => {
            let mut out = Vec::new();
            loop {
                let r = (f % to as f64) as usize;
                out.push(digits[r]);
                f = (f / to as f64).floor();
                if f < 1.0 {
                    break;
                }
            }
            out.reverse();
            Zval::Str(ZStr::new(out))
        }
        _ => Zval::str("0"),
    }
}

fn array_sum_dummy(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(ZArray::new())
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", abs(php_param!(num: (int|float))) -> (int|float)),
    php_function!("standard", ceil(php_param!(num: (int|float))) -> float),
    php_function!("standard", floor(php_param!(num: (int|float))) -> float),
    php_function!("standard", round(
        php_param!(num: (int|float)),
        php_param!(precision: int = php_default!(0)),
        php_param!(mode: [crate::types::TypeDecl { mask: 8, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"RoundingMode"))] }] = ("RoundingMode::HalfAwayFromZero", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"RoundingMode"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"RoundingMode"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"HalfAwayFromZero")))) }))
    ) -> float),
    php_function!("standard", sqrt(php_param!(num: float)) -> float),
    php_function!("standard", sin(php_param!(num: float)) -> float),
    php_function!("standard", cos(php_param!(num: float)) -> float),
    php_function!("standard", tan(php_param!(num: float)) -> float),
    php_function!("standard", asin(php_param!(num: float)) -> float),
    php_function!("standard", acos(php_param!(num: float)) -> float),
    php_function!("standard", atan(php_param!(num: float)) -> float),
    php_function!("standard", atan2(php_param!(y: float), php_param!(x: float)) -> float),
    php_function!("standard", sinh(php_param!(num: float)) -> float),
    php_function!("standard", cosh(php_param!(num: float)) -> float),
    php_function!("standard", tanh(php_param!(num: float)) -> float),
    php_function!("standard", asinh(php_param!(num: float)) -> float),
    php_function!("standard", acosh(php_param!(num: float)) -> float),
    php_function!("standard", atanh(php_param!(num: float)) -> float),
    php_function!("standard", exp(php_param!(num: float)) -> float),
    php_function!("standard", expm1(php_param!(num: float)) -> float),
    php_function!("standard", log(
        php_param!(num: float),
        php_param!(base: float = php_constant_default!(M_E))
    ) -> float),
    php_function!("standard", log10(php_param!(num: float)) -> float),
    crate::builtins::signatures::Function {
        name: "log2",
        module: "standard",
        handler: log2,
        signature: None,
    },
    php_function!("standard", log1p(php_param!(num: float)) -> float),
    php_function!("standard", deg2rad(php_param!(num: float)) -> float),
    php_function!("standard", rad2deg(php_param!(num: float)) -> float),
    php_function!("standard", hypot(php_param!(x: float), php_param!(y: float)) -> float),
    php_function!("standard", fmod(php_param!(num1: float), php_param!(num2: float)) -> float),
    php_function!("standard", fdiv(php_param!(num1: float), php_param!(num2: float)) -> float),
    php_function!("standard", pi() -> float),
    php_function!("standard", pow(
        php_param!(num: mixed),
        php_param!(exponent: mixed)
    ) -> (int|float|object)),
    php_function!("standard", fpow(php_param!(num: float), php_param!(exponent: float)) -> float),
    php_function!("standard", intdiv(php_param!(num1: int), php_param!(num2: int)) -> int),
    php_function!("standard", is_nan(php_param!(num: float)) -> bool),
    php_function!("standard", is_finite(php_param!(num: float)) -> bool),
    php_function!("standard", is_infinite(php_param!(num: float)) -> bool),
    php_function!("standard", max(
        php_param!(value: mixed),
        php_param!(...values: mixed)
    ) -> mixed),
    php_function!("standard", min(
        php_param!(value: mixed),
        php_param!(...values: mixed)
    ) -> mixed),
    php_function!("standard", bindec(php_param!(binary_string: string)) -> (int|float)),
    php_function!("standard", hexdec(php_param!(hex_string: string)) -> (int|float)),
    php_function!("standard", octdec(php_param!(octal_string: string)) -> (int|float)),
    php_function!("standard", decbin(php_param!(num: int)) -> string),
    php_function!("standard", dechex(php_param!(num: int)) -> string),
    php_function!("standard", decoct(php_param!(num: int)) -> string),
    php_function!("standard", base_convert(
        php_param!(num: string),
        php_param!(from_base: int),
        php_param!(to_base: int)
    ) -> string),
];

#[allow(dead_code)]
fn _unused() -> BuiltinFn {
    array_sum_dummy
}
