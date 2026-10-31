<?php
// ldap_explode_dn() / ldap_dn2ufn() are pure string helpers
foreach ([0, 1] as $with_attrib) {
    var_dump(ldap_explode_dn("cn=John Doe,dc=example,dc=com", $with_attrib));
    var_dump(ldap_explode_dn("cn=a\\,b,dc=x", $with_attrib));
    var_dump(ldap_explode_dn("", $with_attrib));
}
var_dump(ldap_dn2ufn("cn=John Doe,dc=example,dc=com"));
var_dump(ldap_dn2ufn(""));
