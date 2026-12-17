<?php
class OpenValue { public $v = 4; }
class NullableValue { public ?int $v; }
class NumberValue { public int $v = 4; }
class RestrictedValue { public private(set) ?int $v = 4; }
class LockedValue {
    public readonly ?int $v;
    function __construct() { $this->v = 4; }
}
class HookValue {
    public $v = 4 { set { echo "hook\n"; $this->v = $value; } }
}
class MagicValue { function __set($key, $value) { echo "magic\n"; } }

function assignValue($o, $init) {
    if ($init) $v = 3;
    $o->v = $v;
}
function assignByName($o, $name) {
    return $o->$name = $missing;
}
function reportFailure(Throwable $e) {
    echo get_class($e), ' ', $e->getPrevious()?->getMessage() ?? $e->getMessage(), "\n";
}
set_error_handler(function () { throw new Exception('warning'); });
foreach ([new OpenValue, new NullableValue, new NumberValue, new RestrictedValue,
          new LockedValue, new HookValue, new MagicValue, new stdClass] as $o) {
    echo get_class($o), "\n";
    try { assignValue($o, false); } catch (Throwable $e) { reportFailure($e); }
    var_dump(get_object_vars($o));
    try { assignValue($o, true); } catch (Throwable $e) { reportFailure($e); }
    try { assignValue($o, false); } catch (Throwable $e) { reportFailure($e); }
    var_dump(get_object_vars($o));
}
$o = new OpenValue;
foreach ([new NullableValue, new NumberValue] as $target) {
    $target->v = 7;
    $o->v =& $target->v;
    try { assignByName($o, 'v'); } catch (Throwable $e) { reportFailure($e); }
    var_dump($target->v);
}
restore_error_handler();
