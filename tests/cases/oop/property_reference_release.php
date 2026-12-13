<?php
class NumberOwner { public int $value = 7; }
class NumberChild extends NumberOwner {}
class AliasOwner { public $value; }
class MixedOwner { public int|string $value; }

function checkReference(&$ref) {
    try {
        $ref = 'text';
        echo "string accepted\n";
    } catch (TypeError $e) {
        echo "integer required\n";
    }
}
foreach (['drop', 'unset', 'rebind'] as $operation) {
    $owner = new NumberChild;
    $ref =& $owner->value;
    $copy = clone $owner;
    $alias = new AliasOwner;
    $alias->value =& $ref;
    $next = 8;
    if ($operation === 'drop') {
        unset($owner);
    } elseif ($operation === 'unset') {
        unset($owner->value);
    } else {
        $owner->value =& $next;
    }
    checkReference($ref);
    var_dump($copy->value);
    unset($copy);
    checkReference($ref);
    var_dump($alias->value);
    if ($operation === 'rebind') {
        checkReference($next);
    }
    unset($owner, $ref, $alias, $next);
}
$int = new NumberOwner;
$union = new MixedOwner;
$value =& $int->value;
$union->value =& $value;
checkReference($value);
unset($int);
checkReference($value);
try { $value = []; } catch (TypeError $e) { echo "union still active\n"; }
unset($union);
$value = [];
var_dump($value);

$base = new NumberOwner;
$child = new NumberChild;
$shared =& $base->value;
$child->value =& $shared;
unset($base->value);
checkReference($shared);
$child->value =& $shared;
checkReference($shared);
unset($child->value);
checkReference($shared);
