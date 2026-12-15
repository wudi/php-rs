<?php
// assert_not_short_circuited in compile_return.
function &get_bar_ref($foo) {
    return $foo?->bar;
}
