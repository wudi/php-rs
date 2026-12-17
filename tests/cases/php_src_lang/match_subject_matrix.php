<?php
// Focused subject-lifetime and dispatch matrix from compiler-performance-investigation.md.
// Keep the labels stable: this is intended for byte-for-byte PHP comparisons.
$warnings = 0;
set_error_handler(function () use (&$warnings) { ++$warnings; return true; });
$emit = function (string $name, $value) { echo $name, '=', var_export($value, true), "\n"; };

$x = 1;
$emit('01-live-cv-assignment', (function () use (&$x) {
    $r = match ($x) { ($x = 2) + 10 => 'A', 1 => 'B', 2 => 'C', default => 'D' };
    return [$r, $x];
})());
$x = 1;
$emit('02-evaluated-subject', (function () use (&$x) {
    $r = match ($x + 0) { ($x = 2) + 10 => 'A', 1 => 'B', 2 => 'C', default => 'D' };
    return [$r, $x];
})());
$x = 1;
$mutate = function (&$v) { $v = 2; return 12; };
$emit('03-byref-condition', (function () use (&$x, $mutate) {
    $r = match ($x + 0) { $mutate($x) => 'A', 1 => 'B', 2 => 'C', default => 'D' };
    return [$r, $x];
})());
$emit('04-strict-int-string', [match (1) { 1 => 'int', '1' => 'string', default => 'miss' }, match ('1') { 1 => 'int', '1' => 'string', default => 'miss' }]);
$emit('05-first-match', match (1) { 1 => 'first', 1 => 'duplicate', default => 'miss' });
$emit('06-multi-label', match (8) { 4, 8, 16 => 'small', 32, 64 => 'medium', default => 'fallback' });
$emit('07-side-effect-order', (function () { $a = []; $r = match (2) { ($a[] = 1) === 2 => 'a', ($a[] = 2) === 2 => 'b', default => 'd' }; return [$r, $a]; })());
$emit('08-reference-subject', (function () { $v = 2; $ref =& $v; return [match ($ref) { 2 => 'reference', default => 'miss' }, $v]; })());
$emit('09-default-only', match (7) { default => 'default' });
$emit('10-default-only-undefined', (function () { unset($u); return match ($u) { default => 'default' }; })());
$emit('11-no-default-miss', (function () { try { return match (7) { 1 => 'one' }; } catch (Throwable $e) { return get_class($e); } })());
$emit('12-empty-match', (function () { try { return match (7) {}; } catch (Throwable $e) { return get_class($e); } })());
$emit('13-undefined-true-false-null', (function () { unset($u); return match ($u) { true => 'true', false => 'false', null => 'null', default => 'default' }; })());
$emit('14-two-int-default', match (9) { 1 => 'one', 2 => 'two', default => 'default' });
$emit('15-switch-loose', (function ($v) { switch ($v) { case 1: return 'int'; case '1': return 'string'; default: return 'default'; } })('1'));
$emit('16-switch-fallthrough', (function ($v) { $r = ''; switch ($v) { case 1: $r .= 'a'; case 2: $r .= 'b'; break; default: $r .= 'd'; } return $r; })(1));
$emit('17-destructor-default', (function () { $o = new class { function __destruct() { echo 'D'; } }; return match (3) { default => (print 'arm') && 'R' }; })());
$emit('18-temp-destructor', (function () { $o = new class { function __destruct() { echo 'D'; } }; $r = match ($o) { default => 'R' }; return $r; })());

// Exceptional edges and cleanup are kept explicit here: these are easy for
// dispatch lowering to accidentally reorder or retain.
$emit('19-live-condition-throw', (function () { $x = 1; try { return match ($x) { (throw new Exception('condition')) => 'bad', default => 'miss' }; } catch (Throwable $e) { return [$e->getMessage(), $x]; } })());
$emit('20-temp-condition-throw', (function () { try { return match (1 + 0) { (throw new Exception('condition')) => 'bad', default => 'miss' }; } catch (Throwable $e) { return $e->getMessage(); } })());
$emit('21-arm-throw-finally', (function () { $log = []; try { return match (1) { 1 => throw new Exception('arm'), default => 'miss' }; } catch (Throwable $e) { $log[] = $e->getMessage(); } finally { $log[] = 'finally'; } return $log; })());
$emit('22-condition-destructor-order', (function () { $state = (object) ['log' => []]; $o = new class ($state) { function __construct(private object $state) {} function __destruct() { $this->state->log[] = 'destruct'; } }; try { return match (1) { (function () use ($state) { $state->log[] = 'condition'; throw new Exception('x'); })() => 'bad', default => 'miss' }; } catch (Throwable $e) { $state->log[] = $e->getMessage(); } finally { $state->log[] = 'finally'; } return $state->log; })());
$emit('23-arm-ref-mutation', (function () { $x = 1; $ref =& $x; $r = match ($x) { 1 => ($ref = 2), default => 0 }; return [$r, $x, $ref]; })());
$emit('24-switch-fallthrough-throw-finally', (function () { $log = []; try { switch (1) { case 1: $log[] = 'one'; case 2: $log[] = 'two'; throw new Exception('switch'); default: $log[] = 'default'; } } catch (Throwable $e) { $log[] = $e->getMessage(); } finally { $log[] = 'finally'; } return $log; })());
$emit('25-no-match-default', (function () { return match (9) { 1 => 'one', default => 'default' }; })());
$line = __LINE__ + 1;
set_error_handler(function ($severity, $message, $file, $reportedLine) use (&$line) { $line = $reportedLine; return true; });
unset($undefined_matrix_subject);
match ($undefined_matrix_subject) { 1 => 'one', default => 'default' };
restore_error_handler();
$emit('26-undefined-diagnostic-line', $line);
$emit('warnings', $warnings);
restore_error_handler();
