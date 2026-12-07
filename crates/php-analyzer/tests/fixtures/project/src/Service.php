<?php

declare(strict_types=1);

namespace App;

use App\Model\User;
use App\Support\Helper;

class Service
{
    use Helper;

    public function __construct(private readonly User $user)
    {
    }

    public function run(int $id): string
    {
        $label = $this->helperLabel($id);
        return $this->user->name() . $label;
    }

    private function helperLabel(int $id): string
    {
        return sprintf('#%d', $id);
    }
}
