<?php
// Keep the adjacent integer additions in the suspended generator frame.  This
// exercises the parked resume path for `Add $i 1 -> T; Yield T` and friends.
function parkedIntegerLeaf(&$seen, $start) {
    try {
        for ($i = $start; $i < $start + 2; ++$i) {
            $seen[] = $i;
            yield "i" . $i => $i;
            yield "i+1" => $i + 1;
            yield "i+2" => $i + 2;
            $sent = yield "send" => $i;
            yield "sent" => $sent;
        }
        return "leaf:$start";
    } catch (Throwable $e) {
        yield "caught" => get_class($e) . ':' . $e->getMessage();
        return "caught:$start";
    } finally {
        $seen[] = 'closed';
    }
}
function parkedIntegerRelay($source) { return yield from $source; }

$seen = [];
$leaf = parkedIntegerLeaf($seen, 1);
$stream = parkedIntegerRelay(parkedIntegerRelay($leaf));
foreach ($stream as $key => $value) {
    var_dump($key, $value);
    if ($key === 'send') var_dump($stream->send('reply'));
    if ($key === 'i+2' && $value === 3) {
        var_dump($stream->throw(new RuntimeException('boom')));
    }
}
var_dump($stream->getReturn(), $leaf->getReturn(), $seen);

$ref = 9223372036854775807;
function parkedOverflow(&$ref) {
    yield $ref;
    yield $ref + 1;
}
$overflow = parkedOverflow($ref);
var_dump($overflow->current(), $overflow->send(null));

$fiber = new Fiber(function () {
    $g = parkedIntegerRelay(parkedIntegerLeaf($local, 7));
    return Fiber::suspend($g);
});
$g = $fiber->start();
var_dump($g->current(), $g->next(), $fiber->resume('observed'), $fiber->getReturn());
