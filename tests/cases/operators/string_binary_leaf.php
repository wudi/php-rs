<?php
function has_text($haystack, $needle): bool {
    return str_contains($haystack, $needle);
}

function starts_text(string $haystack, string $needle): bool {
    return str_starts_with($haystack, $needle);
}

function ends_text($haystack, $needle): bool {
    return str_ends_with($haystack, $needle);
}

function find_text($haystack, $needle) {
    return strpos($haystack, $needle);
}

var_dump(has_text('hello world', 'world'));
var_dump(has_text('hello world', ''));
var_dump(starts_text('hello world', 'hello'));
var_dump(ends_text('hello world', 'world'));
var_dump(has_text('hello', 'x'));
var_dump(has_text(12, 2));
var_dump(find_text('hello world', 'world'));
var_dump(find_text('hello world', 'x'));
