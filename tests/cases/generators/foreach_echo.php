<?php
function displayPieces($source) {
    foreach ($source as $piece) {
        echo $piece;
    }
}
function chunks($items) {
    foreach ($items as $item) yield $item;
}
function relayPieces($source) {
    yield from $source;
}
ob_start();
for ($i = 0; $i < 100; ++$i) displayPieces(chunks(['a', 'b']));
var_dump(ob_get_clean() === str_repeat('ab', 100));
// Cross several polling boundaries and check every byte, including the last.
$parts = range(0, 1050);
ob_start();
displayPieces(relayPieces(chunks($parts)));
var_dump(ob_get_clean() === implode('', $parts));
displayPieces(chunks([]));
displayPieces(relayPieces(chunks(['x', '', 7, null, false, true, "\n"])));

class PrintPiece {
    function __construct(private string $text) {}
    function __toString(): string {
        if ($this->text === 'fail') throw new RuntimeException('conversion');
        return $this->text;
    }
    function __destruct() { echo "[drop $this->text]"; }
}
function changingPieces() {
    try {
        yield new PrintPiece('first');
        yield 'second';
        yield new PrintPiece('fail');
        yield 'unreachable';
    } finally {
        echo '[closed]';
    }
}
try {
    displayPieces(changingPieces());
} catch (RuntimeException $e) {
    echo '[', $e->getMessage(), '] ', $e->getTrace()[0]['line'], "\n";
}

function brokenPieces() {
    yield 'before';
    throw new RuntimeException('fetch');
}
try {
    displayPieces(brokenPieces());
} catch (RuntimeException $e) {
    echo '[', $e->getMessage(), '] ', $e->getTrace()[0]['line'], "\n";
}

// Reenter the consumer while the output handler is active.
$events = [];
set_error_handler(function ($level, $message, $file, $line) use (&$events) {
    $events[] = "$level@$line";
    return true;
}, E_DEPRECATED);
ob_start(function ($s) use (&$events) {
    if ($s !== '') {
        $events[] = $s;
        displayPieces(chunks(['hidden']));
    }
    return strtoupper($s);
}, 1);
displayPieces(chunks(['one', 'two', 'three']));
ob_end_flush();
restore_error_handler();
echo "\n", implode(',', $events), "\n";

// The consumer must reread the live cursor after an output callback.
$source = chunks(['a', 'b', 'skipped', 'c']);
ob_start(function ($s) use ($source) {
    if ($s === 'b') $source->next();
    return "[$s]";
}, 1);
displayPieces($source);
ob_end_flush();
echo "\n";

function references($source, &$piece) {
    foreach ($source as $piece) {
        echo $piece;
    }
}
for ($i = 0; $i < 100; ++$i) references(chunks(['']), $alias);
references(chunks(['ref', '-last']), $alias);
echo ':', $alias, "\n";

function pausingPieces() {
    yield 'start-';
    yield Fiber::suspend('paused');
    yield '-end';
}
$fiber = new Fiber(fn() => displayPieces(pausingPieces()));
echo $fiber->start(), '-';
$fiber->resume('resume');
echo "\n";
