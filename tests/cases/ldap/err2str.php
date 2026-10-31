<?php
// ldap_err2str() covers the LDAP result-code range
foreach ([0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 16, 32, 34, 48, 49, 50, 51, 52, 53, 60, 65, 68, 80, 81, 999] as $e) {
    var_dump($e, ldap_err2str($e));
}
