<?php
// The reported figures share the reference's units: the real usage is always
// whole chunks, the plain one counts what PHP asked for.
$base = memory_get_usage();
printf("base>0: %d\n", $base > 0);
printf("base<2M: %d\n", $base < 2 * 1024 * 1024);
printf("real=2M: %d\n", memory_get_usage(true) === 2 * 1024 * 1024);
printf("peak>=base: %d\n", memory_get_peak_usage() >= $base);
printf("peakreal=2M: %d\n", memory_get_peak_usage(true) === 2 * 1024 * 1024);

$s = str_repeat("x", 1024 * 1024);
$grown = memory_get_usage() - $base;
// one 1 MB string plus bookkeeping: 1M rounded up to a page plus the
// zend_string header
printf("grew in range: %d\n", $grown >= 1024 * 1024 && $grown < 1100 * 1024);
printf("real still 2M: %d\n", memory_get_usage(true) === 2 * 1024 * 1024);
printf("peak tracks: %d\n", memory_get_peak_usage() >= $base + $grown);

unset($s);
printf("back to base: %d\n", memory_get_usage() === $base);

// memory_reset_peak_usage drops the peak to the current usage
$a = str_repeat("y", 1024 * 1024);
unset($a);
memory_reset_peak_usage();
printf("peak reset: %d\n", memory_get_peak_usage() === memory_get_usage());

// crossing into a second chunk doubles the real usage
$big = str_repeat("z", 2 * 1024 * 1024);
printf("real 4M: %d\n", memory_get_usage(true) === 4 * 1024 * 1024);
printf("plain >2M: %d\n", memory_get_usage() > 2 * 1024 * 1024);
