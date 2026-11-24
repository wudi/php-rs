<?php
// zend_binary_strncmp/strcasecmp: memcmp over the common prefix, then
// ZEND_THREEWAY_COMPARE on the clamped lengths — never the length difference
var_dump(strncmp("Hello\0world", "Hello\0", 12));
var_dump(strncmp("abc", "abcde", 5));
var_dump(strncmp("abcde", "abc", 5));
var_dump(strncmp("abc", "abc", 5));
var_dump(strncmp("abcde", "abc", PHP_INT_MAX));
var_dump(strncasecmp("HeLLo\0", "hello\0x", 12));
var_dump(strcmp("abc", "abcde"));
var_dump(strcasecmp("AB", "abc"));
