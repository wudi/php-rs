<?php

declare(strict_types=1);

require __DIR__ . '/src/Service.php';

use App\Controller\UserController;

$controller = new UserController();
echo $controller->show(7), PHP_EOL;
