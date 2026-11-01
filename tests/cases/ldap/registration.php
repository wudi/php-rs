<?php
// The four registration answers every ported extension must give.
var_dump(extension_loaded("ldap"));
var_dump(phpversion("ldap"));
var_dump(in_array("ldap", get_loaded_extensions(), true));
$f = get_extension_funcs("ldap");
var_dump(count($f), $f[0], end($f));
$r = new ReflectionExtension("ldap");
var_dump($r->getName(), $r->getVersion(), $r->getClassNames(), $r->getDependencies());
var_dump(array_keys($r->getConstants()) === array_keys((new ReflectionExtension("ldap"))->getConstants()));
echo count($r->getConstants()), " constants\n";
// classes are final and cannot be constructed
foreach ($r->getClassNames() as $c) {
    $rc = new ReflectionClass($c);
    var_dump($c, $rc->isFinal(), $rc->isInternal());
    try {
        new $c();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
// phpinfo()'s ldap section
ob_start();
phpinfo(INFO_MODULES);
$info = ob_get_clean();
if (preg_match('/^ldap\n(.*?)\n\n/sm', $info, $m)) {
    echo $m[1], "\n";
}
