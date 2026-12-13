<?php
function relayMixed($inner) {
    return yield from $inner;
}
function mixedFragments() {
    try {
        for ($i = 0; $i < 3; ++$i) {
            yield "expr" => $i + 1;
            yield "literal" => ":";
            yield "local" => $i;
        }
        return "end";
    } catch (Exception $e) {
        yield "caught" => $e->getMessage();
        yield "tail" => "done";
        return "caught";
    } finally {
        echo "closed\n";
    }
}
foreach ([0, 6, 12] as $depth) {
    $leaf = mixedFragments();
    $stream = $leaf;
    for ($i = 0; $i < $depth; ++$i) $stream = relayMixed($stream);
    foreach ($stream as $k => $v) {
        var_dump($k, $v, $leaf->current(), $stream->key());
        if ($k === "literal" && $leaf->current() === ":" && $depth === 6) {
            var_dump($stream->throw(new Exception("injected")));
        }
        if ($k === "expr" && $v === 2 && $depth === 12) {
            $leaf->next();
            var_dump($stream->current());
        }
    }
    var_dump($stream->getReturn(), $leaf->getReturn());
}
