<?php
class JsonArrayEditor implements JsonSerializable {
    public function __construct(public array &$source) {}
    public function jsonSerialize(): mixed {
        $this->source['replace'] = 'new';
        unset($this->source['remove']);
        $this->source['append'] = 'added';
        return 'callback';
    }
}
$source = ['call' => null, 'replace' => 'original', 'remove' => 'present'];
$source['call'] = new JsonArrayEditor($source);
var_dump(json_encode($source), $source['replace'], isset($source['remove']), $source['append']);

$shared = 'old';
$source = ['call' => new class($shared) implements JsonSerializable {
    public function __construct(public string &$value) {}
    public function jsonSerialize(): mixed {
        $this->value = 'new';
        return 'callback';
    }
}, 'ref' => &$shared];
var_dump(json_encode($source), $shared);
