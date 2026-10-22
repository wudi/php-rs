<?php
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
