<?php
declare(strict_types=1);

function pathFields(string $url): void {
    $fields = parse_url($url);
    var_dump($fields === false ? false : array_map('bin2hex', $fields));
    foreach ([PHP_URL_HOST, PHP_URL_PORT, PHP_URL_PATH, PHP_URL_QUERY, PHP_URL_FRAGMENT] as $id) {
        $part = parse_url($url, $id);
        var_dump(is_string($part) ? bin2hex($part) : $part);
    }
}
foreach (['', '?', '#', '?#', '#?q', '?#a?b#', '/a??b#c', "é/\0\xff?\t#\x7f",
          'a?x=y:z', '//host:0/a?#', '//[::1]:80/?#f', 'http://host:65536/'] as $url) {
    pathFields($url);
}
foreach (['/path', '//host:99999/'] as $url) {
    try {
        var_dump(parse_url($url, 8));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

function joinBytes(string $glue, array $parts): string {
    return bin2hex(implode($glue, $parts));
}
for ($i = 0; $i < 100; ++$i) {
    joinBytes("\0", ['a', '', 'b']);
}
foreach (['', "\0", "é", "\xff:\0"] as $glue) {
    foreach ([0, 1, 127, 128, 129] as $length) {
        $head = str_repeat('a', max(0, $length - 2 * strlen($glue)));
        $parts = ['first' => $head, 2 => 'drop', 9 => '', 'last' => str_repeat("é\0", 80)];
        unset($parts[2]);
        echo joinBytes($glue, $parts), "\n";
        $parts['last'] = '';
        echo joinBytes($glue, $parts), "\n";
    }
}
$last = 'initial';
$pieces = ['prefix', &$last];
foreach (["\0\xff", '', 'tail'] as $last) {
    var_dump(joinBytes('|', $pieces));
}
