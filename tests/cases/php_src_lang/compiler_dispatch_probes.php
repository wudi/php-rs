<?php
// Small, deterministic probes for literal dispatch lowering.  Keep each probe
// independent: this file is also loaded repeatedly by the warm source-cache test.
function dispatch_probe(int $n): array {
    $out = [];
    $x = 1;
    $out[] = match ($x) { 1 => 'strict-int', '1' => 'strict-string', default => 'miss' };
    $out[] = match ('1') { 1 => 'wrong-type', '1' => 'strict-string', default => 'miss' };
    $out[] = match ($x) { 1 => 'first', 1 => 'duplicate', default => 'miss' };
    $out[] = match ($n) { 4, 8, 16 => 'small', 32, 64, 128 => 'medium', default => 'fallback' };
    $out[] = match ('id' . str_pad((string) $n, 4, '0', STR_PAD_LEFT)) {
        'id0000' => 0, 'id0001' => 1, 'id0002' => 2, 'id0003' => 3,
        'id0004' => 4, 'id0008' => 8, 'id0016' => 16, default => -1,
    };
    $out[] = match ($n) { 0 => 'zero', default => 'nonzero' };
    $out[] = (function () use (&$x) { return match ($x) { 1 => ++$x, default => 0 }; })();
    $out[] = $x;
    $ref =& $x;
    $out[] = match ($ref) { 2 => 'reference', default => 'reference-miss' };
    try { $out[] = match ($n) { 999 => throw new RuntimeException('unreachable'), default => 'safe' }; }
    catch (Throwable $e) { $out[] = $e->getMessage(); }
    $o = new class { function __destruct() { echo 'D'; } };
    $out[] = match ($n) { 1 => 'cleanup', default => 'cleanup-fallback' };
    unset($o);
    $out[] = switch_probe($n);
    $out[] = eval('return match (' . $n . ') { 1 => "eval-hit", default => "eval-miss" };');
    return $out;
}
function switch_probe($value): string {
    switch ($value) {
        case 1: return 'switch-one';
        case '1': return 'switch-string-one';
        case 4: case 8: return 'switch-small';
        default: return 'switch-default';
    }
}
foreach ([1, 4, 8, 16, 257] as $n) echo json_encode(dispatch_probe($n)), "\n";
