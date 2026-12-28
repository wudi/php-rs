<?php
declare(strict_types=1);

class CallSource {
    private string $prefix = 'row';

    public function select(): Closure {
        return function ($value) {
            static $visits = 0;
            $key = func_get_arg(1);
            $caller = debug_backtrace(0, 2)[1];
            echo static::class, ' ', $this->prefix, ++$visits, ' ', $key,
                ' ', $caller['function'], '/', count($caller['args']), "\n";
            if ($value === null) {
                throw new RuntimeException('stop');
            }
            return $value !== '';
        };
    }
}

final class ChildSource extends CallSource {}
final class Rows extends ArrayIterator {}

$select = (new ChildSource())->select();
foreach ([['a' => 'first', 4 => ''], ['stop' => null], ['next' => 'last']] as $input) {
    try {
        $rows = new Rows(array_filter($input, $select, ARRAY_FILTER_USE_BOTH));
        var_dump($rows->getArrayCopy());
    } catch (RuntimeException $e) {
        echo $e->getTrace()[1]['function'], ' ', $e->getMessage(), "\n";
    }
}

try {
    new Rows(42);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// Keep the original strings as array keys so both hashed and unhashed
// owners appear in a strict search, including after a referenced write.
function lookup($needle, $values) {
    return [in_array($needle, $values, true), array_search($needle, $values, true)];
}
foreach (["a\0bc", "abcdefgh", "long\0string\xffwith-tail"] as $text) {
    $other = substr_replace($text, 'z', -1);
    $keys = [$other => 1, $text => 2];
    $needle = array_key_last($keys);
    $live = hex2bin(bin2hex($needle));
    $values = [array_key_first($keys), &$live, $needle];
    var_dump(lookup($needle, $values));
    $live = $other;
    var_dump(lookup($needle, $values));
    unset($values[2]);
    var_dump(lookup($needle, $values));
}
