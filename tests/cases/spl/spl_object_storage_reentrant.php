<?php
// `addAll` and `removeAllExcept` use SPL_SAFE_HASH_FOREACH_PTR, an index walk
// over the bucket array, so entries a re-entrant getHash() appends to the
// walked storage are visited too. A throwing getHash() counts as "contained"
// (spl_object_storage_contains).
class Grow extends SplObjectStorage
{
    public static int $calls = 0;
    public function getHash($obj): string
    {
        global $victim;
        if (self::$calls++ < 2) {
            $victim[new stdClass()] = null;
            $victim[new stdClass()] = null;
        }
        return spl_object_hash($obj);
    }
}

$victim = new SplObjectStorage();
$other = new Grow();
for ($i = 0; $i < 2; $i++) {
    $o = new stdClass();
    $victim[$o] = null;
    $other[$o] = null;
}
echo count($victim), "\n";
var_dump($victim->removeAllExcept($other));
echo count($victim), "\n";

// getHash() on the destination may append to the source being walked
class Feed extends SplObjectStorage
{
    public static int $calls = 0;
    public function getHash($obj): string
    {
        global $src;
        if (self::$calls++ < 2) {
            $src[new stdClass()] = 'late';
        }
        return spl_object_hash($obj);
    }
}
$src = new SplObjectStorage();
for ($i = 0; $i < 2; $i++) {
    $src[new stdClass()] = null;
}
$dst = new Feed();
var_dump($dst->addAll($src));
echo count($src), " ", count($dst), "\n";
