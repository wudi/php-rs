<?php
// ldap_escape() over the four flag combinations and the ignore list
$subjects = ["foo=bar(baz)*", "cn=John Doe,dc=example", "a\\b*c(d)e\0f", "  pad  ", ""];
foreach ($subjects as $s) {
    foreach ([0, LDAP_ESCAPE_FILTER, LDAP_ESCAPE_DN, LDAP_ESCAPE_FILTER | LDAP_ESCAPE_DN] as $f) {
        var_dump(bin2hex(ldap_escape($s, "", $f)));
    }
    var_dump(bin2hex(ldap_escape($s, "abc", LDAP_ESCAPE_FILTER)));
}
