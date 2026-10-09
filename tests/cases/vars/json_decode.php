<?php
$a = json_decode('{"x": 1, "y": [true, null, "s"]}', true);
echo $a["x"], "|", $a["y"][0] === true ? "t" : "f", "|", $a["y"][2], "\n";
$o = json_decode('{"name": "Ann", "age": 30}');
echo $o->name, "|", $o->age, "\n";
print_r(json_decode('[1, 2.5, "three"]', true));
var_dump(json_decode('3.14', true), json_decode('42', true), json_decode('true', true), json_decode('null', true));
echo json_decode('{"a":"\\u00e9\\ud83d\\ude00"}', true)["a"], "\n";
var_dump(json_decode('{bad'));
