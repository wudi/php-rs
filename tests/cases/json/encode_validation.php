<?php

class ObservedJsonValue implements JsonSerializable {
    public int $calls = 0;

    public function jsonSerialize(): mixed {
        return ++$this->calls;
    }
}

$value = new ObservedJsonValue;
foreach ([2147483648, -2147483649] as $depth) {
    try {
        json_encode($value, depth: $depth);
    } catch (ValueError $exception) {
        echo $exception->getMessage(), "\n";
    }
}
var_dump(json_encode(7, depth: -2147483648), json_encode([7], depth: 2147483647));

$payload = ["prefix\xff" => $value, 'after' => $value];
var_dump(json_encode($payload), $value->calls, json_last_error());
try {
    json_encode((object) $payload, JSON_THROW_ON_ERROR);
} catch (JsonException $exception) {
    var_dump($exception->getCode(), $value->calls);
}
var_dump(json_encode($payload, JSON_PARTIAL_OUTPUT_ON_ERROR), $value->calls, json_last_error());
var_dump(json_encode($payload, JSON_INVALID_UTF8_SUBSTITUTE), $value->calls, json_last_error());
