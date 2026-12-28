<?php
declare(strict_types=1);
namespace DispatchGuards;

class Base {
    private function tag(): string { return 'base'; }
    public function label(): string { return $this->tag(); }
    public function apply(string $s): string { return strtolower(trim($s)); }
}
final class Derived extends Base {
    public function tag(): string { return 'derived'; }
    public function apply(string $s): string { return strtoupper(trim($s)); }
}
final class Proxy {
    public function __call(string $name, array $args): string {
        return $name . ':' . implode(',', $args);
    }
}

function dispatch($receiver, string $text): array {
    $result = $receiver->apply($text);
    return [$result, preg_match('/^[A-Z]+$/D', $result), preg_last_error()];
}

function record(&$out, $before, &...$tail): void {
    $out = [$before, array_keys($tail)];
    foreach ($tail as &$item) {
        $item .= '!';
    }
}

function frameSize(string $function): int {
    foreach (debug_backtrace() as $entry) {
        if ($entry['function'] === $function) return count($entry['args']);
    }
    return -1;
}

$base = new Base;
$derived = new Derived;
for ($i = 0; $i < 96; ++$i) {
    $checked = dispatch($derived, " AbC\t");
}
var_dump($checked, dispatch($base, " AbC\t"), dispatch(new Proxy, 'x'),
         dispatch($derived, "Z\0Z"), $derived->label(), $derived->tag());
var_dump(method_exists($derived, 'ApPlY'), method_exists(Derived::class, 'TaG'));

$text = 'a';
$alias =& $text;
record($output, $alias, $text, extra: $alias);
var_dump($output, $alias);
record($output, strtoupper($alias), $text);
var_dump($output, $text);
var_dump(preg_match('/(.)/u', "\xff"), preg_last_error());
var_dump(preg_match('/(.)/u', 'é', $matches), $matches, preg_last_error());
var_dump(preg_match(subject: 'xyz', pattern: '/y/', matches: $matches), $matches);

$visits = 0;
$map = static function ($value) use (&$visits) {
    ++$visits;
    if ($value === 'stop') throw new \RuntimeException('stop');
    return [$value, frameSize('array_map')];
};
$keep = static function ($value) use (&$visits) {
    ++$visits;
    return frameSize('array_filter') === $value;
};
var_dump(array_filter([2, 3], $keep), array_filter([2, 3], $keep, 0));
var_dump(array_filter([0, 1, false, 'two']), array_map($map, [1]));
try {
    array_map($map, ['stop']);
} catch (\RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}
var_dump(array_map(array: [2], callback: $map), $visits);
$replace = static function ($match) use (&$count) {
    $count = 44;
    return $match[0] . frameSize('preg_replace_callback');
};
var_dump(preg_replace_callback('/./', $replace, 'ab', 1, $count), $count);
foreach ([
    static fn() => preg_match('/./', 123),
    static fn() => array_filter([1], $keep, '0'),
    static fn() => array_map([$derived, 'missing'], ['x']),
] as $invalid) {
    try {
        $invalid();
    } catch (\TypeError $e) {
        echo get_class($e), "\n";
    }
}
