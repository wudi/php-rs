<?php
#[AllowDynamicProperties]
class DynamicBox {
    function put($v) { $this->value = $v; }
}
class MagicBox extends DynamicBox {
    public function __set($name, $value) {
        echo "create $name\n";
        $this->$name = $value;
    }
}
class DeclaredBox extends DynamicBox {
    public int $value = 0;
}
class HiddenBox extends DynamicBox {
    private int $value = 3;
}
function store($box, $value) { $box->value = $value; }
foreach ([new DynamicBox, new MagicBox, new DeclaredBox, new HiddenBox, new stdClass] as $box) {
    try {
        store($box, 1);
        store($box, 2);
        $box->other = 4;
        foreach ($box as $key => $value) {
            echo "$key=$value\n";
            store($box, 5);
        }
        $alias =& $box->value;
        store($box, 6);
        var_dump($alias);
        unset($box->value);
        store($box, 7);
        store($box, 8);
        var_dump($box->value, $alias);
        unset($alias);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
}
$box = new DynamicBox;
for ($i = 0; $i < 4; ++$i) {
    $box->put($i);
    $box->{'1'} = $i + 1;
}
var_dump((array) $box);
class PropertyDrop {
    function __destruct() {
        global $box;
        echo "drop ", $box->value, "\n";
        $box->value = 14;
    }
}
store($box, new PropertyDrop);
store($box, 10);
var_dump($box->value);
