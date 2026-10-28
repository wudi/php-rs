<?php
// operator overloading: arithmetic, bitwise, shifts, pow, comparison, casts
$n = gmp_init(42);
var_dump($n + 1, $n - 50, $n * 2, $n / 5, $n % 5, $n ** 2);
var_dump(1 + $n, 50 - $n, 2 * $n, 100 / $n);
var_dump($n | 1, $n & 0xf, $n ^ 0xff, ~$n, $n << 3, $n >> 2);
var_dump(-$n, +$n);
var_dump($n == 42, $n == "42", $n < 43, $n <=> 42, $n <=> "100");
var_dump((string) $n, (int) $n, (float) $n, (bool) $n);
var_dump(gmp_init(0) == 0, (bool) gmp_init(0), (bool) gmp_init(-1));
var_dump("12" + gmp_init(30), 2.5 + gmp_init(1));
$s = gmp_init("123456789012345678901234567890");
var_dump($s + 1, $s * $s, ($s ** 2) == $s * $s);
var_dump(array_sum([gmp_init(1), gmp_init(2), 3]));
var_dump(gmp_strval($n + 0.0));
try { $n + ""; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $n + null; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $n + []; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $n << -1; } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { $n ** -1; } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
