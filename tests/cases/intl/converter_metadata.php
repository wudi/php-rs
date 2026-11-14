<?php
// requires: intl
echo hash('sha256', serialize(UConverter::getAvailable())), "\n";
var_dump(UConverter::getStandards());
foreach (['utf-0008', 'u t.f+8', 'latin-0001', "UTF-8\0suffix", 'UTF-8,version=1',
    '', 'unknown', str_repeat('-', 55) . 'utf8', str_repeat('-', 56) . 'utf8'] as $name) {
    var_dump(UConverter::getAliases($name), intl_get_error_code(), intl_get_error_message());
}
