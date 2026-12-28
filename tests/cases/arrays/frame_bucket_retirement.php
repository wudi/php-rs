<?php
class RetirementMarker {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

function retireFrame($scalar, $text, $alias, $list, $copy, $obj, $again, $size, $fail) {
    // Shared arguments precede the first final owner in the frame.
    $leaf = [new RetirementMarker("leaf-$size"), $text];
    $child = [$text => $leaf, 'gap' => 1, -2 => $leaf, 'end' => new RetirementMarker("child-$size")];
    unset($leaf, $child['gap']);
    $map = [$alias => $child, 7 => $child, 'end' => new RetirementMarker("map-$size")];
    unset($child);

    // Exercise both slab and large buffers, then separate and release a copy.
    $values = array_fill(0, $size, $map);
    $values[$size - 1][$text][-2][1] .= '!';
    echo $scalar, ' ', $values[0][7][-2][1], ' ', $values[$size - 1][$text][-2][1], "\n";
    $again->name .= '.';
    $copy[] = $obj->name;
    if ($fail) throw new Exception('unwind');
    return count($list) + count($copy);
}

$text = str_repeat("ab", 4);
$list = [$text];
$obj = new RetirementMarker("shared");
$weak = WeakReference::create($obj);
foreach ([1, 8, 1025, 2] as $size) {
    try {
        var_dump(retireFrame(42, $text, $text, $list, $list, $obj, $obj, $size, $size % 2));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($list, $weak->get()->name);
}

// Convert a packed table with a hole, then grow past the first hash allocation.
$mixed = [$text, null, $text];
unset($mixed[1]);
for ($i = 0; $i < 12; ++$i) {
    $mixed[$text . $i] = (array) $obj;
}
$copy = $mixed;
unset($mixed[$text . 4]);
$mixed[$text . 4] = ['name' => 'last'];
var_dump(array_keys($mixed), $copy[$text . 4], end($mixed));
unset($mixed, $copy);
unset($e, $obj);
var_dump($weak->get());
