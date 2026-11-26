<?php
$cell = 7;
$original = ['nested' => [['x' => 1]], 'ref' => &$cell];
$copy = $original;
$copy['nested'][0]['x'] = 9;
$cell = 8;
var_dump($original, $copy);
$self = [];
$self[] =& $self;
$selfCopy = $self;
$selfCopy['copied'] = true;
$self['original'] = true;
var_dump(isset($selfCopy[0]['original']), isset($self[0]['copied']));
unset($selfCopy, $self);
echo 'self gc:', gc_collect_cycles(), "\n";
$object = (object) $original;
$objectCopy = clone $object;
$objectCopy->nested[0]['x'] = 12;
$objectCopy->ref = 11;
var_dump((array) $object, (array) $objectCopy, $cell);
$storage = new ArrayObject($original);
$storageCopy = clone $storage;
$storageCopy['extra'] = 13;
var_dump($storage->getArrayCopy(), $storageCopy->getArrayCopy());
class HeaderCleanup {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo 'drop:', $this->name, "\n";
        $GLOBALS['cleanup'][] = [$this->name, ['retained' => $this->name]];
    }
}
$cleanup = [];
$object = (object) ['first' => new HeaderCleanup('first'), 'nested' => ['value' => new HeaderCleanup('nested')]];
$alias = $object;
unset($object, $alias);
var_dump($cleanup);
$deep = [];
for ($i = 0; $i < 2048; ++$i) $deep = [$deep];
unset($deep);
echo "deep released\n";
