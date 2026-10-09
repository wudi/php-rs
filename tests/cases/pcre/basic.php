<?php
echo preg_replace("/world/", "php", "hello world"), "\n";
echo preg_replace("/[aeiou]/i", "*", "Hello"), "\n";
echo preg_replace("/\\s+/", "-", "a  b   c"), "\n";
print_r(preg_split("/,\\s*/", "a, b ,c"));
echo preg_match("/^\\d+$/", "123") ? "num" : "no", "|", preg_match("/^\\d+$/", "12a") ? "num" : "no", "\n";
