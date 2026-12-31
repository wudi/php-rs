#[cfg(feature = "ext-ldap")]
#[test]
fn registration() {
    super::Case::new("ldap/registration.php", r#"<?php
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
"#)
        .check(r#"bool(true)
string(10) "8.5.14-dev"
bool(true)
int(55)
string(12) "ldap_connect"
string(15) "ldap_parse_exop"
string(4) "ldap"
string(10) "8.5.14-dev"
array(3) {
  [0]=>
  string(15) "LDAP\Connection"
  [1]=>
  string(11) "LDAP\Result"
  [2]=>
  string(16) "LDAP\ResultEntry"
}
array(0) {
}
bool(true)
96 constants
string(15) "LDAP\Connection"
bool(true)
bool(true)
Cannot directly construct LDAP\Connection, use ldap_connect() instead
string(11) "LDAP\Result"
bool(true)
bool(true)
Cannot directly construct LDAP\Result, use the dedicated functions instead
string(16) "LDAP\ResultEntry"
bool(true)
bool(true)
Cannot directly construct LDAP\ResultEntry, use the dedicated functions instead

LDAP Support => enabled
Total Links => 0/unlimited
API Version => 3001
Vendor Name => OpenLDAP
Vendor Version => 20702
SASL Support => Enabled
"#.as_bytes(), 0);
}
