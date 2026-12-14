<?php
// Fill the last locals, exit in several ways, then reuse the same layout.
function slotProbe($width) {
    $body = '';
    for ($i = 0; $i < $width; ++$i) {
        $last = '$x' . $i;
        $body .= $last . ' = $value;';
    }
    return eval('return static function ($value, $mode = "read") {
        if ($mode !== "read") { ' . $body . '
            if ($mode === "throw") throw new Exception("exit");
            if ($mode === "pause") Fiber::suspend(' . $last . ');
        }
        return [' . $last . ' ?? null, func_get_args()];
    };');
}
foreach ([1, 8, 64, 499, 506, 510, 511, 512, 513, 520] as $width) {
    $probe = slotProbe($width);
    $obj = (object)['width' => $width];
    $weak = WeakReference::create($obj);
    $a = new Fiber(static fn($arg) => $probe($arg, 'pause'));
    $b = new Fiber(static fn($arg) => $probe($arg, 'pause'));
    $first = $a->start($width);
    $second = $b->start(-$width);
    $a->resume();
    try {
        $probe($obj, 'throw');
    } catch (Exception $e) {
        unset($e);
    }
    unset($obj);
    $read = $probe(5);
    $b->resume();
    echo json_encode([$first, $second, $a->getReturn(), $b->getReturn(),
        $read, $weak->get(), $probe(9, 'write', 17), $probe(3)]), "\n";
}
