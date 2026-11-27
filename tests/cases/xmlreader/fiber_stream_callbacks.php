<?php
// requires: xmlreader

// Two XML readers can suspend in their stream wrappers and resume in start order.
class FiberXmlInput {
    public $context;
    private string $name;
    private bool $sent = false;
    public function stream_open($path, $mode, $options, &$opened_path): bool {
        $this->name = substr($path, strlen('fiberxml://'));
        return true;
    }
    public function stream_read($count): string {
        if ($this->sent) {
            return '';
        }
        $value = Fiber::suspend('read:' . $this->name);
        $this->sent = true;
        return "<root value='$value'/>";
    }
    public function stream_eof(): bool {
        return $this->sent;
    }
    public function stream_stat(): array {
        return [];
    }
}
stream_wrapper_register('fiberxml', FiberXmlInput::class);
function read_fiber_xml(string $name): string {
    $stream = fopen('fiberxml://' . $name, 'rb');
    $reader = XMLReader::fromStream($stream);
    $reader->read();
    $value = $reader->getAttribute('value');
    $reader->close();
    fclose($stream);
    return $value;
}
$a = new Fiber(fn () => read_fiber_xml('a'));
$b = new Fiber(fn () => read_fiber_xml('b'));
echo $a->start(), "\n";
echo $b->start(), "\n";
$a->resume('answer-a');
echo $a->getReturn(), "\n";
$b->resume('answer-b');
echo $b->getReturn(), "\n";
