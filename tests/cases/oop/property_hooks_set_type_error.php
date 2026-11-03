<?php
// `emit_set_hook_type_error`: an interface set hook the class does not
// implement requires the property type to be a supertype of the hook's
// value parameter.
interface I {
    public string $prop {
        set(int|string $value);
    }
}
class C implements I {
    public string $prop;
}
