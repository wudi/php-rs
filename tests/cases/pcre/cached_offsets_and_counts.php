<?php
function captureAt(string $pattern, string $subject, int $offset, int $flags): array {
    $result = preg_match($pattern, $subject, $matches, $flags, $offset);
    return [$result, $matches, preg_last_error()];
}

function substitute(string $pattern, string $text, string $subject, &$count) {
    return preg_replace($pattern, $text, $subject, -1, $count);
}

$pattern = '~(?<tag>[ab])\x00~';
foreach ([65, 127, 128, 129] as $length) {
    $subject = "a\0" . str_repeat('.', $length - 4) . "b\0";
    for ($i = 0; $i < 120; ++$i) {
        captureAt($pattern, $subject, $i % 2, PREG_OFFSET_CAPTURE);
        substitute($pattern, '', $subject, $count);
    }
    foreach ([0, 1, $length - 2, $length - 1, $length, $length + 1, 1, 0] as $offset) {
        var_dump(captureAt($pattern, $subject, $offset, PREG_OFFSET_CAPTURE));
    }
    $alias =& $count;
    foreach (['', 'x', '$1', "a\0"] as $replacement) {
        $count = 42;
        $result = substitute($pattern, $replacement, $subject, $count);
        var_dump(bin2hex(trim($result, '.')), $alias);
    }
    var_dump(preg_filter($pattern, 'x', $subject, 1, $count), $alias);
    var_dump(preg_filter($pattern, 'x', str_repeat('.', $length), -1, $count), $alias);
    var_dump(preg_replace_callback($pattern, static function ($match) use ($pattern, $subject) {
        return substitute($pattern, '!', $subject, $inner) === null ? '?' : $match['tag'] . $inner;
    }, $subject, -1, $count), $alias);
}

$utf = str_repeat('é', 60);
foreach ([0, 2, 1, 2, 118, 120, 0] as $offset) {
    var_dump(captureAt('~\G(.)~u', $utf, $offset, PREG_OFFSET_CAPTURE));
}
