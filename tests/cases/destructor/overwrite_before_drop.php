<?php
final class WriteBox {
    public $v;
    public function replace($next) { $this->v = $next; }
}
function replaceOther(WriteBox $box, $next) { $box->v = $next; }
final class OldValue {
    public function __construct(private WriteBox $box, private bool $fail) {}
    public function __destruct() {
        echo "saw ", $this->box->v, "\n";
        if ($this->fail) throw new Exception("on release");
    }
}
$box = new WriteBox;
for ($i = 0; $i < 500; ++$i) {
    $box->replace($i);
    replaceOther($box, $i + 1);
}
foreach ([false, true] as $fail) {
    $box->v = new OldValue($box, $fail);
    try { $box->replace("method"); }
    catch (Exception $e) { echo $e->getMessage(), "\n"; }
    $box->v = new OldValue($box, $fail);
    try { replaceOther($box, "function"); }
    catch (Exception $e) { echo $e->getMessage(), "\n"; }
}
echo $box->v, "\n";
