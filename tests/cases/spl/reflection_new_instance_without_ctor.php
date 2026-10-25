<?php
// ReflectionClass::newInstanceWithoutConstructor leaves the native state
// unset; SplFileObject and GlobIterator report that as "not initialized".
$rc = new ReflectionClass(RecursiveIteratorIterator::class);
$it = $rc->newInstanceWithoutConstructor();
try {
    foreach ($it as $v) {}
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

$in = (new ReflectionClass(GlobIterator::class))->newInstanceWithoutConstructor();
try {
    count($in);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

$f = (new ReflectionClass(SplFileObject::class))->newInstanceWithoutConstructor();
(new ReflectionMethod(SplFileObject::class, "setFlags"))->invoke($f, SplFileObject::READ_AHEAD);
try {
    $f->next();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// SplFileObject and GlobIterator install the handler set with clone_obj NULL
$fo = new SplFileObject(__FILE__);
var_dump((new ReflectionObject($fo))->isCloneable());
var_dump((new ReflectionClass(SplFileInfo::class))->isCloneable());
var_dump((new ReflectionClass(ArrayObject::class))->isCloneable());
try {
    clone $fo;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
