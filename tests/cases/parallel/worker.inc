<?php
function parallel_record(string $job): array {
    static $sequence = 0;
    return [++$sequence, strtoupper($job)];
}
