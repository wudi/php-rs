<?php
$cases = [
    'read'      => function ($o) { return $o->{"\0x"}; },
    'read_is'   => function ($o) { return $o->{"\0x"} ?? 'dflt'; },
    'write'     => function ($o) { $o->{"\0x"} = 1; return 'w'; },
    'isset'     => function ($o) { return isset($o->{"\0x"}); },
    'empty'     => function ($o) { return empty($o->{"\0x"}); },
    'unset'     => function ($o) { unset($o->{"\0x"}); return 'u'; },
    'dim_write' => function ($o) { $o->{"\0x"}[] = 1; return 'dw'; },
    'ref'       => function ($o) { $r = &$o->{"\0x"}; return 'r'; },
    'incr'      => function ($o) { $o->{"\0x"}++; return 'i'; },
    'compound'  => function ($o) { $o->{"\0x"} .= 'a'; return 'c'; },
    'empty_name'=> function ($o) { $o->{""} = 1; return 'e'; },
    'nul_only'  => function ($o) { $o->{"\0"} = 1; return 'n'; },
];
class M {
    function __get($n) { return "get:" . strlen($n); }
    function __set($n, $v) { echo "set:", strlen($n), "\n"; }
    function __isset($n) { echo "isset:", strlen($n), "\n"; return true; }
    function __unset($n) { echo "unset:", strlen($n), "\n"; }
}
foreach ([new stdClass, new M] as $o) {
    echo "== ", get_class($o), "\n";
    foreach ($cases as $name => $f) {
        try {
            $r = $f($o);
            echo "$name: "; var_dump($r);
        } catch (Error $e) {
            echo "$name: ", get_class($e), ": ", $e->getMessage(), "\n";
        }
    }
}
