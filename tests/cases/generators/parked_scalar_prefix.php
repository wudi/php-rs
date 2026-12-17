<?php
function prefix_parent(Generator $g): Generator {
    try {
        return yield from $g;
    } finally {
        echo "parent\n";
    }
}
function prefix_trace(int $n) {
    echo $n, ' ', implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
}
final class PrefixOwner {
    function __destruct() { prefix_trace(-1); }
}
function scalar_steps(&$alias): Generator {
    $owner = new PrefixOwner;
    $n = 0;
    try {
        for ($i = 0; $i < 3; ++$i) {
            $n += 2;
            yield $n * 2;
        }
        $n++; $n++; $n++; $n++; $n++; $n++;
        $n++; $n++; $n++; $n++; $n++; $n++;
        $n++; $n++; $n++; $n++; $n++; $n++;
        prefix_trace($n);
        yield $n;
        ++$n;
        $alias += 3;
        $owner = 2;
        yield $n;
        ++$n;
        $large = PHP_INT_MAX;
        yield 1;
        ++$large;
        var_dump(is_float($large));
        $sent = yield $n;
        return [$n, $alias, $sent];
    } finally {
        echo "leaf $n\n";
    }
}
foreach (['send', 'throw', 'close'] as $action) {
    $v = 7;
    $root = prefix_parent(prefix_parent(scalar_steps($v)));
    $root->rewind();
    echo $root->current(), "\n";
    $root->next();
    echo $root->current(), "\n";
    if ($action === 'send') {
        for ($i = 0; $i < 5; ++$i) {
            $root->next();
            echo $root->key(), ' ', $root->current(), ' ', $v, "\n";
        }
        $root->send('end');
        echo json_encode($root->getReturn()), "\n";
    } elseif ($action === 'throw') {
        try {
            $root->throw(new Exception('stop'));
        } catch (Exception $e) {
            echo $e->getMessage(), "\n";
        }
    }
    unset($root);
}
