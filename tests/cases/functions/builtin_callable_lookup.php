<?php
declare(strict_types=1);

class Formatter {
    public function encode(array $m): string {
        return strtoupper($m[0]);
    }

    private function tag(array $m): string {
        return '[' . $m[0] . ']';
    }

    public function apply(string $name, string $subject, &$count): string {
        return preg_replace_callback('~[a-z]+~', [$this, $name], $subject, -1, $count);
    }
}

$fmt = new Formatter();
$alias =& $count;
for ($i = 0; $i < 150; ++$i) {
    $fmt->apply('encode', '123', $count);
}
foreach (['encode', 'eNCoDe', 'tag', 'TAG'] as $method) {
    var_dump($fmt->apply($method, '123', $count), $alias);
    var_dump($fmt->apply($method, "a\0bc", $count), $alias);
}
$name = 'encode';
$cb = [1 => &$name, 0 => $fmt];
var_dump(preg_replace_callback('~a~', $cb, 'a'));
$name = 'missing';
foreach ([[$fmt, 'tag'], $cb, [$fmt, 'a:b'], [$fmt, 'Missing::encode']] as $bad) {
    try {
        preg_replace_callback('~z~', $bad, 'abc');
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    strtr(42, ['a' => 'x', 'b' => 'y']);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
