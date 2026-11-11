<?php
namespace {
    use function is_array as array_test;
    foreach ([null, false, true, 0, 3.5, '', 'x', [], [1], new \stdClass] as $value) {
        var_dump([is_null($value), is_bool($value), is_int($value), is_long($value),
            is_integer($value), is_float($value), is_double($value), is_string($value),
            is_array($value), is_object($value), is_resource($value), is_scalar($value)]);
    }
    $reference =& $value;
    var_dump(is_object($reference), array_test([]), is_array(value: []), is_array(...[[]]));
    function &reference_value() { global $reference; return $reference; }
    var_dump(is_object(reference_value()));
    $stream = fopen('php://memory', 'r+');
    var_dump(is_resource($stream));
    fclose($stream);
    var_dump(is_resource($stream));
    class TypeProbe {
        public function __destruct() { echo "temporary destroyed\n"; }
    }
    var_dump(is_object(new TypeProbe));
    set_error_handler(function ($code, $message, $file, $line) {
        echo $message, ' @ ', $line, "\n";
    });
    var_dump(is_null(
        $missing
    ));
    set_error_handler(function ($code, $message) { throw new \Exception($message); });
    try { var_dump(is_string($another_missing)); }
    catch (\Exception $e) { echo $e->getMessage(), "\n"; }
    restore_error_handler();
    restore_error_handler();
    foreach ([[], [1, 2]] as $arguments) {
        try { is_array(...$arguments); }
        catch (\ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
    }
}
namespace Shadow {
    use function is_array as native_array;
    function is_array($value) { return 'shadow'; }
    var_dump(is_array([]), \is_array([]), native_array([]));
}
