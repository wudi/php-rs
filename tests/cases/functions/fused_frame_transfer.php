<?php
function transfer($a, $b, $c = 'end') {
    return [func_num_args(), $a, $b, $c];
}
class TransferBase {
    protected string $prefix = 'instance';
    function method($a, $b) {
        return [$this->prefix, static::class, transfer($a, $b)];
    }
    static function viaStatic($a, $b) {
        return [static::class, transfer($a, $b)];
    }
    function bound($suffix) {
        return function ($x, $y) use ($suffix) {
            return [$this->prefix, static::class, transfer($x, $y, $suffix)];
        };
    }
}
class TransferChild extends TransferBase {}
function useCalls($receiver, $closure, $a, $b) {
    return [
        transfer($a, $b),
        $receiver->method($a, $b),
        TransferChild::viaStatic($a, $b),
        $closure($a, $b),
        (new TransferChild)->method($a, $b),
        ($receiver->bound('temp'))($a, $b),
    ];
}
$object = new TransferChild;
$fn = $object->bound('captured');
for ($i = 0; $i < 300; ++$i) {
    $row = useCalls($object, $fn, $i, ['id' => $i]);
}
var_dump($row);
class TransferLifetime {
    function __construct(public string $name) {}
    function __destruct() { echo 'dropped ', $this->name, "\n"; }
}
$object->method(new TransferLifetime('receiver'), 'unused');
TransferChild::viaStatic(new TransferLifetime('static'), 'unused');
$fn(new TransferLifetime('closure'), 'unused');
transfer(new TransferLifetime('function'), 'unused');
echo "done\n";
