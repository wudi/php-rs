<?php
#[\Deprecated("do not use", since: "1.2")]
trait Old {}

class UsesOld {
    use Old;
}

// the trait's message suffix comes from the attribute
#[\Deprecated]
trait Plain {}

class UsesPlain {
    use Plain;
}

// a trait using a deprecated trait names the inner trait as the user
class UsesNested {
    use Outer;
}

trait Outer {
    use Plain;
}
