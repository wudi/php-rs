<?php
declare(strict_types=1);

$zoneFormat = 'Y-m-d H:i:s T e I O P p Z U';
foreach (['UTC', 'America/New_York', 'Asia/Kathmandu', 'UTC'] as $name) {
    date_default_timezone_set($name);
    // Reuse a timestamp across zone changes, then cross a DST transition.
    echo date($zoneFormat, -1), "\n";
    foreach ([-1, 0, 951782400, 1710053999, 1710054000] as $ts) {
        foreach ([$zoneFormat, 'D, d M Y H:i:s', 'c r', "Y\\m\0\\T\\\\?", "Y\\", '', str_repeat('r', 6)] as $fmt) {
            foreach (['date', 'gmdate'] as $fn) {
                $first = $fn($fmt, $ts);
                $second = $fn($fmt, $ts);
                if ($first !== '') {
                    $first[0] = '!';
                }
                echo bin2hex($second), "\n";
            }
        }
    }
    echo date($zoneFormat, -1), "\n";
}

foreach (['-0001-01-01', '0000-02-29', '1900-03-01', '2000-02-29', '2021-01-01', '+10000-12-31'] as $day) {
    foreach (['UTC', '+05:45', '-03:30', 'EDT', 'Australia/Lord_Howe'] as $zone) {
        $date = new DateTime("$day 00:09:02.004056 $zone");
        $copy = DateTimeImmutable::createFromMutable($date);
        $date->setTime(12, 0, 1, 987654);
        foreach ([$date, $copy] as $value) {
            foreach (['Y y x X c r', 'L t j S z D l N w o-W o W', 'g G h H a A i s u v B U',
                      'e I O P p T Z', '\D \e \T \p', "q?\0\xff\\", ''] as $fmt) {
                echo bin2hex($value->format($fmt)), ' ', bin2hex(date_format($value, $fmt)), "\n";
            }
        }
    }
}
foreach (['2023-02-29', 'bad', '2000-02-29 trailing'] as $text) {
    $value = DateTimeImmutable::createFromFormat('!Y-m-d', $text);
    var_dump($value ? $value->format('Y-m-d') : false, DateTimeImmutable::getLastErrors());
}
