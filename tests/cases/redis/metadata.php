<?php
// requires: redis
$extension = new ReflectionExtension('redis');
var_dump($extension->getName(), $extension->getVersion(), $extension->getClassNames());
var_dump($extension->getDependencies());

foreach ([
    [Redis::class, 'connect'],
    [Redis::class, 'scan'],
    [RedisArray::class, '_target'],
    [RedisCluster::class, 'rawcommand'],
    [RedisSentinel::class, 'myid'],
] as [$class, $name]) {
    $method = new ReflectionMethod($class, $name);
    var_dump($method->isInternal(), $method->getExtensionName());
    foreach ($method->getParameters() as $parameter) {
        var_dump($parameter->getName(), $parameter->isPassedByReference());
    }
}
