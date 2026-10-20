<?php
include __DIR__ . '/inc_helper.php';
include_once __DIR__ . '/inc_helper.php';

$files = get_included_files();
var_dump($files === [
    __FILE__,
    __DIR__ . '/inc_helper.php',
]);
var_dump(get_required_files() === $files);
