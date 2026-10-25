<?php
// fstat() on a user wrapper goes through stream_stat (userspace.c:835): the
// array fills a zeroed statbuf, and a missing/absent array fails the stat.
class Full
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    public function stream_stat(): array
    {
        return ['size' => 42, 'mode' => 0100644, 'atime' => $this->undefined];
    }
}

stream_wrapper_register('full', 'Full');
var_dump(fstat(fopen('full://x', 'r')));

class None
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }
}

stream_wrapper_register('none', 'None');
var_dump(fstat(fopen('none://x', 'r')));
