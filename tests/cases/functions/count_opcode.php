<?php
namespace {
    use function sizeof as size;
    $a = [1, [2, 3]];
    $r =& $a;
    var_dump(count($a), sizeof($r), size([]), count($a, COUNT_RECURSIVE));
    var_dump(count(value: $a), count(...[$a]));
    class Counter implements \Countable {
        public function count(): int {
            debug_zval_dump($this);
            echo implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
            return 3;
        }
        public function __destruct() { echo "destroy\n"; }
    }
    $c = new Counter;
    var_dump(count($c), count(new Counter));
    $r =& $c;
    var_dump(sizeof($r));
    function &returned() { global $r; return $r; }
    var_dump(count(returned()));
    foreach ([null, false, 1, 'abc', new \stdClass] as $value) {
        try { sizeof($value); }
        catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
    }
    set_error_handler(function ($code, $message, $file, $line) {
        echo $message, ' @ ', $line, "\n";
        throw new \Exception($message);
    });
    try { count(
        $undefined
    ); }
    catch (\Throwable $e) {
        do { echo get_class($e), ': ', $e->getMessage(), "\n"; } while ($e = $e->getPrevious());
    }
    restore_error_handler();
}
namespace ShadowCount {
    use function count as native_count;
    function count($value) { return 'shadow'; }
    var_dump(count([]), \count([]), native_count([]));
}
