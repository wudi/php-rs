<?php
// A declared set hook's value parameter must accept the property type
// (`zend_verify_property_hook_variance`).
class Test {
    public string|array $prop {
        set(string $prop) {}
    }
}
