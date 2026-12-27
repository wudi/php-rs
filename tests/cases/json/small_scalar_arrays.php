<?php
foreach ([
    [], [null, false, true, PHP_INT_MIN, PHP_INT_MAX],
    [0 => 'a', 2 => 'b', -1 => 'negative', '01' => '1', '' => ''],
    ['x' => 'a/b', '<<' => '<>&\'', 'q' => '"', 'n' => "\0\n"],
    ['bytes' => "a\xff", 'tail' => 'end'], ["\xff" => 'x'], ['π' => 'é'],
    ['number' => '1e3', 'float' => 1.0], [1, 2, [3]], ['a', 'b', 'c'],
] as $row) {
    foreach ([0, JSON_FORCE_OBJECT, JSON_UNESCAPED_SLASHES, JSON_NUMERIC_CHECK,
              JSON_HEX_TAG | JSON_HEX_APOS | JSON_HEX_AMP | JSON_HEX_QUOT,
              JSON_PRETTY_PRINT, JSON_PARTIAL_OUTPUT_ON_ERROR] as $flags) {
        var_dump(json_encode($row, $flags), json_last_error());
    }
}
foreach ([225, 226, 227, 228] as $n) {
    var_dump(strlen(json_encode([str_repeat('a', $n)])));
}
json_encode(["\xff"]);
var_dump(json_encode(['a' => 'ok'], JSON_THROW_ON_ERROR), json_last_error());
var_dump(json_encode(['a' => 'ok'], 0, 0), json_last_error());
$ref = 'old';
$row = ['prefix' => 1, new class($ref) implements JsonSerializable {
    function __construct(private &$ref) {}
    function jsonSerialize(): mixed {
        $this->ref = 'new';
        return ['called' => true];
    }
}, &$ref];
var_dump(json_encode($row), $ref);
