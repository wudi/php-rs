<?php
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
