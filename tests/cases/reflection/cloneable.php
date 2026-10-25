<?php
// Reflection objects are uncloneable (no_clone), and isCloneable() says so
foreach (['ReflectionClass', 'ReflectionProperty', 'ReflectionMethod', 'ReflectionFunction',
          'ReflectionObject', 'ReflectionParameter', 'ReflectionNamedType', 'ReflectionExtension',
          'ReflectionAttribute', 'ReflectionEnum', 'ReflectionClassConstant', 'ReflectionConstant',
          'ReflectionUnionType', 'ReflectionIntersectionType', 'ReflectionEnumUnitCase'] as $c) {
    try {
        $o = (new ReflectionClass($c))->newInstanceWithoutConstructor();
        clone $o;
        echo "$c cloneable\n";
    } catch (Throwable $e) {
        echo "$c: ", $e->getMessage(), "\n";
    }
}
try {
    clone new ReflectionException('x');
} catch (Throwable $e) {
    echo "ReflectionException: ", $e->getMessage(), "\n";
}
foreach (['ReflectionClass', 'ReflectionException', 'stdClass'] as $c) {
    var_dump((new ReflectionClass($c))->isCloneable());
}
