<?php
// uncaught exception: full stack trace with args
function inner($a, $b) { throw new RuntimeException("deep"); }
function middle($x) { inner($x, ["k" => 1]); }
function outer() { middle(5); }
outer();
