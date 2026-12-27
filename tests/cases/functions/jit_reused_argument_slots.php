<?php
declare(strict_types=1);

function editText($s, $i, $delta) {
    return substr_replace($s, '*', $i - $delta, 1 + $delta);
}

function windowText($s, $i, $width) {
    return substr($s, $i * 2, 9 % $width);
}

class SourceText {
    public function __construct(public string $value) {}
    public function read(): string { return $this->value; }
}

class HookedText extends SourceText {
    public int $reads = 0;
    public string $value {
        get {
            ++$this->reads;
            if ($this->reads === 2) {
                throw new RuntimeException('read failed');
            }
            return $this->value;
        }
    }
}

#[AllowDynamicProperties]
class DynamicText {
    public function read(): string { return $this->value; }
}

class ReceiverText {
    public int $calls = 0;
    public function accept(string $text): string {
        ++$this->calls;
        return '[' . $text . ']';
    }
}

class ThrowingReceiver extends ReceiverText {
    public function accept(string $text): string {
        ++$this->calls;
        throw new RuntimeException($text);
    }
}

function transferText($receiver, $source, $offset) {
    return $receiver->accept(substr($source->read(), 1, $offset * 2));
}

$source = new SourceText(str_repeat('abc', 6));
$receiver = new ReceiverText();
for ($i = 0; $i < 300; ++$i) {
    $edited = editText('abcdef', 3, (bool) ($i % 2));
    $window = windowText('abcdef', $i % 2, 5);
    $sent = transferText($receiver, $source, 2);
}
var_dump($edited, $window, $sent, editText('abcdef', 2, false));
var_dump(windowText('abcdef', '1', 4), windowText('abcdef', true, 2));
foreach ([[PHP_INT_MAX, 3], [1, false], [1, []]] as [$i, $width]) {
    try {
        var_dump(windowText('abcdef', $i, $width));
    } catch (Throwable $e) {
        echo get_class($e), "\n";
    }
}

$alias =& $source->value;
$alias = str_repeat('pq', 7);
var_dump(transferText($receiver, $source, 3));
debug_zval_dump($alias);
$hook = new HookedText('hooked');
$dynamic = new DynamicText();
$dynamic->value = 'dynamic';
$thrower = new ThrowingReceiver();
foreach ([[$receiver, $hook], [$receiver, $hook], [$receiver, $dynamic], [$thrower, $source]] as [$r, $s]) {
    try {
        var_dump(transferText($r, $s, 2));
    } catch (Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump($receiver->calls, $thrower->calls, $hook->reads);
$weak = WeakReference::create($dynamic);
unset($s, $dynamic);
gc_collect_cycles();
var_dump($weak->get());
