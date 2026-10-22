<?php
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
