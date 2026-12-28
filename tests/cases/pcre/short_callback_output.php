<?php
declare(strict_types=1);

function replaceRuns(string $text, int $limit, array $substitutions): void {
    $seen = [];
    $alias =& $count;
    $result = preg_replace_callback('~(é|x)~u', static function ($m) use (&$seen, $substitutions) {
        $seen[] = $m[1][1];
        preg_match('~(é|x)~u', 'xé', $nested);
        return $substitutions[count($seen) - 1];
    }, $text, $limit, $count, PREG_OFFSET_CAPTURE);
    var_dump($seen, $alias, preg_last_error(), $result === null ? null : bin2hex($result));
}

foreach ([0, 1, 2, -1] as $limit) {
    replaceRuns("é\0xx!", $limit, ['', "\xff", 'end']);
}
foreach ([125, 126, 127, 128, 129, 260] as $len) {
    replaceRuns('xéx', -1, ['a', str_repeat('!', $len), "\0z"]);
}
replaceRuns("é\xff", -1, []);
replaceRuns('xéx', -1, ['', '', '']);
var_dump(preg_replace_callback('~(?=x)|x~', static fn($m) => $m[0] === '' ? '!' : '', 'x0x', -1, $count), $count);

$seen = [];
try {
    preg_replace_callback('~.~', static function ($m) use (&$seen) {
        $seen[] = $m[0];
        if (count($seen) === 2) throw new Exception('interrupted');
        return str_repeat('a', 40);
    }, 'abc');
} catch (Exception $e) {
    var_dump($seen, $e->getMessage(), $e->getTrace()[1]['function']);
}
