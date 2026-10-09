<?php
interface Greetable {
    public function greet(): string;
}
abstract class Animal implements Greetable {
    public string $name;
    public function __construct(string $name) { $this->name = $name; }
    abstract public function sound(): string;
    public function greet(): string { return $this->name . " says " . $this->sound(); }
}
class Dog extends Animal {
    public function sound(): string { return "woof"; }
}
class Cat extends Animal {
    public function sound(): string { return "meow"; }
}
echo (new Dog("Rex"))->greet(), "\n";
echo (new Cat("Tom"))->greet(), "\n";

class Counter {
    public static int $count = 0;
    const LIMIT = 3;
    public static function inc(): int { return ++self::$count; }
}
echo Counter::inc(), Counter::inc(), "\n";
echo Counter::LIMIT, "\n";
$d = new Dog("A");
var_dump($d instanceof Dog, $d instanceof Cat, $d instanceof Animal, $d instanceof Greetable);
