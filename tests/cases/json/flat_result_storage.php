<?php
declare(strict_types=1);

// An encoded one-element list occupies the input length plus four bytes.
foreach ([0, 1, 225, 226, 227, 4096] as $n) {
    $value = str_repeat('x', $n);
    $text = json_encode([$value]);
    $copy = $text;
    $text[1] = '!';
    var_dump(strlen($text), $copy === '["' . $value . '"]', json_last_error());
}

foreach ([JSON_THROW_ON_ERROR, JSON_THROW_ON_ERROR | JSON_PARTIAL_OUTPUT_ON_ERROR, 0] as $flags) {
    json_encode(["\xff"]);
    $result = json_encode(['' => 0, -3 => true, 'empty' => null, 'path' => 'a/b'],
                          $flags | JSON_UNESCAPED_SLASHES, 1);
    var_dump($result, json_last_error());
}
foreach (["π\0", "\xff", '"', "\\", '</>', '&'] as $s) {
    try {
        var_dump(json_encode([$s => $s], JSON_HEX_TAG | JSON_HEX_AMP | JSON_THROW_ON_ERROR));
    } catch (JsonException $error) {
        var_dump($error->getCode());
    }
    var_dump(json_encode([$s], JSON_INVALID_UTF8_SUBSTITUTE | JSON_UNESCAPED_UNICODE));
}
try {
    json_encode([false], JSON_THROW_ON_ERROR, 0);
} catch (JsonException $error) {
    var_dump($error->getCode());
}
$last = 'pending';
$input = ['a', new class($last) implements JsonSerializable {
    public function __construct(private string &$last) {}
    public function jsonSerialize(): mixed {
        $this->last = 'done';
        return json_encode([1, 2, 3], JSON_FORCE_OBJECT);
    }
}, &$last];
var_dump(json_encode($input), $last, json_last_error());
