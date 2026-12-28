<?php
declare(strict_types=1);

function joinedFields(string $glue, array $fields): string {
    return bin2hex(implode($glue, $fields));
}

for ($i = 0; $i < 120; ++$i) {
    joinedFields(', ', ['one', 'two']);
}
$ref = 'a';
$single = ['remove', &$ref];
unset($single[0]);
foreach (['', "\0", "é", "\xff"] as $ref) {
    var_dump(joinedFields("\0:", $single), joinedFields($ref, []));
}

// Include the separators in the staged prefix, even around empty fields.
foreach (['', ':', "é", "\0|\xff"] as $glue) {
    foreach ([127, 128, 129] as $prefix) {
        $parts = ['head' => str_repeat('a', $prefix - 2 * strlen($glue)), 4 => 'drop', 9 => '', 'end' => str_repeat("β\0", 50)];
        unset($parts[4]);
        var_dump(joinedFields($glue, $parts));
    }
}
var_dump(joinedFields('', ['', '']), joinedFields(str_repeat('=', 129), ['x', '', 'y']));

foreach (['', '?#', '//[::1]:0/π?#', '/a?x=1#', "https://h/a\0b?\xff#f", 'https://h:65536/'] as $url) {
    $fields = parse_url($url);
    var_dump($fields === false ? false : joinedFields("\0", $fields));
}
foreach ([-1, 0, 951782400, 2147483648] as $ts) {
    $date = gmdate('D, d M Y H:i:s \G\M\T', $ts);
    $headers = ['Date' => $date, 'Status' => 'ok'];
    var_dump(implode("\r\n", $headers), json_encode($headers, JSON_THROW_ON_ERROR));
}

// Control-byte classification follows the active locale on each call.
$locale = setlocale(LC_CTYPE, '0');
foreach (['C', $locale] as $ctype) {
    setlocale(LC_CTYPE, $ctype);
    $bytes = implode('', array_map('chr', range(128, 255)));
    var_dump(bin2hex(parse_url("/$bytes", PHP_URL_PATH)));
    var_dump(joinedFields('|', parse_url("http://x\x80/a\x1f?b\xad#c\x7f")));
}
