<?php
// The five stub classes that both extend a class and implement
// RecursiveIterator with a covariant own-class return type used to recurse
// forever while linking (the signature check re-entered their stub load).
foreach ([
    'RecursiveArrayIterator',
    'RecursiveCachingIterator',
    'RecursiveCallbackFilterIterator',
    'RecursiveDirectoryIterator',
    'RecursiveRegexIterator',
] as $c) {
    var_dump(class_exists($c));
}

// A userland subclass returning its own type is legal covariance.
class Cov extends ArrayIterator implements RecursiveIterator
{
    public function hasChildren(): bool { return false; }
    public function getChildren(): ?Cov { return null; }
}
var_dump(class_exists('Cov'));

// self/parent/static stay symbolic and resolve against the declaring class.
class SelfCov implements RecursiveIterator
{
    public function hasChildren(): bool { return false; }
    public function getChildren(): ?self { return null; }
    public function current(): mixed { return null; }
    public function next(): void {}
    public function key(): mixed { return null; }
    public function valid(): bool { return true; }
    public function rewind(): void {}
}
var_dump(class_exists('SelfCov'));

// Genuinely incompatible overrides against a userland prototype still fatal.
class Incompat implements RecursiveIterator
{
    public function hasChildren(): bool { return false; }
    public function getChildren(): ?stdClass { return null; }
    public function current(): mixed { return null; }
    public function next(): void {}
    public function key(): mixed { return null; }
    public function valid(): bool { return true; }
    public function rewind(): void {}
}
echo "unreachable\n";
