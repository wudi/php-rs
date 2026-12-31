#[test]
fn basic() {
    super::assert_php(
        r#"<?php
$ts = 1700000000; // 2023-11-14 22:13:20 UTC
echo date("Y-m-d H:i:s", $ts), "\n";
echo date("l jS F Y", $ts), "\n";
echo date("D M n j y g:i:a", $ts), "\n";
echo date("N w z L U", $ts), "\n";
echo date("c", $ts), "\n";
echo strtotime("2023-11-14 22:13:20"), "|", strtotime("2023-11-14"), "\n";
echo mktime(22, 13, 20, 11, 14, 2023), "\n";
echo date("t", $ts), "|", date("t", strtotime("2024-02-10")), "\n";
"#,
        r#"2023-11-14 22:13:20
Tuesday 14th November 2023
Tue Nov 11 14 23 10:13:pm
2 2 317 0 1700000000
2023-11-14T22:13:20+00:00
1700000000|1699920000
1700000000
30|29
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn construct() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("UTC");
foreach ([
    "2023-07-17 12:34:56", "@1696883232", "@1696883232.5", "Oct 13 1999",
    "last day of february 2024", "2008-02-01 12:00:00.123456",
    "1999-10-13 12:00:00 Europe/Paris", "1999-10-13T00:00:00+05:30",
] as $s) {
    $d = new DateTime($s);
    echo str_pad($s, 30), $d->format("Y-m-d H:i:s.u P T e U"), "\n";
}
// relative formats are resolved against a fixed base
$base = new DateTime("2010-01-31 12:00:00");
foreach ([
    "next Monday", "tomorrow", "+1 week 2 days", "first day of next month",
    "noon", "midnight", "3 tuesdays", "last monday of march 2024",
] as $s) {
    $d = new DateTime("2010-01-31 12:00:00");
    $d->modify($s);
    echo str_pad($s, 26), $d->format("Y-m-d H:i:s l"), "\n";
}
foreach (["", "not a date", "2023-13-45"] as $bad) {
    try {
        new DateTime($bad);
    } catch (Exception $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
"#,
        r#"2023-07-17 12:34:56           2023-07-17 12:34:56.000000 +00:00 UTC UTC 1689597296
@1696883232                   2023-10-09 20:27:12.000000 +00:00 GMT+0000 +00:00 1696883232
@1696883232.5                 2023-10-09 20:27:12.500000 +00:00 GMT+0000 +00:00 1696883232
Oct 13 1999                   1999-10-13 00:00:00.000000 +00:00 UTC UTC 939772800
last day of february 2024     2024-02-29 00:00:00.000000 +00:00 UTC UTC 1709164800
2008-02-01 12:00:00.123456    2008-02-01 12:00:00.123456 +00:00 UTC UTC 1201867200
1999-10-13 12:00:00 Europe/Paris1999-10-13 12:00:00.000000 +02:00 CEST Europe/Paris 939808800
1999-10-13T00:00:00+05:30     1999-10-13 00:00:00.000000 +05:30 GMT+0530 +05:30 939753000
next Monday               2010-02-01 00:00:00 Monday
tomorrow                  2010-02-01 00:00:00 Monday
+1 week 2 days            2010-02-09 12:00:00 Tuesday
first day of next month   2010-02-01 12:00:00 Monday
noon                      2010-01-31 12:00:00 Sunday
midnight                  2010-01-31 00:00:00 Sunday
3 tuesdays                2010-02-16 12:00:00 Tuesday
last monday of march 2024 2024-03-25 00:00:00 Monday
DateMalformedStringException: Failed to parse time string (not a date) at position 0 (n): The timezone could not be found in the database
DateMalformedStringException: Failed to parse time string (2023-13-45) at position 6 (3): Unexpected character
"#.as_bytes(),
        0,
    );
}

#[test]
fn dateinterval_subclass_add() {
    super::assert_php(
        r#"<?php
// Z_PARAM_OBJECT_OF_CLASS accepts any DateInterval subclass, not just the
// exact internal class. Carbon's CarbonInterval is the common case.
class MyInterval extends DateInterval {}
$d = new DateTime('2020-01-01 00:00:00');
$r = $d->add(new MyInterval('PT60S'));
var_dump($r === $d, $d->format('Y-m-d H:i:s'));

class MyDate extends DateTime {
    public function rawAdd(DateInterval $i): static {
        return parent::add($i);
    }
}
$m = new MyDate('2020-01-01 00:00:00');
$r = $m->rawAdd(new MyInterval('P1D'));
var_dump(get_class($r), $m->format('Y-m-d'));
"#,
        b"bool(true)\nstring(19) \"2020-01-01 00:01:00\"\nstring(6) \"MyDate\"\nstring(10) \"2020-01-02\"\n",
        0,
    );
}

#[test]
fn dateperiod_iterator() {
    super::assert_php(
        r#"<?php

class PeriodDate extends DateTime {}
class ImmutablePeriodDate extends DateTimeImmutable {}

class CustomDatePeriod extends DatePeriod
{
    public function getIterator(): Iterator
    {
        echo "custom iterator\n";
        return parent::getIterator();
    }
}

foreach ([new PeriodDate('2026-01-01 UTC'), new ImmutablePeriodDate('2026-01-01 UTC')] as $start) {
    foreach ([DatePeriod::class, CustomDatePeriod::class] as $class) {
        $period = new $class($start, new DateInterval('P1D'), 2);
        echo get_class($period->getStartDate()), "\n";
        foreach ($period as $key => $date) {
            printf("%d %s #%d %s\n", $key, get_class($date), spl_object_id($date), $date->format('Y-m-d'));
        }
        unset($date, $period);
    }
}

$bounded = new DatePeriod(
    new ImmutablePeriodDate('2026-01-01 UTC'),
    new DateInterval('P1D'),
    new DateTime('2026-01-03 UTC')
);
echo get_class($bounded->getEndDate()), "\n";
unset($bounded);

$period = new DatePeriod(new PeriodDate('2026-02-01 UTC'), new DateInterval('P1D'), 2);
$iterator = $period->getIterator();
$current = $iterator->current();
$weak = WeakReference::create($current);
unset($current);
var_dump($weak->get() !== null);
$current = $iterator->current();
var_dump($weak->get(), get_class($current), $current->format('Y-m-d'));
$weak = WeakReference::create($current);
unset($current);
$iterator->next();
var_dump($weak->get(), $iterator->current()->format('Y-m-d'));

$alternate = new class(new DateTime('2026-01-01 UTC'), new DateInterval('P1D'), 1) extends DatePeriod {
    public function getIterator(): Iterator
    {
        return new ArrayIterator([1, 2]);
    }
};
foreach ($alternate as &$value) {
    echo $value, "\n";
}
unset($value);

try {
    foreach ($period as &$value) {
    }
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
"#,
        r#"PeriodDate
0 DateTime #5 2026-01-01
1 DateTime #6 2026-01-02
2 DateTime #5 2026-01-03
PeriodDate
custom iterator
0 DateTime #7 2026-01-01
1 DateTime #8 2026-01-02
2 DateTime #7 2026-01-03
ImmutablePeriodDate
0 DateTimeImmutable #6 2026-01-01
1 DateTimeImmutable #4 2026-01-02
2 DateTimeImmutable #6 2026-01-03
ImmutablePeriodDate
custom iterator
0 DateTimeImmutable #5 2026-01-01
1 DateTimeImmutable #8 2026-01-02
2 DateTimeImmutable #5 2026-01-03
ImmutablePeriodDate
bool(true)
NULL
string(8) "DateTime"
string(10) "2026-02-01"
NULL
string(10) "2026-02-02"
1
2
An iterator cannot be used with foreach by reference
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dateperiod_iterator_consumers() {
    super::assert_php(
        r#"<?php

function delegatePeriod(Traversable $period): Generator
{
    yield from $period;
}

$start = new DateTime('2026-01-01 UTC');
$interval = new DateInterval('P1D');
$period = new DatePeriod($start, $interval, 2);
$generator = delegatePeriod($period);
foreach ($generator as $key => $date) {
    printf("%d %d %s\n", $key, spl_object_id($date), $date->format('Y-m-d'));
}
unset($date);

$second = new DatePeriod($start, $interval, 2);
echo implode(' ', array_map('spl_object_id', iterator_to_array($second))), "\n";

$aggregate = new class($period) implements IteratorAggregate {
    public function __construct(private DatePeriod $period) {}

    public function getIterator(): Traversable
    {
        return $this->period;
    }
};
foreach ($aggregate as $key => $date) {
    printf("%d %d %s\n", $key, spl_object_id($date), $date->format('Y-m-d'));
}

$override = new class(new DateTime('2026-01-01 UTC'), new DateInterval('P1D'), 1) extends DatePeriod {
    public function getIterator(): Iterator
    {
        return new ArrayIterator(['key' => 'override']);
    }
};
var_dump(iterator_to_array(delegatePeriod($override)));
var_dump(iterator_to_array($override));

$generated = iterator_to_array(delegatePeriod($period));
var_dump(array_map(static fn(DateTime $date) => $date->format('Y-m-d'), $generated));
var_dump(count(array_unique(array_map('spl_object_id', $generated))));
"#,
        r#"0 7 2026-01-01
1 8 2026-01-02
2 7 2026-01-03
8 9 10
0 8 2026-01-01
1 6 2026-01-02
2 8 2026-01-03
array(1) {
  ["key"]=>
  string(8) "override"
}
array(1) {
  ["key"]=>
  string(8) "override"
}
array(3) {
  [0]=>
  string(10) "2026-01-01"
  [1]=>
  string(10) "2026-01-02"
  [2]=>
  string(10) "2026-01-03"
}
int(3)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn diff_interval() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("UTC");
$a = new DateTime("2023-01-01 00:00:00");
$b = new DateTime("2024-03-15 12:30:45");
$i = $a->diff($b);
var_dump($i);
echo $i->format("%R%a days %yY %mM %dD %hH %iI %sS"), "\n";
echo $i->format("%r%a"), " ", $i->format("%%"), "\n";
$j = $b->diff($a);
echo $j->format("%R%a"), " ", $j->invert, "\n";
// DateInterval forms
foreach (["P1Y2M3DT4H5M6S", "P2W", "PT0S", "P1Y", "P1M", "PT1H"] as $spec) {
    $iv = new DateInterval($spec);
    echo str_pad($spec, 14), $iv->format("%y %m %d %h %i %s | %R%a"), "\n";
}
$x = DateInterval::createFromDateString("3 days 4 hours");
var_dump($x);
echo $x->format("%d %h %a"), "\n";
// adding intervals across a DST boundary
$ny = new DateTime("2023-03-11 12:00:00", new DateTimeZone("America/New_York"));
echo $ny->format("Y-m-d H:i:s T P"), "\n";
$ny->add(new DateInterval("P1D"));
echo $ny->format("Y-m-d H:i:s T P"), "\n";
$ny2 = new DateTime("2023-03-11 12:00:00", new DateTimeZone("America/New_York"));
$ny2->add(new DateInterval("PT24H"));
echo $ny2->format("Y-m-d H:i:s T P"), "\n";
"#,
        r#"object(DateInterval)#3 (10) {
  ["y"]=>
  int(1)
  ["m"]=>
  int(2)
  ["d"]=>
  int(14)
  ["h"]=>
  int(12)
  ["i"]=>
  int(30)
  ["s"]=>
  int(45)
  ["f"]=>
  float(0)
  ["invert"]=>
  int(0)
  ["days"]=>
  int(439)
  ["from_string"]=>
  bool(false)
}
+439 days 1Y 2M 14D 12H 30I 45S
439 %
-439 1
P1Y2M3DT4H5M6S1 2 3 4 5 6 | +(unknown)
P2W           0 0 14 0 0 0 | +(unknown)
PT0S          0 0 0 0 0 0 | +(unknown)
P1Y           1 0 0 0 0 0 | +(unknown)
P1M           0 1 0 0 0 0 | +(unknown)
PT1H          0 0 0 1 0 0 | +(unknown)
object(DateInterval)#5 (2) {
  ["from_string"]=>
  bool(true)
  ["date_string"]=>
  string(14) "3 days 4 hours"
}
3 4 (unknown)
2023-03-11 12:00:00 EST -05:00
2023-03-12 12:00:00 EDT -04:00
2023-03-12 13:00:00 EDT -04:00
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("UTC");
// parse failures report position and character, like the reference
foreach (["", "garbage", "2023-13-45", "not a date", "Sep 34"] as $s) {
    try {
        new DateTime($s);
    } catch (Exception $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
try {
    (new DateTime("2023-01-01"))->modify("");
} catch (Exception $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
// invalid timezone messages
foreach (["Not/AZone", "", "Europe/ZurichFoo", "2.5"] as $z) {
    try {
        new DateTimeZone($z);
    } catch (Exception $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
// unconstructed objects
class MyDate extends DateTime {
    public function __construct() {}
}
$m = new MyDate();
foreach ([
    fn() => $m->format("Y"),
    fn() => $m->getTimestamp(),
    fn() => $m->getTimezone(),
    fn() => serialize($m),
    fn() => $m->diff(new DateTime()),
] as $f) {
    try { var_dump($f()); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
// DateInterval / DatePeriod argument errors
try { new DateInterval("garbage"); } catch (Exception $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { new DatePeriod("not-an-interval"); } catch (Exception $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { new DatePeriod(new DateTime(), new DateInterval("P1D"), 0); }
catch (Exception $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
var_dump(checkdate(2, 29, 2024), checkdate(2, 30, 2024), checkdate(13, 1, 2020));
"#,
        r#"DateMalformedStringException: Failed to parse time string (garbage) at position 0 (g): The timezone could not be found in the database
DateMalformedStringException: Failed to parse time string (2023-13-45) at position 6 (3): Unexpected character
DateMalformedStringException: Failed to parse time string (not a date) at position 0 (n): The timezone could not be found in the database
DateMalformedStringException: Failed to parse time string (Sep 34) at position 4 (3): Unexpected character
DateMalformedStringException: DateTime::modify(): Failed to parse time string () at position 0 ( ): Empty string
DateInvalidTimeZoneException: DateTimeZone::__construct(): Unknown or bad timezone (Not/AZone)
DateInvalidTimeZoneException: DateTimeZone::__construct(): Unknown or bad timezone ()
DateInvalidTimeZoneException: DateTimeZone::__construct(): Unknown or bad timezone (Europe/ZurichFoo)
DateInvalidTimeZoneException: DateTimeZone::__construct(): Unknown or bad timezone (2.5)
DateObjectError: Object of type MyDate (inheriting DateTime) has not been correctly initialized by calling parent::__construct() in its constructor
DateObjectError: Object of type MyDate (inheriting DateTime) has not been correctly initialized by calling parent::__construct() in its constructor
DateObjectError: Object of type MyDate (inheriting DateTime) has not been correctly initialized by calling parent::__construct() in its constructor
DateObjectError: Object of type MyDate (inheriting DateTime) has not been correctly initialized by calling parent::__construct() in its constructor
DateObjectError: Object of type MyDate (inheriting DateTime) has not been correctly initialized by calling parent::__construct() in its constructor
DateMalformedIntervalStringException: Unknown or bad format (garbage)

Deprecated: Calling DatePeriod::__construct(string $isostr, int $options = 0) is deprecated, use DatePeriod::createFromISO8601String() instead in /case.php on line 40
DateMalformedPeriodStringException: Unknown or bad format (not-an-interval)
DateMalformedPeriodStringException: DatePeriod::__construct(): Recurrence count must be greater or equal to 1 and lower than 2147483640
bool(true)
bool(false)
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn format_and_mutate() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("Europe/Amsterdam");
$d = new DateTime("2023-11-14 22:13:20");
// the whole format-char set
foreach (str_split("dDjlNSwzWFmMntLoXxYyaABgGhHisuveIOPpTZcrU") as $c) {
    echo $c, "=[", $d->format($c), "]\n";
}
echo $d->format("\\Y\\m\\d Y-m-d"), "\n";
echo $d->format(""), "|\n";
// constants
echo DateTime::ATOM, " ", DateTime::COOKIE, " ", DateTime::ISO8601, " ",
    DateTime::RFC2822, " ", DateTime::RSS, " ", DateTime::W3C, "\n";
echo DATE_ATOM == DateTimeInterface::ATOM ? "same\n" : "diff\n";
// accessors
echo $d->getTimestamp(), " ", $d->getOffset(), " ", $d->getTimezone()->getName(), "\n";
var_dump($d->format("u"), $d->getMicrosecond());
// mutation
$m = clone $d;
echo $m->setDate(2020, 2, 29)->format("Y-m-d H:i:s"), "\n";
echo $m->setTime(1, 2, 3, 456789)->format("Y-m-d H:i:s.u"), "\n";
echo $m->setISODate(2021, 1, 7)->format("Y-m-d H:i:s"), "\n";
echo $m->setTimestamp(0)->format("Y-m-d H:i:s e"), "\n";
echo $m->setTimezone(new DateTimeZone("Asia/Tokyo"))->format("Y-m-d H:i:s e"), "\n";
$imm = new DateTimeImmutable("2023-11-14 22:13:20");
echo $imm->modify("+1 day")->format("Y-m-d"), " ", $imm->format("Y-m-d"), "\n";
echo $imm->add(new DateInterval("P1M2DT3H"))->format("Y-m-d H:i:s"), "\n";
echo $imm->sub(new DateInterval("P1M2DT3H"))->format("Y-m-d H:i:s"), "\n";
var_dump($d);
"#,
        r#"d=[14]
D=[Tue]
j=[14]
l=[Tuesday]
N=[2]
S=[th]
w=[2]
z=[317]
W=[46]
F=[November]
m=[11]
M=[Nov]
n=[11]
t=[30]
L=[0]
o=[2023]
X=[+2023]
x=[2023]
Y=[2023]
y=[23]
a=[pm]
A=[PM]
B=[925]
g=[10]
G=[22]
h=[10]
H=[22]
i=[13]
s=[20]
u=[000000]
v=[000]
e=[Europe/Amsterdam]
I=[0]
O=[+0100]
P=[+01:00]
p=[+01:00]
T=[CET]
Z=[3600]
c=[2023-11-14T22:13:20+01:00]
r=[Tue, 14 Nov 2023 22:13:20 +0100]
U=[1699996400]
Ymd 2023-11-14
|
Y-m-d\TH:i:sP l, d-M-Y H:i:s T Y-m-d\TH:i:sO D, d M Y H:i:s O D, d M Y H:i:s O Y-m-d\TH:i:sP
same
1699996400 3600 Europe/Amsterdam
string(6) "000000"
int(0)
2020-02-29 22:13:20
2020-02-29 01:02:03.456789
2021-01-10 01:02:03
1970-01-01 01:00:00 Europe/Amsterdam
1970-01-01 09:00:00 Asia/Tokyo
2023-11-15 2023-11-14
2023-12-17 01:13:20
2023-10-12 19:13:20
object(DateTime)#1 (3) {
  ["date"]=>
  string(26) "2023-11-14 22:13:20.000000"
  ["timezone_type"]=>
  int(3)
  ["timezone"]=>
  string(16) "Europe/Amsterdam"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn offset_over_99_hours() {
    super::assert_php(
        r#"<?php
// Pinned php-src snprintf's a timezone offset into sizeof("+05:00").
// A 100-hour offset therefore keeps the NUL inside the reported length.
// Format "e" uses a larger buffer and keeps the full text.
$d = DateTime::createFromFormat('O', '+9999');
var_dump($d->getTimezone()->getName());
var_dump($d->format('e'));
var_dump($d->format('P'));
$n = DateTime::createFromFormat('O', '-9999');
var_dump($n->getTimezone()->getName());
$ok = DateTime::createFromFormat('O', '+0200');
var_dump($ok->getTimezone()->getName());
"#,
        b"string(7) \"+100:3\0\"\nstring(7) \"+100:39\"\nstring(7) \"+100:39\"\nstring(7) \"-100:3\0\"\nstring(6) \"+02:00\"\n",
        0,
    );
}

#[test]
fn parse_and_serialize() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("UTC");
// createFromFormat
$d = DateTime::createFromFormat("Y-m-d H:i:s", "2023-07-17 12:34:56");
echo $d->format("Y-m-d H:i:s e"), "\n";
$e = DateTimeImmutable::createFromFormat("!Y-m-d", "2020-02-29");
echo $e->format("Y-m-d H:i:s"), "\n";
var_dump(DateTime::createFromFormat("Y-m-d", "nope"));
$z = DateTime::createFromFormat("Y-m-d H:i:s", "2023-07-17 12:34:56", new DateTimeZone("Europe/Paris"));
echo $z->format("Y-m-d H:i:s e"), "\n";
echo DateTime::createFromFormat("U", "1696883232")->format("c"), "\n";
echo DateTime::createFromFormat("D, d M Y H:i:s O", "Mon, 09 Oct 2023 20:27:12 +0000")->format("c"), "\n";
// timestamp constructors
echo DateTime::createFromTimestamp(1696883232)->format("Y-m-d H:i:s e"), "\n";
echo DateTimeImmutable::createFromTimestamp(1696883232.5)->format("Y-m-d H:i:s.u e"), "\n";
// serialization round-trips
foreach ([
    new DateTime("2020-01-01 00:00:00", new DateTimeZone("UTC")),
    new DateTimeZone("Asia/Tokyo"),
    new DateInterval("P1Y2M3DT4H5M6S"),
    DateInterval::createFromDateString("3 days"),
] as $o) {
    $s = serialize($o);
    echo $s, "\n";
    var_dump(unserialize($s));
}
// diff of a period
$p = new DatePeriod(new DateTime("2020-01-01"), new DateInterval("P1D"), 3);
var_dump($p);
foreach ($p as $k => $v) {
    echo $k, " ", $v->format("Y-m-d"), "\n";
}
foreach (new DatePeriod(new DateTime("2020-01-01"), new DateInterval("P1M"), new DateTime("2020-04-01")) as $v) {
    echo $v->format("Y-m-d"), "\n";
}
"#,
        r#"2023-07-17 12:34:56 UTC
2020-02-29 00:00:00
bool(false)
2023-07-17 12:34:56 Europe/Paris
2023-10-09T20:27:12+00:00
2023-10-09T20:27:12+00:00
2023-10-09 20:27:12 +00:00
2023-10-09 20:27:12.500000 +00:00
O:8:"DateTime":3:{s:4:"date";s:26:"2020-01-01 00:00:00.000000";s:13:"timezone_type";i:3;s:8:"timezone";s:3:"UTC";}
object(DateTime)#8 (3) {
  ["date"]=>
  string(26) "2020-01-01 00:00:00.000000"
  ["timezone_type"]=>
  int(3)
  ["timezone"]=>
  string(3) "UTC"
}
O:12:"DateTimeZone":2:{s:13:"timezone_type";i:3;s:8:"timezone";s:10:"Asia/Tokyo";}
object(DateTimeZone)#8 (2) {
  ["timezone_type"]=>
  int(3)
  ["timezone"]=>
  string(10) "Asia/Tokyo"
}
O:12:"DateInterval":10:{s:1:"y";i:1;s:1:"m";i:2;s:1:"d";i:3;s:1:"h";i:4;s:1:"i";i:5;s:1:"s";i:6;s:1:"f";d:0;s:6:"invert";i:0;s:4:"days";b:0;s:11:"from_string";b:0;}
object(DateInterval)#8 (10) {
  ["y"]=>
  int(1)
  ["m"]=>
  int(2)
  ["d"]=>
  int(3)
  ["h"]=>
  int(4)
  ["i"]=>
  int(5)
  ["s"]=>
  int(6)
  ["f"]=>
  float(0)
  ["invert"]=>
  int(0)
  ["days"]=>
  bool(false)
  ["from_string"]=>
  bool(false)
}
O:12:"DateInterval":2:{s:11:"from_string";b:1;s:11:"date_string";s:6:"3 days";}
object(DateInterval)#8 (2) {
  ["from_string"]=>
  bool(true)
  ["date_string"]=>
  string(6) "3 days"
}
object(DatePeriod)#6 (7) {
  ["start"]=>
  object(DateTime)#3 (3) {
    ["date"]=>
    string(26) "2020-01-01 00:00:00.000000"
    ["timezone_type"]=>
    int(3)
    ["timezone"]=>
    string(3) "UTC"
  }
  ["current"]=>
  NULL
  ["end"]=>
  NULL
  ["interval"]=>
  object(DateInterval)#5 (10) {
    ["y"]=>
    int(0)
    ["m"]=>
    int(0)
    ["d"]=>
    int(1)
    ["h"]=>
    int(0)
    ["i"]=>
    int(0)
    ["s"]=>
    int(0)
    ["f"]=>
    float(0)
    ["invert"]=>
    int(0)
    ["days"]=>
    bool(false)
    ["from_string"]=>
    bool(false)
  }
  ["recurrences"]=>
  int(4)
  ["include_start_date"]=>
  bool(true)
  ["include_end_date"]=>
  bool(false)
}
0 2020-01-01
1 2020-01-02
2 2020-01-03
3 2020-01-04
2020-01-01
2020-02-01
2020-03-01
"#.as_bytes(),
        0,
    );
}

#[test]
fn strtotime() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("UTC");
// strtotime over a fixed base date (relative keywords are base-dependent)
$base = 1700000000; // 2023-11-14 22:13:20 UTC
foreach ([
    "now", "today", "tomorrow", "yesterday", "midnight", "noon",
    "+1 day", "-1 week", "+3 months", "next Monday", "last Friday",
    "first day of next month", "last day of this month", "monday this week",
    "2023-11-14", "14 November 2023", "Nov 14 2023 10:00", "2023-11-14 10:00:00 UTC",
    "@1696883232", "2000-01-01T00:00:00+02:00", "10:30", "10:30:45",
    "March 15", "15 March", "back of 7", "front of 7",
    "+1 week 2 days 4 hours", "2 days ago", "next year", "last month",
] as $s) {
    $r = strtotime($s, $base);
    echo str_pad($s, 28), var_export($r, true), " ", $r === false ? "" : gmdate("Y-m-d H:i:s", $r), "\n";
}
foreach (["garbage!!", "", "2023-02-30"] as $bad) {
    echo "[", $bad, "] ", var_export(strtotime($bad, $base), true), "\n";
}
// relative date mutation
$d = new DateTime("2023-01-31 12:00:00");
foreach (["+1 month", "last day of next month", "first monday of january 2024"] as $s) {
    $c = clone $d;
    echo str_pad($s, 30), $c->modify($s)->format("Y-m-d H:i:s l"), "\n";
}
var_dump(date_parse("2023-11-14 22:13:20.123456 Europe/Amsterdam"));
"#,
        r#"now                         1700000000 2023-11-14 22:13:20
today                       1699920000 2023-11-14 00:00:00
tomorrow                    1700006400 2023-11-15 00:00:00
yesterday                   1699833600 2023-11-13 00:00:00
midnight                    1699920000 2023-11-14 00:00:00
noon                        1699963200 2023-11-14 12:00:00
+1 day                      1700086400 2023-11-15 22:13:20
-1 week                     1699395200 2023-11-07 22:13:20
+3 months                   1707948800 2024-02-14 22:13:20
next Monday                 1700438400 2023-11-20 00:00:00
last Friday                 1699574400 2023-11-10 00:00:00
first day of next month     1701468800 2023-12-01 22:13:20
last day of this month      1701382400 2023-11-30 22:13:20
monday this week            1699833600 2023-11-13 00:00:00
2023-11-14                  1699920000 2023-11-14 00:00:00
14 November 2023            1699920000 2023-11-14 00:00:00
Nov 14 2023 10:00           1699956000 2023-11-14 10:00:00
2023-11-14 10:00:00 UTC     1699956000 2023-11-14 10:00:00
@1696883232                 1696883232 2023-10-09 20:27:12
2000-01-01T00:00:00+02:00   946677600 1999-12-31 22:00:00
10:30                       1699957800 2023-11-14 10:30:00
10:30:45                    1699957845 2023-11-14 10:30:45
March 15                    1678838400 2023-03-15 00:00:00
15 March                    1678838400 2023-03-15 00:00:00
back of 7                   1699946100 2023-11-14 07:15:00
front of 7                  1699944300 2023-11-14 06:45:00
+1 week 2 days 4 hours      1700792000 2023-11-24 02:13:20
2 days ago                  1699827200 2023-11-12 22:13:20
next year                   1731622400 2024-11-14 22:13:20
last month                  1697321600 2023-10-14 22:13:20
[garbage!!] false
[] false
[2023-02-30] 1677715200
+1 month                      2023-03-03 12:00:00 Friday
last day of next month        2023-02-28 12:00:00 Tuesday
first monday of january 2024  2024-01-01 00:00:00 Monday
array(14) {
  ["year"]=>
  int(2023)
  ["month"]=>
  int(11)
  ["day"]=>
  int(14)
  ["hour"]=>
  int(22)
  ["minute"]=>
  int(13)
  ["second"]=>
  int(20)
  ["fraction"]=>
  float(0.123456)
  ["warning_count"]=>
  int(0)
  ["warnings"]=>
  array(0) {
  }
  ["error_count"]=>
  int(0)
  ["errors"]=>
  array(0) {
  }
  ["is_localtime"]=>
  bool(true)
  ["zone_type"]=>
  int(3)
  ["tz_id"]=>
  string(16) "Europe/Amsterdam"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn timezone_dst() {
    super::assert_php(
        r#"<?php
date_default_timezone_set("UTC");
// named zones, offsets and abbreviations
foreach (["UTC", "Europe/Amsterdam", "America/New_York", "Asia/Kolkata", "+05:30", "-08:00", "CEST"] as $z) {
    $tz = new DateTimeZone($z);
    $d = new DateTime("2023-07-01 12:00:00", $tz);
    echo str_pad($z, 20), $tz->getName(), " | ", $d->format("Y-m-d H:i:s T P e U"), "\n";
}
// DST boundary: 2023-03-26 02:00 CET -> CEST in Amsterdam
foreach (["Europe/Amsterdam", "America/New_York"] as $zone) {
    $tz = new DateTimeZone($zone);
    foreach (["2023-03-25 12:00:00", "2023-03-26 01:59:59", "2023-03-26 03:00:00",
              "2023-10-29 01:59:59", "2023-11-05 01:30:00"] as $s) {
        $d = new DateTime($s, $tz);
        echo str_pad($zone, 18), $s, " -> ", $d->format("Y-m-d H:i:s T P U"), "\n";
    }
    echo "-- transitions around 2023 --\n";
    foreach ($tz->getTransitions(strtotime("2023-01-01"), strtotime("2023-12-31")) as $t) {
        echo $t["ts"], " ", $t["time"], " ", $t["offset"], " ", $t["isdst"] ? 1 : 0, " ", $t["abbr"], "\n";
    }
}
$tz = new DateTimeZone("America/New_York");
echo $tz->getOffset(new DateTime("2023-07-01")), " ", $tz->getOffset(new DateTime("2023-01-01")), "\n";
// invalid zone
try {
    new DateTimeZone("Not/AZone");
} catch (Exception $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
echo timezone_version_get(), "\n";
"#,
        r#"UTC                 UTC | 2023-07-01 12:00:00 UTC +00:00 UTC 1688212800
Europe/Amsterdam    Europe/Amsterdam | 2023-07-01 12:00:00 CEST +02:00 Europe/Amsterdam 1688205600
America/New_York    America/New_York | 2023-07-01 12:00:00 EDT -04:00 America/New_York 1688227200
Asia/Kolkata        Asia/Kolkata | 2023-07-01 12:00:00 IST +05:30 Asia/Kolkata 1688193000
+05:30              +05:30 | 2023-07-01 12:00:00 GMT+0530 +05:30 +05:30 1688193000
-08:00              -08:00 | 2023-07-01 12:00:00 GMT-0800 -08:00 -08:00 1688241600
CEST                CEST | 2023-07-01 12:00:00 CEST +02:00 CEST 1688205600
Europe/Amsterdam  2023-03-25 12:00:00 -> 2023-03-25 12:00:00 CET +01:00 1679742000
Europe/Amsterdam  2023-03-26 01:59:59 -> 2023-03-26 01:59:59 CET +01:00 1679792399
Europe/Amsterdam  2023-03-26 03:00:00 -> 2023-03-26 03:00:00 CEST +02:00 1679792400
Europe/Amsterdam  2023-10-29 01:59:59 -> 2023-10-29 01:59:59 CEST +02:00 1698537599
Europe/Amsterdam  2023-11-05 01:30:00 -> 2023-11-05 01:30:00 CET +01:00 1699144200
-- transitions around 2023 --
1672531200 2023-01-01T00:00:00+00:00 3600 0 CET
1679792400 2023-03-26T01:00:00+00:00 7200 1 CEST
1698541200 2023-10-29T01:00:00+00:00 3600 0 CET
America/New_York  2023-03-25 12:00:00 -> 2023-03-25 12:00:00 EDT -04:00 1679760000
America/New_York  2023-03-26 01:59:59 -> 2023-03-26 01:59:59 EDT -04:00 1679810399
America/New_York  2023-03-26 03:00:00 -> 2023-03-26 03:00:00 EDT -04:00 1679814000
America/New_York  2023-10-29 01:59:59 -> 2023-10-29 01:59:59 EDT -04:00 1698559199
America/New_York  2023-11-05 01:30:00 -> 2023-11-05 01:30:00 EDT -04:00 1699162200
-- transitions around 2023 --
1672531200 2023-01-01T00:00:00+00:00 -18000 0 EST
1678604400 2023-03-12T07:00:00+00:00 -14400 1 EDT
1699164000 2023-11-05T06:00:00+00:00 -18000 0 EST
-14400 -18000
DateInvalidTimeZoneException: DateTimeZone::__construct(): Unknown or bad timezone (Not/AZone)
2026.6
"#
        .as_bytes(),
        0,
    );
}
