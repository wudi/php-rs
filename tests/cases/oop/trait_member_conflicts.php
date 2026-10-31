<?php
// A trait's property must match, value included, a property the class already
// declares; two traits' definitions must match each other. Constants follow the
// same rule with visibility/finality, type and value.
trait Props {
    public $shared = 'trait';
}
class PropertyValueDiffers {
    use Props;
    public $shared = 'class';
}

trait PropsA {
    public int $typed = 1;
}
trait PropsB {
    public string $typed = 'x';
}
class PropertyTypeDiffers {
    use PropsA, PropsB;
}

trait Consts {
    public const VALUE = 1;
}
class ConstantValueDiffers {
    use Consts;
    private const VALUE = 1;
}

// identical declarations compose fine
trait SameA {
    public $same = 1;
}
trait SameB {
    public $same = 1;
}
class Same {
    use SameA, SameB;
}
echo (new Same)->same, "\n";

// an inherited property is shadowed, not a conflict
class Base {
    public $prop = 1;
}
trait Shadowing {
    public $prop = 2;
}
class Shadowed extends Base {
    use Shadowing;
}
echo (new Shadowed)->prop, "\n";
