<?php
var_dump(PHP_VERSION, PHP_VERSION_ID, PHP_MAJOR_VERSION, PHP_MINOR_VERSION,
    PHP_RELEASE_VERSION, PHP_EXTRA_VERSION, phpversion(), zend_version());
foreach (['standard', 'openssl', 'mysqli', 'tokenizer'] as $extension) {
    var_dump(phpversion($extension));
}
var_dump(DEFAULT_INCLUDE_PATH, get_include_path());
