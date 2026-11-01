<?php
// Return-type variance in the class-linking check: `static` accepts a class
// type that the child's own scope satisfies, and a class satisfies `object`.
interface Shape {
    public function copy(): static;
    public function shrink(): object;
}
abstract class Base {
    abstract public function make(): static;
}
final class Star implements Shape {
    public function copy(): self { return $this; }
    public function shrink(): self { return $this; }
}
final class Sub extends Base {
    public function make(): self { return $this; }
}
var_dump(get_class((new Star)->copy()));
var_dump(get_class((new Star)->shrink()));
var_dump(get_class((new Sub)->make()));

// an interface inherited through another interface still counts
interface Parent2 {
    public function id(): int;
}
interface Child2 extends Parent2 {
}
final class Impl2 implements Child2 {
    public function id(): int { return 7; }
}
var_dump((new Impl2)->id());
