<?php
declare(strict_types=1);

function mapField(string $s): string {
    return strtr($s, "a\xff\0a", "b\0!z");
}

function joinFields(string $glue, array $parts): string {
    return implode($glue, $parts);
}

for ($i = 0; $i < 120; ++$i) {
    joinFields('::', [mapField("a\0x"), 'é']);
}
foreach ([...range(0, 18), 23, 24, 25, 31, 32, 33, 64, 129] as $n) {
    $log = '';
    for ($at = 0; $at <= $n; ++$at) {
        $s = str_repeat('.', $n);
        if ($at < $n) $s[$at] = "a\xff\0"[$at % 3];
        $log .= mapField($s) . mapField(strrev($s));
        $log .= parse_url('/' . $s, PHP_URL_PATH);
    }
    echo $n, ' ', crc32($log), "\n";
}

$v = "é\0";
$single = ['gone', &$v];
unset($single[0]);
$many = ['start' => 'α', &$v, null, true, 42, false, 'end' => "β\xff"];
foreach (["é\0", 'changed', 17] as $v) {
    foreach (['', "\0", '界', str_repeat('=', 70)] as $glue) {
        foreach ([[], $single, ['', 'é'], ['é', ''], ['', ''], ['x', &$v], $many] as $parts) {
            var_dump(bin2hex(joinFields($glue, $parts)));
        }
    }
}

foreach ([-1, 0, 1700000000] as $ts) {
    foreach (['UTC', 'Europe/Paris', 'UTC'] as $tz) {
        date_default_timezone_set($tz);
        $format = 'Y-m-d H:i:s e T';
        var_dump(date($format, $ts), date($format, $ts), gmdate($format, $ts));
    }
}
