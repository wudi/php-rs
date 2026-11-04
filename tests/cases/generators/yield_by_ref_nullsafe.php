<?php
// zend_compile_yield: a by-ref generator cannot yield a nullsafe chain.
function &test($object) {
    yield $object->y?->y;
}
