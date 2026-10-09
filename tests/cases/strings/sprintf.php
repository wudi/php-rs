<?php
echo sprintf("%d %s %f", 42, "hi", 1.5), "\n";
echo sprintf("%05.2f|%x|%-6s|", 3.14159, 255, "ab"), "\n";
printf("[%d]\n", 7);
echo number_format(1234567.891, 2), "|", number_format(1234567, 0, ",", " "), "\n";
echo str_repeat("ab", 3), "|", str_pad("x", 5, "0", 1), "|", ucfirst("hello"), "\n";
echo sprintf("%'-6s|", "ab"), "\n";
