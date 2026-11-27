<?php
class OwnedMagicBuffer {
    public function __call($name,$arguments) {
        echo $name,':',json_encode($arguments),"\n";
        $copy=$arguments; $arguments=[]; gc_collect_cycles();
        return count($copy);
    }
    public static function __callStatic($name,$arguments) {
        echo 'static:',$name,':',json_encode($arguments),"\n";
        return count($arguments);
    }
}
$object=new OwnedMagicBuffer;
echo $object->empty(),"\n";
echo $object->three('a','b','c'),"\n";
echo $object->many(...range(0,16)),"\n";
echo $object->named(first:'one',last:'two'),"\n";
echo OwnedMagicBuffer::missing(1,2,3),"\n";
$closure=Closure::fromCallable([$object,'callback']);
echo $closure('kept'),"\n";
