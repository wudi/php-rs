<?php
// Check the kind of failure and recovery, since the native stack depth and
// the allocation that crosses the memory limit differ between interpreters.
if ($argc === 1) {
    foreach (['stack', 'memory'] as $mode) {
        $output = [];
        exec(escapeshellarg(PHP_BINARY)
            . ' -n -d zend.max_allowed_stack_size=2M -d memory_limit=32M '
            . escapeshellarg(__FILE__) . ' ' . $mode . ' 2>&1', $output, $status);
        if ($mode === 'stack') {
            var_dump($status, $output);
        } else {
            var_dump($status !== 0, str_contains(implode("\n", $output), 'Allowed memory size'));
        }
    }
    exit;
}

class Payload {
    public function __construct(public string $text) {}
    public function bytes(): string { return $this->text; }
}
function getBytes(Payload $p): string { return rtrim($p->bytes(), "\0"); }
function nestedBytes(Payload $p, int $depth): string {
    $text = getBytes($p);
    if ($depth === 0) return $text;
    return array_map('nestedBytes', [$p], [$depth - 1])[0];
}

$p = new Payload('ok');
for ($i = 0; $i < 180; ++$i) nestedBytes($p, 2);
if ($argv[1] === 'stack') {
    try { nestedBytes($p, 12000); }
    catch (Error $e) {
        if (!str_contains($e->getMessage(), 'Maximum call stack size')) throw $e;
        echo "stack limit\n";
    }
    echo nestedBytes($p, 2), "\n";
} else {
    $kept = [];
    for ($i = 0; $i < 320; ++$i) {
        $p->text = str_repeat('x', 131072) . "\0";
        $kept[] = getBytes($p);
    }
}
