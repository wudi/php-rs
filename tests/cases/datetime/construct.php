<?php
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
