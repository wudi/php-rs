<?php
declare(strict_types=1);

// The suffix starts at the first percent or, for form decoding, plus.
foreach ([0, 257] as $prefix) {
    foreach ([127, 128, 129] as $size) {
        $s = str_repeat('p', $prefix) . str_pad('%00%Ff+%2B%2520%GG', $size - 2, '.') . '%a';
        echo bin2hex(rawurldecode($s)), "\n", bin2hex(urldecode($s)), "\n";
    }
}

foreach ([
    'https://a%40b:p%2Bq@[::1]:8080/Europe%2FBerlin?2024-03-31+01%3A00%3A00.000000Z#',
    '//example.org/America%2FNew_York?2024-11-03+05:59:59.999999Z',
    '/Asia%2FKathmandu?1969-12-31+23:59:59.999999%2B00:00',
] as $url) {
    $parts = parse_url($url);
    var_dump($parts);
    $zone = new DateTimeZone(rawurldecode(substr($parts['path'], 1)));
    $date = new DateTimeImmutable(urldecode($parts['query']));
    foreach (['-1 microsecond', '+0 seconds', '+1 microsecond'] as $delta) {
        echo $date->modify($delta)->setTimezone($zone)->format('Y-m-d H:i:s.u P T U'), "\n";
    }
}
