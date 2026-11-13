<?php
// requires: intl
foreach ([
    'America/New_York' => [
        '1800-01-01 00:00', '2000-04-02 02:30', '2000-10-29 01:30',
        '2050-03-13 02:30', '2050-11-06 01:30',
    ],
    'Australia/Lord_Howe' => ['2050-01-01 00:00', '2050-04-03 01:45'],
    'Europe/London' => ['2050-03-27 00:59:59.999', '2050-03-27 01:00:00'],
    'US/Pacific' => ['1945-08-14 23:00', '2050-07-01 00:00'],
] as $id => $dates) {
    $zone = IntlTimeZone::createTimeZone($id);
    foreach ($dates as $date) {
        $time = new DateTimeImmutable($date, new DateTimeZone('UTC'));
        $millis = $time->getTimestamp() * 1000.0 + (int) $time->format('v');
        foreach ([false, true] as $local) {
            $zone->getOffset($millis, $local, $raw, $dst);
            echo "$id $date ", (int) $local, " $raw $dst\n";
        }
    }
}

foreach ([
    IntlTimeZone::createTimeZone('Europe/London'),
    IntlTimeZone::createTimeZone('GMT+04:00'),
    IntlTimeZone::getGMT(),
] as $zone) {
    foreach ([NAN, INF, -INF] as $millis) {
        $raw = $dst = -1;
        var_dump($zone->getOffset($millis, false, $raw, $dst), $raw, $dst);
        echo intl_get_error_message(), "\n", $zone->getErrorMessage(), "\n";
    }
}
