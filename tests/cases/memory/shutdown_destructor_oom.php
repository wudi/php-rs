<?php
// A destructor that runs at request shutdown can still trip memory_limit:
// Zend checks the delayed OOM at every opcode, so the fatal aborts shutdown.
ini_set('memory_limit', '16M');
class a
{
    function __destruct()
    {
        $x = str_repeat("x", 20 * 1024 * 1024);
    }
}
$a = new a;
