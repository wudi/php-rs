<?php

namespace App\Enum;

enum Status: string
{
    case Active = 'active';
    case Disabled = 'disabled';

    public function label(): string
    {
        return ucfirst($this->value);
    }
}
