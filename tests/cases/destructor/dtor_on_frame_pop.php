<?php
// ZEND_RETURN drops an unused return value and then leaves the frame, freeing
// the callee's locals; a destructor queued either way runs before the caller
// continues.
class Logger
{
    public function __construct(private int $id) {}
    public function __destruct()
    {
        echo "logger ", $this->id, "\n";
    }
}

class Holder
{
    public function __construct(private Logger $l) {}
}

function ret_obj()
{
    return new Holder(new Logger(1));
}

function local_only()
{
    $l = new Logger(2);
}

echo "before\n";
ret_obj();
local_only();
echo "after\n";
