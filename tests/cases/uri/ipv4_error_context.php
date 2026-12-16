<?php
// Validation errors in IPv4 parts end at the host boundary.
foreach (['1.2.3.4.5:99/path', '1.2.3.4.5.6?x', '1.2.3.999/abc', '1..4/a', '1.2.3.4.5#x'] as $authority) {
    $errors = [];
    var_dump(Uri\WhatWg\Url::parse('https://' . $authority, null, $errors));
    foreach ($errors as $error) {
        var_dump($error->context);
    }
}
