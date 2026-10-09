<?php
echo strpos("hello world", "o"), "|", (strpos("hello", "z") === false ? "f" : "t"), "\n";
echo str_replace("world", "php", "hello world"), "|", str_replace(["a","b"], "x", "abc"), "\n";
echo substr_count("aaa", "a"), "|", str_contains("abc", "b") ? "y" : "n", str_starts_with("abc", "ab") ? "y" : "n", str_ends_with("abc", "c") ? "y" : "n", "\n";
print_r(array_merge([1, 2], [3], ["k" => 4]));
echo json_encode([1, "two", 3.5, true, null]), "|", json_encode(["a" => 1, "b" => [2]]), "|", json_encode("q\"\\\n"), "\n";
echo json_encode(1.0), "|", json_encode(0.5), "\n";
