<?php
class Replacer {
    private function wrap(array $match): string {
        return '[' . $match[0] . ']';
    }

    public function replace(string $text): string {
        return preg_replace_callback('/[a-z]/', [$this, 'WrAp'], $text);
    }

    public function offset(array $match): string {
        return (string) $match[0][1];
    }

    public function positive(int $value): bool {
        return $value > 0;
    }
}

$r = new Replacer;
for ($i = 0; $i < 120; ++$i) {
    $result = $r->replace($i % 2 ? 'a1b' : '123');
    if ($result !== ($i % 2 ? '[a]1[b]' : '123')) {
        echo "unexpected replacement\n";
    }
}
$callback = [$r, 'offset'];
var_dump(preg_replace_callback('/x/', $callback, 'abxx', count: $n, flags: PREG_OFFSET_CAPTURE), $n);
var_dump(preg_replace_callback('/x/', $callback, 'xx', 1, $n, PREG_OFFSET_CAPTURE), $n);
var_dump(array_filter([-1, 2], [$r, 'positive']));
$name = 'positive';
$byRef = [$r, &$name];
var_dump(array_map($byRef, [0, 1]));
$name = 'wrap';

// An inaccessible callback must fail even when there are no matches.
foreach ([[$r, 'wrap'], $byRef, [$r, 'missing'], [1 => 'offset', 2 => $r]] as $bad) {
    try {
        preg_replace_callback('/x/', $bad, '');
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
class Proxy {
    public function __call($method, $args) {
        return $method . $args[0][0];
    }
}
var_dump(preg_replace_callback('/x/', [new Proxy, 'viaMagic'], 'x'));
