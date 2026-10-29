<?php
// ext/pgsql registration: the 123 stub functions, the three PgSql classes,
// the pgsql.* INI directives and the phpinfo section all come from the stub
// and the module tables, so none of this needs a running server.
var_dump(extension_loaded("pgsql"));
var_dump(extension_loaded("PGSQL"));
var_dump(phpversion("pgsql"));

$f = get_extension_funcs("pgsql");
var_dump(count($f));
var_dump(array_slice($f, 0, 4));

foreach (["PgSql\\Connection", "PgSql\\Result", "PgSql\\Lob"] as $name) {
    $r = new ReflectionClass($name);
    var_dump($r->isFinal());
    var_dump($r->getParentClass());
    var_dump(count($r->getMethods()));
    try {
        new $name();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

// the constructor hook is what refuses, so an unserialize() cannot make one
var_dump(unserialize(serialize(new ArrayObject())) instanceof ArrayObject);

foreach (["pgsql.allow_persistent", "pgsql.auto_reset_persistent", "pgsql.ignore_notice",
          "pgsql.log_notice", "pgsql.max_links", "pgsql.max_persistent"] as $k) {
    echo $k, "=", ini_get($k), "\n";
}

$c = (new ReflectionExtension("pgsql"))->getConstants();
ksort($c);
foreach ($c as $k => $v) {
    echo $k, "=", var_export($v, true), "\n";
}
