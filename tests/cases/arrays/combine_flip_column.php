<?php
print_r(array_combine(["a", "b"], [1, 2]));
print_r(array_flip(["x" => 1, "y" => 2]));
print_r(array_column([["id" => 1, "n" => "A"], ["id" => 2, "n" => "B"]], "n", "id"));
print_r(array_unique([1, 2, 2, 3, 1]));
print_r(array_diff([1, 2, 3, 4], [2, 4]));
print_r(array_intersect([1, 2, 3, 4], [2, 4, 6]));
print_r(array_chunk([1, 2, 3, 4, 5], 2));
print_r(array_chunk(["a" => 1, "b" => 2, "c" => 3], 2, true));
