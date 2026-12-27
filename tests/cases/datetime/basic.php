<?php
$ts = 1700000000; // 2023-11-14 22:13:20 UTC
echo date("Y-m-d H:i:s", $ts), "\n";
echo date("l jS F Y", $ts), "\n";
echo date("D M n j y g:i:a", $ts), "\n";
echo date("N w z L U", $ts), "\n";
echo date("c", $ts), "\n";
echo strtotime("2023-11-14 22:13:20"), "|", strtotime("2023-11-14"), "\n";
echo mktime(22, 13, 20, 11, 14, 2023), "\n";
echo date("t", $ts), "|", date("t", strtotime("2024-02-10")), "\n";

// Signed years, zero padding, and the expanded-year sign boundary.
foreach (['-0009', '0000', '0001', '0999', '9999', '+10000'] as $year) {
    $date = new DateTimeImmutable("$year-01-02 03:04:05 UTC");
    echo $date->format('Y x X y W m d h H i s'), "\n";
    echo gmdate('Y x X y W m d h H i s T e p', $date->getTimestamp()), "\n";
}
