<?php
// zend_compile_pipe: the arrow function on the right needs parentheses.
42
    |> fn($x) => $x < 42
    |> fn($x) => var_dump($x);
