<?php
// range() classifies each boundary like php_range_process_input (array.c:2933)
var_dump(range('a', 'h', 2.0));
var_dump(range('A', 'D'));
var_dump(range('d', 'A', 2));
var_dump(range('5', '5'));
var_dump(range('1', '10', 3));
var_dump(range(4.5, 4.2, 0.1));
try { range('', 3); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
try { range('ab', 3); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range('a', 3); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range('a', 'z', 100); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(1, 3, -1); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(1, 7, 0); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(1.0, 7.0, fdiv(0, 0)); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(0, 100_000_000_000, 0.1); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(PHP_INT_MIN, PHP_INT_MAX, 1); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
var_dump(count(range(PHP_INT_MIN + 513, PHP_INT_MIN)));
