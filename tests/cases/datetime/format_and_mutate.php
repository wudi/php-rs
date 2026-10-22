<?php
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
