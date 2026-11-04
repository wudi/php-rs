<?php
// zend_assert_not_short_circuited in zend_compile_return.
function &get_bar_ref($foo) {
    return $foo?->bar;
}
