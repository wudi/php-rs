<?php
#[Attribute]
class RequiredArgument {
    public function __construct(public string $name) {}
    public function __destruct() { echo "required destructor\n"; }
}

#[Attribute]
class OptionalArgument {
    public function __construct(public string $name = 'default') {}
    public function __destruct() { echo "optional destructor\n"; }
}

#[Attribute]
class VariadicArguments {
    public function __construct(string $name, ...$rest) {
        var_dump($name, $rest);
    }
}

#[RequiredArgument(typo: 'value')]
#[OptionalArgument(Name: 'value')]
#[VariadicArguments('value', rest: 2, other: 3)]
class Annotated {}

foreach ((new ReflectionClass(Annotated::class))->getAttributes() as $attribute) {
    try {
        $attribute->newInstance();
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
}
