<?php

namespace App\Model;

class User extends Base implements \JsonSerializable
{
    public function __construct(private string $name = 'anonymous')
    {
    }

    public function name(): string
    {
        return $this->name;
    }

    public function jsonSerialize(): array
    {
        return ['name' => $this->name];
    }
}
