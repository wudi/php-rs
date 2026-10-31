<?php
// `(void) f()` suppresses #[\NoDiscard]: the inner call's result counts as used
// and a FREE with ZEND_FREE_VOID_CAST drops it (zend_compile.c:5771).
#[\NoDiscard]
function flagged(): int {
    return 0;
}

#[\NoDiscard("custom hint")]
function hinted(): int {
    return 1;
}

(void) flagged();
(void) hinted();
// without the cast the warning appears
flagged();

class C {
    #[\NoDiscard]
    public function m(): int {
        return 2;
    }
    #[\NoDiscard]
    public static function s(): int {
        return 3;
    }
}
$c = new C;
(void) $c->m();
(void) C::s();
$c->m();

$closure = #[\NoDiscard] function (): int {
    return 4;
};
(void) $closure();
$closure();
