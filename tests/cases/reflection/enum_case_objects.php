<?php
// ReflectionEnum*: case doc comments, the "is a case" / "is not a backed
// case" constructor checks, and getValue returning the case object
enum Foo {
    /** Example doc comment */
    case Bar;
    const Baz = self::Bar;
    case Qux;
}
enum IntEnum: int {
    case One = 1;
}
var_dump((new ReflectionClassConstant('Foo', 'Bar'))->getDocComment());
var_dump((new ReflectionEnumUnitCase('Foo', 'Qux'))->getDocComment());
var_dump((new ReflectionClassConstant('Foo', 'Baz'))->getDocComment());
var_dump((new ReflectionEnumUnitCase('Foo', 'Bar'))->getValue());
var_dump((new ReflectionEnumBackedCase('IntEnum', 'One'))->getBackingValue());
foreach ([['Foo', 'Baz'], ['Foo', 'Nope'], ['IntEnum', 'One']] as [$c, $k]) {
    try {
        new ReflectionEnumUnitCase($c, $k);
        echo "$c::$k ok\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    new ReflectionEnumBackedCase('Foo', 'Bar');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
