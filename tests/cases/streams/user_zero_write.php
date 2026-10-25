<?php
// streams.c:1213: a user-space stream's write op that returns 0 stops the
// chunk loop instead of spinning on the same bytes (gh14506).
class Zero
{
    public $context;
    private $n = 0;

    function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    function stream_write(string $data): int
    {
        echo "write ", strlen($data), "\n";
        return $this->n++ == 0 ? 2 : 0;
    }
}
stream_register_wrapper('zero', Zero::class);
$f = fopen('zero://x', 'w');
var_dump(fwrite($f, 'abcdef'));
var_dump(fwrite($f, 'xyz'));
