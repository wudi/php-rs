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

function find_last_text($haystack, $needle) {
    return strrpos($haystack, $needle);
}

function lower_text($value) {
    return strtolower($value);
}

function upper_text($value): string {
    return strtoupper($value);
}

function slice_text($value, $offset) {
    return substr($value, $offset);
}

function slice_text_length($value, $offset, $length) {
    return substr($value, $offset, $length);
}

function byte_code($value) {
    return ord($value);
}

var_dump(has_text('hello world', 'world'));
var_dump(has_text('hello world', ''));
var_dump(starts_text('hello world', 'hello'));
var_dump(ends_text('hello world', 'world'));
var_dump(has_text('hello', 'x'));
var_dump(has_text(12, 2));
var_dump(find_text('hello world', 'world'));
var_dump(find_text('hello world', 'x'));
var_dump(find_last_text('hello world world', 'world'));
var_dump(lower_text('Hello WORLD'));
var_dump(upper_text('Hello world'));
var_dump(slice_text('hello world', 6));
var_dump(slice_text_length('hello world', 0, 5));
var_dump(byte_code('A'));
