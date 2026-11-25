<?php
// Reference-owned locations must release borrows before PHP reentry.
class ReferenceLocationHolder {
    public array $items = [];
}
$holder = new ReferenceLocationHolder;
$alias =& $holder->items;
set_error_handler(static function (int $level, string $message) use (&$alias): bool {
    echo $message, "\n";
    var_dump($alias);
    $alias = ['handler' => 11];
    gc_collect_cycles();
    return true;
});
$alias[1.5] = 23;
restore_error_handler();
var_dump($holder->items, $alias);

$text = 'start';
$textAlias =& $text;
set_error_handler(static function (int $level, string $message) use (&$textAlias): bool {
    echo $message, "\n";
    $textAlias = 'replacement';
    gc_collect_cycles();
    return true;
});
$textAlias .= [];
restore_error_handler();
var_dump($text, $textAlias);

class ReferenceLocationCleanup {
    public function __construct(private Closure $cleanup) {}
    public function __destruct() { ($this->cleanup)(); }
}
$target = null;
$targetAlias =& $target;
$targetAlias = new ReferenceLocationCleanup(static function () use (&$target): void {
    var_dump($target);
    $target = 'cleanup';
});
$targetAlias = 'replacement';
var_dump($target, $targetAlias);
