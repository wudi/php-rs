<?php
declare(strict_types=1);

// Query decoding treats '+' as a space. Percent-encoded signed offsets
// must survive parsing and a conversion across a UTC day boundary.
foreach ([
    'https://[::1]:8443/a%00b?at=2024-02-29T23%3A59%3A59.123456%2B05%3A45#',
    'http://user:p%40ss@example.org:80/a+b?at=1969-12-31T23:59:59.999999-00:30',
    '/a+b?',
    '/%FF?x=+%2B',
] as $url) {
    $parts = parse_url($url);
    var_dump($parts, bin2hex(rawurldecode($parts['path'])));
    parse_str($parts['query'], $params);
    var_dump($params);
    if (isset($params['at'])) {
        $date = new DateTimeImmutable($params['at']);
        $utc = $date->setTimezone(new DateTimeZone('UTC'));
        echo json_encode([$date->format('Y-m-d\TH:i:s.uP U'), $utc->format('Y-m-d\TH:i:s.uP U')]), "\n";
    }
}
