<?php
class StoredArgument {}
class ArgumentHolder {
    public ?StoredArgument $target = null;
    public $untyped;
    public function typed(StoredArgument $value): void { $this->target = $value; }
    public function plain($value): void { $this->untyped = $value; }
    public function fluent($value): self { $this->untyped = $value; return $this; }
}
function observeSetterArguments() {
    $box = new ArgumentHolder;
    for ($i = 0; $i < 4; ++$i) {
        $value = new StoredArgument;
        $box->target = null;
        $box->untyped = null;
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $box->typed($value);
        echo 'typed ', gc_status()['roots'] - $before, "\n";
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $box->plain($value);
        echo 'plain ', gc_status()['roots'] - $before, "\n";
        $box->untyped = null;
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $same = $box->fluent($value);
        echo 'fluent ', gc_status()['roots'] - $before, "\n";
        var_dump($same === $box, $box->untyped === $value);
    }
}
observeSetterArguments();
