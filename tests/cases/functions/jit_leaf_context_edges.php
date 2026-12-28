<?php
declare(strict_types=1);

function translated(string $s): string {
    return strtr($s, "xy\0", '12!');
}
function hasMarker(string $s): bool {
    return strpos($s, 'x') !== false;
}
function escaped(string $s): string {
    return str_replace(['<', '>'], ['&lt;', '&gt;'], $s);
}
function inspectText($s): array {
    return [translated($s), hasMarker($s), escaped($s)];
}

class Entry {
    public function __construct(public string $text) {}
    public function read(): string {
        return $this->text;
    }
}
class HookedEntry extends Entry {
    public string $text {
        get {
            if ($this->text === '') throw new Exception('empty');
            return strtoupper($this->text);
        }
    }
}
#[AllowDynamicProperties]
class DynamicEntry {
    public function read(): string { return $this->text; }
}

// Keep a real frame and exercise both the direct key transfer and the
// ordinary ASSIGN entry when the previous key owns a destructor.
function scanEntries(iterable $entries, $key = null): array {
    $out = [];
    try {
        foreach ($entries as $key => $entry) {
            $value = $entry->read();
            $out[$key] = inspectText($value);
        }
    } finally {
        ++$GLOBALS['finished'];
    }
    return $out;
}

$finished = 0;
$entry = new Entry('xyz');
$entries = ['first' => $entry, 7 => new Entry("a\0y"), 'last' => new Entry('<>')];
for ($i = 0; $i < 180; ++$i) $warm = scanEntries($entries);
var_dump($warm, $finished);
$alias =& $entry->text;
$alias = 'yx';
$dynamic = new DynamicEntry;
$dynamic->text = 'zx';
var_dump(scanEntries(new ArrayIterator([$entry, new HookedEntry('xy'), $dynamic])));
try {
    scanEntries([$entry, new HookedEntry(''), $dynamic]);
} catch (Exception $e) {
    echo $e->getMessage(), " ", $finished, "\n";
}
try {
    inspectText(123);
} catch (TypeError $e) {
    echo $e::class, "\n";
}

class OldKey {
    public function __destruct() { $GLOBALS['entry']->text = 'changed'; }
}
var_dump(scanEntries([$entry], new OldKey), $alias);

set_time_limit(30);
var_dump(scanEntries([$entry]), inspectText('xy'));
set_time_limit(0);
if (function_exists('pcntl_async_signals') && function_exists('posix_kill')) {
    pcntl_signal(SIGUSR1, function () use ($entry) {
        $entry->text = 'signal';
        throw new Exception(translated('xy'));
    });
    $previous = pcntl_async_signals(true);
    try {
        scanEntries($entries);
        posix_kill(posix_getpid(), SIGUSR1);
    } catch (Exception $e) {
        echo 'signal ', $e->getMessage(), "\n";
    } finally {
        pcntl_async_signals($previous);
        pcntl_signal(SIGUSR1, SIG_DFL);
    }
    var_dump(scanEntries([$entry]));
}

if (function_exists('pcov\\start')) {
    $line = (new ReflectionFunction('translated'))->getStartLine() + 1;
    pcov\start();
    scanEntries($entries);
    pcov\stop();
    $hits = pcov\collect(pcov\inclusive, [__FILE__]);
    if (($hits[__FILE__][$line] ?? 0) !== 1) throw new Exception('missing leaf coverage');
}
