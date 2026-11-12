<?php
// requires: dom
class SerializableElement extends DOMElement {
    public function __serialize(): array {
        return ['name' => $this->tagName];
    }

    public function __unserialize(array $data): void {
        parent::__construct($data['name']);
    }
}

try {
    serialize(new DOMElement('element'));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
var_dump(unserialize(serialize(new SerializableElement('element')))->tagName);
