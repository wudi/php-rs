<?php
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
