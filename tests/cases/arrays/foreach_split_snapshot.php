<?php
function drain_parts($parts, $mode = 0) {
    $parts = is_array($parts) ? $parts : explode('.', $parts);
    foreach ($parts as $i => $part) {
        unset($parts[$i]);
        if ($mode === 1) return [$part, $i, $parts];
        if ($mode === 2) {
            $parts[] = $part;
            continue;
        }
        if ($mode === 3) {
            $parts[] = 'break';
            break;
        }
        if ($mode === 4) {
            Fiber::suspend([$part, $parts]);
            $parts[] = 'resumed';
        }
    }
    return [$part ?? null, $i ?? null, $parts];
}

function split_bytes($text, $fail) {
    try {
        $a = explode("\0", $text);
        foreach ($a as $k => $text) {
            unset($a[$k]);
            if ($fail) throw new Exception($text);
        }
    } catch (Exception $e) {
        $a[] = $e->getMessage();
    }
    return [$k, $text, $a];
}

function last_token($s) {
    foreach (explode('/', $s) as $k => $v) {
        if ($v === 'stop') break;
    }
    return $k . ':' . $v;
}

function token_length($s) {
    $length = 0;
    foreach (explode(':', $s) as $s) $length += strlen($s);
    return $length;
}

// Keep the direct callers hot as well as the loops they invoke.
function warm_splits($s) {
    drain_parts($s);
    split_bytes($s, false);
    return token_length($s) + strlen(last_token($s));
}

for ($i = 0; $i < 400; ++$i) $total = warm_splits("part$i");
var_dump($total);
foreach (['one', 'a/b/c', '', 'stop', 'ab:cd', str_repeat('k', 128), str_repeat('v', 129)] as $s) {
    var_dump(last_token($s), token_length($s));
}
foreach (['solo', 'a.b.', '', '0', "x\0y", 42, [], ['a', 'b'], [8 => 'last']] as $input) {
    for ($mode = 0; $mode < 4; ++$mode) {
        var_dump(drain_parts($input, $mode));
    }
}
var_dump(split_bytes('caught', true), split_bytes("a\0b", false));
$f = new Fiber(fn() => drain_parts('one', 4));
var_dump($f->start());
$f->resume();
var_dump($f->getReturn());
