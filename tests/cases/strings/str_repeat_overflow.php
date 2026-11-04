<?php
// `zend_string_safe_falloc` requests `nmemb * size + aligned string header`
// up front. A size_t wrap is Zend's integer-overflow fatal, raised before
// anything is built — this used to abort the process with a Rust capacity
// overflow instead.
echo "before\n";
var_dump(str_repeat("ab", PHP_INT_MAX));
echo "unreachable\n";
