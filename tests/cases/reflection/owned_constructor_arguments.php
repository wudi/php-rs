<?php
class ConstructorArgumentPayload {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo 'drop:',$this->label,"\n";
        if ($this->label==='class') $GLOBALS['nested']=new ReflectionClass(self::class);
    }
}
$class=new ReflectionClass(new ConstructorArgumentPayload('class'));
echo $class->getName(),':',$nested->getName(),"\n";
$object=new ReflectionObject(new ConstructorArgumentPayload('object'));
echo $object->getName(),"\n";
unset($object);
try { new ReflectionMethod(new ConstructorArgumentPayload('failed'),'missing'); }
catch (ReflectionException $error) { echo $error->getMessage(),"\n"; }
$array=new ArrayObject([new ConstructorArgumentPayload('array')]);
echo count($array),"\n";
unset($array);
echo "done\n";
