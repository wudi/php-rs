<?php
class ResultOwner {
    public $value;
    public array $items = [1, 2];
    public function constant() { return 3; }
    public function get() { return $this->value; }
    public function isEmpty() { return $this->value === null; }
    public function has($key) { return isset($this->items[$key]); }
    public function read($key) { return $this->items[$key] ?? -1; }
    public function self(): self { return $this; }
}
class ResultPayload {
    public function __construct(public int $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}
function receiver($owner) { return $owner; }
$owner = new ResultOwner;
for ($i = 0; $i < 4; $i++) {
    $owner->value = new ResultPayload($i);
    $owner->get();
    $owner->self();
    $result = receiver($owner)->get();
    $owner->value = null;
    echo "held $result->id\n";
    $result = $owner->constant();
    var_dump($result, $owner->isEmpty(), $owner->self() === $owner);
    var_dump($owner->has($i), $owner->read($i));
}
foreach (['text', [2, 3], false, null] as $value) {
    $owner->value = $value;
    $result = $owner->get();
    $owner->value = 10;
    var_dump($result);
}
