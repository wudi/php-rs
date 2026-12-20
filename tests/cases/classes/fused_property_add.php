<?php
class FusedPropertyBox {
    public $value = 3;
}

$box = new FusedPropertyBox;
$sum = 0;
for ($i = 0; $i < 3; $i++) {
    $sum = $sum + $box->value;
}

$box->value = 4;
$property_ref =& $box->value;
$property_ref = 5;
$ref_sum = 0;
$ref_sum = $ref_sum + $box->value;

unset($box->value);
set_error_handler(function ($code, $message) {
    echo $code, ':', $message, "\n";
});
$missing_sum = 0;
$missing_sum = $missing_sum + $box->value;
restore_error_handler();

var_export([$sum, $ref_sum, $missing_sum]);
