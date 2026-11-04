<?php
// zend_compile_func_decl_ex rejects any free function named assert
if (true) {
    function assert() {}
}
