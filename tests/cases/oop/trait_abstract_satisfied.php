<?php
// A trait's abstract method is a requirement, not a definition: an inherited
// method may satisfy it, the class's own method always wins, `insteadof`
// selects the surviving requirement, and `self` resolves to the using class.
trait T {
    abstract public function req(int $a);
}
class C {
    use T;
    public function req(int $a) {}
}
echo "own ok\n";

trait U {
    abstract public function inherited(int $a);
}
class Base {
    public function inherited(int $a) {}
}
class Impl extends Base {
    use U;
}
echo "inherited ok\n";

trait V {
    abstract public function selfType(self $x): self;
}
class W {
    use V;
    public function selfType(W $x): W {
        return $x;
    }
}
echo "self ok\n";

trait X {
    abstract public function pick(int $a);
}
trait Y {
    abstract public function pick(int $a);
}
class Picks {
    use X, Y {
        X::pick insteadof Y;
    }
    public function pick(int $a) {}
}
echo "insteadof ok\n";

// an explicitly abstract class only owes its own private abstract methods
trait Z {
    abstract public function later(int $a);
}
abstract class Partial {
    use Z;
}
class Done extends Partial {
    public function later(int $a) {}
}
echo (new ReflectionClass(Partial::class))->isAbstract() ? "partial abstract\n" : "oops\n";
(new Done)->later(1);
echo "done\n";
