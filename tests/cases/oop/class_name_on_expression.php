<?php
// zend_compile_binary_op folds constant operands, so `::class` on the
// result is the compile-time "Cannot use \"::class\" on <type>" error.
(1+1)::class;
