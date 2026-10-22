<?php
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
