//! Observations from PHP 8.5 with the decimal 2.0.1 extension under -n.

#[test]
fn arithmetic() {
    super::Case::new("decimal/arithmetic.php", r#"<?php
use Decimal\Decimal;
use Decimal\Rational;

function show(Decimal $d): void
{
    echo $d->toScientific(), "\n";
}

$d = fn($v, $p = 34) => Decimal::valueOf($v, $p);

// Rounding carries into a new leading digit.
show($d("9.99", 3)->add("0.009"));
show($d("3", 5)->div("0.3000001"));

// Preferred exponents.
show($d("1.5")->add("0.000"));
show($d("1.5", 5)->add("0E-20"));
show($d("1.00")->div(2));
show($d("0.00")->div(3));
show($d("999.5", 3)->div(1));
show($d("4.00")->sqrt());
show($d("0.00")->sqrt());
show($d("-0")->sqrt());
show($d("2.0")->pow(3));
show(Rational::valueOf("1.9999999")->toDecimal(5));
show(Rational::valueOf("1999999")->div(200000)->toDecimal(6));
echo Rational::valueOf(100)->toScientific(), "\n";

show($d("12345.60", 3)->trim());

// Remainders.
show($d("1E+35")->rem(7));
show($d("99999", 5)->rem(1));
show($d("1E+5", 5)->rem(1));
show($d("0")->rem("1.00"));
show($d(1)->rem("5.00"));
show($d("1E+35")->mod(7));
show($d(7)->mod("0.5"));
show($d(7)->mod(INF));
echo Rational::valueOf("123456789012345678901234567890123456789")->mod("100000000000000000000000000000000000000"), "\n";
echo Rational::valueOf(7)->mod("0.5"), "\n";

// Logarithms near one and exponentials.
show($d("0.9999999999999999999999999999999999")->ln());
show($d("0.9999999999999999999999999999999999")->log10());
show($d("1.000000000000000000000000000000001")->ln());
show($d("1E+123", 2)->log10());
show($d("-1E-50")->exp());
show($d("123456.789")->exp());
show($d("-123456.789")->exp());
show($d("7", 200)->ln());
show($d("7", 200)->exp());

// Powers.
show($d(3, 5)->pow(-3));
show($d(2)->pow(100000));
show($d(2)->pow(-100000));
show($d("1E-100")->pow("0.3"));
show($d("1E+400")->pow("0.3"));
show($d(8)->pow("-1.5"));
show($d(1)->pow(INF));
show($d("-0")->pow(3));
show($d("-0")->pow(-3));
show($d("1.0001")->pow("12345.678"));
"#)
        .check(r#"1.00E+1
1.0000E+1
1.500E+0
1.5000E+0
5.0E-1
0E-2
1.00E+3
2.0E+0
0E-1
NAN
8.000E+0
2.0000E+0
1.00000E+1
1E+2
1.23E+4
NAN
0E+0
NAN
0E-2
1.00E+0
NAN
NAN
NAN
23456789012345678901234567890123456789
NAN
-1.000000000000000000000000000000000E-34
-4.342944819032518276511289189166051E-35
9.999999999999999999999999999999995E-34
1.2E+2
1.000000000000000000000000000000000E+0
4.001438939263081757098247170740967E+53616
2.499100986367077516296591074571679E-53617
1.9459101490553133051053527434431797296370847295818611884593901499375798627520692677876584985878715269930616942058511409117237522576777868431489580951639007759078244681042747833822593490084673744125050E+0
1.0966331584284585992637202382881214324422191348336131437827392407761217693312331290224785687872498438842036343327352066035954661870068458909230361015801980016571880730472978757244970161287163575698896E+3
3.7037E-2
9.990020930143845079440327643300336E+30102
1.000998903798694166816264713193306E-30103
1.000000000000000000000000000000000E-30
1.000000000000000000000000000000000E+120
4.419417382415922027505277263155306E-2
1.000000000000000000000000000000000E+0
-0E+0
-INF
3.436680641433237995328116346023276E+0
"#.as_bytes(), 0);
}

#[test]
fn basic() {
    super::Case::new(
        "decimal/basic.php",
        r#"<?php
use Decimal\Decimal;
use Decimal\Rational;

var_dump(extension_loaded('decimal'));
var_dump(Decimal::DEFAULT_PRECISION, Decimal::MAX_PRECISION);
echo Decimal::valueOf("1.2300"), "\n";
echo Decimal::valueOf("0.1")->add("0.2"), "\n";
echo Decimal::valueOf(1)->div(3), "\n";
echo Rational::valueOf("1.5"), "\n";
echo Rational::valueOf("0.1")->add("0.2"), "\n";
var_dump((string) Decimal::valueOf("-0"));
var_dump(Decimal::valueOf("1.235")->round(2)->toString());
var_dump(serialize(Decimal::valueOf("1234.5678E+9", 42)));

try {
    Decimal::valueOf(1.5);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    Decimal::valueOf(1) / 0;
} catch (DivisionByZeroError $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"bool(true)
int(34)
int(999999999999999999)
1.2300
0.3
0.3333333333333333333333333333333333
3/2
3/10
string(2) "-0"
string(4) "1.24"
string(81) "O:15:"Decimal\Decimal":2:{s:5:"value";s:13:"1.2345678E+12";s:9:"precision";i:42;}"
Decimal\Decimal::valueOf() expected parameter 1 to be a decimal number, string, or integer
Division by zero
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::Case::new(
        "decimal/errors.php",
        r#"<?php
use Decimal\Decimal;

function caught(callable $fn): void
{
    try {
        $fn();
        echo "no-throw\n";
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

caught(fn() => Decimal::valueOf(" 1"));
caught(fn() => Decimal::valueOf(0, 0));
caught(fn() => (int) Decimal::valueOf("1E+1000"));
caught(fn() => (float) Decimal::valueOf("1E-1000"));
caught(fn() => Decimal::valueOf(NAN)->toInt());

$d = Decimal::valueOf(0);
@$d->missing = 1;
var_dump($d->missing);
"#,
    )
    .check(
        r#"DomainException: Failed to parse string as decimal: " 1"
OutOfRangeException: Decimal precision out of range
OverflowException: Integer overflow
UnderflowException: Floating point underflow
RuntimeException: Converting NaN or Infinity to integer is undefined

Notice: Object properties are not supported in Standard input code on line 22
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn regressions() {
    super::Case::new("decimal/regressions.php", r#"<?php
use Decimal\Decimal;
use Decimal\Rational;

echo Decimal::valueOf("1E+3")->isOdd() ? "odd\n" : "even\n";
echo Decimal::valueOf("1E+3")->isEven() ? "even\n" : "odd\n";
echo Decimal::valueOf("1e34")->rem(7), "\n";
echo Decimal::valueOf("1e20")->rem(7), "\n";
echo Decimal::valueOf("1e600000") > Decimal::valueOf("1e-600000") ? "gt\n" : "le\n";
echo Decimal::valueOf("1")->add("1E-100"), "\n";
echo Decimal::valueOf("1.23")->round(-100), "\n";
echo Decimal::valueOf("1e-100")->sqrt(), "\n";
echo Decimal::valueOf("1e100")->sqrt(), "\n";
echo Decimal::valueOf(2)->sqrt(), "\n";
echo Decimal::valueOf(-2)->pow(3), "\n";
echo Decimal::valueOf(-2)->pow(10), "\n";
echo Decimal::valueOf(4)->pow("2.5"), "\n";
echo Decimal::valueOf(2, 80)->sqrt(), "\n";
echo Rational::valueOf("1E-1000"), "\n";
echo Decimal::valueOf("9007199254740993") == "9007199254740992" ? "str-eq\n" : "str-ne\n";
echo Decimal::valueOf("9007199254740993") == 9007199254740992 ? "int-eq\n" : "int-ne\n";

try {
    Decimal::valueOf("1.23")->round(PHP_INT_MIN);
    echo "round-min-ok\n";
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

"#)
        .check(r#"even
even
4
2
gt
1.000000000000000000000000000000000
0
0.00000000000000000000000000000000000000000000000001
100000000000000000000000000000000000000000000000000
1.414213562373095048801688724209698
-8
1024
32.00000000000000000000000000000000
1.4142135623730950488016887242096980785696718753769480731766797379907324784621070
1/10000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000
str-ne
int-eq
RuntimeException: Failed to round decimal - exponent out of range
"#.as_bytes(), 0);
}
