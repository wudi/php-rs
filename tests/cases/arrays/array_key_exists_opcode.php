<?php
namespace {
    $array = ['present' => null, '' => null, 1 => null, '01' => null];
    $reference =& $array;
    $key = 'present';
    $keyReference =& $key;
    var_dump(array_key_exists($keyReference, $reference), isset($array[$key]));
    var_dump(array_key_exists('1', $array), array_key_exists('01', $array));
    var_dump(array_key_exists('01', [1 => null]), array_key_exists(1, ['01' => null]));
    var_dump(array_key_exists('missing', $array), array_key_exists(2, [1, 2]));
    var_dump(array_key_exists(key: $key, array: $array));
    var_dump(array_key_exists(...[$key, $array]), array_key_exists(...)($key, $array));

    $key = 'missing';
    var_dump(array_key_exists($key, ($key = 'present') ? $array : []));

    set_error_handler(function ($level, $message) {
        echo $level, ':', $message, "\n";
        return true;
    });
    var_dump(array_key_exists($undefinedKey, $array));
    var_dump(array_key_exists(null, $array));
    foreach ([0, 1] as $attempt) {
        try {
            if ($attempt === 0) {
                array_key_exists($undefinedKey, $undefinedSubject);
            } else {
                array_key_exists([], $array);
            }
        } catch (\TypeError $error) {
            echo $error->getMessage(), ':', count($error->getTrace()), "\n";
        }
    }
    restore_error_handler();

    $mutable = [];
    $mutable['present'] = 1;
    set_error_handler(function () {
        $GLOBALS['mutable'][''] = 'handled';
        return true;
    });
    var_dump(array_key_exists(null, $mutable));
    $mutable = [];
    $mutable['present'] = 1;
    $shared = $mutable;
    var_dump(array_key_exists(null, $mutable), $mutable['']);
    unset($shared);
    restore_error_handler();

    $mutable = [];
    $mutable[1] = null;
    $remaining = $mutable;
    set_error_handler(function () {
        $GLOBALS['mutable'] = [];
        return true;
    });
    var_dump(array_key_exists(1.5, $mutable));
    $mutable = $remaining;
    unset($remaining);
    var_dump(array_key_exists(1.5, $mutable));
    restore_error_handler();

    class ArrayKeyTemporary {
        public function __construct(public string $name) {}
        public function __destruct() { echo $this->name, "\n"; }
    }
    try {
        array_key_exists(new ArrayKeyTemporary('key'), [new ArrayKeyTemporary('array')]);
    } catch (\TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
namespace Exists {
    use function array_key_exists as has_key;
    function array_key_exists($key, $array) { return 'namespace'; }
    var_dump(array_key_exists('foo', []), has_key('foo', ['foo' => null]));
}
