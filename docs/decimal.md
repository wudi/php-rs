# Use decimal arithmetic with php-rs

The built-in decimal extension targets PECL `decimal` 2.0.1. It provides
`Decimal\Number`, `Decimal\Decimal` and `Decimal\Rational` with correctly
rounded decimal arithmetic, operator overloading, and the same rounding
constants as the upstream extension.

The implementation is pure Rust on `num-bigint`. Coefficients that fit stay
in `i128`; larger coefficients are boxed `BigInt` values. Common divisions
produce their digits in chunks inside `u128`. Results keep the preferred
exponent defined by the General Decimal Arithmetic specification.
Working precision above 1,000,000 digits is accepted only when the exact
result fits in that cap; otherwise the operation raises
`OutOfRangeException`. Formatted output longer than 16 MiB is refused.

## Enable the extension

Build `php-cli` with the `ext-decimal` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-decimal
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri decimal
```

## Create and combine values

```php
<?php
use Decimal\Decimal;
use Decimal\Rational;

$price = Decimal::valueOf("19.99", 16);
$tax = $price->mul("0.0825")->round(2);
echo $price->add($tax), PHP_EOL;

$ratio = Rational::valueOf("1.5");
echo $ratio->add("0.25"), PHP_EOL;
```

`Decimal::valueOf()` accepts integers, decimal strings, `NAN`/`INF`, and other
`Decimal\Number` instances. Finite floats are rejected. Arithmetic uses the
minimum precision of the decimal operands and half-even rounding.

## Transcendentals

`sqrt` uses an exact integer square root. `ln`, `log10`, `exp` and
non-integer `pow` run in fixed-point integer arithmetic with guard digits and
retry with more digits when the result is close to a rounding boundary.
Requested precision above 10,000 digits is refused for these functions.
Integer powers are computed exactly when the result is of moderate size and
with guard digits otherwise.

## Known differences

- phpinfo reports a compatibility `libmpdec version` string. The runtime does
  not link libmpdec.
- Working precision is capped at 1,000,000 digits. Upstream `MAX_PRECISION` is
  still reported as `999999999999999999`. A precision above the cap succeeds
  only when the exact result fits; otherwise php-rs raises
  `OutOfRangeException` instead of computing the extra digits.
- Exponents are limited to ±1,000,000,000. `exp` and `pow` results beyond
  that range become `INF` or `0`.
- `Rational::rem()` and `Rational::mod()` are always exact. The reference
  can return a wrong value for operands with very many trailing zeros.
- Comparisons of a decimal with an `int` or `float` follow the reference and
  convert the decimal to `float` first. Comparisons of a decimal with a
  rational multiply at the decimal's digit count, matching the reference.
- Upstream PHPT coverage lives in the PECL `decimal` 2.0.1 tree. Run it with
  `scripts/phpt.py` against that `tests` directory.
- Arithmetic operators allocate a new object. The PECL extension reuses a
  uniquely referenced operand for `+=` and similar assignments, so object
  handle numbers in `debug_zval_dump()` can differ.
- `%` on a user subclass of `Decimal\Number` calls `mod()`. The reference
  build converts the object to `int` first and may emit a precision-loss
  deprecation.
- `pow` aims for correct rounding. The reference uses a bounded working
  precision for integer powers and can differ in the last digit.
