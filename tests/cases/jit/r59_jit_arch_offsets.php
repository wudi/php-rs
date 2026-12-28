<?php
namespace OffsetCalls;

function quoteField($row, $key) {
    return preg_quote($row[$key], '/');
}

function matchPart($line, $key, $allowed) {
    return in_array(rawurldecode(explode('::', $line)[$key]), $allowed, true);
}

function quoteWith($value, $options) {
    return preg_quote($value, $options['delimiter']);
}

function firstKey($row) {
    return strtoupper(array_keys($row)[0]);
}

function visit($items) {
    $out = '';
    foreach ($items as $key => $fn) {
        $out .= $key . $fn();
    }
    foreach ($items as $fn) {
        $out .= $fn();
    }
    return $out;
}

class Validator {
    private function check($prefix, $value) {
        if ($value === '') {
            throw new \DomainException($prefix);
        }
    }
    function map($items, $prefix) {
        return array_map(function ($row) use ($prefix) {
            $v = trim($row['name'], " \t");
            $this->check($prefix, $v);
            return $v;
        }, $items);
    }
    function validate($row) {
        $this->check('nested', trim($row['name']));
    }
}

$f = static fn() => 'f';
$g = static fn() => 'g';
$packed = [&$f, &$g, &$f];
$mixed = ['first' => &$g, 12 => &$f, 'last' => &$g];
unset($packed[1], $mixed[12]);
$check = new Validator;
$allowed = ['a b'];
$select = static function (string $s) use ($allowed): bool {
    return in_array(rawurldecode(explode('=', $s)[0]), $allowed, true);
};
for ($i = 0; $i < 120; ++$i) {
    $quoted = quoteField(['k' => 'a/b.c'], 'k');
    $withDelimiter = quoteWith('x/y', ['delimiter' => '/']);
    $firstKey = firstKey(['name' => $f]);
    $check->validate(['name' => ' value ']);
    $matched = matchPart('start::a%20b::end', 1, $allowed);
    $filtered = array_filter(['a%20b=' . str_repeat('x', 150), 'c=d'], $select);
    $mapped = $check->map([['name' => " \tq "], ['name' => 'r']], 'empty');
    $keys = visit($packed) . visit($mixed);
}
var_dump($quoted, $withDelimiter, $firstKey, $matched, count($filtered), $mapped, $keys);
$f = static fn() => 'h';
echo visit($packed), "\n";
$ref = 'x/y';
echo quoteField(['k' => &$ref], 'k'), "\n";
try {
    $check->validate(['name' => ' ']);
} catch (\DomainException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $check->map([['name' => " \t"]], 'empty');
} catch (\DomainException $e) {
    echo $e->getMessage(), "\n";
}
class Text {
    function __toString() {
        echo "convert\n";
        return 'a/b';
    }
    function __destruct() {
        echo "drop\n";
    }
}
echo quoteField([new Text], 0), "\n";
set_error_handler(static function ($severity, $message) {
    echo $message, "\n";
    throw new \ErrorException($message);
});
try {
    quoteField([], 'missing');
} catch (\ErrorException $e) {
    echo "missing field\n";
}
try {
    matchPart('a::b', 3, $allowed);
} catch (\ErrorException $e) {
    echo "missing part\n";
}
restore_error_handler();
try {
    matchPart('a::b', 1, null);
} catch (\TypeError $e) {
    echo "invalid list\n";
}
