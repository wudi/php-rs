<?php
namespace {
    function &strlen_reference() {
        static $value = "a\0\xc3\xa9";
        return $value;
    }
    $reference =& strlen_reference();
    var_dump(strlen($reference), strlen(strlen_reference()), strlen("a\0b"));
    var_dump(strlen([ 'key' => $reference ]['key']), strlen(42), strlen(false));
    var_dump(strlen(string: $reference), strlen(...[$reference]), strlen(...)($reference));

    class LengthText {
        public function __toString(): string {
            echo implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
            debug_zval_dump($this);
            return "text";
        }
        public function __destruct() { echo "destroyed\n"; }
    }
    $object = new LengthText;
    var_dump(strlen($object), strlen(new LengthText));
    unset($object);
    try {
        strlen([]);
    } catch (\TypeError $e) {
        var_dump($e->getMessage(), count($e->getTrace()));
    }

    set_error_handler(function ($level, $message, $file, $line) {
        echo $level, ':', $message, ':', $line, "\n";
        return true;
    });
    var_dump(strlen(
        $undefined
    ));
    restore_error_handler();
    try {
        eval('declare(strict_types=1); strlen(42);');
    } catch (\TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}

namespace LengthExample {
    use function strlen as byte_length;
    function strlen($value) { return 'namespace'; }
    var_dump(strlen('abc'), \strlen('abc'), byte_length('abc'));
}
