<?php
class Translation {
    public const FROM = "ABB\0";
    public const TO = "xyz!";

    public static function direct($input) {
        return strtr($input, self::FROM, self::TO);
    }

    public static function tail($input, $offset) {
        return strtr(substr($input, $offset), Translation::FROM, Translation::TO);
    }

    public static function late($input) {
        return strtr($input, static::FROM, self::TO);
    }
}

class Alternate extends Translation {
    public const FROM = "BA";
}

class TextInput {
    public function __toString() {
        echo "converted\n";
        return "-AB";
    }
}

class Element {
    public function __construct(public string $text) {}
    public function read(): string { return $this->text; }
}

function readPairs($items, &$last, $bind = false, $change = false) {
    static $calls = 0;
    ++$calls;
    if ($bind) $key =& $last;
    $out = '';
    foreach ($items as $key => $item) {
        $text = $item->read();
        $out .= $key . $text;
        if ($change && $key === 'first') {
            unset($items[2]);
            $items['tail'] = new Element('c');
        }
    }
    return $out;
}

$a = new Element('a');
$b = new Element('b');
$items = ['first' => $a, 2 => &$a, 9 => $b];
$iterator = new ArrayIterator($items);
for ($i = 0; $i < 180; ++$i) {
    $direct = Translation::direct("BA\0");
    $tail = Translation::tail("-AB\0", 1);
    $late = Translation::late("AB");
    $pairs = readPairs($iterator, $last);
}
var_dump($direct, $tail, $late, Alternate::late('AB'), $pairs);
var_dump(Translation::tail(new TextInput(), 1), Translation::tail("AB", -1));
foreach (['direct', 'tail'] as $method) {
    try {
        Translation::$method([], 1);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
$a = new Element('z');
var_dump(readPairs($items, $last, true), $last);
var_dump(readPairs($iterator, $last, true, true), $last, $iterator->valid());
