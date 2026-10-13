<?php
function show($label, $v) {
    echo $label, ": ";
    var_dump($v);
    echo "  -> ", json_last_error(), " ", json_last_error_msg(), "\n";
}

// syntax / scanner errors
$inputs = [
    '', ' ', '{', '}', '[', ']', '[1,]', '{"a":1,}', '{"a" 1}', '{a:1}', "{'a':1}",
    '[1}', '{"a":1]', '{]', '[}', '01', '-', '1.', '1.e5', '.5', '1e', '-0', '-0.0', '1E+2', '1e-2',
    'nul', 'null', 'NULL', 'true', 'True', 'falsey', '"abc', "\"a\x01b\"", "\"tab\there\"", "[1]\x00",
    "\x00", '"\u12"', '"\uZZZZ"', '"\ud800"', '"\udc00\ud800"', '"😀"', '"\u0000"',
    '"\q"', '"\/\b\f\n\r\t\"\\\\"', "\"\xff\"", "\"\xc3\xa9\"", "\xc3\xa9", "\xff", '1 2', '[1] x',
    '  [ 1 , 2 ]  ', "\n\r\t[]", '{"":1}', '{"\u0000ab":1}', '"é€"', '[[[]]]',
    '9223372036854775807', '9223372036854775808', '-9223372036854775808', '-9223372036854775809',
    '12345678901234567890123', '1e400', '-1e400', '0.1', '1.0', '[1.0]',
];
foreach ($inputs as $in) {
    show(json_encode($in, JSON_INVALID_UTF8_SUBSTITUTE), json_decode($in));
}

// assoc and duplicates / numeric keys
var_dump(json_decode('{"a":1,"b":{"c":[1,{"d":2}]},"a":3,"5":"five","05":"oh-five","-1":"neg"}', true));
var_dump(json_decode('{"a":1,"b":{"c":[1,{"d":2}]},"a":3,"5":"five"}'));
var_dump(json_decode('{}', true), json_decode('{}'), json_decode('[]'), json_decode('[]', false));
var_dump(json_decode('{"x":{}}', false, 512, JSON_OBJECT_AS_ARRAY));
var_dump(json_decode('{"x":{}}', null, 512, JSON_OBJECT_AS_ARRAY));
var_dump(json_decode('{"x":{}}', false, 512, JSON_OBJECT_AS_ARRAY));

// bigint
var_dump(json_decode('[12345678901234567890, -12345678901234567890, 1]', true, 512, JSON_BIGINT_AS_STRING));
var_dump(json_decode('{"big":12345678901234567890}', false, 512, JSON_BIGINT_AS_STRING));

// depth
foreach ([1, 2, 3] as $d) {
    show("depth $d", json_decode('[[1]]', true, $d));
    show("depth $d obj", json_decode('{"a":{"b":1}}', true, $d));
    show("depth $d scalar", json_decode('"x"', true, $d));
}
show("depth before syntax", json_decode('[[[[ x', true, 2));
show("mismatch before depth", json_decode('[}', true, 1));
try { json_decode('[]', true, 0); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { json_decode('[]', true, -5); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// invalid UTF-8 handling
$bad = "\"a\xffb\xc3\"";
show("bad", json_decode($bad));
show("ignore", json_decode($bad, false, 512, JSON_INVALID_UTF8_IGNORE));
show("substitute", json_decode($bad, false, 512, JSON_INVALID_UTF8_SUBSTITUTE));
show("ignore key", json_decode("{\"k\xff\":1}", true, 512, JSON_INVALID_UTF8_IGNORE));

// error state is reset by a successful call
json_decode('{');
echo json_last_error(), "\n";
json_decode('1');
echo json_last_error(), "\n";

// THROW_ON_ERROR does not touch the global error
json_decode('{');
try {
    json_decode('[1', false, 512, JSON_THROW_ON_ERROR);
} catch (JsonException $e) {
    echo get_class($e), " ", $e->getCode(), " ", $e->getMessage(), "\n";
    var_dump($e instanceof Exception, $e->getPrevious());
}
echo json_last_error(), "\n";
try {
    json_decode('', false, 512, JSON_THROW_ON_ERROR);
} catch (JsonException $e) {
    echo $e->getCode(), " ", $e->getMessage(), "\n";
}

// json_validate
foreach (['{}', '[1,2', '"x"', '', '{"\u0000":1}', "\"\xff\"", '[[1]]'] as $in) {
    var_dump(json_validate($in));
    echo "  ", json_last_error_msg(), "\n";
}
var_dump(json_validate('[[1]]', 1), json_last_error_msg());
var_dump(json_validate("\"\xff\"", 512, JSON_INVALID_UTF8_IGNORE));
try { json_validate('{}', 512, JSON_BIGINT_AS_STRING); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { json_validate('{}', 0); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// round trips
$data = ["name" => "Ünïcödé", "list" => [1, 2.5, -3, true, null], "nested" => ["a" => ["b" => ["c" => "deep"]]], "empty" => [], "slash" => "a/b"];
$enc = json_encode($data);
echo $enc, "\n";
var_dump(json_decode($enc, true) === $data);
echo json_encode(json_decode('{"a":[1,{"b":null}],"c":{}}')), "\n";
