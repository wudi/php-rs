<?php
function scalar_array_return() { return [0]; }
function string_array_return() { return ['x']; }

scalar_array_return()[0] = 3;
$value = scalar_array_return();
$value[0] = 4;
string_array_return()[0] = 'y';

var_export([$value, string_array_return()]);
