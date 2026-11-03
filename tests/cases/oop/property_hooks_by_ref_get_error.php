<?php
// A hook supplied for an interface property is checked like any override, so
// a by-value get may not implement a by-reference one.
interface I {
    public $prop { &get; }
}

class A implements I {
    public $prop {
        get => $this->prop;
    }
}
