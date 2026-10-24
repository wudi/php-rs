<?php
// userspace.c:255: a wrapper registered to a trait, interface or abstract
// class leaves the object undefined (no exception), so fopen() reports
// "operation failed". And fopen never rejects the mode string for a URL
// wrapper; only the plain-files wrapper parses it (plain_wrapper.c:1160).
trait T
{
    public function s()
    {
    }
}
var_dump(stream_wrapper_register('e0ploit', 'T'));
var_dump(@fopen('e0ploit://', 0));

class W
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        echo "open ", var_export($m, true), "\n";
        return true;
    }
}
stream_wrapper_register('ww', 'W');
foreach (['0', '', 'zz'] as $m) {
    var_dump((bool) @fopen('ww://x', $m));
}
var_dump(@fopen('/nonexistent/x', '0'));
