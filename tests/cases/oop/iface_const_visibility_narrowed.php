<?php
// do_inherit_constant_check: an own constant may not narrow the interface's
interface I {
    public const FOO = 'foo';
}

class C implements I {
    private const FOO = 'foo';
}
