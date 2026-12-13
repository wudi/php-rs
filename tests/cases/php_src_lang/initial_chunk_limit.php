<?php
// The first small allocation uses the existing chunk even when the CLI
// installs the limit before any request storage is charged (bug #70258).
if (($argv[1] ?? '') !== 'child') {
    exec(escapeshellarg(PHP_BINARY) . ' -n -d memory_limit=2M '
        . escapeshellarg(__FILE__) . ' child 2>&1', $lines, $status);
    var_dump(in_array('constructed', $lines, true));
    var_dump(substr_count(implode("\n", $lines), 'Fatal error: Allowed memory size'), $status);
    exit;
}
class InitialChunk {
    public function fill() {
        echo "constructed\n";
        $array = ['key' => true];
        for ($i = 0; $i < 200000; ++$i) $array[] = 1;
    }
}
(new InitialChunk())->fill();
