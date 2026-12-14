<?php
function compareIdentity($left, $right) {
    $same = $left === $right;
    $different = $left !== $right;
    if ($left === $right) echo "same ";
    if ($left !== $right) echo "different ";
    var_dump($same, $different);
}
compareIdentity(NAN, NAN);
compareIdentity(-0.0, 0.0);
compareIdentity(INF, INF);
compareIdentity(1, 1.0);
compareIdentity(null, false);
$object = new stdClass();
compareIdentity($object, $object);
compareIdentity($object, clone $object);
compareIdentity($object, []);
$recursive = [];
$recursive[] =& $recursive;
compareIdentity($recursive, $recursive);
compareIdentity($recursive, []);
compareIdentity([1, 2], [1, 2]);
compareIdentity(['a' => 1, 'b' => 2], ['b' => 2, 'a' => 1]);
$alias =& $object;
var_dump($alias === $object, $alias !== $object);
$stream = fopen('php://memory', 'w+');
$other = fopen('php://memory', 'w+');
compareIdentity($stream, $stream);
compareIdentity($stream, $other);
fclose($stream);
compareIdentity($stream, $stream);
compareIdentity($stream, $other);
fclose($other);
