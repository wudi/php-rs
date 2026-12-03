<?php
set_time_limit(1);
ini_set('max_execution_time', '3');
$end = hrtime(true) + 1_200_000_000;
while (hrtime(true) < $end) {
}
echo ini_get('max_execution_time'), " seconds\n";
