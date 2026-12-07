<?php

namespace App\Model;

abstract class Base
{
    protected int $id = 0;

    public function id(): int
    {
        return $this->id;
    }
}
