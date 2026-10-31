<?php
// A trait's `as`/`insteadof` rules are validated: the named class must be a
// used trait, the named method must exist, and a visibility-only alias on a
// missing method is its own message.
trait T {
    public function bar() {}
    public function kept() {}
}

// a missing method under a new name is an alias error
class AliasMissing {
    use T {
        missing as renamed;
    }
}

// a visibility-only alias on a missing method
class ModifiersMissing {
    use T {
        missing as protected;
    }
}

// an `insteadof` preference for a method the trait does not have
trait Hollow {}
class PrecedenceMissing {
    use Hollow, T {
        Hollow::bar insteadof T;
    }
}

// a class that is not a trait cannot appear in a rule
class NotATrait {}
class NotATraitRule {
    use T {
        bar as keptAlias;
        NotATrait::bar as other;
    }
}

// an unqualified alias that both traits define is ambiguous
trait Left {
    public function both() {}
}
trait Right {
    public function both() {}
}
class Ambiguous {
    use Left, Right {
        both as twice;
    }
}
