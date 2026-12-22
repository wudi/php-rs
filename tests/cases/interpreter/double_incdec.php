<?php
declare(strict_types=1);

$value = 1.5;
var_dump(++$value);
var_dump($value++);
var_dump($value);
var_dump(--$value);
var_dump($value--);
var_dump($value);

// References must keep the generic reference-following path.
$alias = &$value;
++$alias;
var_dump($value);

// Non-finite values use the same IEEE arithmetic as the generic path.
$infinity = INF;
var_dump(++$infinity);
$nan = NAN;
var_dump(--$nan);
