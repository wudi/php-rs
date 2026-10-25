<?php
// ReflectionConstant reports the registered constant's metadata: canonical
// name, defining file, extension module and attributes.
namespace Foo {
    const C = 42;
}
namespace {
    #[Deprecated(message: 'gone', since: '1.2')]
    const CT = 42;
    define('RT', 6);
    $r = new ReflectionConstant('CT');
    var_dump($r->getName(), $r->getFileName() !== false, $r->isDeprecated(), $r->getAttributes());
    var_dump($r->getExtensionName(), $r->getExtension());
    var_dump((new ReflectionConstant('RT'))->getExtension());
    var_dump((new ReflectionConstant('RT'))->getExtensionName());
    var_dump((new ReflectionConstant('RT'))->getFileName() !== false);
    var_dump((new ReflectionConstant('PHP_VERSION'))->getExtensionName());
    var_dump((new ReflectionConstant('JSON_ERROR_NONE'))->getExtensionName());
    var_dump((new ReflectionConstant('E_STRICT'))->getExtensionName(), (new ReflectionConstant('E_STRICT'))->isDeprecated());
    var_dump((new ReflectionConstant('E_STRICT'))->getAttributes());
    foreach (['C', '\C', 'Foo\C', '\Foo\C', 'foo\C'] as $n) {
        $r = new \ReflectionConstant($n);
        var_dump($r->getName(), $r->getNamespaceName(), $r->getShortName());
    }
}
