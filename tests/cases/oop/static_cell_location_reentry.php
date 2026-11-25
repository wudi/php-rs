<?php
class StaticCellLocation {
    public static array $items = [];
    public static string $text = 'start';
    public static int $number = 4;
    public static mixed $value = null;
}
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    var_dump(StaticCellLocation::$items);
    StaticCellLocation::$items = ['handler' => 11];
    return true;
});
StaticCellLocation::$items[1.5] = 23;
restore_error_handler();
var_dump(StaticCellLocation::$items);

set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    StaticCellLocation::$text = 'replacement';
    return true;
});
StaticCellLocation::$text .= [];
restore_error_handler();
var_dump(StaticCellLocation::$text);

$number =& StaticCellLocation::$number;
var_dump(++StaticCellLocation::$number, $number);
$array =& StaticCellLocation::$items;
StaticCellLocation::$items['handler'] += 2;
unset(StaticCellLocation::$items['missing']);
var_dump($array);

class StaticCellCleanup {
    public function __destruct() {
        var_dump(StaticCellLocation::$value);
        StaticCellLocation::$value = 'cleanup';
    }
}
StaticCellLocation::$value = new StaticCellCleanup;
StaticCellLocation::$value = 'replacement';
var_dump(StaticCellLocation::$value);
