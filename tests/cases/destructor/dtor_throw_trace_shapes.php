<?php
// ZEND_RETURN drops an unused return value before leaving the frame
// (zend_vm_def.h:4524), so a destructor it triggers still sees the callee on
// the trace; during shutdown main.c:1967 has cleared the execute data, so the
// script is no longer a caller ([internal function]).
class D
{
    public static int $n = 0;
    public function __destruct()
    {
        echo "dtor ", ++self::$n, "\n";
        debug_print_backtrace();
        if (self::$n == 1) {
            throw new Error("boom1");
        }
    }
}

function mk()
{
    return new D();
}

try {
    mk();
} catch (Throwable $e) {
    echo "caught ", $e->getMessage(), "\n";
}

$d = new D();
echo "end\n";
