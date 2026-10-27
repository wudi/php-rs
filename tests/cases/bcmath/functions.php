<?php
// bcadd/bcsub/bcmul/bcdiv/bcmod/bcpow/bcsqrt/bccomp scale rules (ext/bcmath)
echo bcadd("1.5", "2.25"), "\n";
echo bcadd("1.50", "2.25", 1), "\n";
echo bcsub("1.5", "2.25"), "\n";
echo bcmul("1.50", "2.5"), "\n";
echo bcmul("1.5", "2.5", 1), "\n";
echo bcdiv("1", "3", 5), "\n";
echo bcmod("7.5", "2.5"), "\n";
echo bcpow("1.50", "2"), "\n";
echo bcpow("2", "10", 0), "\n";
echo bcpow("-0.4", "-3", 6), "\n";
echo bcsqrt("2", 10), "\n";
echo bccomp("1.5", "1.50"), "\n";
echo bccomp("0.001", "-0.0011", 0), "\n";
// bcscale() reads and writes the running scale
echo bcscale(), "\n";
echo bcscale(3), "\n";
echo bcdiv("1", "8"), "\n";
echo bcscale(0), "\n";
