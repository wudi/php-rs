<?php
// Repeated property writes separate a shared map, while its lists stay shared.
final class Headers {
    public function __construct(public array $fields) {}
    public function with(string $key, array $values): self {
        $copy = clone $this;
        $copy->fields[$key] = $values;
        return $copy;
    }
    public function line(string $key): string {
        return implode(', ', $this->fields[$key]);
    }
}

$value = str_repeat('x', 7);
$list = ['gone', $value];
unset($list[0]);
$base = new Headers(['A' => $list, 'B' => $list, 'C' => ['c']]);
for ($i = 0; $i < 256; ++$i) {
    $added = $base->with('D', [(string) $i]);
    $changed = $added->with('B', array_merge($added->fields['B'], ['two']));
    $one = $changed->line('A');
    $two = $changed->line('B');
}
debug_zval_dump($value, $one);
$one[0] = 'z';
var_dump($one, $two, $base->fields, $added->fields, $changed->fields);

$ref = ['old'];
$aliases = new Headers(['R' => &$ref, '0' => ['zero']]);
$changed = $aliases->with('R', ['new'])->with('1', ['one']);
var_dump($ref, $aliases->fields, $changed->fields);

function splitAndJoin(string $sep, string $text, int $limit): string {
    return join("|", explode($sep, $text, $limit));
}
for ($i = 0; $i < 256; ++$i) {
    splitAndJoin('&', 'k=v&k=w', 2);
}
foreach (['', '&', 'a&', '&b', 'ab&cd', 'a&&b&', "x\0&\xff", 'a==b==c'] as $text) {
    foreach ([-1, 0, 1, 2, 3, PHP_INT_MAX] as $limit) {
        echo bin2hex(splitAndJoin('&', $text, $limit)), ' ',
             bin2hex(splitAndJoin('==', $text, $limit)), "\n";
    }
}
$part = 'before';
$pieces = ['head' => '', 'part' => &$part, 'end' => false, 'n' => 10];
$part = 'after';
var_dump(implode(':', $pieces), implode(['only' => $value]), implode('-', ['', '', '']));
$single = [&$value];
$joined = join('unused', $single);
debug_zval_dump($joined, $value);
$joined[0] = 'y';
var_dump($value, $joined);
