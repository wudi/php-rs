<?php

namespace App\Controller;

use App\Enum\Status;
use App\Model\User;
use App\Service as Svc;

class UserController
{
    public function show(int $id): string
    {
        $service = new Svc(new User('bob'));
        $status = Status::Active;
        return $service->run($id) . $status->label();
    }
}
