<?php
class ReaderOwner {
    public $reader;
    public int $progress = 0;

    public function read() {
        $value = $this->reader->detach($this);
        ++$this->progress;
        return $value;
    }
    public function discard() {
        $this->reader->detach($this);
        ++$this->progress;
    }
    public function framed() {
        try {
            return $this->reader->detach($this);
        } finally {
            ++$this->progress;
        }
    }
}

class DetachableReader {
    public function __construct(private ReaderOwner $owner, private int $i) {}
    public function detach(ReaderOwner $parent): int {
        if ($this->i === 302) {
            ob_start();
            debug_zval_dump($this);
            preg_match('/refcount\(\d+\)/', ob_get_clean(), $m);
            echo $m[0], "\n";
        }
        if ($this->i >= 300) $parent->reader = null;
        return $this->i;
    }
    public function __destruct() {
        if ($this->i >= 300) {
            echo $this->i, ' ', $this->owner->progress, "\n";
            if ($this->i & 1) throw new Exception('drop');
        }
    }
}

foreach (['read', 'discard', 'framed'] as $method) {
    $owner = new ReaderOwner;
    for ($i = 0; $i < 304; ++$i) {
        $owner->reader = new DetachableReader($owner, $i);
        try { $result = $owner->$method(); }
        catch (Exception $e) { echo $e->getMessage(), "\n"; }
    }
    var_dump($result, $owner->progress);
}
