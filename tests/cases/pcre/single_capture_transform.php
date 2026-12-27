<?php
namespace CaptureTest;

class Encoder {
    private function encode(array $m): string {
        return rawurlencode($m[0]);
    }

    public function run($text, &$count) {
        return preg_replace_callback('~[\x00- /]+~', [$this, 'encode'], $text, -1, $count);
    }
}

$encoder = new Encoder;
$alias =& $count;
for ($i = 0; $i < 120; ++$i) {
    $result = $encoder->run("x\0 y /z", $count);
}
var_dump($result, $alias);
$upper = static fn(array $m): string => strtoupper($m[0]);
foreach (['~[a-z]+~', '~(a)~', '~a(*MARK:x)~', '~(?=a)~', '~.~u'] as $pattern) {
    foreach (["a\0b", 'abc', "\xff", 'abc'] as $text) {
        $result = preg_replace_callback($pattern, $upper, $text, -1, $count);
        var_dump($result, $alias, preg_last_error());
    }
}
try {
    preg_replace_callback('~a~', $upper, 'a', -1, $count, PREG_OFFSET_CAPTURE);
} catch (\TypeError $e) {
    echo $e->getMessage(), "\n";
}
$i = 0;
$vary = static function ($m) use (&$i) {
    return str_repeat($m[0], [1, 260, 0][$i++]);
};
var_dump(preg_replace_callback('~[abc]~', $vary, 'a:b:c!', -1, $count), $count);

// A namespace-local function must still run at every matching position.
function strtolower($s) {
    echo 'local ', $s, "\n";
    return '!';
}
$local = static fn(array $m): string => strtolower($m[0]);
var_dump(preg_replace_callback('~[A-Z]~', $local, 'ABC'));

set_error_handler(static function ($severity, $message) {
    echo str_contains($message, 'must be passed by reference') ? "by reference\n" : $message . "\n";
    return true;
});
foreach ([
    static fn(array &$m): string => strtoupper($m[0]),
    static fn(string $m): string => strtoupper($m[0]),
    static fn(array $m): array => strtoupper($m[0]),
] as $callback) {
    for ($n = 0; $n < 2; ++$n) {
        try {
            var_dump(preg_replace_callback('~a~', $callback, 'a'));
        } catch (\TypeError $e) {
            echo get_class($e), "\n";
        }
    }
}
restore_error_handler();
