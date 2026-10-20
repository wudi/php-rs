<?php
function h1() {}
function h2() {}

var_dump(get_error_handler());
set_error_handler('h1');
var_dump(get_error_handler());
set_error_handler('h2');
var_dump(get_error_handler());
restore_error_handler();
var_dump(get_error_handler());
restore_error_handler();
var_dump(get_error_handler());

var_dump(get_exception_handler());
set_exception_handler('h1');
var_dump(get_exception_handler());
set_exception_handler('h2');
var_dump(get_exception_handler());
restore_exception_handler();
var_dump(get_exception_handler());
restore_exception_handler();
var_dump(get_exception_handler());
