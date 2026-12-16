<?php
spl_autoload_register(function ($name) {
    echo "load $name\n";
    switch ($name) {
        case 'DeferredParent': class DeferredParent {} break;
        case 'DeferredTrait': trait DeferredTrait { public function value() { return 42; } } break;
        case 'SecondTrait': trait SecondTrait {} break;
        case 'DeferredInterface': interface DeferredInterface { public function value(); } break;
        case 'FailingTrait': throw new Exception("failed trait");
        default: throw new Exception("unexpected $name");
    }
});

class DeferredChild extends DeferredParent implements DeferredInterface {
    use DeferredTrait, SecondTrait, DeferredTrait;
}
echo (new DeferredChild)->value(), "\n";
echo implode(',', (new ReflectionClass(DeferredChild::class))->getTraitNames()), "\n";
try {
    class BrokenChild implements UnreachableInterface { use FailingTrait; }
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
